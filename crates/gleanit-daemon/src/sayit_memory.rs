//! SayIt 记录落成往事：每条记录一条，取标题、摘要和用户自己说的几句，跟着来源改、跟着来源删。
//!
//! 编号由来源算出，几台机器各自拉取也只有一条。用户在这里改过或抹掉的，不再写回来。

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use gleanit_ewave::{
    Authority, EwaveSnapshot, MemoryEntry, MemoryKind, Mutability, NodeSnapshot, ProvenanceRecord,
    SayItSourceKey, SourceDependency,
};
use gleanit_types::{GleanItError, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::daemon::{DaemonMutableState, write_private_file_atomic};

const STATE_FILE: &str = "sayit/memories.json";
const WRITER: &str = "sayit";
const MAX_CONTENT_CHARS: usize = 600;
const MAX_OWN_LINES: usize = 4;

/// 一个来源写到第几份、写过没有。来源删除后又回来时用下一份编号：抹掉的编号不能再用。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Mark {
    pub(crate) serial: u32,
    pub(crate) written: bool,
}

/// 本机从 SayIt 写成过哪些往事。
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct SayItMemories(BTreeMap<String, Mark>);

impl SayItMemories {
    /// 还没有这份记录时为 `None`：接上得更早，已经合进图的内容要补成往事。
    pub(crate) fn load(glit_home: &Path) -> Result<Option<Self>> {
        match fs::read(glit_home.join(STATE_FILE)) {
            Ok(raw) => serde_json::from_slice(&raw).map(Some).map_err(|_| {
                GleanItError::IntegrityViolation {
                    detail: format!("{STATE_FILE} 读不懂"),
                }
            }),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(GleanItError::StorageError {
                detail: format!("读不到 {STATE_FILE}: {e}"),
            }),
        }
    }

    pub(crate) fn save(&self, glit_home: &Path) -> Result<()> {
        let bytes = serde_json::to_vec(self).map_err(|e| GleanItError::SerializationError {
            detail: e.to_string(),
        })?;
        write_private_file_atomic(&glit_home.join(STATE_FILE), &bytes)
    }

    /// 来源没有了（删除，或不在授权范围内），连带的往事也已经抹掉。
    pub(crate) fn release(&mut self, key: &SayItSourceKey, erased: &[String]) {
        let base = base_id(key);
        if let Some(mark) = self.0.get_mut(&base)
            && erased.iter().any(|id| *id == entry_id(&base, mark.serial))
        {
            *mark = Mark {
                serial: mark.serial + 1,
                written: false,
            };
        }
    }
}

fn base_id(key: &SayItSourceKey) -> String {
    let mut hash = Sha256::new();
    for part in [&key.user_hash, &key.slice_id, &key.session_id] {
        hash.update(part.as_bytes());
        hash.update([0]);
    }
    format!(
        "sayit-{}",
        &gleanit_crypto::hex_encode(&hash.finalize())[..24]
    )
}

pub(crate) fn entry_id(base: &str, serial: u32) -> String {
    if serial == 0 {
        String::from(base)
    } else {
        format!("{base}-{serial}")
    }
}

fn role(node: &NodeSnapshot) -> &str {
    node.data
        .get("role")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default()
}

/// 用户自己说的：不是材料里的话，也没有标成别人的。
fn is_own(node: &NodeSnapshot) -> bool {
    let said = |field: &str| node.data.get(field);
    said("mine").and_then(serde_json::Value::as_bool) != Some(false)
        && said("voice").and_then(serde_json::Value::as_str) != Some("material")
}

pub(crate) fn squeeze(text: Option<&str>) -> String {
    text.unwrap_or_default()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// 标题与正文。没有记录节点，或记录里没有字，就没有往事可写。
fn compose(snapshot: &EwaveSnapshot, session_id: &str) -> Option<(String, String)> {
    let in_session = |node: &&NodeSnapshot| {
        node.data
            .get("sessionId")
            .and_then(serde_json::Value::as_str)
            .is_none_or(|id| id == session_id)
    };
    let record = snapshot
        .nodes
        .iter()
        .filter(in_session)
        .find(|node| role(node) == "record")?;
    let title = squeeze(record.label.as_deref());
    let mut content = if title.is_empty() {
        String::new()
    } else {
        format!("「{title}」")
    };
    let summary = squeeze(record.text.as_deref());
    if summary != title {
        content.push_str(&summary);
    }
    let own = snapshot
        .nodes
        .iter()
        .filter(in_session)
        .filter(|node| matches!(role(node), "fact" | "thought") && is_own(node))
        .map(|node| squeeze(node.text.as_deref()))
        .filter(|line| !line.is_empty() && !content.contains(line.as_str()))
        .take(MAX_OWN_LINES)
        .collect::<Vec<_>>();
    for line in own {
        if !content.is_empty() && !content.ends_with(['。', '！', '？', '.', '」']) {
            content.push('。');
        }
        content.push_str(&line);
    }
    let content: String = content.chars().take(MAX_CONTENT_CHARS).collect();
    (!content.is_empty()).then_some((title, content))
}

/// 从产品来的一条往事，跟着它的来源走。
pub(crate) fn from_product(
    id: String,
    topic: Option<String>,
    content: String,
    at_ms: u64,
    dependency: SourceDependency,
) -> MemoryEntry {
    MemoryEntry {
        id,
        kind: MemoryKind::Fact,
        topic,
        content,
        about: Vec::new(),
        salience: 0.6,
        evidence_count: 1,
        constant: false,
        untrusted: false,
        muted: false,
        pressure_flags: Vec::new(),
        authority: Authority::Memory,
        mutability: Mutability::memory_free(),
        valid_from_ms: at_ms,
        invalid_at_ms: None,
        triggers: Vec::new(),
        provenance: ProvenanceRecord {
            written_by: dependency.product.clone(),
            at_ms,
            source_event_ids: vec![format!("{}:{}", dependency.product, dependency.object_id)],
            model: None,
            supersedes: None,
            dependencies: vec![dependency],
        },
    }
}

fn remembered(
    key: &SayItSourceKey,
    id: String,
    (title, content): (String, String),
    rev: u64,
    snapshot_sha256: &str,
    at_ms: u64,
) -> MemoryEntry {
    from_product(
        id,
        (!title.is_empty()).then_some(title),
        content,
        at_ms,
        SourceDependency {
            product: String::from(WRITER),
            account_hash: Some(key.user_hash.clone()),
            object_id: key.session_id.clone(),
            revision: rev,
            snapshot_sha256: Some(String::from(snapshot_sha256)),
        },
    )
}

/// 在往事里写好这一条；没有要改的返回假。
pub(crate) fn place(
    memories: &mut Vec<MemoryEntry>,
    mark: &mut Mark,
    next: MemoryEntry,
    erased: bool,
) -> bool {
    if let Some(entry) = memories.iter_mut().find(|m| m.id == next.id) {
        mark.written = true;
        // 用户改过的那条已经被新的接替，来源再改也不盖回去。
        if entry.invalid_at_ms.is_some()
            || entry.provenance.written_by != next.provenance.written_by
        {
            return false;
        }
        let revision = |m: &MemoryEntry| m.provenance.dependencies.first().map(|d| d.revision);
        if (entry.content == next.content && entry.topic == next.topic)
            || revision(entry) > revision(&next)
        {
            return false;
        }
        let muted = entry.muted;
        *entry = next;
        entry.muted = muted;
        return true;
    }
    if mark.written || erased {
        return false;
    }
    mark.written = true;
    memories.push(next);
    true
}

impl DaemonMutableState {
    /// 把一份快照落成往事，或更新已有的那条。
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn remember_sayit(
        &mut self,
        glit_home: &Path,
        marks: &mut SayItMemories,
        key: &SayItSourceKey,
        snapshot: &EwaveSnapshot,
        rev: u64,
        snapshot_sha256: &str,
        at_ms: u64,
        now_ms: u64,
    ) -> Result<()> {
        let Some(composed) = compose(snapshot, &key.session_id) else {
            return Ok(());
        };
        let base = base_id(key);
        let mark = marks.0.entry(base.clone()).or_default();
        let id = entry_id(&base, mark.serial);
        let erased = gleanit_ewave::journal::erased_entries(self.kernel.spine())?
            .iter()
            .any(|(_, gone)| *gone == id);
        let next = remembered(key, id, composed, rev, snapshot_sha256, at_ms);
        let before = self.conscience.clone();
        if place(&mut self.conscience.memories, mark, next, erased) {
            self.finish_sea_write(glit_home, before, WRITER, "从 SayIt 记下一条", now_ms)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::{Mark, place, remembered};
    use gleanit_ewave::SayItSourceKey;

    #[test]
    fn a_late_older_revision_never_covers_the_newer_one() {
        let key = SayItSourceKey {
            user_hash: String::from("u"),
            slice_id: String::from("p"),
            session_id: String::from("s"),
        };
        let at = |rev: u64, text: &str| {
            let composed = (String::from("搬家"), String::from(text));
            remembered(&key, String::from("m"), composed, rev, "sha", 1)
        };
        let (mut memories, mut mark) = (Vec::new(), Mark::default());
        assert!(place(&mut memories, &mut mark, at(5, "春天再搬"), false));
        assert!(!place(&mut memories, &mut mark, at(4, "下个月搬"), false));
        assert_eq!(memories[0].content, "春天再搬");
        assert!(place(&mut memories, &mut mark, at(6, "不搬了"), false));
        assert_eq!(memories[0].content, "不搬了");
    }
}
