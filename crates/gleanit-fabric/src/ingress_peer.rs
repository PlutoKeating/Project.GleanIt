//! Same-Agent Inbox checkpoint transport, on the relay-disabled data endpoint only.
//!
//! The caller supplies A/U from the already verified account used to construct this
//! node's RegistryWitness. VerifiedPeers intentionally exposes no account claims:
//! it MUST be the view for this same A/U/Agent/root. Neither wire fields nor pairing
//! permits establish this trust. Installation pins A/U for the node's lifetime.
//!
//! A handler borrows the runtime's existing Inbox; it must compare its actual source
//! binding before reading and release all application locks before returning. No
//! writer, arbitrary blob/path API, signature rewriting or checkpoint installation
//! lives here. A current authorized replica can supply original bytes regardless
//! of their historical signer. Inbox still verifies signatures, floor and coverage.

mod transport;
#[cfg(test)]
mod validation_tests;
pub use crate::metadata::ingress::IngressCheckpointRef as CheckpointRef;
use gleanit_types::{AgentId, DeviceId};
use serde::{Deserialize, Serialize};
pub use transport::IngressChannel;
pub(crate) use transport::IngressService;

pub const INGRESS_ALPN: &[u8] = b"/gleanit/fabric/ingress/1";
pub const MAX_REQUEST_BYTES: usize = 16 * 1024;
pub const MAX_MANIFEST_BYTES: usize = 16 * 1024;
pub const MAX_PAGE_BYTES: usize = 8 * 1024 * 1024;
/// Matches Inbox's bounded object-page export limit.
pub const MAX_PAGE_ITEMS: u16 = 128;

/// Only fixed, non-private categories cross the transport boundary.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IngressError {
    Unauthorized,
    InvalidRequest,
    InvalidResponse,
    SnapshotUnavailable,
    Limit,
    Timeout,
    Transport,
}
impl std::fmt::Display for IngressError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "ingress {self:?}")
    }
}
impl std::error::Error for IngressError {}
pub type IngressResult<T> = std::result::Result<T, IngressError>;

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IngressScope {
    pub authority: [u8; 32],
    pub owner: [u8; 32],
    pub agent_id: AgentId,
    pub root_verifying_key: [u8; 32],
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IngressRequest {
    pub scope: IngressScope,
    /// Persisted random 32-byte lowercase hex ID, not a path or platform identity.
    pub source_id: String,
    pub checkpoint: CheckpointRef,
    pub part: IngressPart,
}
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum IngressPart {
    Manifest,
    /// The exclusive key returned by this connection's preceding page. Every
    /// connection starts with a manifest then page(None); retries must be exact.
    Page {
        after: Option<String>,
        limit: u16,
    },
}

/// Raw original manifest or canonical object-page bytes. Deliberately no Debug.
pub struct IngressReply {
    pub bytes: Vec<u8>,
    /// Inbox CheckpointPage.last_key (also retain it on the terminal page).
    pub last_key: Option<String>,
    pub done: bool,
}

/// Unforgeable transport context: TLS peer + live Registry, never a wire assertion.
#[derive(Clone, PartialEq, Eq)]
pub struct IngressContext {
    scope: IngressScope,
    local_device: DeviceId,
    peer_device: DeviceId,
    peer_public_key: [u8; 32],
    generation: u64,
}
impl IngressContext {
    pub fn scope(&self) -> &IngressScope {
        &self.scope
    }
    pub fn local_device(&self) -> DeviceId {
        self.local_device
    }
    pub fn peer_device(&self) -> DeviceId {
        self.peer_device
    }
    pub fn peer_public_key(&self) -> &[u8; 32] {
        &self.peer_public_key
    }
}

pub trait IngressHandler: Send + Sync + 'static {
    /// Read only this exact source/ref from the existing Inbox. Compare actual
    /// source A/U/Agent/root BEFORE reading. Missing material is an error, never
    /// an empty-success fallback. Called again on exact retries (no payload cache).
    /// This synchronous bounded read must not block on network or an unbounded lock.
    fn read(
        &self,
        context: &IngressContext,
        request: &IngressRequest,
    ) -> IngressResult<IngressReply>;
    /// Recheck actual source binding and exact snapshot existence before EVERY
    /// network chunk, including retries. Must not rebuild/sign material or retain
    /// an application lock after return. Removal/erasure returns SnapshotUnavailable.
    fn revalidate(&self, context: &IngressContext, request: &IngressRequest) -> IngressResult<()>;
}

fn hex_id(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}
fn cursor_valid(value: &Option<String>) -> bool {
    value
        .as_ref()
        .is_none_or(|s| !s.is_empty() && s.len() <= 1024 && !s.chars().any(char::is_control))
}
impl IngressRequest {
    fn validate(&self) -> IngressResult<()> {
        const SAFE: u64 = (1 << 53) - 1;
        if !hex_id(&self.source_id)
            || !hex_id(&self.checkpoint.commitment)
            || !(1..=SAFE).contains(&self.checkpoint.run_id)
            || !(1..=SAFE).contains(&self.checkpoint.seq)
        {
            return Err(IngressError::InvalidRequest);
        }
        if let IngressPart::Page { after, limit } = &self.part
            && (!(1..=MAX_PAGE_ITEMS).contains(limit) || !cursor_valid(after))
        {
            return Err(IngressError::InvalidRequest);
        }
        Ok(())
    }
    fn max_bytes(&self) -> usize {
        match self.part {
            IngressPart::Manifest => MAX_MANIFEST_BYTES,
            IngressPart::Page { .. } => MAX_PAGE_BYTES,
        }
    }
}
impl IngressReply {
    fn validate(&self, request: &IngressRequest) -> IngressResult<()> {
        if self.bytes.is_empty() || self.bytes.len() > request.max_bytes() {
            return Err(IngressError::Limit);
        }
        if !cursor_valid(&self.last_key) {
            return Err(IngressError::InvalidResponse);
        }
        match &request.part {
            IngressPart::Manifest if self.last_key.is_some() || !self.done => {
                return Err(IngressError::InvalidResponse);
            }
            IngressPart::Page { after, .. }
                if (!self.done && self.last_key.is_none())
                    || self
                        .last_key
                        .as_ref()
                        .is_some_and(|key| after.as_ref().is_some_and(|a| key <= a)) =>
            {
                return Err(IngressError::InvalidResponse);
            }
            _ => (),
        }
        Ok(())
    }
}
