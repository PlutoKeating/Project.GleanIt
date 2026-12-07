//! The sole account runtime owns endpoints and all sync/discovery jobs.
use super::*;
use crate::fabric::peer_engine::{PeerEngine, PeerSyncState};
use gleanit_fabric::{
    EndpointAddr, PeerPathKind, peer_keys::KeyScope, registry_witness::RegistrySnapshot,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PeerView {
    pub device_id: gleanit_types::DeviceId,
    pub path: PeerPathKind,
    pub sync: String,
    pub error: Option<String>,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NetworkStatus {
    pub state: String,
    pub endpoint_id: String,
    pub peers: Vec<PeerView>,
    pub missing_keys: usize,
}
pub(super) struct Network {
    pub direct: Arc<crate::fabric::RegistryDirect>,
    pub engine: Option<Arc<PeerEngine>>,
    checkpoint: Option<Checkpoint>,
    targets: Arc<Mutex<(u64, BTreeMap<gleanit_types::DeviceId, EndpointAddr>)>>,
    jobs: tokio::task::JoinSet<()>,
}
impl Network {
    pub async fn bind(actor: &Actor, registry: Option<&Arc<RegistryWitness>>) -> Result<Self> {
        let profile = actor
            .session
            .as_ref()
            .ok_or_else(|| error("auth_required"))?
            .profile();
        let core = actor.core.upgrade().ok_or_else(|| error("stopped"))?;
        let direct = crate::fabric::RegistryDirect::bind(
            &core,
            registry,
            &profile.config,
            profile.custom_ca_der.as_deref(),
        )
        .await?;
        core.set_account_direct(direct.clone());
        if let Some(session) = &actor.session {
            let access = session
                .access()
                .await
                .map_err(|_| error("account session unavailable"))?;
            let material = Arc::new(crate::group_backend::GroupMaterialStore::new(&actor.home));
            let view = Arc::new(std::sync::RwLock::new(
                crate::group_backend::GroupAuthorizationView::default(),
            ));
            direct
                .node
                .install_group_handler(Arc::new(crate::group_backend::GroupMaterialHandler::new(
                    view.clone(),
                    material.clone(),
                )))
                .map_err(|_| error("group handler unavailable"))?;
            let state = crate::group_backend::GroupSyncState::load(&actor.home)?;
            let context = crate::group_backend::GroupSyncContext {
                session: session.clone(),
                device: actor.device.clone(),
                agent: actor.agent,
                root: actor.root,
                node: direct.clone(),
                material,
                view,
                addresses: Arc::new(std::sync::Mutex::new(std::collections::BTreeMap::new())),
            };
            core.attach_group_backend(Some(Arc::new(crate::group_backend::GroupBackend::new(
                context,
                access.authority(),
                access.subject_hash(),
                state,
            ))))?;
        }
        let endpoint_id = hex_encode(direct.node.endpoint_id()?.as_bytes());
        actor
            .status
            .lock()
            .map_err(|_| error("status unavailable"))?
            .network = Some(Box::new(NetworkStatus {
            state: "waiting_direct".into(),
            endpoint_id,
            peers: vec![],
            missing_keys: 0,
        }));
        Ok(Self {
            direct,
            engine: None,
            checkpoint: None,
            targets: Arc::new(Mutex::new((0, BTreeMap::new()))),
            jobs: tokio::task::JoinSet::new(),
        })
    }
    pub fn refresh(
        &mut self,
        actor: &Actor,
        access: &crate::account_session::AccountAccess,
        registry: Arc<RegistryWitness>,
        snapshot: &RegistrySnapshot,
    ) -> Result<()> {
        let scope = KeyScope {
            authority: access.authority(),
            subject: access.subject_hash(),
            agent_id: actor.agent,
            checkpoint: snapshot.verified.checkpoint.clone(),
        };
        let changed = self.checkpoint.as_ref() != Some(&scope.checkpoint);
        if !changed {
            return Ok(());
        }
        let core = actor.core.upgrade().ok_or_else(|| error("stopped"))?;
        match &self.engine {
            Some(engine) => engine.refresh(scope.clone(), snapshot.entries.to_vec())?,
            None => {
                self.engine = Some(Arc::new(PeerEngine::for_account(
                    actor.home.clone(),
                    core.clone(),
                    access,
                    scope.checkpoint.clone(),
                    snapshot.entries.to_vec(),
                )?))
            }
        }
        let engine = self
            .engine
            .as_ref()
            .ok_or_else(|| error("peer engine unavailable"))?;
        engine.install(&self.direct.node)?;
        {
            let state = core.state.lock().map_err(|_| error("state unavailable"))?;
            self.direct
                .node
                .sync_membership(state.kernel.spine().epoch_ring())?;
        }
        let mut peers = BTreeMap::new();
        for (&device, keys) in &snapshot.verified.active {
            if device == actor.device.device_id() {
                continue;
            }
            peers.insert(device, address(&hex_encode(&keys.ed25519_pubkey), &[])?);
        }
        {
            let mut targets = self
                .targets
                .lock()
                .map_err(|_| error("peer targets unavailable"))?;
            targets.0 += 1;
            targets.1 = peers;
        }
        self.checkpoint = Some(scope.checkpoint);
        if self.jobs.is_empty() {
            let node = self.direct.node.clone();
            self.jobs.spawn_local(async move {
                node.coordinate_direct(registry).await;
            });
            let direct = self.direct.clone();
            let engine = engine.clone();
            let targets = self.targets.clone();
            let status = actor.status.clone();
            self.jobs.spawn_local(async move {
                while let Some((generation, mut discovered)) =
                    targets.lock().ok().map(|s| s.clone())
                {
                    // The restricted key channel intentionally refuses discovery
                    // or relay fallback. Give it only the actual DirectIp already
                    // proven by this node's authenticated connection directory.
                    for peer in direct.node.peer_statuses() {
                        if let PeerPathKind::DirectIp { addr, .. } = peer.path
                            && let Some(target) = discovered.get_mut(&peer.device_id)
                            && hex_encode(target.id.as_bytes()) == peer.endpoint_id_hex
                        {
                            *target = target.clone().with_ip_addr(addr);
                        }
                    }
                    // sync_all replays durable local work even with no reachable
                    // peer. It never waits for a cloud lease or a fresh remote page.
                    let round = engine
                        .sync_all(&direct.node, &discovered, crate::daemon::now_unix_ms())
                        .await;
                    if targets.lock().is_ok_and(|s| s.0 == generation) {
                        let paths: BTreeMap<_, _> = direct
                            .node
                            .peer_statuses()
                            .into_iter()
                            .map(|p| (p.device_id, p.path))
                            .collect();
                        let mut rows = Vec::new();
                        let mut missing = 0;
                        let mut complete = false;
                        let state = match round {
                            Ok(round) => {
                                missing = round.missing_keys;
                                for (device, result) in round.peers {
                                    let (sync, failure) = match result {
                                        Ok(PeerSyncState::Synced) => ("synced", None),
                                        Ok(PeerSyncState::Syncing) => ("syncing", None),
                                        Ok(PeerSyncState::KeysPending) => ("keys_pending", None),
                                        Ok(PeerSyncState::WaitingDirect) => {
                                            ("waiting_direct", None)
                                        }
                                        Err(e) => (
                                            "waiting_direct",
                                            Some(
                                                e.detail().unwrap_or(e.code().as_str()).to_string(),
                                            ),
                                        ),
                                    };
                                    rows.push(PeerView {
                                        device_id: device,
                                        path: paths
                                            .get(&device)
                                            .cloned()
                                            .unwrap_or(PeerPathKind::Disconnected),
                                        sync: sync.into(),
                                        error: failure,
                                    });
                                }
                                complete = !rows.is_empty()
                                    && missing == 0
                                    && rows.iter().all(|r| {
                                        r.sync == "synced"
                                            && matches!(r.path, PeerPathKind::DirectIp { .. })
                                    });
                                if complete {
                                    "synced"
                                } else if missing > 0 {
                                    "keys_pending"
                                } else if rows.is_empty()
                                    || rows
                                        .iter()
                                        .any(|r| !matches!(r.path, PeerPathKind::DirectIp { .. }))
                                {
                                    "waiting_direct"
                                } else {
                                    "syncing"
                                }
                            }
                            Err(_) => "integrity_failed",
                        };
                        direct.record_sync(discovered.len(), complete);
                        if let Ok(mut status) = status.lock()
                            && let Some(view) = &mut status.network
                        {
                            view.state = state.into();
                            view.peers = rows;
                            view.missing_keys = missing;
                        }
                    }
                    tokio::time::sleep(Duration::from_millis(500)).await;
                }
            });
        }
        Ok(())
    }
    pub async fn stop(&mut self) -> Result<()> {
        let started = Instant::now();
        self.jobs.shutdown().await;
        shutdown_elapsed("peer_sync_discovery_join", started);
        let started = Instant::now();
        let disabled = self
            .engine
            .take()
            .map(|engine| engine.uninstall(&self.direct.node))
            .transpose();
        shutdown_elapsed("peer_handler_uninstall", started);
        let started = Instant::now();
        self.direct.node.shutdown().await;
        shutdown_elapsed("bootstrap_data_endpoints_close", started);
        disabled.map(|_| ())
    }
    pub fn candidates(&self) -> Result<Vec<String>> {
        Ok(self
            .direct
            .node
            .endpoint_addr()?
            .ip_addrs()
            .copied()
            .filter(|a| {
                a.port() > 0
                    && match a {
                        std::net::SocketAddr::V4(v) => {
                            matches!(v.ip().octets()[0], 1..=126 | 128..=223)
                        }
                        std::net::SocketAddr::V6(v) => {
                            v.scope_id() == 0
                                && !v.ip().is_loopback()
                                && !v.ip().is_unspecified()
                                && !v.ip().is_multicast()
                                && !v.ip().is_unicast_link_local()
                                && v.ip().to_ipv4_mapped().is_none()
                        }
                    }
            })
            .take(8)
            .map(|a| a.to_string())
            .collect())
    }
}
pub(super) fn address(key: &str, candidates: &[String]) -> Result<EndpointAddr> {
    let mut addr = EndpointAddr::new(key.parse().map_err(|_| error("invalid peer key"))?);
    for candidate in candidates {
        addr = addr.with_ip_addr(
            candidate
                .parse::<std::net::SocketAddr>()
                .map_err(|_| error("invalid peer candidate"))?,
        );
    }
    Ok(addr)
}
