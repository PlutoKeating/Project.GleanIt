//! Public source configuration; the Account Actor owns runtime installation.
use super::*;
use crate::ingress_runtime::{IngressRouter, IngressRuntime, Lease, SourceConfig, SourceIdentity};
use gleanit_fabric::{
    LeaseWitnessRecord, ingress_peer::IngressScope, registry_witness::RegistrySnapshot,
};
use serde::{Deserialize, Serialize};

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SourceInput {
    pub name: String,
    pub identity: SourceIdentity,
    #[serde(default)]
    pub source_id: Option<String>,
    pub workspace_dir: PathBuf,
    #[serde(default)]
    pub verifier_dag: Option<gleanit_kernel::CleanRoomVerifierDag>,
    #[serde(default)]
    pub credential: Option<String>,
    #[serde(default)]
    pub transport: Option<SourceTransport>,
}
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SourceTransport {
    pub api_origin: String,
    #[serde(default)]
    pub websocket_origins: Vec<String>,
    #[serde(default)]
    pub ca_der: Vec<Vec<u8>>,
}
impl SourceTransport {
    pub(crate) fn build(&self) -> Result<gleanit_channels::connectors::TransportConfig> {
        gleanit_channels::connectors::TransportConfig::new(
            &self.api_origin,
            &self
                .websocket_origins
                .iter()
                .map(String::as_str)
                .collect::<Vec<_>>(),
            self.ca_der.clone(),
        )
        .map_err(|_| error("invalid trusted ingress transport"))
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(tag = "operation", rename_all = "snake_case", deny_unknown_fields)]
pub enum IngressCommand {
    Configure { input: Box<SourceInput> },
    Status { name: Option<String> },
    Result { business_id: String },
    Disable { name: String },
}
impl std::fmt::Debug for IngressCommand {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("IngressCommand([REDACTED])")
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceView {
    pub name: String,
    pub source_id: String,
    pub identity: SourceIdentity,
    pub state: String,
}

/// Public view of one admitted ingress business item and its managed run.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct IngressResultView {
    pub business_id: String,
    pub source_id: String,
    pub phase: String,
    pub spine_device: Option<DeviceId>,
    pub spine_seq: Option<u64>,
    pub run_id: Option<gleanit_types::RunId>,
    pub run_status: Option<String>,
    pub final_text: Option<String>,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct StoredSource {
    pub name: String,
    pub config: SourceConfig,
    pub workspace_dir: PathBuf,
    #[serde(default)]
    pub verifier_dag: Option<gleanit_kernel::CleanRoomVerifierDag>,
    pub enabled: bool,
    pub credential: Option<String>,
    pub transport: Option<SourceTransport>,
}
impl StoredSource {
    pub(crate) fn view(&self) -> SourceView {
        SourceView {
            name: self.name.clone(),
            source_id: self.config.source_id.clone(),
            identity: self.config.identity.clone(),
            state: if !self.enabled {
                "disabled"
            } else if self.credential.as_ref().is_none_or(String::is_empty) {
                "waiting_credentials"
            } else {
                "waiting_lease"
            }
            .into(),
        }
    }
}

pub(super) struct SourceSlot {
    config: StoredSource,
    runtime: Arc<IngressRuntime>,
    leases: tokio::sync::watch::Sender<Option<Lease>>,
    task: Option<tokio::task::JoinHandle<crate::ingress_runtime::Result<()>>>,
    state: String,
}

fn source_outcome_state(outcome: &crate::ingress_runtime::Result<()>) -> &'static str {
    match outcome {
        Err(crate::ingress_runtime::Error::WaitingMaterial) => "waiting_material",
        Err(crate::ingress_runtime::Error::WaitingCredentials) => "waiting_credentials",
        Err(crate::ingress_runtime::Error::Metadata(MetadataError::AuthRequired)) => {
            "auth_required"
        }
        Err(crate::ingress_runtime::Error::Metadata(_)) => "metadata_error",
        Err(crate::ingress_runtime::Error::WaitingLease) | Ok(()) => "waiting_lease",
        Err(_) => "source_error",
    }
}

/// Inbox terminal state for an admission outcome; `None` while the core is not done.
fn inbox_terminal(
    phase: crate::daemon::AdmissionPhase,
) -> Option<gleanit_channels::inbox::BusinessState> {
    match phase {
        crate::daemon::AdmissionPhase::Complete => {
            Some(gleanit_channels::inbox::BusinessState::Complete)
        }
        crate::daemon::AdmissionPhase::DeadLetter => {
            Some(gleanit_channels::inbox::BusinessState::DeadLetter)
        }
        _ => None,
    }
}

/// Record a core outcome on an Unknown inbox item. A failure leaves it Unknown, and the
/// next drain retries through lookup only.
fn reconcile(slot: &SourceSlot, id: &str, terminal: gleanit_channels::inbox::BusinessState) {
    if let Err(error) = slot.runtime.reconcile_business(id, terminal) {
        eprintln!("[ingress] stage=RECONCILE_BUSINESS_FAILED error={error:?}");
    }
}

impl Actor {
    pub(super) fn refresh_ingress_view(&self) -> Result<()> {
        let core = self.core.upgrade().ok_or_else(|| error("stopped"))?;
        let sources = core.ingress_sources()?;
        self.status
            .lock()
            .map_err(|_| error("status unavailable"))?
            .ingress = sources
            .iter()
            .map(|source| {
                let mut view = source.view();
                if let Some(slot) = self.ingress.get(&source.name) {
                    view.state = slot.state.clone();
                }
                view
            })
            .collect();
        Ok(())
    }

    /// Send cancellation to every source first; retain JoinHandle ownership in
    /// the Actor while awaiting, including if this stop future is itself cancelled.
    pub(super) async fn stop_ingress(&mut self) -> Result<()> {
        for slot in self.ingress.values_mut() {
            slot.leases.send_replace(None);
        }
        let mut failed = false;
        for slot in self.ingress.values_mut() {
            if let Some(task) = slot.task.as_mut() {
                failed |= task.await.is_err();
            }
            slot.task = None;
            slot.state = slot.config.view().state;
        }
        self.refresh_ingress_view()?;
        if failed {
            return Err(error("ingress source task failed"));
        }
        Ok(())
    }

    pub(super) async fn reset_ingress(&mut self) -> Result<()> {
        self.stop_ingress().await?;
        if let Some(network) = &self.network {
            network
                .direct
                .node
                .remove_ingress_handler()
                .map_err(|_| error("ingress handler removal failed"))?;
        }
        self.ingress.clear();
        self.refresh_ingress_view()
    }

    /// Authorized standby peers keep their single Inbox/router even without the
    /// source lease, so an existing durable replica remains available to recover.
    pub(super) async fn install_ingress(
        &mut self,
        access: &crate::account_session::AccountAccess,
    ) -> Result<()> {
        let core = self.core.upgrade().ok_or_else(|| error("stopped"))?;
        let sources = core.ingress_sources()?;
        if sources.len() != self.ingress.len()
            || sources.iter().any(|source| {
                self.ingress
                    .get(&source.name)
                    .is_none_or(|slot| slot.config != *source)
            })
        {
            self.reset_ingress().await?;
            let scope = IngressScope {
                authority: access.authority(),
                owner: access.subject_hash(),
                agent_id: self.agent,
                root_verifying_key: self.root,
            };
            let mut router = IngressRouter::new(scope.clone());
            for source in sources {
                let base = self.home.join("fabric/ingress");
                gleanit_harness::ensure_secure_private_dir(&base, Some(&self.home))?;
                let dir = base.join(&source.config.source_id);
                gleanit_harness::ensure_secure_private_dir(&dir, Some(&self.home))?;
                let runtime = IngressRuntime::open(
                    &dir.join("inbox.sqlite"),
                    access,
                    scope.clone(),
                    self.device.clone(),
                    source.config.clone(),
                )
                .map_err(|_| error("ingress Inbox binding failed"))?;
                router
                    .add(runtime.clone())
                    .map_err(|_| error("ingress source collision"))?;
                let (leases, _) = tokio::sync::watch::channel(None);
                let state = source.view().state;
                self.ingress.insert(
                    source.name.clone(),
                    SourceSlot {
                        config: source,
                        runtime,
                        leases,
                        task: None,
                        state,
                    },
                );
            }
            if let Some(network) = &self.network {
                Arc::new(router)
                    .install(&network.direct.node)
                    .map_err(|_| error("ingress router install failed"))?;
            }
        }
        self.refresh_ingress_view()
    }

    pub(super) async fn refresh_ingress(
        &mut self,
        access: &crate::account_session::AccountAccess,
        snapshot: &RegistrySnapshot,
        grant: &LeaseWitnessRecord,
        requested_at: Instant,
    ) -> Result<()> {
        let account = self.session.clone().ok_or_else(|| error("auth_required"))?;
        let profile = account.profile();
        let metadata = Arc::new(
            MetadataClient::new(&profile.config, profile.custom_ca_der.as_deref())
                .map_err(metadata_error)?,
        );
        for slot in self.ingress.values_mut() {
            if let Some(task) = slot.task.as_mut().filter(|task| task.is_finished()) {
                let outcome = task
                    .await
                    .map_err(|_| error("ingress source task failed"))?;
                slot.task = None;
                slot.state = source_outcome_state(&outcome).into();
                if let Err(crate::ingress_runtime::Error::Metadata(e)) = outcome {
                    return Err(metadata_error(e));
                }
            }
            if !slot.config.enabled {
                slot.state = "disabled".into();
                continue;
            }
            let Some(secret) = slot
                .config
                .credential
                .as_ref()
                .filter(|secret| !secret.is_empty())
            else {
                slot.state = "waiting_credentials".into();
                continue;
            };
            if slot.state == "waiting_material" {
                let network = self
                    .network
                    .as_ref()
                    .ok_or_else(|| error("waiting_direct"))?;
                let recovery = async {
                    for peer in network.direct.node.peer_statuses() {
                        if !peer.authorized
                            || !snapshot.verified.active.contains_key(&peer.device_id)
                        {
                            continue;
                        }
                        if let gleanit_fabric::PeerPathKind::DirectIp { addr, .. } = peer.path {
                            let address =
                                node::address(&peer.endpoint_id_hex, &[addr.to_string()])?;
                            match slot
                                .runtime
                                .recover_floor(
                                    access,
                                    &metadata,
                                    snapshot,
                                    &network.direct.node,
                                    address,
                                )
                                .await
                            {
                                Ok(()) => return Ok::<bool, GleanItError>(true),
                                Err(crate::ingress_runtime::Error::Metadata(e)) => {
                                    return Err(metadata_error(e));
                                }
                                Err(
                                    crate::ingress_runtime::Error::Peer(_)
                                    | crate::ingress_runtime::Error::WaitingMaterial,
                                ) => (),
                                Err(_) => return Err(error("ingress floor installation rejected")),
                            }
                        }
                    }
                    Ok(false)
                };
                match tokio::time::timeout(Duration::from_secs(3), recovery).await {
                    Ok(Ok(true)) => (),
                    Ok(Err(error)) => return Err(error),
                    Ok(Ok(false)) | Err(_) => continue,
                }
            }
            let lease = slot
                .runtime
                .verify_lease(access, &metadata, snapshot, grant, requested_at)
                .await
                .map_err(|e| match e {
                    crate::ingress_runtime::Error::Metadata(e) => metadata_error(e),
                    _ => error("ingress lease verification failed"),
                })?;
            slot.leases.send_replace(Some(lease));
            if slot.task.is_none() {
                let runtime = slot.runtime.clone();
                let account = account.clone();
                let metadata = metadata.clone();
                let receiver = slot.leases.subscribe();
                let credentials = crate::ingress_runtime::Credentials::new(secret.clone());
                let transport = slot
                    .config
                    .transport
                    .as_ref()
                    .map(SourceTransport::build)
                    .transpose()?;
                let status = self.status.clone();
                let name = slot.config.name.clone();
                slot.task = Some(tokio::task::spawn_local(async move {
                    let outcome = runtime
                        .serve(&account, &metadata, receiver, Some(credentials), transport)
                        .await;
                    if let Ok(mut status) = status.lock()
                        && let Some(view) = status.ingress.iter_mut().find(|view| view.name == name)
                    {
                        view.state = source_outcome_state(&outcome).into();
                    }
                    outcome
                }));
                // This names the running task, not a proven platform handshake.
                slot.state = "source_task_running".into();
            }
        }
        self.refresh_ingress_view()
    }

    /// Drain locally persisted inbound business items into the existing core
    /// writer, one managed host run per stable business id. Source ACK is fully
    /// independent: failures here leave the item Unknown for lookup, never replay.
    pub(super) fn drain_ingress_business(&mut self) -> Result<()> {
        if self.ingress.is_empty() {
            return Ok(());
        }
        let Some(core) = self.core.upgrade() else {
            return Ok(());
        };
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|elapsed| elapsed.as_millis() as u64)
            .unwrap_or(0);
        for slot in self.ingress.values() {
            if !slot.config.enabled {
                continue;
            }
            let mut after: Option<String> = None;
            while let Ok(jobs) = slot.runtime.jobs(after.as_deref(), 16) {
                let Some(last) = jobs.last() else { break };
                after = Some(last.business_id.clone());
                let count = jobs.len();
                for item in jobs {
                    match item.state {
                        gleanit_channels::inbox::BusinessState::Pending => {}
                        gleanit_channels::inbox::BusinessState::Unknown => {
                            // Lookup only: an outcome already recorded by the core is
                            // copied into the inbox; nothing is dispatched again.
                            match core.lookup_ingress(&item.business_id) {
                                Ok(Some(admission)) => {
                                    if let Some(terminal) = inbox_terminal(admission.phase) {
                                        reconcile(slot, &item.business_id, terminal);
                                    }
                                }
                                Ok(None) => {}
                                Err(error) => {
                                    eprintln!("[ingress] stage=LOOKUP_FAILED error={error}");
                                }
                            }
                            continue;
                        }
                        _ => continue,
                    }
                    let target = crate::daemon::IngressTarget {
                        source_id: slot.config.config.source_id.clone(),
                        workspace_dir: slot.config.workspace_dir.clone(),
                        verifier_dag: slot.config.verifier_dag.clone(),
                    };
                    let envelope = {
                        let state = match core.state.lock() {
                            Ok(state) => state,
                            Err(_) => continue,
                        };
                        match slot
                            .runtime
                            .normalize_business(&state.channels, &item, now_ms)
                        {
                            Ok(envelope) => envelope,
                            Err(_) => continue,
                        }
                    };
                    let Ok(admission) =
                        core.accept_ingress(&item.business_id, item.kind, &envelope, &target)
                    else {
                        continue;
                    };
                    if admission.phase != crate::daemon::AdmissionPhase::Ready {
                        // Edits are admitted straight to Complete. The inbox only moves
                        // Pending -> Unknown -> terminal, so take the same two steps.
                        if let Some(terminal) = inbox_terminal(admission.phase) {
                            if let Err(error) = slot.runtime.begin_business(&item.business_id) {
                                eprintln!("[ingress] stage=BEGIN_BUSINESS_FAILED error={error:?}");
                                continue;
                            }
                            reconcile(slot, &item.business_id, terminal);
                        }
                        continue;
                    }
                    if slot.runtime.begin_business(&item.business_id).is_err() {
                        eprintln!("[ingress] stage=BEGIN_BUSINESS_FAILED");
                        continue;
                    }
                    match core.dispatch_ingress(&item.business_id) {
                        Ok(done) => {
                            let terminal = if done.phase == crate::daemon::AdmissionPhase::Complete
                            {
                                gleanit_channels::inbox::BusinessState::Complete
                            } else {
                                gleanit_channels::inbox::BusinessState::DeadLetter
                            };
                            reconcile(slot, &item.business_id, terminal);
                        }
                        Err(error) => {
                            // Host outcome unknown: keep durable Unknown for lookup.
                            eprintln!("[ingress] stage=DISPATCH_FAILED error={error}");
                        }
                    }
                }
                if count < 16 {
                    break;
                }
            }
        }
        Ok(())
    }

    pub(super) async fn ingress_command(&mut self, command: IngressCommand) -> Result<Reply> {
        match command {
            IngressCommand::Status { name } => {
                self.refresh_ingress_view()?;
                let mut views = self
                    .status
                    .lock()
                    .map_err(|_| error("status unavailable"))?
                    .ingress
                    .clone();
                if let Some(name) = name {
                    views.retain(|view| view.name == name);
                }
                Ok(Reply::Ingress(views))
            }
            IngressCommand::Configure { input } => {
                if !self.adoption.permits_normal_network() {
                    return Err(error("adoption_awaiting_pin"));
                }
                self.reconcile(None, false).await?;
                if self
                    .status
                    .lock()
                    .map_err(|_| error("status unavailable"))?
                    .membership
                    .as_deref()
                    != Some("registry_active")
                {
                    return Err(error(
                        "active account membership required for ingress configuration",
                    ));
                }
                let core = self.core.upgrade().ok_or_else(|| error("stopped"))?;
                self.reset_ingress().await?;
                let saved = core.configure_ingress(*input)?;
                self.reconcile(None, false).await?;
                self.refresh_ingress_view()?;
                Ok(Reply::Ingress(vec![saved.view()]))
            }
            IngressCommand::Disable { name } => {
                let core = self.core.upgrade().ok_or_else(|| error("stopped"))?;
                self.reset_ingress().await?;
                let saved = core.disable_ingress(&name)?;
                self.refresh_ingress_view()?;
                Ok(Reply::Ingress(vec![saved.view()]))
            }
            IngressCommand::Result { business_id } => {
                let core = self.core.upgrade().ok_or_else(|| error("stopped"))?;
                let result = core.ingress_result(&business_id)?;
                Ok(Reply::IngressResult(result))
            }
        }
    }
}
