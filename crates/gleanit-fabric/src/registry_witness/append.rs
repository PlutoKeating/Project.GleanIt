use super::{LocalMembership, RegistryWitness, denied, metadata, unavailable};
use gleanit_crypto::{
    MemberOperation, SignedMembershipChange,
    roster::{RosterEntry, verify_prefix},
};
use gleanit_types::{AgentId, ArtifactId, DeviceId, Epoch, Result};
use serde::{Deserialize, Deserializer, de::Error};
use std::{str::FromStr, time::Instant};

// Decode directly into typed structs. Serde's struct visitor rejects duplicate
// fields (including escaped names) before they can be lost in a Value/map. Every
// nested object has an explicit schema, without flatten or tagged-enum buffering.
#[derive(Deserialize)]
#[serde(remote = "Self", deny_unknown_fields)]
pub(super) struct WireEntry {
    pub height: u64,
    pub parent: String,
    pub signature: String,
    pub change: WireChange,
    #[serde(deserialize_with = "canonical")]
    writer_device_id: DeviceId,
    epoch_key_commitment: String,
    writer_signature: String,
}
super::object::object_deserialize!(WireEntry);

#[derive(Deserialize)]
#[serde(remote = "Self", deny_unknown_fields)]
pub(super) struct WireChange {
    #[serde(deserialize_with = "canonical")]
    agent_id: AgentId,
    epoch: Epoch,
    op: MemberOperation,
    #[serde(deserialize_with = "canonical")]
    device_id: DeviceId,
    ed25519_pubkey: [u8; 32],
    #[serde(deserialize_with = "canonical")]
    xwing_pubkey_blake3: ArtifactId,
    pub root_signature: Vec<u8>,
}
super::object::object_deserialize!(WireChange);

fn canonical<'de, D: Deserializer<'de>, T: FromStr + ToString>(
    d: D,
) -> std::result::Result<T, D::Error> {
    let text = String::deserialize(d)?;
    let value: T = text
        .parse()
        .map_err(|_| D::Error::custom("invalid registry identifier"))?;
    if value.to_string() != text {
        return Err(D::Error::custom("noncanonical registry identifier"));
    }
    Ok(value)
}

impl From<WireEntry> for RosterEntry {
    fn from(e: WireEntry) -> Self {
        let c = e.change;
        Self {
            height: e.height,
            parent: e.parent,
            signature: e.signature,
            writer_device_id: e.writer_device_id,
            epoch_key_commitment: e.epoch_key_commitment,
            writer_signature: e.writer_signature,
            change: SignedMembershipChange {
                agent_id: c.agent_id,
                epoch: c.epoch,
                op: c.op,
                device_id: c.device_id,
                ed25519_pubkey: c.ed25519_pubkey,
                xwing_pubkey_blake3: c.xwing_pubkey_blake3,
                root_signature: c.root_signature,
            },
        }
    }
}

#[derive(Debug, Deserialize, PartialEq, Eq)]
#[serde(remote = "Self", deny_unknown_fields)]
pub struct AppendReceipt {
    pub height: u64,
    pub tip: String,
    pub freshness: String,
}
super::object::object_deserialize!(AppendReceipt);

impl RegistryWitness {
    /// Send an already persisted signed intent exactly once, without rebuilding
    /// bytes or installing any key. Refresh and inspect the chain to confirm the
    /// winner. A transport error has unknown outcome; the caller owns exact retry.
    pub async fn append_exact(&self, original_bytes: &[u8]) -> Result<AppendReceipt> {
        let _guard = self.refresh_lock.lock().await;
        let result = self.append_inner(original_bytes).await;
        if let Err(ref error) = result
            && !matches!(error, gleanit_types::GleanItError::PermissionDenied { detail } if detail == "registry conflict")
        {
            self.withdraw()?;
        }
        result
    }

    async fn append_inner(&self, bytes: &[u8]) -> Result<AppendReceipt> {
        if bytes.len() > 4096 {
            return Err(denied("registry append too large"));
        }
        let entry: RosterEntry = serde_json::from_slice::<WireEntry>(bytes)
            .map_err(|_| denied("invalid registry append"))?
            .into();
        let snapshot = self
            .snapshot
            .read()
            .map_err(|_| unavailable())?
            .as_ref()
            .filter(|(until, _)| Instant::now() < *until)
            .map(|(_, snapshot)| snapshot.clone())
            .ok_or_else(|| denied("registry refresh required"))?;
        let (root, retained) = self.pins.load(&self.sub, self.agent)?;
        if snapshot.membership != LocalMembership::Active
            || root != self.local_root
            || retained != snapshot.verified.checkpoint
            || entry.writer_device_id != self.device.device_id()
            || entry.parent != retained.tip
            || Some(entry.height) != retained.height.checked_add(1)
        {
            return Err(denied("unconfirmed registry append"));
        }
        let mut entries = snapshot.entries.to_vec();
        entries.push(entry);
        let verified = verify_prefix(&self.sub, self.agent, &root, &retained, &entries)?;
        let receipt: AppendReceipt = metadata(
            self.http
                .post(format!("{}/roster", self.base))
                .bearer_auth(self.access()?.as_str())
                .header(reqwest::header::CONTENT_TYPE, "application/json")
                .body(bytes.to_vec()),
            4096,
        )
        .await?;
        if receipt.height != verified.checkpoint.height
            || receipt.tip != verified.checkpoint.tip
            || receipt.freshness != "global_latest_unknown"
        {
            return Err(denied("invalid registry append receipt"));
        }
        Ok(receipt)
    }
}
