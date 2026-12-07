//! Restricted material exchanges for the account actor. No OAuth or Hub client.
use gleanit_crypto::{AccountRootKey, DevicePublicRecord, roster::RosterEntry};
use gleanit_fabric::{
    FabricNode,
    peer_keys::{
        KeyPage, KeyRequest, KeyScope, PairAck, PairingPermit, PeerKeyContext, PeerKeyHandler,
    },
};
use gleanit_spine::{MaterializedStore, RusqliteWalStore, SpineEngine};
use gleanit_types::{GleanItError, Result};
use std::{
    collections::BTreeMap,
    path::PathBuf,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use crate::daemon::{now_unix_ms, write_private_file_atomic};
use crate::peer_key_material::{
    ApprovedPair, PageBuilder, PreparedPairRoot, SourceBinding, VerifiedMaterial, prepare_pair_root,
};

mod drive;
mod progress;
mod root_state;
mod sync;
pub use progress::PeerSyncLimits;
pub use sync::{
    DirectPairReady, PairReception, PeerSyncState, SyncRound, prove_pair_direct, receive_pair,
};

#[cfg(test)]
mod production_replay_tests;

/// Public history bound to the actual local writer, never to a remote Agent hint.
pub struct BoundMaterial {
    scope: KeyScope,
    entries: Vec<RosterEntry>,
    root: [u8; 32],
    material: VerifiedMaterial,
}
impl BoundMaterial {
    pub fn from_spine<S: MaterializedStore>(
        spine: &SpineEngine<S>,
        scope: KeyScope,
        entries: Vec<RosterEntry>,
    ) -> Result<Self> {
        if spine.agent_id() != scope.agent_id {
            return Err(invalid("source_binding_mismatch"));
        }
        let root = *spine.epoch_ring().root_verifying_key();
        let material = VerifiedMaterial::new(
            SourceBinding {
                authority: scope.authority,
                subject: scope.subject,
                agent_id: spine.agent_id(),
                root,
            },
            scope.checkpoint.clone(),
            entries.clone(),
        )?;
        Ok(Self {
            scope,
            entries,
            root,
            material,
        })
    }
    pub fn scope(&self) -> &KeyScope {
        &self.scope
    }
    pub fn entries(&self) -> &[RosterEntry] {
        &self.entries
    }
    pub fn root(&self) -> &[u8; 32] {
        &self.root
    }
    pub fn material(&self) -> &VerifiedMaterial {
        &self.material
    }
}
fn invalid(detail: &str) -> GleanItError {
    GleanItError::IntegrityViolation {
        detail: detail.into(),
    }
}

/// A short borrow of the sole SQLite writer. Implementations call the operation
/// exactly once under their existing state lock; neither operation may await.
pub trait PeerSpine: Send + Sync + 'static {
    fn with_spine(
        &self,
        f: &mut dyn FnMut(&mut SpineEngine<RusqliteWalStore>) -> Result<()>,
    ) -> Result<()>;
    /// Destroy keys/materialized bodies covered by permanent tombstones, then
    /// rebuild the live conscience even when the event count has not changed.
    fn replay(&self) -> Result<()>;
    fn ingest(&self, packs: &[gleanit_crypto::SealedPackfile], now_ms: u64) -> Result<()>;
}
impl PeerSpine for crate::daemon::SharedDaemonCore {
    fn with_spine(
        &self,
        f: &mut dyn FnMut(&mut SpineEngine<RusqliteWalStore>) -> Result<()>,
    ) -> Result<()> {
        let mut state = super::lock_or_storage(&self.state)?;
        f(state.kernel.spine_mut())
    }
    fn replay(&self) -> Result<()> {
        self.resync_sea_from_spine().map(|_| ())
    }
    fn ingest(&self, packs: &[gleanit_crypto::SealedPackfile], now_ms: u64) -> Result<()> {
        let mut state = super::lock_or_storage(&self.state)?;
        gleanit_fabric::SpineSyncActor::ingest_packfiles_and_rehydrate(
            &mut state.kernel,
            packs,
            now_ms,
        )?;
        Ok(())
    }
}
fn borrow<T>(
    host: &dyn PeerSpine,
    f: impl FnOnce(&mut SpineEngine<RusqliteWalStore>) -> Result<T>,
) -> Result<T> {
    let mut call = Some(f);
    let mut output = None;
    host.with_spine(&mut |spine| {
        let f = call
            .take()
            .ok_or_else(|| invalid("writer borrow repeated"))?;
        output = Some(f(spine)?);
        Ok(())
    })?;
    output.ok_or_else(|| invalid("writer borrow omitted"))
}
struct RootDelivery {
    expires_at: u64,
    root: PreparedPairRoot,
}
struct EngineState {
    bound: BoundMaterial,
    builder: PageBuilder,
    roots: BTreeMap<String, RootDelivery>,
    stopped: bool,
}
/// Lives on the existing account Actor runtime; never creates a second session,
/// runtime or SQLite writer. The actor supplies its verified A/U and roster.
pub struct PeerEngine {
    home: PathBuf,
    source: Arc<dyn PeerSpine>,
    state: Mutex<EngineState>,
    progress: Mutex<BTreeMap<gleanit_types::DeviceId, progress::PeerRound>>,
    sync_limits: PeerSyncLimits,
    next_peer: std::sync::atomic::AtomicUsize,
}
impl PeerEngine {
    /// Controller entry: derive A/U from its freshly acquired access, and Agent
    /// from the actual writer. No token is retained or sent by this engine.
    pub fn for_account(
        home: PathBuf,
        source: Arc<dyn PeerSpine>,
        access: &crate::account_session::AccountAccess,
        checkpoint: gleanit_crypto::roster::Checkpoint,
        entries: Vec<RosterEntry>,
    ) -> Result<Self> {
        let agent_id = borrow(source.as_ref(), |spine| Ok(spine.agent_id()))?;
        Self::new(
            home,
            source,
            KeyScope {
                authority: access.authority(),
                subject: access.subject_hash(),
                agent_id,
                checkpoint,
            },
            entries,
        )
    }
    pub fn new(
        home: PathBuf,
        source: Arc<dyn PeerSpine>,
        scope: KeyScope,
        entries: Vec<RosterEntry>,
    ) -> Result<Self> {
        let bound = borrow(source.as_ref(), |spine| {
            BoundMaterial::from_spine(spine, scope, entries)
        })?;
        Ok(Self {
            home,
            source,
            state: Mutex::new(EngineState {
                bound,
                builder: PageBuilder::default(),
                roots: BTreeMap::new(),
                stopped: false,
            }),
            progress: Mutex::new(BTreeMap::new()),
            sync_limits: PeerSyncLimits::default(),
            next_peer: std::sync::atomic::AtomicUsize::new(0),
        })
    }
    pub fn with_sync_limits(mut self, limits: PeerSyncLimits) -> Result<Self> {
        limits.validate()?;
        self.sync_limits = limits;
        Ok(self)
    }
    pub fn install(self: &Arc<Self>, node: &FabricNode) -> Result<()> {
        let state = super::lock_or_storage(&self.state)?;
        if state.stopped || node.agent_id() != state.bound.scope.agent_id {
            return Err(invalid("engine lifecycle mismatch"));
        }
        node.install_peer_key_handler(state.bound.scope.clone(), self.clone())
    }
    /// Only the actor's independently confirmed transcript authorizes this call.
    /// Passing a request here would violate the caller's approval boundary.
    pub fn prepare_root(
        &self,
        pairing: &str,
        recipient: DevicePublicRecord,
        expires_at: u64,
        root: &AccountRootKey,
    ) -> Result<()> {
        remaining(expires_at)?;
        let mut state = super::lock_or_storage(&self.state)?;
        if state.stopped || state.roots.contains_key(pairing) {
            return Err(invalid("root already prepared or engine stopped"));
        }
        let prepared = borrow(self.source.as_ref(), |spine| {
            prepare_pair_root(
                spine,
                &state.bound.material,
                ApprovedPair {
                    scope: state.bound.scope.clone(),
                    pairing_id: pairing.into(),
                    sender: spine.local_device().device_id(),
                    recipient,
                },
                root,
            )
        })?;
        self.persist_root(pairing, expires_at, &prepared, &state.bound)?;
        state.roots.insert(
            pairing.into(),
            RootDelivery {
                expires_at,
                root: prepared,
            },
        );
        Ok(())
    }
    /// Uses the original absolute transcript expiry; retries never get ten more minutes.
    pub fn permit(
        node: &FabricNode,
        scope: &KeyScope,
        pairing: &str,
        peer: DevicePublicRecord,
        expires_at: u64,
    ) -> Result<()> {
        node.install_pairing_permit(PairingPermit::new(
            pairing.into(),
            scope.agent_id,
            peer,
            Instant::now() + remaining(expires_at)?,
        )?)
    }
    pub fn revoke_pairing(&self, node: &FabricNode, pairing: &str) -> Result<()> {
        write_private_file_atomic(
            &self.root_path(pairing)?.with_extension("revoked"),
            b"revoked",
        )?;
        super::lock_or_storage(&self.state)?.roots.remove(pairing);
        node.revoke_pairing_permit(pairing)
    }
    /// Endpoint shutdown is asynchronous and must precede rebinding another Agent.
    pub async fn stop(&self, node: &FabricNode) -> Result<()> {
        let disabled = self.uninstall(node);
        node.shutdown().await;
        disabled
    }
    /// Remove this material capability without widening the ordinary data plane.
    /// Replacing the handler closes existing key connections and removes permits.
    pub fn uninstall(&self, node: &FabricNode) -> Result<()> {
        let scope = {
            let mut state = super::lock_or_storage(&self.state)?;
            state.stopped = true;
            state.roots.clear();
            state.bound.scope.clone()
        };
        super::lock_or_storage(&self.progress)?.clear();
        install_pair_receiver(node, scope)
    }
}
fn remaining(expires: u64) -> Result<Duration> {
    let now = now_unix_ms();
    if expires <= now || expires - now > 600_000 {
        return Err(invalid("pairing_expired"));
    }
    Ok(Duration::from_millis(expires - now))
}
fn prepared<'a>(state: &'a EngineState, request: &KeyRequest) -> Option<&'a PreparedPairRoot> {
    request
        .pairing_id
        .as_ref()
        .and_then(|id| state.roots.get(id))
        .filter(|r| r.expires_at > now_unix_ms())
        .map(|r| &r.root)
}
impl PeerKeyHandler for PeerEngine {
    fn page(&self, context: &PeerKeyContext, request: &KeyRequest) -> Result<KeyPage> {
        let mut state = super::lock_or_storage(&self.state)?;
        if state.stopped {
            return Err(invalid("engine stopped"));
        }
        borrow(self.source.as_ref(), |spine| {
            let EngineState {
                bound,
                builder,
                roots,
                ..
            } = &mut *state;
            let root = request
                .pairing_id
                .as_ref()
                .and_then(|id| roots.get(id))
                .filter(|r| r.expires_at > now_unix_ms())
                .map(|r| &r.root);
            builder.build(spine, &bound.material, context.scope(), request, root)
        })
    }
    fn revalidate_cached_page(
        &self,
        context: &PeerKeyContext,
        request: &KeyRequest,
        cached: &KeyPage,
    ) -> Result<()> {
        let state = super::lock_or_storage(&self.state)?;
        if state.stopped {
            return Err(gleanit_fabric::peer_keys::snapshot_expired());
        }
        borrow(self.source.as_ref(), |spine| {
            state.builder.revalidate_cached(
                spine,
                &state.bound.material,
                context.scope(),
                request,
                cached,
                prepared(&state, request),
            )
        })
    }
    fn pair_ack(&self, context: &PeerKeyContext, ack: &PairAck) -> Result<()> {
        let state = super::lock_or_storage(&self.state)?;
        if state.stopped
            || context.scope() != &state.bound.scope
            || !state
                .roots
                .get(&ack.pairing_id)
                .is_some_and(|r| r.expires_at > now_unix_ms())
        {
            return Err(invalid("pair ACK unavailable"));
        }
        let bytes = serde_json::to_vec(ack).map_err(|_| invalid("pair ACK encoding"))?;
        write_private_file_atomic(
            &self
                .home
                .join("fabric/peer_deliveries")
                .join(format!("{}.json", ack.pairing_id)),
            &bytes,
        )
    }
}
struct ReceiveOnly;
impl PeerKeyHandler for ReceiveOnly {
    fn page(&self, _: &PeerKeyContext, _: &KeyRequest) -> Result<KeyPage> {
        Err(invalid("adoption_required"))
    }
    fn revalidate_cached_page(
        &self,
        _: &PeerKeyContext,
        _: &KeyRequest,
        _: &KeyPage,
    ) -> Result<()> {
        Err(gleanit_fabric::peer_keys::snapshot_expired())
    }
    fn pair_ack(&self, _: &PeerKeyContext, _: &PairAck) -> Result<()> {
        Err(invalid("adoption_required"))
    }
}
/// A temporary target scope has no access to the original Agent's material.
pub fn install_pair_receiver(node: &FabricNode, scope: KeyScope) -> Result<()> {
    node.install_peer_key_handler(scope, Arc::new(ReceiveOnly))
}
