//! Group metadata/peer backend. Cloud stores only signed authorization, candidate
//! ordering and digests; members exchange exact originals over authorized DirectIp.
//! This module owns no MLS state and never holds the daemon state lock during I/O.

use crate::{account_session::AccountSession, fabric::RegistryDirect};
use gleanit_crypto::{DeviceIdentity, hex_decode_fixed, hex_encode, verify_ed25519_signature};
use gleanit_fabric::{
    EndpointAddr,
    group_peer::{
        GroupPeerContext, GroupPeerError, GroupPeerHandler, GroupPeerPart, GroupPeerReply,
        GroupPeerRequest, GroupPeerResult, GroupPeerScope,
    },
    metadata::{
        self, MetadataClient,
        groups::{
            GroupAction, GroupAuthor, GroupAuthorization, GroupCandidate, GroupCandidateInput,
            GroupCandidates, GroupIntent, GroupKey, GroupLogHead, GroupPresence, GroupRead,
            GroupReceipt, GroupScope, GroupTarget,
        },
    },
};
use gleanit_group::floor_control::Mention;
use gleanit_types::{AgentId, DeviceId, GleanItError, Result};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    net::SocketAddr,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{SystemTime, UNIX_EPOCH},
};

pub type GroupMaterialBytes = Vec<u8>;

const ORIGINAL_PREFIX: &str = "group-materials";

fn storage_error(context: &str, err: impl std::fmt::Display) -> GleanItError {
    GleanItError::StorageError {
        detail: format!("{context}: {err}"),
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis().min(u128::from(u64::MAX)) as u64)
        .unwrap_or(0)
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    hex_encode(&Sha256::digest(bytes))
}

/// Exact signed original. The ciphertext is an MLS commit/application message; the
/// semantic fields are bound by the author device signature, not by cloud metadata.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GroupOriginal {
    pub v: u32,
    pub room: String,
    pub operation_id: String,
    pub author_agent: String,
    pub author_device: String,
    pub claimed_base_epoch: u64,
    pub parent_seq: u64,
    pub kind: String,
    pub author_kind: String,
    pub mentions: Vec<Mention>,
    pub ciphertext_b64: String,
    pub signature: String,
}

impl GroupOriginal {
    fn projection(&self, authority: [u8; 32]) -> Value {
        json!([
            "gleanit/group-original/v1",
            hex_encode(&authority),
            self.room,
            self.operation_id,
            self.author_agent,
            self.author_device,
            self.claimed_base_epoch,
            self.parent_seq,
            self.kind,
            self.author_kind,
            self.mentions,
            self.ciphertext_b64
        ])
    }
    #[allow(clippy::too_many_arguments)]
    pub fn sign(
        room: &str,
        authority: [u8; 32],
        device: &DeviceIdentity,
        agent: AgentId,
        operation_id: String,
        claimed_base_epoch: u64,
        parent_seq: u64,
        kind: &str,
        author_kind: &str,
        mentions: &[Mention],
        ciphertext: &[u8],
    ) -> Result<Self> {
        let record = device.public_record();
        let mut o = Self {
            v: 1,
            room: room.to_owned(),
            operation_id,
            author_agent: agent.to_string(),
            author_device: record.device_id.to_string(),
            claimed_base_epoch,
            parent_seq,
            kind: kind.to_owned(),
            author_kind: author_kind.to_owned(),
            mentions: mentions.to_vec(),
            ciphertext_b64: crate::group::base64_encode(ciphertext),
            signature: String::new(),
        };
        o.signature = sign_value(device, o.projection(authority))?;
        Ok(o)
    }
    pub fn verify(&self, authority: [u8; 32], author: &GroupAuthor) -> Result<()> {
        if self.v != 1 || self.author_agent != author.agent || self.author_device != author.device {
            return Err(GleanItError::IntegrityViolation {
                detail: "group original identity mismatch".into(),
            });
        }
        verify_value(&self.projection(authority), &self.signature, &author.key)
    }
    pub fn digest(&self) -> Result<String> {
        let bytes = serde_json::to_vec(self).map_err(|e| GleanItError::SerializationError {
            detail: e.to_string(),
        })?;
        Ok(sha256_hex(&bytes))
    }
}

pub fn sign_value(device: &DeviceIdentity, value: Value) -> Result<String> {
    let bytes = serde_json::to_vec(&value).map_err(|e| storage_error("group projection", e))?;
    let signature = device
        .sign_bytes(&bytes)
        .map_err(|e| storage_error("group signature", e))?;
    Ok(hex_encode(&signature))
}

pub fn verify_value(value: &Value, signature: &str, author_key: &str) -> Result<()> {
    let bytes = serde_json::to_vec(value).map_err(|e| storage_error("group projection", e))?;
    let key = hex_decode_fixed::<32>("group author key", author_key)?;
    let signature = hex_decode_fixed::<64>("group signature", signature)?;
    verify_ed25519_signature(&key, &bytes, &signature).map_err(|_| {
        GleanItError::IntegrityViolation {
            detail: "group original signature".into(),
        }
    })
}

fn metadata_error(err: metadata::MetadataError) -> GleanItError {
    GleanItError::PermissionDenied {
        detail: format!("group metadata: {err}"),
    }
}

fn peer_error(err: GroupPeerError) -> GleanItError {
    GleanItError::StorageError {
        detail: format!("group join direct exchange: {err}"),
    }
}

fn session_error(err: crate::account_session::SessionError) -> GleanItError {
    GleanItError::PermissionDenied {
        detail: format!("group session: {err:?}"),
    }
}

/// Durable local originals, KeyPackages and Welcome bundles. Only exact records
/// requested by an authorized peer are read; there is no path API.
pub struct GroupMaterialStore {
    root: PathBuf,
}

impl GroupMaterialStore {
    pub fn new(home: &Path) -> Self {
        Self {
            root: home.join(ORIGINAL_PREFIX),
        }
    }
    fn room(&self, room: &str) -> PathBuf {
        self.root.join(room)
    }
    fn original_path(&self, room: &str, operation_id: &str) -> PathBuf {
        self.room(room).join("original").join(operation_id)
    }
    fn keypackage_path(&self, room: &str, operation_id: &str) -> PathBuf {
        self.room(room).join("keypackage").join(operation_id)
    }
    fn join_path(&self, room: &str, invite_id: &str) -> PathBuf {
        self.room(room).join("join").join(invite_id)
    }
    pub fn put_original(&self, room: &str, operation_id: &str, bytes: &[u8]) -> Result<()> {
        crate::daemon::write_private_file_atomic(&self.original_path(room, operation_id), bytes)
    }
    pub fn original(&self, room: &str, operation_id: &str) -> Result<Option<Vec<u8>>> {
        read_optional(&self.original_path(room, operation_id))
    }
    pub fn put_keypackage(&self, room: &str, operation_id: &str, bytes: &[u8]) -> Result<()> {
        crate::daemon::write_private_file_atomic(&self.keypackage_path(room, operation_id), bytes)
    }
    pub fn keypackage(&self, room: &str, operation_id: &str) -> Result<Option<Vec<u8>>> {
        read_optional(&self.keypackage_path(room, operation_id))
    }
    pub fn put_join(&self, room: &str, invite_id: &str, bytes: &[u8]) -> Result<()> {
        crate::daemon::write_private_file_atomic(&self.join_path(room, invite_id), bytes)
    }
    pub fn join(&self, room: &str, invite_id: &str) -> Result<Option<Vec<u8>>> {
        read_optional(&self.join_path(room, invite_id))
    }
}

fn read_optional(path: &Path) -> Result<Option<Vec<u8>>> {
    match std::fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(storage_error("group material read", e)),
    }
}

#[derive(Clone, Copy)]
struct AgentInterval {
    joined: u64,
    ended: Option<u64>,
    active: bool,
}

/// Verified `Invite` authorization: only this exact device may pull its Welcome.
#[derive(Clone)]
struct InviteGrant {
    key: [u8; 32],
    agent: AgentId,
    device: DeviceId,
    keypackage_digest: String,
}

impl InviteGrant {
    fn from_target(target: &GroupTarget) -> Option<Self> {
        Some(Self {
            key: hex_decode_fixed::<32>("group invite key", &target.key).ok()?,
            agent: target.agent.parse().ok()?,
            device: target.device.parse().ok()?,
            keypackage_digest: target.keypackage_digest.clone(),
        })
    }
}

#[derive(Default, Clone)]
struct RoomAuthorization {
    authority: [u8; 32],
    agents: std::collections::BTreeMap<AgentId, AgentInterval>,
    devices: std::collections::BTreeMap<[u8; 32], (AgentId, DeviceId)>,
    candidates: std::collections::BTreeMap<String, (u64, AgentId)>,
    /// Signed `Invite` intents still cover a not-yet-member device's join handshake.
    invites: std::collections::BTreeMap<String, InviteGrant>,
}

/// Durable join material served to the exact invited device. The digest fields are
/// copied into the metadata handoff so a request cannot pick another candidate.
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StoredJoin {
    pub invite_id: String,
    pub candidate_digest: String,
    pub keypackage_digest: String,
    pub proof: Vec<u8>,
    pub welcome: Vec<u8>,
    pub ratchet_tree: Vec<u8>,
}

/// Verified room state used by the cross-Agent handler. It is refreshed only from
/// already-verified signed metadata; a TLS device key alone grants nothing.
#[derive(Default)]
pub struct GroupAuthorizationView {
    rooms: std::collections::BTreeMap<String, RoomAuthorization>,
}

impl GroupAuthorizationView {
    #[cfg(test)]
    fn device(&self, key: &[u8; 32]) -> Option<(&str, AgentId, DeviceId)> {
        self.rooms.iter().find_map(|(room, r)| {
            r.devices.get(key).copied().and_then(|(agent, device)| {
                r.agents.get(&agent).is_some_and(|i| i.active).then_some((
                    room.as_str(),
                    agent,
                    device,
                ))
            })
        })
    }
    fn can_read(&self, room: &str, agent: AgentId, seq: u64) -> bool {
        self.rooms.get(room).is_some_and(|r| {
            r.agents
                .get(&agent)
                .is_some_and(|i| i.active && seq >= i.joined && i.ended.is_none_or(|e| seq <= e))
        })
    }
    /// A signed invite target may complete a QUIC handshake, but only the `Join`
    /// part accepts that key; every other part still needs an active room binding.
    fn known_device(&self, key: &[u8; 32]) -> bool {
        self.rooms
            .values()
            .any(|r| r.devices.contains_key(key) || r.invites.values().any(|g| g.key == *key))
    }
}

/// Serves only exact durable originals to a currently authorized member whose
/// Agent history interval covers the candidate. No arbitrary path or payload API.
pub struct GroupMaterialHandler {
    view: Arc<std::sync::RwLock<GroupAuthorizationView>>,
    material: Arc<GroupMaterialStore>,
}

impl GroupMaterialHandler {
    pub fn new(
        view: Arc<std::sync::RwLock<GroupAuthorizationView>>,
        material: Arc<GroupMaterialStore>,
    ) -> Self {
        Self { view, material }
    }
    fn check(&self, ctx: &GroupPeerContext, req: &GroupPeerRequest) -> GroupPeerResult<()> {
        let view = self.view.read().map_err(|_| GroupPeerError::Unauthorized)?;
        let Some(room_view) = view.rooms.get(&req.scope.room) else {
            return Err(GroupPeerError::Unauthorized);
        };
        if room_view.authority != req.scope.authority {
            return Err(GroupPeerError::Unauthorized);
        }
        // A not-yet-member device reaches exactly its own signed invite: same TLS
        // key, same target Agent/device and the digest it was invited with.
        if let GroupPeerPart::Join {
            invite_id,
            keypackage_digest,
            ..
        } = &req.part
        {
            let Some(grant) = room_view.invites.get(invite_id) else {
                return Err(GroupPeerError::Unauthorized);
            };
            if grant.key != *ctx.peer_public_key()
                || grant.agent != req.scope.requester_agent
                || grant.device != req.scope.requester_device
                || grant.keypackage_digest != *keypackage_digest
            {
                return Err(GroupPeerError::Unauthorized);
            }
            return Ok(());
        }
        let Some((agent, device)) = room_view.devices.get(ctx.peer_public_key()).copied() else {
            return Err(GroupPeerError::Unauthorized);
        };
        if !room_view.agents.get(&agent).is_some_and(|i| i.active) {
            return Err(GroupPeerError::Unauthorized);
        }
        if req.scope.requester_agent != agent || req.scope.requester_device != device {
            return Err(GroupPeerError::Unauthorized);
        }
        if let GroupPeerPart::Original { operation_id, .. } = &req.part {
            let Some(seq) = view
                .rooms
                .get(&req.scope.room)
                .and_then(|r| r.candidates.get(operation_id))
                .map(|(seq, _)| *seq)
            else {
                return Err(GroupPeerError::MaterialUnavailable);
            };
            if !view.can_read(&req.scope.room, agent, seq) {
                return Err(GroupPeerError::Unauthorized);
            }
        }
        Ok(())
    }
}

impl GroupPeerHandler for GroupMaterialHandler {
    fn known_device(&self, peer_public_key: &[u8; 32]) -> bool {
        self.view
            .read()
            .ok()
            .is_some_and(|v| v.known_device(peer_public_key))
    }
    fn read(
        &self,
        context: &GroupPeerContext,
        request: &GroupPeerRequest,
    ) -> GroupPeerResult<GroupPeerReply> {
        self.check(context, request)?;
        match &request.part {
            GroupPeerPart::Original {
                operation_id,
                original_digest,
            } => {
                let stored = self
                    .material
                    .original(&request.scope.room, operation_id)
                    .map_err(|_| GroupPeerError::MaterialUnavailable)?;
                let Some(bytes) = stored else {
                    return Err(GroupPeerError::MaterialUnavailable);
                };
                if sha256_hex(&bytes) != *original_digest {
                    return Err(GroupPeerError::MaterialUnavailable);
                }
                Ok(GroupPeerReply::Original { bytes })
            }
            GroupPeerPart::Join {
                invite_id,
                candidate_digest,
                keypackage_digest,
            } => {
                let stored = self
                    .material
                    .join(&request.scope.room, invite_id)
                    .map_err(|_| GroupPeerError::MaterialUnavailable)?;
                let Some(bytes) = stored else {
                    return Err(GroupPeerError::MaterialUnavailable);
                };
                let record: StoredJoin = serde_json::from_slice(&bytes)
                    .map_err(|_| GroupPeerError::MaterialUnavailable)?;
                if record.invite_id != *invite_id
                    || record.candidate_digest != *candidate_digest
                    || record.keypackage_digest != *keypackage_digest
                {
                    return Err(GroupPeerError::MaterialUnavailable);
                }
                Ok(GroupPeerReply::Join {
                    proof: record.proof,
                    welcome: record.welcome,
                    ratchet_tree: record.ratchet_tree,
                })
            }
            _ => Err(GroupPeerError::MaterialUnavailable),
        }
    }
    fn revalidate(
        &self,
        context: &GroupPeerContext,
        request: &GroupPeerRequest,
    ) -> GroupPeerResult<()> {
        self.check(context, request)
    }
}

/// Per-room verified metadata cursor. Persisted separately from MLS snapshots so a
/// restart cannot silently renumber a candidate chain.
#[derive(Clone, Serialize, Deserialize)]
pub struct RoomSyncState {
    pub room: String,
    pub log_head_seq: u64,
    pub log_head: String,
    pub authorization_ref: u64,
    #[serde(default)]
    pub start_seq: u64,
    #[serde(default)]
    pub start_head: String,
    #[serde(default)]
    pub key: Option<GroupKey>,
}

#[derive(Default, Serialize, Deserialize)]
struct SyncFile {
    rooms: Vec<RoomSyncState>,
}

pub struct GroupSyncState {
    path: PathBuf,
    rooms: Mutex<std::collections::BTreeMap<String, RoomSyncState>>,
}

impl GroupSyncState {
    pub fn load(home: &Path) -> Result<Arc<Self>> {
        let path = home.join("group-sync/state.json");
        let rooms = match std::fs::read(&path) {
            Ok(raw) => serde_json::from_slice::<SyncFile>(&raw)
                .map_err(|e| storage_error("group sync state", e))?
                .rooms
                .into_iter()
                .map(|r| (r.room.clone(), r))
                .collect(),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Default::default(),
            Err(e) => return Err(storage_error("group sync state", e)),
        };
        Ok(Arc::new(Self {
            path,
            rooms: Mutex::new(rooms),
        }))
    }
    fn write(&self) -> Result<()> {
        let rooms = self.rooms.lock().map_err(|_| GleanItError::StorageError {
            detail: "group sync state lock".into(),
        })?;
        let file = SyncFile {
            rooms: rooms.values().cloned().collect(),
        };
        let bytes =
            serde_json::to_vec_pretty(&file).map_err(|e| GleanItError::SerializationError {
                detail: e.to_string(),
            })?;
        crate::daemon::write_private_file(&self.path, &bytes)
    }
    pub fn get(&self, room: &str) -> Result<Option<RoomSyncState>> {
        Ok(self
            .rooms
            .lock()
            .map_err(|_| GleanItError::StorageError {
                detail: "group sync state lock".into(),
            })?
            .get(room)
            .cloned())
    }
    pub fn set(&self, state: RoomSyncState) -> Result<()> {
        self.rooms
            .lock()
            .map_err(|_| GleanItError::StorageError {
                detail: "group sync state lock".into(),
            })?
            .insert(state.room.clone(), state);
        self.write()
    }
}

pub struct LocalHistoryRow {
    pub seq: u64,
    pub kind: String,
    pub author_device: String,
    pub epoch: u64,
    pub ciphertext: Vec<u8>,
}

pub type GroupAddressCache = Arc<Mutex<BTreeMap<(String, String), Vec<SocketAddr>>>>;

/// Everything needed for one zero-lock fetch. The caller creates it under the
/// daemon state lock; I/O happens after the lock is released.
#[derive(Clone)]
#[allow(private_interfaces)]
pub struct GroupSyncContext {
    pub session: Arc<AccountSession>,
    pub device: DeviceIdentity,
    pub agent: AgentId,
    pub root: [u8; 32],
    pub node: Arc<RegistryDirect>,
    pub material: Arc<GroupMaterialStore>,
    pub view: Arc<std::sync::RwLock<GroupAuthorizationView>>,
    /// Last verified direct addresses, retained briefly so a peer that just left
    /// can still serve the leave proposal it authored before its presence hides.
    pub addresses: GroupAddressCache,
}

#[derive(Clone, Debug)]
pub struct GroupPlan {
    pub room: String,
    pub after: GroupLogHead,
    pub authorization_ref: u64,
    pub key: GroupKey,
    pub scope: GroupScope,
    pub author: GroupAuthor,
}

#[derive(Clone, Debug)]
pub struct GroupWireCommit {
    pub seq: u64,
    pub epoch: u64,
    pub parent_seq: u64,
    pub sender_agent_id: String,
    pub sender_device_id: String,
    pub mentions: Value,
    pub ciphertext: Vec<u8>,
    pub kind: String,
    pub author_kind: String,
    pub log_head: GroupLogHead,
    pub original: Vec<u8>,
}

#[derive(Clone, Debug)]
pub struct GroupPrepared {
    pub room: String,
    pub commits: Vec<GroupWireCommit>,
    pub head: GroupLogHead,
    pub after_seq: u64,
    /// First candidate whose original is not locally or remotely available.
    pub waiting: Option<u64>,
}

impl GroupSyncContext {
    pub async fn access(&self) -> Result<crate::account_session::AccountAccess> {
        self.session.access().await.map_err(session_error)
    }
    fn client(&self) -> Result<MetadataClient> {
        let profile = self.session.profile();
        MetadataClient::new(&profile.config, profile.custom_ca_der.as_deref())
            .map_err(metadata_error)
    }
    fn read<'a>(&'a self, scope: &'a GroupScope, author: &'a GroupAuthor) -> GroupRead<'a> {
        GroupRead {
            scope,
            author,
            device: &self.device,
            issued_at: now_ms(),
        }
    }
    fn scope_with_authority(&self, room: &str, authority: [u8; 32]) -> GroupScope {
        GroupScope {
            authority_digest: authority,
            room: room.to_owned(),
        }
    }
}

/// The daemon-provided context carries the verified access authority directly.
pub struct GroupBackend {
    pub context: GroupSyncContext,
    pub authority: [u8; 32],
    pub owner: [u8; 32],
    pub state: Arc<GroupSyncState>,
}

impl GroupBackend {
    pub fn new(
        context: GroupSyncContext,
        authority: [u8; 32],
        owner: [u8; 32],
        state: Arc<GroupSyncState>,
    ) -> Self {
        Self {
            context,
            authority,
            owner,
            state,
        }
    }
    fn scope(&self, room: &str) -> GroupScope {
        self.context.scope_with_authority(room, self.authority)
    }
    fn author(&self) -> GroupAuthor {
        let record = self.context.device.public_record();
        GroupAuthor {
            owner: hex_encode(&self.owner),
            root: hex_encode(&self.context.root),
            agent: self.context.agent.to_string(),
            device: record.device_id.to_string(),
            key: hex_encode(&record.ed25519_pubkey),
        }
    }
    pub async fn create(&self, room: &str, keypackage_digest: String) -> Result<GroupKey> {
        let client = self.context.client()?;
        let access = self.context.access().await?;
        let scope = self.scope(room);
        let author = self.author();
        let intent = GroupIntent::sign(
            &scope,
            &author,
            &self.context.device,
            uuid::Uuid::new_v4().to_string(),
            0,
            GroupAction::Create { keypackage_digest },
        )
        .map_err(metadata_error)?;
        let unverified = match client
            .create_group(
                &crate::ingress_runtime::borrowed(&access),
                &scope,
                &author,
                &intent.to_bytes().map_err(metadata_error)?,
            )
            .await
        {
            Ok(unverified) => unverified,
            Err(metadata::MetadataError::Conflict) => {
                // A previous attempt may have created the room before its local
                // state was written. Adopt only if this account is the active owner.
                let state = self.ensure_owner_state(room).await?;
                return state.key.ok_or_else(|| GleanItError::IntegrityViolation {
                    detail: "group key pin missing after create retry".into(),
                });
            }
            Err(error) => return Err(metadata_error(error)),
        };
        let read = self.context.read(&scope, &author);
        let key = client
            .group_key(&crate::ingress_runtime::borrowed(&access), &read)
            .await
            .map_err(metadata_error)?;
        let _auth = unverified.verify(&scope, &key).map_err(metadata_error)?;
        self.state.set(RoomSyncState {
            room: room.to_owned(),
            log_head_seq: 0,
            log_head: "00".repeat(32),
            authorization_ref: 1,
            start_seq: 0,
            start_head: "00".repeat(32),
            key: Some(key.clone()),
        })?;
        Ok(key)
    }
    pub async fn ensure_state(&self, room: &str) -> Result<RoomSyncState> {
        if let Some(state) = self.state.get(room)? {
            return Ok(state);
        }
        // A joined room discovers its active interval from the service.
        let client = self.context.client()?;
        let access = self.context.access().await?;
        let scope = self.scope(room);
        let author = self.author();
        let read = self.context.read(&scope, &author);
        let key = client
            .group_key(&crate::ingress_runtime::borrowed(&access), &read)
            .await
            .map_err(metadata_error)?;
        let members = client
            .group_members(&crate::ingress_runtime::borrowed(&access), &read, None)
            .await
            .map_err(metadata_error)?;
        let me = members
            .entries
            .iter()
            .find(|m| m.agent == self.context.agent.to_string() && m.active)
            .ok_or_else(|| GleanItError::PermissionDenied {
                detail: "group membership required".into(),
            })?;
        let state = RoomSyncState {
            room: room.to_owned(),
            log_head_seq: me.joined_seq.saturating_sub(1),
            log_head: "00".repeat(32),
            authorization_ref: me.authorization_ref,
            start_seq: me.joined_seq.saturating_sub(1),
            start_head: "00".repeat(32),
            key: Some(key),
        };
        self.state.set(state.clone())?;
        Ok(state)
    }
    /// A create retry may only adopt an existing room when this Agent is its
    /// active owner. A plain member must never gain owner state by retrying create.
    async fn ensure_owner_state(&self, room: &str) -> Result<RoomSyncState> {
        let client = self.context.client()?;
        let access = self.context.access().await?;
        let scope = self.scope(room);
        let author = self.author();
        let read = self.context.read(&scope, &author);
        let mut after: Option<String> = None;
        let mut owner = false;
        let mut active = 0usize;
        loop {
            let members = client
                .group_members(
                    &crate::ingress_runtime::borrowed(&access),
                    &read,
                    after.as_deref(),
                )
                .await
                .map_err(metadata_error)?;
            for member in &members.entries {
                if member.active {
                    active += 1;
                }
                if member.agent == self.context.agent.to_string()
                    && member.active
                    && matches!(member.role, metadata::groups::GroupRole::Owner)
                {
                    owner = true;
                }
            }
            match members.next {
                Some(next) => after = Some(next),
                None => break,
            }
        }
        if !owner {
            return Err(GleanItError::PermissionDenied {
                detail: "group owner required to adopt existing room".into(),
            });
        }
        if active > 1 {
            return Err(GleanItError::DeliveryRefused {
                detail: "existing room already has other members; local MLS state is lost".into(),
            });
        }
        self.ensure_state(room).await
    }

    pub async fn submit_intent(
        &self,
        room: &str,
        action: GroupAction,
        authorization_ref: u64,
    ) -> Result<GroupAuthorization> {
        let state = self.ensure_state(room).await?;
        let key = state.key.ok_or_else(|| GleanItError::IntegrityViolation {
            detail: "group key pin missing".into(),
        })?;
        let client = self.context.client()?;
        let access = self.context.access().await?;
        let scope = self.scope(room);
        let author = self.author();
        let intent = GroupIntent::sign(
            &scope,
            &author,
            &self.context.device,
            uuid::Uuid::new_v4().to_string(),
            authorization_ref,
            action,
        )
        .map_err(metadata_error)?;
        client
            .submit_group_intent(
                &crate::ingress_runtime::borrowed(&access),
                &scope,
                &author,
                &key,
                &intent.to_bytes().map_err(metadata_error)?,
            )
            .await
            .map_err(metadata_error)
    }
    pub async fn authorize_target(
        &self,
        room: &str,
        target: GroupTarget,
        as_steward: bool,
    ) -> Result<GroupAuthorization> {
        let state = self.ensure_state(room).await?;
        let grant = InviteGrant::from_target(&target);
        let authorization = self
            .submit_intent(
                room,
                GroupAction::Invite {
                    target,
                    role: if as_steward {
                        metadata::groups::InviteRole::Steward
                    } else {
                        metadata::groups::InviteRole::Member
                    },
                    expires_at: now_ms() + 600_000,
                },
                state.authorization_ref,
            )
            .await?;
        // Only the signed invite target key may pull this room's Welcome. The grant
        // is rebuilt from the intent log on every sync, so it survives a restart.
        if let Some(grant) = grant
            && let Ok(mut view) = self.context.view.write()
        {
            view.rooms
                .entry(room.to_owned())
                .or_insert_with(|| RoomAuthorization {
                    authority: self.authority,
                    ..Default::default()
                })
                .invites
                .insert(authorization.intent.operation_id.clone(), grant);
        }
        Ok(authorization)
    }
    pub async fn activate(
        &self,
        room: &str,
        invite_id: String,
        admission_seq: u64,
    ) -> Result<GroupAuthorization> {
        self.submit_intent(
            room,
            GroupAction::Activate {
                invite_id,
                admission_seq,
            },
            0,
        )
        .await
    }
    /// Public group key for an invited device that is not yet a member. The key
    /// verifies the inviter's admission receipt before any local state changes.
    pub async fn invitation_key(&self, room: &str, invite_id: &str) -> Result<GroupKey> {
        let client = self.context.client()?;
        let access = self.context.access().await?;
        let scope = self.scope(room);
        let author = self.author();
        let read = self.context.read(&scope, &author);
        client
            .group_invitation_key(&crate::ingress_runtime::borrowed(&access), &read, invite_id)
            .await
            .map_err(metadata_error)
    }
    /// Seed the accepted chain exactly at the acknowledged admission. The head comes
    /// from the admission receipt carried in the join handoff, never inferred.
    pub async fn activate_seed(
        &self,
        room: &str,
        invite_id: String,
        admission_seq: u64,
        admission_head: GroupLogHead,
        key: GroupKey,
    ) -> Result<GroupAuthorization> {
        let client = self.context.client()?;
        let access = self.context.access().await?;
        let scope = self.scope(room);
        let author = self.author();
        let intent = GroupIntent::sign(
            &scope,
            &author,
            &self.context.device,
            uuid::Uuid::new_v4().to_string(),
            0,
            GroupAction::Activate {
                invite_id,
                admission_seq,
            },
        )
        .map_err(metadata_error)?;
        let auth = client
            .submit_group_intent(
                &crate::ingress_runtime::borrowed(&access),
                &scope,
                &author,
                &key,
                &intent.to_bytes().map_err(metadata_error)?,
            )
            .await
            .map_err(metadata_error)?;
        self.state.set(RoomSyncState {
            room: room.to_owned(),
            log_head_seq: admission_seq,
            log_head: admission_head.head.clone(),
            authorization_ref: auth.version,
            start_seq: admission_seq,
            start_head: admission_head.head,
            key: Some(key),
        })?;
        Ok(auth)
    }

    pub async fn submit_original(
        &self,
        plan: &GroupPlan,
        operation_id: &str,
        original: &GroupOriginal,
        intent_id: Option<&str>,
    ) -> Result<GroupReceipt> {
        let client = self.context.client()?;
        let access = self.context.access().await?;
        let candidate = GroupCandidate::sign(
            &plan.scope,
            &plan.author,
            &self.context.device,
            GroupCandidateInput {
                operation_id: operation_id.to_owned(),
                observed_log_head: plan.after.clone(),
                claimed_base_epoch: original.claimed_base_epoch,
                original_digest: original.digest()?,
                authorization_ref: metadata::groups::GroupAuthorizationRef {
                    version: plan.authorization_ref,
                    intent_id: intent_id.map(str::to_owned),
                },
            },
        )
        .map_err(metadata_error)?;
        // Persist the exact original BEFORE publishing its digest: a crash after
        // the cloud accepts the candidate must still leave a local provider.
        self.context.material.put_original(
            &plan.room,
            operation_id,
            &serde_json::to_vec(original).map_err(|e| GleanItError::SerializationError {
                detail: e.to_string(),
            })?,
        )?;
        let receipt = client
            .submit_group_candidate(
                &crate::ingress_runtime::borrowed(&access),
                &plan.scope,
                &plan.author,
                &plan.key,
                &candidate.to_bytes().map_err(metadata_error)?,
            )
            .await
            .map_err(metadata_error)?;
        if let Ok(mut view) = self.context.view.write() {
            let room_view =
                view.rooms
                    .entry(plan.room.clone())
                    .or_insert_with(|| RoomAuthorization {
                        authority: plan.scope.authority_digest,
                        ..Default::default()
                    });
            room_view
                .candidates
                .insert(operation_id.to_owned(), (receipt.seq, self.context.agent));
        }
        Ok(receipt)
    }
    /// History is read from already verified, locally durable originals. Peer
    /// transport is only used by the Account actor's scheduled sync.
    pub fn local_history(
        &self,
        room: &str,
        after: u64,
        limit: u32,
    ) -> Result<Vec<LocalHistoryRow>> {
        let entries = {
            let view = self
                .context
                .view
                .read()
                .map_err(|_| GleanItError::StorageError {
                    detail: "group view lock".into(),
                })?;
            let Some(room_view) = view.rooms.get(room) else {
                return Ok(Vec::new());
            };
            let mut entries: Vec<(String, u64)> = room_view
                .candidates
                .iter()
                .map(|(op, (seq, _))| (op.clone(), *seq))
                .filter(|(_, seq)| *seq > after)
                .collect();
            entries.sort_by_key(|(_, seq)| *seq);
            entries.truncate(limit.clamp(1, 500) as usize);
            entries
        };
        let mut rows = Vec::new();
        for (operation_id, seq) in entries {
            let Some(bytes) = self.context.material.original(room, &operation_id)? else {
                continue;
            };
            let original: GroupOriginal = match serde_json::from_slice(&bytes) {
                Ok(value) => value,
                Err(_) => continue,
            };
            let ciphertext = match crate::group::base64_decode(&original.ciphertext_b64) {
                Ok(value) => value,
                Err(_) => continue,
            };
            rows.push(LocalHistoryRow {
                seq,
                kind: original.kind,
                author_device: original.author_device,
                epoch: original.claimed_base_epoch,
                ciphertext,
            });
        }
        Ok(rows)
    }

    fn install_view(&self, room: &str, room_view: RoomAuthorization) {
        if let Ok(mut view) = self.context.view.write() {
            let entry = view
                .rooms
                .entry(room.to_owned())
                .or_insert_with(|| RoomAuthorization {
                    authority: room_view.authority,
                    ..Default::default()
                });
            entry.authority = room_view.authority;
            entry.agents = room_view.agents;
            entry.devices = room_view.devices;
            entry.candidates.extend(room_view.candidates);
            entry.invites.extend(room_view.invites);
        }
    }
    pub async fn fetch(&self, plan: &GroupPlan) -> Result<GroupPrepared> {
        let client = self.context.client()?;
        let access = self.context.access().await?;
        let borrowed = crate::ingress_runtime::borrowed(&access);
        let read = self.context.read(&plan.scope, &plan.author);
        let (authors, device_states, invites) =
            self.authors(&client, &borrowed, &read, &plan.key).await?;
        let mut room_view = RoomAuthorization {
            authority: plan.scope.authority_digest,
            invites,
            ..Default::default()
        };
        let mut member_cursor: Option<String> = None;
        loop {
            let page = client
                .group_members(&borrowed, &read, member_cursor.as_deref())
                .await
                .map_err(metadata_error)?;
            for member in &page.entries {
                if let (true, Ok(agent)) = (member.active, member.agent.parse::<AgentId>()) {
                    room_view.agents.insert(
                        agent,
                        AgentInterval {
                            joined: member.joined_seq,
                            ended: member.ended_seq,
                            active: true,
                        },
                    );
                }
            }
            match page.next {
                Some(next) => member_cursor = Some(next),
                None => break,
            }
        }
        for author in &authors {
            if !device_states
                .get(&(author.agent.clone(), author.device.clone()))
                .copied()
                .unwrap_or(false)
            {
                continue;
            }
            if let (Ok(key), Ok(agent), Ok(device)) = (
                hex_decode_fixed::<32>("group author key", &author.key),
                author.agent.parse::<AgentId>(),
                author.device.parse::<DeviceId>(),
            ) {
                room_view.devices.insert(key, (agent, device));
            }
        }
        let mut after = plan.after.clone();
        let mut commits = Vec::new();
        let mut guard = 0u32;
        loop {
            guard += 1;
            if guard > 256 {
                return Err(GleanItError::StorageError {
                    detail: "group candidate page limit".into(),
                });
            }
            let page: GroupCandidates = match client
                .group_candidates(
                    &borrowed,
                    &read,
                    &plan.key,
                    &after,
                    plan.authorization_ref,
                    &authors,
                )
                .await
            {
                Ok(page) => page,
                Err(e) => {
                    return Err(metadata_error(e));
                }
            };
            if page.entries.is_empty() {
                self.install_view(&plan.room, room_view.clone());
                return Ok(GroupPrepared {
                    room: plan.room.clone(),
                    commits,
                    head: after,
                    after_seq: plan.after.seq,
                    waiting: None,
                });
            }
            for receipt in &page.entries {
                if let Ok(agent) = receipt.candidate.author_agent.parse::<AgentId>() {
                    room_view
                        .candidates
                        .insert(receipt.candidate.operation_id.clone(), (receipt.seq, agent));
                }
                let original = match self
                    .original_for(&plan.room, &plan.scope, receipt, &authors)
                    .await
                {
                    Ok(original) => original,
                    Err(_) => {
                        self.install_view(&plan.room, room_view.clone());
                        return Ok(GroupPrepared {
                            room: plan.room.clone(),
                            commits,
                            head: after,
                            after_seq: plan.after.seq,
                            waiting: Some(receipt.seq),
                        });
                    }
                };
                let author = authors
                    .iter()
                    .find(|a| {
                        a.agent == receipt.candidate.author_agent
                            && a.device == receipt.candidate.author_device
                    })
                    .ok_or_else(|| GleanItError::IntegrityViolation {
                        detail: "group author authorization missing".into(),
                    })?;
                let commit = decode_original(&plan.room, &plan.scope, receipt, &original, author)?;
                commits.push(commit);
                after = receipt.log_head();
            }
            if after.seq >= page.through {
                self.install_view(&plan.room, room_view.clone());
                return Ok(GroupPrepared {
                    room: plan.room.clone(),
                    commits,
                    head: after,
                    after_seq: plan.after.seq,
                    waiting: None,
                });
            }
        }
    }
    async fn authors(
        &self,
        client: &MetadataClient,
        access: &metadata::AccountAccess<'_>,
        read: &GroupRead<'_>,
        key: &GroupKey,
    ) -> Result<(
        Vec<GroupAuthor>,
        BTreeMap<(String, String), bool>,
        BTreeMap<String, InviteGrant>,
    )> {
        let mut after = 0u64;
        let mut authors = Vec::new();
        let mut devices: BTreeMap<(String, String), bool> = BTreeMap::new();
        let mut invites: BTreeMap<String, InviteGrant> = BTreeMap::new();
        loop {
            let page = client
                .group_intents(access, read, key, after)
                .await
                .map_err(metadata_error)?;
            for auth in &page.entries {
                let actor = (
                    auth.intent.author_agent.clone(),
                    auth.intent.author_device.clone(),
                );
                devices.insert(actor, true);
                match &auth.intent.action {
                    GroupAction::Invite { target, .. } => {
                        if let Some(grant) = InviteGrant::from_target(target) {
                            invites.insert(auth.intent.operation_id.clone(), grant);
                        }
                    }
                    GroupAction::RevokeDevice { target_device } => {
                        devices.insert(
                            (auth.intent.author_agent.clone(), target_device.clone()),
                            false,
                        );
                    }
                    GroupAction::RemoveAgent { target_agent }
                    | GroupAction::RevokeSteward { target_agent } => {
                        for ((agent, _), active) in devices.iter_mut() {
                            if agent == target_agent {
                                *active = false;
                            }
                        }
                    }
                    GroupAction::Leave => {
                        for ((agent, _), active) in devices.iter_mut() {
                            if agent == &auth.intent.author_agent {
                                *active = false;
                            }
                        }
                    }
                    _ => {}
                }
                authors.push(GroupAuthor {
                    owner: auth.actor.owner.clone(),
                    root: auth.actor.root.clone(),
                    agent: auth.intent.author_agent.clone(),
                    device: auth.intent.author_device.clone(),
                    key: auth.actor.key.clone(),
                });
            }
            if page.next <= after {
                break;
            }
            after = page.next;
        }
        authors.sort_by(|a, b| {
            (a.agent.as_str(), a.device.as_str()).cmp(&(b.agent.as_str(), b.device.as_str()))
        });
        authors.dedup();
        Ok((authors, devices, invites))
    }
    async fn original_for(
        &self,
        room: &str,
        scope: &GroupScope,
        receipt: &GroupReceipt,
        authors: &[GroupAuthor],
    ) -> Result<Vec<u8>> {
        if let Some(local) = self
            .context
            .material
            .original(room, &receipt.candidate.operation_id)?
            && sha256_hex(&local) == receipt.candidate.original_digest
        {
            return Ok(local);
        }
        let author = authors
            .iter()
            .find(|a| {
                a.agent == receipt.candidate.author_agent
                    && a.device == receipt.candidate.author_device
            })
            .ok_or_else(|| GleanItError::IntegrityViolation {
                detail: "group author authorization missing".into(),
            })?;
        let key = hex_decode_fixed::<32>("group author key", &author.key)?;
        let id = gleanit_fabric::EndpointId::from_bytes(&key).map_err(|_| {
            GleanItError::IntegrityViolation {
                detail: "group author endpoint".into(),
            }
        })?;
        let client = self.context.client()?;
        let access = self.context.access().await?;
        // Presence is a member-wide read; the proof must be the caller's own device,
        // not the peer author whose material we are looking for.
        let self_author = self.author();
        let read = self.context.read(scope, &self_author);
        let presences = client
            .group_presence(&crate::ingress_runtime::borrowed(&access), &read)
            .await
            .map_err(metadata_error)?;
        let requested = GroupPeerRequest {
            scope: GroupPeerScope {
                authority: scope.authority_digest,
                room: room.to_owned(),
                requester_agent: self.context.agent,
                requester_device: self.context.device.device_id(),
            },
            part: GroupPeerPart::Original {
                operation_id: receipt.candidate.operation_id.clone(),
                original_digest: receipt.candidate.original_digest.clone(),
            },
        };
        for presence in presences.entries {
            if presence.agent != receipt.candidate.author_agent
                || presence.device != receipt.candidate.author_device
            {
                continue;
            }
            if presence.verify(scope, author).is_err() {
                continue;
            }
            let addrs: Vec<std::net::SocketAddr> = presence
                .candidates
                .iter()
                .filter_map(|candidate| candidate.parse().ok())
                .collect();
            if let Ok(mut cache) = self.context.addresses.lock() {
                cache.insert(
                    (presence.agent.clone(), presence.device.clone()),
                    addrs.clone(),
                );
            }
            let mut addr = EndpointAddr::new(id);
            for socket in addrs {
                addr = addr.with_ip_addr(socket);
            }
            let mut channel = match self.context.node.node.open_group(addr).await {
                Ok(channel) => channel,
                Err(_) => {
                    continue;
                }
            };
            let bytes = match channel.request(requested.clone()).await {
                Ok(GroupPeerReply::Original { bytes }) => bytes,
                Ok(_) => {
                    continue;
                }
                Err(_) => {
                    continue;
                }
            };
            if sha256_hex(&bytes) == receipt.candidate.original_digest {
                let _ = self.context.material.put_original(
                    room,
                    &receipt.candidate.operation_id,
                    &bytes,
                );
                return Ok(bytes);
            }
        }
        // The author may have just left, so the service already hides its presence.
        // Use the last verified address for the leave proposal it authored.
        let cached = self.context.addresses.lock().ok().and_then(|cache| {
            cache
                .get(&(
                    receipt.candidate.author_agent.clone(),
                    receipt.candidate.author_device.clone(),
                ))
                .cloned()
        });
        if let Some(addrs) = cached {
            let mut addr = EndpointAddr::new(id);
            for socket in addrs {
                addr = addr.with_ip_addr(socket);
            }
            if let Ok(mut channel) = self.context.node.node.open_group(addr).await
                && let Ok(GroupPeerReply::Original { bytes }) = channel.request(requested).await
                && sha256_hex(&bytes) == receipt.candidate.original_digest
            {
                let _ = self.context.material.put_original(
                    room,
                    &receipt.candidate.operation_id,
                    &bytes,
                );
                return Ok(bytes);
            }
        }
        Err(GleanItError::StorageError {
            detail: "group original unavailable".into(),
        })
    }
    pub async fn presence(
        &self,
        room: &str,
    ) -> Result<Vec<(String, String, Vec<std::net::SocketAddr>)>> {
        let state = self.ensure_state(room).await?;
        let key = state.key.ok_or_else(|| GleanItError::IntegrityViolation {
            detail: "group key pin missing".into(),
        })?;
        let client = self.context.client()?;
        let access = self.context.access().await?;
        let scope = self.scope(room);
        let author = self.author();
        let read = self.context.read(&scope, &author);
        let (authors, _device_states, _invites) = self
            .authors(
                &client,
                &crate::ingress_runtime::borrowed(&access),
                &read,
                &key,
            )
            .await?;
        let presences = client
            .group_presence(&crate::ingress_runtime::borrowed(&access), &read)
            .await
            .map_err(metadata_error)?;
        let mut out = Vec::new();
        for p in presences.entries {
            let Some(author) = authors
                .iter()
                .find(|a| a.agent == p.agent && a.device == p.device)
            else {
                continue;
            };
            if p.verify(&scope, author).is_err() {
                continue;
            }
            let addrs = p.candidates.iter().filter_map(|c| c.parse().ok()).collect();
            out.push((p.agent, p.device, addrs));
        }
        Ok(out)
    }
    /// Pull the winning Join material (signed receipt, Welcome, ratchet tree) from
    /// the inviter over a one-shot limited DirectIp dial. The joiner is not yet a
    /// member, so no presence read or room authorization exists here; only the
    /// signed invite target key and the handoff's own candidates are used.
    pub async fn fetch_join(
        &self,
        room: &str,
        invite_id: &str,
        candidate_digest: &str,
        keypackage_digest: &str,
        inviter_key: [u8; 32],
        inviter_candidates: &[SocketAddr],
    ) -> Result<GroupPeerReply> {
        let id = gleanit_fabric::EndpointId::from_bytes(&inviter_key).map_err(|_| {
            GleanItError::IntegrityViolation {
                detail: "join inviter endpoint".into(),
            }
        })?;
        let request = GroupPeerRequest {
            scope: GroupPeerScope {
                authority: self.authority,
                room: room.to_owned(),
                requester_agent: self.context.agent,
                requester_device: self.context.device.device_id(),
            },
            part: GroupPeerPart::Join {
                invite_id: invite_id.to_owned(),
                candidate_digest: candidate_digest.to_owned(),
                keypackage_digest: keypackage_digest.to_owned(),
            },
        };
        let node = &self.context.node.node;
        node.permit_group_peer(inviter_key).map_err(peer_error)?;
        for socket in inviter_candidates {
            let addr = EndpointAddr::new(id).with_ip_addr(*socket);
            let Ok(mut channel) = node.open_group_permitted(addr).await else {
                continue;
            };
            match channel.request(request.clone()).await {
                Ok(reply @ GroupPeerReply::Join { .. }) => return Ok(reply),
                Ok(_) => break,
                Err(_) => continue,
            }
        }
        // The permit never outlives this single join attempt.
        let _ = node.revoke_group_peer_permit(&inviter_key);
        Err(GleanItError::StorageError {
            detail: "group join material unavailable".into(),
        })
    }
    pub async fn publish_presence(&self, room: &str, candidates: Vec<String>) -> Result<()> {
        let state = self.ensure_state(room).await?;
        let _ = state;
        let client = self.context.client()?;
        let access = self.context.access().await?;
        let scope = self.scope(room);
        let author = self.author();
        let presence = GroupPresence::sign(
            &scope,
            &author,
            &self.context.device,
            metadata::groups::GroupPresenceInput {
                issued_at: now_ms(),
                nonce: uuid::Uuid::new_v4().to_string(),
            },
            candidates,
        )
        .map_err(metadata_error)?;
        client
            .submit_group_presence(
                &crate::ingress_runtime::borrowed(&access),
                &scope,
                &author,
                &presence.to_bytes().map_err(metadata_error)?,
            )
            .await
            .map_err(metadata_error)?;
        Ok(())
    }
    pub fn history_plan(&self, room: &str, state: &RoomSyncState) -> Result<GroupPlan> {
        let key = state
            .key
            .clone()
            .ok_or_else(|| GleanItError::IntegrityViolation {
                detail: "group key pin missing".into(),
            })?;
        Ok(GroupPlan {
            room: room.to_owned(),
            after: GroupLogHead {
                seq: state.start_seq,
                head: state.start_head.clone(),
            },
            authorization_ref: state.authorization_ref,
            key,
            scope: self.scope(room),
            author: self.author(),
        })
    }
    pub fn plan(&self, room: &str, state: &RoomSyncState) -> Result<GroupPlan> {
        let key = state
            .key
            .clone()
            .ok_or_else(|| GleanItError::IntegrityViolation {
                detail: "group key pin missing".into(),
            })?;
        Ok(GroupPlan {
            room: room.to_owned(),
            after: GroupLogHead {
                seq: state.log_head_seq,
                head: state.log_head.clone(),
            },
            authorization_ref: state.authorization_ref,
            key,
            scope: self.scope(room),
            author: self.author(),
        })
    }
    pub async fn apply_prepared(&self, prepared: &GroupPrepared) -> Result<()> {
        if let Some(last) = prepared.commits.last() {
            let mut state =
                self.state
                    .get(&prepared.room)?
                    .ok_or_else(|| GleanItError::StorageError {
                        detail: "group sync state missing".into(),
                    })?;
            state.log_head_seq = last.seq;
            state.log_head = last.log_head.head.clone();
            self.state.set(state)?;
        }
        Ok(())
    }
}

fn decode_original(
    room: &str,
    scope: &GroupScope,
    receipt: &GroupReceipt,
    bytes: &[u8],
    author: &GroupAuthor,
) -> Result<GroupWireCommit> {
    let original: GroupOriginal =
        serde_json::from_slice(bytes).map_err(|e| GleanItError::SerializationError {
            detail: format!("group original: {e}"),
        })?;
    if sha256_hex(bytes) != receipt.candidate.original_digest {
        return Err(GleanItError::IntegrityViolation {
            detail: "group original digest mismatch".into(),
        });
    }
    original.verify(scope.authority_digest, author)?;
    if original.room != room
        || original.operation_id != receipt.candidate.operation_id
        || original.author_agent != receipt.candidate.author_agent
        || original.author_device != receipt.candidate.author_device
        || original.claimed_base_epoch != receipt.candidate.claimed_base_epoch
    {
        return Err(GleanItError::IntegrityViolation {
            detail: "group original binding mismatch".into(),
        });
    }
    let ciphertext = crate::group::base64_decode(&original.ciphertext_b64)?;
    Ok(GroupWireCommit {
        seq: receipt.seq,
        epoch: original.claimed_base_epoch,
        parent_seq: original.parent_seq,
        sender_agent_id: original.author_agent,
        sender_device_id: original.author_device,
        mentions: serde_json::to_value(&original.mentions).map_err(|e| {
            GleanItError::SerializationError {
                detail: e.to_string(),
            }
        })?,
        ciphertext,
        kind: original.kind,
        author_kind: original.author_kind,
        log_head: receipt.log_head(),
        original: bytes.to_vec(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn device() -> Result<DeviceIdentity> {
        DeviceIdentity::generate(DeviceId::new_v4()).map_err(|e| storage_error("test device", e))
    }

    fn author(device: &DeviceIdentity) -> GroupAuthor {
        let record = device.public_record();
        GroupAuthor {
            owner: hex_encode(&[2; 32]),
            root: hex_encode(&[3; 32]),
            agent: "22222222-2222-4222-8222-222222222222".into(),
            device: record.device_id.to_string(),
            key: hex_encode(&record.ed25519_pubkey),
        }
    }

    #[test]
    fn original_signature_and_digest_bind_the_exact_ciphertext() -> Result<()> {
        let device = device()?;
        let author = author(&device);
        let agent: AgentId = author
            .agent
            .parse()
            .map_err(|_| storage_error("agent", "invalid"))?;
        let original = GroupOriginal::sign(
            "11111111-1111-4111-8111-111111111111",
            [7; 32],
            &device,
            agent,
            "33333333-3333-4333-8333-333333333333".into(),
            4,
            2,
            "message",
            "human",
            &[],
            b"ciphertext",
        )?;
        original.verify([7; 32], &author)?;
        let digest = original.digest()?;
        assert_eq!(
            digest,
            sha256_hex(
                &serde_json::to_vec(&original).map_err(|e| { storage_error("original", e) })?
            )
        );
        let mut changed = original.clone();
        changed.ciphertext_b64 = crate::group::base64_encode(b"different");
        if changed.verify([7; 32], &author).is_ok() {
            return Err(storage_error("original", "tampered signature accepted"));
        }
        if changed.digest()? == digest {
            return Err(storage_error("original", "digest did not change"));
        }
        Ok(())
    }

    #[test]
    fn view_only_authorizes_active_agents_inside_their_history_interval() {
        let mut view = GroupAuthorizationView::default();
        let key = [9u8; 32];
        let agent = AgentId::new_v4();
        let device = DeviceId::new_v4();
        let mut room = RoomAuthorization {
            authority: [7; 32],
            ..Default::default()
        };
        room.agents.insert(
            agent,
            AgentInterval {
                joined: 3,
                ended: Some(5),
                active: true,
            },
        );
        room.devices.insert(key, (agent, device));
        room.candidates.insert("op".into(), (4, agent));
        view.rooms.insert("room".into(), room);
        assert!(view.device(&key).is_some());
        assert!(view.can_read("room", agent, 4));
        assert!(!view.can_read("room", agent, 2));
        assert!(!view.can_read("room", agent, 6));
        // An inactive agent is rejected even if a device key remains cached.
        if let Some(room) = view.rooms.get_mut("room")
            && let Some(interval) = room.agents.get_mut(&agent)
        {
            interval.active = false;
        }
        assert!(view.device(&key).is_none());
        assert!(!view.can_read("room", agent, 4));
    }

    #[test]
    fn material_store_roundtrips_exact_bytes_and_reports_missing() -> Result<()> {
        let home =
            std::env::temp_dir().join(format!("gleanit-group-material-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&home).map_err(|e| storage_error("tmp", e))?;
        let store = GroupMaterialStore::new(&home);
        store.put_original("room", "op", b"exact")?;
        assert_eq!(store.original("room", "op")?, Some(b"exact".to_vec()));
        assert_eq!(store.original("room", "absent")?, None);
        store.put_keypackage("room", "invite", b"kp")?;
        assert_eq!(store.keypackage("room", "invite")?, Some(b"kp".to_vec()));
        store.put_join("room", "invite", b"welcome")?;
        assert_eq!(store.join("room", "invite")?, Some(b"welcome".to_vec()));
        let _ = std::fs::remove_dir_all(&home);
        Ok(())
    }
}
