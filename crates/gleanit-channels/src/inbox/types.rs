use std::{collections::BTreeMap, fmt};

use gleanit_crypto::{DeviceIdentity, hex_encode};
use rand_core::{OsRng, RngCore};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use sha2::{Digest, Sha256};

pub const MAX_BATCH_EVENTS: usize = 128;
pub const MAX_BODY_BYTES: usize = 256 * 1024;
pub const MAX_STATE_BYTES: usize = 8 * 1024 * 1024;
pub const MAX_PAGE_BYTES: usize = 8 * 1024 * 1024;
pub(super) const MAX_OBJECT_BYTES: usize = 2 * 1024 * 1024;
pub const MAX_CHECKPOINT_BYTES: usize = 32 * 1024 * 1024;
pub const MAX_PROOF_DEPTH: usize = 32;
pub const MAX_CHECKPOINTS: usize = 4096;
pub(super) const SAFE_INTEGER: u64 = 9_007_199_254_740_991;

/// Errors deliberately omit SQLite, serde, paths, identities and payload diagnostics.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InboxError {
    Storage,
    Busy,
    Invalid,
    BindingMismatch,
    Conflict,
    Limit,
    Integrity,
    Missing,
    Unauthorized,
    Retired,
    StaleRun,
    NeedsCheckpoint,
}
impl fmt::Display for InboxError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "inbox: {self:?}")
    }
}
impl std::error::Error for InboxError {}
impl From<rusqlite::Error> for InboxError {
    fn from(_: rusqlite::Error) -> Self {
        Self::Storage
    }
}
pub type InboxResult<T> = Result<T, InboxError>;

macro_rules! redacted {
    ($($ty:ty),+ $(,)?) => { $(impl std::fmt::Debug for $ty {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str(concat!(stringify!($ty), "([REDACTED])"))
        }
    })+ };
}
pub(super) use redacted;

/// All four fields come from the caller's pinned account/Agent/source, never from an import.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Binding {
    pub authority: String,
    pub owner: String,
    pub agent_id: String,
    pub source_id: String,
}

/// Generate once and persist in the caller's source configuration. Not a platform identifier.
pub fn new_source_id() -> InboxResult<String> {
    random_hex()
}
pub(super) fn random_hex() -> InboxResult<String> {
    let mut bytes = [0; 32];
    OsRng
        .try_fill_bytes(&mut bytes)
        .map_err(|_| InboxError::Storage)?;
    Ok(hex_encode(&bytes))
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Run {
    pub run_id: u64,
    pub witness_epoch: u64,
    pub tip: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EventKind {
    Message,
    Edit,
    Ignored,
}

/// Transport adapters supply stable *event* IDs (not message IDs), verified source identity,
/// and payload bytes only: no authorization headers, API credentials or connection secrets.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Event {
    pub event_id: String,
    pub body: Vec<u8>,
    pub kind: EventKind,
    pub telegram_update_id: Option<u64>,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Cursor {
    Telegram { next_offset: u64 },
    WebSocket { cursor: Option<String> },
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum AckTarget {
    Telegram {
        offset: u64,
    },
    WebSocket {
        connection_id: String,
        message_id: String,
    },
}

#[derive(Clone, PartialEq, Eq)]
pub struct Batch {
    pub events: Vec<Event>,
    pub cursor: Cursor,
    pub target: AckTarget,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AckId {
    pub run_id: u64,
    pub seq: u64,
}
impl AckId {
    pub(super) fn key(&self) -> String {
        format!("{}:{}", self.run_id, self.seq)
    }
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CheckpointRef {
    pub run_id: u64,
    pub seq: u64,
    pub commitment: String,
}

/// Exact Task1 DTO. JSON serialization contains metadata only.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Publication {
    pub device_id: String,
    pub tip: String,
    pub run_id: u64,
    pub witness_epoch: u64,
    pub seq: u64,
    pub commitment: String,
    pub inherits: Option<CheckpointRef>,
    pub signature: String,
}
impl Publication {
    pub fn checkpoint_ref(&self) -> CheckpointRef {
        CheckpointRef {
            run_id: self.run_id,
            seq: self.seq,
            commitment: self.commitment.clone(),
        }
    }
    /// Task1's compact UTF-8 JSON array projection; not Rust struct field order.
    pub fn signing_bytes(&self, binding: &Binding) -> InboxResult<Vec<u8>> {
        let inherited = self
            .inherits
            .as_ref()
            .map(|r| serde_json::json!([r.run_id, r.seq, r.commitment]));
        encode(&serde_json::json!([
            "gleanit/ingress/v1",
            binding.authority,
            binding.owner,
            binding.agent_id,
            binding.source_id,
            self.device_id,
            self.tip,
            self.run_id,
            self.witness_epoch,
            self.seq,
            self.commitment,
            inherited
        ]))
    }
    pub(super) fn sign(&mut self, binding: &Binding, device: &DeviceIdentity) -> InboxResult<()> {
        self.signature = hex_encode(
            &device
                .sign_bytes(&self.signing_bytes(binding)?)
                .map_err(|_| InboxError::Integrity)?,
        );
        Ok(())
    }
}

/// Plain metadata, NOT a proof of HTTPS authenticity. Only pass a receipt obtained through
/// the trusted metadata client's verified authority/account transport (or its exact readback).
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Receipt {
    pub authority: String,
    pub owner: String,
    pub agent_id: String,
    pub source_id: String,
    pub publication: Publication,
    pub accepted_at: u64,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PreparedAck {
    pub binding: Binding,
    pub id: AckId,
    pub target: AckTarget,
    pub publication: Publication,
}

/// Returned only after exact receipt persistence. Runtime must also enforce live connection /
/// lease shutdown rules; this value does not grant permission to open a source connection.
#[derive(Clone, PartialEq, Eq)]
pub struct AuthorizedAck {
    pub binding: Binding,
    pub id: AckId,
    pub target: AckTarget,
    pub checkpoint: CheckpointRef,
}

/// Trusted runtime assertion that this exact physical WebSocket connection has closed.
/// Connection IDs must identify one connection lifetime, never a reconnectable source.
/// This is not a platform receipt, lease proof, or cancellation of an in-flight ACK.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClosedWebSocket {
    pub binding: Binding,
    pub run_id: u64,
    pub connection_id: String,
}

/// Local delivery disposition; Retired does not claim that the platform received the ACK.
#[derive(Clone, PartialEq, Eq)]
pub enum AckState {
    Pending,
    Sent,
    Retired { closed: ClosedWebSocket },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BusinessState {
    Pending,
    Unknown,
    Complete,
    DeadLetter,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BusinessItem {
    pub business_id: String,
    pub event_id: String,
    pub kind: EventKind,
    pub state: BusinessState,
}

#[derive(Clone, PartialEq, Eq)]
pub struct Status {
    pub revision: u64,
    pub event_count: usize,
    pub job_count: usize,
    pub cursor: Option<Cursor>,
    pub run: Option<Run>,
}

/// Keys must be authenticated by the caller's Agent root/device authorization chain,
/// including the relevant historical signers. Never build this map from bundle contents.
pub type TrustedSigners = BTreeMap<String, [u8; 32]>;

/// A bounded page of one checkpoint's canonical objects. Feed bytes in order to the
/// installation API; last_key is an opaque exclusive continuation key for export only.
pub struct CheckpointPage {
    pub bytes: Vec<u8>,
    pub last_key: Option<String>,
    pub done: bool,
}
redacted!(CheckpointPage);

redacted!(
    Binding,
    Run,
    Event,
    Cursor,
    AckTarget,
    Batch,
    AckId,
    CheckpointRef,
    Publication,
    Receipt,
    PreparedAck,
    AuthorizedAck,
    ClosedWebSocket,
    AckState,
    BusinessItem,
    Status
);

pub(super) fn encode<T: Serialize>(value: &T) -> InboxResult<Vec<u8>> {
    serde_json::to_vec(value).map_err(|_| InboxError::Invalid)
}
pub(super) fn decode<T: DeserializeOwned>(bytes: &[u8]) -> InboxResult<T> {
    serde_json::from_slice(bytes).map_err(|_| InboxError::Integrity)
}
pub(super) fn digest(bytes: &[u8]) -> String {
    hex_encode(&Sha256::digest(bytes))
}
pub(super) fn valid_hex(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}
pub(super) fn valid_uuid(value: &str) -> bool {
    value
        .parse::<gleanit_types::DeviceId>()
        .is_ok_and(|id| id.to_string() == value)
}
pub(super) fn valid_id(value: &str) -> bool {
    !value.is_empty() && value.len() <= 512
}
pub(super) fn positive(value: u64) -> bool {
    value > 0 && value <= SAFE_INTEGER
}
impl Binding {
    pub(super) fn validate(&self) -> InboxResult<()> {
        if valid_hex(&self.authority)
            && valid_hex(&self.owner)
            && valid_hex(&self.source_id)
            && valid_uuid(&self.agent_id)
        {
            Ok(())
        } else {
            Err(InboxError::Invalid)
        }
    }
}
impl Run {
    pub(super) fn validate(&self) -> InboxResult<()> {
        if positive(self.run_id)
            && positive(self.witness_epoch)
            && self.witness_epoch >= self.run_id
            && valid_hex(&self.tip)
        {
            Ok(())
        } else {
            Err(InboxError::Invalid)
        }
    }
}
impl CheckpointRef {
    pub(super) fn validate(&self) -> InboxResult<()> {
        if positive(self.run_id) && positive(self.seq) && valid_hex(&self.commitment) {
            Ok(())
        } else {
            Err(InboxError::Invalid)
        }
    }
}
