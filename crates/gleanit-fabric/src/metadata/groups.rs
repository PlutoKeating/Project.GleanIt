//! Group coordination metadata, never MLS/payload transport. Caller owns durable
//! originals, service-key pins, historical device authorization and log cursors.
//! Signature checks prove a projection, not permission or MLS acceptance.
mod contract;
mod reads;
mod transport;
pub use contract::*;
pub use reads::*;

use super::{AccountAccess, MetadataError as E, MetadataResult as R, dto::hex, wire::*};
use gleanit_crypto::{DeviceIdentity, hex_encode};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(remote = "Self", deny_unknown_fields)]
pub struct GroupScope {
    pub authority_digest: [u8; 32],
    pub room: String,
}
impl GroupScope {
    fn validate(&self) -> R<()> {
        uuid(&self.room)
    }
    fn binding(&self, authority: &str, room: &str) -> R<()> {
        self.validate()?;
        if authority != hex_encode(&self.authority_digest) || room != self.room {
            return Err(E::Integrity);
        }
        Ok(())
    }
}
/// Caller-provided historical signer binding. This type does NOT certify roster
/// membership/permission. Candidate receipts omit these fields; never invent
/// them from the current account or a candidate's claimed IDs.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(remote = "Self", deny_unknown_fields)]
pub struct GroupAuthor {
    pub owner: String,
    pub root: String,
    pub agent: String,
    pub device: String,
    pub key: String,
}
impl GroupAuthor {
    fn validate(&self) -> R<()> {
        hex::<32>(&self.owner)?;
        hex::<32>(&self.root)?;
        uuid(&self.agent)?;
        uuid(&self.device)?;
        key(&self.key)?;
        Ok(())
    }
    fn check(&self, access: &AccountAccess<'_>, scope: &GroupScope) -> R<()> {
        self.validate()?;
        scope.validate()?;
        account(access, &scope.authority_digest, &hex::<32>(&self.owner)?)
    }
    fn device(&self, device: &DeviceIdentity) -> R<()> {
        self.validate()?;
        let record = device.public_record();
        if self.device != record.device_id.to_string()
            || self.key != hex_encode(&record.ed25519_pubkey)
        {
            return Err(E::Integrity);
        }
        Ok(())
    }
}
#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(remote = "Self")]
pub enum GroupKeyAlgorithm {
    Ed25519,
}
/// HTTPS-acquired key descriptor. Fetching it never installs a pin. A verifier's
/// expected_key MUST be the independently confirmed/pinned descriptor for A/room.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(remote = "Self", deny_unknown_fields)]
pub struct GroupKey {
    pub authority: String,
    pub room: String,
    pub algorithm: GroupKeyAlgorithm,
    pub public_key: String,
}
impl GroupKey {
    pub fn validate(&self, scope: &GroupScope) -> R<()> {
        scope.binding(&self.authority, &self.room)?;
        key(&self.public_key)?;
        Ok(())
    }
    pub fn matches_pin(&self, scope: &GroupScope, expected_key: &Self) -> R<()> {
        self.validate(scope)?;
        expected_key.validate(scope)?;
        if self != expected_key {
            return Err(E::Integrity);
        }
        Ok(())
    }
    fn verify(&self, scope: &GroupScope, signature: &str, message: Value) -> R<()> {
        self.validate(scope)?;
        verify(&self.public_key, signature, message)
    }
}
/// Borrowed device proof for one GET. issued_at is Unix milliseconds, not seconds.
/// The server enforces its 60s window; create a fresh proof after a delayed retry.
pub struct GroupRead<'a> {
    pub scope: &'a GroupScope,
    pub author: &'a GroupAuthor,
    pub device: &'a DeviceIdentity,
    pub issued_at: u64,
}
impl GroupRead<'_> {
    fn validate(&self, access: &AccountAccess<'_>) -> R<()> {
        self.author.check(access, self.scope)?;
        self.author.device(self.device)?;
        uint(self.issued_at)
    }
    fn headers(&self, resource: &str, query: &str) -> R<reqwest::header::HeaderMap> {
        let sig = sign(
            self.device,
            json!([
                "gleanit/group-read/v1",
                hex_encode(&self.scope.authority_digest),
                self.author.owner,
                self.author.agent,
                self.scope.room,
                self.author.device,
                resource,
                query,
                self.issued_at
            ]),
        )?;
        let mut headers = reqwest::header::HeaderMap::new();
        for (name, value) in [
            ("x-gleanit-device", self.author.device.clone()),
            ("x-gleanit-issued-at", self.issued_at.to_string()),
            ("x-gleanit-signature", sig),
        ] {
            let mut v =
                reqwest::header::HeaderValue::from_str(&value).map_err(|_| E::InvalidRequest)?;
            v.set_sensitive(true);
            headers.insert(name, v);
        }
        Ok(headers)
    }
}
canonical_wire!(GroupScope, GroupAuthor, GroupKeyAlgorithm, GroupKey);
redacted!(
    GroupScope,
    GroupAuthor,
    GroupKeyAlgorithm,
    GroupKey,
    GroupRead<'_>
);
