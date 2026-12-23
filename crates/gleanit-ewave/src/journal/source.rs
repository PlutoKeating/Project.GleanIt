//! 来源账本：只从签名 sea.change 重建；本地 cache/cursor 不参与去重或删除裁决。
use std::collections::{BTreeMap, BTreeSet};

use gleanit_crypto::{hex_decode, hex_decode_fixed};
use gleanit_spine::{CommittedAppend, MaterializedStore, SpineEngine, SpineEvent};
use gleanit_types::{ArtifactId, DeviceId, GleanItError, Result};
use serde::{Deserialize, Serialize};

use super::{SEA_CHANGE_KIND, SeaChangeEvent, SeaDelta, SeaLayer};

#[derive(Clone, Copy, Debug)]
pub enum IdDomain {
    Namespace,
    Batch,
    Lane,
    Event,
    Aggregate,
    Object,
    Entry,
}
impl IdDomain {
    fn label(self) -> &'static str {
        match self {
            Self::Namespace => "namespace",
            Self::Batch => "batch",
            Self::Lane => "lane",
            Self::Event => "event",
            Self::Aggregate => "aggregate",
            Self::Object => "object",
            Self::Entry => "entry",
        }
    }
}

/// 对不含代次/token 的稳定身份做有域分隔、长度编码的散列。调用方负责授权与原始身份选择。
pub fn opaque_id(domain: IdDomain, parts: &[&str]) -> String {
    let mut hash = blake3::Hasher::new_derive_key("gleanit/sea-source-identity/v1");
    hash.update(domain.label().as_bytes());
    for part in parts {
        hash.update(&(part.len() as u64).to_be_bytes());
        hash.update(part.as_bytes());
    }
    format!("{}:{}", domain.label(), hash.finalize().to_hex())
}

pub(super) fn integrity(detail: &str) -> GleanItError {
    GleanItError::IntegrityViolation {
        detail: detail.into(),
    }
}
fn hex_digest(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}
fn valid_id(value: &str, domain: IdDomain) -> bool {
    value
        .strip_prefix(domain.label())
        .and_then(|v| v.strip_prefix(':'))
        .is_some_and(hex_digest)
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EntryRef {
    pub layer: SeaLayer,
    pub id: String,
}

/// 来源签名 metadata 的条目 ID 只能是域分隔的不透明标识。
/// 普通 journal 的 EntryRef 保持原来的宿主 ID，不作迁移。
///
/// ```compile_fail
/// use gleanit_ewave::journal::{SeaLayer, source::SourceEntryRef};
/// let invalid = SourceEntryRef { layer: SeaLayer::Memory, id: "raw-subject".into() };
/// ```
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct SourceEntryRef {
    pub layer: SeaLayer,
    id: String,
}
impl SourceEntryRef {
    pub fn from_parts(layer: SeaLayer, parts: &[&str]) -> Self {
        Self {
            layer,
            id: opaque_id(IdDomain::Entry, parts),
        }
    }
    pub fn id(&self) -> &str {
        &self.id
    }
    fn entry_ref(&self) -> EntryRef {
        EntryRef {
            layer: self.layer,
            id: self.id.clone(),
        }
    }
}
impl<'de> Deserialize<'de> for SourceEntryRef {
    fn deserialize<D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> std::result::Result<Self, D::Error> {
        let entry = EntryRef::deserialize(deserializer)?;
        if !valid_id(&entry.id, IdDomain::Entry) {
            return Err(serde::de::Error::custom("source entry ID must be opaque"));
        }
        Ok(Self {
            layer: entry.layer,
            id: entry.id,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Disposition {
    Applied,
    Observed,
    SourceDeleted,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SourceReceipt {
    pub event_key: String,
    pub aggregate_key: String,
    pub revision: u64,
    pub digest: String,
    pub source_object: String,
    pub entries: Vec<SourceEntryRef>,
    pub disposition: Disposition,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SourceBatch {
    pub version: u32,
    pub namespace: String,
    pub batch_id: String,
    pub cursor_lane: String,
    pub from: u64,
    pub to: u64,
    pub receipts: Vec<SourceReceipt>,
}
impl SourceBatch {
    pub fn validate(&self) -> Result<()> {
        if self.version != 1
            || self.from > self.to
            || self.receipts.len() > 1024
            || !valid_id(&self.namespace, IdDomain::Namespace)
            || !valid_id(&self.batch_id, IdDomain::Batch)
            || !valid_id(&self.cursor_lane, IdDomain::Lane)
        {
            return Err(integrity(
                "invalid source batch version, identity or cursor",
            ));
        }
        let mut events = BTreeSet::new();
        let mut revisions = BTreeSet::new();
        for receipt in &self.receipts {
            if !valid_id(&receipt.event_key, IdDomain::Event)
                || !valid_id(&receipt.aggregate_key, IdDomain::Aggregate)
                || !valid_id(&receipt.source_object, IdDomain::Object)
                || !hex_digest(&receipt.digest)
                || receipt.entries.len() > 1024
                || !events.insert(&receipt.event_key)
                || !revisions.insert((&receipt.aggregate_key, receipt.revision))
                || (receipt.disposition == Disposition::Observed && !receipt.entries.is_empty())
            {
                return Err(integrity("invalid or duplicate source receipt"));
            }
            let mut entries = BTreeSet::new();
            for entry in &receipt.entries {
                if !matches!(entry.layer, SeaLayer::Memory | SeaLayer::Episode)
                    || !valid_id(&entry.id, IdDomain::Entry)
                    || !entries.insert(entry)
                {
                    return Err(integrity("invalid source entry reference"));
                }
            }
        }
        Ok(())
    }

    /// 本地可删缓存的精确名称；不包含正文或凭据。
    pub fn cache_keys(&self, device: DeviceId) -> (String, String) {
        let suffix = format!("{}/{device}/{}", self.namespace, self.cursor_lane);
        (
            format!("sea.source/v1/cache/{suffix}"),
            format!("sea.source/v1/cursor/{suffix}"),
        )
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SourceState {
    batches: BTreeMap<(String, String), AcceptedBatch>,
    events: BTreeMap<(String, String), (SourceReceipt, CommittedAppend)>,
    revisions: BTreeMap<(String, String, u64), SourceReceipt>,
    cursors: BTreeMap<(String, String, DeviceId), u64>,
    owners: BTreeMap<EntryRef, (String, String)>,
    deleted_sources: BTreeSet<(String, String)>,
    pub(super) seen_entries: BTreeSet<EntryRef>,
    pub(super) tombstones: BTreeSet<EntryRef>,
    receipt_effects: BTreeMap<(String, String), SealedEffects>,
    applied_deltas: BTreeMap<ArtifactId, BTreeSet<usize>>,
}

/// Compare parsed operations and decoded sealed bytes, never a claimed digest
/// or decryptability. JSON field order/escaping and hex case are immaterial.
/// Fresh encryption (even of equal plaintext) is a different signed effect;
/// retries must retain the original sealed operation. This remains decidable
/// after permanent key deletion, without persisting plaintext commitments.
#[derive(Clone, Debug, PartialEq, Eq)]
enum SealedEffect {
    Put {
        nonce: [u8; 24],
        ciphertext: Vec<u8>,
    },
    Remove,
}
type SealedEffects = BTreeMap<EntryRef, SealedEffect>;
type ReceiptEffects = (SealedEffects, BTreeSet<usize>);

/// Rebuilt from the first accepted signed envelope, including its omissions.
/// A receipt's original effects may have been carried by an earlier batch.
#[derive(Clone, Debug, PartialEq, Eq)]
struct AcceptedBatch {
    batch: SourceBatch,
    receipt: CommittedAppend,
    carried_effects: Vec<SealedEffects>,
}

impl SourceState {
    pub(super) fn is_source_event(&self, event: ArtifactId) -> bool {
        self.applied_deltas.contains_key(&event)
    }
    pub(super) fn applies_delta(&self, event: ArtifactId, index: usize) -> bool {
        self.applied_deltas
            .get(&event)
            .is_none_or(|indices| indices.contains(&index))
    }
    pub fn cursor(&self, namespace: &str, lane: &str, device: DeviceId) -> u64 {
        self.cursors
            .get(&(namespace.into(), lane.into(), device))
            .copied()
            .unwrap_or(0)
    }
    pub fn receipt(&self, namespace: &str, batch: &str) -> Option<&CommittedAppend> {
        self.batches
            .get(&(namespace.into(), batch.into()))
            .map(|accepted| &accepted.receipt)
    }
    pub fn erased_entries(&self) -> &BTreeSet<EntryRef> {
        &self.tombstones
    }
    pub fn source_deleted(&self, namespace: &str, object: &str) -> bool {
        self.deleted_sources
            .contains(&(namespace.into(), object.into()))
    }
    pub fn entries_for(&self, namespace: &str, object: &str) -> Vec<EntryRef> {
        self.owners
            .iter()
            .filter(|(_, owner)| owner.0 == namespace && owner.1 == object)
            .map(|(entry, _)| entry.clone())
            .collect()
    }

    /// 检查所有冲突后才返回幂等命中，不能让第一个重复掩盖后面的冲突。
    pub(super) fn duplicate(&self, batch: &SourceBatch) -> Result<Option<CommittedAppend>> {
        batch.validate()?;
        for receipt in &batch.receipts {
            if let Some((old, _)) = self
                .events
                .get(&(batch.namespace.clone(), receipt.event_key.clone()))
                && old != receipt
            {
                return Err(integrity("source event identity conflict"));
            }
            if let Some(old) = self.revisions.get(&(
                batch.namespace.clone(),
                receipt.aggregate_key.clone(),
                receipt.revision,
            )) && old != receipt
            {
                return Err(integrity("source aggregate revision conflict"));
            }
        }
        if let Some(accepted) = self
            .batches
            .get(&(batch.namespace.clone(), batch.batch_id.clone()))
        {
            if &accepted.batch != batch {
                return Err(integrity("source batch identity conflict"));
            }
            return Ok(Some(accepted.receipt.clone()));
        }
        if !batch.receipts.is_empty()
            && batch.receipts.iter().all(|r| {
                self.events
                    .contains_key(&(batch.namespace.clone(), r.event_key.clone()))
            })
        {
            return Ok(batch
                .receipts
                .first()
                .and_then(|r| {
                    self.events
                        .get(&(batch.namespace.clone(), r.event_key.clone()))
                })
                .map(|(_, p)| p.clone()));
        }
        Ok(None)
    }

    pub(super) fn validate_new(&self, batch: &SourceBatch, device: DeviceId) -> Result<()> {
        if self.cursor(&batch.namespace, &batch.cursor_lane, device) != batch.from {
            return Err(integrity("source cursor conflict"));
        }
        for receipt in &batch.receipts {
            if self
                .events
                .contains_key(&(batch.namespace.clone(), receipt.event_key.clone()))
            {
                continue;
            }
            if self.source_deleted(&batch.namespace, &receipt.source_object) {
                return Err(integrity("source identity is permanently deleted"));
            }
            if receipt
                .entries
                .iter()
                .any(|entry| self.tombstones.contains(&entry.entry_ref()))
            {
                return Err(integrity("source entry is permanently deleted"));
            }
            if self
                .revisions
                .keys()
                .any(|(namespace, aggregate, revision)| {
                    namespace == &batch.namespace
                        && aggregate == &receipt.aggregate_key
                        && *revision >= receipt.revision
                })
            {
                return Err(integrity("source revision is not newer"));
            }
        }
        Ok(())
    }

    pub(super) fn allowed_puts(&self, batch: &SourceBatch) -> BTreeSet<EntryRef> {
        batch
            .receipts
            .iter()
            .filter(|r| {
                r.disposition == Disposition::Applied
                    && !self
                        .events
                        .contains_key(&(batch.namespace.clone(), r.event_key.clone()))
            })
            .flat_map(|r| r.entries.iter().map(SourceEntryRef::entry_ref))
            .collect()
    }

    pub(super) fn reduce(
        &mut self,
        batch: &SourceBatch,
        event: &SpineEvent,
        deltas: &[SeaDelta],
    ) -> Result<()> {
        // Replaying an old signed revision after a tombstone must remain readable
        // as history. validate_new's no-reuse rule applies at the local write gate.
        let duplicate = self.duplicate(batch)?;
        for receipt in &batch.receipts {
            for entry in &receipt.entries {
                if !self.owners.contains_key(&entry.entry_ref())
                    && !deltas.iter().any(|delta| matches!(delta, SeaDelta::EntryPut { layer, id, .. } if *layer == entry.layer && *id == entry.id))
                {
                    return Err(integrity("source association lacks its initial signed EntryPut"));
                }
            }
        }
        if duplicate.is_none()
            && self.cursor(&batch.namespace, &batch.cursor_lane, event.header.device_id)
                != batch.from
        {
            return Err(integrity("signed source cursor discontinuity"));
        }
        self.associate(batch, deltas)?;
        let carried_effects =
            self.reduce_effects(batch, event.event_blake3, deltas, duplicate.is_some())?;
        if let Some(receipt) = duplicate {
            self.batches
                .entry((batch.namespace.clone(), batch.batch_id.clone()))
                .or_insert_with(|| AcceptedBatch {
                    batch: batch.clone(),
                    receipt,
                    carried_effects,
                });
            return Ok(());
        }
        let position = CommittedAppend {
            seq: event.header.seq,
            event_hash: event.event_blake3,
            hlc: event.header.hlc,
            maintenance_pending: false,
        };
        for receipt in &batch.receipts {
            self.events
                .entry((batch.namespace.clone(), receipt.event_key.clone()))
                .or_insert_with(|| (receipt.clone(), position.clone()));
            self.revisions.insert(
                (
                    batch.namespace.clone(),
                    receipt.aggregate_key.clone(),
                    receipt.revision,
                ),
                receipt.clone(),
            );
        }
        self.cursors.insert(
            (
                batch.namespace.clone(),
                batch.cursor_lane.clone(),
                event.header.device_id,
            ),
            batch.to,
        );
        self.batches.insert(
            (batch.namespace.clone(), batch.batch_id.clone()),
            AcceptedBatch {
                batch: batch.clone(),
                receipt: position,
                carried_effects,
            },
        );
        Ok(())
    }

    pub(super) fn validate_effects(&self, batch: &SourceBatch, deltas: &[SeaDelta]) -> Result<()> {
        self.collect_effects(batch, deltas).map(|_| ())
    }

    fn collect_effects(
        &self,
        batch: &SourceBatch,
        deltas: &[SeaDelta],
    ) -> Result<Vec<ReceiptEffects>> {
        let mut effects = vec![BTreeMap::new(); batch.receipts.len()];
        let mut indices = vec![BTreeSet::new(); batch.receipts.len()];
        let mut touched = BTreeSet::new();
        for (index, delta) in deltas.iter().enumerate() {
            let (entry, effect) = match delta {
                SeaDelta::EntryPut { layer, id, sealed } => (
                    EntryRef {
                        layer: *layer,
                        id: id.clone(),
                    },
                    SealedEffect::Put {
                        nonce: hex_decode_fixed::<24>("source nonce", &sealed.nonce_hex)?,
                        ciphertext: hex_decode("source ciphertext", &sealed.ciphertext_hex)?,
                    },
                ),
                SeaDelta::EntryRemove { layer, id } => (
                    EntryRef {
                        layer: *layer,
                        id: id.clone(),
                    },
                    SealedEffect::Remove,
                ),
                SeaDelta::SourceBatch { .. } => continue,
                _ => return Err(integrity("invalid source effect")),
            };
            if !touched.insert(entry.clone()) {
                return Err(integrity("multiple source effects for one entry"));
            }
            let owners: Vec<_> = batch
                .receipts
                .iter()
                .enumerate()
                .filter(|(_, receipt)| match &effect {
                    SealedEffect::Put { .. } => {
                        receipt.disposition == Disposition::Applied
                            && receipt.entries.iter().any(|r| r.entry_ref() == entry)
                    }
                    SealedEffect::Remove => {
                        receipt.disposition == Disposition::SourceDeleted
                            && self.owners.get(&entry)
                                == Some(&(batch.namespace.clone(), receipt.source_object.clone()))
                    }
                })
                .map(|(i, _)| i)
                .collect();
            let [owner] = owners.as_slice() else {
                return Err(integrity("source effect lacks a unique receipt"));
            };
            effects[*owner].insert(entry, effect);
            indices[*owner].insert(index);
        }
        Ok(effects.into_iter().zip(indices).collect())
    }

    fn reduce_effects(
        &mut self,
        batch: &SourceBatch,
        event: ArtifactId,
        deltas: &[SeaDelta],
        duplicate: bool,
    ) -> Result<Vec<SealedEffects>> {
        let effects = self.collect_effects(batch, deltas)?;
        let carried_effects: Vec<_> = effects.iter().map(|(effect, _)| effect.clone()).collect();
        if let Some(accepted) = self
            .batches
            .get(&(batch.namespace.clone(), batch.batch_id.clone()))
        {
            if accepted.carried_effects != carried_effects {
                return Err(integrity(
                    "same source batch carries different sealed effects",
                ));
            }
            self.applied_deltas.insert(event, BTreeSet::new());
            return Ok(carried_effects);
        }
        let mut applied = BTreeSet::new();
        for (receipt, (effect, indices)) in batch.receipts.iter().zip(effects) {
            let identity = (batch.namespace.clone(), receipt.event_key.clone());
            if let Some(original) = self.receipt_effects.get(&identity) {
                // A new mixed batch may refer to prior receipts without resending
                // their effects; any resent effect must match the complete set.
                if (duplicate || !effect.is_empty()) && original != &effect {
                    return Err(integrity(
                        "same source identity has different sealed effects",
                    ));
                }
            } else {
                self.receipt_effects.insert(identity, effect);
                applied.extend(indices);
            }
        }
        self.applied_deltas.insert(event, applied);
        Ok(carried_effects)
    }

    pub(super) fn associate(&mut self, batch: &SourceBatch, deltas: &[SeaDelta]) -> Result<()> {
        let mut allowed = BTreeSet::new();
        for receipt in &batch.receipts {
            let owner = (batch.namespace.clone(), receipt.source_object.clone());
            for source_entry in &receipt.entries {
                let entry = source_entry.entry_ref();
                if let Some(existing) = self.owners.get(&entry) {
                    if existing != &owner {
                        return Err(integrity("source cannot take another source's entry"));
                    }
                } else if self.seen_entries.contains(&entry)
                    || receipt.disposition != Disposition::Applied
                {
                    return Err(integrity("source cannot take an independent entry"));
                }
                self.owners.insert(entry.clone(), owner.clone());
                if receipt.disposition == Disposition::Applied {
                    allowed.insert(entry.clone());
                }
            }
            if receipt.disposition == Disposition::SourceDeleted {
                self.deleted_sources.insert(owner);
            }
        }
        self.extend_tombstones();
        for delta in deltas {
            match delta {
                SeaDelta::EntryPut { layer, id, .. } => {
                    if !allowed.contains(&EntryRef {
                        layer: *layer,
                        id: id.clone(),
                    }) {
                        return Err(integrity("source journal writes an unrelated entry"));
                    }
                }
                SeaDelta::EntryRemove { layer, id } => {
                    if !self.tombstones.contains(&EntryRef {
                        layer: *layer,
                        id: id.clone(),
                    }) {
                        return Err(integrity("source journal removes an unrelated entry"));
                    }
                }
                SeaDelta::SourceBatch { .. } => {}
                _ => {
                    return Err(integrity(
                        "source journal changes unrelated conscience fields",
                    ));
                }
            }
        }
        Ok(())
    }

    pub(super) fn extend_tombstones(&mut self) {
        for (entry, owner) in &self.owners {
            if self.tombstones.contains(entry) {
                self.deleted_sources.insert(owner.clone());
            }
        }
        for (entry, owner) in &self.owners {
            if self.deleted_sources.contains(owner) {
                self.tombstones.insert(entry.clone());
            }
        }
    }
}

/// Recognized journal corruption fails closed; unrelated spine events are ignored.
pub(super) fn parse_change(payload: &str) -> Result<Option<SeaChangeEvent>> {
    let value: serde_json::Value = match serde_json::from_str(payload) {
        Ok(value) => value,
        Err(_) if payload.contains(SEA_CHANGE_KIND) || payload.contains("source_batch") => {
            return Err(integrity("malformed sea journal record"));
        }
        Err(_) => return Ok(None),
    };
    if value.get("kind").and_then(|v| v.as_str()) != Some(SEA_CHANGE_KIND) {
        return Ok(None);
    }
    serde_json::from_value(value)
        .map(Some)
        .map_err(|_| integrity("invalid sea journal record"))
}

pub fn replay_sources<S: MaterializedStore>(spine: &SpineEngine<S>) -> Result<SourceState> {
    Ok(read_journal(spine)?.0)
}

/// 读一遍整条日志：来源状态，以及按全序排好的变更。
/// 日志里的一条变更，连同它的编号和写下它的设备。
pub(super) struct JournalEntry {
    pub hash: ArtifactId,
    pub device: DeviceId,
    pub change: SeaChangeEvent,
}

pub(super) fn read_journal<S: MaterializedStore>(
    spine: &SpineEngine<S>,
) -> Result<(SourceState, Vec<JournalEntry>)> {
    let mut state = SourceState::default();
    let mut changes = Vec::new();
    for (event, _) in spine.store().list_all_events()? {
        let Some(change) = parse_change(&event.payload_utf8)? else {
            continue;
        };
        let batches: Vec<_> = change
            .deltas
            .iter()
            .filter_map(|d| match d {
                SeaDelta::SourceBatch { batch } => Some(batch),
                _ => None,
            })
            .collect();
        if batches.len() > 1 {
            return Err(integrity("multiple source batches in one journal event"));
        }
        if let Some(batch) = batches.first() {
            if event.header.agent_id != spine.agent_id() {
                return Err(integrity("source event agent mismatch"));
            }
            let key = spine
                .store()
                .get_device_pubkey(event.header.device_id)?
                .ok_or_else(|| integrity("source event signing key missing"))?;
            event.verify(&key)?;
            state.reduce(batch, &event, &change.deltas)?;
        }
        for (index, delta) in change.deltas.iter().enumerate() {
            if !state.applies_delta(event.event_blake3, index) {
                continue;
            }
            match delta {
                SeaDelta::EntryPut { layer, id, .. } => {
                    state.seen_entries.insert(EntryRef {
                        layer: *layer,
                        id: id.clone(),
                    });
                }
                SeaDelta::EntryRemove { layer, id } => {
                    state.tombstones.insert(EntryRef {
                        layer: *layer,
                        id: id.clone(),
                    });
                }
                _ => {}
            }
        }
        changes.push(JournalEntry {
            hash: event.event_blake3,
            device: event.header.device_id,
            change,
        });
    }
    state.extend_tombstones();
    Ok((state, changes))
}
