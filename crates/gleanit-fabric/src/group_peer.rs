//! Restricted cross-Agent group material exchange over the relay-disabled data endpoint.
//!
//! QUIC TLS authenticates a device key, not group permission. The installed handler
//! must bind that key to a current Agent/device authorization for every request and
//! every chunk. Only durable KeyPackages, winning join material, digest-addressed
//! originals and readable archives cross this boundary. No provider, private spine,
//! arbitrary path, transparent relay or cloud payload API exists here.

mod transport;

use gleanit_types::{AgentId, DeviceId};
use serde::{Deserialize, Serialize};
pub use transport::GroupPeerChannel;
pub(crate) use transport::GroupPeerService;

pub const GROUP_ALPN: &[u8] = b"/gleanit/fabric/group/1";
pub const MAX_REQUEST_BYTES: usize = 16 * 1024;
pub const MAX_ORIGINAL_BYTES: usize = 8 * 1024 * 1024;
pub const MAX_ARCHIVE_BYTES: usize = 8 * 1024 * 1024;
pub const MAX_JOIN_BYTES: usize = 8 * 1024 * 1024;
pub const MAX_ARCHIVE_ITEMS: u16 = 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GroupPeerError {
    Unauthorized,
    InvalidRequest,
    InvalidResponse,
    MaterialUnavailable,
    Limit,
    Timeout,
    Transport,
}
impl std::fmt::Display for GroupPeerError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "group peer {self:?}")
    }
}
impl std::error::Error for GroupPeerError {}
pub type GroupPeerResult<T> = std::result::Result<T, GroupPeerError>;

/// The authority digest comes from the already verified account deployment. The
/// handler compares it with the room's actual binding; TLS never supplies it.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GroupPeerScope {
    pub authority: [u8; 32],
    pub room: String,
    pub requester_agent: AgentId,
    pub requester_device: DeviceId,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum GroupPeerPart {
    /// The initial operation is the future invite/add_device intent ID. A permit
    /// covers only this target device's corresponding KeyPackage.
    KeyPackage { operation_id: String },
    /// Original bytes must digest to the signed candidate's original_digest.
    Original {
        operation_id: String,
        original_digest: String,
    },
    /// Archive rows are independently verifiable Content/Original/receipt records.
    Archive { after: u64, limit: u16 },
    /// Welcome is released only for the winning candidate referenced by the permit.
    Join {
        invite_id: String,
        candidate_digest: String,
        keypackage_digest: String,
    },
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GroupPeerRequest {
    pub scope: GroupPeerScope,
    pub part: GroupPeerPart,
}

/// Raw persistent records. Proof is the exact signed GroupReceipt encoding; the
/// daemon verifies it before PendingJoin::accept_welcome.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum GroupPeerReply {
    KeyPackage {
        bytes: Vec<u8>,
        keypackage_digest: String,
    },
    Original {
        bytes: Vec<u8>,
    },
    Archive {
        bytes: Vec<u8>,
        next: u64,
        done: bool,
    },
    Join {
        proof: Vec<u8>,
        welcome: Vec<u8>,
        ratchet_tree: Vec<u8>,
    },
}

/// Unforgeable transport facts. Agent/root/history permission is deliberately not
/// asserted here; the handler derives it from its own verified room state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GroupPeerContext {
    local_device: DeviceId,
    peer_public_key: [u8; 32],
    generation: u64,
}
impl GroupPeerContext {
    pub fn local_device(&self) -> DeviceId {
        self.local_device
    }
    pub fn peer_public_key(&self) -> &[u8; 32] {
        &self.peer_public_key
    }
}

pub trait GroupPeerHandler: Send + Sync + 'static {
    /// Cheap current-device lookup for handshake authorization. A same-Agent peer
    /// permit is insufficient: this must be backed by a current room binding or a
    /// narrow join permit for a subsequent request.
    fn known_device(&self, peer_public_key: &[u8; 32]) -> bool;
    /// Read the exact persistent record after checking current provider/requester
    /// permission and the requester's Agent history interval. Do not rebuild MLS
    /// provider state or perform network I/O while holding an application lock.
    fn read(
        &self,
        context: &GroupPeerContext,
        request: &GroupPeerRequest,
    ) -> GroupPeerResult<GroupPeerReply>;
    /// Recheck current permission and exact record availability before every chunk.
    fn revalidate(
        &self,
        context: &GroupPeerContext,
        request: &GroupPeerRequest,
    ) -> GroupPeerResult<()>;
}

pub(crate) fn uuid(value: &str) -> bool {
    uuid::Uuid::parse_str(value).is_ok_and(|id| id.to_string() == value)
}
pub(crate) fn hex32(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}
impl GroupPeerRequest {
    pub(crate) fn validate(&self) -> GroupPeerResult<()> {
        if !uuid(&self.scope.room) {
            return Err(GroupPeerError::InvalidRequest);
        }
        match &self.part {
            GroupPeerPart::KeyPackage { operation_id }
                if !uuid(operation_id) =>
            {
                return Err(GroupPeerError::InvalidRequest);
            }
            GroupPeerPart::Original {
                operation_id,
                original_digest,
            } if !uuid(operation_id) || !hex32(original_digest) => {
                return Err(GroupPeerError::InvalidRequest);
            }
            GroupPeerPart::Archive { limit, .. }
                if !(1..=MAX_ARCHIVE_ITEMS).contains(limit) =>
            {
                return Err(GroupPeerError::InvalidRequest);
            }
            GroupPeerPart::Join {
                invite_id,
                candidate_digest,
                keypackage_digest,
            } if !uuid(invite_id)
                || !hex32(candidate_digest)
                || !hex32(keypackage_digest) =>
            {
                return Err(GroupPeerError::InvalidRequest);
            }
            _ => {}
        }
        Ok(())
    }
    pub(crate) fn max_reply_bytes(&self) -> usize {
        match self.part {
            GroupPeerPart::KeyPackage { .. } | GroupPeerPart::Join { .. } => MAX_JOIN_BYTES,
            GroupPeerPart::Original { .. } => MAX_ORIGINAL_BYTES,
            GroupPeerPart::Archive { .. } => MAX_ARCHIVE_BYTES,
        }
    }
}
impl GroupPeerReply {
    pub(crate) fn validate(&self, request: &GroupPeerRequest) -> GroupPeerResult<()> {
        let encoded = serde_json::to_vec(self).map_err(|_| GroupPeerError::InvalidResponse)?;
        if encoded.is_empty() || encoded.len() > request.max_reply_bytes() {
            return Err(GroupPeerError::Limit);
        }
        match (&request.part, self) {
            (GroupPeerPart::KeyPackage { .. }, Self::KeyPackage { keypackage_digest, bytes })
                if hex32(keypackage_digest) && !bytes.is_empty() => Ok(()),
            (
                GroupPeerPart::Original { original_digest, .. },
                Self::Original { bytes },
            ) if !bytes.is_empty()
                && original_digest == &hex_digest(&serde_json::to_vec(self).map_err(|_| GroupPeerError::InvalidResponse)?) =>
            {
                // The daemon verifies SHA256(Original), not this transport checksum.
                Ok(())
            }
            (GroupPeerPart::Archive { after, .. }, Self::Archive { bytes, next, done })
                if !bytes.is_empty() && (*next >= *after || *done) => Ok(()),
            (
                GroupPeerPart::Join { .. },
                Self::Join { proof, welcome, ratchet_tree },
            ) if !proof.is_empty() && !welcome.is_empty() && !ratchet_tree.is_empty() => Ok(()),
            _ => Err(GroupPeerError::InvalidResponse),
        }
    }
}
fn hex_digest(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    gleanit_crypto::hex_encode(&Sha256::digest(bytes))
}
