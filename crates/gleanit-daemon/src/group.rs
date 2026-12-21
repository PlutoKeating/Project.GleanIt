#![forbid(unsafe_code)]
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::todo)]

//! `gleanitd` 群房间运行时：每加入一个群即构造独立 `GroupRoomEngine` + `AnpP9FloorGate`；
//! 云端只排序签名候选，原始密文经授权成员 DirectIp 交付，MLS snapshot 写入 spine 私有表。

use std::collections::BTreeMap;
use std::fs;
use std::future::Future;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use crate::group_backend::{GroupBackend, GroupOriginal, GroupPlan, GroupWireCommit, StoredJoin};
use gleanit_crypto::{hex_decode_fixed, hex_encode};
use gleanit_fabric::group_peer::GroupPeerReply;
use gleanit_fabric::metadata::groups::{
    GroupAction, GroupAuthor, GroupLogHead, GroupReceipt, GroupScope, GroupTarget,
};
use gleanit_group::commit_barrier::InterveningEvent;
use gleanit_group::facilitator::FacilitatorHolder;
use gleanit_group::floor_control::{AnpP9FloorGate, FloorInput, Mention, SenderKind};
use gleanit_group::mls_room::{GroupRoomEngine, MlsIdentity, PendingJoin};
use gleanit_group::steward::{StewardGrant, StewardRegistry};
use gleanit_spine::MaterializedStore;
use gleanit_types::{AgentId, DeviceId, GleanItError, Result};
use serde::{Deserialize, Serialize};

const REGISTRY_REL_PATH: &str = "group-rooms/registry.json";

/// Hub 群日志里的 MLS 控制消息 kind（Hub 保持零知识：只存密文与元数据）。
pub const MLS_COMMIT_KIND: &str = "mls_commit";

fn storage_error(context: &str, err: impl std::fmt::Display) -> GleanItError {
    GleanItError::StorageError {
        detail: format!("{context}: {err}"),
    }
}

fn derive_identity_seed(device_seed_hex: &str, room_id: &str) -> Result<[u8; 32]> {
    let mut hasher = blake3::Hasher::new_derive_key("quetzalcoatl/v2/group-mls-identity-v1");
    hasher.update(device_seed_hex.as_bytes());
    hasher.update(room_id.as_bytes());
    Ok(*hasher.finalize().as_bytes())
}

const BASE64_ALPHABET: &[u8; 64] =
    b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

#[must_use]
pub fn base64_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = chunk[0];
        let b1 = chunk.get(1).copied().unwrap_or(0);
        let b2 = chunk.get(2).copied().unwrap_or(0);
        out.push(char::from(BASE64_ALPHABET[usize::from(b0 >> 2)]));
        out.push(char::from(
            BASE64_ALPHABET[usize::from(((b0 & 0b11) << 4) | (b1 >> 4))],
        ));
        if chunk.len() > 1 {
            out.push(char::from(
                BASE64_ALPHABET[usize::from(((b1 & 0b1111) << 2) | (b2 >> 6))],
            ));
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(char::from(BASE64_ALPHABET[usize::from(b2 & 0b11_1111)]));
        } else {
            out.push('=');
        }
    }
    out
}

fn base64_value(byte: u8) -> Option<u8> {
    match byte {
        b'A'..=b'Z' => Some(byte - b'A'),
        b'a'..=b'z' => Some(byte - b'a' + 26),
        b'0'..=b'9' => Some(byte - b'0' + 52),
        b'+' => Some(62),
        b'/' => Some(63),
        _ => None,
    }
}

pub fn base64_decode(raw: &str) -> Result<Vec<u8>> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || !trimmed.len().is_multiple_of(4) {
        return Err(GleanItError::SerializationError {
            detail: String::from("base64 长度非法"),
        });
    }
    let mut out = Vec::with_capacity(trimmed.len() / 4 * 3);
    let raw = trimmed.as_bytes();
    for base in (0..raw.len()).step_by(4) {
        let chunk = &raw[base..base + 4];
        let pad = chunk.iter().filter(|byte| **byte == b'=').count();
        if pad > 2 {
            return Err(GleanItError::SerializationError {
                detail: String::from("base64 填充非法"),
            });
        }
        let mut vals = [0u8; 4];
        for (idx, byte) in chunk.iter().enumerate() {
            if *byte == b'=' {
                vals[idx] = 0;
            } else {
                vals[idx] =
                    base64_value(*byte).ok_or_else(|| GleanItError::SerializationError {
                        detail: String::from("base64 包含非法字符"),
                    })?;
            }
        }
        out.push((vals[0] << 2) | (vals[1] >> 4));
        if pad < 2 {
            out.push((vals[1] << 4) | (vals[2] >> 2));
        }
        if pad < 1 {
            out.push((vals[2] << 6) | vals[3]);
        }
    }
    Ok(out)
}

/// 群房间对外状态摘要。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GroupRoomSummary {
    pub room_id: String,
    pub mls_epoch: u64,
    pub members: Vec<String>,
    pub secrecy_level: u8,
    /// 语义已消费水位线（屏障唯一依据）。
    pub last_seen_group_seq: u64,
    /// 已应用并持久化的 MLS 消息游标（心跳/同步的拉取起点）。
    pub mls_cursor_group_seq: u64,
    /// 本机自己发布到的最大 server_seq（不参与已读判定）。
    pub own_published_group_seq: u64,
    /// 群主显式隔离的提交（同步跳过，状态必须可见）。
    pub quarantined: Vec<GroupQuarantineRecord>,
    /// 最早的未消费语义行；`Some` 时发送必须冲突直到显式消费。
    pub pending_semantic_group_seq: Option<u64>,
    /// 第一个缺少已验原件、尚未能应用的候选序号。
    pub waiting_material_group_seq: Option<u64>,
    /// 本机是否是群主（负责提交离群提案）。
    pub is_owner: bool,
    pub metadata_connected: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GroupMemberView {
    pub identity: String,
    pub is_self: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GroupInviteOutcome {
    pub room_id: String,
    /// Invitee's one-time KeyPackage handoff (their private material stays local).
    pub key_package_b64: Option<String>,
    /// Inviter's join handoff: invite admission metadata, digests, and the inviter
    /// device key/addresses. It deliberately carries no MLS Welcome or ratchet tree;
    /// the invitee pulls those from the inviter over authorized DirectIp.
    pub handoff_b64: Option<String>,
    pub mls_epoch: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GroupSendOutcome {
    pub room_id: String,
    pub mls_epoch: u64,
    pub floor_action: String,
    pub authority_envelope: String,
    pub ciphertext_b64: Option<String>,
    pub server_seq: Option<u64>,
    pub causal_parent_seq: Option<u64>,
    pub watermark_resolution: Option<String>,
}

/// 在持有全局状态锁时完成的纯本地发送准备（零网络 I/O）。
pub struct PreparedSend {
    pub room_id: String,
    pub mls_ciphertext: Vec<u8>,
    pub local_epoch: u64,
    pub last_seen_group_seq: u64,
    pub floor_action: String,
    pub authority_envelope: String,
    pub should_speak: bool,
    pub mentions: Vec<Mention>,
    pub kind: String,
    pub author_kind: String,
    pub parent_seq: u64,
    pub backend: Option<Arc<GroupBackend>>,
    pub plan: Option<GroupPlan>,
    pub original: Option<GroupOriginal>,
    pub intent_id: Option<String>,
    pub agent_id: AgentId,
    pub device_id: DeviceId,
}

/// 阶段 1 同步计划：只含房间与已验证元数据游标，绝不携带 MLS 状态。
pub struct SyncPlan {
    pub room_id: String,
    /// 拉取起点 = MLS 游标，而不是语义水位线。
    pub after_seq: u64,
    pub backend: Arc<GroupBackend>,
    pub plan: GroupPlan,
}

/// 阶段 2 产物：截止已验真头的提交页（已在零锁阶段拉全）。
pub struct PreparedSync {
    pub room_id: String,
    pub commits: Vec<GroupWireCommit>,
    pub head_group_seq: u64,
    pub after_seq: u64,
    pub backend: Arc<GroupBackend>,
    pub waiting: Option<u64>,
}

/// 被群主显式隔离（跳过）的 Hub 提交：审计记录，绝不允许静默忽略。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GroupQuarantineRecord {
    pub server_seq: u64,
    pub reason: String,
    pub actor_agent_id: Option<AgentId>,
    pub created_at_ms: i64,
}

/// 群历史行：供成员取回对端的应用消息密文并自行解密。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GroupHistoryRow {
    pub server_seq: u64,
    pub kind: String,
    pub author_device_id: String,
    pub mls_epoch: u64,
    pub ciphertext_b64: String,
}

/// 历史拉取计划（短锁快照，零锁执行）。
pub struct HistoryPlan {
    pub room_id: String,
    pub backend: Arc<GroupBackend>,
}

/// 群主提交暂存提案的计划（短锁创建 → 零锁发布 → 短锁合并）。
pub struct OwnerCommitPlan {
    pub room_id: String,
    pub mls_epoch: u64,
    pub parent_seq: u64,
    pub commit: Vec<u8>,
    pub backend: Arc<GroupBackend>,
    pub plan: GroupPlan,
    pub agent_id: AgentId,
    pub device_id: DeviceId,
}

/// Hub 原子定序结果（网络阶段产出，重新加锁后应用）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AppliedSend {
    pub server_seq: u64,
    pub causal_parent_seq: Option<u64>,
    pub watermark_resolution: String,
    pub submitted_epoch: u64,
    /// 真正提交到云端候选日志的密文字节。
    pub appended_ciphertext: Vec<u8>,
    pub log_head: GroupLogHead,
}

/// 纪元写入决策：只区分“持平直发”与“本地恰领先 1 的纯密钥轮换”。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EpochWritePlan {
    /// 本地与 Hub 纪元一致：直接发布 MLS 密文本体。
    PublishCurrent { epoch: u64 },
    /// 本地恰领先 1：标记 `reencrypt_only`，由 Hub 原子推进纪元。
    PublishAdvance { epoch: u64 },
}

/// 纪元写入门禁（fail closed）。
///
/// 只有两种情形允许外发：
/// * `local_epoch == hub_epoch`：正常提交；
/// * `local_epoch == hub_epoch + 1`：本地已完成一次纯密钥轮换。
///
/// `hub_epoch > local_epoch` 说明本机尚未处理 Hub 的轮换 Commit，**没有** `EpochKey[e+1]`，
/// 此时任何“重封”都会发布接收方无法解开的字节，因此必须返回 `WatermarkConflict`，
/// 待拉取并处理 Commit 后再发。更大的本地领先同样视为真分歧。
pub fn plan_epoch_write(
    local_epoch: u64,
    hub_epoch: u64,
    last_seen_seq: u64,
    head_seq: u64,
) -> Result<EpochWritePlan> {
    let conflict = || GleanItError::WatermarkConflict {
        last_seen_seq,
        head_seq,
    };
    if hub_epoch > local_epoch {
        return Err(conflict());
    }
    match local_epoch - hub_epoch {
        0 => Ok(EpochWritePlan::PublishCurrent { epoch: hub_epoch }),
        1 => Ok(EpochWritePlan::PublishAdvance { epoch: local_epoch }),
        _ => Err(conflict()),
    }
}

/// 只有同一台设备才能把“本机待定 Commit”当作已发布行合并；跨设备合并会静默分叉。
#[must_use]
pub fn pending_commit_belongs_to_device(sender_device_id: &str, self_device: DeviceId) -> bool {
    sender_device_id == self_device.to_string()
}

/// 未读语义冲突范围：保证 `head >= last_seen`，客户端做 `head - last_seen` 绝不溢出。
fn pending_conflict(semantic_read: u64, pending: u64) -> GleanItError {
    GleanItError::WatermarkConflict {
        last_seen_seq: semantic_read.min(pending.saturating_sub(1)),
        head_seq: pending,
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GroupRevokeOutcome {
    pub room_id: String,
    pub grant_id: String,
    pub revoked_identity: String,
    pub rotated_epoch: u64,
    pub dropped_management_rights: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GroupLeaveOutcome {
    pub room_id: String,
    pub left: bool,
}

struct ManagedRoom {
    engine: GroupRoomEngine,
    identity: MlsIdentity,
    gate: AnpP9FloorGate,
    secrecy_level: u8,
    /// 语义已消费水位线：只有显式消费才前进，心跳同步绝不越过未读约束。
    semantic_read_seq: u64,
    /// MLS 消息游标：已应用并持久化的最大 server_seq。
    mls_cursor_seq: u64,
    /// 最早的未消费语义行（约束/点名追问/打断等）。
    pending_semantic_seq: Option<u64>,
    /// 缺原件而停在此候选之前。
    waiting_material_seq: Option<u64>,
    /// 本机自己发布到的最大 server_seq（仅诊断/去重，不参与已读判定）。
    own_published_seq: u64,
    /// 群主显式隔离的提交（同步时跳过，但必须在状态里可见）。
    quarantined: Vec<GroupQuarantineRecord>,
    /// 本机是否是群主（群主负责提交离群提案，使其真正生效）。
    is_owner: bool,
}

/// 群房间运行时（守护进程内单实例，天然满足 Pitfall #13 单写者约束）。
pub struct GroupRoomRuntime {
    home: PathBuf,
    agent_id: AgentId,
    device_id: DeviceId,
    device_seed_hex: String,
    rooms: BTreeMap<String, ManagedRoom>,
    pending_joins: BTreeMap<String, PendingJoin>,
    stewards: StewardRegistry,
    backend: Option<Arc<GroupBackend>>,
}

#[derive(Clone, Serialize, Deserialize)]
struct KeyPackageBundle {
    v: u32,
    room: String,
    owner: String,
    root: String,
    agent: String,
    device: String,
    key: String,
    keypackage_b64: String,
}

/// Inviter-signed admission metadata and dial hints. Pure metadata: the MLS
/// Welcome, ratchet tree and admission receipt stay on the inviter and cross only
/// the restricted DirectIp group endpoint.
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct JoinHandoff {
    v: u32,
    room: String,
    secrecy_level: u8,
    invite_id: String,
    admission_seq: u64,
    admission_head_seq: u64,
    admission_head: String,
    /// Digest of the signed admission candidate receipt; binds the pull request.
    candidate_digest: String,
    keypackage_digest: String,
    inviter_owner: String,
    inviter_root: String,
    inviter_agent: String,
    inviter_device: String,
    inviter_key: String,
    inviter_candidates: Vec<String>,
    epoch: u64,
}

impl GroupRoomRuntime {
    #[must_use]
    pub fn new(
        home: PathBuf,
        agent_id: AgentId,
        device_id: DeviceId,
        device_seed_hex: String,
    ) -> Self {
        Self {
            home,
            agent_id,
            device_id,
            device_seed_hex,
            rooms: BTreeMap::new(),
            pending_joins: BTreeMap::new(),
            stewards: StewardRegistry::new(),
            backend: None,
        }
    }

    /// Attach the account-scoped metadata/peer backend after login. Detaching keeps
    /// rooms local but refuses new cloud-coordinated operations.
    pub fn attach_backend(&mut self, backend: Option<Arc<GroupBackend>>) {
        self.backend = backend;
    }

    #[must_use]
    pub fn backend(&self) -> Option<Arc<GroupBackend>> {
        self.backend.clone()
    }

    #[must_use]
    pub fn room_count(&self) -> usize {
        self.rooms.len()
    }

    fn backend_or_error(&self) -> Result<Arc<GroupBackend>> {
        self.backend
            .clone()
            .ok_or_else(|| GleanItError::PermissionDenied {
                detail: String::from("群元数据后端未就绪，请先登录账号"),
            })
    }

    fn room_plan(&self, backend: &GroupBackend, room_id: &str) -> Result<GroupPlan> {
        let state = backend
            .state
            .get(room_id)?
            .ok_or_else(|| GleanItError::PermissionDenied {
                detail: format!("群 {room_id} 缺少已验元数据游标"),
            })?;
        backend.plan(room_id, &state)
    }

    /// Publish one opaque MLS proposal/commit as a signed candidate. Cloud only
    /// orders the digest; the original stays local until an authorized peer pulls it.
    fn publish_mls_message(
        &self,
        room_id: &str,
        mls_epoch: u64,
        parent_seq: u64,
        message_bytes: &[u8],
        intent_id: Option<&str>,
    ) -> Result<Option<AppliedSend>> {
        Ok(self
            .publish_mls_message_receipt(room_id, mls_epoch, parent_seq, message_bytes, intent_id)?
            .map(|(sent, _)| sent))
    }

    /// Same publication path, additionally returning the service-signed receipt so
    /// the inviter can hand its digest to the invitee for the DirectIp join pull.
    fn publish_mls_message_receipt(
        &self,
        room_id: &str,
        mls_epoch: u64,
        parent_seq: u64,
        message_bytes: &[u8],
        intent_id: Option<&str>,
    ) -> Result<Option<(AppliedSend, GroupReceipt)>> {
        let Some(backend) = self.backend.clone() else {
            return Ok(None);
        };
        let plan = self.room_plan(&backend, room_id)?;
        let operation_id = uuid::Uuid::new_v4().to_string();
        let original = GroupOriginal::sign(
            room_id,
            backend.authority,
            &backend.context.device,
            self.agent_id,
            operation_id.clone(),
            mls_epoch,
            parent_seq,
            MLS_COMMIT_KIND,
            "agent",
            &[],
            message_bytes,
        )?;
        let receipt =
            block_on(backend.submit_original(&plan, &operation_id, &original, intent_id))?;
        Ok(Some((
            AppliedSend {
                server_seq: receipt.seq,
                causal_parent_seq: Some(parent_seq),
                watermark_resolution: String::from("metadata_candidate"),
                submitted_epoch: mls_epoch,
                appended_ciphertext: message_bytes.to_vec(),
                log_head: receipt.log_head(),
            },
            receipt,
        )))
    }

    fn note_published_seq(&mut self, room_id: &str, seq: Option<u64>) {
        if let (Some(seq), Some(room)) = (seq, self.rooms.get_mut(room_id)) {
            // 自己发布的行只计入“己方已发布”游标：绝不推进 MLS 扫描游标或语义水位线，
            // 否则会跳过同步尚未扫描到的对端约束（历史缺陷）。
            room.own_published_seq = room.own_published_seq.max(seq);
        }
    }

    #[must_use]
    pub const fn device_id(&self) -> DeviceId {
        self.device_id
    }

    fn identity_for(&self, room_id: &str) -> Result<MlsIdentity> {
        let seed = derive_identity_seed(&self.device_seed_hex, room_id)?;
        MlsIdentity::from_seed(&format!("agent:{}", self.agent_id), seed)
    }

    fn registry_path(&self) -> PathBuf {
        self.home.join(REGISTRY_REL_PATH)
    }

    fn persist_registry(&self) -> Result<()> {
        self.write_registry(None)
    }

    /// 写入“排除某房间”的注册表（先落盘、再从内存移除，失败时内存原样保留可重试）。
    fn persist_registry_excluding(&self, skip_room: &str) -> Result<()> {
        self.write_registry(Some(skip_room))
    }

    fn write_registry(&self, skip_room: Option<&str>) -> Result<()> {
        let entries: Vec<RegistryEntry> = self
            .rooms
            .iter()
            .filter(|(room_id, _)| skip_room != Some(room_id.as_str()))
            .map(|(room_id, room)| RegistryEntry {
                room_id: room_id.clone(),
                secrecy_level: room.secrecy_level,
                last_seen_group_seq: room.semantic_read_seq,
                mls_cursor_group_seq: room.mls_cursor_seq,
                pending_semantic_group_seq: room.pending_semantic_seq,
                waiting_material_group_seq: room.waiting_material_seq,
                own_published_group_seq: room.own_published_seq,
                quarantined: room.quarantined.clone(),
                is_owner: room.is_owner,
            })
            .collect();
        let registry = RoomRegistry {
            version: 1,
            rooms: entries,
            stewards: self.stewards.list_all().into_iter().cloned().collect(),
        };
        let bytes = serde_json::to_vec_pretty(&registry).map_err(|err| {
            GleanItError::SerializationError {
                detail: format!("编码群房间注册表失败: {err}"),
            }
        })?;
        crate::daemon::write_private_file(&self.registry_path(), &bytes)
    }

    /// 从脊柱快照恢复全部已加入群（重启继续同一 group/epoch 状态）。
    pub fn restore<S: MaterializedStore + ?Sized>(&mut self, store: &S) -> Result<()> {
        let path = self.registry_path();
        let Ok(raw) = fs::read(&path) else {
            return Ok(());
        };
        let registry: RoomRegistry =
            serde_json::from_slice(&raw).map_err(|err| GleanItError::SerializationError {
                detail: format!("解析群房间注册表失败: {err}"),
            })?;
        for grant in registry.stewards {
            let _ = self.stewards.issue(grant);
        }
        for entry in registry.rooms {
            let identity = self.identity_for(&entry.room_id)?;
            let Ok(engine) = GroupRoomEngine::restore(&entry.room_id, &identity, store) else {
                continue;
            };
            self.rooms.insert(
                entry.room_id.clone(),
                ManagedRoom {
                    gate: AnpP9FloorGate::new(entry.room_id),
                    engine,
                    identity,
                    secrecy_level: entry.secrecy_level,
                    semantic_read_seq: entry.last_seen_group_seq,
                    mls_cursor_seq: entry.mls_cursor_group_seq,
                    pending_semantic_seq: entry.pending_semantic_group_seq,
                    waiting_material_seq: entry.waiting_material_group_seq,
                    own_published_seq: entry.own_published_group_seq,
                    quarantined: entry.quarantined,
                    is_owner: entry.is_owner,
                },
            );
        }
        Ok(())
    }

    pub fn create<S: MaterializedStore + ?Sized>(
        &mut self,
        room_id: &str,
        secrecy_level: u8,
        store: &mut S,
    ) -> Result<GroupRoomSummary> {
        if self.rooms.contains_key(room_id) {
            return Err(GleanItError::DeliveryRefused {
                detail: format!("群房间 {room_id} 已加入"),
            });
        }
        let backend = self.backend_or_error()?;
        let identity = self.identity_for(room_id)?;
        // A real KeyPackage digest binds the creating device's room offer; it is not
        // reused as group state and no private material leaves this call.
        let offer = GroupRoomEngine::prepare_join(room_id, &identity)?;
        let digest = crate::group_backend::sha256_hex(offer.key_package_bytes());
        let _key = block_on(backend.create(room_id, digest))?;
        let engine = GroupRoomEngine::create(room_id, &identity)?;
        engine.persist_to(store)?;
        self.rooms.insert(
            room_id.to_owned(),
            ManagedRoom {
                gate: AnpP9FloorGate::new(room_id),
                engine,
                identity,
                secrecy_level,
                semantic_read_seq: 0,
                mls_cursor_seq: 0,
                pending_semantic_seq: None,
                waiting_material_seq: None,
                own_published_seq: 0,
                quarantined: Vec::new(),
                is_owner: true,
            },
        );
        self.persist_registry()?;
        self.summary(room_id)
    }

    /// 无参 `invite`：输出一次性的 KeyPackage 与账号绑定交接包。
    pub fn invite_key_package(&mut self, room_id: &str) -> Result<GroupInviteOutcome> {
        if self.rooms.contains_key(room_id) {
            return Err(GleanItError::DeliveryRefused {
                detail: format!("本 Agent 已在群 {room_id} 中"),
            });
        }
        let backend = self.backend_or_error()?;
        let identity = self.identity_for(room_id)?;
        let pending = GroupRoomEngine::prepare_join(room_id, &identity)?;
        let record = backend.context.device.public_record();
        let bundle = KeyPackageBundle {
            v: 1,
            room: room_id.to_owned(),
            owner: hex_encode(&backend.owner),
            root: hex_encode(&backend.context.root),
            agent: backend.context.agent.to_string(),
            device: record.device_id.to_string(),
            key: hex_encode(&record.ed25519_pubkey),
            keypackage_b64: base64_encode(pending.key_package_bytes()),
        };
        let bytes = serde_json::to_vec(&bundle).map_err(|e| GleanItError::SerializationError {
            detail: e.to_string(),
        })?;
        self.pending_joins.insert(room_id.to_owned(), pending);
        Ok(GroupInviteOutcome {
            room_id: room_id.to_owned(),
            key_package_b64: Some(base64_encode(&bytes)),
            handoff_b64: None,
            mls_epoch: 0,
        })
    }

    /// 群主消费远端 KeyPackage 交接包：先取得签名邀请授权，再推进纪元，把 Welcome
    /// 材料存入本机 Join 记录，并只返回邀请元数据与直连提示的交接包。
    #[allow(clippy::too_many_arguments)]
    pub fn add_member<S: MaterializedStore + ?Sized>(
        &mut self,
        room_id: &str,
        key_package_b64: &str,
        agent_id: AgentId,
        as_steward: bool,
        store: &mut S,
    ) -> Result<GroupInviteOutcome> {
        let backend = self.backend_or_error()?;
        let bundle: KeyPackageBundle = serde_json::from_slice(&base64_decode(key_package_b64)?)
            .map_err(|e| GleanItError::SerializationError {
                detail: format!("群 KeyPackage 交接包: {e}"),
            })?;
        if bundle.v != 1 || bundle.room != room_id {
            return Err(GleanItError::IntegrityViolation {
                detail: String::from("KeyPackage 交接包与房间不匹配"),
            });
        }
        let target_agent: AgentId = bundle
            .agent
            .parse()
            .map_err(|_| GleanItError::invalid_id("group add-member", "交接包 agent 非法"))?;
        if target_agent != agent_id {
            return Err(GleanItError::PermissionDenied {
                detail: String::from("KeyPackage 交接包与目标 Agent 不一致"),
            });
        }
        let key_package = base64_decode(&bundle.keypackage_b64)?;
        let keypackage_digest = crate::group_backend::sha256_hex(&key_package);
        let target = GroupTarget {
            owner: bundle.owner,
            agent: bundle.agent,
            root: bundle.root,
            device: bundle.device,
            key: bundle.key,
            keypackage_digest: keypackage_digest.clone(),
        };
        let authorization = block_on(backend.authorize_target(room_id, target, as_steward))?;
        let invite_id = authorization.intent.operation_id.clone();
        let (invitation, saved) = {
            let room =
                self.rooms
                    .get_mut(room_id)
                    .ok_or_else(|| GleanItError::PermissionDenied {
                        detail: format!("群 {room_id} 尚未在本机创建/加入"),
                    })?;
            let saved = room.engine.has_invitation(&key_package);
            let invitation = room.engine.prepare_invitation(
                &key_package,
                agent_id,
                as_steward,
                room.semantic_read_seq,
                true,
            )?;
            (invitation, saved)
        };
        if let Some(room) = self.rooms.get(room_id) {
            room.engine.persist_to(store)?;
        }
        let mut published_receipt = None;
        if !invitation.committed {
            let handoff = &invitation.handoff;
            if !self.rooms.get(room_id).is_some_and(|room| {
                room.engine.publication_matches(
                    handoff.epoch,
                    invitation.parent_seq,
                    &handoff.commit,
                )
            }) {
                return Err(GleanItError::IntegrityViolation {
                    detail: String::from("邀请回执与待发布Commit不匹配"),
                });
            }
            let sent = self.publish_mls_message_receipt(
                room_id,
                handoff.epoch,
                invitation.parent_seq,
                &handoff.commit,
                Some(&invite_id),
            )?;
            if let Some((sent, receipt)) = &sent {
                published_receipt = Some((sent.server_seq, sent.log_head.clone(), receipt.clone()));
            }
            self.note_published_seq(room_id, sent.as_ref().map(|(sent, _)| sent.server_seq));
            if let Some(room) = self.rooms.get_mut(room_id) {
                room.engine.commit_pending()?;
                room.engine.persist_to(store)?;
            }
        }
        // A later sync observes removals/leaves; the optimistic invitation tail does
        // not fetch peer material while holding the daemon state lock.
        let _ = saved;
        let room = self
            .rooms
            .get_mut(room_id)
            .ok_or_else(|| GleanItError::PermissionDenied {
                detail: format!("群 {room_id} 尚未在本机创建/加入"),
            })?;
        let secrecy_level = room.secrecy_level;
        let invitation = room.engine.prepare_invitation(
            &key_package,
            agent_id,
            as_steward,
            room.semantic_read_seq,
            true,
        )?;
        let handoff = invitation.handoff;
        let mls_epoch = handoff.epoch;
        let grant_epoch = room.engine.mls_epoch();
        if !invitation.authority_complete {
            if as_steward
                && !self.stewards.list_for_group(room_id).iter().any(|grant| {
                    grant.is_active()
                        && grant.steward_agent_id == agent_id
                        && grant.mls_identity == handoff.member_identity
                })
            {
                let steward = StewardGrant::new(
                    room_id,
                    agent_id,
                    handoff.member_identity.clone(),
                    self.agent_id,
                    grant_epoch,
                    crate::daemon::now_unix_ms(),
                )?;
                self.stewards.issue(steward)?;
            }
            self.persist_registry()?;
            if let Some(room) = self.rooms.get_mut(room_id) {
                room.engine.complete_invitation(&key_package)?;
                room.engine.persist_to(store)?;
            }
        }
        let (admission_seq, admission_head, receipt) =
            published_receipt.ok_or_else(|| GleanItError::StorageError {
                detail: String::from("邀请缺少已确认的候选回执"),
            })?;
        let candidates: Vec<String> = backend
            .context
            .node
            .node
            .endpoint_addr()
            .map_err(|err| storage_error("邀请直连地址", err))?
            .ip_addrs()
            .map(ToString::to_string)
            .collect();
        if candidates.is_empty() {
            return Err(GleanItError::DeliveryRefused {
                detail: String::from("发起端没有可用直连地址，加入方无法经 DirectIp 取回 Welcome"),
            });
        }
        let record = backend.context.device.public_record();
        let bundle = JoinHandoff {
            v: 1,
            room: room_id.to_owned(),
            secrecy_level,
            invite_id: invite_id.clone(),
            admission_seq,
            admission_head_seq: admission_head.seq,
            admission_head: admission_head.head,
            candidate_digest: receipt.candidate_digest.clone(),
            keypackage_digest: keypackage_digest.clone(),
            inviter_owner: hex_encode(&backend.owner),
            inviter_root: hex_encode(&backend.context.root),
            inviter_agent: backend.context.agent.to_string(),
            inviter_device: record.device_id.to_string(),
            inviter_key: hex_encode(&record.ed25519_pubkey),
            inviter_candidates: candidates,
            epoch: mls_epoch,
        };
        backend.context.material.put_join(
            room_id,
            &invite_id,
            &serde_json::to_vec(&StoredJoin {
                invite_id: invite_id.clone(),
                candidate_digest: receipt.candidate_digest.clone(),
                keypackage_digest: keypackage_digest.clone(),
                proof: serde_json::to_vec(&receipt).map_err(|e| {
                    GleanItError::SerializationError {
                        detail: e.to_string(),
                    }
                })?,
                welcome: handoff.welcome,
                ratchet_tree: handoff.ratchet_tree,
            })
            .map_err(|e| GleanItError::SerializationError {
                detail: e.to_string(),
            })?,
        )?;
        let bytes = serde_json::to_vec(&bundle).map_err(|e| GleanItError::SerializationError {
            detail: e.to_string(),
        })?;
        Ok(GroupInviteOutcome {
            room_id: room_id.to_owned(),
            key_package_b64: None,
            handoff_b64: Some(base64_encode(&bytes)),
            mls_epoch,
        })
    }

    /// Join from an inviter handoff: pull the winning claim (receipt, Welcome,
    /// ratchet tree) from the inviter over limited DirectIp, verify the admission,
    /// then activate and join. Any transport or verification failure leaves the
    /// pending KeyPackage and local state untouched.
    pub fn join<S: MaterializedStore + ?Sized>(
        &mut self,
        room_id: &str,
        handoff_b64: &str,
        store: &mut S,
    ) -> Result<GroupRoomSummary> {
        let backend = self.backend_or_error()?;
        let bundle: JoinHandoff =
            serde_json::from_slice(&base64_decode(handoff_b64)?).map_err(|e| {
                GleanItError::SerializationError {
                    detail: format!("群 Join 交接包: {e}"),
                }
            })?;
        if bundle.v != 1 || bundle.room != room_id {
            return Err(GleanItError::IntegrityViolation {
                detail: String::from("Join 交接包与房间不匹配"),
            });
        }
        let pending_digest = self
            .pending_joins
            .get(room_id)
            .map(|pending| crate::group_backend::sha256_hex(pending.key_package_bytes()))
            .ok_or_else(|| GleanItError::PermissionDenied {
                detail: format!(
                    "缺少群 {room_id} 的待入群 KeyPackage 私钥材料，请先执行 `glit group invite --room {room_id}` 获取 KeyPackage"
                ),
            })?;
        if pending_digest != bundle.keypackage_digest {
            return Err(GleanItError::IntegrityViolation {
                detail: String::from("Join 交接包与本地 KeyPackage 摘要不匹配"),
            });
        }
        let inviter_key = hex_decode_fixed::<32>("join inviter key", &bundle.inviter_key)?;
        let candidates: Vec<SocketAddr> = bundle
            .inviter_candidates
            .iter()
            .filter_map(|candidate| candidate.parse().ok())
            .collect();
        if candidates.is_empty() {
            return Err(GleanItError::IntegrityViolation {
                detail: String::from("Join 交接包缺少可用直连地址"),
            });
        }
        let reply = block_on_peer(backend.fetch_join(
            room_id,
            &bundle.invite_id,
            &bundle.candidate_digest,
            &bundle.keypackage_digest,
            inviter_key,
            &candidates,
        ))?;
        let GroupPeerReply::Join {
            proof,
            welcome,
            ratchet_tree,
        } = reply
        else {
            return Err(GleanItError::IntegrityViolation {
                detail: String::from("发起端返回了非 Join 材料"),
            });
        };
        let receipt: GroupReceipt =
            serde_json::from_slice(&proof).map_err(|e| GleanItError::SerializationError {
                detail: format!("群 Join 回执: {e}"),
            })?;
        if receipt.room != room_id
            || receipt.candidate_digest != bundle.candidate_digest
            || receipt.seq != bundle.admission_seq
            || receipt.seq != bundle.admission_head_seq
            || receipt.head != bundle.admission_head
        {
            return Err(GleanItError::IntegrityViolation {
                detail: String::from("Join 回执与交接包不匹配"),
            });
        }
        let key = block_on(backend.invitation_key(room_id, &bundle.invite_id))?;
        let scope = GroupScope {
            authority_digest: backend.authority,
            room: room_id.to_owned(),
        };
        let author = GroupAuthor {
            owner: bundle.inviter_owner.clone(),
            root: bundle.inviter_root.clone(),
            agent: bundle.inviter_agent.clone(),
            device: bundle.inviter_device.clone(),
            key: bundle.inviter_key.clone(),
        };
        receipt
            .verify(&scope, &key, &author)
            .map_err(|_| GleanItError::IntegrityViolation {
                detail: String::from("Join 回执签名或绑定不成立"),
            })?;
        block_on(backend.activate_seed(
            room_id,
            bundle.invite_id.clone(),
            bundle.admission_seq,
            GroupLogHead {
                seq: bundle.admission_head_seq,
                head: bundle.admission_head.clone(),
            },
            key,
        ))?;
        let pending =
            self.pending_joins
                .remove(room_id)
                .ok_or_else(|| GleanItError::PermissionDenied {
                    detail: format!("缺少群 {room_id} 的待入群 KeyPackage 私钥材料"),
                })?;
        let engine = GroupRoomEngine::join(pending, &welcome, &ratchet_tree)?;
        engine.persist_to(store)?;
        let identity = self.identity_for(room_id)?;
        self.rooms.insert(
            room_id.to_owned(),
            ManagedRoom {
                gate: AnpP9FloorGate::new(room_id),
                engine,
                identity,
                secrecy_level: bundle.secrecy_level,
                semantic_read_seq: bundle.admission_seq,
                mls_cursor_seq: bundle.admission_seq,
                pending_semantic_seq: None,
                waiting_material_seq: None,
                own_published_seq: 0,
                quarantined: Vec::new(),
                is_owner: false,
            },
        );
        self.persist_registry()?;
        self.summary(room_id)
    }

    pub fn leave<S: MaterializedStore + ?Sized>(
        &mut self,
        room_id: &str,
        store: &mut S,
    ) -> Result<GroupLeaveOutcome> {
        if !self.rooms.contains_key(room_id) {
            return Ok(GroupLeaveOutcome {
                room_id: room_id.to_owned(),
                left: false,
            });
        }
        let backend = self.backend_or_error()?;
        let state = backend
            .state
            .get(room_id)?
            .ok_or_else(|| GleanItError::PermissionDenied {
                detail: format!("群 {room_id} 缺少已验元数据游标"),
            })?;
        // Publish the leave proposal while still authorized, then ask the service to
        // revoke this Agent. Remaining members committed to the proposal rotate it out.
        let (proposal, local_epoch, parent_seq) = {
            let room =
                self.rooms
                    .get_mut(room_id)
                    .ok_or_else(|| GleanItError::PermissionDenied {
                        detail: format!("群 {room_id} 未加入"),
                    })?;
            let parent_seq = room.semantic_read_seq;
            let proposal = room.engine.leave_proposal()?;
            (proposal, room.engine.mls_epoch(), parent_seq)
        };
        self.publish_mls_message(room_id, local_epoch, parent_seq, &proposal, None)?;
        block_on(backend.submit_intent(room_id, GroupAction::Leave, state.authorization_ref))?;
        let proposal_path = format!("groups/leave/{room_id}");
        store.put_private_blob(&proposal_path, &base64_encode(&proposal))?;
        let room = self
            .rooms
            .get_mut(room_id)
            .ok_or_else(|| GleanItError::PermissionDenied {
                detail: format!("群 {room_id} 未加入"),
            })?;
        room.engine.persist_to(store)?;
        self.persist_registry_excluding(room_id)?;
        self.rooms.remove(room_id);
        Ok(GroupLeaveOutcome {
            room_id: room_id.to_owned(),
            left: true,
        })
    }

    /// 阶段 1（短锁）：快照同步计划，绝不在此发起网络 I/O。
    pub fn sync_plan(&mut self, room_id: &str) -> Result<Option<SyncPlan>> {
        let Some(backend) = self.backend.clone() else {
            return Ok(None);
        };
        if !self.rooms.contains_key(room_id) {
            return Err(GleanItError::PermissionDenied {
                detail: format!("群 {room_id} 未加入"),
            });
        }
        let Some(state) = backend.state.get(room_id)? else {
            return Ok(None);
        };
        let room = self
            .rooms
            .get(room_id)
            .ok_or_else(|| GleanItError::PermissionDenied {
                detail: format!("群 {room_id} 未加入"),
            })?;
        let plan = backend.plan(room_id, &state)?;
        Ok(Some(SyncPlan {
            room_id: room_id.to_owned(),
            after_seq: room.mls_cursor_seq,
            backend,
            plan,
        }))
    }

    /// 阶段 3（短锁）：按候选序号应用 MLS 消息，并登记未消费的语义行。
    ///
    /// 绝不允许乱序：出现缺口立即冲突；重复序号直接跳过；已被本地纪元包含的
    /// 提交（例如入群 Welcome 已带到某纪元）也跳过，避免回放历史 Commit。
    ///
    /// 关键：本方法只推进 **MLS 游标**，绝不推进语义已读水位线。任何未消费的
    /// 约束/点名追问/打断都会被登记为 `pending_semantic_seq`，心跳无法把它冲掉。
    pub fn apply_sync<S: MaterializedStore + ?Sized>(
        &mut self,
        prepared: PreparedSync,
        store: &mut S,
    ) -> Result<GroupRoomSummary> {
        let self_agent = self.agent_id;
        let self_agent_str = self_agent.to_string();
        let mut applied_any = false;
        let mut last_advance: Option<(u64, GroupLogHead)> = None;
        {
            let room = self.rooms.get_mut(&prepared.room_id).ok_or_else(|| {
                GleanItError::PermissionDenied {
                    detail: format!("群 {} 未加入", prepared.room_id),
                }
            })?;
            let mut expected = prepared.after_seq.saturating_add(1);
            for commit in &prepared.commits {
                if commit.seq < expected {
                    continue;
                }
                if commit.seq != expected {
                    return Err(GleanItError::WatermarkConflict {
                        last_seen_seq: expected.saturating_sub(1),
                        head_seq: prepared.head_group_seq,
                    });
                }
                if room
                    .quarantined
                    .iter()
                    .any(|record| record.server_seq == commit.seq)
                {
                    // 群主已审计隔离：跳过但绝不推进语义水位线，且在 summary 中持续可见。
                    last_advance = Some((commit.seq, commit.log_head.clone()));
                    expected = commit.seq.saturating_add(1);
                    continue;
                }
                if commit.kind == MLS_COMMIT_KIND {
                    let local_epoch = room.engine.mls_epoch();
                    let from_self = commit.sender_agent_id == self_agent_str;
                    // 作者相同仍不足以认定同一Commit，必须核原epoch及精确字节。
                    let same_device =
                        pending_commit_belongs_to_device(&commit.sender_device_id, self.device_id);
                    if commit.epoch > local_epoch {
                        if commit.epoch != local_epoch.saturating_add(1) {
                            // MLS 纪元不得跳步应用：宁可冲突让上层重读，也不乱序合入。
                            return Err(GleanItError::WatermarkConflict {
                                last_seen_seq: commit.seq.saturating_sub(1),
                                head_seq: prepared.head_group_seq,
                            });
                        }
                        if room.engine.has_pending_commit() {
                            if !from_self
                                || !same_device
                                || !room.engine.publication_matches(
                                    commit.epoch,
                                    commit.parent_seq,
                                    &commit.ciphertext,
                                )
                            {
                                return Err(GleanItError::WatermarkConflict {
                                    last_seen_seq: commit.seq.saturating_sub(1),
                                    head_seq: prepared.head_group_seq,
                                });
                            }
                            room.engine.commit_pending()?;
                        } else {
                            room.engine.process_incoming(&commit.ciphertext)?;
                        }
                        applied_any = true;
                    } else if commit.epoch == local_epoch {
                        if from_self && same_device {
                            // 只有“本设备”发布的当前纪元行才是本地已生效的重复；
                            // 同一 Agent 的另一台设备的提案必须照常入队，否则群主按引用
                            // 提交时该设备无法解析引用，会永久卡死同步。
                        } else {
                            // 对端当前纪元：先解析（损坏载荷立即 fail closed），
                            // 提案处理失败必须上抛；已合入的历史 Commit 允许幂等重放。
                            use gleanit_group::mls_room::IncomingMlsKind;
                            let decoded = commit.ciphertext.clone();
                            let kind = gleanit_group::mls_room::GroupRoomEngine::inspect_incoming(
                                &decoded,
                            )?;
                            match (kind, room.engine.process_incoming(&decoded)) {
                                (IncomingMlsKind::Proposal, Ok(_)) => applied_any = true,
                                (IncomingMlsKind::Proposal, Err(err)) => return Err(err),
                                (IncomingMlsKind::Commit, Ok(_)) => applied_any = true,
                                (IncomingMlsKind::Commit, Err(_)) => {
                                    // 已在本纪元的 Commit（Welcome/本地合并已包含）：幂等重放。
                                }
                                (IncomingMlsKind::Application, _) => {}
                            }
                        }
                    }
                } else if commit.seq > room.semantic_read_seq {
                    // 语义行：登记未读，绝不推进水位线。
                    if let Ok(event) = commit_to_event(commit)
                        && event.is_semantic_for(self_agent, room.semantic_read_seq)
                    {
                        let pending = room
                            .pending_semantic_seq
                            .map_or(commit.seq, |seq| seq.min(commit.seq));
                        room.pending_semantic_seq = Some(pending);
                    }
                }
                last_advance = Some((commit.seq, commit.log_head.clone()));
                expected = commit.seq.saturating_add(1);
            }
            // 提案入队同样属于必须持久化的状态（否则重启后 server_seq 已标记已读却丢提案）。
            if applied_any || room.engine.has_publication() {
                room.engine.persist_to(store)?;
            }
            room.mls_cursor_seq = prepared.head_group_seq;
            room.waiting_material_seq = prepared.waiting;
        }
        if let Some((seq, head)) = last_advance
            && let Some(mut state) = prepared.backend.state.get(&prepared.room_id)?
        {
            state.log_head_seq = seq;
            state.log_head = head.head;
            prepared.backend.state.set(state)?;
        }
        self.persist_registry()?;
        self.summary(&prepared.room_id)
    }

    /// 本房间是否仍有已暂存但未提交的 MLS 提案（诊断/测试用）。
    #[must_use]
    pub fn has_staged_proposals(&self, room_id: &str) -> bool {
        self.rooms
            .get(room_id)
            .is_some_and(|room| room.engine.has_staged_proposals())
    }

    /// 显式消费未读语义水位线：只有在用户/Agent 确认已读之后，发送才恢复。
    pub fn consume_semantic_watermark(&mut self, room_id: &str) -> Result<GroupRoomSummary> {
        {
            let room =
                self.rooms
                    .get_mut(room_id)
                    .ok_or_else(|| GleanItError::PermissionDenied {
                        detail: format!("群 {room_id} 未加入"),
                    })?;
            room.semantic_read_seq = room.mls_cursor_seq;
            room.pending_semantic_seq = None;
        }
        self.persist_registry()?;
        self.summary(room_id)
    }

    /// 短锁阶段：群主把已暂存的提案（如成员离群）组装成 Commit，并先持久化待定状态。
    pub fn plan_owner_commit<S: MaterializedStore + ?Sized>(
        &mut self,
        room_id: &str,
        store: &mut S,
    ) -> Result<Option<OwnerCommitPlan>> {
        let backend = self.backend_or_error()?;
        let Some(state) = backend.state.get(room_id)? else {
            return Ok(None);
        };
        let plan = backend.plan(room_id, &state)?;
        let Some(room) = self.rooms.get_mut(room_id) else {
            return Ok(None);
        };
        if !room.is_owner || !room.engine.has_staged_proposals() {
            return Ok(None);
        }
        let mls_epoch = room.engine.mls_epoch().saturating_add(1);
        let commit = room.engine.commit_pending_proposals()?;
        let parent_seq = room
            .engine
            .publication_parent_seq(room.semantic_read_seq, true)?;
        // 先落盘待定状态：发布后崩溃可在重启时通过合并待定 Commit 收敛。
        room.engine.persist_to(store)?;
        Ok(Some(OwnerCommitPlan {
            room_id: room_id.to_owned(),
            mls_epoch,
            parent_seq,
            commit,
            backend,
            plan,
            agent_id: self.agent_id,
            device_id: self.device_id,
        }))
    }

    /// 零锁阶段：把群主 Commit 作为签名候选发布。
    pub async fn publish_owner_commit_async(plan: &OwnerCommitPlan) -> Result<Option<AppliedSend>> {
        let operation_id = uuid::Uuid::new_v4().to_string();
        let original = GroupOriginal::sign(
            &plan.room_id,
            plan.backend.authority,
            &plan.backend.context.device,
            plan.agent_id,
            operation_id.clone(),
            plan.mls_epoch,
            plan.parent_seq,
            MLS_COMMIT_KIND,
            "agent",
            &[],
            &plan.commit,
        )?;
        let receipt = plan
            .backend
            .submit_original(&plan.plan, &operation_id, &original, None)
            .await?;
        Ok(Some(AppliedSend {
            server_seq: receipt.seq,
            causal_parent_seq: Some(plan.parent_seq),
            watermark_resolution: String::from("metadata_candidate"),
            submitted_epoch: plan.mls_epoch,
            appended_ciphertext: plan.commit.clone(),
            log_head: receipt.log_head(),
        }))
    }

    pub fn publish_owner_commit(plan: &OwnerCommitPlan) -> Result<Option<AppliedSend>> {
        block_on(Self::publish_owner_commit_async(plan))
    }

    pub fn finish_owner_commit<S: MaterializedStore + ?Sized>(
        &mut self,
        plan: OwnerCommitPlan,
        published: Result<Option<AppliedSend>>,
        store: &mut S,
    ) -> Result<()> {
        match published {
            Ok(sent) => {
                if let Some(room) = self.rooms.get_mut(&plan.room_id) {
                    if !room.engine.publication_matches(
                        plan.mls_epoch,
                        plan.parent_seq,
                        &plan.commit,
                    ) {
                        return Err(GleanItError::IntegrityViolation {
                            detail: String::from("MLS 发布回执与本地恢复意图不匹配"),
                        });
                    }
                    room.engine.commit_pending()?;
                    room.engine.persist_to(store)?;
                }
                self.note_published_seq(&plan.room_id, sent.as_ref().map(|s| s.server_seq));
                Ok(())
            }
            Err(err) => Err(err),
        }
    }

    /// 解密一条群应用消息（仅在已应用对应纪元 Commit 后可解）。
    ///
    /// `delivered_seq` 是这条密文在 Hub 群日志中的 `server_seq`。`consume = true` 时，
    /// 语义水位线只会推进到该行：**没有交付并解密到未读语义行，就绝不越过它**。
    /// `peek`（`consume = false`）只读不消费。
    pub fn decrypt_room_message<S: MaterializedStore + ?Sized>(
        &mut self,
        room_id: &str,
        ciphertext_b64: &str,
        delivered_seq: Option<u64>,
        consume: bool,
        store: &mut S,
    ) -> Result<String> {
        let bytes = base64_decode(ciphertext_b64)?;
        let plaintext = {
            let room =
                self.rooms
                    .get_mut(room_id)
                    .ok_or_else(|| GleanItError::PermissionDenied {
                        detail: format!("群 {room_id} 未加入"),
                    })?;
            let plaintext = room.engine.decrypt_application(&bytes)?;
            room.engine.persist_to(store)?;
            plaintext
        };
        let text = String::from_utf8(plaintext).map_err(|_| GleanItError::SerializationError {
            detail: String::from("群应用消息不是合法 UTF-8"),
        })?;
        if consume && let Some(seq) = delivered_seq {
            self.acknowledge_delivered(room_id, seq)?;
        }
        Ok(text)
    }

    /// 确认“已交付并解密到 `delivered_seq`”：只推进到该行，且必须先越过未读语义行。
    pub fn acknowledge_delivered(&mut self, room_id: &str, delivered_seq: u64) -> Result<()> {
        {
            let room =
                self.rooms
                    .get_mut(room_id)
                    .ok_or_else(|| GleanItError::PermissionDenied {
                        detail: format!("群 {room_id} 未加入"),
                    })?;
            let target = delivered_seq.min(room.mls_cursor_seq);
            room.semantic_read_seq = room.semantic_read_seq.max(target);
            // 只有当场交付到未读语义行（或更后）才允许清除 pending。
            if room
                .pending_semantic_seq
                .is_some_and(|pending| delivered_seq >= pending)
            {
                room.pending_semantic_seq = None;
            }
        }
        self.persist_registry()?;
        Ok(())
    }

    /// 群主显式隔离一条无法处理的提交（审计 + 注册表记录），之后同步可越过该行。
    pub fn quarantine_commit<S: MaterializedStore + ?Sized>(
        &mut self,
        room_id: &str,
        server_seq: u64,
        reason: &str,
        store: &mut S,
    ) -> Result<GroupRoomSummary> {
        let reason = reason.trim();
        if reason.is_empty() {
            return Err(GleanItError::invalid_id("quarantine", "隔离原因不能为空"));
        }
        let is_owner = self
            .rooms
            .get(room_id)
            .ok_or_else(|| GleanItError::PermissionDenied {
                detail: format!("群 {room_id} 未加入"),
            })?
            .is_owner;
        if !is_owner {
            return Err(GleanItError::PermissionDenied {
                detail: String::from("只有群主可以隔离群提交"),
            });
        }
        let record = GroupQuarantineRecord {
            server_seq,
            reason: reason.to_owned(),
            actor_agent_id: Some(self.agent_id),
            created_at_ms: i64::try_from(crate::daemon::now_unix_ms()).unwrap_or(i64::MAX),
        };
        // 先写脊柱审计（追加式私有块），再落注册表：审计失败则不生效。
        let audit_path = format!("groups/audit/quarantine/{room_id}");
        let mut audit = store.get_private_blob(&audit_path)?.unwrap_or_default();
        let line =
            serde_json::to_string(&record).map_err(|err| GleanItError::SerializationError {
                detail: err.to_string(),
            })?;
        audit.push_str(&line);
        audit.push('\n');
        store.put_private_blob(&audit_path, &audit)?;
        if let Some(room) = self.rooms.get_mut(room_id)
            && !room
                .quarantined
                .iter()
                .any(|existing| existing.server_seq == server_seq)
        {
            room.quarantined.push(record);
        }
        self.persist_registry()?;
        self.summary(room_id)
    }

    /// 短锁阶段：历史读取计划，只读本地已验原件。
    pub fn history_plan(&mut self, room_id: &str) -> Result<Option<HistoryPlan>> {
        let Some(backend) = self.backend.clone() else {
            return Ok(None);
        };
        if !self.rooms.contains_key(room_id) {
            return Err(GleanItError::PermissionDenied {
                detail: format!("群 {room_id} 未加入"),
            });
        }
        Ok(Some(HistoryPlan {
            room_id: room_id.to_owned(),
            backend,
        }))
    }

    /// 零锁阶段：从本地已验原件返回历史行。
    pub fn fetch_history(
        plan: &HistoryPlan,
        after: u64,
        limit: u32,
    ) -> Result<Vec<GroupHistoryRow>> {
        Ok(plan
            .backend
            .local_history(&plan.room_id, after, limit)?
            .into_iter()
            .map(|row| GroupHistoryRow {
                server_seq: row.seq,
                kind: row.kind,
                author_device_id: row.author_device,
                mls_epoch: row.epoch,
                ciphertext_b64: base64_encode(&row.ciphertext),
            })
            .collect())
    }

    /// 便捷封装：历史拉取（单次调用，可能阻塞）。
    pub fn history(
        &mut self,
        room_id: &str,
        after: u64,
        limit: u32,
    ) -> Result<Vec<GroupHistoryRow>> {
        let Some(plan) = self.history_plan(room_id)? else {
            return Ok(Vec::new());
        };
        Self::fetch_history(&plan, after, limit)
    }

    pub fn summaries(&self) -> Vec<GroupRoomSummary> {
        self.rooms
            .keys()
            .filter_map(|room_id| self.summary(room_id).ok())
            .collect()
    }

    pub fn summary(&self, room_id: &str) -> Result<GroupRoomSummary> {
        let room = self
            .rooms
            .get(room_id)
            .ok_or_else(|| GleanItError::PermissionDenied {
                detail: format!("群 {room_id} 未加入"),
            })?;
        Ok(GroupRoomSummary {
            room_id: room_id.to_owned(),
            mls_epoch: room.engine.mls_epoch(),
            members: room.engine.members(),
            secrecy_level: room.secrecy_level,
            last_seen_group_seq: room.semantic_read_seq,
            mls_cursor_group_seq: room.mls_cursor_seq,
            own_published_group_seq: room.own_published_seq,
            quarantined: room.quarantined.clone(),
            pending_semantic_group_seq: room.pending_semantic_seq,
            waiting_material_group_seq: room.waiting_material_seq,
            is_owner: room.is_owner,
            metadata_connected: self.backend.is_some(),
        })
    }

    pub fn members(&self, room_id: &str) -> Result<Vec<GroupMemberView>> {
        let room = self
            .rooms
            .get(room_id)
            .ok_or_else(|| GleanItError::PermissionDenied {
                detail: format!("群 {room_id} 未加入"),
            })?;
        let self_identity = room.identity.name().to_owned();
        Ok(room
            .engine
            .members()
            .into_iter()
            .map(|identity| GroupMemberView {
                is_self: identity == self_identity,
                identity,
            })
            .collect())
    }

    /// 协调席持有者视图（由 `FencedLeaseCoordinator` 的 `ActiveRouter` 状态派生）。
    #[must_use]
    pub fn facilitator_holder(witness_epoch: Option<u64>) -> Option<FacilitatorHolder> {
        witness_epoch.map(|witness_epoch| FacilitatorHolder {
            device_id: DeviceId::nil(),
            witness_epoch,
        })
    }

    /// 纯本地发送准备：判定发言权并加密，绝不做任何 Hub 网络 I/O。
    #[allow(clippy::too_many_arguments)]
    pub fn prepare_send(
        &mut self,
        room_id: &str,
        text: &str,
        mentions: Vec<Mention>,
        sender_kind: SenderKind,
        consecutive_agent_hops: u32,
        human_typing_active: bool,
        kind: &str,
        parent_seq: u64,
    ) -> Result<PreparedSend> {
        let backend = self.backend_or_error()?;
        let plan = self.room_plan(&backend, room_id)?;
        let room = self
            .rooms
            .get_mut(room_id)
            .ok_or_else(|| GleanItError::PermissionDenied {
                detail: format!("群 {room_id} 未加入"),
            })?;
        // 未消费的语义行（约束/点名追问/打断）必须先显式消费，绝不静默快进。
        if let Some(pending) = room.pending_semantic_seq {
            return Err(pending_conflict(room.semantic_read_seq, pending));
        }
        let floor = room.gate.evaluate(&FloorInput {
            room_id: room_id.to_owned(),
            agent_id: self.agent_id,
            agent_is_owner_instance: true,
            sender_kind,
            sender_signature_verified: sender_kind == SenderKind::OwnerHuman,
            mentions: mentions.clone(),
            consecutive_agent_hops,
            human_typing_active,
            sender_peer_id: self.agent_id.to_string(),
            content: text.to_owned(),
        })?;
        let should_speak = matches!(
            floor.floor_action,
            gleanit_group::floor_control::FloorAction::Respond
                | gleanit_group::floor_control::FloorAction::RespondStructuredCardOnce
        );
        let mls_ciphertext = if should_speak {
            room.engine.encrypt_application(text.as_bytes())?
        } else {
            Vec::new()
        };
        let local_epoch = room.engine.mls_epoch();
        let author_kind = match sender_kind {
            SenderKind::PeerAgent => "agent",
            SenderKind::OwnerHuman | SenderKind::OtherHuman => "human",
        };
        let original = if should_speak {
            Some(GroupOriginal::sign(
                room_id,
                backend.authority,
                &backend.context.device,
                self.agent_id,
                uuid::Uuid::new_v4().to_string(),
                local_epoch,
                parent_seq,
                kind,
                author_kind,
                &mentions,
                &mls_ciphertext,
            )?)
        } else {
            None
        };
        Ok(PreparedSend {
            room_id: room_id.to_owned(),
            mls_ciphertext,
            local_epoch,
            last_seen_group_seq: room.semantic_read_seq,
            floor_action: floor.floor_action.as_wire_str().to_owned(),
            authority_envelope: floor.authority_envelope.as_wire_str().to_owned(),
            should_speak,
            mentions,
            kind: kind.to_owned(),
            author_kind: author_kind.to_owned(),
            parent_seq,
            backend: Some(backend),
            plan: Some(plan),
            original,
            intent_id: None,
            agent_id: self.agent_id,
            device_id: self.device_id,
        })
    }

    /// 重新加锁后应用 Hub 定序结果、持久化 MLS 状态与水位线。
    pub fn finish_send<S: MaterializedStore + ?Sized>(
        &mut self,
        prepared: PreparedSend,
        applied: Option<AppliedSend>,
        store: &mut S,
    ) -> Result<GroupSendOutcome> {
        let applied_success = applied.is_some();
        let outcome = {
            let room = self.rooms.get_mut(&prepared.room_id).ok_or_else(|| {
                GleanItError::PermissionDenied {
                    detail: format!("群 {} 未加入", prepared.room_id),
                }
            })?;
            if let Some(ref result) = applied {
                room.engine.persist_to(store)?;
                // 自己发出的消息只记入己方游标：绝不越过尚未扫描的对端行。
                room.own_published_seq = room.own_published_seq.max(result.server_seq);
            }
            GroupSendOutcome {
                room_id: prepared.room_id,
                mls_epoch: room.engine.mls_epoch(),
                floor_action: prepared.floor_action,
                authority_envelope: prepared.authority_envelope,
                ciphertext_b64: if prepared.should_speak {
                    let published = applied
                        .as_ref()
                        .map_or(prepared.mls_ciphertext.as_slice(), |result| {
                            result.appended_ciphertext.as_slice()
                        });
                    Some(base64_encode(published))
                } else {
                    None
                },
                server_seq: applied.as_ref().map(|a| a.server_seq),
                causal_parent_seq: applied.as_ref().and_then(|a| a.causal_parent_seq),
                watermark_resolution: applied.as_ref().map(|a| a.watermark_resolution.clone()),
            }
        };
        if applied_success {
            self.persist_registry()?;
        }
        Ok(outcome)
    }

    /// 兼容本地（无 Hub）与单元测试的一体化发送：与 `GroupSend` IPC 完全同一条
    /// prepared → 网络 → finish 路径，绝不静默跳过 Hub 提交。
    #[allow(clippy::too_many_arguments)]
    pub fn send<S: MaterializedStore + ?Sized>(
        &mut self,
        room_id: &str,
        text: &str,
        mentions: Vec<Mention>,
        sender_kind: SenderKind,
        consecutive_agent_hops: u32,
        human_typing_active: bool,
        store: &mut S,
    ) -> Result<GroupSendOutcome> {
        let prepared = self.prepare_send(
            room_id,
            text,
            mentions,
            sender_kind,
            consecutive_agent_hops,
            human_typing_active,
            "message",
            0,
        )?;
        let pushed = submit_prepared(&prepared);
        let applied = pushed.as_ref().ok().and_then(Clone::clone);
        let outcome = self.finish_send(prepared, applied, store)?;
        pushed?;
        Ok(outcome)
    }

    /// 吊销协管授权：踢出 MLS 成员并轮换 `EpochKey[e+1]`。
    pub fn revoke_steward<S: MaterializedStore + ?Sized>(
        &mut self,
        room_id: &str,
        mls_identity: &[u8],
        store: &mut S,
    ) -> Result<GroupRevokeOutcome> {
        let backend = self.backend_or_error()?;
        let matching: Vec<StewardGrant> = self
            .stewards
            .list_for_group(room_id)
            .into_iter()
            .filter(|grant| grant.mls_identity == mls_identity)
            .cloned()
            .collect();
        let identity_name = String::from_utf8(mls_identity.to_vec()).map_err(|_| {
            GleanItError::invalid_id("revoke-steward", "MLS 成员身份不是合法 UTF-8")
        })?;
        // 可能被重复邀请：必须选**最新的有效**授权，绝不能拿旧吊销记录冒充“已完成”。
        let newest_active = matching
            .iter()
            .filter(|grant| grant.is_active())
            .max_by(|left, right| {
                left.granted_at_ms
                    .cmp(&right.granted_at_ms)
                    .then_with(|| left.grant_id.cmp(&right.grant_id))
            })
            .cloned();
        let Some(grant) = newest_active else {
            if matching.is_empty() {
                return Err(GleanItError::PermissionDenied {
                    detail: String::from("目标成员不存在有效协管授权"),
                });
            }
            // 没有有效授权但有历史记录：上一轮已撤销，补写注册表即收敛（幂等尾步骤）。
            self.persist_registry()?;
            let rotated_epoch = self
                .rooms
                .get(room_id)
                .map_or(0, |room| room.engine.mls_epoch());
            return Ok(GroupRevokeOutcome {
                room_id: room_id.to_owned(),
                grant_id: matching[0].grant_id.clone(),
                revoked_identity: identity_name,
                rotated_epoch,
                dropped_management_rights: true,
            });
        };
        // Hub 先行：成员行还活着就绝不先踢 MLS/轮换纪元，否则 Hub 失败会让重试死在
        // “目标成员不在群”，Hub 授权永久残留。DELETE 幂等（404 视为成功）保证重试收敛。
        // Persist the revocation intent BEFORE the external delete: a crash or
        // unknown DELETE outcome cannot let an old invitation re-authorize it.
        if let Some(room) = self.rooms.get_mut(room_id) {
            room.engine.cancel_invitations_for(mls_identity);
            room.engine.persist_to(store)?;
        }
        let state = backend
            .state
            .get(room_id)?
            .ok_or_else(|| GleanItError::PermissionDenied {
                detail: format!("群 {room_id} 缺少已验元数据游标"),
            })?;
        block_on(backend.submit_intent(
            room_id,
            GroupAction::RevokeSteward {
                target_agent: grant.steward_agent_id.to_string(),
            },
            state.authorization_ref,
        ))?;
        // MLS 踢人 + 纪元轮换；若上次已踢成功（成员已不在群），则跳过以避免重复操作。
        let (pending_commit, new_epoch, revoked_epoch, parent_seq) = {
            let room =
                self.rooms
                    .get_mut(room_id)
                    .ok_or_else(|| GleanItError::PermissionDenied {
                        detail: format!("群 {room_id} 未加入"),
                    })?;
            let current = room.engine.mls_epoch();
            if room
                .engine
                .members()
                .iter()
                .any(|member| member == &identity_name)
            {
                let handoff = room.engine.remove_member(&identity_name)?;
                let parent_seq = room
                    .engine
                    .publication_parent_seq(room.semantic_read_seq, true)?;
                (Some(handoff.commit), handoff.epoch, current, parent_seq)
            } else {
                (None, current, current, room.semantic_read_seq)
            }
        };
        if let Some(commit) = &pending_commit {
            // 先把待定 Commit 落盘：发布后崩溃可在重启时合并待定状态收敛。
            if let Some(room) = self.rooms.get(room_id) {
                room.engine.persist_to(store)?;
            }
            // 再把同一份 MLS Commit 发布到 Hub，成功后才在本地推进纪元。
            let sent = self.publish_mls_message(room_id, new_epoch, parent_seq, commit, None)?;
            self.note_published_seq(room_id, sent.as_ref().map(|s| s.server_seq));
            let room =
                self.rooms
                    .get_mut(room_id)
                    .ok_or_else(|| GleanItError::PermissionDenied {
                        detail: format!("群 {room_id} 未加入"),
                    })?;
            room.engine.commit_pending()?;
        }
        // Also retry the durable tail when memory already merged before a failed write.
        if let Some(room) = self.rooms.get(room_id) {
            room.engine.persist_to(store)?;
        }
        let rotated_epoch = self
            .rooms
            .get(room_id)
            .map_or(new_epoch, |room| room.engine.mls_epoch());
        let revocation =
            self.stewards
                .revoke(&grant.grant_id, revoked_epoch, crate::daemon::now_unix_ms())?;
        self.persist_registry()?;
        Ok(GroupRevokeOutcome {
            room_id: room_id.to_owned(),
            grant_id: revocation.grant_id,
            revoked_identity: identity_name,
            rotated_epoch,
            dropped_management_rights: revocation.dropped_management_rights,
        })
    }
}

fn commit_to_event(commit: &GroupWireCommit) -> Result<InterveningEvent> {
    // 任何解析失败或未知 kind 一律按“语义约束”处理（fail closed），绝不放行旧水位线。
    let mentions: Vec<Mention> = match serde_json::from_value(commit.mentions.clone()) {
        Ok(parsed) => parsed,
        Err(_) => vec![Mention {
            kind: gleanit_group::floor_control::MentionKind::AllAgents,
            target_agent_id: None,
        }],
    };
    let kind = match commit.kind.as_str() {
        "message" | "chatter" | "reaction" | "question" | "constraint_update" | "cancel"
        | "steer" | "mls_commit" => commit.kind.clone(),
        _ => String::from("constraint_update"),
    };
    Ok(InterveningEvent {
        seq: commit.seq,
        kind,
        mentions,
        parent_seq: Some(commit.parent_seq),
        summary: None,
        emoji: None,
        sender_agent_id: commit.sender_agent_id.parse().ok(),
    })
}

/// 网络阶段（不持有守护进程全局状态锁）：把已准备的原件提交为签名候选。
pub fn submit_prepared(prepared: &PreparedSend) -> Result<Option<AppliedSend>> {
    let Some(backend) = &prepared.backend else {
        return Ok(None);
    };
    if !prepared.should_speak {
        return Ok(None);
    }
    let (Some(plan), Some(original)) = (&prepared.plan, &prepared.original) else {
        return Ok(None);
    };
    let receipt = block_on(backend.submit_original(
        plan,
        &original.operation_id,
        original,
        prepared.intent_id.as_deref(),
    ))?;
    Ok(Some(AppliedSend {
        server_seq: receipt.seq,
        causal_parent_seq: Some(prepared.parent_seq),
        watermark_resolution: String::from("metadata_candidate"),
        submitted_epoch: prepared.local_epoch,
        appended_ciphertext: prepared.mls_ciphertext.clone(),
        log_head: receipt.log_head(),
    }))
}

/// Runtime for outbound DirectIp dials issued from the blocking join path. It must
/// keep running after `block_on` returns: session tasks (close notices, stream
/// plumbing) are spawned on the dialing runtime, and a runtime that stops being
/// driven would leave the endpoint close waiting forever at daemon shutdown.
fn group_peer_runtime() -> Result<&'static tokio::runtime::Runtime> {
    static RUNTIME: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
    if let Some(runtime) = RUNTIME.get() {
        return Ok(runtime);
    }
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .thread_name("gleanit-group-peer")
        .enable_all()
        .build()
        .map_err(|err| storage_error("构造群直连取回运行时失败", err))?;
    let _ = RUNTIME.set(runtime);
    RUNTIME
        .get()
        .ok_or_else(|| storage_error("群直连取回运行时初始化失败", "OnceLock 未就绪"))
}

fn block_on_peer<F, T>(future: F) -> Result<T>
where
    F: Future<Output = Result<T>>,
{
    group_peer_runtime()?.block_on(future)
}

fn group_runtime() -> Result<&'static tokio::runtime::Runtime> {
    static RUNTIME: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
    if let Some(runtime) = RUNTIME.get() {
        return Ok(runtime);
    }
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|err| storage_error("构造群组同步运行时失败", err))?;
    let _ = RUNTIME.set(runtime);
    RUNTIME
        .get()
        .ok_or_else(|| storage_error("群组同步运行时初始化失败", "OnceLock 未就绪"))
}

fn block_on<F, T>(future: F) -> Result<T>
where
    F: Future<Output = Result<T>>,
{
    group_runtime()?.block_on(future)
}

#[derive(Serialize, Deserialize)]
struct RegistryEntry {
    room_id: String,
    secrecy_level: u8,
    /// 语义已消费水位线（旧注册表缺省 0）。
    #[serde(default)]
    last_seen_group_seq: u64,
    /// MLS 已应用游标（旧注册表缺省 0，安全地从头重读）。
    #[serde(default)]
    mls_cursor_group_seq: u64,
    /// 未消费的语义行（旧注册表缺省 None）。
    #[serde(default)]
    pending_semantic_group_seq: Option<u64>,
    /// 缺原件停等的候选序号（旧注册表缺省 None）。
    #[serde(default)]
    waiting_material_group_seq: Option<u64>,
    /// 己方发布游标（旧注册表缺省 0）。
    #[serde(default)]
    own_published_group_seq: u64,
    /// 群主隔离记录（旧注册表缺省为空）。
    #[serde(default)]
    quarantined: Vec<GroupQuarantineRecord>,
    /// 群主标记（旧注册表缺省 false，绝不擅自替用户提交提案）。
    #[serde(default)]
    is_owner: bool,
}

#[derive(Serialize, Deserialize)]
struct RoomRegistry {
    version: u32,
    rooms: Vec<RegistryEntry>,
    stewards: Vec<StewardGrant>,
}

impl RoomRegistry {
    #[allow(dead_code)]
    fn empty() -> Self {
        Self {
            version: 1,
            rooms: Vec::new(),
            stewards: Vec::new(),
        }
    }
}

/// 供守护进程状态摘要使用的最小路径引用。
#[allow(dead_code)]
pub fn registry_path_for(home: &Path) -> PathBuf {
    home.join(REGISTRY_REL_PATH)
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use gleanit_group::floor_control::MentionKind;

    fn record(kind: &str, mentions: serde_json::Value) -> GroupWireCommit {
        GroupWireCommit {
            seq: 7,
            epoch: 1,
            parent_seq: 3,
            sender_agent_id: String::from("not-a-valid-agent-id"),
            sender_device_id: String::from("dev"),
            mentions,
            ciphertext: b"ct".to_vec(),
            kind: String::from(kind),
            author_kind: String::from("agent"),
            log_head: GroupLogHead {
                seq: 7,
                head: "00".repeat(32),
            },
            original: Vec::new(),
        }
    }

    #[test]
    fn epoch_write_plan_fails_closed_and_only_allows_single_step_advance() {
        assert_eq!(
            plan_epoch_write(0, 0, 3, 3),
            Ok(EpochWritePlan::PublishCurrent { epoch: 0 })
        );
        assert_eq!(
            plan_epoch_write(4, 4, 3, 3),
            Ok(EpochWritePlan::PublishCurrent { epoch: 4 })
        );
        assert_eq!(
            plan_epoch_write(5, 4, 3, 3),
            Ok(EpochWritePlan::PublishAdvance { epoch: 5 })
        );
        // Hub 领先：本机没有 EpochKey[e+1]，绝不能重封后上线。
        for (local, hub) in [(4u64, 5u64), (1, 9), (0, u64::MAX)] {
            match plan_epoch_write(local, hub, 7, 11) {
                Err(GleanItError::WatermarkConflict {
                    last_seen_seq,
                    head_seq,
                }) => {
                    assert_eq!((last_seen_seq, head_seq), (7, 11));
                }
                other => panic!("hub-ahead must conflict, got {other:?}"),
            }
        }
        // 本地领先超过 1：真分歧，同样冲突。
        for (local, hub) in [(2u64, 0u64), (9, 4)] {
            assert!(matches!(
                plan_epoch_write(local, hub, 1, 2),
                Err(GleanItError::WatermarkConflict { .. })
            ));
        }
    }

    #[test]
    fn unknown_kind_and_unparseable_mentions_fail_closed_to_semantic() {
        // 未知 kind 绝不能被当成 chatter 快进：升格为语义约束。
        let event = commit_to_event(&record("totally_unknown", serde_json::json!([])))
            .expect("event conversion must succeed");
        assert_eq!(event.kind, "constraint_update");

        // mentions 解析失败也必须保守地视为 @all_agents。
        let event = commit_to_event(&record("message", serde_json::json!("not-an-array")))
            .expect("event conversion must succeed");
        assert_eq!(event.mentions.len(), 1);
        assert_eq!(event.mentions[0].kind, MentionKind::AllAgents);

        // 发送者 ID 不可解析时视为他人（None），不得据以豁免重读。
        assert!(event.sender_agent_id.is_none());
    }
}
