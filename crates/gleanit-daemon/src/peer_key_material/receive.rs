use super::*;
use gleanit_crypto::open_for_device;
use gleanit_fabric::peer_keys::{KeyItem, KeyKind, KeyPage, SealedSecret};
use gleanit_spine::AtomicPrivateBlobStore;

#[derive(Default)]
pub struct ApplyReport {
    pub installed: usize,
    pub skipped_erased: usize,
    /// Locally verified live entry references still missing a key; terminal pages
    /// do not imply completion. For epochs this counts missing authorized slots.
    pub missing: usize,
    pub needs_replay: bool,
    /// Persist before publication. Applying an epoch page never mutates the Spine ring.
    pub candidate_ring: Option<EpochKeyRing>,
    /// Verified public records to accumulate before `restore_candidate`.
    pub members: Vec<DevicePublicRecord>,
}

/// Apply an already channel-verified page while holding the single Spine writer.
/// All fallible validation/reads precede the single atomic entry-key transaction.
pub fn apply_page<S: AtomicPrivateBlobStore>(
    spine: &mut SpineEngine<S>,
    material: &VerifiedMaterial,
    scope: &KeyScope,
    page: &KeyPage,
) -> Result<ApplyReport> {
    material.source(spine, scope)?;
    if page.agent_id != scope.agent_id
        || page.checkpoint != scope.checkpoint
        || page.recipient_device_id != spine.local_device().device_id()
        || !material.roster.active.contains_key(&page.sender_device_id)
    {
        return Err(invalid("page source/recipient binding mismatch"));
    }
    material.member(&spine.local_device().public_record())?;
    page.validate()?;
    match page.kind {
        KeyKind::EntryKeys => apply_entries(spine, page),
        KeyKind::Epochs => apply_epochs(spine, material, page),
        KeyKind::Members => {
            let mut members = vec![];
            let mut seen = BTreeSet::new();
            for item in &page.items {
                let KeyItem::Member {
                    device_id,
                    ed25519_pubkey,
                    xwing_pubkey,
                } = item
                else {
                    return Err(invalid("invalid member item"));
                };
                let record = DevicePublicRecord {
                    device_id: *device_id,
                    ed25519_pubkey: *ed25519_pubkey,
                    xwing_pubkey: xwing_pubkey.clone(),
                };
                material.member(&record)?;
                if !seen.insert(*device_id) {
                    return Err(invalid("duplicate member item"));
                }
                members.push(record);
            }
            Ok(ApplyReport {
                members,
                ..Default::default()
            })
        }
        KeyKind::PairRoot => Err(invalid("root requires explicit pin validation")),
    }
}

pub(super) fn open_key(
    agent: AgentId,
    device: &gleanit_crypto::DeviceIdentity,
    name: &str,
    sealed: &SealedSecret,
) -> Result<Zeroizing<[u8; 32]>> {
    let raw = Zeroizing::new(open_for_device(
        agent,
        device,
        name,
        &sealed.clone().into(),
    )?);
    let mut key = Zeroizing::new([0; 32]);
    if raw.len() != 32 {
        return Err(invalid("secret must contain exactly 32 bytes"));
    }
    key.copy_from_slice(&raw);
    Ok(key)
}
fn apply_entries<S: AtomicPrivateBlobStore>(
    spine: &mut SpineEngine<S>,
    page: &KeyPage,
) -> Result<ApplyReport> {
    // Entry keys wait for history/tombstones. Public members and committed epoch
    // keys must arrive first so a fresh peer can decrypt that history's packs.
    for (device, seq) in &page.heads {
        if spine
            .store()
            .device_chain_head(*device)?
            .is_none_or(|(local, _)| local < *seq)
        {
            return Err(invalid("history_pending"));
        }
    }
    let refs = references(spine)?;
    let erased: BTreeSet<_> = gleanit_ewave::journal::erased_entries(spine)?
        .into_iter()
        .map(|(layer, id)| gleanit_ewave::journal::entry_key_blob_name(layer, &id))
        .collect();
    let mut report = ApplyReport::default();
    let mut pending = BTreeMap::<String, Zeroizing<String>>::new();
    let mut seen = BTreeSet::new();
    for item in &page.items {
        let KeyItem::Secret(item) = item else {
            return Err(invalid("invalid entry item"));
        };
        if !seen.insert(&item.name) {
            return Err(invalid("duplicate entry item"));
        }
        // A permanent tombstone wins even over a delayed valid envelope. Never
        // consult or recreate a tombstoned blob; journal resync destroys old keys.
        if erased.contains(&item.name) {
            report.skipped_erased += 1;
            continue;
        }
        if !refs.contains(&item.name) {
            return Err(invalid("unknown entry reference"));
        }
        let theirs = EntryKey::from_bytes(&Zeroizing::new(open_for_device(
            spine.agent_id(),
            spine.local_device(),
            &item.name,
            &item.sealed.clone().into(),
        )?))?;
        // 两边各写过同一编号的条目时，两把钥匙都留下。
        let merged = match entry_key(spine, &item.name)? {
            None => Some(theirs),
            Some(mut ours) => ours.merge(&theirs).then_some(ours),
        };
        if let Some(key) = merged {
            pending.insert(item.name.clone(), Zeroizing::new(key.to_hex()));
        }
    }
    for name in &refs {
        if !pending.contains_key(name) && entry_key(spine, name)?.is_none() {
            report.missing += 1;
        }
    }
    report.installed = pending.len();
    report.needs_replay = !pending.is_empty();
    if !pending.is_empty() {
        let blobs: Vec<_> = pending
            .iter()
            .map(|(name, key)| (name.as_str(), key.as_str()))
            .collect();
        spine.store_mut().put_private_blobs_atomically(&blobs)?;
    }
    Ok(report)
}
fn apply_epochs<S: MaterializedStore>(
    spine: &SpineEngine<S>,
    material: &VerifiedMaterial,
    page: &KeyPage,
) -> Result<ApplyReport> {
    let mut ring = spine.epoch_ring().clone();
    // Public membership must be restored first; keys cannot advance its epoch.
    if ring.current_epoch() != material.roster.epoch
        || ring.membership_log()
            != material
                .entries
                .iter()
                .map(|e| e.change.clone())
                .collect::<Vec<_>>()
    {
        return Err(invalid("members_pending"));
    }
    let mut report = ApplyReport::default();
    let mut seen = BTreeSet::new();
    for item in &page.items {
        let KeyItem::Epoch { epoch, sealed } = item else {
            return Err(invalid("invalid epoch item"));
        };
        if !seen.insert(*epoch) {
            return Err(invalid("duplicate epoch item"));
        }
        let key = open_key(
            spine.agent_id(),
            spine.local_device(),
            &format!("epoch-key/{epoch}"),
            sealed,
        )?;
        let epoch = Epoch::new(*epoch);
        material.commitment(epoch, &key)?;
        if ring.epoch_key(epoch).is_none() {
            report.installed += 1;
        }
        ring.insert_epoch_key(epoch, EpochKey::from_bytes(*key))?;
    }
    for epoch in material.roster.epoch_key_commitments.keys() {
        if let Some(key) = ring.epoch_key(*epoch) {
            material.commitment(*epoch, key.as_bytes())?;
        } else {
            report.missing += 1;
        }
    }
    report.needs_replay = report.installed > 0;
    report.candidate_ring = Some(ring);
    Ok(report)
}
