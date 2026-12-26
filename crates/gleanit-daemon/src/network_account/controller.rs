use super::operation::{Operation, Phase};
use super::*;
#[path = "node.rs"]
pub(super) mod node;
#[path = "pairing.rs"]
pub(super) mod pairing;
#[path = "revocation.rs"]
mod revocation;
use crate::{
    account_session::{AccountSession, SessionAuthorization, SessionError},
    daemon::SharedDaemonCore,
};
use gleanit_crypto::{
    DeviceIdentity, hex_encode,
    roster::{Checkpoint, verify_prefix},
};
use gleanit_fabric::{
    metadata::{AccountAccess, DefaultAgent, EnrollmentRequest, MetadataClient, MetadataError},
    pace::RosterPace,
    peer_keys::KeyScope,
    registry_witness::{LocalMembership, RegistryPinStore, RegistrySnapshot, RegistryWitness},
};
use rand_core::{OsRng, RngCore};
use std::{
    fs,
    path::PathBuf,
    sync::Weak,
    time::{Duration, Instant},
};

/// 本机留下的已验证名册。
const SAVED_ROSTER: &str = "fabric/roster.json";
#[derive(serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct SavedRoster {
    authority: [u8; 32],
    subject: [u8; 32],
    agent: AgentId,
    entries: Vec<gleanit_crypto::roster::RosterEntry>,
}

const OP_TTL: Duration = Duration::from_secs(300);
struct Attempt {
    id: String,
    deadline: Instant,
    authorization: SessionAuthorization,
    port: u16,
    /// The one automatic re-authorization after an interrupted login was used.
    retried: bool,
}
struct Actor {
    home: PathBuf,
    agent: AgentId,
    device: DeviceIdentity,
    root: [u8; 32],
    epoch: u64,
    session: Option<Arc<AccountSession>>,
    attempt: Option<Attempt>,
    operation: Operation,
    adoption: crate::pair_adopt::AdoptionGate,
    core: Weak<SharedDaemonCore>,
    registry: Option<Arc<RegistryWitness>>,
    status: Arc<Mutex<Status>>,
    network: Option<node::Network>,
    pair_installed: std::collections::BTreeMap<String, Checkpoint>,
    pace: RosterPace,
    /// 已经看过的事件数。
    seen: u64,
}
pub(crate) fn start(
    core: &Arc<SharedDaemonCore>,
    adoption: crate::pair_adopt::AdoptionGate,
) -> Result<(Controller, Runtime)> {
    let (agent, device, root, epoch) = {
        let guard = core.state.lock().map_err(|_| error("state unavailable"))?;
        let spine = guard.kernel.spine();
        (
            spine.agent_id(),
            spine.local_device().clone(),
            *spine.epoch_ring().root_verifying_key(),
            spine.epoch_ring().current_epoch().get(),
        )
    };
    let home = core.config.gleanit_home.clone();
    let session = AccountSession::reopen(&home, agent, device.clone())
        .map_err(session_error)?
        .map(Arc::new);
    let operation = Operation::load(&home)?;
    let status = Arc::new(Mutex::new(Status {
        state: operation
            .status()
            .unwrap_or(if adoption.permits_normal_network() {
                "auth_required"
            } else {
                "adoption_awaiting_pin"
            })
            .into(),
        configured: session.is_some(),
        origin: session
            .as_ref()
            .map(|s| s.profile().config.control_origin().to_owned()),
        agent_id: agent,
        device_id: device.device_id(),
        roster_height: None,
        membership: None,
        error: None,
        network: None,
        pair: None,
    }));
    let actor = Actor {
        home,
        agent,
        device,
        root,
        epoch,
        session,
        attempt: None,
        operation,
        adoption,
        core: Arc::downgrade(core),
        registry: None,
        status: status.clone(),
        network: None,
        pair_installed: Default::default(),
        pace: RosterPace::default(),
        seen: 0,
    };
    actor.refresh_pair_view()?;
    let (tx, mut rx) = tokio::sync::mpsc::channel::<Request>(8);
    let (cancel, mut cancellations) = tokio::sync::mpsc::channel::<Request>(8);
    let opened = Arc::new(Opened::default());
    let reopened = opened.clone();
    let (stop, stopped) = tokio::sync::oneshot::channel();
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|_| error("runtime unavailable"))?;
    let thread = thread::Builder::new().name("gleanit-account".into()).spawn(move || {
        let local = tokio::task::LocalSet::new();
        local.block_on(&rt, async move {
            let mut actor = actor;
            let work = async {
                let mut interval = tokio::time::interval(Duration::from_secs(5));
                interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
                // 连不上时逐次放慢，最多 5 分钟一次；换了网络、用户来了，或成功一次，就重新开始。
                let (mut failures, mut retry_at) = (0u32, Instant::now());
                loop {
                    tokio::select! {
                        biased;
                        request = cancellations.recv() => {
                            let Some(request) = request else { break };
                            if cancel_matches(&request.command, actor.attempt.as_ref().map(|a| a.id.as_str())) {
                                finish_cancel(&mut actor, &mut rx, request);
                            } else { let _ = request.response.send(Err(error("invalid login operation"))); }
                        }
                        _ = interval.tick() => {
                            actor.expire();
                            if actor.changed() { (failures, retry_at) = (0, Instant::now()); }
                            if let Err(e) = actor.refresh_pair_view() { actor.failed(&e); }
                            if actor.session.is_some() && actor.attempt.is_none() && actor.operation.status().is_none() && Instant::now() >= retry_at {
                                match perform(&mut actor, Command::Tick, &mut cancellations).await {
                                    Outcome::Done(Err(e)) => {
                                        actor.failed(&e);
                                        actor.pace.failed();
                                        failures = (failures + 1).min(7);
                                        retry_at = Instant::now() + Duration::from_secs(4 << failures).min(Duration::from_secs(300));
                                    }
                                    Outcome::Cancelled(cancel) => finish_cancel(&mut actor, &mut rx, cancel),
                                    Outcome::Done(Ok(_)) => failures = 0,
                                }
                            }
                        }
                        _ = reopened.notify.notified() => {
                            actor.happened();
                            (failures, retry_at) = (0, Instant::now());
                            interval.reset_immediately();
                        }
                        request = rx.recv() => {
                            let Some(request) = request else { break };
                            if !matches!(request.command, Command::Standing(_)) { actor.happened(); }
                            let result = match perform(&mut actor, request.command, &mut cancellations).await {
                                Outcome::Done(result) => {
                                    match &result {
                                        Err(e) => actor.failed(e),
                                        Ok(_) => (failures, retry_at) = (0, Instant::now()),
                                    }
                                    result
                                }
                                Outcome::Cancelled(cancel) => {
                                    finish_cancel(&mut actor, &mut rx, cancel);
                                    Err(error("operation cancelled; a sent POST is not rolled back"))
                                }
                            };
                            let _ = request.response.send(result);
                        }
                    }
                }
            };
            // Dropping work cancels in-flight HTTP, then LocalSet and runtime are dropped
            // on this same thread. No detached account tasks survive shutdown.
            tokio::select! { _ = stopped => {}, _ = work => {} }
            if let Some(mut network) = actor.network.take() && let Err(e) = network.stop().await { eprintln!("gleanitd peer shutdown: {e}"); }
        });
    }).map_err(|_| error("thread unavailable"))?;
    Ok((
        Controller {
            tx,
            cancel,
            status,
            opened,
        },
        Runtime {
            stop: Some(stop),
            thread: Some(thread),
        },
    ))
}
fn session_error(e: SessionError) -> GleanItError {
    error(&format!("{e}"))
}
fn metadata_error(e: MetadataError) -> GleanItError {
    error(&format!("{e}"))
}
fn borrowed(a: &crate::account_session::AccountAccess) -> AccountAccess<'_> {
    AccountAccess::from_verified(a.metadata(), a.access_token())
}
async fn default_agent(
    session: &AccountSession,
    metadata: &MetadataClient,
    access: &mut crate::account_session::AccountAccess,
) -> Result<DefaultAgent> {
    match metadata.default_agent(&borrowed(access)).await {
        Err(MetadataError::AuthRequired) => {
            *access = session
                .refresh_rejected(access.generation())
                .await
                .map_err(session_error)?;
            metadata
                .default_agent(&borrowed(access))
                .await
                .map_err(metadata_error)
        }
        other => other.map_err(metadata_error),
    }
}
enum Outcome {
    Done(Result<Reply>),
    Cancelled(Request),
}
fn cancel_matches(command: &Command, active: Option<&str>) -> bool {
    matches!(command, Command::Cancel { operation } if operation.as_deref().is_none_or(|id| Some(id) == active))
}
/// Poll cancellation while the one borrowed Actor command is suspended in IO.
/// The command future is dropped BEFORE returning Cancelled and persisting its
/// fence. No second session, concurrent Actor mutation or detached task is used.
async fn perform(
    actor: &mut Actor,
    command: Command,
    cancellations: &mut tokio::sync::mpsc::Receiver<Request>,
) -> Outcome {
    let active = match &command {
        Command::Finish { operation, .. } => Some(operation.clone()),
        _ => actor.attempt.as_ref().map(|a| a.id.clone()),
    };
    // Endpoint/material futures contain large protocol state. Keep the command
    // frame on the heap rather than copying it through nested LocalSet polls.
    let mut work = Box::pin(actor.command(command));
    loop {
        tokio::select! {
            biased;
            cancel = cancellations.recv() => {
                let Some(cancel) = cancel else { return Outcome::Done(Err(error("stopped"))); };
                if cancel_matches(&cancel.command, active.as_deref()) { return Outcome::Cancelled(cancel); }
                let _ = cancel.response.send(Err(error("invalid login operation")));
            }
            result = &mut work => return Outcome::Done(result),
        }
    }
}
fn finish_cancel(
    actor: &mut Actor,
    queued: &mut tokio::sync::mpsc::Receiver<Request>,
    request: Request,
) {
    let result = actor.cancel();
    // Requests already queued before the cancellation acknowledgement are stale.
    // Drain before acknowledging; a new explicit retry after ACK remains valid.
    while let Ok(old) = queued.try_recv() {
        let _ = old.response.send(Err(error("operation cancelled")));
    }
    let _ = request.response.send(result);
}
impl Actor {
    fn publish(&self, state: &str) {
        if let Ok(mut status) = self.status.lock() {
            status.state = state.into();
            status.error = None;
        }
    }
    fn failed(&self, e: &GleanItError) {
        if let Ok(mut status) = self.status.lock() {
            status.error = Some(e.code().as_str().into());
            if let Some(cancelled) = self.operation.status() {
                status.state = cancelled.into();
                return;
            }
            if !self.adoption.permits_normal_network() {
                status.state = "adoption_awaiting_pin".into();
                return;
            }
            if status.state != "root_unlock_required" {
                status.state = "unavailable".into();
            }
            if self.session.is_none()
                || self
                    .session
                    .as_ref()
                    .and_then(|s| s.status().ok())
                    .is_some_and(|s| s.state == crate::account_session::SessionState::AuthRequired)
            {
                status.state = "auth_required".into();
            }
        }
    }
    fn cancel(&mut self) -> Result<Reply> {
        self.attempt = None;
        let saved = self.operation.cancel();
        let state = self.operation.status().unwrap_or("cancelled");
        self.publish(state);
        if let Ok(mut status) = self.status.lock() {
            status.membership = None;
        }
        saved?;
        if state == "cancelled" {
            Ok(Reply::Cancelled)
        } else {
            self.reply()
        }
    }
    fn reply(&self) -> Result<Reply> {
        Ok(Reply::Status(
            self.status
                .lock()
                .map_err(|_| error("status unavailable"))?
                .clone(),
        ))
    }
    fn expire(&mut self) {
        if self
            .attempt
            .as_ref()
            .is_some_and(|a| Instant::now() >= a.deadline)
        {
            self.attempt = None;
        }
    }

    async fn command(&mut self, command: Command) -> Result<Reply> {
        self.expire();
        match command {
            Command::Pair(command) => return Box::pin(self.pair_command(command)).await,
            Command::Standing(call) => return Ok(Reply::Standing(self.standing(call).await)),
            Command::Status => {}
            Command::Begin { deployment, port } => {
                if self.attempt.is_some() {
                    return Err(error("login already pending"));
                }
                if let Some(ref session) = self.session {
                    if let Some(deployment) = deployment {
                        let profile = session.profile();
                        if profile.config != deployment.config()?
                            || profile.custom_ca_der != deployment.ca_der
                        {
                            return Err(error("profile mismatch"));
                        }
                    }
                } else {
                    let (config, ca) = match deployment {
                        Some(d) => (d.config()?, d.ca_der),
                        None => (ControlPlaneConfig::official(), None),
                    };
                    self.session = Some(Arc::new(
                        AccountSession::open(
                            &self.home,
                            self.agent,
                            self.device.clone(),
                            config,
                            1,
                            ca,
                        )
                        .map_err(session_error)?,
                    ));
                }
                let session = self
                    .session
                    .as_ref()
                    .ok_or_else(|| error("auth_required"))?;
                let profile = session.profile();
                if let Ok(mut s) = self.status.lock() {
                    s.configured = true;
                    s.origin = Some(profile.config.control_origin().into());
                }
                self.operation.resume()?;
                let (url, authorization) = session.begin(port).await.map_err(session_error)?;
                let mut random = [0; 32];
                OsRng.fill_bytes(&mut random);
                let id = hex_encode(&random);
                self.attempt = Some(Attempt {
                    id: id.clone(),
                    deadline: Instant::now() + OP_TTL,
                    authorization,
                    port,
                    retried: false,
                });
                self.publish("login_pending");
                return Ok(Reply::Authorization {
                    operation: id,
                    url,
                    callback_path: gleanit_fabric::account::issuer_callback_path(&profile.config),
                });
            }
            Command::Finish {
                operation,
                callback,
            } => {
                if callback.len() > 8192
                    || !self.attempt.as_ref().is_some_and(|a| a.id == operation)
                {
                    return Err(error("invalid login operation"));
                }
                // Only a callback carrying this attempt's state consumes it. A browser
                // back/replay with an older state must not kill the live attempt.
                if !self
                    .attempt
                    .as_ref()
                    .is_some_and(|a| a.authorization.owns_callback(&callback))
                {
                    return Ok(Reply::Stale);
                }
                let attempt = self
                    .attempt
                    .take()
                    .ok_or_else(|| error("invalid login operation"))?;
                let session = self.session.clone().ok_or_else(|| error("auth_required"))?;
                if attempt.authorization.is_login_interrupted(&callback) {
                    // CausallyID returns here with the original state when the user
                    // resumes an interrupted login. The browser already has a
                    // session, so one fresh PKCE/state attempt completes at once.
                    if attempt.retried {
                        return Err(error("登录被打断，请重新运行 `glit login`"));
                    }
                    let (url, authorization) =
                        session.begin(attempt.port).await.map_err(session_error)?;
                    let mut random = [0; 32];
                    OsRng.fill_bytes(&mut random);
                    let id = hex_encode(&random);
                    self.attempt = Some(Attempt {
                        id: id.clone(),
                        deadline: Instant::now() + OP_TTL,
                        authorization,
                        port: attempt.port,
                        retried: true,
                    });
                    return Ok(Reply::Authorization {
                        operation: id,
                        url,
                        callback_path: gleanit_fabric::account::issuer_callback_path(
                            &session.profile().config,
                        ),
                    });
                }
                session
                    .finish(attempt.authorization, &callback)
                    .await
                    .map_err(session_error)?;
                self.reconcile(None, true).await?;
            }
            Command::Cancel { operation } => {
                if operation
                    .as_ref()
                    .is_some_and(|id| !self.attempt.as_ref().is_some_and(|a| &a.id == id))
                {
                    return Err(error("invalid login operation"));
                }
                return self.cancel();
            }
            Command::Register { passphrase } => {
                self.operation.resume()?;
                let passphrase = passphrase.map(zeroize::Zeroizing::new);
                self.reconcile(passphrase.as_deref().map(String::as_str), true)
                    .await?;
            }
            Command::Refresh if self.operation.status().is_some() => return self.reply(),
            Command::Refresh => self.reconcile(None, false).await?,
            Command::Tick => self.tick().await?,
        }
        self.reply()
    }

    fn scope(
        &self,
        authority: [u8; 32],
        subject: [u8; 32],
        snapshot: &RegistrySnapshot,
    ) -> KeyScope {
        KeyScope {
            authority,
            subject,
            agent_id: self.agent,
            checkpoint: snapshot.verified.checkpoint.clone(),
        }
    }

    /// 把验证过的名册留在本机。它是公开的签名链，不含任何钥匙。
    fn save_roster(
        &self,
        authority: [u8; 32],
        subject: [u8; 32],
        snapshot: &RegistrySnapshot,
    ) -> Result<()> {
        let path = self.home.join(SAVED_ROSTER);
        let bytes = serde_json::to_vec(&SavedRoster {
            authority,
            subject,
            agent: self.agent,
            entries: snapshot.entries.to_vec(),
        })
        .map_err(|_| error("roster encoding"))?;
        if fs::read(&path).is_ok_and(|saved| saved == bytes) {
            return Ok(());
        }
        crate::daemon::write_private_file_atomic(&path, &bytes)
    }

    /// 启动后先凭本机留下的名册连上其他设备，再去问注册表：注册表连不上时，
    /// 同一网段里的设备照样同步。没有留下名册、或它不属于现在的账号与 Agent 时什么都不做。
    async fn connect_from_saved_roster(&mut self) -> Result<()> {
        let Some(session) = self.session.clone().filter(|_| self.network.is_none()) else {
            return Ok(());
        };
        let Ok(bytes) = fs::read(self.home.join(SAVED_ROSTER)) else {
            return Ok(());
        };
        let saved: SavedRoster =
            serde_json::from_slice(&bytes).map_err(|_| error("saved roster integrity"))?;
        let profile = session.profile();
        if !crate::pair_adopt::adoption_gate(&self.home)?.permits_normal_network()
            || saved.agent != self.agent
            || saved.authority != profile.config.authority_binding_digest()
        {
            return Ok(());
        }
        let Ok(pins) = session.pin_store() else {
            return Ok(());
        };
        // 本机名册只是捷径：没有锚点可对就不用它，由云端那一路重新取、重新验。
        if pins.load(&saved.subject, self.agent).is_err() {
            return Ok(());
        }
        let registry = Arc::new(RegistryWitness::with_ca(
            &profile.config,
            saved.subject,
            self.agent,
            self.device.clone(),
            self.root,
            self.epoch,
            None,
            Arc::new(pins),
            profile.custom_ca_der.as_deref(),
        )?);
        let Ok(snapshot) = registry.restore_roster(saved.entries) else {
            return Ok(());
        };
        if snapshot.membership != LocalMembership::Active {
            return Ok(());
        }
        self.registry = Some(registry.clone());
        let mut network = node::Network::bind(self, Some(&registry)).await?;
        let scope = self.scope(saved.authority, saved.subject, &snapshot);
        let refreshed = network.refresh(self, scope, registry, &snapshot);
        self.network = Some(network);
        refreshed
    }

    /// 评分的三次往返。每次都用新的连接；带账号的只有领票那一次。失败只说给打分的人听，
    /// 不影响账号的状态。
    async fn standing(&self, call: StandingCall) -> StandingReply {
        let profile = self.session.as_ref().map(|session| session.profile());
        let client = match &profile {
            Some(profile) => MetadataClient::new(&profile.config, profile.custom_ca_der.as_deref()),
            None => MetadataClient::new(&ControlPlaneConfig::official(), None),
        };
        let ticketing = matches!(call, StandingCall::Ticket { .. });
        let answer = match (client, call) {
            (Err(err), _) => Err(err),
            (Ok(client), StandingCall::Fetch) => client
                .standing()
                .await
                .map(|all| StandingReply::Published(Box::new(all))),
            (Ok(client), StandingCall::Rate(rating)) => {
                client.rate(&rating).await.map(|()| StandingReply::Counted)
            }
            (Ok(client), StandingCall::Ticket { agent, blinded }) => {
                let Some(session) = &self.session else {
                    return StandingReply::Refused {
                        why: String::from("登录过期了，用 glit login 重新登录再打分。"),
                        again: false,
                    };
                };
                match session.access().await {
                    Ok(access) => client
                        .ticket(&borrowed(&access), &agent, &blinded)
                        .await
                        .map(StandingReply::Stamped),
                    Err(_) => Err(MetadataError::AuthRequired),
                }
            }
        };
        answer.unwrap_or_else(|err| {
            let (why, again) = match (err, ticketing) {
                (MetadataError::AuthRequired | MetadataError::ScopeMissing, _) => {
                    ("登录过期了，用 glit login 重新登录再打分。", false)
                }
                (MetadataError::Forbidden, true) => {
                    ("这个账号在 GleanIt 登记满七天之后才能打分。", false)
                }
                (MetadataError::Conflict, true) => (
                    "这一季你已经在另一台设备上给它打过分了，到那台设备上改。",
                    false,
                ),
                (MetadataError::NotFound, _) => ("评分服务不认识这个工具，这份没有算进去。", false),
                (MetadataError::Forbidden, false) => (
                    "评分服务不认这张票，这份没有算进去。改一次分会重新送。",
                    false,
                ),
                (MetadataError::AccountDeleted, false) => {
                    ("这一季已经结束，这份没有算进去。", false)
                }
                (MetadataError::RequestRejected | MetadataError::InvalidRequest, _) => {
                    ("评分服务不收这个版本送的内容，更新 GleanIt 再试。", false)
                }
                (MetadataError::RateLimited, _) => ("问得太快了，过几分钟再试。", true),
                _ => ("现在连不上评分服务，过一会儿再试。", true),
            };
            StandingReply::Refused {
                why: String::from(why),
                again,
            }
        })
    }

    /// 用户来了，或者他刚做了什么：接下来问得勤一些。
    fn happened(&mut self) {
        self.pace.event(crate::daemon::now_unix_ms());
        if let Some(registry) = &self.registry {
            registry.nudge();
            self.seen = registry.events();
        }
    }

    /// 换了网络、连接有变化，都从这里看见。
    fn changed(&mut self) -> bool {
        let events = self
            .registry
            .as_ref()
            .map_or(0, |registry| registry.events());
        let changed = events != self.seen;
        if changed {
            self.seen = events;
            self.pace.event(crate::daemon::now_unix_ms());
        }
        changed
    }

    /// 每 5 秒一次。本机的收尾与令牌续期照做，到了时候才去读名册。
    async fn tick(&mut self) -> Result<()> {
        let now = crate::daemon::now_unix_ms();
        let pairing = self.status.lock().is_ok_and(|status| {
            status.pair.as_ref().is_some_and(|pair| {
                !["idle", "paired", "cancelled", "expired"].contains(&pair.state.as_str())
            })
        });
        if self.pace.due(now, pairing) {
            return self.reconcile_with(None, false, true).await;
        }
        self.core
            .upgrade()
            .ok_or_else(|| error("stopped"))?
            .resync_sea_from_spine()?;
        if let (Some(session), Some(registry)) = (&self.session, &self.registry) {
            let access = session.access().await.map_err(session_error)?;
            registry.update_access(access.metadata(), access.access_token())?;
        }
        Ok(())
    }

    async fn reconcile(&mut self, passphrase: Option<&str>, mutation: bool) -> Result<()> {
        self.reconcile_with(passphrase, mutation, false).await
    }

    /// `routine`：后台自己的例行一次，已经连上时只读名册。
    async fn reconcile_with(
        &mut self,
        passphrase: Option<&str>,
        mutation: bool,
        routine: bool,
    ) -> Result<()> {
        // Durable local cleanup/replay is not contingent on any account request,
        // remote page or lease. The reviewed engine repeats it between peer turns.
        self.core
            .upgrade()
            .ok_or_else(|| error("stopped"))?
            .resync_sea_from_spine()?;
        self.connect_from_saved_roster().await?;
        self.pace.asked(crate::daemon::now_unix_ms());
        let session = self
            .session
            .as_ref()
            .ok_or_else(|| error("auth_required"))?;
        let mut access = session.access().await.map_err(session_error)?;
        let profile = session.profile();
        let metadata = MetadataClient::new(&profile.config, profile.custom_ca_der.as_deref())
            .map_err(metadata_error)?;
        // 已经连上的，名册就能说明一切，不必每次都再问默认 Agent 是谁。
        let settled = routine && self.registry.is_some() && self.network.is_some();
        let default = if settled {
            None
        } else {
            Some(default_agent(session, &metadata, &mut access).await?)
        };
        // A locally present pin is not a committed adoption. Keep control-plane
        // reads available above, but admit no Registry/lease/Direct permissions
        // until the authenticated journal itself durably records Committed.
        let gate = crate::pair_adopt::adoption_gate(&self.home)?;
        if !matches!(self.adoption, crate::pair_adopt::AdoptionGate::NoAdoption)
            && matches!(gate, crate::pair_adopt::AdoptionGate::NoAdoption)
        {
            return Err(error("adoption journal missing"));
        }
        self.adoption = gate;
        if !self.adoption.permits_normal_network() {
            self.registry = None;
            self.publish("adoption_awaiting_pin");
            if mutation {
                self.adoption = crate::pair_adopt::recover_adoption_commit(&self.home, session)?;
            }
            if !self.adoption.permits_normal_network() {
                return Ok(());
            }
        }
        let path = self.home.join("fabric/enrollment.json");
        let exact = match fs::read(&path) {
            Ok(bytes) => Some(bytes),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(_) => return Err(error("enrollment storage unavailable")),
        };
        let request = exact
            .as_ref()
            .map(|bytes| {
                serde_json::from_slice::<EnrollmentRequest>(bytes)
                    .map_err(|_| error("enrollment integrity"))
            })
            .transpose()?;
        if let Some(request) = &request {
            if request.agent_id != self.agent
                || request.root_key_hex != hex_encode(&self.root)
                || request.device != self.device.public_record()
            {
                return Err(error("enrollment identity mismatch"));
            }
            verify_prefix(
                &access.subject_hash(),
                self.agent,
                &self.root,
                &Checkpoint::default(),
                std::slice::from_ref(&request.genesis),
            )?;
        }
        let pending = match &default {
            None => false,
            Some(DefaultAgent::Absent {}) => true,
            Some(
                DefaultAgent::Pending {
                    agent_id,
                    root_key_hex,
                    ..
                }
                | DefaultAgent::Registered {
                    agent_id,
                    root_key_hex,
                    ..
                },
            ) => {
                if *agent_id != self.agent || *root_key_hex != hex_encode(&self.root) {
                    self.registry = None;
                    self.publish("pairing_required");
                    self.restore_receiver().await?;
                    return Ok(());
                }
                matches!(default, Some(DefaultAgent::Pending { .. }))
            }
        };
        if pending {
            if !matches!(self.adoption, crate::pair_adopt::AdoptionGate::NoAdoption) {
                return Err(error(
                    "adoption requires its existing default Agent; refusing new enrollment",
                ));
            }
            if !mutation {
                self.publish("registration_required");
                return Ok(());
            }
            let bytes = match exact {
                Some(bytes) => bytes,
                None => {
                    let core = self.core.upgrade().ok_or_else(|| error("stopped"))?;
                    let Some(request) = core.account_enrollment(&borrowed(&access), passphrase)?
                    else {
                        self.publish("root_unlock_required");
                        return Ok(());
                    };
                    let bytes = request.to_bytes().map_err(metadata_error)?;
                    crate::daemon::write_private_file_atomic(&path, &bytes)?;
                    bytes
                }
            };
            // One POST only. A rejected or lost mutation is retried only by explicit
            // Register, using the exact persisted bytes and a fresh session access.
            // Give the priority cancel channel a turn after synchronous signing /
            // root unlocking, before entering the durable submission boundary.
            tokio::task::yield_now().await;
            self.operation.set(Phase::PostInFlight)?;
            match metadata.enroll(&borrowed(&access), &bytes).await {
                Err(MetadataError::AuthRequired) => {
                    let _ = session
                        .refresh_rejected(access.generation())
                        .await
                        .map_err(session_error)?;
                    return Err(metadata_error(MetadataError::AuthRequired));
                }
                other => {
                    other.map_err(metadata_error)?;
                    self.operation.set(Phase::PostAcknowledged)?;
                }
            }
        }
        let pins = Arc::new(session.pin_store().map_err(session_error)?);
        // Trust only the root already used for this local Agent. Never the locator.
        // Anchor the exact local genesis when present; Registry replay must contain it.
        if pins.load(&access.subject_hash(), self.agent).is_err() {
            // 从导出恢复的设备没有当初的登记文件：从头核对名册，每一条都要由本机这把根密钥签过。
            let checkpoint = match fs::read(&path) {
                Ok(bytes) => {
                    let request: EnrollmentRequest = serde_json::from_slice(&bytes)
                        .map_err(|_| error("enrollment integrity"))?;
                    verify_prefix(
                        &access.subject_hash(),
                        self.agent,
                        &self.root,
                        &Checkpoint::default(),
                        std::slice::from_ref(&request.genesis),
                    )?
                    .checkpoint
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Checkpoint::default(),
                Err(_) => return Err(error("enrollment storage unavailable")),
            };
            session
                .confirm_pin(self.agent, self.root, checkpoint)
                .map_err(session_error)?;
        }
        if self.registry.is_none() {
            self.registry = Some(Arc::new(RegistryWitness::with_ca(
                &profile.config,
                access.subject_hash(),
                self.agent,
                self.device.clone(),
                self.root,
                self.epoch,
                Some(access.access_token().into()),
                pins,
                profile.custom_ca_der.as_deref(),
            )?));
        }
        let registry = self
            .registry
            .as_ref()
            .ok_or_else(|| error("registry unavailable"))?;
        registry.update_access(access.metadata(), access.access_token())?;
        let snapshot = match registry.refresh_roster().await {
            Err(GleanItError::CredentialRejected { .. }) => {
                access = session
                    .refresh_rejected(access.generation())
                    .await
                    .map_err(session_error)?;
                registry.update_access(access.metadata(), access.access_token())?;
                registry.refresh_roster().await?
            }
            other => other?,
        };
        let state = match snapshot.membership {
            LocalMembership::Active => "registry_active",
            LocalMembership::NotMember => "not_member",
            LocalMembership::Revoked => "revoked",
        };
        self.publish(state);
        if let Ok(mut s) = self.status.lock() {
            s.roster_height = Some(snapshot.verified.checkpoint.height);
            s.membership = Some(state.into());
        }
        self.save_roster(access.authority(), access.subject_hash(), &snapshot)?;
        if snapshot.membership == LocalMembership::Active {
            let registry = registry.clone();
            let mut network = match self.network.take() {
                Some(network) => network,
                None => node::Network::bind(self, Some(&registry)).await?,
            };
            let scope = self.scope(access.authority(), access.subject_hash(), &snapshot);
            let refreshed = network.refresh(self, scope, registry.clone(), &snapshot);
            self.network = Some(network);
            refreshed?;
            self.restore_offer(&snapshot).await?;
        } else {
            if let Some(mut network) = self.network.take() {
                network.stop().await?;
            }
            if let Ok(mut status) = self.status.lock()
                && let Some(view) = &mut status.network
            {
                view.state = state.into();
            }
        }
        self.operation.set(Phase::Idle)?;
        Ok(())
    }
}
