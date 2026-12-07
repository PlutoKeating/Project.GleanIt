use super::{MAX_PAGE_BYTES, MAX_PAGE_ITEMS, denied};
use gleanit_crypto::{
    DeviceIdentity, DevicePublicRecord, DeviceSealedSecret, hex_decode_fixed, hex_encode,
    roster::Checkpoint, verify_ed25519_signature,
};
use gleanit_types::{AgentId, DeviceId, Result};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

const MAX_SAFE: u64 = (1 << 53) - 1;

/// Bound to the same deployment/account as the installed `VerifiedPeers` view.
/// `checkpoint` is the confirmed pairing checkpoint, never an untrusted GET hint.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeyScope {
    pub authority: [u8; 32],
    pub subject: [u8; 32],
    pub agent_id: AgentId,
    pub checkpoint: Checkpoint,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KeyKind {
    PairRoot,
    Members,
    Epochs,
    EntryKeys,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KeyRequest {
    pub kind: KeyKind,
    #[serde(deserialize_with = "required_option")]
    pub pairing_id: Option<String>,
    #[serde(deserialize_with = "canonical_id")]
    pub agent_id: AgentId,
    #[serde(deserialize_with = "canonical_id")]
    pub sender_device_id: DeviceId,
    #[serde(deserialize_with = "canonical_id")]
    pub recipient_device_id: DeviceId,
    #[serde(with = "StrictCheckpoint")]
    pub checkpoint: Checkpoint,
    #[serde(deserialize_with = "required_option")]
    pub snapshot_id: Option<String>,
    pub page_index: u64,
    #[serde(deserialize_with = "required_option")]
    pub cursor: Option<String>,
    pub limit: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SealedSecret {
    pub aad_utf8: String,
    pub ciphertext_hex: String,
    pub hpke_enc_hex: String,
}
impl From<DeviceSealedSecret> for SealedSecret {
    fn from(s: DeviceSealedSecret) -> Self {
        Self {
            aad_utf8: s.aad_utf8,
            ciphertext_hex: s.ciphertext_hex,
            hpke_enc_hex: s.hpke_enc_hex,
        }
    }
}
impl From<SealedSecret> for DeviceSealedSecret {
    fn from(s: SealedSecret) -> Self {
        Self {
            aad_utf8: s.aad_utf8,
            ciphertext_hex: s.ciphertext_hex,
            hpke_enc_hex: s.hpke_enc_hex,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SecretItem {
    pub name: String,
    pub sealed: SealedSecret,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged, deny_unknown_fields)]
pub enum KeyItem {
    Member {
        #[serde(deserialize_with = "canonical_id")]
        device_id: DeviceId,
        ed25519_pubkey: [u8; 32],
        xwing_pubkey: Vec<u8>,
    },
    Epoch {
        epoch: u64,
        sealed: SealedSecret,
    },
    Secret(SecretItem),
}
impl From<DevicePublicRecord> for KeyItem {
    fn from(d: DevicePublicRecord) -> Self {
        Self::Member {
            device_id: d.device_id,
            ed25519_pubkey: d.ed25519_pubkey,
            xwing_pubkey: d.xwing_pubkey,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KeyPage {
    pub kind: KeyKind,
    #[serde(deserialize_with = "required_option")]
    pub pairing_id: Option<String>,
    #[serde(deserialize_with = "canonical_id")]
    pub agent_id: AgentId,
    #[serde(deserialize_with = "canonical_id")]
    pub sender_device_id: DeviceId,
    #[serde(deserialize_with = "canonical_id")]
    pub recipient_device_id: DeviceId,
    #[serde(with = "StrictCheckpoint")]
    pub checkpoint: Checkpoint,
    pub snapshot_id: String,
    pub page_index: u64,
    #[serde(deserialize_with = "required_option")]
    pub request_cursor: Option<String>,
    #[serde(deserialize_with = "canonical_heads")]
    pub heads: Vec<(DeviceId, u64)>,
    pub items: Vec<KeyItem>,
    #[serde(deserialize_with = "required_option")]
    pub next_cursor: Option<String>,
    pub signature: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PairAck {
    pub kind: AckKind,
    pub pairing_id: String,
    #[serde(deserialize_with = "canonical_id")]
    pub agent_id: AgentId,
    #[serde(deserialize_with = "canonical_id")]
    pub sender_device_id: DeviceId,
    #[serde(deserialize_with = "canonical_id")]
    pub recipient_device_id: DeviceId,
    #[serde(with = "StrictCheckpoint")]
    pub checkpoint: Checkpoint,
    pub root_reply_digest: String,
    pub signature: String,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum AckKind {
    #[serde(rename = "pair_ack")]
    PairAck,
}

#[derive(Serialize, Deserialize)]
#[serde(remote = "Checkpoint", deny_unknown_fields)]
struct StrictCheckpoint {
    height: u64,
    tip: String,
}

fn required_option<'de, D: serde::Deserializer<'de>, T: Deserialize<'de>>(
    d: D,
) -> std::result::Result<Option<T>, D::Error> {
    Option::<T>::deserialize(d)
}

fn parse_id<T: std::str::FromStr + std::fmt::Display, E: serde::de::Error>(
    raw: String,
) -> std::result::Result<T, E> {
    let value: T = raw.parse().map_err(|_| E::custom("invalid UUID"))?;
    if value.to_string() != raw {
        return Err(E::custom("noncanonical UUID"));
    }
    Ok(value)
}
fn canonical_id<'de, D: serde::Deserializer<'de>, T: std::str::FromStr + std::fmt::Display>(
    d: D,
) -> std::result::Result<T, D::Error> {
    parse_id(String::deserialize(d)?)
}
fn canonical_heads<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> std::result::Result<Vec<(DeviceId, u64)>, D::Error> {
    Vec::<(String, u64)>::deserialize(d)?
        .into_iter()
        .map(|(id, seq)| Ok((parse_id(id)?, seq)))
        .collect()
}

pub(crate) fn hex(value: &str, bytes: usize) -> Result<()> {
    if value.len() != bytes * 2
        || !value
            .bytes()
            .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
    {
        return Err(denied("noncanonical hex"));
    }
    Ok(())
}
fn token(s: &str) -> bool {
    !s.is_empty() && s.len() <= 512 && s.bytes().all(|c| (0x21..=0x7e).contains(&c))
}
pub(crate) fn checkpoint(cp: &Checkpoint) -> Result<()> {
    if cp.height > MAX_SAFE {
        return Err(denied("unsafe checkpoint"));
    }
    hex(&cp.tip, 32)
}
fn common(kind: KeyKind, pairing: Option<&str>, cp: &Checkpoint, index: u64) -> Result<()> {
    checkpoint(cp)?;
    if let Some(p) = pairing {
        hex(p, 32)?;
    }
    if index > MAX_SAFE || (kind == KeyKind::PairRoot && (pairing.is_none() || index != 0)) {
        return Err(denied("invalid pairing/page index"));
    }
    Ok(())
}

impl KeyRequest {
    pub fn validate(&self) -> Result<()> {
        common(
            self.kind,
            self.pairing_id.as_deref(),
            &self.checkpoint,
            self.page_index,
        )?;
        if self.sender_device_id == self.recipient_device_id
            || !(1..=64).contains(&self.limit)
            || self.snapshot_id.as_deref().is_some_and(|s| !token(s))
            || self.cursor.as_deref().is_some_and(|s| !token(s))
            || (self.page_index == 0) != self.cursor.is_none()
            || (self.page_index > 0 && self.snapshot_id.is_none())
        {
            return Err(denied("invalid key request"));
        }
        Ok(())
    }
}

impl SealedSecret {
    fn projection(&self) -> Value {
        json!([self.aad_utf8, self.ciphertext_hex, self.hpke_enc_hex])
    }
    fn validate(&self, agent: AgentId, recipient: DeviceId, name: &str) -> Result<()> {
        if self.aad_utf8 != format!("quetzalcoatl/device-secret|{agent}|{recipient}|{name}")
            || self.ciphertext_hex.len() < 32
            || !self.ciphertext_hex.len().is_multiple_of(2)
        {
            return Err(denied("invalid sealed secret binding"));
        }
        hex(&self.ciphertext_hex, self.ciphertext_hex.len() / 2)?;
        hex(&self.hpke_enc_hex, 1120)
    }
}

impl KeyPage {
    /// Unsigned response material. The transport validates and signs it.
    pub fn reply(
        request: &KeyRequest,
        snapshot_id: String,
        heads: Vec<(DeviceId, u64)>,
        items: Vec<KeyItem>,
        next_cursor: Option<String>,
    ) -> Self {
        Self {
            kind: request.kind,
            pairing_id: request.pairing_id.clone(),
            agent_id: request.agent_id,
            sender_device_id: request.recipient_device_id,
            recipient_device_id: request.sender_device_id,
            checkpoint: request.checkpoint.clone(),
            snapshot_id,
            page_index: request.page_index,
            request_cursor: request.cursor.clone(),
            heads,
            items,
            next_cursor,
            signature: String::new(),
        }
    }
    pub fn validate(&self) -> Result<()> {
        common(
            self.kind,
            self.pairing_id.as_deref(),
            &self.checkpoint,
            self.page_index,
        )?;
        if !token(&self.snapshot_id)
            || self.items.len() > MAX_PAGE_ITEMS
            || self.sender_device_id == self.recipient_device_id
            || self.request_cursor.as_deref().is_some_and(|s| !token(s))
            || self.next_cursor.as_deref().is_some_and(|s| !token(s))
            || (self.page_index == 0) != self.request_cursor.is_none()
            || (self.next_cursor.is_some()
                && (self.next_cursor == self.request_cursor || self.items.is_empty()))
            || self.heads.iter().any(|(_, seq)| *seq > MAX_SAFE)
            || self.heads.windows(2).any(|w| w[0].0 >= w[1].0)
        {
            return Err(denied("invalid key page"));
        }
        if self.kind == KeyKind::PairRoot
            && (self.items.len() != 1
                || self.next_cursor.is_some()
                || self.request_cursor.is_some())
        {
            return Err(denied("root must be exactly one terminal page"));
        }
        for item in &self.items {
            match (self.kind, item) {
                (KeyKind::Members, KeyItem::Member { xwing_pubkey, .. })
                    if xwing_pubkey.len() == 1216 => {}
                (KeyKind::Epochs, KeyItem::Epoch { epoch, sealed })
                    if (1..=MAX_SAFE).contains(epoch) =>
                {
                    sealed.validate(
                        self.agent_id,
                        self.recipient_device_id,
                        &format!("epoch-key/{epoch}"),
                    )?;
                }
                (KeyKind::EntryKeys | KeyKind::PairRoot, KeyItem::Secret(item)) => {
                    let valid = if self.kind == KeyKind::PairRoot {
                        Some(item.name.as_str())
                            == self
                                .pairing_id
                                .as_ref()
                                .map(|p| format!("pair/{p}/root"))
                                .as_deref()
                    } else {
                        item.name.strip_prefix("sea.entry-key/").is_some_and(|s| {
                            !s.is_empty()
                                && s.len() <= 256
                                && s.split('/').all(|p| {
                                    !p.is_empty()
                                        && p != "."
                                        && p != ".."
                                        && p.bytes().all(|c| {
                                            c.is_ascii_alphanumeric() || b"-_.".contains(&c)
                                        })
                                })
                        })
                    };
                    if !valid {
                        return Err(denied("unknown secret namespace"));
                    }
                    item.sealed
                        .validate(self.agent_id, self.recipient_device_id, &item.name)?;
                }
                _ => return Err(denied("item does not match key kind")),
            }
        }
        if serde_json::to_vec(self)
            .map_err(|_| denied("page encoding"))?
            .len()
            > MAX_PAGE_BYTES
        {
            return Err(denied("key page too large"));
        }
        Ok(())
    }
    /// Exact contract projection: nested items/seals are arrays, never objects.
    pub fn signing_bytes(&self, scope: &KeyScope) -> Result<Vec<u8>> {
        self.validate()?;
        if scope.agent_id != self.agent_id || scope.checkpoint != self.checkpoint {
            return Err(denied("wrong agent/checkpoint scope"));
        }
        let items: Vec<Value> = self
            .items
            .iter()
            .map(|item| match item {
                KeyItem::Member {
                    device_id,
                    ed25519_pubkey,
                    xwing_pubkey,
                } => json!([
                    device_id,
                    hex_encode(ed25519_pubkey),
                    hex_encode(xwing_pubkey)
                ]),
                KeyItem::Epoch { epoch, sealed } => json!([epoch, sealed.projection()]),
                KeyItem::Secret(item) => json!([item.name, item.sealed.projection()]),
            })
            .collect();
        serde_json::to_vec(&json!([
            "gleanit/keys-page/v1",
            hex_encode(&scope.authority),
            hex_encode(&scope.subject),
            self.kind,
            self.pairing_id,
            self.agent_id,
            self.sender_device_id,
            self.recipient_device_id,
            self.checkpoint.height,
            self.checkpoint.tip,
            self.snapshot_id,
            self.page_index,
            self.request_cursor,
            self.heads,
            items,
            self.next_cursor
        ]))
        .map_err(|_| denied("projection encoding"))
    }
    pub fn digest(&self, scope: &KeyScope) -> Result<String> {
        Ok(hex_encode(&Sha256::digest(self.signing_bytes(scope)?)))
    }
    pub fn sign(&mut self, scope: &KeyScope, identity: &DeviceIdentity) -> Result<()> {
        if identity.device_id() != self.sender_device_id {
            return Err(denied("wrong signing identity"));
        }
        self.signature = hex_encode(&identity.sign_bytes(&self.signing_bytes(scope)?)?);
        self.validate()
    }
    pub fn verify(&self, scope: &KeyScope, public_key: &[u8; 32]) -> Result<()> {
        hex(&self.signature, 64)?;
        verify_ed25519_signature(
            public_key,
            &self.signing_bytes(scope)?,
            &hex_decode_fixed::<64>("keys signature", &self.signature)?,
        )
    }
    pub(crate) fn matches(&self, req: &KeyRequest) -> Result<()> {
        if self.kind != req.kind
            || self.pairing_id != req.pairing_id
            || self.agent_id != req.agent_id
            || self.sender_device_id != req.recipient_device_id
            || self.recipient_device_id != req.sender_device_id
            || self.checkpoint != req.checkpoint
            || self.page_index != req.page_index
            || self.request_cursor != req.cursor
            || self.items.len() as u64 > req.limit
            || req
                .snapshot_id
                .as_ref()
                .is_some_and(|s| s != &self.snapshot_id)
        {
            return Err(denied("page/request mismatch"));
        }
        self.validate()
    }
}

impl PairAck {
    pub fn for_root(page: &KeyPage, scope: &KeyScope) -> Result<Self> {
        page.validate()?;
        if page.kind != KeyKind::PairRoot {
            return Err(denied("ack requires root page"));
        }
        Ok(Self {
            kind: AckKind::PairAck,
            pairing_id: page
                .pairing_id
                .clone()
                .ok_or_else(|| denied("missing pairing"))?,
            agent_id: page.agent_id,
            sender_device_id: page.recipient_device_id,
            recipient_device_id: page.sender_device_id,
            checkpoint: page.checkpoint.clone(),
            root_reply_digest: page.digest(scope)?,
            signature: String::new(),
        })
    }
    pub fn signing_bytes(&self, scope: &KeyScope) -> Result<Vec<u8>> {
        checkpoint(&self.checkpoint)?;
        hex(&self.pairing_id, 32)?;
        hex(&self.root_reply_digest, 32)?;
        if self.agent_id != scope.agent_id
            || self.checkpoint != scope.checkpoint
            || self.sender_device_id == self.recipient_device_id
        {
            return Err(denied("invalid ack scope"));
        }
        serde_json::to_vec(&json!([
            "gleanit/pair-ack/v1",
            hex_encode(&scope.authority),
            hex_encode(&scope.subject),
            self.pairing_id,
            self.agent_id,
            self.sender_device_id,
            self.recipient_device_id,
            self.checkpoint.height,
            self.checkpoint.tip,
            self.root_reply_digest
        ]))
        .map_err(|_| denied("ack encoding"))
    }
    pub fn sign(&mut self, scope: &KeyScope, identity: &DeviceIdentity) -> Result<()> {
        if identity.device_id() != self.sender_device_id {
            return Err(denied("wrong ack signer"));
        }
        self.signature = hex_encode(&identity.sign_bytes(&self.signing_bytes(scope)?)?);
        Ok(())
    }
    pub fn verify(&self, scope: &KeyScope, public_key: &[u8; 32]) -> Result<()> {
        hex(&self.signature, 64)?;
        verify_ed25519_signature(
            public_key,
            &self.signing_bytes(scope)?,
            &hex_decode_fixed::<64>("ack signature", &self.signature)?,
        )
    }
}
