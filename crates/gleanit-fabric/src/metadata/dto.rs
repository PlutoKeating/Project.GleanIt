use super::{AccountAccess, MetadataError as E, MetadataResult as R, POST_LIMIT};
use ed25519_dalek::{Signature, VerifyingKey};
use gleanit_crypto::{
    DeviceIdentity, DevicePublicRecord, hex_decode_fixed, hex_encode,
    roster::{Checkpoint, RosterEntry, VerifiedRosterPrefix, verify_prefix},
};
use gleanit_types::AgentId;
use serde::{
    Deserialize, Serialize,
    de::{DeserializeOwned, Error},
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{collections::BTreeSet, net::SocketAddr};

const MAX_SAFE: u64 = 9_007_199_254_740_991;

// Existing crypto types intentionally have broader serde contracts. This boundary
// rejects ignored fields and noncanonical IDs, including inside genesis.change.
fn strict<'de, D: serde::Deserializer<'de>, T: DeserializeOwned + Serialize>(
    d: D,
) -> Result<T, D::Error> {
    let v = super::json::UniqueValue::deserialize(d)?.0;
    let value: T =
        serde_json::from_value(v.clone()).map_err(|_| D::Error::custom("invalid metadata JSON"))?;
    if serde_json::to_value(&value).map_err(|_| D::Error::custom("invalid metadata JSON"))? != v {
        return Err(D::Error::custom("noncanonical metadata"));
    }
    Ok(value)
}
pub(super) fn hex<const N: usize>(s: &str) -> R<[u8; N]> {
    let bytes = hex_decode_fixed::<N>("metadata", s).map_err(|_| E::InvalidRequest)?;
    if hex_encode(&bytes) != s {
        return Err(E::InvalidRequest);
    }
    Ok(bytes)
}
fn checkpoint(c: &Checkpoint) -> R<()> {
    hex::<32>(&c.tip)?;
    if c.height > MAX_SAFE || (c.height == 0 && c != &Checkpoint::default()) {
        return Err(E::InvalidRequest);
    }
    Ok(())
}
fn public(d: &DevicePublicRecord) -> R<()> {
    let key = VerifyingKey::from_bytes(&d.ed25519_pubkey).map_err(|_| E::Integrity)?;
    if d.xwing_pubkey.len() != 1216 || key.is_weak() {
        return Err(E::Integrity);
    }
    Ok(())
}
fn projection(d: &DevicePublicRecord) -> Value {
    json!([
        d.device_id,
        hex_encode(&d.ed25519_pubkey),
        hex_encode(&d.xwing_pubkey)
    ])
}
fn signature(d: &DevicePublicRecord, sig: &str, message: Value) -> R<()> {
    public(d)?;
    VerifyingKey::from_bytes(&d.ed25519_pubkey)
        .map_err(|_| E::Integrity)?
        .verify_strict(
            message.to_string().as_bytes(),
            &Signature::from_bytes(&hex::<64>(sig)?),
        )
        .map_err(|_| E::Integrity)
}
fn sign(d: &DeviceIdentity, message: Value) -> R<String> {
    Ok(hex_encode(
        &d.sign_bytes(message.to_string().as_bytes())
            .map_err(|_| E::Integrity)?,
    ))
}
fn member(roster: &VerifiedRosterPrefix, d: &DevicePublicRecord) -> R<()> {
    public(d)?;
    if !roster.active.get(&d.device_id).is_some_and(|m| {
        m.ed25519_pubkey == d.ed25519_pubkey
            && m.xwing_pubkey_blake3.to_string() == blake3::hash(&d.xwing_pubkey).to_hex().as_str()
    }) {
        return Err(E::Integrity);
    }
    Ok(())
}
pub(super) fn encode<T: Serialize>(v: &T) -> R<Vec<u8>> {
    let body = serde_json::to_vec(v).map_err(|_| E::InvalidRequest)?;
    if body.len() > POST_LIMIT {
        return Err(E::RequestTooLarge);
    }
    Ok(body)
}
pub(super) fn decode<T: DeserializeOwned>(bytes: &[u8]) -> R<T> {
    if bytes.len() > POST_LIMIT {
        return Err(E::RequestTooLarge);
    }
    super::json::parse(bytes).map_err(|_| E::InvalidRequest)
}

/// Locator only. There is deliberately no conversion to a trusted root/pin.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case", deny_unknown_fields)]
pub enum DefaultAgent {
    Absent {},
    Pending {
        #[serde(deserialize_with = "strict")]
        agent_id: AgentId,
        root_key_hex: String,
        #[serde(deserialize_with = "strict")]
        checkpoint: Checkpoint,
    },
    Registered {
        #[serde(deserialize_with = "strict")]
        agent_id: AgentId,
        root_key_hex: String,
        #[serde(deserialize_with = "strict")]
        checkpoint: Checkpoint,
    },
}
impl DefaultAgent {
    pub(super) fn validate(&self) -> R<()> {
        match self {
            Self::Absent {} => Ok(()),
            Self::Pending {
                root_key_hex,
                checkpoint: c,
                ..
            }
            | Self::Registered {
                root_key_hex,
                checkpoint: c,
                ..
            } => {
                hex::<32>(root_key_hex)?;
                checkpoint(c)?;
                if matches!(self, Self::Registered { .. }) && c.height == 0 {
                    return Err(E::Integrity);
                }
                Ok(())
            }
        }
    }
    pub(super) fn matches_enrollment(&self, request: &EnrollmentRequest) -> R<()> {
        self.validate()?;
        match self {
            Self::Pending {
                agent_id,
                root_key_hex,
                checkpoint: c,
            }
            | Self::Registered {
                agent_id,
                root_key_hex,
                checkpoint: c,
            } => {
                if agent_id != &request.agent_id
                    || root_key_hex != &request.root_key_hex
                    || (c.height == 1
                        && c.tip
                            != hex_encode(&Sha256::digest(hex::<64>(&request.genesis.signature)?)))
                {
                    return Err(E::Integrity);
                }
                Ok(())
            }
            Self::Absent {} => Err(E::Integrity),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EnrollmentRequest {
    #[serde(deserialize_with = "strict")]
    pub agent_id: AgentId,
    pub root_key_hex: String,
    #[serde(deserialize_with = "strict")]
    pub device: DevicePublicRecord,
    #[serde(deserialize_with = "strict")]
    pub genesis: RosterEntry,
    pub signature: String,
}
impl EnrollmentRequest {
    /// Root MUST be independently trusted locally. Verifies the actual genesis
    /// and both device public keys before signing; never accepts a server locator.
    pub fn new(
        access: &AccountAccess<'_>,
        device: &DeviceIdentity,
        agent: AgentId,
        local_root: &[u8; 32],
        genesis: RosterEntry,
    ) -> R<Self> {
        let mut value = Self {
            agent_id: agent,
            root_key_hex: hex_encode(local_root),
            device: device.public_record(),
            genesis,
            signature: String::new(),
        };
        value.check_genesis(access)?;
        value.signature = sign(device, value.message(access))?;
        Ok(value)
    }
    fn message(&self, access: &AccountAccess<'_>) -> Value {
        json!([
            "gleanit/enroll/v1",
            hex_encode(&access.authority_digest()),
            hex_encode(&access.subject_hash()),
            self.agent_id,
            self.root_key_hex,
            self.genesis.signature,
            projection(&self.device)
        ])
    }
    fn check_genesis(&self, access: &AccountAccess<'_>) -> R<()> {
        let roster = verify_prefix(
            &access.subject_hash(),
            self.agent_id,
            &hex::<32>(&self.root_key_hex)?,
            &Checkpoint::default(),
            std::slice::from_ref(&self.genesis),
        )
        .map_err(|_| E::Integrity)?;
        member(&roster, &self.device)
    }
    pub(super) fn verify(&self, access: &AccountAccess<'_>) -> R<()> {
        self.check_genesis(access)?;
        signature(&self.device, &self.signature, self.message(access))
    }
    pub fn to_bytes(&self) -> R<Vec<u8>> {
        encode(self)
    }
}

/// Public path/signature binding; authenticate A/U against AccountAccess per call.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PairingScope {
    pub authority_digest: [u8; 32],
    pub subject_hash: [u8; 32],
    #[serde(deserialize_with = "strict")]
    pub agent_id: AgentId,
    pub pairing_id: String,
}
impl PairingScope {
    pub fn new(
        authority_digest: [u8; 32],
        subject_hash: [u8; 32],
        agent_id: AgentId,
        pairing_id: String,
    ) -> R<Self> {
        hex::<32>(&pairing_id)?;
        Ok(Self {
            authority_digest,
            subject_hash,
            agent_id,
            pairing_id,
        })
    }
    pub(super) fn check(&self, access: &AccountAccess<'_>) -> R<()> {
        hex::<32>(&self.pairing_id)?;
        if self.authority_digest != access.authority_digest() {
            return Err(E::AuthorityMismatch);
        }
        if self.subject_hash != access.subject_hash() {
            return Err(E::SubjectMismatch);
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum StartOp {
    Start,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum JoinOp {
    Join,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PairStart {
    pub op: StartOp,
    pub issued_at: u64,
    pub expires_at: u64,
    pub root_key_hex: String,
    #[serde(deserialize_with = "strict")]
    pub checkpoint: Checkpoint,
    #[serde(deserialize_with = "strict")]
    pub device: DevicePublicRecord,
    pub candidates: Vec<String>,
    pub signature: String,
}
impl PairStart {
    /// Replays the locally trusted roster to verify this device at its checkpoint.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        scope: &PairingScope,
        device: &DeviceIdentity,
        local_root: &[u8; 32],
        retained: &Checkpoint,
        entries: &[RosterEntry],
        issued_at: u64,
        expires_at: u64,
        candidates: Vec<String>,
        now_ms: u64,
    ) -> R<Self> {
        let roster = verify_prefix(
            &scope.subject_hash,
            scope.agent_id,
            local_root,
            retained,
            entries,
        )
        .map_err(|_| E::Integrity)?;
        member(&roster, &device.public_record())?;
        let mut value = Self {
            op: StartOp::Start,
            issued_at,
            expires_at,
            root_key_hex: hex_encode(local_root),
            checkpoint: roster.checkpoint,
            device: device.public_record(),
            candidates,
            signature: String::new(),
        };
        value.validate(scope, now_ms)?;
        value.signature = sign(device, value.message(scope))?;
        Ok(value)
    }
    fn message(&self, s: &PairingScope) -> Value {
        json!([
            "gleanit/pair-start/v1",
            hex_encode(&s.authority_digest),
            hex_encode(&s.subject_hash),
            s.agent_id,
            s.pairing_id,
            self.issued_at,
            self.expires_at,
            self.root_key_hex,
            self.checkpoint.height,
            self.checkpoint.tip,
            projection(&self.device),
            self.candidates
        ])
    }
    fn validate(&self, s: &PairingScope, now: u64) -> R<()> {
        hex::<32>(&s.pairing_id)?;
        hex::<32>(&self.root_key_hex)?;
        checkpoint(&self.checkpoint)?;
        candidates(&self.candidates)?;
        if self.checkpoint.height == 0 {
            return Err(E::Integrity);
        }
        if self.issued_at > MAX_SAFE
            || self.expires_at > MAX_SAFE
            || now > MAX_SAFE
            || self.issued_at > now.saturating_add(2000)
            || self.expires_at <= now
            || self.expires_at <= self.issued_at
            || self.expires_at - self.issued_at > 600_000
        {
            return Err(E::Expired);
        }
        Ok(())
    }
    pub fn verify(&self, scope: &PairingScope, now_ms: u64) -> R<()> {
        self.validate(scope, now_ms)?;
        signature(&self.device, &self.signature, self.message(scope))
    }
    pub fn to_bytes(&self) -> R<Vec<u8>> {
        encode(self)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PairJoin {
    pub op: JoinOp,
    pub start_signature: String,
    pub issued_at: u64,
    #[serde(deserialize_with = "strict")]
    pub device: DevicePublicRecord,
    pub candidates: Vec<String>,
    pub signature: String,
}
impl PairJoin {
    pub fn new(
        scope: &PairingScope,
        device: &DeviceIdentity,
        start: &PairStart,
        issued_at: u64,
        candidates: Vec<String>,
        now_ms: u64,
    ) -> R<Self> {
        start.verify(scope, now_ms)?;
        let mut value = Self {
            op: JoinOp::Join,
            start_signature: start.signature.clone(),
            issued_at,
            device: device.public_record(),
            candidates,
            signature: String::new(),
        };
        value.validate(start, now_ms)?;
        value.signature = sign(device, value.message(scope))?;
        Ok(value)
    }
    fn message(&self, s: &PairingScope) -> Value {
        json!([
            "gleanit/pair-join/v1",
            hex_encode(&s.authority_digest),
            hex_encode(&s.subject_hash),
            s.agent_id,
            s.pairing_id,
            self.start_signature,
            self.issued_at,
            projection(&self.device),
            self.candidates
        ])
    }
    fn validate(&self, start: &PairStart, now: u64) -> R<()> {
        candidates(&self.candidates)?;
        if self.start_signature != start.signature {
            return Err(E::Integrity);
        }
        if self.issued_at > MAX_SAFE
            || self.issued_at < start.issued_at
            || self.issued_at >= start.expires_at
            || self.issued_at > now.saturating_add(2000)
        {
            return Err(E::Expired);
        }
        Ok(())
    }
    pub(super) fn verify_signature(&self, scope: &PairingScope) -> R<()> {
        hex::<32>(&scope.pairing_id)?;
        hex::<64>(&self.start_signature)?;
        candidates(&self.candidates)?;
        if self.issued_at > MAX_SAFE {
            return Err(E::Expired);
        }
        signature(&self.device, &self.signature, self.message(scope))
    }
    pub fn to_bytes(&self) -> R<Vec<u8>> {
        encode(self)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PairingResponse {
    pub start: PairStart,
    // Explicit null required: missing join is malformed, not an absent join.
    #[serde(deserialize_with = "required_option")]
    pub join: Option<PairJoin>,
}
fn required_option<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<PairJoin>, D::Error> {
    Option::deserialize(d)
}
impl PairingResponse {
    /// Verifies signatures and scope, NOT trust provenance of the returned root.
    pub fn verify(&self, scope: &PairingScope, now_ms: u64) -> R<()> {
        self.start.verify(scope, now_ms)?;
        if let Some(join) = &self.join {
            join.validate(&self.start, now_ms)?;
            join.verify_signature(scope)?;
        }
        Ok(())
    }
    pub fn confirmation_fingerprint(&self, scope: &PairingScope, now_ms: u64) -> R<String> {
        self.verify(scope, now_ms)?;
        let join = self.join.as_ref().ok_or(E::JoinRequired)?;
        Ok(hex_encode(&Sha256::digest(
            json!([
                "gleanit/pair-confirm/v1",
                self.start.signature,
                join.signature
            ])
            .to_string()
            .as_bytes(),
        )))
    }
    /// The caller MUST obtain independently_read from the other device/user, not
    /// feed this device's computed fingerprint back automatically. No remote F exists.
    pub fn verify_confirmation(
        &self,
        scope: &PairingScope,
        independently_read: &str,
        now_ms: u64,
    ) -> R<()> {
        if hex::<32>(independently_read).is_err()
            || self.confirmation_fingerprint(scope, now_ms)? != independently_read
        {
            return Err(E::FingerprintMismatch);
        }
        Ok(())
    }
}

/// `out_of_band_start` and scope MUST be from a complete independently delivered
/// invitation (or this device's persisted signed Start), never from GET/default.
/// Deployment selection is owned by the caller; no invitation codec is provided.
pub fn verify_invitation(
    scope: &PairingScope,
    out_of_band_start: &PairStart,
    response: &PairingResponse,
    now_ms: u64,
) -> R<()> {
    out_of_band_start.verify(scope, now_ms)?;
    response.verify(scope, now_ms)?;
    if out_of_band_start != &response.start {
        return Err(E::InvitationMismatch);
    }
    Ok(())
}

pub(super) fn candidates(values: &[String]) -> R<()> {
    let mut seen = BTreeSet::new();
    if values.len() > 8 {
        return Err(E::InvalidRequest);
    }
    for s in values {
        let addr: SocketAddr = s.parse().map_err(|_| E::InvalidRequest)?;
        // Match the service's lexical rules, retaining signed spelling of IPv6.
        let lexical = if let Some(v6) = s.strip_prefix('[') {
            v6.split_once("]:").is_some_and(|(ip, port)| {
                ip.bytes().all(|b| {
                    b.is_ascii_digit() || (b'a'..=b'f').contains(&b) || b == b':' || b == b'.'
                }) && port == addr.port().to_string()
            })
        } else {
            *s == addr.to_string()
        };
        let allowed = match addr {
            SocketAddr::V4(v) => matches!(v.ip().octets()[0], 1..=126 | 128..=223),
            SocketAddr::V6(v) => {
                v.scope_id() == 0
                    && !v.ip().is_loopback()
                    && !v.ip().is_unspecified()
                    && !v.ip().is_multicast()
                    && !v.ip().is_unicast_link_local()
                    && v.ip().to_ipv4_mapped().is_none()
            }
        };
        if s.len() > 64 || addr.port() == 0 || !lexical || !allowed || !seen.insert(s) {
            return Err(E::InvalidRequest);
        }
    }
    Ok(())
}
