//! ACK-only checkpoint extension. Never moves directories or installs identity,
//! membership, epoch keys, a new approval, or a renewed permit.
use super::*;
use crate::pair_adopt::candidate::validate_root_reply;
use gleanit_crypto::roster::{Checkpoint, RosterEntry, VerifiedRosterPrefix, verify_prefix};
use sha2::{Digest, Sha256};

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct AckEvidence {
    pub(super) entries: Vec<RosterEntry>,
    root_page: KeyPage,
    verified_at: u64,
}
impl AckEvidence {
    pub(super) fn verify(
        &self,
        journal: &Journal,
        device: &DeviceIdentity,
    ) -> Result<ConfirmedPair> {
        if self.verified_at < journal.approved_at {
            return Err(invalid("ACK predates original approval"));
        }
        let original = journal.pair()?;
        let current = original.extend(&self.entries, self.verified_at)?;
        let height = usize::try_from(self.root_page.checkpoint.height)
            .map_err(|_| invalid("ACK checkpoint range"))?;
        let prefix = self
            .entries
            .get(..height)
            .ok_or_else(|| invalid("root reply checkpoint absent from chain"))?;
        let reply_pair = original.extend(prefix, self.verified_at)?;
        if reply_pair.scope().checkpoint != self.root_page.checkpoint {
            return Err(invalid("root reply checkpoint fork"));
        }
        if self.root_page.items != journal.pages.root.items {
            return Err(invalid("root retry changed ciphertext"));
        }
        validate_root_reply(&reply_pair, device, &self.root_page)?;
        Ok(current)
    }
}

fn account_bound(journal: &Journal, account: &AccountSession) -> Result<()> {
    let status = account
        .status()
        .map_err(|_| invalid("account unavailable"))?;
    if status.state != SessionState::Ready
        || status.subject_hash != Some(journal.approval.scope.subject_hash)
        || account.profile().config.authority_binding_digest()
            != journal.approval.scope.authority_digest
    {
        return Err(invalid("account binding mismatch"));
    }
    Ok(())
}
fn live(journal: &Journal) -> Result<()> {
    let now = now_unix_ms();
    if now < journal.approved_at || now >= journal.approval.invitation.expires_at {
        return Err(invalid("pairing_expired"));
    }
    Ok(())
}
fn floor(
    pair: &ConfirmedPair,
    entries: &[RosterEntry],
    retained: &Checkpoint,
) -> Result<VerifiedRosterPrefix> {
    let scope = pair.scope();
    verify_prefix(
        &scope.subject,
        scope.agent_id,
        &pair.root,
        retained,
        entries,
    )
}
fn installed(
    home: &Path,
    device: &DeviceIdentity,
    pair: &ConfirmedPair,
    entries: &[RosterEntry],
    original: &[RosterEntry],
) -> Result<()> {
    let (agent, actual, root) = read_peer_identity(home)?;
    if agent != pair.scope().agent_id
        || actual.public_record() != device.public_record()
        || root != pair.root
    {
        return Err(invalid("installed identity mismatch"));
    }
    let ring = crate::fabric::restore_ring_from_log_optional(
        home,
        agent,
        root,
        actual.public_record(),
        None,
    )?;
    // The original committed installation is the lower bound. A shorter, valid
    // history can omit our own Add while still retaining the same epoch key.
    if ring.membership_log().len() < original.len()
        || !original
            .iter()
            .zip(ring.membership_log())
            .all(|(entry, change)| &entry.change == change)
    {
        return Err(invalid("installed membership predates original adoption"));
    }
    if ring.active_devices().get(&actual.device_id()) != Some(&actual.public_record()) {
        return Err(invalid("installed local device is not active"));
    }
    // Later legitimate prefixes remain allowed without installing every Add.
    if ring.membership_log().len() > entries.len()
        || !ring
            .membership_log()
            .iter()
            .zip(entries)
            .all(|(change, entry)| change == &entry.change)
    {
        return Err(invalid("installed membership is outside ACK history"));
    }
    let roster = floor(pair, entries, &pair.scope().checkpoint)?;
    if ring.current_epoch() != roster.epoch || ring.current_epoch_key().is_none() {
        return Err(invalid("keys_pending"));
    }
    for (epoch, commitment) in &roster.epoch_key_commitments {
        if let Some(key) = ring.epoch_key(*epoch)
            && <[u8; 32]>::from(Sha256::digest(key.as_bytes())) != *commitment
        {
            return Err(invalid("installed epoch commitment mismatch"));
        }
    }
    Ok(())
}

/// Caller holds the unique home lifecycle lock and uses its existing account
/// session/runtime. `entries` is the complete v2 history, not a trusted height.
/// Both original parties must remain active at the reply and latest proven tip.
/// This only acknowledges an already committed installation; it never re-Adds.
pub async fn acknowledge_adoption_with_history(
    home: &Path,
    account: &AccountSession,
    channel: &mut PeerKeyChannel,
    root_page: &KeyPage,
    entries: &[RosterEntry],
) -> Result<AdoptionStatus> {
    let (mut journal, device) = load(home)?.ok_or_else(|| invalid("adoption missing"))?;
    if !matches!(
        journal.phase,
        AdoptionPhase::Committed | AdoptionPhase::Acked
    ) {
        return Err(invalid("ACK requires committed adoption"));
    }
    account_bound(&journal, account)?;
    live(&journal)?;
    let mut evidence = AckEvidence {
        entries: entries.to_vec(),
        root_page: root_page.clone(),
        verified_at: now_unix_ms(),
    };
    let current = evidence.verify(&journal, &device)?;
    if let Some(previous) = &journal.ack {
        let previous_pair = previous.verify(&journal, &device)?;
        floor(&current, entries, &previous_pair.scope().checkpoint)?;
        let height = usize::try_from(root_page.checkpoint.height)
            .map_err(|_| invalid("ACK checkpoint range"))?;
        floor(&current, &entries[..height], &previous.root_page.checkpoint)?;
    }
    installed(home, &device, &current, entries, &journal.approval.entries)?;
    let pins = account
        .pin_store()
        .map_err(|_| invalid("account pin unavailable"))?;
    let scope = current.scope();
    let (root, retained) = pins.load(&scope.subject, scope.agent_id)?;
    if root != current.root {
        return Err(invalid("account pin root mismatch"));
    }
    floor(&current, entries, &retained)?;
    // Validate every binding and local key before making any pin mutation.
    live(&journal)?;
    if retained != scope.checkpoint {
        pins.advance(
            &scope.subject,
            scope.agent_id,
            &root,
            &retained,
            &scope.checkpoint,
        )?;
    }
    if pins.load(&scope.subject, scope.agent_id)? != (root, scope.checkpoint.clone()) {
        return Err(invalid("ACK pin changed during preparation"));
    }
    live(&journal)?;
    channel.acknowledge_root(root_page).await?;
    // An ACK receipt must not endorse a concurrently changed account, known pin
    // or expired permit. Persist the exact checked reply only after delivery.
    account_bound(&journal, account)?;
    live(&journal)?;
    if pins.load(&scope.subject, scope.agent_id)? != (root, scope.checkpoint) {
        return Err(invalid("ACK pin changed during delivery"));
    }
    evidence.verified_at = now_unix_ms();
    evidence.verify(&journal, &device)?;
    journal.ack = Some(evidence);
    journal.phase = AdoptionPhase::Acked;
    save(home, &journal, &device)?;
    Ok(journal.status())
}
