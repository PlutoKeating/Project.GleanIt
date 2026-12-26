//! 公开格式的那一份：`open/gleanit.jsonl`。
//!
//! 一行一条 JSON，字段写在 `spec/export.md`。不靠 GleanIt、不用口令也能完整读回；
//! GleanIt 自己也凭它在空目录里重新开始：内容全在，身份与钥匙是新的。

use std::collections::BTreeMap;
use std::path::Path;

use gleanit_ewave::conscience::{
    Episode, FocusConfig, IdentityBlock, MemoryEntry, PersonaGrant, ProtectedDirective,
    Relationship, ValueEntry,
};
use gleanit_ewave::{Conscience, SerpentineGraph, journal};
use gleanit_types::{GleanItError, Result};
use serde::{Deserialize, Serialize};

use crate::host_sessions::agent_name_of;
use crate::sea_archive::{RestoreReport, in_empty_home};
use crate::sea_ops::SEA_ACTOR_OWNER;

/// 导出包里的位置。
pub const OPEN_PATH: &str = "open/gleanit.jsonl";
/// 检索图：对话的节点、来源的结构，eWave v2 快照。
pub const OPEN_GRAPH_PATH: &str = "open/graph.json";
const FORMAT: &str = "gleanit.export.v1";

/// 一行。`type` 之外的字段就是那一类条目自己的字段。
#[derive(Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Record {
    Header(Header),
    /// 他是谁：名字、自述。
    Identity(IdentityBlock),
    /// 他自己立的底线。
    Line(ProtectedDirective),
    /// 随程序出厂的约束。读回时以当时那个程序自带的为准。
    Constraint(ProtectedDirective),
    /// 看重的与性情。
    Value(ValueEntry),
    Relationship(Relationship),
    Memory(MemoryEntry),
    /// 哪一次相处。只有编号、时间与渠道。
    Episode(Episode),
    Focus(FocusConfig),
    /// 他给出去的、收到的授权。由原来的钥匙签名，读回时不带。
    GrantGiven(PersonaGrant),
    GrantReceived(PersonaGrant),
    /// 送往云端模型之前要抹掉的词。
    PrivateTerm {
        text: String,
    },
}

impl Record {
    const fn kind(&self) -> &'static str {
        match self {
            Self::Header(_) => "header",
            Self::Identity(_) => "identity",
            Self::Line(_) => "line",
            Self::Constraint(_) => "constraint",
            Self::Value(_) => "value",
            Self::Relationship(_) => "relationship",
            Self::Memory(_) => "memory",
            Self::Episode(_) => "episode",
            Self::Focus(_) => "focus",
            Self::GrantGiven(_) => "grant_given",
            Self::GrantReceived(_) => "grant_received",
            Self::PrivateTerm { .. } => "private_term",
        }
    }
}

#[derive(Serialize, Deserialize)]
struct Header {
    format: String,
    exported_at_ms: u64,
    name: String,
    /// 每一类有几条。读的人凭它确认没有缺。
    counts: BTreeMap<String, usize>,
}

fn damaged(detail: impl std::fmt::Display) -> GleanItError {
    GleanItError::IntegrityViolation {
        detail: format!("公开格式的导出读不全：{detail}"),
    }
}

/// 写成一行一条。
pub(crate) fn write(
    conscience: &Conscience,
    private_terms: Vec<String>,
    now_ms: u64,
) -> Result<Vec<u8>> {
    let c = conscience.clone();
    let mut records: Vec<Record> = Vec::new();
    records.extend(c.identity.into_iter().map(Record::Identity));
    records.extend(c.root_directives.into_iter().map(Record::Line));
    records.extend(c.operator_directives.into_iter().map(Record::Constraint));
    records.extend(c.values.into_iter().map(Record::Value));
    records.extend(c.relationships.into_iter().map(Record::Relationship));
    records.extend(c.memories.into_iter().map(Record::Memory));
    records.extend(c.episodes.into_iter().map(Record::Episode));
    records.push(Record::Focus(c.focus));
    records.extend(c.grants_given.into_iter().map(Record::GrantGiven));
    records.extend(c.grants_received.into_iter().map(Record::GrantReceived));
    records.extend(
        private_terms
            .into_iter()
            .map(|text| Record::PrivateTerm { text }),
    );
    let mut counts = BTreeMap::new();
    for record in &records {
        *counts.entry(String::from(record.kind())).or_insert(0) += 1;
    }
    let header = Record::Header(Header {
        format: String::from(FORMAT),
        exported_at_ms: now_ms,
        name: agent_name_of(conscience),
        counts,
    });
    let mut out = Vec::new();
    for record in std::iter::once(&header).chain(&records) {
        serde_json::to_writer(&mut out, record).map_err(|e| GleanItError::SerializationError {
            detail: format!("写公开格式的导出时失败：{e}"),
        })?;
        out.push(b'\n');
    }
    Ok(out)
}

/// 读回来的内容。
struct Opened {
    identity: Vec<IdentityBlock>,
    lines: Vec<ProtectedDirective>,
    values: Vec<ValueEntry>,
    relationships: Vec<Relationship>,
    memories: Vec<MemoryEntry>,
    episodes: Vec<Episode>,
    focus: FocusConfig,
    private_terms: Vec<String>,
}

fn read(raw: &[u8]) -> Result<Opened> {
    let text = std::str::from_utf8(raw).map_err(damaged)?;
    let mut lines = text
        .lines()
        .enumerate()
        .filter(|(_, line)| !line.is_empty())
        .map(|(at, line)| {
            serde_json::from_str::<Record>(line)
                .map_err(|e| damaged(format!("第 {} 行，{e}", at + 1)))
        });
    let Some(Record::Header(header)) = lines.next().transpose()? else {
        return Err(damaged("第一行应当是 header"));
    };
    if header.format != FORMAT {
        return Err(damaged(format!("不认识的格式 {}", header.format)));
    }
    let mut opened = Opened {
        identity: Vec::new(),
        lines: Vec::new(),
        values: Vec::new(),
        relationships: Vec::new(),
        memories: Vec::new(),
        episodes: Vec::new(),
        focus: FocusConfig::default(),
        private_terms: Vec::new(),
    };
    let mut counts = BTreeMap::new();
    for record in lines {
        let record = record?;
        *counts.entry(String::from(record.kind())).or_insert(0) += 1;
        match record {
            Record::Header(_) => return Err(damaged("header 只应有一行")),
            Record::Identity(it) => opened.identity.push(it),
            Record::Line(it) => opened.lines.push(it),
            Record::Value(it) => opened.values.push(it),
            Record::Relationship(it) => opened.relationships.push(it),
            Record::Memory(it) => opened.memories.push(it),
            Record::Episode(it) => opened.episodes.push(it),
            Record::Focus(it) => opened.focus = it,
            Record::PrivateTerm { text } => opened.private_terms.push(text),
            Record::Constraint(_) | Record::GrantGiven(_) | Record::GrantReceived(_) => {}
        }
    }
    if counts != header.counts {
        return Err(damaged(format!(
            "应有 {:?}，实际 {counts:?}",
            header.counts
        )));
    }
    Ok(opened)
}

/// 凭公开格式在一个空的家目录里重新开始。`source` 是整个导出包，或单独的 `gleanit.jsonl`。
pub(crate) fn restore(glit_home: &Path, source: &Path) -> Result<RestoreReport> {
    let zipped = source
        .extension()
        .is_none_or(|ext| !ext.eq_ignore_ascii_case("jsonl"));
    let (raw, graph) = if zipped {
        let raw = gleanit_spine::read_archive_entry(source, OPEN_PATH)?.ok_or_else(|| {
            GleanItError::StorageError {
                detail: String::from(
                    "这份导出里没有 open/gleanit.jsonl。它是旧版本导出的，用口令恢复。",
                ),
            }
        })?;
        (
            raw,
            gleanit_spine::read_archive_entry(source, OPEN_GRAPH_PATH)?,
        )
    } else {
        let raw = std::fs::read(source).map_err(|e| GleanItError::StorageError {
            detail: format!("读不了 {}: {e}", source.display()),
        })?;
        (raw, None)
    };
    let opened = read(&raw)?;
    let graph = graph
        .map(|raw| {
            let text = std::str::from_utf8(&raw).map_err(damaged)?;
            SerpentineGraph::from_json_v2(text)
        })
        .transpose()?;
    in_empty_home(glit_home, |staging| {
        start_again(staging, opened, graph.as_ref())
    })
}

fn start_again(
    home: &Path,
    opened: Opened,
    graph: Option<&SerpentineGraph>,
) -> Result<RestoreReport> {
    let now_ms = crate::daemon::now_unix_ms();
    let (mut spine, before) = crate::daemon::begin_sea(home, graph)?;
    let after = Conscience {
        root_directives: opened.lines,
        identity: opened.identity,
        values: opened.values,
        relationships: opened.relationships,
        memories: opened.memories,
        episodes: opened.episodes,
        focus: opened.focus,
        ..before.clone()
    };
    journal::commit(
        &mut spine,
        Some(&before),
        &after,
        SEA_ACTOR_OWNER,
        "从公开格式的导出读回",
        now_ms,
    )?;
    let kept = journal::replay(&spine)?.ok_or_else(|| damaged("写进去以后读不出来"))?;
    if kept.memories.len() != after.memories.len() {
        return Err(damaged("写进去的往事少了"));
    }
    drop(spine);
    for text in &opened.private_terms {
        crate::owner_identity::change_own_terms(home, text, true)?;
    }
    Ok(RestoreReport {
        agent_name: agent_name_of(&after),
        events_imported: entries(&after),
        memories: after
            .memories
            .iter()
            .filter(|m| m.invalid_at_ms.is_none())
            .count(),
    })
}

fn entries(c: &Conscience) -> usize {
    c.identity.len()
        + c.root_directives.len()
        + c.values.len()
        + c.relationships.len()
        + c.memories.len()
        + c.episodes.len()
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::*;

    const SAMPLE: &str = include_str!("../../../spec/vectors/export_v1.jsonl");

    #[test]
    fn the_published_sample_reads_back_and_writes_out_the_same() {
        let opened = read(SAMPLE.as_bytes()).unwrap();
        let mut constraints = Vec::new();
        for line in SAMPLE.lines() {
            if let Record::Constraint(it) = serde_json::from_str(line).unwrap() {
                constraints.push(it);
            }
        }
        let conscience = Conscience {
            root_directives: opened.lines,
            operator_directives: constraints,
            identity: opened.identity,
            values: opened.values,
            relationships: opened.relationships,
            memories: opened.memories,
            episodes: opened.episodes,
            focus: opened.focus,
            ..crate::daemon::default_seed_conscience(0).unwrap()
        };
        let again = write(&conscience, opened.private_terms, 1_798_265_381_277).unwrap();
        assert_eq!(String::from_utf8(again).unwrap(), SAMPLE);
    }

    #[test]
    fn a_missing_line_or_an_unknown_format_is_refused() {
        let cut: Vec<&str> = SAMPLE.lines().take(5).collect();
        assert!(read(cut.join("\n").as_bytes()).is_err());
        assert!(read(SAMPLE.replace("export.v1", "export.v9").as_bytes()).is_err());
    }
}
