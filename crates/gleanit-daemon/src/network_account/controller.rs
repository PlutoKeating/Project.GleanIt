use super::operation::{Operation, Phase};
use super::*;
#[path = "ingress.rs"]
pub(super) mod ingress;
#[path = "node.rs"]
pub(super) mod node;
#[path = "pairing.rs"]
pub(super) mod pairing;
#[path = "revocation.rs"]
mod revocation;
use crate::{
    account_session::{AccountSession, SessionAuthorization, SessionError},
    daemon::SharedDaemonCore,
    registry_lease::RegistryView,
};
use gleanit_crypto::{
    DeviceIdentity, hex_encode,
    roster::{Checkpoint, verify_prefix},
};
use gleanit_fabric::{
    LeaseWitnessBackend,
    metadata::{AccountAccess, DefaultAgent, EnrollmentRequest, MetadataClient, MetadataError},
    registry_witness::{LocalMembership, RegistryPinStore, RegistryWitness},
};
use rand_core::{OsRng, RngCore};
use std::{
    fs,
    path::PathBuf,
    sync::Weak,
    time::{Duration, Instant},
};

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
    view: RegistryView,
    registry: Option<Arc<RegistryWitness>>,
    status: Arc<Mutex<Status>>,
    network: Option<node::Network>,
    pair_installed: std::collections::BTreeMap<String, Checkpoint>,
    ingress: std::collections::BTreeMap<String, ingress::SourceSlot>,
}
pub(crate) fn start(
    core: &Arc<SharedDaemonCore>,
    view: RegistryView,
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
        ingress: Vec::new(),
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
        view,
        registry: None,
        status: status.clone(),
        network: None,
        pair_installed: Default::default(),
        ingress: Default::default(),
    };
    actor.refresh_pair_view()?;
    actor.refresh_ingress_view()?;
    let (tx, mut rx) = tokio::sync::mpsc::channel::<Request>(8);
    let (cancel, mut cancellations) = tokio::sync::mpsc::channel::<Request>(8);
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
                            if let Err(e) = actor.refresh_pair_view() { actor.failed(&e); }
                            if let Err(e) = actor.drain_ingress_business() { actor.failed(&e); }
                            if actor.session.is_some()
                                && let Err(e) = actor.sync_groups(None).await
                            {
                                eprintln!("gleanitd group sync: {e}");
                            }
                            if actor.session.is_some() && actor.attempt.is_none() && actor.operation.status().is_none() {
                                match perform(&mut actor, Command::Refresh, &mut cancellations).await {
                                    Outcome::Done(Err(e)) => actor.failed(&e),
                                    Outcome::Cancelled(cancel) => finish_cancel(&mut actor, &mut rx, cancel),
                                    Outcome::Done(Ok(_)) => {},
                                }
                            }
                        }
                        request = rx.recv() => {
                            let Some(request) = request else { break };
                            let result = match perform(&mut actor, request.command, &mut cancellations).await {
                                Outcome::Done(result) => {
                                    if let Err(ref e) = result { actor.failed(e); }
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
            actor.view.clear();
            if let Err(e) = actor.reset_ingress().await { eprintln!("gleanitd ingress shutdown: {e}"); }
            if let Some(mut network) = actor.network.take() && let Err(e) = network.stop().await { eprintln!("gleanitd peer shutdown: {e}"); }
        });
    }).map_err(|_| error("thread unavailable"))?;
    Ok((
        Controller { tx, cancel, status },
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
        self.view.clear();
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
        self.view.clear();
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
    async fn sync_groups(&mut self, only: Option<&str>) -> Result<()> {
        let core = self.core.upgrade().ok_or_else(|| error("stopped"))?;
        let rooms = core.group_room_ids()?;
        for room in rooms {
            if only.is_some_and(|wanted| wanted != room) {
                continue;
            }
            let Some(plan) = core.group_sync_plan(&room)? else {
                continue;
            };
            if let Ok(addr) = plan.backend.context.node.node.endpoint_addr() {
                let candidates: Vec<String> = addr.ip_addrs().map(ToString::to_string).collect();
                let _ = plan.backend.publish_presence(&room, candidates).await;
            }
            let _ = plan.backend.presence(&room).await;
            let fetched = match plan.backend.fetch(&plan.plan).await {
                Ok(fetched) => fetched,
                Err(error) => {
                    eprintln!("gleanitd group sync {room}: {error}");
                    continue;
                }
            };
            let prepared = crate::group::PreparedSync {
                room_id: plan.room_id.clone(),
                commits: fetched.commits,
                head_group_seq: fetched.head.seq,
                after_seq: fetched.after_seq,
                backend: plan.backend.clone(),
                waiting: fetched.waiting,
            };
            core.apply_group_prepared(prepared)?;
            if let Some(owner) = core.group_owner_plan(&room)? {
                let published =
                    crate::group::GroupRoomRuntime::publish_owner_commit_async(&owner).await;
                core.finish_group_owner_commit(owner, published)?;
            }
        }
        Ok(())
    }

    async fn command(&mut self, command: Command) -> Result<Reply> {
        self.expire();
        match command {
            Command::Pair(command) => return Box::pin(self.pair_command(command)).await,
            Command::Ingress(command) => return Box::pin(self.ingress_command(command)).await,
            Command::GroupSync { room } => Box::pin(self.sync_groups(room.as_deref())).await?,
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
        }
        self.reply()
    }

    async fn reconcile(&mut self, passphrase: Option<&str>, mutation: bool) -> Result<()> {
        let result = Box::pin(self.reconcile_inner(passphrase, mutation)).await;
        if result.is_err() {
            self.reset_ingress().await?;
        }
        result
    }

    async fn reconcile_inner(&mut self, passphrase: Option<&str>, mutation: bool) -> Result<()> {
        // Durable local cleanup/replay is not contingent on any account request,
        // remote page or lease. The reviewed engine repeats it between peer turns.
        self.core
            .upgrade()
            .ok_or_else(|| error("stopped"))?
            .resync_sea_from_spine()?;
        let session = self
            .session
            .as_ref()
            .ok_or_else(|| error("auth_required"))?;
        let mut access = session.access().await.map_err(session_error)?;
        let profile = session.profile();
        let metadata = MetadataClient::new(&profile.config, profile.custom_ca_der.as_deref())
            .map_err(metadata_error)?;
        let default = match metadata.default_agent(&borrowed(&access)).await {
            Err(MetadataError::AuthRequired) => {
                access = session
                    .refresh_rejected(access.generation())
                    .await
                    .map_err(session_error)?;
                metadata
                    .default_agent(&borrowed(&access))
                    .await
                    .map_err(metadata_error)?
            }
            other => other.map_err(metadata_error)?,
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
            self.view.clear();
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
            DefaultAgent::Absent {} => true,
            DefaultAgent::Pending {
                agent_id,
                root_key_hex,
                ..
            }
            | DefaultAgent::Registered {
                agent_id,
                root_key_hex,
                ..
            } => {
                if *agent_id != self.agent || *root_key_hex != hex_encode(&self.root) {
                    self.registry = None;
                    self.view.clear();
                    self.publish("pairing_required");
                    self.restore_receiver().await?;
                    return Ok(());
                }
                matches!(default, DefaultAgent::Pending { .. })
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
            let bytes = fs::read(&path).map_err(|_| error("local enrollment proof required"))?;
            let request: EnrollmentRequest =
                serde_json::from_slice(&bytes).map_err(|_| error("enrollment integrity"))?;
            let proof = verify_prefix(
                &access.subject_hash(),
                self.agent,
                &self.root,
                &Checkpoint::default(),
                std::slice::from_ref(&request.genesis),
            )?;
            session
                .confirm_pin(self.agent, self.root, proof.checkpoint)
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
                access.access_token().into(),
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
        // Every peer reads the roster before the lease attempt. Lease refusal does
        // not turn a verified standby member into an unverified or empty roster.
        self.view.clear();
        if snapshot.membership == LocalMembership::Active {
            let registry = registry.clone();
            let mut network = match self.network.take() {
                Some(network) => network,
                None => node::Network::bind(self, Some(&registry)).await?,
            };
            let refreshed = network.refresh(self, &access, registry.clone(), &snapshot);
            self.network = Some(network);
            refreshed?;
            self.restore_offer(&snapshot).await?;
            self.install_ingress(&access).await?;
            let session = self.session.clone().ok_or_else(|| error("auth_required"))?;
            let access = session.access().await.map_err(session_error)?;
            registry.update_access(access.metadata(), access.access_token())?;
            let start = Instant::now();
            match registry
                .acquire_lease(self.agent, self.device.device_id(), 0, 20_000)
                .await
            {
                Ok(grant) => {
                    self.view.set(grant.clone(), start);
                    self.refresh_ingress(&access, &snapshot, &grant, start)
                        .await?;
                }
                Err(GleanItError::CredentialRejected { .. }) => {
                    self.stop_ingress().await?;
                    let _ = session
                        .refresh_rejected(access.generation())
                        .await
                        .map_err(session_error)?;
                }
                Err(_) => {
                    self.stop_ingress().await?;
                } // actual lease refusal fences source I/O
            }
        } else {
            self.reset_ingress().await?;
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
