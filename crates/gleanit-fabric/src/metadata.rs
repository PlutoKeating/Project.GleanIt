//! Public default-Agent enrollment and pairing rendezvous. No persistence, pin
//! installation, approval, secret delivery or mutation retries live here.
//!
//! Persist identity/root/epoch and the exact `to_bytes()` intent atomically BEFORE
//! POST. On unknown outcome, reuse those bytes with fresh borrowed AccountAccess.
//! A default locator and even a signature-checked GET are NOT a trusted root.
//! Compare the full Start supplied out of band using `verify_invitation`, then
//! require the full independently read fingerprint with `verify_confirmation`.

mod dto;
pub mod groups;
pub mod ingress;
mod json;
mod transport;
#[path = "metadata/ingress/wire.rs"]
mod wire;
pub use dto::*;

use crate::{
    ControlPlaneConfig,
    account::{AccountMetadata, AccountTokens},
};
use std::{fmt, time::SystemTime};

pub type MetadataResult<T> = Result<T, MetadataError>;
pub const POST_LIMIT: usize = 16 * 1024;
pub const RESPONSE_LIMIT: usize = 32 * 1024;

/// Fixed categories only; never retain upstream bodies, URLs or reqwest errors.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MetadataError {
    InvalidConfiguration,
    AuthorityMismatch,
    SubjectMismatch,
    AuthRequired,
    ScopeMissing,
    Forbidden,
    Conflict,
    AccountDeleted,
    RateLimited,
    Unavailable,
    NotFound,
    RequestRejected,
    RedirectRejected,
    Transport,
    RequestTooLarge,
    ResponseTooLarge,
    InvalidResponse,
    InvalidRequest,
    Integrity,
    Expired,
    InvitationMismatch,
    FingerprintMismatch,
    JoinRequired,
}
impl fmt::Display for MetadataError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "metadata {self:?}")
    }
}
impl std::error::Error for MetadataError {}

/// Borrowed verified account credentials. No Serialize, no cached startup token.
/// The trusted account session must authenticate its sealed metadata+token tuple
/// on reload; never construct this from unverified JWT claims or relabel a token.
pub struct AccountAccess<'a> {
    metadata: &'a AccountMetadata,
    token: &'a str,
}
impl fmt::Debug for AccountAccess<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("AccountAccess { [REDACTED] }")
    }
}
impl<'a> AccountAccess<'a> {
    pub fn from_verified(metadata: &'a AccountMetadata, access_token: &'a str) -> Self {
        Self {
            metadata,
            token: access_token,
        }
    }
    pub fn from_tokens(tokens: &'a AccountTokens) -> Self {
        Self::from_verified(tokens.metadata(), tokens.access_token())
    }
    pub fn authority_digest(&self) -> [u8; 32] {
        self.metadata.authority
    }
    pub fn subject_hash(&self) -> [u8; 32] {
        self.metadata.subject_hash
    }
    fn check(&self, config: &ControlPlaneConfig, write: bool) -> MetadataResult<()> {
        if self.metadata.authority != config.authority_binding_digest()
            || self.metadata.issuer != config.issuer()
            || self.metadata.client_id != config.client_id()
        {
            return Err(MetadataError::AuthorityMismatch);
        }
        if self.token.is_empty()
            || !self.token.bytes().all(|b| b.is_ascii_graphic())
            || self
                .metadata
                .expires_at
                .is_some_and(|t| t <= SystemTime::now())
        {
            return Err(MetadataError::AuthRequired);
        }
        let required = if write {
            "gleanit.devices.write"
        } else {
            "gleanit.devices.read"
        };
        if !self.metadata.granted_scopes.iter().any(|s| s == required) {
            return Err(MetadataError::ScopeMissing);
        }
        Ok(())
    }
}

/// Strict HTTPS metadata client; no old Hub route or payload upload exists.
pub struct MetadataClient {
    config: ControlPlaneConfig,
    http: reqwest::Client,
}
impl fmt::Debug for MetadataClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("MetadataClient { [REDACTED] }")
    }
}
