//! Restricted, DirectIp-only member/key transport. No payload RPC or persistence.
//!
//! Install a handler with an authority/subject-scoped, externally pinned checkpoint.
//! `PairingPermit::new` is an approval boundary: its caller MUST first verify the
//! signed invitation/join and independently compare the complete confirmation
//! fingerprint. Neither discovery candidates nor account login authorize a permit.
//! The handler builds bounded snapshot pages without holding application locks over
//! network I/O. It must validate historical entry-key references/tombstones before
//! exporting, and persist adoption before calling `acknowledge_root`.
//! `PeerKeyHandler::revalidate_cached_page` is required for every exact retry:
//! the producer must recheck current source binding, snapshot and erasure state
//! without rebuilding material. A previously signed sealed key must not outlive
//! a tombstone merely because its page is cached.
//!
//! Each `PeerKeyChannel` carries only one kind/snapshot exchange. A subsequent
//! sync round, another kind, or `snapshot_expired` must drop the old channel and
//! open a new one. Repeating the initial request is only a retry, never a fresh
//! sync round. Root ACKs stay bound to the original root channel; there is no
//! implicit root retransmission mode. Drop closes the underlying connection.
//!
//! A node without Registry may install a target Agent keys scope while retaining
//! its real original Agent/root/epoch ring. Its ordinary data/objects/worker
//! plane is unchanged. `install_pairing_checkpoint` verifies complete v2 history
//! from an independent root pin and Start/local checkpoint floor; the resulting
//! private evidence validates pairing contents only, never connection authority.
//! A Registry-backed node always requires its live Registry; expiry cannot fall
//! back to pairing evidence. Adoption must close the original FabricNode and bind
//! a new one for the target Agent/root, not hot-switch `sync_membership`.
//!
//! Before reading/exporting ANY source material, the daemon handler must compare
//! the actual source Agent AND root binding with A/U/checkpoint in the context.
//! Installing a target scope does not relabel the original Agent's secrets. A new
//! device before adoption only receives the target root and must not export its
//! original Agent's data. After opening a root page, the caller MUST derive its
//! root public key and compare the independent out-of-band pin before adoption
//! or ACK. This transport does not implement that daemon handler or storage.

mod transport;
mod wire;
pub(crate) use transport::KeyService;
pub use transport::{PairingPermit, PeerKeyChannel, PeerKeyContext, PeerKeyHandler};
pub use wire::{
    KeyItem, KeyKind, KeyPage, KeyRequest, KeyScope, PairAck, SealedSecret, SecretItem,
};

pub const KEYS_ALPN: &[u8] = b"/gleanit/fabric/keys/1";
pub const MAX_PAGE_BYTES: usize = 256 * 1024;
pub const MAX_PAGE_ITEMS: usize = 64;

/// The handler cannot fulfill the pinned snapshot. The caller must reopen an
/// exchange; this error never advances pagination or represents a terminal page.
pub fn snapshot_expired() -> gleanit_types::GleanItError {
    gleanit_types::GleanItError::StorageError {
        detail: "snapshot_expired".into(),
    }
}

fn denied(detail: &str) -> gleanit_types::GleanItError {
    gleanit_types::GleanItError::PermissionDenied {
        detail: detail.into(),
    }
}
