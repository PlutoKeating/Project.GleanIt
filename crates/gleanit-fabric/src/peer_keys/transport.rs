use super::{KEYS_ALPN, MAX_PAGE_BYTES, denied, wire::*};
use crate::registry_witness::VerifiedPeers;
use gleanit_crypto::roster::{Checkpoint, RosterEntry, VerifiedRosterPrefix, verify_prefix};
use gleanit_crypto::{DeviceIdentity, DevicePublicRecord, hex_encode, open_for_device};
use gleanit_types::{AgentId, DeviceId, Result};
use iroh::{
    Endpoint, EndpointAddr,
    endpoint::{Connection, ConnectionError, ReadError, ReadToEndError, WeakConnectionHandle},
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{
        Arc, Mutex, OnceLock, RwLock, Weak,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

// Diagnostics are an exact allowlist, not remote text. Never format a QUIC
// error/reason here: even an authenticated peer can put secrets in those fields.
#[derive(Clone, Copy)]
enum ReadinessStage {
    AuthDenied,
    DirectNoSelected,
    DirectClosed,
    DirectNotIp,
    DirectStateChanged,
    PathWaitTimeout,
    ReadTimeout,
    ReadError,
    ReadyWriteError,
}
impl ReadinessStage {
    fn close_reason(self) -> &'static [u8] {
        match self {
            Self::AuthDenied => b"AUTH_DENIED",
            Self::DirectNoSelected => b"DIRECT_NO_SELECTED",
            Self::DirectClosed => b"DIRECT_CLOSED",
            Self::DirectNotIp => b"DIRECT_NOT_IP",
            Self::DirectStateChanged => b"DIRECT_STATE_CHANGED",
            Self::PathWaitTimeout => b"PATH_WAIT_TIMEOUT",
            Self::ReadTimeout => b"READ_TIMEOUT",
            Self::ReadError => b"READ_ERROR",
            Self::ReadyWriteError => b"READY_WRITE_ERROR",
        }
    }
    fn detail(self) -> &'static str {
        match self {
            Self::AuthDenied => "keys readiness AUTH_DENIED",
            Self::DirectNoSelected => "keys readiness DIRECT_NO_SELECTED",
            Self::DirectClosed => "keys readiness DIRECT_CLOSED",
            Self::DirectNotIp => "keys readiness DIRECT_NOT_IP",
            Self::DirectStateChanged => "keys readiness DIRECT_STATE_CHANGED",
            Self::PathWaitTimeout => "keys readiness PATH_WAIT_TIMEOUT",
            Self::ReadTimeout => "keys readiness READ_TIMEOUT",
            Self::ReadError => "keys readiness READ_ERROR",
            Self::ReadyWriteError => "keys readiness READY_WRITE_ERROR",
        }
    }
}

#[derive(Clone, Copy)]
enum ReadinessSite {
    Open,
    Serve,
    Handshake,
}
impl ReadinessSite {
    fn label(self) -> &'static str {
        match self {
            Self::Open => "OPEN",
            Self::Serve => "SERVE",
            Self::Handshake => "HANDSHAKE",
        }
    }
}

#[derive(Clone, Copy)]
enum TraceStage {
    PathWaitBegin,
    AuthDenied,
    DirectClosed,
    PathWaitTimeout,
    PathReady,
    PathReadyObservationChanged,
    BiAccepted,
    OpenBiTimeout,
    OpenReplyTimeout,
    OpenAfterReplyDeadline,
}
impl TraceStage {
    fn label(self) -> &'static str {
        match self {
            Self::PathWaitBegin => "PATH_WAIT_BEGIN",
            Self::AuthDenied => "AUTH_DENIED",
            Self::DirectClosed => "DIRECT_CLOSED",
            Self::PathWaitTimeout => "PATH_WAIT_TIMEOUT",
            Self::PathReady => "PATH_READY",
            Self::PathReadyObservationChanged => "PATH_READY_OBSERVATION_CHANGED",
            Self::BiAccepted => "BI_ACCEPTED",
            Self::OpenBiTimeout => "OPEN_BI_TIMEOUT",
            Self::OpenReplyTimeout => "OPEN_REPLY_TIMEOUT",
            Self::OpenAfterReplyDeadline => "OPEN_AFTER_REPLY_DEADLINE",
        }
    }
}

// Temporary, optional observations. A missing/poisoned diagnostic registry only
// loses a log line: it never grants, denies, delays a deadline or retains a node.
type WeakDirectory = Weak<Mutex<BTreeMap<iroh::EndpointId, Vec<WeakConnectionHandle>>>>;
#[derive(Clone)]
struct TraceContext {
    seq: u64,
    directory: Option<(WeakDirectory, &'static [u8])>,
}
struct TraceRecord {
    context: TraceContext,
    connection: WeakConnectionHandle,
}
fn trace_context(
    conn: &Connection,
    directory: Option<(WeakDirectory, &'static [u8])>,
) -> Option<TraceContext> {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    static CONNECTIONS: OnceLock<Mutex<BTreeMap<usize, TraceRecord>>> = OnceLock::new();
    let mut entries = CONNECTIONS
        .get_or_init(|| Mutex::new(BTreeMap::new()))
        .lock()
        .ok()?;
    entries.retain(|_, r| r.connection.upgrade().is_some());
    // stable_id is an in-memory lookup key ONLY, never a logged identifier.
    let entry = entries
        .entry(conn.stable_id())
        .or_insert_with(|| TraceRecord {
            context: TraceContext {
                seq: NEXT.fetch_add(1, Ordering::Relaxed),
                directory: None,
            },
            connection: conn.weak_handle(),
        });
    if directory.is_some() {
        entry.context.directory = directory;
    }
    Some(entry.context.clone())
}

// No Debug/Serialize: the tuple data is for in-memory equality only.
struct PathSnapshot {
    side: &'static str,
    path_count: usize,
    ip_count: usize,
    selected_count: usize,
    selected_ip_count: usize,
    tuples: Vec<(Option<std::net::IpAddr>, std::net::SocketAddr)>,
}
fn reported_ip_tuple(
    path: &iroh::endpoint::Path<'_>,
) -> Option<(Option<std::net::IpAddr>, std::net::SocketAddr)> {
    match (path.local_addr(), path.remote_addr()) {
        (iroh::endpoint::LocalTransportAddr::Ip(local), iroh::TransportAddr::Ip(remote)) => {
            Some((*local, *remote))
        }
        _ => None,
    }
}
impl PathSnapshot {
    fn capture(conn: &Connection) -> Self {
        let paths = conn.paths();
        Self {
            side: match conn.side() {
                iroh::endpoint::Side::Client => "CLIENT",
                iroh::endpoint::Side::Server => "SERVER",
            },
            path_count: paths.len(),
            ip_count: paths.iter().filter(|p| p.is_ip()).count(),
            selected_count: paths.iter().filter(|p| p.is_selected()).count(),
            selected_ip_count: paths
                .iter()
                .filter(|p| p.is_selected() && p.is_ip())
                .count(),
            tuples: paths.iter().filter_map(|p| reported_ip_tuple(&p)).collect(),
        }
    }
    fn readiness_line(
        &self,
        seq: u64,
        site: ReadinessSite,
        stage: TraceStage,
        remaining_ms: u128,
    ) -> String {
        let stage = stage.label();
        format!(
            "gleanit_keys_readiness conn_seq={seq} side={} site={} stage={stage} path_count={} ip_count={} selected_count={} remaining_ms={remaining_ms}",
            self.side,
            site.label(),
            self.path_count,
            self.ip_count,
            self.selected_count
        )
    }
}
#[derive(Default)]
struct PathComparison {
    other_selected_count: usize,
    other_selected_tuple_present: bool,
}
fn compare_paths(
    conn: &Connection,
    own: &PathSnapshot,
    others: &[WeakConnectionHandle],
    excluded_alpn: &[u8],
) -> PathComparison {
    let mut comparison = PathComparison::default();
    let mut seen = BTreeSet::new();
    for other in others.iter().filter_map(WeakConnectionHandle::upgrade) {
        if other.stable_id() == conn.stable_id()
            || !seen.insert(other.stable_id())
            || other.close_reason().is_some()
            || other.remote_id() != conn.remote_id()
            || other.alpn() == excluded_alpn
        {
            continue;
        }
        // Same Fabric data endpoint, excluding its separate bootstrap endpoint.
        // The local UDP port is shared within each IP family. iroh exposes local
        // IP + remote socket, which therefore identifies the four-tuple here.
        // Keep the SDK's optional local-IP value exactly (None is not resolved
        // or guessed). Other connections are sampled separately; this is NOT an
        // atomic cross-connection snapshot or a claim about physical routing.
        let paths = other.paths();
        for path in paths.iter().filter(|p| p.is_selected()) {
            comparison.other_selected_count += 1;
            if reported_ip_tuple(&path).is_some_and(|tuple| own.tuples.contains(&tuple)) {
                comparison.other_selected_tuple_present = true;
            }
        }
    }
    comparison
}
fn comparison_line(
    seq: u64,
    site: ReadinessSite,
    own: &PathSnapshot,
    other: &PathComparison,
) -> String {
    let stage = match site {
        ReadinessSite::Handshake => "HANDSHAKE_SNAPSHOT",
        _ => "READINESS_SNAPSHOT",
    };
    format!(
        "gleanit_keys_path_compare conn_seq={seq} side={} site={} stage={stage} path_count={} ip_count={} selected_count={} other_selected_count={} other_selected_tuple_present={}",
        own.side,
        site.label(),
        own.path_count,
        own.ip_count,
        own.selected_count,
        other.other_selected_count,
        other.other_selected_tuple_present
    )
}
fn trace_readiness_snapshot(
    conn: &Connection,
    site: ReadinessSite,
    stage: TraceStage,
    deadline: tokio::time::Instant,
    own: PathSnapshot,
) {
    let Some(context) = trace_context(conn, None) else {
        return;
    };
    let remaining = deadline
        .saturating_duration_since(tokio::time::Instant::now())
        .as_millis();
    eprintln!(
        "{}",
        own.readiness_line(context.seq, site, stage, remaining)
    );
    // Release the diagnostic lock before looking at the existing weak directory.
    // The handshake observer already holds that directory while registering.
    if let Some((directory, excluded)) = context.directory
        && let Some(directory) = directory.upgrade()
    {
        let others = directory
            .lock()
            .ok()
            .and_then(|d| d.get(&conn.remote_id()).cloned());
        if let Some(others) = others {
            eprintln!(
                "{}",
                comparison_line(
                    context.seq,
                    site,
                    &own,
                    &compare_paths(conn, &own, &others, excluded)
                )
            );
        }
    }
}
fn trace_readiness_path(
    conn: &Connection,
    site: ReadinessSite,
    stage: TraceStage,
    deadline: tokio::time::Instant,
) {
    trace_readiness_snapshot(conn, site, stage, deadline, PathSnapshot::capture(conn));
}

// Observe only after the unchanged require_direct check has rejected. A later
// snapshot can already differ; do not mislabel an open selected-IP observation
// as NOT_IP. None of these observations select a path or change the rejection.
fn rejected_direct_stage(conn: &Connection) -> ReadinessStage {
    if conn.close_reason().is_some() {
        return ReadinessStage::DirectClosed;
    }
    let paths = conn.paths();
    match paths.iter().find(|path| path.is_selected()) {
        None => ReadinessStage::DirectNoSelected,
        Some(path) if matches!(path.remote_addr(), iroh::TransportAddr::Ip(_)) => {
            ReadinessStage::DirectStateChanged
        }
        Some(_) => ReadinessStage::DirectNotIp,
    }
}

fn readiness_close_detail(error: &ConnectionError) -> &'static str {
    match error {
        ConnectionError::ApplicationClosed(close) if close.error_code == 403u32.into() => {
            match close.reason.as_ref() {
                b"AUTH_DENIED" => ReadinessStage::AuthDenied.detail(),
                b"DIRECT_NO_SELECTED" => ReadinessStage::DirectNoSelected.detail(),
                b"DIRECT_CLOSED" => ReadinessStage::DirectClosed.detail(),
                b"DIRECT_NOT_IP" => ReadinessStage::DirectNotIp.detail(),
                b"DIRECT_STATE_CHANGED" => ReadinessStage::DirectStateChanged.detail(),
                b"PATH_WAIT_TIMEOUT" => ReadinessStage::PathWaitTimeout.detail(),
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
    error: &ReadToEndError,
) -> gleanit_types::GleanItError {
    match error {
        ReadToEndError::Read(ReadError::ConnectionLost(close)) => {
            denied(readiness_close_detail(close))
        }
        _ => readiness_failure(conn, "keys readiness stream unavailable"),
    }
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
    pub(crate) fn observe_handshake(
        &self,
        conn: &Connection,
        others: &[WeakConnectionHandle],
        directory: WeakDirectory,
        excluded_alpn: &'static [u8],
    ) {
        let own = PathSnapshot::capture(conn);
        let Some(context) = trace_context(conn, Some((directory, excluded_alpn))) else {
            return;
        };
        eprintln!(
            "{}",
            comparison_line(
                context.seq,
                ReadinessSite::Handshake,
                &own,
                &compare_paths(conn, &own, others, excluded_alpn)
            )
        );
    }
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

    async fn wait_readiness_path(
        &self,
        conn: &Connection,
        deadline: tokio::time::Instant,
        site: ReadinessSite,
    ) -> std::result::Result<(), ReadinessStage> {
        // The only production source of readiness remains the real SDK watcher.
        self.coordinate_readiness_path(conn, deadline, site, async {
            let mut paths = conn.paths_stream();
            paths
                .wait_any(|p| p.is_selected() && p.is_ip())
                .await
                .is_some()
        })
        .await
    }

    // Private coordination seam: tests can keep the path future Pending without
    // fabricating SDK path state. Authorization, closure, the absolute deadline
    // and the final require_direct check still use the actual connection.
    async fn coordinate_readiness_path(
        &self,
        conn: &Connection,
        deadline: tokio::time::Instant,
        site: ReadinessSite,
        path_ready: impl std::future::Future<Output = bool>,
    ) -> std::result::Result<(), ReadinessStage> {
        if !self.allowed(conn.remote_id().as_bytes()) {
            return Err(ReadinessStage::AuthDenied);
        }
        if conn.close_reason().is_some() {
            return Err(ReadinessStage::DirectClosed);
        }
        let observation = PathSnapshot::capture(conn);
        if observation.selected_ip_count == 0 {
            trace_readiness_snapshot(conn, site, TraceStage::PathWaitBegin, deadline, observation);
        }
        // One absolute deadline, never restarted. The SDK watcher already ends
        // on close; select closure explicitly so any pending coordination source
        // is cancelled by real peer close or the existing authority tracker.
        let found = tokio::time::timeout_at(deadline, async {
            tokio::select! {
                ready = path_ready => ready,
                _ = conn.closed() => false,
            }
        })
        .await;
        if !self.allowed(conn.remote_id().as_bytes()) {
            trace_readiness_path(conn, site, TraceStage::AuthDenied, deadline);
            return Err(ReadinessStage::AuthDenied);
        }
        if conn.close_reason().is_some() || matches!(found, Ok(false)) {
            trace_readiness_path(conn, site, TraceStage::DirectClosed, deadline);
            return Err(ReadinessStage::DirectClosed);
        }
        if found.is_err() || tokio::time::Instant::now() >= deadline {
            trace_readiness_path(conn, site, TraceStage::PathWaitTimeout, deadline);
            return Err(ReadinessStage::PathWaitTimeout);
        }
        let result = self.check_readiness_direct(conn);
        if result.is_ok() {
            let observation = PathSnapshot::capture(conn);
            let stage = if observation.selected_ip_count > 0 {
                TraceStage::PathReady
            } else {
                TraceStage::PathReadyObservationChanged
            };
            trace_readiness_snapshot(conn, site, stage, deadline, observation);
        }
        result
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
        self.wait_readiness_path(&conn, readiness_deadline, ReadinessSite::Open)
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
            .map_err(|_| {
                trace_readiness_path(
                    &conn,
                    ReadinessSite::Open,
                    TraceStage::OpenBiTimeout,
                    readiness_deadline,
                );
                denied("keys readiness OPEN_BI_TIMEOUT")
            })?
            .map_err(|error| denied(readiness_close_detail(&error)))?;
        send.finish()
            .map_err(|_| readiness_failure(&conn, "keys readiness stream unavailable"))?;
        let bytes = tokio::time::timeout_at(readiness_deadline, recv.read_to_end(1))
            .await
            .map_err(|_| {
                trace_readiness_path(
                    &conn,
                    ReadinessSite::Open,
                    TraceStage::OpenReplyTimeout,
                    readiness_deadline,
                );
                denied("keys readiness OPEN_REPLY_TIMEOUT")
            })?
            .map_err(|error| readiness_read_failure(&conn, &error))?;
        if bytes != [1] {
            return Err(denied("keys readiness rejected"));
        }
        if tokio::time::Instant::now() >= readiness_deadline {
            trace_readiness_path(
                &conn,
                ReadinessSite::Open,
                TraceStage::OpenAfterReplyDeadline,
                readiness_deadline,
            );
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
            if !readiness_checked {
                trace_readiness_path(
                    &conn,
                    ReadinessSite::Serve,
                    TraceStage::BiAccepted,
                    readiness_deadline,
                );
            }
            let result = async {
                if !self.allowed(conn.remote_id().as_bytes()) {
                    failure_stage = Some(ReadinessStage::AuthDenied);
                    return Err(denied("key authorization expired"));
                }
                let read_deadline = if !readiness_checked {
                    self.wait_readiness_path(&conn, readiness_deadline, ReadinessSite::Serve)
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
async fn write<T: Serialize>(stream: &mut iroh::endpoint::SendStream, value: &T) -> Result<()> {
    let bytes = serde_json::to_vec(value).map_err(|_| denied("keys encoding"))?;
    if bytes.len() > MAX_PAGE_BYTES {
        return Err(denied("key frame too large"));
    }
    stream
        .write_all(&bytes)
        .await
        .map_err(|_| denied("keys write"))
}

#[cfg(test)]
mod selected_path_wait_tests {
    use super::*;
    use std::future::Future;

    // The SDK regression uses actual selected IP paths and the production
    // watcher adapter. The three coordinator tests deliberately keep a private
    // path-ready future Pending on a real, already-selected connection; they do
    // not claim the patched SDK naturally produced an unselected path.

    struct NoMaterial;
    impl PeerKeyHandler for NoMaterial {
        fn page(&self, _: &PeerKeyContext, _: &KeyRequest) -> Result<KeyPage> {
            Err(super::super::snapshot_expired())
        }
        fn revalidate_cached_page(
            &self,
            _: &PeerKeyContext,
            _: &KeyRequest,
            _: &KeyPage,
        ) -> Result<()> {
            Err(super::super::snapshot_expired())
        }
        fn pair_ack(&self, _: &PeerKeyContext, _: &PairAck) -> Result<()> {
            Err(denied("synthetic fixture has no root"))
        }
    }

    struct Fixture {
        endpoint: Endpoint,
        first_peer: Endpoint,
        second_peer: Endpoint,
        _first_client: Connection,
        selected: Connection,
        second_client: Connection,
        second: Connection,
        service: KeyService,
    }
    impl Fixture {
        async fn bind(device: &DeviceIdentity) -> Result<Endpoint> {
            Endpoint::builder(iroh::endpoint::presets::Minimal)
                .secret_key(iroh::SecretKey::from_bytes(device.ed25519_seed()))
                .alpns(vec![KEYS_ALPN.to_vec()])
                .relay_mode(iroh::RelayMode::Disabled)
                .net_report_config(iroh::NetReportConfig::minimal())
                .clear_ip_transports()
                .bind_addr(std::net::SocketAddr::from(([127, 0, 0, 1], 0)))
                .map_err(|_| denied("synthetic bind failed"))?
                .bind()
                .await
                .map_err(|_| denied("synthetic endpoint failed"))
        }
        async fn connect(server: &Endpoint, client: &Endpoint) -> Result<(Connection, Connection)> {
            tokio::try_join!(
                async {
                    client
                        .connect(server.addr(), KEYS_ALPN)
                        .await
                        .map_err(|_| denied("synthetic connect failed"))
                },
                async {
                    server
                        .accept()
                        .await
                        .ok_or_else(|| denied("synthetic accept ended"))?
                        .await
                        .map_err(|_| denied("synthetic handshake failed"))
                }
            )
        }
        async fn new(lifetime: Duration) -> Result<Self> {
            let a = DeviceIdentity::generate(DeviceId::new_v4())?;
            let b = DeviceIdentity::generate(DeviceId::new_v4())?;
            let endpoint = Self::bind(&a).await?;
            let first_peer = Self::bind(&b).await?;
            let second_peer = Self::bind(&b).await?;
            let (first_client, selected) = Self::connect(&endpoint, &first_peer).await?;
            assert!(
                selected
                    .paths()
                    .iter()
                    .any(|p| p.is_selected() && p.is_ip()),
                "initial actual connection must hold the selected IP path"
            );
            // Same authenticated synthetic device, different UDP socket. The
            // patched SDK must select each connection's real established IP path.
            let (second_client, second) = Self::connect(&endpoint, &second_peer).await?;
            assert!(
                second.paths().iter().any(|p| p.is_ip()),
                "fixture must have a real IP path"
            );
            assert!(
                second.paths().iter().any(|p| p.is_selected() && p.is_ip()),
                "patched SDK must select the second connection's own IP path"
            );
            let agent = AgentId::new_v4();
            let service = KeyService::new(agent, a, None);
            service.install(
                KeyScope {
                    authority: [1; 32],
                    subject: [2; 32],
                    agent_id: agent,
                    checkpoint: Checkpoint::default(),
                },
                Arc::new(NoMaterial),
            )?;
            service.permit(PairingPermit::new(
                "ab".repeat(32),
                agent,
                b.public_record(),
                Instant::now() + lifetime,
            )?)?;
            service.track(&selected)?;
            service.track(&second)?;
            Ok(Self {
                endpoint,
                first_peer,
                second_peer,
                _first_client: first_client,
                selected,
                second_client,
                second,
                service,
            })
        }
        async fn close(&self) {
            tokio::join!(
                self.endpoint.close(),
                self.first_peer.close(),
                self.second_peer.close()
            );
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn actual_dual_socket_connections_select_ip_and_pass_readiness() -> Result<()> {
        let f = Fixture::new(Duration::from_secs(10)).await?;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(1);
        for conn in [&f.selected, &f.second] {
            assert!(conn.paths().iter().any(|p| p.is_selected() && p.is_ip()));
            assert!(
                f.service
                    .wait_readiness_path(conn, deadline, ReadinessSite::Serve)
                    .await
                    .is_ok()
            );
            assert!(conn.close_reason().is_none());
            crate::endpoint::require_direct(conn)?;
        }
        f.close().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn coordinator_pending_path_source_uses_the_absolute_deadline() -> Result<()> {
        let f = Fixture::new(Duration::from_secs(10)).await?;
        let start = tokio::time::Instant::now();
        let deadline = start + Duration::from_millis(150);
        assert!(
            f.service
                .wait_readiness_path(&f.selected, deadline, ReadinessSite::Serve)
                .await
                .is_ok()
        );
        let wait = f.service.coordinate_readiness_path(
            &f.second,
            deadline,
            ReadinessSite::Serve,
            std::future::pending::<bool>(),
        );
        tokio::pin!(wait);
        std::future::poll_fn(|cx| {
            assert!(
                wait.as_mut().poll(cx).is_pending(),
                "the coordination source must first be Pending"
            );
            std::task::Poll::Ready(())
        })
        .await;
        let outcome = tokio::time::timeout(Duration::from_secs(1), wait)
            .await
            .map_err(|_| denied("absolute path deadline did not complete"))?;
        assert!(matches!(outcome, Err(ReadinessStage::PathWaitTimeout)));
        assert!(tokio::time::Instant::now() >= deadline);
        // Even an already-selected real SDK path cannot restart an expired budget.
        assert!(matches!(
            f.service
                .wait_readiness_path(&f.second, deadline, ReadinessSite::Serve)
                .await,
            Err(ReadinessStage::PathWaitTimeout)
        ));
        f.close().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn observations_correlate_snapshots_and_compare_only_live_same_endpoint_tuples()
    -> Result<()> {
        let f = Fixture::new(Duration::from_secs(10)).await?;
        let others = vec![
            f.selected.weak_handle(),
            f.selected.weak_handle(),
            f.second.weak_handle(),
        ];
        let directory = Arc::new(Mutex::new(BTreeMap::from([(
            f.second.remote_id(),
            others.clone(),
        )])));
        f.service.observe_handshake(
            &f.second,
            &others,
            Arc::downgrade(&directory),
            b"excluded-bootstrap",
        );
        let context = trace_context(&f.second, None)
            .ok_or_else(|| denied("diagnostic registration failed"))?;
        assert_eq!(
            trace_context(&f.second, None).map(|c| c.seq),
            Some(context.seq)
        );
        let snapshot = PathSnapshot::capture(&f.second);
        let comparison = compare_paths(&f.second, &snapshot, &others, b"excluded-bootstrap");
        assert_eq!(snapshot.path_count, 1);
        assert_eq!(snapshot.ip_count, 1);
        assert_eq!(snapshot.selected_count, 1);
        assert_eq!(
            comparison.other_selected_count, 1,
            "duplicate weak handles are not separate connections"
        );
        assert!(!comparison.other_selected_tuple_present);
        let (_client, matching) = Fixture::connect(&f.endpoint, &f.first_peer).await?;
        f.service.observe_handshake(
            &matching,
            &others,
            Arc::downgrade(&directory),
            b"excluded-bootstrap",
        );
        let next = trace_context(&matching, None)
            .ok_or_else(|| denied("diagnostic registration failed"))?;
        assert!(
            next.seq > context.seq,
            "connection numbers are process-monotonic, not stable_id addresses"
        );
        let matched_snapshot = PathSnapshot::capture(&matching);
        let matched = compare_paths(&matching, &matched_snapshot, &others, b"excluded-bootstrap");
        assert_eq!(
            matched.other_selected_count, 2,
            "both other live connections now have their own selected path"
        );
        assert!(matched.other_selected_tuple_present);
        assert_eq!(
            compare_paths(&matching, &matched_snapshot, &others, KEYS_ALPN).other_selected_count,
            0,
            "excluded endpoint ALPN cannot supply another data tuple"
        );
        let lines = [
            snapshot.readiness_line(
                context.seq,
                ReadinessSite::Serve,
                TraceStage::PathReady,
                123,
            ),
            comparison_line(
                context.seq,
                ReadinessSite::Handshake,
                &snapshot,
                &comparison,
            ),
            comparison_line(context.seq, ReadinessSite::Serve, &snapshot, &comparison),
            matched_snapshot.readiness_line(
                next.seq,
                ReadinessSite::Open,
                TraceStage::OpenAfterReplyDeadline,
                0,
            ),
        ];
        let allowed = [
            "conn_seq",
            "side",
            "site",
            "stage",
            "path_count",
            "ip_count",
            "selected_count",
            "other_selected_count",
            "other_selected_tuple_present",
            "remaining_ms",
        ];
        for line in lines {
            assert!(
                !line.contains(&f.second.remote_id().to_string()),
                "identity leaked in diagnostic"
            );
            assert!(
                !line.contains(&f.second.stable_id().to_string()),
                "stable_id leaked in diagnostic"
            );
            assert!(!line.contains("127.0.0.1"), "address leaked in diagnostic");
            for field in line.split_ascii_whitespace().skip(1) {
                let (name, value) = field
                    .split_once('=')
                    .ok_or_else(|| denied("invalid diagnostic field"))?;
                assert!(allowed.contains(&name), "unexpected diagnostic field");
                if ["side", "site", "stage"].contains(&name) {
                    assert!(value.bytes().all(|c| c.is_ascii_uppercase() || c == b'_'));
                } else if name == "other_selected_tuple_present" {
                    assert!(["true", "false"].contains(&value));
                } else {
                    assert!(value.bytes().all(|c| c.is_ascii_digit()));
                }
            }
        }
        f.selected.close(499u32.into(), b"OBSERVER_REMOTE_CANARY");
        let after = compare_paths(&f.second, &snapshot, &others, b"excluded-bootstrap");
        assert_eq!(
            after.other_selected_count, 0,
            "closed connections are excluded"
        );
        assert!(
            !comparison_line(context.seq, ReadinessSite::Serve, &snapshot, &after)
                .contains("OBSERVER_REMOTE_CANARY")
        );
        f.close().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn coordinator_pending_path_source_ends_on_real_peer_close_without_reason_echo()
    -> Result<()> {
        let f = Fixture::new(Duration::from_secs(10)).await?;
        let wait = f.service.coordinate_readiness_path(
            &f.second,
            tokio::time::Instant::now() + Duration::from_secs(3),
            ReadinessSite::Serve,
            std::future::pending::<bool>(),
        );
        tokio::pin!(wait);
        std::future::poll_fn(|cx| {
            assert!(wait.as_mut().poll(cx).is_pending());
            std::task::Poll::Ready(())
        })
        .await;
        f.second_client
            .close(499u32.into(), b"PATH_WAIT_REMOTE_CANARY");
        let outcome = tokio::time::timeout(Duration::from_secs(1), wait)
            .await
            .map_err(|_| denied("path wait ignored connection close"))?;
        assert!(matches!(outcome, Err(ReadinessStage::DirectClosed)));
        f.close().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn coordinator_pending_path_source_is_cancelled_by_real_expiring_authority_tracker()
    -> Result<()> {
        let f = Fixture::new(Duration::from_millis(150)).await?;
        let wait = f.service.coordinate_readiness_path(
            &f.second,
            tokio::time::Instant::now() + Duration::from_secs(3),
            ReadinessSite::Serve,
            std::future::pending::<bool>(),
        );
        tokio::pin!(wait);
        std::future::poll_fn(|cx| {
            assert!(wait.as_mut().poll(cx).is_pending());
            std::task::Poll::Ready(())
        })
        .await;
        let outcome = tokio::time::timeout(Duration::from_secs(1), wait)
            .await
            .map_err(|_| denied("path wait ignored expiring authority tracker"))?;
        assert!(matches!(outcome, Err(ReadinessStage::AuthDenied)));
        assert!(f.second.close_reason().is_some());
        f.close().await;
        Ok(())
    }
}
