//! Public metadata only. The caller supplies an independently trusted owner/agent/root
//! and the last locally retained checkpoint. A replay never establishes global freshness.
use std::collections::{BTreeMap, BTreeSet};

use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use gleanit_types::{AgentId, ArtifactId, DeviceId, Epoch, GleanItError, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::{
    AccountRootKey, DeviceIdentity, EpochKey, MemberOperation, SignedMembershipChange,
    hex_decode_fixed, hex_encode,
};

const MAX_SAFE_INTEGER: u64 = 9_007_199_254_740_991;

fn invalid() -> GleanItError {
    GleanItError::IntegrityViolation {
        detail: "invalid roster checkpoint or membership transition".into(),
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RosterEntry {
    pub height: u64,
    pub parent: String,
    pub signature: String,
    pub change: SignedMembershipChange,
    pub writer_device_id: DeviceId,
    pub epoch_key_commitment: String,
    pub writer_signature: String,
}

/// Save (height, tip) atomically on the device, scoped to the trusted root and account.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Checkpoint {
    pub height: u64,
    pub tip: String,
}

impl Default for Checkpoint {
    fn default() -> Self {
        Self {
            height: 0,
            tip: "00".repeat(32),
        }
    }
}

impl RosterEntry {
    fn message(&self, sub_hash: &[u8; 32]) -> String {
        format!(
            "gleanit/roster/v2:{}:{}:{}:{}:{}:{}:{}",
            hex_encode(sub_hash),
            self.change.agent_id,
            self.height,
            self.parent,
            hex_encode(&self.change.root_signature),
            self.writer_device_id,
            self.epoch_key_commitment
        )
    }

    fn writer_message(&self, sub_hash: &[u8; 32]) -> Result<Vec<u8>> {
        serde_json::to_vec(&(
            "gleanit/roster-writer/v1",
            hex_encode(sub_hash),
            self.change.agent_id,
            self.height,
            &self.parent,
            &self.signature,
        ))
        .map_err(|_| invalid())
    }

    /// Adds root ordering and device writer signatures to an unmodified change.
    /// Authorization against the preceding membership is checked by `verify_prefix`.
    pub fn sign(
        root: &AccountRootKey,
        writer: &DeviceIdentity,
        epoch_key: &EpochKey,
        sub_hash: &[u8; 32],
        previous: &Checkpoint,
        change: SignedMembershipChange,
    ) -> Result<Self> {
        if previous.height >= MAX_SAFE_INTEGER || change.epoch.get() > MAX_SAFE_INTEGER {
            return Err(invalid());
        }
        canonical_hex::<32>(&previous.tip)?;
        AccountRootKey::verify_membership_change(&root.verifying_key_bytes()?, &change)?;
        let mut entry = Self {
            height: previous.height.checked_add(1).ok_or_else(invalid)?,
            parent: previous.tip.clone(),
            signature: String::new(),
            change,
            writer_device_id: writer.device_id(),
            epoch_key_commitment: hex_encode(&Sha256::digest(epoch_key.as_bytes())),
            writer_signature: String::new(),
        };
        let signature =
            SigningKey::from_bytes(root.as_bytes()).sign(entry.message(sub_hash).as_bytes());
        entry.signature = hex_encode(&signature.to_bytes());
        entry.writer_signature = hex_encode(&writer.sign_bytes(&entry.writer_message(sub_hash)?)?);
        Ok(entry)
    }
}

/// Verified through a *particular* checkpoint, not a grant of a live lease or data access.
pub struct VerifiedRosterPrefix {
    pub checkpoint: Checkpoint,
    pub epoch: Epoch,
    pub active: BTreeMap<DeviceId, PublicMemberKeys>,
    /// SHA-256 commitments for every authorized epoch, never the epoch keys.
    pub epoch_key_commitments: BTreeMap<Epoch, [u8; 32]>,
}

fn canonical_hex<const N: usize>(value: &str) -> Result<[u8; N]> {
    let bytes = hex_decode_fixed::<N>("roster", value)?;
    if hex_encode(&bytes) != value {
        return Err(invalid());
    }
    Ok(bytes)
}

#[derive(Debug, PartialEq, Eq)]
pub struct PublicMemberKeys {
    pub ed25519_pubkey: [u8; 32],
    pub xwing_pubkey_blake3: ArtifactId,
}

/// Replay from genesis; a shorter chain, or a chain not containing the retained tip at
/// exactly its saved height, fails even if all signatures on the offered branch are valid.
pub fn verify_prefix(
    sub_hash: &[u8; 32],
    agent: AgentId,
    pinned_root: &[u8; 32],
    retained: &Checkpoint,
    entries: &[RosterEntry],
) -> Result<VerifiedRosterPrefix> {
    if retained.height > MAX_SAFE_INTEGER {
        return Err(invalid());
    }
    canonical_hex::<32>(&retained.tip)?;
    let root = VerifyingKey::from_bytes(pinned_root).map_err(|_| invalid())?;
    let mut head = Checkpoint::default();
    let mut seen_floor = *retained == head;
    let mut epoch = Epoch::new(1);
    let mut members: BTreeMap<DeviceId, PublicMemberKeys> = BTreeMap::new();
    let mut epoch_key_commitments = BTreeMap::new();
    let mut used_ids = BTreeSet::new();
    let mut used_keys = BTreeSet::new();
    for entry in entries {
        let c = &entry.change;
        if c.agent_id != agent
            || entry.height > MAX_SAFE_INTEGER
            || c.epoch.get() > MAX_SAFE_INTEGER
            || entry.height != head.height + 1
            || entry.parent != head.tip
        {
            return Err(invalid());
        }
        AccountRootKey::verify_membership_change(pinned_root, c)?;
        let commitment = canonical_hex::<32>(&entry.epoch_key_commitment)?;
        let sig = canonical_hex::<64>(&entry.signature)?;
        root.verify_strict(
            entry.message(sub_hash).as_bytes(),
            &Signature::from_bytes(&sig),
        )
        .map_err(|_| invalid())?;
        // Resolve the writer before applying this change. Newly added or revoked
        // identities cannot authorize themselves using their retained root.
        let writer_key = if head.height == 0 {
            if c.op != MemberOperation::AddDevice || entry.writer_device_id != c.device_id {
                return Err(invalid());
            }
            &c.ed25519_pubkey
        } else {
            &members
                .get(&entry.writer_device_id)
                .ok_or_else(invalid)?
                .ed25519_pubkey
        };
        let writer = VerifyingKey::from_bytes(writer_key).map_err(|_| invalid())?;
        writer
            .verify_strict(
                &entry.writer_message(sub_hash)?,
                &Signature::from_bytes(&canonical_hex::<64>(&entry.writer_signature)?),
            )
            .map_err(|_| invalid())?;
        let keys = PublicMemberKeys {
            ed25519_pubkey: c.ed25519_pubkey,
            xwing_pubkey_blake3: c.xwing_pubkey_blake3,
        };
        match c.op {
            MemberOperation::AddDevice => {
                if c.epoch != epoch
                    || (head.height != 0 && epoch_key_commitments.get(&epoch) != Some(&commitment))
                    || members.len() >= 16
                    || !used_ids.insert(c.device_id)
                    || !used_keys.insert(c.ed25519_pubkey)
                {
                    return Err(invalid());
                }
                let key = VerifyingKey::from_bytes(&c.ed25519_pubkey).map_err(|_| invalid())?;
                if key.is_weak() {
                    return Err(invalid());
                }
                members.insert(c.device_id, keys);
                epoch_key_commitments.insert(epoch, commitment);
            }
            MemberOperation::RevokeDevice => {
                let next_epoch = epoch.next()?;
                if next_epoch != c.epoch
                    || entry.writer_device_id == c.device_id
                    || epoch_key_commitments.values().any(|old| *old == commitment)
                    || members.len() <= 1
                    || members.remove(&c.device_id) != Some(keys)
                {
                    return Err(invalid());
                }
                epoch = next_epoch;
                epoch_key_commitments.insert(epoch, commitment);
            }
        }
        head = Checkpoint {
            height: entry.height,
            tip: hex_encode(&Sha256::digest(sig)),
        };
        seen_floor |= *retained == head;
    }
    if !seen_floor || members.is_empty() {
        return Err(invalid());
    }
    Ok(VerifiedRosterPrefix {
        checkpoint: head,
        epoch,
        active: members,
        epoch_key_commitments,
    })
}
