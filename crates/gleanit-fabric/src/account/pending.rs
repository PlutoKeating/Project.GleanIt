//! Explicit plaintext serialization boundary for trusted daemon storage only.
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::time::SystemTime;
use zeroize::Zeroizing;

use super::{AccountError, AccountResult, ControlPlaneConfig, PendingAccountTokens};

const MAX_STORED_BYTES: usize = 128 * 1024;

// Private serde adapter; public pending has neither Serialize nor secret getters.
struct StoredSecret(Zeroizing<String>);
impl Serialize for StoredSecret {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0)
    }
}
impl<'de> Deserialize<'de> for StoredSecret {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        String::deserialize(deserializer).map(|s| Self(Zeroizing::new(s)))
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct StoredPending {
    version: u8,
    authority: [u8; 32],
    expected_subject: Option<[u8; 32]>,
    access: StoredSecret,
    refresh: Option<StoredSecret>,
    expires_at: Option<SystemTime>,
    granted_scopes: Vec<String>,
}

impl PendingAccountTokens {
    /// Secret PLAINTEXT, not encrypted. The daemon must device-seal this buffer
    /// and atomically replace the old credential with the pending record BEFORE
    /// userinfo verification. Never log, send over IPC, or write it unsealed.
    /// Dropping this buffer clears its bytes; serde/TLS internal temporaries are
    /// outside that guarantee. There is deliberately no general Serialize impl.
    pub fn encode_for_storage(&self) -> AccountResult<Zeroizing<Vec<u8>>> {
        let stored = StoredPending {
            version: 1,
            authority: self.authority,
            expected_subject: self.expected_subject,
            access: StoredSecret(self.access.clone()),
            refresh: self.refresh.clone().map(StoredSecret),
            expires_at: self.expires_at,
            granted_scopes: self.granted_scopes.clone(),
        };
        let mut bytes = Zeroizing::new(Vec::new());
        serde_json::to_writer(&mut *bytes, &stored).map_err(|_| AccountError::InvalidResponse)?;
        if bytes.len() > MAX_STORED_BYTES {
            return Err(AccountError::ResponseTooLarge);
        }
        Ok(bytes)
    }

    /// Restore only after authenticating/unsealing local storage. Expected owner
    /// comes from the caller's trusted account context, NOT from this payload.
    /// Use None for initial login, Some(verified subject hash) for refresh.
    /// This validates bindings, not the storage provenance, and grants no session.
    pub fn decode_from_storage(
        config: &ControlPlaneConfig,
        expected_subject: Option<[u8; 32]>,
        bytes: Zeroizing<Vec<u8>>,
    ) -> AccountResult<Self> {
        if bytes.len() > MAX_STORED_BYTES {
            return Err(AccountError::ResponseTooLarge);
        }
        let stored: StoredPending =
            serde_json::from_slice(&bytes).map_err(|_| AccountError::InvalidResponse)?;
        if stored.authority != config.authority_binding_digest() {
            return Err(AccountError::AuthorityMismatch);
        }
        if stored.expected_subject != expected_subject {
            return Err(AccountError::SubjectMismatch);
        }
        if stored.version != 1
            || stored.access.0.trim().is_empty()
            || stored
                .refresh
                .as_ref()
                .is_some_and(|s| s.0.trim().is_empty())
        {
            return Err(AccountError::InvalidResponse);
        }
        Ok(Self {
            authority: stored.authority,
            expected_subject: stored.expected_subject,
            access: stored.access.0,
            refresh: stored.refresh.map(|s| s.0),
            expires_at: stored.expires_at,
            granted_scopes: stored.granted_scopes,
        })
    }
}
