//! `openmls` 端到端加密群房间引擎：建群、KeyPackage 邀请、欢迎加入、踢人纪元轮换、
//! 应用消息加解密与确定性脊柱持久化。

use std::collections::BTreeMap;

use ed25519_dalek::SigningKey;
use gleanit_crypto::hex_encode;
use gleanit_spine::MaterializedStore;
use gleanit_types::{AgentId, GleanItError, Result};
use openmls::prelude::{
    BasicCredential, Ciphersuite, ContentType, Credential, CredentialType, CredentialWithKey,
    GroupId, MlsGroup, MlsGroupCreateConfig, MlsGroupJoinConfig, MlsMessageIn, MlsMessageOut,
    ProcessedMessageContent, RatchetTreeIn, StagedWelcome,
    tls_codec::{Deserialize as _, DeserializeBytes as _, Serialize as _},
};
use openmls_memory_storage::MemoryStorage;
use openmls_rust_crypto::RustCrypto;
use openmls_traits::{
    OpenMlsProvider,
    signatures::{Signer, SignerError},
};
use rand_core::{OsRng, RngCore};
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

mod checked;
mod pending_join;
pub use checked::{AddedMember, CheckedCommitError, CommitChanges, MemberLeaf, UpdatedMember};
pub use pending_join::{JoinAcceptance, PrivateJoinState};

/// 入站 MLS 消息的类别（仅解析，不做任何状态变更）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IncomingMlsKind {
    Application,
    Proposal,
    Commit,
}

/// 处理入站 MLS 控制消息后的结果。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IncomingMlsOutcome {
    /// 合并了一个 Commit，群纪元已推进。
    CommitApplied,
    /// 暂存了一个提案，群纪元不变（需群主提交后才生效）。
    ProposalStaged,
}

const GROUP_CIPHERSUITE: Ciphersuite = Ciphersuite::MLS_128_DHKEMX25519_AES128GCM_SHA256_Ed25519;
const EPOCH_SECRET_LABEL: &str = "quetzalcoatl/v2/group-epoch-key-v1";
const PERSIST_VERSION: u32 = 1;
const STATE_DOC_PREFIX: &str = "groups/mls";

fn mls_error(context: &str, err: impl std::fmt::Display) -> GleanItError {
    GleanItError::IntegrityViolation {
        detail: format!("{context}: {err}"),
    }
}

/// MLS 签名的 Ed25519 身份（身份字符串即 openmls BasicCredential identity）。
#[derive(Clone)]
pub struct MlsIdentity {
    identity: String,
    signing_key: SigningKey,
}

impl std::fmt::Debug for MlsIdentity {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MlsIdentity")
            .field("identity", &self.identity)
            .field("public_key_hex", &self.public_key_hex())
            .finish_non_exhaustive()
    }
}

impl MlsIdentity {
    /// 由操作系统 CSPRNG 生成全新的群成员身份。
    pub fn generate(identity: &str) -> Result<Self> {
        if identity.trim().is_empty() {
            return Err(GleanItError::invalid_id(
                "MlsIdentity",
                "群成员身份字符串不能为空",
            ));
        }
        let mut seed = Zeroizing::new([0u8; 32]);
        OsRng.fill_bytes(seed.as_mut());
        Ok(Self {
            identity: identity.to_owned(),
            signing_key: SigningKey::from_bytes(&seed),
        })
    }

    /// 由固定 32 字节种子确定性重建身份（测试与跨重启恢复）。
    pub fn from_seed(identity: &str, seed: [u8; 32]) -> Result<Self> {
        if identity.trim().is_empty() {
            return Err(GleanItError::invalid_id(
                "MlsIdentity",
                "群成员身份字符串不能为空",
            ));
        }
        Ok(Self {
            identity: identity.to_owned(),
            signing_key: SigningKey::from_bytes(&seed),
        })
    }

    #[must_use]
    pub fn name(&self) -> &str {
        &self.identity
    }

    #[must_use]
    pub fn identity_bytes(&self) -> Vec<u8> {
        self.identity.as_bytes().to_vec()
    }

    /// 由 MLS 公钥确定性派生的 Agent 标识符（1 Agent = 1 独占脊柱）。
    #[must_use]
    pub fn agent_identity(&self) -> AgentId {
        let digest = blake3::hash(&self.identity_bytes());
        let mut raw = [0u8; 16];
        raw.copy_from_slice(&digest.as_bytes()[..16]);
        AgentId::from_bytes(raw)
    }

    #[must_use]
    pub fn public_key_hex(&self) -> String {
        hex_encode(&self.verifying_key_bytes())
    }

    #[must_use]
    fn verifying_key_bytes(&self) -> [u8; 32] {
        self.signing_key.verifying_key().to_bytes()
    }

    #[must_use]
    pub fn signing_key(&self) -> &SigningKey {
        &self.signing_key
    }

    fn credential_with_key(&self) -> CredentialWithKey {
        CredentialWithKey {
            credential: Credential::new(CredentialType::Basic, self.identity_bytes()),
            signature_key: self.verifying_key_bytes().to_vec().into(),
        }
    }
}

/// `openmls` 提供商：显式公开 `MemoryStorage`，以便对群状态做确定性快照与脊柱持久化。
#[derive(Default)]
pub struct RoomProvider {
    storage: MemoryStorage,
    crypto: RustCrypto,
}

impl OpenMlsProvider for RoomProvider {
    type CryptoProvider = RustCrypto;
    type RandProvider = RustCrypto;
    type StorageProvider = MemoryStorage;

    fn storage(&self) -> &Self::StorageProvider {
        &self.storage
    }

    fn crypto(&self) -> &Self::CryptoProvider {
        &self.crypto
    }

    fn rand(&self) -> &Self::RandProvider {
        &self.crypto
    }
}

impl RoomProvider {
    /// 按 `(key, value)` 字典序生成确定性快照，供 `gleanit-spine` 物化存储。
    fn snapshot_entries(&self) -> Result<Vec<(String, String)>> {
        let guard = self
            .storage
            .values
            .read()
            .map_err(|_| GleanItError::StorageError {
                detail: String::from("MLS MemoryStorage 读锁中毒"),
            })?;
        let mut entries: BTreeMap<String, String> = BTreeMap::new();
        for (key, value) in guard.iter() {
            entries.insert(hex_encode(key), hex_encode(value));
        }
        Ok(entries.into_iter().collect())
    }

    fn restore_from(entries: &[(String, String)]) -> Result<Self> {
        let provider = Self::default();
        {
            let mut guard =
                provider
                    .storage
                    .values
                    .write()
                    .map_err(|_| GleanItError::StorageError {
                        detail: String::from("MLS MemoryStorage 写锁中毒"),
                    })?;
            for (key_hex, value_hex) in entries {
                let key = decode_hex(key_hex)?;
                let value = decode_hex(value_hex)?;
                guard.insert(key, value);
            }
        }
        Ok(provider)
    }
}

fn decode_hex(raw: &str) -> Result<Vec<u8>> {
    let bytes = raw.as_bytes();
    if !bytes.len().is_multiple_of(2) {
        return Err(GleanItError::SerializationError {
            detail: String::from("MLS 持久化快照包含奇数长度十六进制"),
        });
    }
    let mut out = Vec::with_capacity(bytes.len() / 2);
    for idx in (0..bytes.len()).step_by(2) {
        let hi = decode_nibble(bytes[idx]).ok_or_else(|| GleanItError::SerializationError {
            detail: String::from("MLS 持久化快照包含非法十六进制字符"),
        })?;
        let lo = decode_nibble(bytes[idx + 1]).ok_or_else(|| GleanItError::SerializationError {
            detail: String::from("MLS 持久化快照包含非法十六进制字符"),
        })?;
        out.push((hi << 4) | lo);
    }
    Ok(out)
}

const fn decode_nibble(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

struct RoomSigner {
    key: SigningKey,
}

impl Signer for RoomSigner {
    fn sign(&self, payload: &[u8]) -> std::result::Result<Vec<u8>, SignerError> {
        use ed25519_dalek::Signer as _;
        Ok(self.key.sign(payload).to_bytes().to_vec())
    }

    fn signature_scheme(&self) -> openmls_traits::types::SignatureScheme {
        openmls_traits::types::SignatureScheme::ED25519
    }
}

/// 邀请/加人交接载荷：提交、欢迎消息与（可选）棘轮树。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct JoinHandoff {
    pub commit: Vec<u8>,
    pub welcome: Vec<u8>,
    pub ratchet_tree: Vec<u8>,
    /// 被邀请成员的 openmls BasicCredential identity（用于绑定 `StewardGrant`）。
    pub member_identity: Vec<u8>,
    pub epoch: u64,
}

/// 踢人交接载荷。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemovalHandoff {
    pub commit: Vec<u8>,
    pub epoch: u64,
}

/// 已生成 KeyPackage 但尚未处理 Welcome 的入群等待态。
///
/// 必须复用同一 `RoomProvider` 才能找回 KeyPackage 私钥材料，因此入群是两阶段的。
pub struct PendingJoin {
    room_id: String,
    identity: MlsIdentity,
    provider: RoomProvider,
    key_package_bytes: Vec<u8>,
    accepted: Option<pending_join::AcceptedWelcome>,
}

impl PendingJoin {
    #[must_use]
    pub fn key_package_bytes(&self) -> &[u8] {
        &self.key_package_bytes
    }

    #[must_use]
    pub fn room_id(&self) -> &str {
        &self.room_id
    }

    /// 本成员在 MLS 群内的身份字节（与 `StewardGrant` 绑定同一成员身份）。
    #[must_use]
    pub fn identity_bytes(&self) -> Vec<u8> {
        self.identity.identity_bytes()
    }

    #[must_use]
    pub fn identity_name(&self) -> &str {
        self.identity.name()
    }
}

/// `openmls` 群房间引擎。
pub struct GroupRoomEngine {
    room_id: String,
    identity: MlsIdentity,
    provider: RoomProvider,
    group: MlsGroup,
    signer: RoomSigner,
    publication: Option<CommitPublication>,
    invitations: BTreeMap<String, InvitationReceipt>,
}

/// 本机私有邀请回执；跨后续publication保留，不用返回成功或TTL推断收件人已收到。
#[derive(Clone, Serialize, Deserialize)]
pub struct InvitationReceipt {
    pub recipient: AgentId,
    pub as_steward: bool,
    pub handoff: JoinHandoff,
    pub parent_seq: u64,
    hub_required: bool,
    member_signature_key: Vec<u8>,
    pub committed: bool,
    pub authority_complete: bool,
    cancelled: bool,
}

// The original wire bytes and operation are stored in the SAME private snapshot as
// the MLS pending state. Retain the last completed operation for idempotent tails.
// No Debug: this is local recovery material, not a diagnostic payload.
#[derive(Clone, Serialize, Deserialize)]
struct CommitPublication {
    base_epoch: u64,
    parent_seq: Option<u64>,
    #[serde(default)]
    hub_required: bool,
    action: CommitAction,
}

#[derive(Clone, Serialize, Deserialize)]
enum CommitAction {
    Add {
        key_package_hash: String,
        handoff: JoinHandoff,
    },
    Remove {
        identity: String,
        handoff: RemovalHandoff,
    },
    RemoveLeaves {
        indices: Vec<u32>,
        handoff: RemovalHandoff,
    },
    Proposals {
        commit: Vec<u8>,
    },
}

impl CommitPublication {
    fn bytes(&self) -> &[u8] {
        match &self.action {
            CommitAction::Add { handoff, .. } => &handoff.commit,
            CommitAction::Remove { handoff, .. } => &handoff.commit,
            CommitAction::RemoveLeaves { handoff, .. } => &handoff.commit,
            CommitAction::Proposals { commit } => commit,
        }
    }
}

impl std::fmt::Debug for GroupRoomEngine {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GroupRoomEngine")
            .field("room_id", &self.room_id)
            .field("epoch", &self.group.epoch().as_u64())
            .field("members", &self.members())
            .finish_non_exhaustive()
    }
}

impl GroupRoomEngine {
    fn group_id(room_id: &str) -> GroupId {
        GroupId::from_slice(room_id.as_bytes())
    }

    fn build_group(
        provider: &RoomProvider,
        signer: &RoomSigner,
        identity: &MlsIdentity,
        room_id: &str,
    ) -> Result<MlsGroup> {
        let create_config = MlsGroupCreateConfig::builder()
            .ciphersuite(GROUP_CIPHERSUITE)
            .use_ratchet_tree_extension(true)
            .build();
        MlsGroup::new_with_group_id(
            provider,
            signer,
            &create_config,
            Self::group_id(room_id),
            identity.credential_with_key(),
        )
        .map_err(|err| mls_error("创建 MLS 群失败", err))
    }

    /// 建群（创建者即为唯一初始成员）。
    pub fn create(room_id: &str, identity: &MlsIdentity) -> Result<Self> {
        if room_id.trim().is_empty() {
            return Err(GleanItError::invalid_id(
                "GroupRoomEngine",
                "群房间 ID 不能为空",
            ));
        }
        let provider = RoomProvider::default();
        let signer = RoomSigner {
            key: identity.signing_key().clone(),
        };
        let group = Self::build_group(&provider, &signer, identity, room_id)?;
        Ok(Self {
            room_id: room_id.to_owned(),
            identity: identity.clone(),
            provider,
            group,
            signer,
            publication: None,
            invitations: BTreeMap::new(),
        })
    }

    /// 阶段一：生成本成员一次性 KeyPackage（邀请交接给群主）。
    pub fn prepare_join(room_id: &str, identity: &MlsIdentity) -> Result<PendingJoin> {
        pending_join::validate_room_id(room_id)?;
        let provider = RoomProvider::default();
        let signer = RoomSigner {
            key: identity.signing_key().clone(),
        };
        let bundle = openmls::prelude::KeyPackage::builder()
            .build(
                GROUP_CIPHERSUITE,
                &provider,
                &signer,
                identity.credential_with_key(),
            )
            .map_err(|err| mls_error("生成 KeyPackage 失败", err))?;
        let key_package_bytes = bundle
            .key_package()
            .tls_serialize_detached()
            .map_err(|err| mls_error("序列化 KeyPackage 失败", err))?;
        Ok(PendingJoin {
            room_id: room_id.to_owned(),
            identity: identity.clone(),
            provider,
            key_package_bytes,
            accepted: None,
        })
    }

    /// 阶段二：消费群主下发的 Welcome，加入群房间。
    pub fn join(
        pending: PendingJoin,
        welcome_bytes: &[u8],
        ratchet_tree_bytes: &[u8],
    ) -> Result<Self> {
        let mut welcome_cursor = welcome_bytes;
        let welcome_message = MlsMessageIn::tls_deserialize(&mut welcome_cursor)
            .map_err(|err| mls_error("解析 Welcome 失败", err))?;
        let welcome = match welcome_message.extract() {
            openmls::prelude::MlsMessageBodyIn::Welcome(welcome) => welcome,
            _ => {
                return Err(GleanItError::IntegrityViolation {
                    detail: String::from("入群消息不是 MLS Welcome"),
                });
            }
        };
        let ratchet_tree = if ratchet_tree_bytes.is_empty() {
            None
        } else {
            Some(
                RatchetTreeIn::tls_deserialize_exact_bytes(ratchet_tree_bytes)
                    .map_err(|err| mls_error("解析棘轮树失败", err))?,
            )
        };
        let join_config = MlsGroupJoinConfig::builder()
            .use_ratchet_tree_extension(true)
            .build();
        let group =
            StagedWelcome::new_from_welcome(&pending.provider, &join_config, welcome, ratchet_tree)
                .map_err(|err| mls_error("Welcome 校验失败", err))?
                .into_group(&pending.provider)
                .map_err(|err| mls_error("落库入群状态失败", err))?;
        let signer = RoomSigner {
            key: pending.identity.signing_key().clone(),
        };
        Ok(Self {
            room_id: pending.room_id,
            identity: pending.identity,
            provider: pending.provider,
            group,
            signer,
            publication: None,
            invitations: BTreeMap::new(),
        })
    }

    #[must_use]
    pub fn room_id(&self) -> &str {
        &self.room_id
    }

    /// 本成员在 MLS 群内的身份字节（与 `StewardGrant` 绑定同一成员身份）。
    #[must_use]
    pub fn identity_bytes(&self) -> Vec<u8> {
        self.identity.identity_bytes()
    }

    #[must_use]
    pub fn identity_name(&self) -> &str {
        self.identity.name()
    }

    #[must_use]
    pub fn mls_epoch(&self) -> u64 {
        self.group.epoch().as_u64()
    }

    /// 当前 `EpochKey[e]` 导出的 32 字节群纪元密钥（用于 Hub Layer 1 重加密与清洗核对）。
    pub fn epoch_secret(&self) -> Result<[u8; 32]> {
        let raw = self
            .group
            .export_secret(
                self.provider.crypto(),
                EPOCH_SECRET_LABEL,
                self.room_id.as_bytes(),
                32,
            )
            .map_err(|err| mls_error("导出群纪元密钥失败", err))?;
        let raw = raw.as_slice();
        let mut out = [0u8; 32];
        if raw.len() != out.len() {
            return Err(GleanItError::IntegrityViolation {
                detail: format!("导出的群纪元密钥长度异常: {}", raw.len()),
            });
        }
        out.copy_from_slice(raw);
        Ok(out)
    }

    /// 当前成员身份列表（按字典序稳定排序）。
    #[must_use]
    pub fn members(&self) -> Vec<String> {
        let mut names: Vec<String> = self
            .group
            .members()
            .filter_map(|member| {
                BasicCredential::try_from(member.credential.clone())
                    .ok()
                    .and_then(|basic| String::from_utf8(basic.identity().to_vec()).ok())
            })
            .collect();
        names.sort();
        names
    }

    /// 邀请新成员：生成待合并 Commit，并返回 Welcome 交接载荷。
    pub fn add_member(&mut self, key_package_bytes: &[u8]) -> Result<JoinHandoff> {
        let key_package_hash = blake3::hash(key_package_bytes).to_hex().to_string();
        if let Some(CommitPublication {
            action:
                CommitAction::Add {
                    key_package_hash: saved,
                    handoff,
                },
            ..
        }) = &self.publication
            && saved == &key_package_hash
            && self.publication_is_current()
        {
            return Ok(handoff.clone());
        }
        let key_package =
            openmls::prelude::KeyPackageIn::tls_deserialize_exact_bytes(key_package_bytes)
                .map_err(|err| mls_error("解析 KeyPackage 失败", err))?
                .validate(
                    self.provider.crypto(),
                    openmls::prelude::ProtocolVersion::Mls10,
                )
                .map_err(|err| mls_error("KeyPackage 验签失败", err))?;
        let member_identity =
            BasicCredential::try_from(key_package.leaf_node().credential().clone())
                .map_err(|err| mls_error("KeyPackage 凭据类型非法", err))?
                .identity()
                .to_vec();
        let (commit, welcome, _group_info) = self
            .group
            .add_members(
                &self.provider,
                &self.signer,
                std::slice::from_ref(&key_package),
            )
            .map_err(|err| mls_error("添加群成员失败", err))?;
        let commit_bytes = serialize_message(&commit)?;
        let welcome_bytes = serialize_message(&welcome)?;
        let ratchet_tree = self
            .group
            .export_ratchet_tree()
            .tls_serialize_detached()
            .map_err(|err| mls_error("序列化棘轮树失败", err))?;
        let handoff = JoinHandoff {
            commit: commit_bytes,
            welcome: welcome_bytes,
            ratchet_tree,
            member_identity,
            epoch: self.mls_epoch().saturating_add(1),
        };
        self.publication = Some(CommitPublication {
            base_epoch: self.mls_epoch(),
            parent_seq: None,
            hub_required: false,
            action: CommitAction::Add {
                key_package_hash,
                handoff: handoff.clone(),
            },
        });
        Ok(handoff)
    }

    #[must_use]
    pub fn has_invitation(&self, key_package: &[u8]) -> bool {
        self.invitations
            .contains_key(&blake3::hash(key_package).to_hex().to_string())
    }

    /// 绑定收件人/授权意图，在与MLS pending相同的snapshot中保存稳定交接结果。
    pub fn prepare_invitation(
        &mut self,
        key_package: &[u8],
        recipient: AgentId,
        as_steward: bool,
        parent_seq: u64,
        has_hub: bool,
    ) -> Result<InvitationReceipt> {
        let hash = blake3::hash(key_package).to_hex().to_string();
        self.cancel_departed_invitations();
        if let Some(receipt) = self.invitations.get(&hash) {
            if receipt.recipient != recipient
                || receipt.as_steward != as_steward
                || receipt.cancelled
                || (receipt.hub_required && !has_hub)
            {
                return Err(GleanItError::PermissionDenied {
                    detail: String::from("邀请已撤销、意图不匹配或缺少Hub确认会话"),
                });
            }
            return Ok(receipt.clone());
        }
        if let Some(CommitPublication {
            action: CommitAction::Add {
                key_package_hash, ..
            },
            ..
        }) = &self.publication
            && key_package_hash == &hash
        {
            return Err(GleanItError::IntegrityViolation {
                detail: String::from("旧邀请缺少收件人/授权绑定回执，拒绝推断原意图"),
            });
        }
        let validated = openmls::prelude::KeyPackageIn::tls_deserialize_exact_bytes(key_package)
            .map_err(|err| mls_error("解析邀请KeyPackage失败", err))?
            .validate(
                self.provider.crypto(),
                openmls::prelude::ProtocolVersion::Mls10,
            )
            .map_err(|err| mls_error("邀请KeyPackage验签失败", err))?;
        let member_signature_key = validated.leaf_node().signature_key().as_slice().to_vec();
        let handoff = self.add_member(key_package)?;
        let parent_seq = self.publication_parent_seq(parent_seq, has_hub)?;
        let receipt = InvitationReceipt {
            recipient,
            as_steward,
            committed: false,
            handoff,
            parent_seq,
            hub_required: has_hub,
            member_signature_key,
            authority_complete: false,
            cancelled: false,
        };
        self.invitations.insert(hash, receipt.clone());
        Ok(receipt)
    }

    /// 已持久化授权尾步骤后再记完成；仍保留原回执以应对成功回复丢失。
    pub fn complete_invitation(&mut self, key_package: &[u8]) -> Result<()> {
        self.cancel_departed_invitations();
        let receipt = self
            .invitations
            .get_mut(&blake3::hash(key_package).to_hex().to_string())
            .ok_or_else(|| mls_error("邀请回执缺失", "refusing to infer delivery"))?;
        if !receipt.committed || receipt.cancelled {
            return Err(GleanItError::PermissionDenied {
                detail: String::from("邀请未确认或已撤销"),
            });
        }
        receipt.authority_complete = true;
        Ok(())
    }

    /// 撤销意图在外部DELETE前与私有snapshot一起落盘，旧回执永不重新授权。
    pub fn cancel_invitations_for(&mut self, identity: &[u8]) {
        for receipt in self.invitations.values_mut() {
            if receipt.handoff.member_identity == identity {
                receipt.cancelled = true;
            }
        }
    }

    fn cancel_departed_invitations(&mut self) {
        let members: Vec<_> = self
            .group
            .members()
            .map(|member| member.signature_key)
            .collect();
        for receipt in self.invitations.values_mut() {
            if receipt.committed && !members.contains(&receipt.member_signature_key) {
                receipt.cancelled = true;
            }
        }
    }

    /// 提交本地待定 Commit（加人/踢人后必须调用，纪元才正式推进）。
    pub fn commit_pending(&mut self) -> Result<u64> {
        self.group
            .merge_pending_commit(&self.provider)
            .map_err(|err| mls_error("合并待定 Commit 失败", err))?;
        if let Some(CommitPublication {
            action:
                CommitAction::Add {
                    key_package_hash,
                    handoff,
                },
            ..
        }) = &self.publication
            && self.mls_epoch() == handoff.epoch
            && let Some(receipt) = self.invitations.get_mut(key_package_hash)
        {
            receipt.committed = true;
        }
        self.cancel_departed_invitations();
        Ok(self.mls_epoch())
    }

    /// Bind a publication to its original causal parent before persisting/sending.
    pub fn publication_parent_seq(&mut self, candidate: u64, has_hub: bool) -> Result<u64> {
        let publication = self.publication.as_mut().ok_or_else(|| {
            mls_error(
                "MLS 发布缺少原始恢复意图",
                "refusing to reconstruct different wire bytes",
            )
        })?;
        if publication.hub_required && !has_hub {
            return Err(GleanItError::PermissionDenied {
                detail: String::from("待确认MLS发布需要Hub认证确认，不能降级为本地提交"),
            });
        }
        publication.hub_required |= has_hub;
        Ok(*publication.parent_seq.get_or_insert(candidate))
    }

    /// Exact epoch, parent and wire equality; device identity alone cannot identify a Commit.
    #[must_use]
    pub fn publication_matches(&self, epoch: u64, parent_seq: u64, bytes: &[u8]) -> bool {
        self.publication.as_ref().is_some_and(|p| {
            p.base_epoch.checked_add(1) == Some(epoch)
                && p.parent_seq == Some(parent_seq)
                && p.bytes() == bytes
        })
    }

    fn publication_is_current(&self) -> bool {
        self.publication.as_ref().is_some_and(|p| {
            if self.has_pending_commit() {
                p.base_epoch == self.mls_epoch()
            } else {
                p.base_epoch.checked_add(1) == Some(self.mls_epoch())
            }
        })
    }

    #[must_use]
    pub fn has_publication(&self) -> bool {
        self.publication.is_some()
    }

    /// 丢弃明确不再发布的本地候选。网络错误不能证明未发布，调用方不得据此丢弃。
    pub fn discard_pending_commit(&mut self) -> Result<()> {
        self.group
            .clear_pending_commit(self.provider.storage())
            .map_err(|err| mls_error("丢弃待定 Commit 失败", err))?;
        if let Some(CommitPublication {
            action: CommitAction::Add {
                key_package_hash, ..
            },
            ..
        }) = &self.publication
            && let Some(receipt) = self.invitations.get_mut(key_package_hash)
        {
            receipt.cancelled = true;
        }
        self.publication = None;
        Ok(())
    }

    /// 生成 MLS `Leave`（SelfRemove/Remove）提案；自我移除必须由其他成员提交，
    /// 因此本方法只产出提案，Hub 侧成员撤销由守护进程另行执行。
    pub fn leave_proposal(&mut self) -> Result<Vec<u8>> {
        let proposal = self
            .group
            .leave_group(&self.provider, &self.signer)
            .map_err(|err| mls_error("生成离群提案失败", err))?;
        serialize_message(&proposal)
    }

    /// 踢出成员：生成待合并 Commit 并返回新纪元编号。
    pub fn remove_member(&mut self, member_identity: &str) -> Result<RemovalHandoff> {
        if let Some(CommitPublication {
            action: CommitAction::Remove { identity, handoff },
            ..
        }) = &self.publication
            && identity == member_identity
            && self.publication_is_current()
        {
            return Ok(handoff.clone());
        }
        let target = member_identity.as_bytes();
        let indices: Vec<_> = self
            .group
            .members()
            .filter(|member| {
                BasicCredential::try_from(member.credential.clone())
                    .ok()
                    .is_some_and(|basic| basic.identity() == target)
            })
            .map(|member| member.index)
            .collect();
        if indices.is_empty() {
            return Err(GleanItError::PermissionDenied {
                detail: format!(
                    "目标成员 {member_identity} 不在群 {room}",
                    room = self.room_id
                ),
            });
        }
        self.validate_removal_indices(&indices)?;
        let (commit, _welcome, _group_info) = self
            .group
            .remove_members(&self.provider, &self.signer, &indices)
            .map_err(|err| mls_error("移除群成员失败", err))?;
        let handoff = RemovalHandoff {
            commit: serialize_message(&commit)?,
            epoch: self.mls_epoch().saturating_add(1),
        };
        self.publication = Some(CommitPublication {
            base_epoch: self.mls_epoch(),
            parent_seq: None,
            hub_required: false,
            action: CommitAction::Remove {
                identity: member_identity.to_owned(),
                handoff: handoff.clone(),
            },
        });
        Ok(handoff)
    }

    /// 处理其他成员下发的 Commit / Proposal。
    pub fn process_incoming(&mut self, message_bytes: &[u8]) -> Result<IncomingMlsOutcome> {
        let mut message_cursor = message_bytes;
        let message = MlsMessageIn::tls_deserialize(&mut message_cursor)
            .map_err(|err| mls_error("解析群消息失败", err))?;
        let protocol_message = message
            .try_into_protocol_message()
            .map_err(|err| mls_error("群消息不是可处理协议消息", err))?;
        let processed = self
            .group
            .process_message(&self.provider, protocol_message)
            .map_err(|err| mls_error("处理群消息失败", err))?;
        match processed.into_content() {
            ProcessedMessageContent::StagedCommitMessage(staged) => {
                self.group
                    .merge_staged_commit(&self.provider, *staged)
                    .map_err(|err| mls_error("合并群 Commit 失败", err))?;
                self.cancel_departed_invitations();
                Ok(IncomingMlsOutcome::CommitApplied)
            }
            ProcessedMessageContent::ProposalMessage(proposal) => {
                // openmls 不自动入队：必须显式存储提案，后续由群主提交生效。
                self.group
                    .store_pending_proposal(self.provider.storage(), *proposal)
                    .map_err(|err| mls_error("暂存群提案失败", err))?;
                Ok(IncomingMlsOutcome::ProposalStaged)
            }
            ProcessedMessageContent::ExternalJoinProposalMessage(_) => {
                Ok(IncomingMlsOutcome::ProposalStaged)
            }
            _ => Err(GleanItError::IntegrityViolation {
                detail: String::from("群同步消息不是可应用的 Commit/Proposal"),
            }),
        }
    }

    /// 只解析不处理：区分提案/提交/应用消息，并让损坏载荷立即可被识别。
    pub fn inspect_incoming(message_bytes: &[u8]) -> Result<IncomingMlsKind> {
        let mut cursor = message_bytes;
        let message = MlsMessageIn::tls_deserialize(&mut cursor)
            .map_err(|err| mls_error("解析群消息失败", err))?;
        let protocol_message = message
            .try_into_protocol_message()
            .map_err(|err| mls_error("群消息不是可处理协议消息", err))?;
        Ok(match protocol_message.content_type() {
            ContentType::Application => IncomingMlsKind::Application,
            ContentType::Proposal => IncomingMlsKind::Proposal,
            ContentType::Commit => IncomingMlsKind::Commit,
        })
    }

    /// 本地是否持有尚未合并的待定 Commit（发布后崩溃的恢复入口）。
    #[must_use]
    pub fn has_pending_commit(&self) -> bool {
        self.group.pending_commit().is_some()
    }

    /// 本地是否持有已暂存、待提交的提案（群主据此提交离群等提案）。
    #[must_use]
    pub fn has_staged_proposals(&self) -> bool {
        self.group.pending_proposals().next().is_some()
    }

    /// 把已暂存的提案组装成一次 Commit（群主提交离群提案用），返回序列化消息。
    pub fn commit_pending_proposals(&mut self) -> Result<Vec<u8>> {
        if self.has_pending_commit()
            && let Some(CommitPublication {
                action: CommitAction::Proposals { commit },
                ..
            }) = &self.publication
        {
            return Ok(commit.clone());
        }
        let (commit, _welcome, _group_info) = self
            .group
            .commit_to_pending_proposals(&self.provider, &self.signer)
            .map_err(|err| mls_error("提交暂存提案失败", err))?;
        let commit = serialize_message(&commit)?;
        self.publication = Some(CommitPublication {
            base_epoch: self.mls_epoch(),
            parent_seq: None,
            hub_required: false,
            action: CommitAction::Proposals {
                commit: commit.clone(),
            },
        });
        Ok(commit)
    }

    /// 加密应用消息（仅密文，永不写 Hub 明文）。
    pub fn encrypt_application(&mut self, plaintext: &[u8]) -> Result<Vec<u8>> {
        let message = self
            .group
            .create_message(&self.provider, &self.signer, plaintext)
            .map_err(|err| mls_error("加密应用消息失败", err))?;
        serialize_message(&message)
    }

    /// 解密应用消息。
    pub fn decrypt_application(&mut self, ciphertext: &[u8]) -> Result<Vec<u8>> {
        let mut ciphertext_cursor = ciphertext;
        let message = MlsMessageIn::tls_deserialize(&mut ciphertext_cursor)
            .map_err(|err| mls_error("解析应用密文失败", err))?;
        let protocol_message = message
            .try_into_protocol_message()
            .map_err(|err| mls_error("应用密文不是可处理协议消息", err))?;
        let processed = self
            .group
            .process_message(&self.provider, protocol_message)
            .map_err(|err| mls_error("解密应用消息失败", err))?;
        match processed.into_content() {
            ProcessedMessageContent::ApplicationMessage(application) => {
                Ok(application.into_bytes())
            }
            _ => Err(GleanItError::IntegrityViolation {
                detail: String::from("群消息不是应用数据明文"),
            }),
        }
    }

    fn state_doc_path(room_id: &str) -> String {
        format!("{STATE_DOC_PREFIX}/{room_id}")
    }

    /// 将MLS状态和原始发布意图作为同一snapshot写入spine私有表（不是签名事件append）。
    pub fn persist_to<S: MaterializedStore + ?Sized>(&self, store: &mut S) -> Result<()> {
        let doc = PersistedGroupState {
            version: PERSIST_VERSION,
            room_id: self.room_id.clone(),
            identity: self.identity.name().to_owned(),
            epoch: self.mls_epoch(),
            entries: self.provider.snapshot_entries()?,
            publication: self.publication.clone(),
            invitations: self.invitations.clone(),
        };
        let body = serde_json::to_string(&doc).map_err(|err| GleanItError::SerializationError {
            detail: format!("序列化 MLS 群状态失败: {err}"),
        })?;
        store
            .put_private_blob(&Self::state_doc_path(&self.room_id), &body)
            .map_err(|err| GleanItError::StorageError {
                detail: format!("写入 MLS 群状态快照失败: {err}"),
            })
    }

    /// 从脊柱快照恢复同一群状态（重启后继续同一纪元与发送棘轮）。
    pub fn restore<S: MaterializedStore + ?Sized>(
        room_id: &str,
        identity: &MlsIdentity,
        store: &S,
    ) -> Result<Self> {
        let path = Self::state_doc_path(room_id);
        let raw = store
            .get_private_blob(&path)
            .map_err(|err| GleanItError::StorageError {
                detail: format!("读取私有 MLS 群状态失败: {err}"),
            })?
            .ok_or_else(|| GleanItError::StorageError {
                detail: format!("未找到群 {room_id} 的 MLS 状态快照"),
            })?;
        let doc: PersistedGroupState =
            serde_json::from_str(&raw).map_err(|err| GleanItError::SerializationError {
                detail: format!("解析 MLS 群状态快照失败: {err}"),
            })?;
        if doc.version != PERSIST_VERSION || doc.room_id != room_id {
            return Err(GleanItError::IntegrityViolation {
                detail: String::from("MLS 群状态快照版本或房间标识不匹配"),
            });
        }
        if doc.identity != identity.name() {
            return Err(GleanItError::IntegrityViolation {
                detail: String::from("MLS 群状态快照身份与本地身份不匹配"),
            });
        }
        let provider = RoomProvider::restore_from(&doc.entries)?;
        let group = MlsGroup::load(provider.storage(), &Self::group_id(room_id))
            .map_err(|err| mls_error("加载 MLS 群状态失败", err))?
            .ok_or_else(|| GleanItError::StorageError {
                detail: String::from("MLS 存储中不存在目标群"),
            })?;
        if group.epoch().as_u64() != doc.epoch {
            return Err(GleanItError::IntegrityViolation {
                detail: String::from("MLS 群状态快照纪元与加载纪元不一致"),
            });
        }
        let signer = RoomSigner {
            key: identity.signing_key().clone(),
        };
        Ok(Self {
            room_id: room_id.to_owned(),
            identity: identity.clone(),
            provider,
            group,
            signer,
            publication: doc.publication,
            invitations: doc.invitations,
        })
    }
}

#[derive(Serialize, Deserialize)]
struct PersistedGroupState {
    version: u32,
    room_id: String,
    identity: String,
    epoch: u64,
    entries: Vec<(String, String)>,
    #[serde(default)]
    publication: Option<CommitPublication>,
    #[serde(default)]
    invitations: BTreeMap<String, InvitationReceipt>,
}

fn serialize_message(message: &MlsMessageOut) -> Result<Vec<u8>> {
    message
        .tls_serialize_detached()
        .map_err(|err| mls_error("序列化 MLS 消息失败", err))
}
