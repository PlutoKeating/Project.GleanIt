#![forbid(unsafe_code)]
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::todo)]
//! `gleanitd` 的 `gleanit-fabric` 接入层：账号 Registry DirectIp 节点、成员历史持久化、
//! 分页 Packfile 同步与 `peer_engine` 材料交换。
//!
//! 旧 Hub 会话、租约见证、Webhook/云恢复与短码配对已移除；本模块不持有 Hub 客户端或令牌。

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use gleanit_crypto::{
    AccountRootKey, DevicePublicRecord, EpochKey, EpochKeyRing, SealedPackfile, hex_decode_fixed,
    hex_encode,
};
use gleanit_fabric::{
    FabricNode, FabricNodeConfig, FabricRpcHandler, FabricRpcRequest, FabricRpcResponse,
    PeerPathKind, SpineSyncActor,
};
use gleanit_spine::MaterializedStore;
use gleanit_types::{AgentId, DeviceId, Epoch, GleanItError, Result};
use serde::{Deserialize, Serialize};

pub mod peer_engine;

use crate::daemon::{SharedDaemonCore, now_unix_ms};

pub(crate) type SharedCoreSlot = Arc<Mutex<Option<Weak<SharedDaemonCore>>>>;

#[derive(Default, Serialize, Deserialize)]
struct PersistedMembershipState {
    /// May be learned after adoption; an older epoch is never required for readiness.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    epoch1_key: Option<String>,
    #[serde(default)]
    extra_epoch_keys: Vec<(u64, String)>,
    #[serde(default)]
    peer_devices: Vec<DevicePublicRecord>,
    /// 根签名的成员变更日志（含创世那一条）。根私钥用口令封存后，启动时靠它恢复设备环。
    #[serde(default)]
    membership_log: Vec<gleanit_crypto::SignedMembershipChange>,
}

impl PersistedMembershipState {
    fn restore(
        self,
        agent_id: AgentId,
        root_pubkey: [u8; 32],
        mut records: Vec<DevicePublicRecord>,
        epoch1: Option<EpochKey>,
    ) -> Result<EpochKeyRing> {
        if self.membership_log.is_empty() {
            return Err(GleanItError::IntegrityViolation {
                detail: String::from("持久成员状态缺少签名日志，拒绝恢复为创世纪元"),
            });
        }
        let mut keys = BTreeMap::new();
        if let Some(key) = epoch1 {
            keys.insert(Epoch::new(1), key);
        }
        if let Some(encoded) = self.epoch1_key {
            let key = EpochKey::from_bytes(hex_decode_fixed::<32>("membership.epoch1", &encoded)?);
            if keys
                .get(&Epoch::new(1))
                .is_some_and(|existing| existing.as_bytes() != key.as_bytes())
            {
                return Err(GleanItError::IntegrityViolation {
                    detail: "persisted epoch1 conflict".into(),
                });
            }
            keys.insert(Epoch::new(1), key);
        }
        for (epoch, key_hex) in self.extra_epoch_keys {
            if epoch <= 1 || keys.contains_key(&Epoch::new(epoch)) {
                return Err(GleanItError::IntegrityViolation {
                    detail: String::from("持久成员状态含重复或非法的额外纪元钥匙槽"),
                });
            }
            keys.insert(
                Epoch::new(epoch),
                EpochKey::from_bytes(hex_decode_fixed::<32>(
                    "membership.extra_epoch_key",
                    &key_hex,
                )?),
            );
        }
        records.extend(self.peer_devices);
        EpochKeyRing::restore_verified(agent_id, root_pubkey, &records, self.membership_log, keys)
    }
}

/// Restore the original signed membership; an unavailable historical epoch1 is
/// not replaced or required. The current authorized key determines readiness.
pub(crate) fn restore_ring_from_log_optional(
    glit_home: &Path,
    agent_id: AgentId,
    root_pubkey: [u8; 32],
    local: DevicePublicRecord,
    epoch1: Option<EpochKey>,
) -> Result<EpochKeyRing> {
    let state = decode_membership_state(glit_home)?.ok_or_else(|| GleanItError::StorageError {
        detail: String::from("根密钥封存着，但找不到成员变更日志：无法恢复设备环"),
    })?;
    state.restore(agent_id, root_pubkey, vec![local], epoch1)
}

const FABRIC_MEMBERSHIP_REL_PATH: &str = "fabric/membership_state.json";

/// 损坏文件保留原位并报错，后续启动仍失败关闭，不把移走文件后的 home 当作全新安装。
fn decode_membership_state(glit_home: &Path) -> Result<Option<PersistedMembershipState>> {
    let path = glit_home.join(FABRIC_MEMBERSHIP_REL_PATH);
    let raw = match fs::read(&path) {
        Ok(raw) => raw,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => {
            return Err(GleanItError::StorageError {
                detail: format!("读取持久成员状态失败: {e}"),
            });
        }
    };
    serde_json::from_slice(&raw)
        .map(Some)
        .map_err(|_| GleanItError::IntegrityViolation {
            detail: String::from("持久成员状态格式损坏，拒绝恢复为创世纪元"),
        })
}

/// 启动时验证并重放原始成员签名日志；完整恢复成功后一次替换环，不重新签发或部分发布。
pub(crate) fn apply_persisted_membership(
    glit_home: &Path,
    ring: &mut EpochKeyRing,
    root_key: &AccountRootKey,
) -> Result<()> {
    let root_pubkey = root_key.verifying_key_bytes()?;
    if &root_pubkey != ring.root_verifying_key() {
        return Err(GleanItError::IntegrityViolation {
            detail: String::from("恢复成员状态的根公钥与本机密钥环不一致"),
        });
    }
    let Some(state) = decode_membership_state(glit_home)? else {
        // These independently persisted files are written by the sovereign startup
        // path. Missing membership must not reset an already initialized identity
        // or spine, even when the lost file contained the only revocation log.
        for relative in ["identity/sovereign_state.json", "spine/spine.sqlite"] {
            if glit_home
                .join(relative)
                .try_exists()
                .map_err(|e| GleanItError::StorageError {
                    detail: format!("核对主权初始化状态失败: {e}"),
                })?
            {
                return Err(GleanItError::IntegrityViolation {
                    detail: String::from("已有主权身份或脊柱却缺少成员历史，拒绝重新创世"),
                });
            }
        }
        let [genesis] = ring.membership_log() else {
            return Err(GleanItError::IntegrityViolation {
                detail: String::from("首次初始化必须持有唯一签名创世记录"),
            });
        };
        if ring.current_epoch() != Epoch::new(1)
            || genesis.op != gleanit_crypto::MemberOperation::AddDevice
            || genesis.epoch != Epoch::new(1)
        {
            return Err(GleanItError::IntegrityViolation {
                detail: String::from("首次初始化成员记录不是创世加入"),
            });
        }
        return persist_membership(glit_home, ring, genesis.device_id);
    };
    let epoch1 = ring
        .epoch_key(Epoch::new(1))
        .ok_or_else(|| GleanItError::IntegrityViolation {
            detail: String::from("本机缺少原始创世纪元钥匙"),
        })?
        .clone();
    let restored = state.restore(
        ring.agent_id(),
        root_pubkey,
        ring.active_devices().values().cloned().collect(),
        Some(epoch1),
    )?;
    *ring = restored;
    Ok(())
}

/// 持久化当前活跃成员设备（不含本机）与踢人轮换后的全部纪元密钥；文件权限严格 `0600`。
pub(crate) fn persist_membership(
    glit_home: &Path,
    ring: &EpochKeyRing,
    local_device: DeviceId,
) -> Result<()> {
    let mut extra_epoch_keys = Vec::new();
    for epoch in 2..=ring.current_epoch().get() {
        if let Some(key) = ring.epoch_key(Epoch::new(epoch)) {
            extra_epoch_keys.push((epoch, hex_encode(key.as_bytes())));
        }
    }
    let peer_devices: Vec<DevicePublicRecord> = ring
        .active_devices()
        .iter()
        .filter(|(id, _)| **id != local_device)
        .map(|(_, rec)| rec.clone())
        .collect();
    let state = PersistedMembershipState {
        epoch1_key: ring
            .epoch_key(Epoch::new(1))
            .map(|key| hex_encode(key.as_bytes())),
        extra_epoch_keys,
        peer_devices,
        membership_log: ring.membership_log().to_vec(),
    };
    let bytes =
        serde_json::to_vec_pretty(&state).map_err(|e| GleanItError::SerializationError {
            detail: format!("编码 fabric 成员状态失败: {e}"),
        })?;
    crate::daemon::write_private_file_atomic(&glit_home.join(FABRIC_MEMBERSHIP_REL_PATH), &bytes)?;
    fs::File::open(glit_home.join("fabric"))
        .and_then(|directory| directory.sync_all())
        .map_err(|_| GleanItError::StorageError {
            detail: "sync membership directory failed".into(),
        })
}

/// `glit status` 中的 fabric 段落。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FabricStatus {
    #[serde(default)]
    pub data_sync: String,
    #[serde(default)]
    pub direct_objects_enabled: bool,
    #[serde(default)]
    pub last_direct_sync_ms: Option<u64>,
    pub enabled: bool,
    pub logged_in: bool,
    pub hub_url: Option<String>,
    pub peer_count: usize,
    pub lease: String,
    pub witness_epoch: Option<u64>,
    pub highest_seen_epoch: u64,
    pub last_sync_cursor: u64,
    pub endpoint_id_hex: Option<String>,
    pub qad_port: Option<u16>,
}

impl FabricStatus {
    #[must_use]
    pub fn disabled() -> Self {
        Self {
            data_sync: String::from("disabled"),
            direct_objects_enabled: false,
            last_direct_sync_ms: None,
            enabled: false,
            logged_in: false,
            hub_url: None,
            peer_count: 0,
            lease: String::from("disabled"),
            witness_epoch: None,
            highest_seen_epoch: 0,
            last_sync_cursor: 0,
            endpoint_id_hex: None,
            qad_port: None,
        }
    }
}

/// `glit nodes` 单行节点视图（`direct` / `relay` / `disconnected` / `self`）。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FabricPeerRow {
    pub device_id: String,
    pub endpoint_id_hex: String,
    pub role: String,
    pub authorized: bool,
    pub path_kind: String,
    pub path_detail: String,
    pub capability_tags: Vec<String>,
    pub available_harnesses: Vec<String>,
    pub os: String,
    pub arch: String,
    pub sandbox_available: bool,
    pub active_workers: u32,
    pub max_workers: u32,
}

/// `glit nodes` 汇总视图。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FabricNodesReport {
    pub enabled: bool,
    pub hub_url: Option<String>,
    pub local_device_id: Option<DeviceId>,
    pub local_endpoint_id_hex: Option<String>,
    pub router_holder: Option<DeviceId>,
    pub witness_epoch: u64,
    pub lease: String,
    pub last_sync_cursor: u64,
    pub peers: Vec<FabricPeerRow>,
}

impl FabricNodesReport {
    #[must_use]
    pub fn disabled() -> Self {
        Self {
            enabled: false,
            hub_url: None,
            local_device_id: None,
            local_endpoint_id_hex: None,
            router_holder: None,
            witness_epoch: 0,
            lease: String::from("disabled"),
            last_sync_cursor: 0,
            peers: Vec::new(),
        }
    }
}

fn lock_or_storage<T>(m: &Mutex<T>) -> Result<std::sync::MutexGuard<'_, T>> {
    m.lock().map_err(|_| GleanItError::StorageError {
        detail: String::from("fabric 运行时锁异常"),
    })
}

impl From<gleanit_fabric::PeerStatusSnapshot> for FabricPeerRow {
    fn from(peer: gleanit_fabric::PeerStatusSnapshot) -> Self {
        let (kind, detail) = match &peer.path {
            PeerPathKind::DirectIp { addr, rtt_ms } => {
                (String::from("direct"), format!("{addr} rtt={rtt_ms}ms"))
            }
            PeerPathKind::Relay { relay_url, rtt_ms } => {
                (String::from("relay"), format!("{relay_url} rtt={rtt_ms}ms"))
            }
            PeerPathKind::Disconnected => (String::from("disconnected"), String::new()),
        };
        let cap = peer.capabilities.as_ref();
        Self {
            device_id: peer.device_id.to_string(),
            endpoint_id_hex: peer.endpoint_id_hex,
            role: String::from("peer"),
            authorized: peer.authorized,
            path_kind: kind,
            path_detail: detail,
            capability_tags: cap
                .map(|c| c.capability_tags.iter().cloned().collect())
                .unwrap_or_default(),
            available_harnesses: cap
                .map(|c| c.available_harnesses.clone())
                .unwrap_or_default(),
            os: cap.map(|c| c.os.clone()).unwrap_or_default(),
            arch: cap.map(|c| c.arch.clone()).unwrap_or_default(),
            sandbox_available: cap.is_some_and(|c| c.sandbox_available),
            active_workers: cap.map_or(0, |c| c.active_workers),
            max_workers: cap.map_or(0, |c| c.max_workers),
        }
    }
}

struct DaemonFabricRpcHandler {
    core_slot: SharedCoreSlot,
    wake: Option<Arc<DirectWake>>,
}

#[derive(Default)]
struct DirectWake {
    seen: Mutex<BTreeMap<DeviceId, (Epoch, u64)>>,
    signal: tokio::sync::Notify,
}

impl DaemonFabricRpcHandler {
    fn core(&self) -> Option<Arc<SharedDaemonCore>> {
        self.core_slot
            .lock()
            .ok()
            .and_then(|g| g.as_ref().and_then(Weak::upgrade))
    }

    fn error_response(err: &GleanItError) -> FabricRpcResponse {
        FabricRpcResponse::Error {
            code: String::from(err.code().as_str()),
            detail: err.to_string(),
        }
    }
}

impl FabricRpcHandler for DaemonFabricRpcHandler {
    fn history_page(
        &self,
        sender: DeviceId,
        heads: Vec<(DeviceId, u64)>,
    ) -> Result<(Vec<SealedPackfile>, u64)> {
        if self.wake.is_none() || heads.len() > 4096 {
            return Err(history_error("history request outside registry scope"));
        }
        let core = self
            .core()
            .ok_or_else(|| history_error("daemon unavailable"))?;
        let (seen, agent_id) = {
            let mut state = lock_or_storage(&core.state)?;
            let spine = state.kernel.spine_mut();
            let local = spine
                .store()
                .device_chain_head(spine.local_device().device_id())?
                .map_or(0, |v| v.0);
            if local
                != spine
                    .store()
                    .latest_checkpoint()?
                    .filter(|cp| cp.device_id == spine.local_device().device_id())
                    .map_or(0, |cp| cp.last_seq)
            {
                spine.seal_checkpoint(None, now_unix_ms())?;
            }
            (
                spine.store().device_chain_head(sender)?.map_or(0, |v| v.0),
                spine.agent_id(),
            )
        };
        let packs = history_page_from_store(&core.config.gleanit_home, heads, agent_id)?;
        Ok((packs, seen))
    }
    fn receive_notice(&self, peer: DeviceId, frame: &[u8; 72]) -> bool {
        let (Some(core), Some(wake)) = (self.core(), &self.wake) else {
            return false;
        };
        let Ok(state) = core.state.try_lock() else {
            return false;
        };
        let ring = state.kernel.spine().epoch_ring();
        let Ok(mut seen) = wake.seen.lock() else {
            return false;
        };
        let epoch = ring.current_epoch();
        let floor = seen.get(&peer).filter(|s| s.0 == epoch).map_or(0, |s| s.1);
        let Ok(head) = gleanit_fabric::notify::verify(ring, peer, 0, frame) else {
            return false;
        };
        if head <= floor {
            return true;
        }
        seen.insert(peer, (epoch, head));
        wake.signal.notify_one();
        true
    }
    fn handle_rpc(
        &self,
        authenticated_peer_device: DeviceId,
        req: FabricRpcRequest,
    ) -> FabricRpcResponse {
        let Some(core) = self.core() else {
            return FabricRpcResponse::Error {
                code: String::from("STORAGE_ERROR"),
                detail: String::from("守护进程内核尚未就绪"),
            };
        };
        match req {
            FabricRpcRequest::Ping { .. } => FabricRpcResponse::Pong {
                responder_device_id: authenticated_peer_device,
                capability: None,
            },
            FabricRpcRequest::PushPackfiles { packs, .. } => {
                if self.wake.is_some() {
                    return Self::error_response(&history_error("registry requires paged history"));
                }
                let Ok(mut state) = core.state.lock() else {
                    return FabricRpcResponse::Error {
                        code: String::from("STORAGE_ERROR"),
                        detail: String::from("daemon lock poisoned"),
                    };
                };
                match SpineSyncActor::ingest_packfiles_and_rehydrate(
                    &mut state.kernel,
                    &packs,
                    now_unix_ms(),
                ) {
                    Ok((ingested, _)) => FabricRpcResponse::PackfilesAck {
                        ingested_events: ingested,
                    },
                    Err(e) => Self::error_response(&e),
                }
            }
            FabricRpcRequest::PullPackfiles { known_heads, .. } => {
                if self.wake.is_some() {
                    return Self::error_response(&history_error("registry requires paged history"));
                }
                let Ok(state) = core.state.lock() else {
                    return FabricRpcResponse::Error {
                        code: String::from("STORAGE_ERROR"),
                        detail: String::from("daemon lock poisoned"),
                    };
                };
                let heads: BTreeMap<DeviceId, u64> = known_heads.into_iter().collect();
                let available = match state.kernel.spine().store().list_packfiles() {
                    Ok(packs) => packs,
                    Err(error) => return Self::error_response(&error),
                };
                let packs = available
                    .into_iter()
                    .filter(|p| {
                        let peer_seq = heads.get(&p.aad.device_id).copied().unwrap_or(0);
                        p.aad.last_seq > peer_seq
                    })
                    .collect();
                FabricRpcResponse::PackfilesBatch { packs }
            }
            _ => FabricRpcResponse::Error {
                code: String::from("PERMISSION_DENIED"),
                detail: String::from("legacy fabric control disabled"),
            },
        }
    }
}

fn history_error(detail: &str) -> GleanItError {
    GleanItError::StorageError {
        detail: detail.into(),
    }
}

/// Read one chain-contiguous unit, not the entire SQLite pack_json column.
/// Core/external packs with overlapping ranges must be verified in one transaction.
fn history_page_from_store(
    home: &Path,
    heads: Vec<(DeviceId, u64)>,
    agent_id: AgentId,
) -> Result<Vec<SealedPackfile>> {
    let db_err = |_: rusqlite::Error| history_error("history page unavailable");
    let mut db = rusqlite::Connection::open_with_flags(
        home.join("spine/spine.sqlite"),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .map_err(db_err)?;
    let tx = db.transaction().map_err(db_err)?;
    let heads = heads
        .into_iter()
        .map(|(id, seq)| (id.to_string(), seq))
        .collect::<BTreeMap<_, _>>();
    let json = serde_json::to_string(&heads).map_err(|_| history_error("invalid heads"))?;
    let mut cursor = tx.prepare("SELECT p.pack_id,p.device_id,p.first_seq,p.last_seq FROM packfiles p LEFT JOIN json_each(?1) h ON p.device_id=h.key WHERE p.last_seq>COALESCE(h.value,0) ORDER BY p.device_id,p.first_seq,p.pack_id LIMIT 257").map_err(db_err)?;
    let mut rows = cursor.query([json]).map_err(db_err)?;
    let mut page = Vec::new();
    let mut range: Option<(String, u64)> = None;
    let mut bytes = 0usize;
    while let Some(row) = rows.next().map_err(db_err)? {
        let device: String = row.get(1).map_err(db_err)?;
        let seq = |column: usize| {
            u64::try_from(row.get::<_, i64>(column).map_err(db_err)?)
                .map_err(|_| history_error("negative pack sequence"))
        };
        let first = seq(2)?;
        let last = seq(3)?;
        if range
            .as_ref()
            .is_some_and(|(d, end)| d != &device || first > *end)
        {
            break;
        }
        let end = range.as_ref().map_or(last, |(_, end)| last.max(*end));
        range = Some((device, end));
        if page.len() >= 256 {
            return Err(history_error("overlapping pack group exceeds page limit"));
        }
        let id: String = row.get(0).map_err(db_err)?;
        let raw: String = tx
            .query_row(
                "SELECT pack_json FROM packfiles WHERE pack_id=?1",
                [id],
                |r| r.get(0),
            )
            .map_err(db_err)?;
        let pack: SealedPackfile =
            serde_json::from_str(&raw).map_err(|_| history_error("invalid stored pack"))?;
        if pack.aad.agent_id != agent_id {
            return Err(history_error("stored replica belongs to another Agent"));
        }
        bytes = bytes.saturating_add(pack.ciphertext.len());
        if bytes > 63 << 20 {
            return Err(history_error("overlapping pack group exceeds page limit"));
        }
        page.push(pack);
    }
    Ok(page)
}

/// Registry data plane has no Hub config, session, client, or lease coordinator.
pub(crate) struct RegistryDirect {
    pub(crate) node: FabricNode,
    expected_peers: AtomicUsize,
    last_ok: AtomicU64,
    complete: AtomicBool,
}

impl RegistryDirect {
    pub(crate) async fn bind(
        core: &Arc<SharedDaemonCore>,
        registry: Option<&Arc<gleanit_fabric::registry_witness::RegistryWitness>>,
        deployment: &gleanit_fabric::ControlPlaneConfig,
        ca: Option<&[u8]>,
    ) -> Result<Arc<Self>> {
        let config = {
            let state = lock_or_storage(&core.state)?;
            let spine = state.kernel.spine();
            FabricNodeConfig {
                agent_id: spine.agent_id(),
                device: spine.local_device().clone(),
                epoch_ring: spine.epoch_ring().clone(),
                bind_ipv4: None,
                enable_mdns: true,
                discover_overlay_interfaces: true,
                relay: Some(gleanit_fabric::FabricRelaySettings {
                    relay_url: deployment.bootstrap_url().into(),
                    qad_port: deployment.qad_port(),
                    auth_token: None,
                    custom_ca_certs_der: ca.map(|bytes| vec![bytes.to_vec()]).unwrap_or_default(),
                }),
                local_capabilities: None,
            }
        };
        let expected_peers = config.epoch_ring.active_devices().len().saturating_sub(1);
        let weak = Arc::downgrade(core);
        let wake = Arc::new(DirectWake::default());
        let handler = Arc::new(DaemonFabricRpcHandler {
            core_slot: Arc::new(Mutex::new(Some(weak.clone()))),
            wake: Some(wake.clone()),
        });
        let node = tokio::time::timeout(
            Duration::from_secs(3),
            FabricNode::bind_with_membership(
                config,
                registry.map(|_| handler as Arc<dyn FabricRpcHandler>),
                registry.map(|r| r.verified_peers()),
            ),
        )
        .await
        .map_err(|_| GleanItError::StorageError {
            detail: "direct endpoint bind timeout".into(),
        })??;
        node.configure_data_qad(deployment.qad_url(), deployment.qad_port())
            .await?;
        let direct = Arc::new(Self {
            node,
            expected_peers: AtomicUsize::new(expected_peers),
            last_ok: AtomicU64::new(0),
            complete: AtomicBool::new(false),
        });
        Ok(direct)
    }

    pub(crate) fn record_sync(&self, expected: usize, complete: bool) {
        self.expected_peers.store(expected, Ordering::SeqCst);
        self.complete.store(complete, Ordering::SeqCst);
        if complete {
            self.last_ok.store(now_unix_ms(), Ordering::SeqCst);
        }
    }

    pub(crate) fn fill_nodes(&self, report: &mut FabricNodesReport) {
        report.enabled = true;
        report.local_endpoint_id_hex = self
            .node
            .endpoint_id()
            .ok()
            .map(|id| hex_encode(id.as_bytes()));
        report.peers = self
            .node
            .peer_statuses()
            .into_iter()
            .map(FabricPeerRow::from)
            .collect();
    }

    pub(crate) fn fill_status(&self, status: &mut FabricStatus) {
        let peers = self.node.peer_statuses();
        status.enabled = true;
        status.direct_objects_enabled = self.node.direct_objects_enabled();
        status.peer_count = peers.len();
        status.endpoint_id_hex = self
            .node
            .endpoint_id()
            .ok()
            .map(|id| hex_encode(id.as_bytes()));
        let last = self.last_ok.load(Ordering::SeqCst);
        status.last_direct_sync_ms = (last != 0).then_some(last);
        if self.complete.load(Ordering::SeqCst)
            && !peers.is_empty()
            && peers.len() == self.expected_peers.load(Ordering::SeqCst)
            && peers
                .iter()
                .all(|p| matches!(p.path, PeerPathKind::DirectIp { .. }))
        {
            status.data_sync = "synced".into();
        }
    }
}

#[cfg(test)]
mod membership_restore_tests {
    use super::*;
    use crate::{DaemonConfig, GleanItDaemon, IpcClient, IpcRequest, IpcResponse};
    use gleanit_crypto::DeviceIdentity;
    use gleanit_spine::{RusqliteWalStore, SpineEngine};
    use std::error::Error;
    use std::path::PathBuf;

    type TestResult = std::result::Result<(), Box<dyn Error>>;

    struct Home(PathBuf);
    impl Drop for Home {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn offline_config(home: &Path) -> DaemonConfig {
        let mut config = DaemonConfig::new_with_witness_mode(
            home.to_path_buf(),
            crate::registry_lease::WitnessMode::Disabled,
        );
        config.discovery_search_paths = Some(Vec::new());
        config
    }

    fn genesis()
    -> std::result::Result<(Home, SpineEngine<RusqliteWalStore>, AccountRootKey), Box<dyn Error>>
    {
        let home = Home(std::env::temp_dir().join(format!("mr-{}", AgentId::new_v4())));
        let mut daemon = GleanItDaemon::start(offline_config(&home.0))?;
        daemon.shutdown()?;
        let (spine, root) = crate::daemon::open_restored_spine(&home.0)?;
        Ok((home, spine, root.ok_or("missing synthetic root")?))
    }

    #[test]
    fn daemon_restart_preserves_epoch_two_keys_and_original_signed_history() -> TestResult {
        let (home, mut spine, root) = genesis()?;
        let local = spine.local_device().clone();
        let b = DeviceIdentity::from_seeds(DeviceId::new_v4(), [21; 32], [22; 32])?;
        let c = DeviceIdentity::from_seeds(DeviceId::new_v4(), [23; 32], [24; 32])?;
        let ring = spine.epoch_ring_mut();
        ring.add_device(&root, b.public_record())?;
        ring.revoke_device(&root, b.device_id())?;
        ring.add_device(&root, c.public_record())?;
        persist_membership(&home.0, ring, local.device_id())?;
        let expected = ring.clone();
        let persisted = fs::read(home.0.join(FABRIC_MEMBERSHIP_REL_PATH))?;
        drop(spine);

        let mut daemon = GleanItDaemon::start(offline_config(&home.0))?;
        let client = IpcClient::from_runtime_info(daemon.runtime_info(), daemon.ipc_token().into());
        assert!(matches!(
            client.call(&IpcRequest::SeaFocusSet { self_weight: 0.43 })?,
            IpcResponse::SeaFocusSet(_)
        ));
        daemon.shutdown()?;
        assert_eq!(
            fs::read(home.0.join(FABRIC_MEMBERSHIP_REL_PATH))?,
            persisted
        );

        let (restored, _) = crate::daemon::open_restored_spine(&home.0)?;
        let ring = restored.epoch_ring();
        assert_eq!(ring.current_epoch(), Epoch::new(2));
        assert_eq!(ring.membership_log(), expected.membership_log());
        assert_eq!(ring.active_devices(), expected.active_devices());
        assert!(!ring.is_device_active(b.device_id()));
        for epoch in [Epoch::new(1), Epoch::new(2)] {
            assert!(ring.epoch_key(epoch) == expected.epoch_key(epoch));
        }
        for device in [&local, &c] {
            let wrapper = ring
                .wrapped_entry_for(Epoch::new(2), device.device_id())
                .ok_or("missing restored wrapper")?;
            assert!(
                Some(&EpochKeyRing::unwrap_for_device(device, wrapper)?)
                    == ring.current_epoch_key()
            );
        }
        let events = restored.store().list_device_events(local.device_id())?;
        assert_eq!(events.last().ok_or("missing daemon write")?.header.epoch, 2);
        Ok(())
    }

    #[test]
    fn registry_history_serves_verified_same_agent_replicas_without_changing_authors() -> TestResult
    {
        let (home, mut a, root) = genesis()?;
        let bd = DeviceIdentity::generate(DeviceId::new_v4())?;
        a.epoch_ring_mut().add_device(&root, bd.public_record())?;
        let mut b = SpineEngine::new(
            a.agent_id(),
            bd.clone(),
            a.epoch_ring().clone(),
            gleanit_types::HlcTimestamp::from_parts(
                now_unix_ms(),
                0,
                bd.device_id().hlc_node_tag(),
            ),
            RusqliteWalStore::open(&home.0.join("peer.sqlite"))?,
        )?;
        b.append_event(
            gleanit_crypto::PackCompartment::Core,
            r#"{"kind":"synthetic-peer-history"}"#,
            now_unix_ms(),
        )?;
        b.seal_checkpoint(None, now_unix_ms())?;
        let packs = b.store().list_packfiles()?;
        let key = a.epoch_ring().current_epoch_key().ok_or("key")?.clone();
        a.ingest_remote_packfiles(&packs, &key, bd.ed25519_public_key(), now_unix_ms())?;
        a.seal_checkpoint(None, now_unix_ms())?;
        assert!(
            a.store()
                .list_packfiles()?
                .iter()
                .any(|p| p.aad.device_id == bd.device_id())
        );
        let local = a.local_device().device_id();
        let seen = a.store().device_chain_head(local)?.ok_or("local head")?.0;
        let page = history_page_from_store(&home.0, vec![(local, seen)], a.agent_id())?;
        assert!(!page.is_empty());
        assert!(page.iter().all(|p| p.aad.device_id == bd.device_id()));
        assert_eq!(page, packs);
        Ok(())
    }

    #[test]
    fn rejected_persisted_membership_never_publishes_partial_state() -> TestResult {
        let (home, spine, root) = genesis()?;
        let local = spine.local_device().clone();
        let original = spine.epoch_ring().clone();
        let mut with_peer = original.clone();
        let b = DeviceIdentity::from_seeds(DeviceId::new_v4(), [25; 32], [26; 32])?;
        with_peer.add_device(&root, b.public_record())?;
        persist_membership(&home.0, &with_peer, local.device_id())?;
        let path = home.0.join(FABRIC_MEMBERSHIP_REL_PATH);
        let valid = fs::read(&path)?;
        drop(spine);

        for case in [
            "missing_log",
            "tampered_log",
            "future_key",
            "invalid_key",
            "invalid_peer",
            "duplicate_epoch",
            "replace_genesis",
        ] {
            let mut state: PersistedMembershipState = serde_json::from_slice(&valid)?;
            match case {
                "missing_log" => state.membership_log.clear(),
                "tampered_log" => state
                    .membership_log
                    .first_mut()
                    .ok_or("missing log")?
                    .root_signature
                    .clear(),
                "future_key" => state.extra_epoch_keys.push((2, hex_encode(&[27; 32]))),
                "invalid_key" => state.extra_epoch_keys.push((2, "invalid-hex".into())),
                "invalid_peer" => state
                    .peer_devices
                    .first_mut()
                    .ok_or("missing peer")?
                    .xwing_pubkey
                    .clear(),
                "duplicate_epoch" => state
                    .extra_epoch_keys
                    .extend([(2, hex_encode(&[27; 32])), (2, hex_encode(&[28; 32]))]),
                "replace_genesis" => state.extra_epoch_keys.push((1, hex_encode(&[27; 32]))),
                _ => return Err("unknown test case".into()),
            }
            let invalid = serde_json::to_vec(&state)?;
            fs::write(&path, &invalid)?;
            let mut target = original.clone();
            assert!(
                apply_persisted_membership(&home.0, &mut target, &root).is_err(),
                "{case}"
            );
            assert_eq!(target.current_epoch(), original.current_epoch(), "{case}");
            assert_eq!(target.membership_log(), original.membership_log(), "{case}");
            assert_eq!(target.active_devices(), original.active_devices(), "{case}");
            assert!(
                target.current_epoch_key() == original.current_epoch_key(),
                "{case}"
            );
            assert_eq!(
                target.wrapped_entry_for(Epoch::new(1), local.device_id()),
                original.wrapped_entry_for(Epoch::new(1), local.device_id()),
                "{case}"
            );
            assert!(target.epoch_key(Epoch::new(2)).is_none(), "{case}");
            for _ in 0..2 {
                assert!(
                    GleanItDaemon::start(offline_config(&home.0)).is_err(),
                    "{case}"
                );
                assert_eq!(
                    fs::read(&path)?,
                    invalid,
                    "failed startup must preserve evidence: {case}"
                );
            }
        }
        Ok(())
    }

    #[test]
    fn restoring_with_a_different_root_rejects_without_mutation() -> TestResult {
        let (home, spine, root) = genesis()?;
        let original = spine.epoch_ring().clone();
        persist_membership(&home.0, &original, spine.local_device().device_id())?;
        let mut target = original.clone();
        assert!(
            apply_persisted_membership(&home.0, &mut target, &AccountRootKey::from_bytes([29; 32]))
                .is_err()
        );
        assert_eq!(target.membership_log(), original.membership_log());
        assert!(target.current_epoch_key() == original.current_epoch_key());
        apply_persisted_membership(&home.0, &mut target, &root)?;
        assert_eq!(target.membership_log(), original.membership_log());
        Ok(())
    }

    #[test]
    fn missing_entire_membership_file_cannot_reset_epoch_after_restart() -> TestResult {
        let (home, mut spine, root) = genesis()?;
        let local_id = spine.local_device().device_id();
        let b = DeviceIdentity::from_seeds(DeviceId::new_v4(), [31; 32], [32; 32])?;
        spine
            .epoch_ring_mut()
            .add_device(&root, b.public_record())?;
        spine.epoch_ring_mut().revoke_device(&root, b.device_id())?;
        persist_membership(&home.0, spine.epoch_ring(), local_id)?;
        drop(spine);
        let mut daemon = GleanItDaemon::start(offline_config(&home.0))?;
        let client = IpcClient::from_runtime_info(daemon.runtime_info(), daemon.ipc_token().into());
        assert!(matches!(
            client.call(&IpcRequest::SeaFocusSet { self_weight: 0.43 })?,
            IpcResponse::SeaFocusSet(_)
        ));
        daemon.shutdown()?;
        fs::remove_file(home.0.join(FABRIC_MEMBERSHIP_REL_PATH))?;
        for _ in 0..2 {
            assert!(
                GleanItDaemon::start(offline_config(&home.0)).is_err(),
                "missing history must never be replaced by epoch-one genesis"
            );
            assert!(!home.0.join(FABRIC_MEMBERSHIP_REL_PATH).exists());
        }
        Ok(())
    }

    #[test]
    fn persisted_old_add_replay_cannot_revive_revoked_peer() -> TestResult {
        let (home, mut spine, root) = genesis()?;
        let local_id = spine.local_device().device_id();
        let b = DeviceIdentity::from_seeds(DeviceId::new_v4(), [33; 32], [34; 32])?;
        let old_add = spine
            .epoch_ring_mut()
            .add_device(&root, b.public_record())?;
        spine.epoch_ring_mut().revoke_device(&root, b.device_id())?;
        persist_membership(&home.0, spine.epoch_ring(), local_id)?;
        let path = home.0.join(FABRIC_MEMBERSHIP_REL_PATH);
        let mut state: PersistedMembershipState = serde_json::from_slice(&fs::read(&path)?)?;
        state.membership_log.push(old_add);
        state.peer_devices.push(b.public_record());
        fs::write(&path, serde_json::to_vec(&state)?)?;
        drop(spine);
        for _ in 0..2 {
            assert!(
                GleanItDaemon::start(offline_config(&home.0)).is_err(),
                "signed stale Add must not revive the revoked peer"
            );
        }
        Ok(())
    }

    #[test]
    fn first_initialization_persists_signed_genesis_and_single_node_restarts() -> TestResult {
        let (home, spine, _) = genesis()?;
        let expected = spine.epoch_ring().membership_log().to_vec();
        let key = spine
            .epoch_ring()
            .current_epoch_key()
            .ok_or("missing genesis key")?
            .clone();
        let path = home.0.join(FABRIC_MEMBERSHIP_REL_PATH);
        let original = fs::read(&path)?;
        let state: PersistedMembershipState = serde_json::from_slice(&original)?;
        assert_eq!(state.membership_log, expected);
        drop(spine);
        for _ in 0..2 {
            let mut daemon = GleanItDaemon::start(offline_config(&home.0))?;
            daemon.shutdown()?;
            let (spine, _) = crate::daemon::open_restored_spine(&home.0)?;
            assert_eq!(spine.epoch_ring().current_epoch(), Epoch::new(1));
            assert_eq!(spine.epoch_ring().membership_log(), expected);
            assert!(spine.epoch_ring().current_epoch_key() == Some(&key));
            assert_eq!(fs::read(&path)?, original);
        }
        Ok(())
    }
}
