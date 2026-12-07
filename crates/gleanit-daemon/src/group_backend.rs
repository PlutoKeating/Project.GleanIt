//! Group metadata/peer backend. Cloud stores only signed authorization, candidate
//! ordering and digests; members exchange exact originals over authorized DirectIp.
//! This module owns no MLS state and never holds the daemon state lock during I/O.

use crate::{account_session::AccountSession, fabric::RegistryDirect};
use gleanit_crypto::{DeviceIdentity, hex_decode_fixed, hex_encode, verify_ed25519_signature};
use gleanit_fabric::{
    EndpointAddr,
    group_peer::{GroupPeerPart, GroupPeerReply, GroupPeerRequest, GroupPeerScope},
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
use gleanit_types::{AgentId, GleanItError, Result};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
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
        crate::daemon::write_private_file(&self.original_path(room, operation_id), bytes)
    }
    pub fn original(&self, room: &str, operation_id: &str) -> Result<Option<Vec<u8>>> {
        read_optional(&self.original_path(room, operation_id))
    }
    pub fn put_keypackage(&self, room: &str, operation_id: &str, bytes: &[u8]) -> Result<()> {
        crate::daemon::write_private_file(&self.keypackage_path(room, operation_id), bytes)
    }
    pub fn keypackage(&self, room: &str, operation_id: &str) -> Result<Option<Vec<u8>>> {
        read_optional(&self.keypackage_path(room, operation_id))
    }
    pub fn put_join(&self, room: &str, invite_id: &str, bytes: &[u8]) -> Result<()> {
        crate::daemon::write_private_file(&self.join_path(room, invite_id), bytes)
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
        let unverified = client
            .create_group(
                &crate::ingress_runtime::borrowed(&access),
                &scope,
                &author,
                &intent.to_bytes().map_err(metadata_error)?,
            )
            .await
            .map_err(metadata_error)?;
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
    ) -> Result<GroupAuthorization> {
        let state = self.ensure_state(room).await?;
        self.submit_intent(
            room,
            GroupAction::Invite {
                target,
                role: metadata::groups::InviteRole::Member,
                expires_at: now_ms() + 600_000,
            },
            state.authorization_ref,
        )
        .await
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
    /// Seed the accepted chain exactly at the acknowledged admission. The head comes
    /// from the admission receipt carried in the Welcome handoff, never inferred.
    pub async fn activate_seed(
        &self,
        room: &str,
        invite_id: String,
        admission_seq: u64,
        admission_head: GroupLogHead,
    ) -> Result<GroupAuthorization> {
        let auth = self.activate(room, invite_id, admission_seq).await?;
        let client = self.context.client()?;
        let access = self.context.access().await?;
        let scope = self.scope(room);
        let author = self.author();
        let read = self.context.read(&scope, &author);
        let key = client
            .group_key(&crate::ingress_runtime::borrowed(&access), &read)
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
        self.context.material.put_original(
            &plan.room,
            operation_id,
            &serde_json::to_vec(original).map_err(|e| GleanItError::SerializationError {
                detail: e.to_string(),
            })?,
        )?;
        Ok(receipt)
    }
    pub async fn fetch(&self, plan: &GroupPlan) -> Result<GroupPrepared> {
        let client = self.context.client()?;
        let access = self.context.access().await?;
        let borrowed = crate::ingress_runtime::borrowed(&access);
        let read = self.context.read(&plan.scope, &plan.author);
        let authors = self.authors(&client, &borrowed, &read, &plan.key).await?;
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
            let page: GroupCandidates = client
                .group_candidates(
                    &borrowed,
                    &read,
                    &plan.key,
                    &after,
                    plan.authorization_ref,
                    &authors,
                )
                .await
                .map_err(metadata_error)?;
            if page.entries.is_empty() {
                return Ok(GroupPrepared {
                    room: plan.room.clone(),
                    commits,
                    head: after,
                    after_seq: plan.after.seq,
                });
            }
            for receipt in &page.entries {
                let original = self
                    .original_for(&plan.room, &plan.scope, receipt, &authors)
                    .await?;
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
                return Ok(GroupPrepared {
                    room: plan.room.clone(),
                    commits,
                    head: after,
                    after_seq: plan.after.seq,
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
    ) -> Result<Vec<GroupAuthor>> {
        let mut after = 0u64;
        let mut authors = Vec::new();
        loop {
            let page = client
                .group_intents(access, read, key, after)
                .await
                .map_err(metadata_error)?;
            for auth in &page.entries {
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
        Ok(authors)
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
        let read = self.context.read(scope, author);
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
            let mut addr = EndpointAddr::new(id);
            for candidate in &presence.candidates {
                if let Ok(socket) = candidate.parse::<std::net::SocketAddr>() {
                    addr = addr.with_ip_addr(socket);
                }
            }
            let Ok(mut channel) = self.context.node.node.open_group(addr).await else {
                continue;
            };
            let Ok(GroupPeerReply::Original { bytes }) = channel.request(requested.clone()).await
            else {
                continue;
            };
            if sha256_hex(&bytes) == receipt.candidate.original_digest {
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
        let authors = self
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
