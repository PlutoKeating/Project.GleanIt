//! Fixed metadata wire primitives shared by ingress and groups, not an upload API.
use super::{AccountAccess, MetadataError as E, MetadataResult as R, dto::hex};
use ed25519_dalek::{Signature, VerifyingKey};
use gleanit_crypto::{DeviceIdentity, hex_encode};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::Value;
use sha2::{Digest, Sha256};

pub(super) const LIMIT: usize = 4096;
pub(super) const MAX_SAFE: u64 = 9_007_199_254_740_991;
pub(super) fn uint(n: u64) -> R<()> {
    if n > MAX_SAFE {
        Err(E::InvalidRequest)
    } else {
        Ok(())
    }
}
pub(super) fn positive(n: u64) -> R<()> {
    uint(n)?;
    if n == 0 {
        Err(E::InvalidRequest)
    } else {
        Ok(())
    }
}
pub(super) fn uuid(s: &str) -> R<()> {
    let id = uuid::Uuid::parse_str(s).map_err(|_| E::InvalidRequest)?;
    if id.to_string() != s {
        Err(E::InvalidRequest)
    } else {
        Ok(())
    }
}
pub(super) fn key(s: &str) -> R<VerifyingKey> {
    let k = VerifyingKey::from_bytes(&hex::<32>(s)?).map_err(|_| E::Integrity)?;
    if k.is_weak() {
        Err(E::Integrity)
    } else {
        Ok(k)
    }
}
pub(super) fn verify(public: &str, sig: &str, message: Value) -> R<()> {
    key(public)?
        .verify_strict(
            message.to_string().as_bytes(),
            &Signature::from_bytes(&hex::<64>(sig)?),
        )
        .map_err(|_| E::Integrity)
}
pub(super) fn sign(device: &DeviceIdentity, message: Value) -> R<String> {
    Ok(hex_encode(
        &device
            .sign_bytes(message.to_string().as_bytes())
            .map_err(|_| E::Integrity)?,
    ))
}
pub(super) fn digest(message: Value) -> String {
    hex_encode(&Sha256::digest(message.to_string().as_bytes()))
}
pub(super) fn encode<T: Serialize>(value: &T) -> R<Vec<u8>> {
    let bytes = serde_json::to_vec(value).map_err(|_| E::InvalidRequest)?;
    if bytes.len() > LIMIT {
        return Err(E::RequestTooLarge);
    }
    Ok(bytes)
}
pub(super) fn decode<T: DeserializeOwned>(bytes: &[u8]) -> R<T> {
    if bytes.len() > LIMIT {
        return Err(E::RequestTooLarge);
    }
    super::json::parse(bytes).map_err(|_| E::InvalidRequest)
}
pub(super) fn required_option<'de, D: serde::Deserializer<'de>, T: Deserialize<'de>>(
    d: D,
) -> Result<Option<T>, D::Error> {
    Option::deserialize(d)
}
pub(super) fn account(access: &AccountAccess<'_>, authority: &[u8; 32], owner: &[u8; 32]) -> R<()> {
    if access.authority_digest() != *authority {
        return Err(E::AuthorityMismatch);
    }
    if access.subject_hash() != *owner {
        return Err(E::SubjectMismatch);
    }
    Ok(())
}
// New metadata DTOs use serde(remote = "Self") to keep the generated field
// codec behind this boundary. Serde otherwise accepts positional arrays for
// structs and {"Variant":null} for unit enums. Compare against the fixed wire
// projection only AFTER recursive duplicate-key rejection; never use this
// serialization as the HTTP body (the caller's original bytes are retained).
macro_rules! canonical_wire {
    ($($name:ident),+ $(,)?) => {$(
        impl serde::Serialize for $name {
            fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                $name::serialize(self, serializer)
            }
        }
        impl<'de> serde::Deserialize<'de> for $name {
            fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
                use serde::de::Error;
                let value = <crate::metadata::json::UniqueValue as serde::Deserialize>::deserialize(deserializer)?.0;
                let decoded = $name::deserialize(value.clone())
                    .map_err(|_| D::Error::custom("invalid metadata wire shape"))?;
                if serde_json::to_value(&decoded)
                    .map_err(|_| D::Error::custom("invalid metadata wire shape"))? != value {
                    return Err(D::Error::custom("invalid metadata wire shape"));
                }
                Ok(decoded)
            }
        }
    )+};
}
pub(super) use canonical_wire;
// Even invalid caller-populated fields must not appear in diagnostic output.
macro_rules! redacted {
    ($($t:ty),+ $(,)?) => {$ (
        impl std::fmt::Debug for $t {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str(concat!(stringify!($t), " { [REDACTED] }"))
            }
        }
    )+};
}
pub(super) use redacted;
