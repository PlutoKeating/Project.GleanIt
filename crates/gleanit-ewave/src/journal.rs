//! 变更日志：良知的每一次变更都是脊柱里的一条事件，良知本身由事件重放得到。
//!
//! 三条规矩：
//! 1. **事件是唯一的真相。** 内存里的良知只是重放的结果；任何改动都要先能写成事件，否则回滚。
//! 2. **正文不以明文进链。** 每个条目用自己的钥匙封存后才写入事件；钥匙放在可以删除的地方。
//!    销毁钥匙即抹除——签名链不动，但那一条再也读不出来。
//! 3. **按条目记差异，不记整份快照。** 一条事件只带这一次变了的条目，谁改的都一样：
//!    仲裁器、导入、治理面上的亲手修改，走的是同一个提交函数。

use std::collections::{BTreeMap, BTreeSet, HashMap};

use gleanit_crypto::{EntryKey, PackCompartment, SealedEntry, open_entry, seal_entry};
use gleanit_spine::{MaterializedStore, SpineEngine};
use gleanit_types::{ArtifactId, DeviceId, GleanItError, Result};
use serde::{Deserialize, Serialize};

pub mod source;
use gleanit_spine::{AtomicLocalAppendStore, CommittedAppend, LocalAppendError, PrivateBlobCas};
use source::{EntryRef, integrity, parse_change};
pub use source::{SourceBatch, SourceState, replay_sources};

use crate::conscience::{
    Conscience, ConscienceManifest, DisclosureNotice, FocusConfig, IdentityBlock, PersonaGrant,
    ProtectedDirective,
};

/// 变更事件的类别标记。
pub const SEA_CHANGE_KIND: &str = "sea.change";
/// 条目钥匙在本地私有存储里的键前缀。
const ENTRY_KEY_PREFIX: &str = "sea.entry-key";

/// 条目所在的层。
#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SeaLayer {
    Identity,
    Value,
    Relationship,
    Memory,
    Episode,
}

impl SeaLayer {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Identity => "identity",
            Self::Value => "value",
            Self::Relationship => "relationship",
            Self::Memory => "memory",
            Self::Episode => "episode",
        }
    }
}

/// 一处变更。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum SeaDelta {
    SourceBatch {
        batch: SourceBatch,
    },
    /// 写下一个完整的条目；正文已封存。
    EntryPut {
        layer: SeaLayer,
        id: String,
        sealed: SealedEntry,
    },
    /// 改动已有条目的几个字段；封存的正文是 [`EntryPatch`]。
    /// 几台设备分头改同一条的不同字段时，合流后都留得住。
    EntryPatch {
        layer: SeaLayer,
        id: String,
        sealed: SealedEntry,
    },
    /// 抹除一个条目：它的钥匙已销毁。
    EntryRemove {
        layer: SeaLayer,
        id: String,
    },
    /// 底线与部署约束连同签名清单一起更换。
    DirectivesSigned {
        root: Vec<ProtectedDirective>,
        operator: Vec<ProtectedDirective>,
        manifest: ConscienceManifest,
    },
    FocusSet {
        focus: FocusConfig,
    },
    DisclosuresSet {
        pending: Vec<DisclosureNotice>,
    },
    GrantsSet {
        given: Vec<PersonaGrant>,
        received: Vec<PersonaGrant>,
    },
    PeerLinksSet {
        links: BTreeMap<String, String>,
    },
}

/// 一次改动碰到的字段：改成什么，去掉哪些。
#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct EntryPatch {
    set: serde_json::Map<String, serde_json::Value>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    unset: Vec<String>,
}

impl EntryPatch {
    fn between(before: &str, after: &str) -> Result<Self> {
        type Fields = serde_json::Map<String, serde_json::Value>;
        let parse = |json| {
            serde_json::from_str::<Fields>(json)
                .map_err(|e| serialization_error("解析条目失败", &e))
        };
        let (mut before, after) = (parse(before)?, parse(after)?);
        let mut patch = Self::default();
        for (field, value) in after {
            if before.remove(&field).as_ref() != Some(&value) {
                patch.set.insert(field, value);
            }
        }
        patch.unset = before.into_iter().map(|(field, _)| field).collect();
        Ok(patch)
    }

    fn apply_to(self, entry: &mut serde_json::Value) -> Result<()> {
        let fields = entry
            .as_object_mut()
            .filter(|_| !self.set.contains_key("id") && !self.unset.iter().any(|f| f == "id"))
            .ok_or_else(|| integrity("invalid sealed entry patch"))?;
        for field in &self.unset {
            fields.remove(field);
        }
        fields.extend(self.set);
        Ok(())
    }
}

/// 一条变更事件。除条目正文外，其余字段都是明文，可直接用于审计。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SeaChangeEvent {
    pub kind: String,
    pub schema_version: String,
    /// 谁改的：`owner`（本人亲手）、`arbiter`（仲裁放行）、`import`、`system`。
    pub actor: String,
    pub at_ms: u64,
    /// 给审计看的一句话，不含任何条目正文。
    pub summary: String,
    /// 改到名字或自述时，记下是从哪一版改来的；定下以谁为准时，几版都列上，第一个是留下的。
    /// 空的表示这是他头一次写下自己；没有这一项就接在最近的一版后面。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub core_from: Option<Vec<ArtifactId>>,
    pub deltas: Vec<SeaDelta>,
}

impl SeaChangeEvent {
    fn touches_core(&self) -> bool {
        self.core_from.is_some() || touches_core(&self.deltas)
    }
}

/// 名字与自述合起来算「他是谁」；往事、关系和性情不算，底线由人签，也不算。
fn touches_core(deltas: &[SeaDelta]) -> bool {
    deltas.iter().any(|delta| {
        matches!(
            delta,
            SeaDelta::EntryPut {
                layer: SeaLayer::Identity,
                ..
            } | SeaDelta::EntryPatch {
                layer: SeaLayer::Identity,
                ..
            } | SeaDelta::EntryRemove {
                layer: SeaLayer::Identity,
                ..
            }
        )
    })
}

/// 一个条目的钥匙在私有状态块里的名字。
pub fn entry_key_blob_name(layer: SeaLayer, id: &str) -> String {
    format!("{ENTRY_KEY_PREFIX}/{}/{id}", layer.as_str())
}

fn load_key<S: MaterializedStore>(
    store: &S,
    layer: SeaLayer,
    id: &str,
) -> Result<Option<EntryKey>> {
    store
        .get_private_blob(&entry_key_blob_name(layer, id))?
        .map(|hex| EntryKey::from_hex(hex.trim()))
        .transpose()
}

fn serialization_error(what: &str, err: &serde_json::Error) -> GleanItError {
    GleanItError::SerializationError {
        detail: format!("{what}: {err}"),
    }
}

fn to_json<T: Serialize>(value: &T, what: &str) -> Result<String> {
    serde_json::to_string(value).map_err(|e| serialization_error(what, &e))
}

/// 把良知里的条目摊平成「层 + 编号 → 规范 JSON」，保持各层内的原有顺序。
fn flatten_entries(conscience: &Conscience) -> Result<Vec<((SeaLayer, String), String)>> {
    let mut out = Vec::new();
    for block in &conscience.identity {
        out.push((
            (SeaLayer::Identity, block.id.clone()),
            to_json(block, "序列化身份块失败")?,
        ));
    }
    for value in &conscience.values {
        out.push((
            (SeaLayer::Value, value.id.clone()),
            to_json(value, "序列化价值条目失败")?,
        ));
    }
    for relationship in &conscience.relationships {
        out.push((
            (SeaLayer::Relationship, relationship.id.clone()),
            to_json(relationship, "序列化关系失败")?,
        ));
    }
    for memory in &conscience.memories {
        out.push((
            (SeaLayer::Memory, memory.id.clone()),
            to_json(memory, "序列化记忆失败")?,
        ));
    }
    for episode in &conscience.episodes {
        out.push((
            (SeaLayer::Episode, episode.id.clone()),
            to_json(episode, "序列化相处记录失败")?,
        ));
    }
    Ok(out)
}

/// 还没封存的变更：条目正文是明文 JSON。
enum PlainDelta {
    Put {
        layer: SeaLayer,
        id: String,
        json: String,
        /// 改动之前的样子；新写下的条目没有。
        before: Option<String>,
    },
    Remove {
        layer: SeaLayer,
        id: String,
    },
    Ready(Box<SeaDelta>),
}

/// 计算从 `before` 到 `after` 的差异。`before` 为 `None` 表示从无到有（收编为基线）。
fn diff(before: Option<&Conscience>, after: &Conscience) -> Result<Vec<PlainDelta>> {
    let mut deltas = Vec::new();

    let directives_changed = before.is_none_or(|b| {
        b.manifest != after.manifest
            || b.root_directives != after.root_directives
            || b.operator_directives != after.operator_directives
    });
    if directives_changed {
        deltas.push(PlainDelta::Ready(Box::new(SeaDelta::DirectivesSigned {
            root: after.root_directives.clone(),
            operator: after.operator_directives.clone(),
            manifest: after.manifest.clone(),
        })));
    }

    let after_entries = flatten_entries(after)?;
    let mut before_entries: BTreeMap<(SeaLayer, String), String> = match before {
        Some(b) => flatten_entries(b)?.into_iter().collect(),
        None => BTreeMap::new(),
    };
    for ((layer, id), json) in after_entries {
        let before = before_entries.remove(&(layer, id.clone()));
        if before.as_ref() != Some(&json) {
            deltas.push(PlainDelta::Put {
                layer,
                id,
                json,
                before,
            });
        }
    }
    // 剩下的是改动之后不在了的。
    for (layer, id) in before_entries.into_keys() {
        deltas.push(PlainDelta::Remove { layer, id });
    }

    if before.is_none_or(|b| b.focus != after.focus) {
        deltas.push(PlainDelta::Ready(Box::new(SeaDelta::FocusSet {
            focus: after.focus.clone(),
        })));
    }
    let disclosures_changed = match before {
        Some(b) => b.pending_disclosures != after.pending_disclosures,
        None => !after.pending_disclosures.is_empty(),
    };
    if disclosures_changed {
        deltas.push(PlainDelta::Ready(Box::new(SeaDelta::DisclosuresSet {
            pending: after.pending_disclosures.clone(),
        })));
    }
    let grants_changed = match before {
        Some(b) => {
            b.grants_given != after.grants_given || b.grants_received != after.grants_received
        }
        None => !after.grants_given.is_empty() || !after.grants_received.is_empty(),
    };
    if grants_changed {
        deltas.push(PlainDelta::Ready(Box::new(SeaDelta::GrantsSet {
            given: after.grants_given.clone(),
            received: after.grants_received.clone(),
        })));
    }
    let links_changed = match before {
        Some(b) => b.peer_links != after.peer_links,
        None => !after.peer_links.is_empty(),
    };
    if links_changed {
        deltas.push(PlainDelta::Ready(Box::new(SeaDelta::PeerLinksSet {
            links: after.peer_links.clone(),
        })));
    }
    Ok(deltas)
}

/// 把 `before → after` 的差异写成一条变更事件。没有差异时什么都不写，返回 `None`。
///
/// 事件与条目钥匙的增删在同一个事务里：要么都落盘，要么什么都没发生。
pub fn commit<S: AtomicLocalAppendStore>(
    spine: &mut SpineEngine<S>,
    before: Option<&Conscience>,
    after: &Conscience,
    actor: &str,
    summary: &str,
    now_ms: u64,
) -> Result<Option<u64>> {
    let plain = diff(before, after)?;
    if plain.is_empty() {
        return Ok(None);
    }
    let mut deltas = Vec::with_capacity(plain.len());
    let seen = BTreeSet::new();
    let mut keys = StagedEntryKeys {
        store: spine.store(),
        seen: &seen,
        changes: BTreeMap::new(),
    };
    for delta in plain {
        match delta {
            PlainDelta::Put {
                layer,
                id,
                json,
                before,
            } => {
                let key = keys.obtain_key(layer, &id)?;
                deltas.push(match before {
                    None => SeaDelta::EntryPut {
                        sealed: seal_entry(&key, &id, json.as_bytes())?,
                        layer,
                        id,
                    },
                    Some(before) => {
                        let patch = EntryPatch::between(&before, &json)?;
                        let patch = to_json(&patch, "序列化条目改动失败")?;
                        SeaDelta::EntryPatch {
                            sealed: seal_entry(&key, &id, patch.as_bytes())?,
                            layer,
                            id,
                        }
                    }
                });
            }
            PlainDelta::Remove { layer, id } => {
                keys.destroy_key(layer, &id)?;
                deltas.push(SeaDelta::EntryRemove { layer, id });
            }
            PlainDelta::Ready(ready) => deltas.push(*ready),
        }
    }
    let changes = keys.changes.into_values().collect();
    let core_from = if before.is_some() && touches_core(&deltas) {
        Some(replay_all(spine)?.core_versions)
    } else {
        None
    };
    let event = SeaChangeEvent {
        kind: String::from(SEA_CHANGE_KIND),
        schema_version: after.schema_version.clone(),
        actor: String::from(actor),
        at_ms: now_ms,
        summary: String::from(summary),
        core_from,
        deltas,
    };
    let payload = to_json(&event, "序列化变更事件失败")?;
    let appended = spine.append_event_atomic(PackCompartment::Core, &payload, changes, now_ms)?;
    // 事件已经落盘；封包只是整理，没做成就留给下一次。
    let _ = spine.pack_if_due(PackCompartment::Core);
    Ok(Some(appended.seq))
}

/// 几台设备各自改过「他是谁」之后，定下以哪一版为准；其余几版到此为止，往事不受影响。
pub fn settle_core<S: AtomicLocalAppendStore>(
    spine: &mut SpineEngine<S>,
    keep: ArtifactId,
    actor: &str,
    now_ms: u64,
) -> Result<()> {
    let replayed = replay_all(spine)?;
    let current = replayed
        .conscience
        .ok_or_else(|| integrity("nothing to settle"))?;
    let mut core_from = replayed.core_versions;
    core_from.extend(replayed.elsewhere.iter().map(|other| other.version));
    let at = core_from
        .iter()
        .position(|version| *version == keep)
        .ok_or_else(|| integrity("unknown core version"))?;
    core_from.swap(0, at);
    let event = SeaChangeEvent {
        kind: String::from(SEA_CHANGE_KIND),
        schema_version: current.schema_version,
        actor: String::from(actor),
        at_ms: now_ms,
        summary: String::from("定下以哪一版为准"),
        core_from: Some(core_from),
        deltas: Vec::new(),
    };
    let payload = to_json(&event, "序列化变更事件失败")?;
    spine.append_event_atomic(PackCompartment::Core, &payload, Vec::new(), now_ms)?;
    Ok(())
}

/// 新来源写者的提交上下文；候选良知在收到 Committed 后才可发布。
pub struct CommitContext<'a> {
    pub actor: &'a str,
    pub epoch: u64,
    pub summary: &'a str,
    pub wall_ms: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SourceCommit {
    Committed(CommittedAppend),
    AlreadyApplied(CommittedAppend),
}

struct StagedEntryKeys<'a, S: MaterializedStore> {
    store: &'a S,
    seen: &'a BTreeSet<EntryRef>,
    changes: BTreeMap<EntryRef, PrivateBlobCas>,
}
impl<S: MaterializedStore> StagedEntryKeys<'_, S> {
    fn obtain_key(&mut self, layer: SeaLayer, id: &str) -> Result<EntryKey> {
        let entry = EntryRef {
            layer,
            id: id.into(),
        };
        if let Some(change) = self.changes.get(&entry) {
            return change
                .replacement()
                .ok_or_else(|| integrity("cannot reuse a destroyed entry key"))
                .and_then(EntryKey::from_hex);
        }
        let name = entry_key_blob_name(layer, id);
        let old = self.store.get_private_blob(&name)?;
        let mut change = PrivateBlobCas::new(name.clone(), old.clone(), old);
        let key = if let Some(hex) = change.expected() {
            EntryKey::from_hex(hex)?
        } else {
            if self.seen.contains(&entry) {
                return Err(integrity(
                    "entry key not ready or damaged; refusing to recreate",
                ));
            }
            let key = EntryKey::generate();
            change = PrivateBlobCas::new(name, None, Some(key.to_hex()));
            key
        };
        self.changes.insert(entry, change);
        Ok(key)
    }
    fn destroy_key(&mut self, layer: SeaLayer, id: &str) -> Result<()> {
        let name = entry_key_blob_name(layer, id);
        let change = PrivateBlobCas::new(name.clone(), self.store.get_private_blob(&name)?, None);
        self.changes.insert(
            EntryRef {
                layer,
                id: id.into(),
            },
            change,
        );
        Ok(())
    }
}

/// 一个 SourceBatch、条目钥匙、签名事件和本地缓存/游标同事务。
/// AlreadyApplied 的签名位置来自历史，maintenance_pending 是本次清理状态。
/// `before` 必须与已有签名 journal 的重放结果一致；新入口不替来源写者初始化底线。
///
/// ```compile_fail
/// use gleanit_spine::{MaterializedStore, SpineEngine};
/// use gleanit_ewave::{Conscience, journal::{commit_with_source, SourceBatch, CommitContext}};
/// fn unsupported<S: MaterializedStore>(spine: &mut SpineEngine<S>, c: &Conscience,
///     batch: &SourceBatch, context: &CommitContext<'_>) {
///     commit_with_source(spine, c, c, batch, context);
/// }
/// ```
pub fn commit_with_source<S: AtomicLocalAppendStore>(
    spine: &mut SpineEngine<S>,
    before: &Conscience,
    after: &Conscience,
    batch: &SourceBatch,
    context: &CommitContext<'_>,
) -> std::result::Result<SourceCommit, LocalAppendError> {
    if spine.atomic_append_requires_recovery() {
        return Err(LocalAppendError::RecoveryRequired);
    }
    let state = replay_sources(spine)?;
    if let Some(mut receipt) = state.duplicate(batch)? {
        receipt.maintenance_pending = spine
            .local_packing_pending(PackCompartment::Core)
            .unwrap_or(true);
        // A crash after COMMIT may leave old key pages in WAL. Retry cleanup from
        // signed tombstones without appending another event or reporting rollback.
        for entry in &state.tombstones {
            if spine
                .store_mut()
                .delete_private_blob(&entry_key_blob_name(entry.layer, &entry.id))
                .is_err()
            {
                receipt.maintenance_pending = true;
            }
        }
        return Ok(SourceCommit::AlreadyApplied(receipt));
    }
    state.validate_new(batch, spine.local_device().device_id())?;
    if context.epoch != spine.epoch_ring().current_epoch().0 {
        return Err(integrity("source commit epoch mismatch").into());
    }
    if before.schema_version != after.schema_version {
        return Err(integrity("source candidate changes unrelated conscience schema").into());
    }
    if replay(spine)?.as_ref() != Some(before) {
        return Err(integrity("source commit before does not match signed conscience").into());
    }
    let allowed = state.allowed_puts(batch);
    let mut projected = state.clone();
    projected.associate(batch, &[])?;
    if flatten_entries(after)?.iter().any(|((layer, id), _)| {
        projected.tombstones.contains(&EntryRef {
            layer: *layer,
            id: id.clone(),
        })
    }) {
        return Err(integrity("source candidate retains a permanently deleted entry").into());
    }
    let mut keys = StagedEntryKeys {
        store: spine.store(),
        seen: &state.seen_entries,
        changes: BTreeMap::new(),
    };
    let mut deltas = Vec::new();
    for plain in diff(Some(before), after)? {
        match plain {
            PlainDelta::Put {
                layer, id, json, ..
            } => {
                if !allowed.contains(&EntryRef {
                    layer,
                    id: id.clone(),
                }) {
                    return Err(integrity(
                        "source candidate changes unrelated or repeated evidence",
                    )
                    .into());
                }
                let key = keys.obtain_key(layer, &id)?;
                let sealed = seal_entry(&key, &id, json.as_bytes())?;
                deltas.push(SeaDelta::EntryPut { layer, id, sealed });
            }
            PlainDelta::Remove { layer, id } => {
                if !projected.tombstones.contains(&EntryRef {
                    layer,
                    id: id.clone(),
                }) {
                    return Err(
                        integrity("source replacement cannot permanently remove an entry").into(),
                    );
                }
                deltas.push(SeaDelta::EntryRemove { layer, id });
            }
            PlainDelta::Ready(_) => {
                return Err(
                    integrity("source candidate changes unrelated conscience fields").into(),
                );
            }
        }
    }
    let after_entries: BTreeSet<_> = flatten_entries(after)?
        .into_iter()
        .map(|((layer, id), _)| EntryRef { layer, id })
        .collect();
    if !allowed.is_subset(&after_entries) {
        return Err(integrity("source receipt references absent candidate entries").into());
    }
    for entry in &projected.tombstones {
        keys.destroy_key(entry.layer, &entry.id)?;
    }
    projected.associate(batch, &deltas)?;
    projected.validate_effects(batch, &deltas)?;
    let mut changes: Vec<_> = keys.changes.into_values().collect();
    let (cache, cursor) = batch.cache_keys(spine.local_device().device_id());
    for (name, value) in [
        (cache, to_json(batch, "source cache")?),
        (cursor, batch.to.to_string()),
    ] {
        changes.push(PrivateBlobCas::new(
            name.clone(),
            spine.store().get_private_blob(&name)?,
            Some(value),
        ));
    }
    deltas.push(SeaDelta::SourceBatch {
        batch: batch.clone(),
    });
    let event = SeaChangeEvent {
        kind: SEA_CHANGE_KIND.into(),
        schema_version: after.schema_version.clone(),
        actor: context.actor.into(),
        at_ms: context.wall_ms,
        summary: context.summary.into(),
        core_from: None,
        deltas,
    };
    let payload = to_json(&event, "source journal")?;
    spine
        .append_event_atomic(PackCompartment::Core, &payload, changes, context.wall_ms)
        .map(SourceCommit::Committed)
}

/// 一层里的条目：保持先后次序，按编号直接定位。
#[derive(Clone, Default)]
struct Slots {
    items: Vec<Option<serde_json::Value>>,
    index: HashMap<String, usize>,
}

impl Slots {
    fn put(&mut self, id: &str, entry: serde_json::Value) {
        match self.index.get(id) {
            Some(&at) => self.items[at] = Some(entry),
            None => {
                self.index.insert(String::from(id), self.items.len());
                self.items.push(Some(entry));
            }
        }
    }

    fn get_mut(&mut self, id: &str) -> Option<&mut serde_json::Value> {
        self.items[*self.index.get(id)?].as_mut()
    }

    fn remove(&mut self, id: &str) {
        if let Some(at) = self.index.remove(id) {
            self.items[at] = None;
        }
    }

    fn into_vec<T: serde::de::DeserializeOwned>(self) -> Result<Vec<T>> {
        self.items
            .into_iter()
            .flatten()
            .map(|entry| {
                serde_json::from_value(entry)
                    .map_err(|e| serialization_error("解析变更事件里的条目失败", &e))
            })
            .collect()
    }
}

/// 这一版的他说自己是谁。只看内容：两台设备改成一模一样，就没有什么要定的。
fn says(identity: &Slots) -> Vec<(&str, &str)> {
    let mut lines: Vec<_> = identity
        .items
        .iter()
        .flatten()
        .filter_map(|entry| Some((entry.get("id")?.as_str()?, entry.get("value")?.as_str()?)))
        .collect();
    lines.sort_unstable();
    lines
}

/// 还没有被后来的改动接替的一版。
struct CoreHead {
    device: DeviceId,
    at_ms: u64,
    /// 这一版的来路里，本机最后一次改动排在第几条；没有就是本机从没参与过。
    ours: Option<usize>,
    identity: Slots,
}

#[derive(Default)]
struct Rebuilt {
    schema_version: String,
    directives: Option<(
        Vec<ProtectedDirective>,
        Vec<ProtectedDirective>,
        ConscienceManifest,
    )>,
    /// 已被接替的各版，供晚到的分支接上。
    past: BTreeMap<ArtifactId, Slots>,
    entries: BTreeMap<SeaLayer, Slots>,
    focus: Option<FocusConfig>,
    disclosures: Vec<DisclosureNotice>,
    grants_given: Vec<PersonaGrant>,
    grants_received: Vec<PersonaGrant>,
    peer_links: BTreeMap<String, String>,
}

fn bound_entry_value(plaintext: &[u8], signed_id: &str) -> Result<serde_json::Value> {
    let value: serde_json::Value =
        serde_json::from_slice(plaintext).map_err(|_| integrity("invalid sealed entry body"))?;
    if value.get("id").and_then(serde_json::Value::as_str) != Some(signed_id) {
        return Err(integrity("sealed body ID differs from signed EntryPut ID"));
    }
    Ok(value)
}

fn parse_patch(plaintext: &[u8]) -> Result<EntryPatch> {
    serde_json::from_slice(plaintext).map_err(|_| integrity("invalid sealed entry patch"))
}

impl Rebuilt {
    fn remove(&mut self, layer: SeaLayer, id: &str) {
        self.entries.entry(layer).or_default().remove(id);
    }

    fn apply<S: MaterializedStore>(&mut self, delta: SeaDelta, store: &S) -> Result<()> {
        match delta {
            SeaDelta::SourceBatch { .. } => {}
            SeaDelta::EntryPut { layer, id, sealed } => match load_key(store, layer, &id)? {
                // 事件的签名已经验过，解不开只说明写下它的那台设备的钥匙还没送到；
                // 先留着手上的版本，钥匙一到就会重放。
                Some(key) => {
                    if let Ok(plaintext) = open_entry(&key, &id, &sealed) {
                        let entry = bound_entry_value(&plaintext, &id)?;
                        self.entries.entry(layer).or_default().put(&id, entry);
                    }
                }
                // 钥匙不在了：这一条已被抹除，连它更早的版本也一并拿掉。
                None => self.remove(layer, &id),
            },
            SeaDelta::EntryPatch { layer, id, sealed } => {
                if let Some(key) = load_key(store, layer, &id)?
                    && let Ok(plaintext) = open_entry(&key, &id, &sealed)
                    && let Some(entry) = self.entries.entry(layer).or_default().get_mut(&id)
                {
                    parse_patch(&plaintext)?.apply_to(entry)?;
                }
            }
            SeaDelta::EntryRemove { layer, id } => self.remove(layer, &id),
            SeaDelta::DirectivesSigned {
                root,
                operator,
                manifest,
            } => self.directives = Some((root, operator, manifest)),
            SeaDelta::FocusSet { focus } => self.focus = Some(focus),
            SeaDelta::DisclosuresSet { pending } => self.disclosures = pending,
            SeaDelta::GrantsSet { given, received } => {
                self.grants_given = given;
                self.grants_received = received;
            }
            SeaDelta::PeerLinksSet { links } => self.peer_links = links,
        }
        Ok(())
    }

    fn finish(mut self) -> Result<Option<Conscience>> {
        let Some((root_directives, operator_directives, manifest)) = self.directives else {
            return Ok(None);
        };
        let mut entries = |layer| self.entries.remove(&layer).unwrap_or_default();
        Ok(Some(Conscience {
            schema_version: self.schema_version,
            root_directives,
            operator_directives,
            manifest,
            identity: entries(SeaLayer::Identity).into_vec()?,
            values: entries(SeaLayer::Value).into_vec()?,
            relationships: entries(SeaLayer::Relationship).into_vec()?,
            memories: entries(SeaLayer::Memory).into_vec()?,
            focus: self.focus.unwrap_or_default(),
            grants_given: self.grants_given,
            grants_received: self.grants_received,
            episodes: entries(SeaLayer::Episode).into_vec()?,
            peer_links: self.peer_links,
            pending_disclosures: self.disclosures,
        }))
    }
}

/// 一个条目的一个版本：谁、什么时候写下的，当时的完整内容。
#[derive(Clone, Debug, PartialEq)]
pub struct EntryVersion {
    pub at_ms: u64,
    pub actor: String,
    pub summary: String,
    pub value: serde_json::Value,
}

/// 按时间先后列出一个条目的每一个版本。钥匙已经销毁（被抹除）的条目返回空。
pub fn entry_history<S: MaterializedStore>(
    spine: &SpineEngine<S>,
    layer: SeaLayer,
    id: &str,
) -> Result<Vec<EntryVersion>> {
    let sources = replay_sources(spine)?;
    if sources.tombstones.contains(&EntryRef {
        layer,
        id: id.into(),
    }) {
        return Ok(Vec::new());
    }
    let Some(key) = load_key(spine.store(), layer, id)? else {
        return Ok(Vec::new());
    };
    let mut versions = Vec::new();
    let mut current: Option<serde_json::Value> = None;
    for (event, _) in spine.store().list_all_events()? {
        let Some(change) = parse_change(&event.payload_utf8)? else {
            continue;
        };
        for (index, delta) in change.deltas.iter().enumerate() {
            if !sources.applies_delta(event.event_blake3, index) {
                continue;
            }
            let (SeaDelta::EntryPut {
                layer: of,
                id: name,
                sealed,
            }
            | SeaDelta::EntryPatch {
                layer: of,
                id: name,
                sealed,
            }) = delta
            else {
                continue;
            };
            if *of != layer || name != id {
                continue;
            }
            let Ok(plaintext) = open_entry(&key, id, sealed) else {
                continue;
            };
            let value = if matches!(delta, SeaDelta::EntryPut { .. }) {
                bound_entry_value(&plaintext, id)?
            } else {
                let Some(mut value) = current.clone() else {
                    continue;
                };
                parse_patch(&plaintext)?.apply_to(&mut value)?;
                value
            };
            current = Some(value.clone());
            versions.push(EntryVersion {
                at_ms: change.at_ms,
                actor: change.actor.clone(),
                summary: change.summary.clone(),
                value,
            });
        }
    }
    Ok(versions)
}

/// 从已验签名历史列出有效条目的钥匙引用，按层与编号排序去重。
/// 不读取正文或私有存储；尚未收到正文钥匙的条目仍可请求，永久墓碑始终优先。
pub fn entry_key_references<S: MaterializedStore>(
    spine: &SpineEngine<S>,
) -> Result<Vec<(SeaLayer, String)>> {
    let sources = replay_sources(spine)?;
    let mut entries = BTreeSet::new();
    for (event, _) in spine.store().list_all_events()? {
        let Some(change) = parse_change(&event.payload_utf8)? else {
            continue;
        };
        for (index, delta) in change.deltas.into_iter().enumerate() {
            if !sources.applies_delta(event.event_blake3, index) {
                continue;
            }
            if let SeaDelta::EntryPut { layer, id, .. } = delta {
                let entry = EntryRef { layer, id };
                if !sources.tombstones.contains(&entry) {
                    entries.insert((entry.layer, entry.id));
                }
            }
        }
    }
    Ok(entries.into_iter().collect())
}

/// 变更日志里被抹除过的全部条目（层与编号）。收到别的设备的抹除后，本机据此销毁对应的钥匙。
pub fn erased_entries<S: MaterializedStore>(
    spine: &SpineEngine<S>,
) -> Result<Vec<(SeaLayer, String)>> {
    Ok(replay_sources(spine)?
        .tombstones
        .into_iter()
        .map(|entry| (entry.layer, entry.id))
        .collect())
}

/// 一次重放的结果。
pub struct Replayed {
    /// 还没有任何变更事件时为 `None`。
    pub conscience: Option<Conscience>,
    /// 被抹除过的全部条目。本机据此销毁对应的钥匙。
    pub erased: Vec<(SeaLayer, String)>,
    /// 本机正在用的「他是谁」是哪一版；内容相同的几版都列上。
    pub core_versions: Vec<ArtifactId>,
    /// 别的设备上改成了另一个样子、还没定以谁为准的版本。
    pub elsewhere: Vec<OtherCore>,
}

/// 另一台设备上的「他是谁」。
#[derive(Clone, Debug, PartialEq)]
pub struct OtherCore {
    pub version: ArtifactId,
    pub device: DeviceId,
    pub at_ms: u64,
    pub identity: Vec<IdentityBlock>,
}

/// 由脊柱里的变更事件重放出良知。还没有任何变更事件时返回 `None`。
///
/// 多设备下每台设备都写自己的变更；脊柱按 HLC、设备编号、序号给出同一个全序，
/// 所以收齐同一批事件的设备重放出同一份良知（同一条目以 HLC 靠后的写入为准）。
pub fn replay<S: MaterializedStore>(spine: &SpineEngine<S>) -> Result<Option<Conscience>> {
    Ok(replay_all(spine)?.conscience)
}

/// 整条日志只读一遍、只解析一遍，同时给出良知与抹除清单。
pub fn replay_all<S: MaterializedStore>(spine: &SpineEngine<S>) -> Result<Replayed> {
    let (sources, changes) = source::read_journal(spine)?;
    let here = spine.local_device().device_id();
    let mut rebuilt = Rebuilt::default();
    let mut heads: BTreeMap<ArtifactId, CoreHead> = BTreeMap::new();
    let mut known = BTreeSet::new();
    for (order, entry) in changes.into_iter().enumerate() {
        let (hash, change) = (entry.hash, entry.change);
        let core_change = change.touches_core();
        let mut ours = (entry.device == here).then_some(order);
        if core_change {
            // 上一版还在路上、或者这是最初的一版：先接在最近的一版后面，等前文到齐会重算。
            let from: Vec<ArtifactId> = if let Some(from) = &change.core_from
                && from.iter().all(|parent| known.contains(parent))
            {
                from.clone()
            } else {
                let mut all: Vec<_> = heads.iter().map(|(id, head)| (head.at_ms, *id)).collect();
                all.sort_unstable_by(|a, b| b.cmp(a));
                all.into_iter().map(|(_, id)| id).collect()
            };
            let mut base = from
                .first()
                .and_then(|id| heads.get(id))
                .map(|h| h.identity.clone());
            // 从一版已被接替的旧版上改来的：另起一支。
            if base.is_none() {
                base = from.first().and_then(|id| rebuilt.past.get(id)).cloned();
            }
            for parent in &from {
                if let Some(head) = heads.remove(parent) {
                    ours = ours.max(head.ours);
                    rebuilt.past.insert(*parent, head.identity);
                }
            }
            rebuilt
                .entries
                .insert(SeaLayer::Identity, base.unwrap_or_default());
        }
        // Source records cannot replace the conscience schema via audit metadata.
        if !sources.is_source_event(hash) {
            rebuilt.schema_version = change.schema_version;
        }
        for (index, delta) in change.deltas.into_iter().enumerate() {
            if !sources.applies_delta(hash, index) {
                continue;
            }
            if let SeaDelta::EntryPut { layer, id, .. } | SeaDelta::EntryPatch { layer, id, .. } =
                &delta
                && sources.tombstones.contains(&EntryRef {
                    layer: *layer,
                    id: id.clone(),
                })
            {
                continue;
            }
            rebuilt.apply(delta, spine.store())?;
        }
        if core_change {
            known.insert(hash);
            heads.insert(
                hash,
                CoreHead {
                    device: entry.device,
                    at_ms: change.at_ms,
                    ours,
                    identity: rebuilt
                        .entries
                        .remove(&SeaLayer::Identity)
                        .unwrap_or_default(),
                },
            );
        }
    }
    // 没定之前各用各的：本机改过的那一支优先，都没改过就用最近的。
    let current = heads
        .iter()
        .max_by_key(|(id, head)| (head.ours, head.at_ms, **id))
        .map(|(id, _)| *id);
    let mut core_versions = Vec::new();
    let mut elsewhere = Vec::new();
    if let Some(current) = current
        && let Some(chosen) = heads.remove(&current)
    {
        core_versions.push(current);
        for (version, head) in heads {
            if says(&head.identity) == says(&chosen.identity) {
                core_versions.push(version);
            // 钥匙还在路上、读不出来的先不提，到了再说。
            } else if !says(&head.identity).is_empty() {
                elsewhere.push(OtherCore {
                    version,
                    device: head.device,
                    at_ms: head.at_ms,
                    identity: head.identity.into_vec()?,
                });
            }
        }
        rebuilt.entries.insert(SeaLayer::Identity, chosen.identity);
    }
    Ok(Replayed {
        core_versions,
        elsewhere,
        conscience: rebuilt.finish()?,
        erased: sources
            .tombstones
            .into_iter()
            .map(|entry| (entry.layer, entry.id))
            .collect(),
    })
}
