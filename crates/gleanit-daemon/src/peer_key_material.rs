//! Borrowed, Agent-bound material for the restricted peer key channel.
//!
//! The controller holds its single-writer lock for each call, supplies the current
//! verified checkpoint, and rechecks live authorization through `PeerKeyChannel`.
//! Pages passed to `apply_page` MUST already have passed that channel's TLS,
//! signature, scope and pending-request checks. This module never opens a database,
//! unlocks a root, changes account state, or publishes an epoch ring. Persist a
//! returned candidate before publishing it; resync whenever `needs_replay` is set.

mod receive;
mod root;
mod send;
pub use receive::{ApplyReport, apply_page};
pub use root::{ApprovedPair, PreparedPairRoot, open_pair_root, prepare_pair_root};
pub use send::PageBuilder;

use gleanit_crypto::{
    DevicePublicRecord, EpochKey, EpochKeyRing, hex_decode_fixed,
    roster::{Checkpoint, RosterEntry, VerifiedRosterPrefix, verify_prefix},
};
use gleanit_fabric::peer_keys::KeyScope;
use gleanit_spine::{MaterializedStore, SpineEngine};
use gleanit_types::{AgentId, ArtifactId, DeviceId, Epoch, GleanItError, Result};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use zeroize::Zeroizing;

/// Fixed provenance of the actual local Spine, not the remote target hint.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SourceBinding {
    pub authority: [u8; 32],
    pub subject: [u8; 32],
    pub agent_id: AgentId,
    pub root: [u8; 32],
}

/// Complete v2 chain verified against an independently pinned root and checkpoint.
pub struct VerifiedMaterial {
    binding: SourceBinding,
    entries: Vec<RosterEntry>,
    roster: VerifiedRosterPrefix,
}
impl VerifiedMaterial {
    pub fn new(
        binding: SourceBinding,
        checkpoint: Checkpoint,
        entries: Vec<RosterEntry>,
    ) -> Result<Self> {
        let roster = verify_prefix(
            &binding.subject,
            binding.agent_id,
            &binding.root,
            &checkpoint,
            &entries,
        )?;
        if roster.checkpoint != checkpoint {
            return Err(invalid("checkpoint must be the verified chain tip"));
        }
        Ok(Self {
            binding,
            entries,
            roster,
        })
    }

    fn scope(&self, scope: &KeyScope) -> Result<()> {
        if scope.authority != self.binding.authority
            || scope.subject != self.binding.subject
            || scope.agent_id != self.binding.agent_id
            || scope.checkpoint != self.roster.checkpoint
        {
            return Err(invalid("source_binding_mismatch"));
        }
        Ok(())
    }

    fn source<S: MaterializedStore>(&self, spine: &SpineEngine<S>, scope: &KeyScope) -> Result<()> {
        self.scope(scope)?;
        // Only public identity is inspected before the provenance gate. In particular
        // a pre-adoption joiner cannot relabel its original Spine as the target.
        if spine.agent_id() != self.binding.agent_id
            || spine.epoch_ring().root_verifying_key() != &self.binding.root
        {
            return Err(invalid("source_binding_mismatch"));
        }
        Ok(())
    }

    fn member(&self, record: &DevicePublicRecord) -> Result<()> {
        let expected = self
            .roster
            .active
            .get(&record.device_id)
            .ok_or_else(|| invalid("inactive member"))?;
        if record.xwing_pubkey.len() != 1216
            || record.ed25519_pubkey != expected.ed25519_pubkey
            || ArtifactId::from_bytes(*blake3::hash(&record.xwing_pubkey).as_bytes())
                != expected.xwing_pubkey_blake3
        {
            return Err(invalid("member public key digest mismatch"));
        }
        Ok(())
    }

    fn commitment(&self, epoch: Epoch, key: &[u8; 32]) -> Result<()> {
        if self.roster.epoch_key_commitments.get(&epoch) != Some(&sha(key)) {
            return Err(invalid("epoch commitment mismatch"));
        }
        Ok(())
    }

    /// Rebuild only from a complete verified public roster. No synthetic genesis.
    /// The controller accumulates verified member pages before calling this, then
    /// persists the returned candidate before replacing the live ring.
    pub fn restore_candidate(
        &self,
        records: &[DevicePublicRecord],
        keys: BTreeMap<Epoch, EpochKey>,
    ) -> Result<EpochKeyRing> {
        let mut seen = BTreeSet::new();
        for record in records {
            self.member(record)?;
            if !seen.insert(record.device_id) {
                return Err(invalid("duplicate member"));
            }
        }
        if seen.len() != self.roster.active.len() {
            return Err(invalid("members_pending"));
        }
        for (epoch, key) in &keys {
            self.commitment(*epoch, key.as_bytes())?;
        }
        EpochKeyRing::restore_verified(
            self.binding.agent_id,
            self.binding.root,
            records,
            self.entries
                .iter()
                .map(|entry| entry.change.clone())
                .collect(),
            keys,
        )
    }
}

fn invalid(detail: &str) -> GleanItError {
    GleanItError::IntegrityViolation {
        detail: detail.into(),
    }
}
fn sha(bytes: &[u8]) -> [u8; 32] {
    Sha256::digest(bytes).into()
}
fn entry_key<S: MaterializedStore>(
    spine: &SpineEngine<S>,
    name: &str,
) -> Result<Option<Zeroizing<[u8; 32]>>> {
    spine
        .store()
        .get_private_blob(name)?
        .map(|raw| {
            let raw = Zeroizing::new(raw);
            hex_decode_fixed::<32>("entry key", raw.trim()).map(Zeroizing::new)
        })
        .transpose()
}
fn references<S: MaterializedStore>(spine: &SpineEngine<S>) -> Result<BTreeSet<String>> {
    Ok(gleanit_ewave::journal::entry_key_references(spine)?
        .into_iter()
        .map(|(layer, id)| gleanit_ewave::journal::entry_key_blob_name(layer, &id))
        .collect())
}
fn heads<S: MaterializedStore>(spine: &SpineEngine<S>) -> Result<Vec<(DeviceId, u64)>> {
    let mut heads = BTreeMap::new();
    for (device, _) in spine.store().list_device_pubkeys()? {
        if let Some((seq, _)) = spine.store().device_chain_head(device)? {
            heads.insert(device, seq);
        }
    }
    Ok(heads.into_iter().collect())
}
