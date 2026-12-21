use super::{KEYS_ALPN, MAX_PAGE_BYTES, denied, wire::*};
use crate::net::{Connection, ConnectionError, Endpoint, EndpointAddr, WeakConnectionHandle};
use crate::registry_witness::VerifiedPeers;
use gleanit_crypto::roster::{Checkpoint, RosterEntry, VerifiedRosterPrefix, verify_prefix};
use gleanit_crypto::{DeviceIdentity, DevicePublicRecord, hex_encode, open_for_device};
use gleanit_types::{AgentId, DeviceId, Result};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, RwLock},
    time::{Duration, Instant},
};

// Diagnostics are an exact allowlist, not remote text. Never format a QUIC
// error/reason here: even an authenticated peer can put secrets in those fields.
#[derive(Clone, Copy)]
enum ReadinessStage {
    AuthDenied,
    DirectClosed,
    ReadTimeout,
    ReadError,
    ReadyWriteError,
}
impl ReadinessStage {
    fn close_reason(self) -> &'static [u8] {
        match self {
            Self::AuthDenied => b"AUTH_DENIED",
            Self::DirectClosed => b"DIRECT_CLOSED",
            Self::ReadTimeout => b"READ_TIMEOUT",
            Self::ReadError => b"READ_ERROR",
            Self::ReadyWriteError => b"READY_WRITE_ERROR",
        }
    }
    fn detail(self) -> &'static str {
        match self {
            Self::AuthDenied => "keys readiness AUTH_DENIED",
            Self::DirectClosed => "keys readiness DIRECT_CLOSED",
            Self::ReadTimeout => "keys readiness READ_TIMEOUT",
            Self::ReadError => "keys readiness READ_ERROR",
            Self::ReadyWriteError => "keys readiness READY_WRITE_ERROR",
        }
    }
}

/// 会话检查未通过时对端看到的阶段。这里没有可选路径：要么会话已关闭，要么授权已变化。
fn rejected_direct_stage(_conn: &Connection) -> ReadinessStage {
    ReadinessStage::DirectClosed
}

fn readiness_close_detail(error: &ConnectionError) -> &'static str {
    match error {
        ConnectionError::ApplicationClosed(close) if close.error_code == 403u32.into() => {
            match close.reason.as_slice() {
                b"AUTH_DENIED" => ReadinessStage::AuthDenied.detail(),
                b"DIRECT_CLOSED" => ReadinessStage::DirectClosed.detail(),
                b"READ_TIMEOUT" => ReadinessStage::ReadTimeout.detail(),
                b"READ_ERROR" => ReadinessStage::ReadError.detail(),
                b"READY_WRITE_ERROR" => ReadinessStage::ReadyWriteError.detail(),
                b"key authorization unavailable" => "keys readiness authorization unavailable",
                b"key authorization changed" => "keys readiness authorization changed",
                b"key authorization expired" => "keys readiness authorization expired",
                b"key direct path unavailable" => "keys readiness direct path unavailable",
                b"key readiness stream unavailable" => "keys readiness stream unavailable",
                _ => "keys rejected",
            }
        }
        ConnectionError::LocallyClosed => "keys readiness stream unavailable",
        _ => "keys rejected",
    }
}

fn readiness_failure(conn: &Connection, fallback: &'static str) -> gleanit_types::GleanItError {
    match conn.close_reason() {
        Some(error) => denied(readiness_close_detail(&error)),
        None => denied(fallback),
    }
}

fn readiness_read_failure(
    conn: &Connection,
    _error: &std::io::Error,
) -> gleanit_types::GleanItError {
    readiness_failure(conn, "keys readiness stream unavailable")
}

/// A local approval capability, not evidence obtained from discovery or login.
/// The caller verifies signed Start/Join and compares the full out-of-band
/// fingerprint BEFORE construction. Lifetime is bounded to ten minutes.
#[derive(Clone)]
pub struct PairingPermit {
    pairing_id: String,
    agent_id: AgentId,
    peer: DevicePublicRecord,
    deadline: Instant,
}
impl PairingPermit {
    pub fn new(
        pairing_id: String,
        agent_id: AgentId,
        peer: DevicePublicRecord,
        deadline: Instant,
    ) -> Result<Self> {
        hex(&pairing_id, 32)?;
        let now = Instant::now();
        if deadline <= now
            || deadline.duration_since(now) > Duration::from_secs(600)
            || peer.xwing_pubkey.len() != 1216
        {
            return Err(denied("invalid pairing permit"));
        }
        Ok(Self {
            pairing_id,
            agent_id,
            peer,
            deadline,
        })
    }
    /// Compare a full independently supplied fingerprint with the verified
    /// Start/Join signature pair. Never pass an automatically accepted cloud value.
    pub fn confirm_fingerprint(
        start_signature: &str,
        join_signature: &str,
        independently_read: &str,
    ) -> Result<()> {
        hex(start_signature, 64)?;
        hex(join_signature, 64)?;
        hex(independently_read, 32)?;
        let bytes =
            serde_json::to_vec(&("gleanit/pair-confirm/v1", start_signature, join_signature))
                .map_err(|_| denied("confirmation encoding"))?;
        if hex_encode(&Sha256::digest(bytes)) != independently_read {
            return Err(denied("pairing fingerprint mismatch"));
        }
        Ok(())
    }
}

/// Only Fabric constructs this value, after QUIC TLS verifies both Ed25519 keys
/// and fresh Registry/permit authorization succeeds. No device roles exist.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PeerKeyContext {
    scope: KeyScope,
    local_device_id: DeviceId,
    local_public_key: [u8; 32],
    peer_device_id: DeviceId,
    peer_public_key: [u8; 32],
    pairing_id: Option<String>,
    generation: u64,
}
impl PeerKeyContext {
    pub fn scope(&self) -> &KeyScope {
        &self.scope
    }
    pub fn local_device_id(&self) -> DeviceId {
        self.local_device_id
    }
    pub fn local_public_key(&self) -> &[u8; 32] {
        &self.local_public_key
    }
    pub fn peer_device_id(&self) -> DeviceId {
        self.peer_device_id
    }
    pub fn peer_public_key(&self) -> &[u8; 32] {
        &self.peer_public_key
    }
    pub fn pairing_id(&self) -> Option<&str> {
        self.pairing_id.as_deref()
    }
}

pub trait PeerKeyHandler: Send + Sync + 'static {
    /// Build a fixed-head snapshot page. Return `snapshot_expired` as an error
    /// if that snapshot is unavailable; never return an empty terminal fallback.
    /// BEFORE reading any material, bind its actual source Agent AND root to
    /// the context's authority/subject/checkpoint. A target keys scope is not
    /// permission to export the node's original Agent. Before adoption, a new
    /// device receives the target root; it must not export its original data.
    fn page(&self, context: &PeerKeyContext, request: &KeyRequest) -> Result<KeyPage>;
    /// Recheck current source binding, snapshot validity, references and erasure
    /// tombstones BEFORE an exact retry can reuse a sealed page. This is mandatory:
    /// a previous successful page is not evidence that its material is still live.
    /// Return `snapshot_expired()` when it is no longer valid. Do not allocate a
    /// snapshot, rebuild/reseal the page, or sign it here; successful retries send
    /// the original cached bytes. No application lock may outlive this call.
    fn revalidate_cached_page(
        &self,
        context: &PeerKeyContext,
        request: &KeyRequest,
        cached: &KeyPage,
    ) -> Result<()>;
    /// Idempotently record delivery. The transport has verified the signed ACK
    /// against the actual root reply sent on this connection, including its digest.
    fn pair_ack(&self, context: &PeerKeyContext, ack: &PairAck) -> Result<()>;
}

struct Installation {
    scope: KeyScope,
    handler: Arc<dyn PeerKeyHandler>,
}
struct PairingEvidence {
    generation: u64,
    deadline: Instant,
    roster: Arc<VerifiedRosterPrefix>,
}
#[derive(Default)]
struct State {
    installed: Option<Installation>,
    generation: u64,
    permits: BTreeMap<String, PairingPermit>,
    evidence: BTreeMap<String, PairingEvidence>,
    revoked: BTreeSet<DeviceId>,
    known_members: BTreeMap<[u8; 32], DeviceId>,
    connections: Vec<WeakConnectionHandle>,
}

#[derive(Clone)]
pub(crate) struct KeyService {
    state: Arc<RwLock<State>>,
    identity: DeviceIdentity,
    agent: AgentId,
    registry: Option<VerifiedPeers>,
}
impl KeyService {
    pub(crate) fn new(
        agent: AgentId,
        identity: DeviceIdentity,
        registry: Option<VerifiedPeers>,
    ) -> Self {
        Self {
            state: Arc::new(RwLock::new(State::default())),
            identity,
            agent,
            registry,
        }
    }
    pub(crate) fn install(&self, scope: KeyScope, handler: Arc<dyn PeerKeyHandler>) -> Result<()> {
        checkpoint(&scope.checkpoint)?;
        if self.registry.is_some() && scope.agent_id != self.agent {
            return Err(denied("handler agent mismatch"));
        }
        let mut state = self
            .state
            .write()
            .map_err(|_| denied("key state unavailable"))?;
        Self::close(&mut state, None);
        state.permits.clear();
        state.evidence.clear();
        state.generation += 1;
        state.installed = Some(Installation { scope, handler });
        Ok(())
    }
    pub(crate) fn permit(&self, permit: PairingPermit) -> Result<()> {
        let mut s = self
            .state
            .write()
            .map_err(|_| denied("key state unavailable"))?;
        Self::prune_expired_permits(&mut s);
        if !s
            .installed
            .as_ref()
            .is_some_and(|i| permit.agent_id == i.scope.agent_id)
            || permit.peer.device_id == self.identity.device_id()
            || permit.peer.ed25519_pubkey == *self.identity.ed25519_public_key()
            || permit.deadline <= Instant::now()
            || s.revoked.contains(&permit.peer.device_id)
            || s.permits.len() >= 64
        {
            return Err(denied("pairing permit scope unavailable"));
        }
        if s.permits.contains_key(&permit.pairing_id) {
            return Err(denied(
                "pairing permit already installed; revoke before replacement",
            ));
        }
        if let Some(roster) = self.registry.as_ref().and_then(VerifiedPeers::current) {
            s.known_members.extend(
                roster
                    .active
                    .iter()
                    .map(|(id, keys)| (keys.ed25519_pubkey, *id)),
            );
        }
        s.permits.insert(permit.pairing_id.clone(), permit);
        Ok(())
    }
    pub(crate) fn install_checkpoint(
        &self,
        pairing_id: &str,
        pinned_root: [u8; 32],
        retained: &Checkpoint,
        entries: &[RosterEntry],
    ) -> Result<()> {
        let (scope, generation, permit) = {
            let s = self
                .state
                .read()
                .map_err(|_| denied("key state unavailable"))?;
            let installation = s
                .installed
                .as_ref()
                .ok_or_else(|| denied("no key handler"))?;
            let permit = s
                .permits
                .get(pairing_id)
                .filter(|p| p.deadline > Instant::now())
                .ok_or_else(|| denied("no live pairing permit"))?;
            (installation.scope.clone(), s.generation, permit.clone())
        };
        // Only accept signed wire history replayed from an independently pinned
        // root and retained floor, never a caller-constructed verified roster.
        let roster = verify_prefix(
            &scope.subject,
            scope.agent_id,
            &pinned_root,
            retained,
            entries,
        )?;
        if roster.checkpoint != scope.checkpoint {
            return Err(denied("pairing checkpoint differs from installed scope"));
        }
        for record in [self.identity.public_record(), permit.peer.clone()] {
            if !roster.active.get(&record.device_id).is_some_and(|keys| {
                keys.ed25519_pubkey == record.ed25519_pubkey
                    && keys.xwing_pubkey_blake3.as_bytes()
                        == blake3::hash(&record.xwing_pubkey).as_bytes()
            }) {
                return Err(denied(
                    "pairing roster does not contain both actual device keys",
                ));
            }
        }
        let mut s = self
            .state
            .write()
            .map_err(|_| denied("key state unavailable"))?;
        Self::prune_expired_permits(&mut s);
        if s.generation != generation
            || !s.permits.get(pairing_id).is_some_and(|p| {
                p.deadline == permit.deadline
                    && p.peer == permit.peer
                    && p.agent_id == scope.agent_id
            })
        {
            return Err(denied("pairing authorization changed during verification"));
        }
        s.evidence.insert(
            pairing_id.into(),
            PairingEvidence {
                generation,
                deadline: permit.deadline,
                roster: Arc::new(roster),
            },
        );
        Ok(())
    }
    pub(crate) fn revoke_permit(&self, id: &str) -> Result<()> {
        let mut s = self
            .state
            .write()
            .map_err(|_| denied("key state unavailable"))?;
        if let Some(p) = s.permits.remove(id) {
            s.evidence.remove(id);
            Self::close(&mut s, Some(p.peer.ed25519_pubkey));
        }
        Ok(())
    }
    pub(crate) fn revoke_device(&self, dev: DeviceId) {
        if let Ok(mut s) = self.state.write() {
            s.revoked.insert(dev);
            s.permits.retain(|_, p| p.peer.device_id != dev);
            s.evidence.clear();
            // Closing all key connections is conservative and also covers a
            // registry-only peer which is not yet present in the local epoch ring.
            Self::close(&mut s, None);
        }
    }
    fn close(s: &mut State, pk: Option<[u8; 32]>) {
        s.connections.retain(|w| {
            let Some(c) = w.upgrade() else {
                return false;
            };
            if pk.is_none_or(|pk| c.remote_id().as_bytes() == &pk) {
                c.close(403u32.into(), b"key authorization changed");
                false
            } else {
                true
            }
        });
    }
    fn roster_device(&self, pk: &[u8; 32], s: &State) -> Option<DeviceId> {
        let roster = self.registry.as_ref()?.current()?;
        let local = roster.active.get(&self.identity.device_id())?;
        if local.ed25519_pubkey != *self.identity.ed25519_public_key()
            || s.revoked.contains(&self.identity.device_id())
        {
            return None;
        }
        roster.active.iter().find_map(|(id, keys)| {
            (keys.ed25519_pubkey == *pk
                && !s.revoked.contains(id)
                && *id != self.identity.device_id())
            .then_some(*id)
        })
    }
    fn prune_expired_permits(s: &mut State) {
        let expired: Vec<_> = s
            .permits
            .iter()
            .filter(|(_, p)| p.deadline <= Instant::now())
            .map(|(id, p)| (id.clone(), p.peer.ed25519_pubkey))
            .collect();
        for (id, key) in expired {
            s.permits.remove(&id);
            s.evidence.remove(&id);
            Self::close(s, Some(key));
        }
    }
    pub(crate) fn allowed(&self, pk: &[u8; 32]) -> bool {
        let Ok(mut s) = self.state.write() else {
            return false;
        };
        Self::prune_expired_permits(&mut s);
        if let Some(registry) = &self.registry {
            let Some(roster) = registry.current() else {
                return false;
            };
            if !roster
                .active
                .get(&self.identity.device_id())
                .is_some_and(|keys| keys.ed25519_pubkey == *self.identity.ed25519_public_key())
            {
                return false;
            }
            s.known_members.extend(
                roster
                    .active
                    .iter()
                    .map(|(id, keys)| (keys.ed25519_pubkey, *id)),
            );
            if let Some(id) = s.known_members.get(pk)
                && !roster
                    .active
                    .get(id)
                    .is_some_and(|keys| keys.ed25519_pubkey == *pk)
            {
                return false;
            }
        }
        s.installed.is_some()
            && !s.revoked.contains(&self.identity.device_id())
            && (self.roster_device(pk, &s).is_some()
                || s.permits.values().any(|p| {
                    p.peer.ed25519_pubkey == *pk
                        && p.deadline > Instant::now()
                        && !s.revoked.contains(&p.peer.device_id)
                }))
    }
    pub(crate) fn track(&self, conn: &Connection) -> Result<()> {
        if !self.allowed(conn.remote_id().as_bytes()) {
            return Err(denied("keys unauthorized"));
        }
        let mut s = self
            .state
            .write()
            .map_err(|_| denied("key state unavailable"))?;
        s.connections.retain(|w| w.upgrade().is_some());
        s.connections.push(conn.weak_handle());
        let generation = s.generation;
        drop(s);
        let service = self.clone();
        let weak = conn.weak_handle();
        tokio::spawn(async move {
            let mut interval = tokio::time::interval(Duration::from_millis(25));
            loop {
                interval.tick().await;
                let Some(c) = weak.upgrade() else {
                    break;
                };
                if c.close_reason().is_some() {
                    break;
                }
                if !service.allowed(c.remote_id().as_bytes())
                    || !service
                        .state
                        .read()
                        .is_ok_and(|s| s.generation == generation)
                {
                    c.close(403u32.into(), b"key authorization expired");
                    break;
                }
            }
        });
        Ok(())
    }
    fn context(&self, conn: &Connection, pairing: Option<&str>) -> Result<PeerKeyContext> {
        if conn.alpn() != KEYS_ALPN {
            return Err(denied("keys require dedicated ALPN"));
        }
        crate::endpoint::require_direct(conn)?;
        if !self.allowed(conn.remote_id().as_bytes()) {
            return Err(denied("key authorization expired or revoked"));
        }
        let s = self
            .state
            .read()
            .map_err(|_| denied("key state unavailable"))?;
        let installed = s
            .installed
            .as_ref()
            .ok_or_else(|| denied("no key handler"))?;
        let pk = *conn.remote_id().as_bytes();
        let mut scope = installed.scope.clone();
        let dev = if let Some(id) = pairing {
            let permit = s
                .permits
                .get(id)
                .ok_or_else(|| denied("no pairing permit"))?;
            if permit.deadline <= Instant::now() || permit.peer.ed25519_pubkey != pk {
                return Err(denied("pairing permit mismatch or expired"));
            }
            // An approved peer may prove TLS possession before Add, but no key
            // material leaves a Registry-backed node before the committed Add.
            if let Some(registry) = &self.registry {
                let roster = registry
                    .current()
                    .ok_or_else(|| denied("registry expired"))?;
                if roster.checkpoint != scope.checkpoint
                    || !roster
                        .active
                        .get(&permit.peer.device_id)
                        .is_some_and(|keys| {
                            keys.ed25519_pubkey == pk
                                && keys.xwing_pubkey_blake3.as_bytes()
                                    == blake3::hash(&permit.peer.xwing_pubkey).as_bytes()
                        })
                {
                    return Err(denied("pairing Add checkpoint not verified"));
                }
            }
            permit.peer.device_id
        } else {
            let dev = self
                .roster_device(&pk, &s)
                .ok_or_else(|| denied("fresh verified membership required"))?;
            scope.checkpoint = self
                .registry
                .as_ref()
                .and_then(VerifiedPeers::current)
                .ok_or_else(|| denied("registry expired"))?
                .checkpoint
                .clone();
            dev
        };
        if s.revoked.contains(&dev) || s.revoked.contains(&self.identity.device_id()) {
            return Err(denied("device revoked"));
        }
        Ok(PeerKeyContext {
            scope,
            local_device_id: self.identity.device_id(),
            local_public_key: *self.identity.ed25519_public_key(),
            peer_device_id: dev,
            peer_public_key: pk,
            pairing_id: pairing.map(str::to_owned),
            generation: s.generation,
        })
    }
    fn recheck(&self, conn: &Connection, ctx: &PeerKeyContext) -> Result<()> {
        if &self.context(conn, ctx.pairing_id())? != ctx {
            return Err(denied("key scope changed"));
        }
        Ok(())
    }
    fn handler(&self, ctx: &PeerKeyContext) -> Result<Arc<dyn PeerKeyHandler>> {
        let s = self
            .state
            .read()
            .map_err(|_| denied("key state unavailable"))?;
        if s.generation != ctx.generation {
            return Err(denied("key scope changed"));
        }
        Ok(s.installed
            .as_ref()
            .ok_or_else(|| denied("no key handler"))?
            .handler
            .clone())
    }
    fn request_context(
        &self,
        conn: &Connection,
        req: &KeyRequest,
        inbound: bool,
    ) -> Result<PeerKeyContext> {
        req.validate()?;
        let ctx = self.context(conn, req.pairing_id.as_deref())?;
        let (sender, recipient) = if inbound {
            (ctx.peer_device_id, ctx.local_device_id)
        } else {
            (ctx.local_device_id, ctx.peer_device_id)
        };
        if req.agent_id != ctx.scope.agent_id
            || req.checkpoint != ctx.scope.checkpoint
            || req.sender_device_id != sender
            || req.recipient_device_id != recipient
        {
            return Err(denied("key request TLS/scope binding mismatch"));
        }
        Ok(ctx)
    }
    fn content(&self, page: &KeyPage, receiving: bool, context: &PeerKeyContext) -> Result<()> {
        let roster = if let Some(registry) = &self.registry {
            // Some-but-expired is never the unregistered pairing path.
            registry.current()
        } else if let Some(pairing) = context.pairing_id() {
            let s = self
                .state
                .read()
                .map_err(|_| denied("key state unavailable"))?;
            s.evidence
                .get(pairing)
                .filter(|e| {
                    e.generation == context.generation
                        && e.generation == s.generation
                        && e.deadline > Instant::now()
                        && s.permits
                            .get(pairing)
                            .is_some_and(|p| p.deadline == e.deadline)
                })
                .map(|e| Arc::clone(&e.roster))
        } else {
            None
        };
        if matches!(page.kind, KeyKind::Members | KeyKind::Epochs)
            && !roster
                .as_ref()
                .is_some_and(|r| r.checkpoint == page.checkpoint)
        {
            return Err(denied(
                "verified pairing checkpoint or fresh Registry required for key contents",
            ));
        }
        for item in &page.items {
            match item {
                KeyItem::Member {
                    device_id,
                    ed25519_pubkey,
                    xwing_pubkey,
                } => {
                    let keys = roster
                        .as_ref()
                        .filter(|r| r.checkpoint == page.checkpoint)
                        .and_then(|r| r.active.get(device_id))
                        .ok_or_else(|| denied("member absent from verified checkpoint"))?;
                    if keys.ed25519_pubkey != *ed25519_pubkey
                        || keys.xwing_pubkey_blake3.as_bytes()
                            != blake3::hash(xwing_pubkey).as_bytes()
                    {
                        return Err(denied("member public keys mismatch"));
                    }
                }
                KeyItem::Epoch { epoch, sealed } => {
                    let commitment = roster
                        .as_ref()
                        .filter(|r| r.checkpoint == page.checkpoint)
                        .and_then(|r| {
                            r.epoch_key_commitments
                                .iter()
                                .find(|(e, _)| e.get() == *epoch)
                                .map(|(_, c)| c)
                        })
                        .ok_or_else(|| denied("epoch absent from verified checkpoint"))?;
                    if receiving {
                        let bytes = zeroize::Zeroizing::new(open_for_device(
                            page.agent_id,
                            &self.identity,
                            &format!("epoch-key/{epoch}"),
                            &sealed.clone().into(),
                        )?);
                        if bytes.len() != 32 || Sha256::digest(&*bytes).as_slice() != commitment {
                            return Err(denied("epoch commitment mismatch"));
                        }
                    }
                }
                KeyItem::Secret(item) if receiving => {
                    let bytes = zeroize::Zeroizing::new(open_for_device(
                        page.agent_id,
                        &self.identity,
                        &item.name,
                        &item.sealed.clone().into(),
                    )?);
                    if bytes.len() != 32 {
                        return Err(denied("secret must contain 32 bytes"));
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }
    fn check_readiness_direct(&self, conn: &Connection) -> std::result::Result<(), ReadinessStage> {
        if !self.allowed(conn.remote_id().as_bytes()) {
            return Err(ReadinessStage::AuthDenied);
        }
        if conn.close_reason().is_some() {
            return Err(ReadinessStage::DirectClosed);
        }
        crate::endpoint::require_direct(conn).map_err(|_| rejected_direct_stage(conn))
    }

    /// 会话可用性检查，受同一个绝对期限约束。对等连接在会话建立时已直连并确认身份，
    /// 这里只需确认授权仍在、会话未关闭、期限未过。
    async fn wait_readiness_path(
        &self,
        conn: &Connection,
        deadline: tokio::time::Instant,
    ) -> std::result::Result<(), ReadinessStage> {
        if tokio::time::Instant::now() >= deadline {
            return Err(ReadinessStage::ReadTimeout);
        }
        self.check_readiness_direct(conn)
    }

    pub(crate) async fn open(
        &self,
        endpoint: &Endpoint,
        addr: EndpointAddr,
    ) -> Result<PeerKeyChannel> {
        // Never invoke bootstrap discovery, never retain a relay address.
        if !self.allowed(addr.id.as_bytes()) || addr.ip_addrs().next().is_none() {
            return Err(denied("keys waiting_direct or unauthorized"));
        }
        let direct = addr
            .ip_addrs()
            .fold(EndpointAddr::new(addr.id), |a, ip| a.with_ip_addr(*ip));
        let conn =
            tokio::time::timeout(Duration::from_secs(4), endpoint.connect(direct, KEYS_ALPN))
                .await
                .map_err(|_| denied("keys dial timeout"))?
                .map_err(|_| denied("keys dial rejected"))?;
        let readiness_deadline = tokio::time::Instant::now() + Duration::from_secs(4);
        self.wait_readiness_path(&conn, readiness_deadline)
            .await
            .map_err(|stage| {
                // Keep require_direct's original StorageError category. Diagnostics
                // must not turn a local path rejection into an authorization policy.
                let detail = conn
                    .close_reason()
                    .as_ref()
                    .map(readiness_close_detail)
                    .unwrap_or_else(|| stage.detail());
                gleanit_types::GleanItError::StorageError {
                    detail: detail.into(),
                }
            })?;
        // A TLS connection can finish locally just before the peer rejects its
        // after-handshake authorization. Application readiness is an empty stream.
        let (mut send, mut recv) = tokio::time::timeout_at(readiness_deadline, conn.open_bi())
            .await
            .map_err(|_| denied("keys readiness OPEN_BI_TIMEOUT"))?
            .map_err(|error| denied(readiness_close_detail(&error)))?;
        send.finish()
            .map_err(|_| readiness_failure(&conn, "keys readiness stream unavailable"))?;
        let bytes = tokio::time::timeout_at(readiness_deadline, recv.read_to_end(1))
            .await
            .map_err(|_| denied("keys readiness OPEN_REPLY_TIMEOUT"))?
            .map_err(|error| readiness_read_failure(&conn, &error))?;
        if bytes != [1] {
            return Err(denied("keys readiness rejected"));
        }
        if tokio::time::Instant::now() >= readiness_deadline {
            return Err(denied("keys readiness OPEN_AFTER_REPLY_DEADLINE"));
        }
        self.check_readiness_direct(&conn)
            .map_err(|stage| readiness_failure(&conn, stage.detail()))?;
        Ok(PeerKeyChannel {
            conn,
            service: self.clone(),
            progress: Progress::default(),
        })
    }
    pub(crate) async fn serve(&self, conn: Connection) {
        let mut progress = Progress::default();
        let mut readiness_checked = false;
        while let Ok((mut send, mut recv)) = conn.accept_bi().await {
            let mut failure_stage = None;
            let readiness_deadline = tokio::time::Instant::now() + Duration::from_secs(5);
            let result = async {
                if !self.allowed(conn.remote_id().as_bytes()) {
                    failure_stage = Some(ReadinessStage::AuthDenied);
                    return Err(denied("key authorization expired"));
                }
                let read_deadline = if !readiness_checked {
                    self.wait_readiness_path(&conn, readiness_deadline)
                        .await
                        .map_err(|stage| {
                            failure_stage = Some(stage);
                            denied(stage.detail())
                        })?;
                    readiness_checked = true;
                    readiness_deadline
                } else {
                    // No waiting policy change for subsequent key/material streams.
                    crate::endpoint::require_direct(&conn).inspect_err(|_| {
                        failure_stage = Some(rejected_direct_stage(&conn));
                    })?;
                    tokio::time::Instant::now() + Duration::from_secs(5)
                };
                let bytes =
                    tokio::time::timeout_at(read_deadline, recv.read_to_end(MAX_PAGE_BYTES))
                        .await
                        .map_err(|_| {
                            failure_stage = Some(ReadinessStage::ReadTimeout);
                            denied("keys read timeout")
                        })?
                        .map_err(|_| {
                            failure_stage = Some(ReadinessStage::ReadError);
                            denied("keys frame too large")
                        })?;
                if bytes.is_empty() {
                    self.check_readiness_direct(&conn).map_err(|stage| {
                        failure_stage = Some(stage);
                        denied(stage.detail())
                    })?;
                    tokio::time::timeout_at(read_deadline, send.write_all(&[1]))
                        .await
                        .map_err(|_| {
                            failure_stage = Some(ReadinessStage::ReadyWriteError);
                            denied("keys readiness timeout")
                        })?
                        .map_err(|_| {
                            failure_stage = Some(ReadinessStage::ReadyWriteError);
                            denied("keys readiness")
                        })?;
                    self.check_readiness_direct(&conn).map_err(|stage| {
                        failure_stage = Some(stage);
                        denied(stage.detail())
                    })?;
                    return Ok(());
                }
                if let Ok(req) = decode::<KeyRequest>(&bytes) {
                    let ctx = self.request_context(&conn, &req, true)?;
                    self.recheck(&conn, &ctx)?;
                    let prepared = if let Some(page) = progress.retry(&req)? {
                        self.handler(&ctx)?
                            .revalidate_cached_page(&ctx, &req, page)
                            .map(|()| (page.clone(), true))
                    } else {
                        self.handler(&ctx)?
                            .page(&ctx, &req)
                            .map(|page| (page, false))
                    };
                    let (mut page, cached) = match prepared {
                        Ok(page) => page,
                        Err(gleanit_types::GleanItError::StorageError { detail })
                            if detail == "snapshot_expired" =>
                        {
                            progress.expired = true;
                            self.recheck(&conn, &ctx)?;
                            write(
                                &mut send,
                                &KeyFailure {
                                    error: KeyFailureCode::SnapshotExpired,
                                },
                            )
                            .await?;
                            self.recheck(&conn, &ctx)?;
                            return Ok(());
                        }
                        Err(error) => return Err(error),
                    };
                    page.matches(&req)?;
                    progress.check_page(&req, &page)?;
                    self.content(&page, false, &ctx)?;
                    if !cached {
                        page.sign(&ctx.scope, &self.identity)?;
                    }
                    self.recheck(&conn, &ctx)?;
                    write(&mut send, &page).await?;
                    self.recheck(&conn, &ctx)?;
                    progress.commit(req, page);
                } else {
                    let ack: PairAck = decode(&bytes)?;
                    let ctx = self.context(&conn, Some(&ack.pairing_id))?;
                    if ack.agent_id != ctx.scope.agent_id
                        || ack.checkpoint != ctx.scope.checkpoint
                        || ack.sender_device_id != ctx.peer_device_id
                        || ack.recipient_device_id != ctx.local_device_id
                    {
                        return Err(denied("ack TLS/scope mismatch"));
                    }
                    ack.verify(&ctx.scope, &ctx.peer_public_key)?;
                    progress.check_ack(&ack, &ctx.scope)?;
                    self.recheck(&conn, &ctx)?;
                    if !progress.acked.contains(&ack.root_reply_digest) {
                        self.handler(&ctx)?.pair_ack(&ctx, &ack)?;
                    }
                    self.recheck(&conn, &ctx)?;
                    progress.acked.insert(ack.root_reply_digest);
                    send.write_all(&[1])
                        .await
                        .map_err(|_| denied("ack write"))?;
                }
                Ok(())
            }
            .await;
            if result.is_err() {
                // Material errors are deliberately NOT inspected for diagnostic
                // text. Only the fixed pre-material phase can choose a label.
                conn.close(
                    403u32.into(),
                    failure_stage
                        .map(ReadinessStage::close_reason)
                        .unwrap_or(b"invalid or expired key exchange"),
                );
                return;
            }
            if send.finish().is_err() {
                return;
            }
        }
    }
}

/// One kind/snapshot exchange over the relay-disabled data socket. A later sync
/// round, another kind, or `snapshot_expired` requires dropping this channel and
/// opening a new one. Never reuse an initial request to poll an old cached snapshot.
/// Drop closes the connection. Exact retries revalidate current material and
/// return the original bytes; failures never advance the cursor or yield terminal
/// success. A root channel may remain open for its idempotent ACK while other
/// kinds are fetched on separate channels.
pub struct PeerKeyChannel {
    conn: Connection,
    service: KeyService,
    progress: Progress,
}
impl Drop for PeerKeyChannel {
    fn drop(&mut self) {
        self.conn.close(0u32.into(), b"key exchange complete");
    }
}
impl PeerKeyChannel {
    pub async fn request(&mut self, req: KeyRequest) -> Result<KeyPage> {
        self.progress.retry(&req)?;
        let ctx = self.service.request_context(&self.conn, &req, false)?;
        let (mut send, mut recv) = self
            .conn
            .open_bi()
            .await
            .map_err(|_| denied("keys stream"))?;
        self.service.recheck(&self.conn, &ctx)?;
        write(&mut send, &req).await?;
        send.finish().map_err(|_| denied("keys finish"))?;
        let bytes = tokio::time::timeout(Duration::from_secs(5), recv.read_to_end(MAX_PAGE_BYTES))
            .await
            .map_err(|_| denied("keys response timeout"))?
            .map_err(|_| denied("keys response rejected"))?;
        self.service.recheck(&self.conn, &ctx)?;
        if decode::<KeyFailure>(&bytes).is_ok() {
            self.progress.expired = true;
            return Err(super::snapshot_expired());
        }
        let page: KeyPage = decode(&bytes)?;
        page.matches(&req)?;
        page.verify(&ctx.scope, &ctx.peer_public_key)?;
        self.progress.check_page(&req, &page)?;
        self.service.content(&page, true, &ctx)?;
        self.service.recheck(&self.conn, &ctx)?;
        self.progress.commit(req, page.clone());
        Ok(page)
    }
    /// Call ONLY after atomically committing root/membership/current epoch and
    /// adoption state. Fabric cannot determine whether daemon storage committed.
    pub async fn acknowledge_root(&mut self, page: &KeyPage) -> Result<()> {
        let ctx = self
            .service
            .context(&self.conn, page.pairing_id.as_deref())?;
        let mut ack = PairAck::for_root(page, &ctx.scope)?;
        self.progress.check_ack(&ack, &ctx.scope)?;
        ack.sign(&ctx.scope, &self.service.identity)?;
        let (mut send, mut recv) = self
            .conn
            .open_bi()
            .await
            .map_err(|_| denied("ack stream"))?;
        self.service.recheck(&self.conn, &ctx)?;
        write(&mut send, &ack).await?;
        send.finish().map_err(|_| denied("ack finish"))?;
        let bytes = tokio::time::timeout(Duration::from_secs(5), recv.read_to_end(1))
            .await
            .map_err(|_| denied("ack timeout"))?
            .map_err(|_| denied("ack rejected"))?;
        self.service.recheck(&self.conn, &ctx)?;
        if bytes != [1] {
            return Err(denied("ack rejected"));
        }
        Ok(())
    }
}

#[derive(Default)]
struct Progress {
    page: Option<(KeyRequest, KeyPage)>,
    acked: BTreeSet<String>,
    expired: bool,
}
impl Progress {
    fn retry(&self, req: &KeyRequest) -> Result<Option<&KeyPage>> {
        if self.expired {
            return Err(super::snapshot_expired());
        }
        req.validate()?;
        if let Some((last, page)) = &self.page {
            if last == req {
                return Ok(Some(page));
            }
            if last.kind != req.kind
                || last.pairing_id != req.pairing_id
                || last.agent_id != req.agent_id
                || last.sender_device_id != req.sender_device_id
                || last.recipient_device_id != req.recipient_device_id
                || last.checkpoint != req.checkpoint
                || req.page_index != last.page_index + 1
                || page.next_cursor.is_none()
                || req.cursor != page.next_cursor
                || req.snapshot_id.as_deref() != Some(&page.snapshot_id)
            {
                return Err(denied("out of order or unbound cursor"));
            }
        } else if req.page_index != 0 || req.cursor.is_some() {
            return Err(denied("first page must start at zero"));
        }
        Ok(None)
    }
    fn check_page(&self, req: &KeyRequest, page: &KeyPage) -> Result<()> {
        if let Some(retry) = self.retry(req)? {
            if retry != page {
                return Err(denied("changed duplicate page"));
            }
        } else if let Some((_, last)) = &self.page
            && (last.heads != page.heads || last.snapshot_id != page.snapshot_id)
        {
            return Err(denied("snapshot_expired"));
        }
        Ok(())
    }
    fn commit(&mut self, req: KeyRequest, page: KeyPage) {
        self.page = Some((req, page));
    }
    fn check_ack(&self, ack: &PairAck, scope: &KeyScope) -> Result<()> {
        if self.expired {
            return Err(super::snapshot_expired());
        }
        if let Some((_, page)) = &self.page
            && page.kind == KeyKind::PairRoot
            && PairAck::for_root(page, scope)?.signing_bytes(scope)? == ack.signing_bytes(scope)?
        {
            return Ok(());
        }
        Err(denied("ack is not bound to delivered root page"))
    }
}

// Equality with the parsed JSON catches noncanonical UUID spellings and omitted
// nullable fields; deny_unknown_fields handles nested DTOs and duplicate fields.
fn decode<T: DeserializeOwned + Serialize>(bytes: &[u8]) -> Result<T> {
    if bytes.len() > MAX_PAGE_BYTES {
        return Err(denied("key frame too large"));
    }
    let value: T = serde_json::from_slice(bytes).map_err(|_| denied("invalid key DTO"))?;
    let raw: serde_json::Value =
        serde_json::from_slice(bytes).map_err(|_| denied("invalid key JSON"))?;
    if serde_json::to_value(&value).map_err(|_| denied("invalid key DTO"))? != raw {
        return Err(denied("noncanonical key fields"));
    }
    Ok(value)
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct KeyFailure {
    error: KeyFailureCode,
}
#[derive(Serialize, Deserialize)]
enum KeyFailureCode {
    #[serde(rename = "snapshot_expired")]
    SnapshotExpired,
}
async fn write<T: Serialize>(stream: &mut crate::net::SendStream, value: &T) -> Result<()> {
    let bytes = serde_json::to_vec(value).map_err(|_| denied("keys encoding"))?;
    if bytes.len() > MAX_PAGE_BYTES {
        return Err(denied("key frame too large"));
    }
    stream
        .write_all(&bytes)
        .await
        .map_err(|_| denied("keys write"))
}
