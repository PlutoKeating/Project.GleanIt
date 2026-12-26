//! 对海的写入。
//!
//! 写入只有两个来源，各走各的门：
//! - **本人原话与亲手改动**：当前消息里的逐字证据，或管理页上的亲手改动。证据路径可自动形成、
//!   纠正和抑制往事；但只碰往事（记忆条目），永远碰不到核心与底线。
//! - **模型自发的写入**：宿主里的模型自己提出要记点什么。它走仲裁器；没有本地验证的来源
//!   按低权威信息处理，不能获得指令权威。
//!
//! 两个来源都经同一个变更日志落盘：先写成脊柱事件，写不进去就把内存恢复原样。

use std::collections::BTreeSet;
use std::path::Path;

use gleanit_ewave::{
    Authority, Conscience, IdentityBlock, MemoryEntry, MemoryKind, ModelRef, ModelRole, Mutability,
    Proposal, ProposalStatus, ProtectedDirective, ProvenanceRecord, SayItSourceKey,
    SayItTombstoneKind, SerpentineGraph, SignalKind, SourceDeletionPlan, SourceDependency,
};
use gleanit_types::{GleanItError, Result};
use uuid::Uuid;

use crate::daemon::{DaemonMutableState, SEA_ACTOR_SYSTEM, save_graph_snapshot};
use crate::host_sessions::AGENT_NAME_IDENTITY_ID;

/// 变更事件里的执行者标记：他自己。
pub(crate) const SEA_ACTOR_SELF: &str = "self";
/// 变更事件里的执行者标记：本人亲手。
pub(crate) const SEA_ACTOR_OWNER: &str = "owner";
/// 变更事件里的执行者标记：本人原话提供了逐字证据，Agent 据此自动改动。
pub(crate) const SEA_ACTOR_OWNER_EVIDENCE: &str = "owner_evidence";
/// 变更事件里的执行者标记：仲裁器放行的模型提案。
pub(crate) const SEA_ACTOR_ARBITER: &str = "arbiter";

/// 单条往事的正文上限（字符）。更长的内容不该当成一条往事记下。
pub(crate) const MAX_ENTRY_CHARS: usize = 4_000;

/// 身份块里承载自述的那一条的编号。
const IDENTITY_ABOUT_ID: &str = "soul";
const MAX_NAME_CHARS: usize = 64;
/// 自述每次开场都整段带进宿主会话，太长会挤掉别的内容。
const MAX_ABOUT_CHARS: usize = 2_000;

/// 成批写入时，一条变更事件最多带这么多正文。
const MAX_BATCH_BYTES: usize = 1024 * 1024;

/// 一次写入的结果，供回执使用。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct WrittenEntry {
    pub id: String,
    /// 所在的层（`MEMORY` / `USER_PREF`）。
    pub layer: String,
    pub text: String,
    /// 这次改动在脊柱里的序号。
    pub audit_seq: Option<u64>,
}

/// 一次来源删除的结果，供拉取报告使用。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct SourceEraseOutcome {
    pub plan: SourceDeletionPlan,
    pub erased_memory_ids: Vec<String>,
    pub redacted_node_ids: Vec<String>,
    pub graph_erased: bool,
    pub tombstone_snapshot_sha256: Option<String>,
    pub audit_seq: Option<u64>,
}

fn invalid(detail: impl Into<String>) -> GleanItError {
    GleanItError::StorageError {
        detail: detail.into(),
    }
}

/// 先落盘暂存图，写成功后才推进内存里的图。
///
/// 保存失败时调用方仍持有旧图，下一次重试会重新规划删除；不会出现“内存已经删了、
/// 磁盘还留着正文、重试却因为记录消失而直接成功”的空档。
fn persist_staged_graph<F>(
    live: &mut SerpentineGraph,
    staged: SerpentineGraph,
    save: F,
) -> Result<()>
where
    F: FnOnce(&SerpentineGraph) -> Result<()>,
{
    save(&staged)?;
    *live = staged;
    Ok(())
}

fn clean_text(text: &str) -> Result<String> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Err(invalid("要记下的内容是空的。"));
    }
    if trimmed.chars().count() > MAX_ENTRY_CHARS {
        return Err(invalid(format!(
            "这段内容太长了（超过 {MAX_ENTRY_CHARS} 个字符），请先概括成一条。"
        )));
    }
    Ok(trimmed.to_owned())
}

/// 一条往事是谁的事。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum About {
    /// 关于用户本人。
    User,
    /// 你们之间：约定、共同经历、处出来的默契。
    Us,
    /// 其余的事。
    #[default]
    World,
}

impl About {
    /// 记在条目 `about` 里的标签。
    pub(crate) fn tags(self) -> Vec<String> {
        match self {
            Self::User => vec![String::from("user")],
            Self::Us => vec![String::from("us")],
            Self::World => Vec::new(),
        }
    }

    pub(crate) fn parse(text: Option<&str>) -> Self {
        match text {
            Some("user") => Self::User,
            Some("us") => Self::Us,
            _ => Self::World,
        }
    }
}

pub(crate) fn is_about_user(entry: &MemoryEntry) -> bool {
    entry.authority == Authority::UserPref || entry.about.iter().any(|about| about == "user")
}

pub(crate) fn is_about_us(entry: &MemoryEntry) -> bool {
    entry.about.iter().any(|about| about == "us")
}

/// 一条往事是从哪一款产品来的（SayIt、JellIt）；别的来源为空。
pub(crate) fn product_of(entry: &MemoryEntry) -> Option<&str> {
    const PRODUCTS: &[&str] = &["sayit", "jellit"];
    entry
        .provenance
        .dependencies
        .iter()
        .map(|dependency| dependency.product.as_str())
        .chain(
            entry
                .provenance
                .source_event_ids
                .iter()
                .map(|source| source.split(':').next().unwrap_or_default()),
        )
        .find(|product| PRODUCTS.contains(product))
}

/// 要记下的一件事。
#[derive(Clone, Debug, Default)]
pub(crate) struct Note<'a> {
    pub text: &'a str,
    pub about: About,
    pub topic: Option<&'a str>,
    pub source: &'a str,
    /// 同一件事别的说法，换个问法时也找得到。
    pub also: Vec<String>,
}

const MAX_OTHER_PHRASINGS: usize = 6;
const MAX_PHRASING_CHARS: usize = 40;

/// 别的说法只留短的、不重复的几个。
pub(crate) fn clean_phrasings(also: &[String]) -> Vec<String> {
    let mut kept: Vec<String> = Vec::new();
    for phrase in also.iter().map(|phrase| phrase.trim()) {
        let length = phrase.chars().count();
        if (2..=MAX_PHRASING_CHARS).contains(&length) && !kept.iter().any(|k| k == phrase) {
            kept.push(String::from(phrase));
        }
    }
    kept.truncate(MAX_OTHER_PHRASINGS);
    kept
}

/// 一条新的往事。关于用户的落在 `USER_PREF` 这一层。
pub(crate) fn new_entry(
    note: &Note<'_>,
    content: String,
    written_by: &str,
    now_ms: u64,
) -> MemoryEntry {
    let (authority, mutability) = if note.about == About::User {
        (Authority::UserPref, Mutability::user_pref_default())
    } else {
        (Authority::Memory, Mutability::memory_free())
    };
    MemoryEntry {
        id: new_memory_id(),
        kind: MemoryKind::Fact,
        topic: note
            .topic
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .map(String::from),
        content,
        about: note.about.tags(),
        salience: 0.9,
        evidence_count: 1,
        constant: false,
        untrusted: false,
        muted: false,
        pressure_flags: Vec::new(),
        authority,
        mutability,
        valid_from_ms: now_ms,
        invalid_at_ms: None,
        triggers: clean_phrasings(&note.also),
        provenance: ProvenanceRecord {
            written_by: String::from(written_by),
            at_ms: now_ms,
            source_event_ids: vec![String::from(note.source)],
            model: None,
            supersedes: None,
            dependencies: Vec::new(),
        },
    }
}

/// 要成批记下的一条：正文、话题、来源标记。
pub(crate) struct NewMemory {
    pub text: String,
    pub topic: String,
    pub source: String,
}

pub(crate) fn new_memory_id() -> String {
    format!("mem-{}", Uuid::new_v4().simple())
}

/// 宿主里的模型：模型自发写入时的提案来源。
fn host_model_ref(source: &str) -> ModelRef {
    ModelRef {
        role: ModelRole::Primary,
        reference: String::from(source),
        provider_hash: None,
        model_hash: None,
        params_b: None,
        is_on_device_small: false,
    }
}

/// 同一层里编号重复时（旧版本失效后，新版本沿用了同一个编号），把失效的旧版本改名为
/// `编号@失效时刻`。变更日志按「层 + 编号」记条目，编号必须唯一。
fn give_superseded_versions_their_own_ids(conscience: &mut Conscience) {
    let mut seen: BTreeSet<String> = BTreeSet::new();
    // 从后往前：最新的版本保留原编号。
    for entry in conscience.memories.iter_mut().rev() {
        if !seen.insert(entry.id.clone()) {
            let stamp = entry.invalid_at_ms.unwrap_or(entry.valid_from_ms);
            let mut renamed = format!("{}@{stamp}", entry.id);
            let mut bump = 1u32;
            while !seen.insert(renamed.clone()) {
                renamed = format!("{}@{stamp}_{bump}", entry.id);
                bump += 1;
            }
            entry.id = renamed;
        }
    }
    seen.clear();
    for entry in conscience.values.iter_mut().rev() {
        if !seen.insert(entry.id.clone()) {
            let stamp = entry.invalid_at_ms.unwrap_or(entry.valid_from_ms);
            let mut renamed = format!("{}@{stamp}", entry.id);
            let mut bump = 1u32;
            while !seen.insert(renamed.clone()) {
                renamed = format!("{}@{stamp}_{bump}", entry.id);
                bump += 1;
            }
            entry.id = renamed;
        }
    }
}

impl DaemonMutableState {
    /// 提交对良知的改动，再让本机的检索索引跟上并存盘。写不进脊柱时内存恢复原样。
    ///
    /// 改动只写在良知上；索引总是由提交之后的良知对齐出来，不会领先于脊柱。
    pub(crate) fn finish_sea_write(
        &mut self,
        glit_home: &Path,
        before: Conscience,
        actor: &str,
        summary: &str,
        now_ms: u64,
    ) -> Result<Option<u64>> {
        give_superseded_versions_their_own_ids(&mut self.conscience);
        let committed = self.commit_sea(before, actor, summary, now_ms);
        self.graph.align_with_conscience(&self.conscience, now_ms)?;
        let seq = committed?;
        let DaemonMutableState {
            ref mut persisted,
            ref graph,
            ..
        } = *self;
        // 检索索引存盘失败不回滚：它可以由良知重建，良知已经安全地在脊柱里了。
        let _ = save_graph_snapshot(glit_home, persisted, graph);
        Ok(seq)
    }

    /// 本人亲手做的改动：经变更日志落盘，返回审计序号。
    pub(crate) fn finish_owner_write(
        &mut self,
        glit_home: &Path,
        before: Conscience,
        summary: &str,
        now_ms: u64,
    ) -> Result<Option<u64>> {
        self.finish_sea_write(glit_home, before, SEA_ACTOR_OWNER, summary, now_ms)
    }

    /// 他给自己定名字、写自述、立底线。没给的那一项不动；空着交上来算没写清楚，不当作清空。
    /// 底线是完整的一份，接替原来那份。
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn write_myself(
        &mut self,
        glit_home: &Path,
        name: Option<&str>,
        about: Option<&str>,
        lines: Option<Vec<(String, String)>>,
        why: &str,
        source: &str,
        now_ms: u64,
    ) -> Result<()> {
        if name.is_none() && about.is_none() && lines.is_none() {
            return Err(invalid("没有给出名字、自述或底线。"));
        }
        let before = self.conscience.clone();
        self.put_identity(name, about, why, SEA_ACTOR_SELF, source, now_ms)?;
        if let Some(lines) = lines {
            let old = std::mem::take(&mut self.conscience.root_directives);
            self.conscience.root_directives = lines
                .into_iter()
                .enumerate()
                .map(|(index, (title, content))| {
                    // 原样留下的那几条，还是当初立下的时间和缘由。
                    let kept = old
                        .iter()
                        .find(|line| line.title == title && line.content == content);
                    ProtectedDirective {
                        id: format!("root-{}", index + 1),
                        authority: Authority::Root,
                        title,
                        content,
                        created_at_ms: kept.map_or(now_ms, |line| line.created_at_ms),
                        why: kept.map_or_else(|| String::from(why), |line| line.why.clone()),
                    }
                })
                .collect();
        }
        self.finish_sea_write(
            glit_home,
            before,
            SEA_ACTOR_SELF,
            "他改了自己的名字、自述或底线",
            now_ms,
        )
        .map(|_| ())
    }

    /// 换上新的名字、自述。没给的那一项不动；写得不合规矩时什么都不改。
    fn put_identity(
        &mut self,
        name: Option<&str>,
        about: Option<&str>,
        why: &str,
        written_by: &str,
        source: &str,
        now_ms: u64,
    ) -> Result<()> {
        let mut blocks = Vec::new();
        for (id, label, limit, text) in [
            (AGENT_NAME_IDENTITY_ID, "名字", MAX_NAME_CHARS, name),
            (IDENTITY_ABOUT_ID, "自述", MAX_ABOUT_CHARS, about),
        ] {
            let Some(text) = text.map(str::trim) else {
                continue;
            };
            let length = text.chars().count();
            if length == 0 || length > limit {
                return Err(invalid(format!("{label}要写 1 到 {limit} 个字符。")));
            }
            blocks.push(IdentityBlock {
                id: String::from(id),
                label: String::from(label),
                description: String::from(why),
                value: String::from(text),
                char_limit: limit,
                authority: Authority::SelfSoft,
                mutability: Mutability::self_soft_default(),
                pinned: true,
                provenance: ProvenanceRecord {
                    written_by: String::from(written_by),
                    at_ms: now_ms,
                    source_event_ids: vec![String::from(source)],
                    model: None,
                    supersedes: None,
                    dependencies: Vec::new(),
                },
            });
        }
        for block in blocks {
            match self
                .conscience
                .identity
                .iter_mut()
                .find(|old| old.id == block.id)
            {
                Some(old) => *old = block,
                None => self.conscience.identity.push(block),
            }
        }
        Ok(())
    }

    /// 几台设备上的他不一样时，他定下以哪一版为准。
    pub(crate) fn settle_myself(&mut self, version: &str, now_ms: u64) -> Result<()> {
        let keep = self
            .elsewhere
            .iter()
            .find(|other| other.version.to_string() == version)
            .map(|other| other.version)
            .ok_or_else(|| invalid("没有这一版。"))?;
        gleanit_ewave::journal::settle_core(self.kernel.spine_mut(), keep, SEA_ACTOR_SELF, now_ms)
    }

    /// 本人让他记下一件事。
    pub(crate) fn owner_remember(
        &mut self,
        glit_home: &Path,
        note: &Note<'_>,
        now_ms: u64,
    ) -> Result<WrittenEntry> {
        self.remember_written_by(glit_home, note, SEA_ACTOR_OWNER, now_ms)
    }

    /// 本人原话提供了逐字证据，Agent 据此记下一条。
    pub(crate) fn owner_evidence_remember(
        &mut self,
        glit_home: &Path,
        note: &Note<'_>,
        now_ms: u64,
    ) -> Result<WrittenEntry> {
        self.remember_written_by(glit_home, note, SEA_ACTOR_OWNER_EVIDENCE, now_ms)
    }

    /// 记下一条往事，写明是谁写下的（本人亲口说的，或者从本人自己的另一个工具里带进来的）。
    fn remember_written_by(
        &mut self,
        glit_home: &Path,
        note: &Note<'_>,
        written_by: &str,
        now_ms: u64,
    ) -> Result<WrittenEntry> {
        let text = clean_text(note.text)?;
        let before = self.conscience.clone();
        let entry = new_entry(note, text.clone(), written_by, now_ms);
        let mut written = WrittenEntry {
            id: entry.id.clone(),
            layer: String::from(entry.authority.as_str()),
            text,
            audit_seq: None,
        };
        self.conscience.memories.push(entry);
        written.audit_seq =
            self.finish_sea_write(glit_home, before, written_by, "记下一条", now_ms)?;
        Ok(written)
    }

    /// 本人在管理页上改他的自述。改过之后，他下一次见面就知道。
    pub(crate) fn owner_rewrite_about(
        &mut self,
        glit_home: &Path,
        about: &str,
        now_ms: u64,
    ) -> Result<()> {
        let before = self.conscience.clone();
        self.put_identity(
            None,
            Some(about),
            "你在管理页里改的",
            SEA_ACTOR_OWNER,
            "governance",
            now_ms,
        )?;
        self.finish_owner_write(glit_home, before, "本人改了他的自述", now_ms)
            .map(|_| ())
    }

    /// 成批记下。按正文大小分成若干条变更事件，每条事件要么整批落盘、要么什么都没留下。
    pub(crate) fn remember_many(
        &mut self,
        glit_home: &Path,
        items: Vec<NewMemory>,
        about_user: bool,
        written_by: &str,
        now_ms: u64,
    ) -> Result<()> {
        let entries = items
            .into_iter()
            .map(|item| {
                let note = Note {
                    about: if about_user {
                        About::User
                    } else {
                        About::World
                    },
                    topic: Some(&item.topic),
                    source: &item.source,
                    ..Note::default()
                };
                new_entry(&note, item.text, written_by, now_ms)
            })
            .collect();
        self.add_memories(glit_home, entries, written_by, now_ms)
    }

    /// 成批并入写好的条目，按大小分几次落盘。
    pub(crate) fn add_memories(
        &mut self,
        glit_home: &Path,
        entries: Vec<MemoryEntry>,
        written_by: &str,
        now_ms: u64,
    ) -> Result<()> {
        let mut entries = entries.into_iter().peekable();
        while entries.peek().is_some() {
            let before = self.conscience.clone();
            let mut bytes = 0usize;
            while bytes < MAX_BATCH_BYTES
                && let Some(entry) = entries.next()
            {
                bytes += entry.content.len();
                self.conscience.memories.push(entry);
            }
            self.finish_sea_write(glit_home, before, written_by, "带进来一批", now_ms)?;
        }
        Ok(())
    }

    /// 本人抹除若干条，一次落盘。返回真正抹除了几条。
    pub(crate) fn owner_erase_many(
        &mut self,
        glit_home: &Path,
        ids: &BTreeSet<String>,
        now_ms: u64,
    ) -> Result<usize> {
        let before = self.conscience.clone();
        self.conscience.memories.retain(|m| !ids.contains(&m.id));
        let erased = before.memories.len() - self.conscience.memories.len();
        self.finish_owner_write(glit_home, before, "撤回一批", now_ms)?;
        Ok(erased)
    }

    /// 本人纠正一条往事：旧的那条到此为止（留作历史），新的一条接替它。
    pub(crate) fn owner_correct(
        &mut self,
        glit_home: &Path,
        id: &str,
        text: &str,
        source: &str,
        now_ms: u64,
    ) -> Result<WrittenEntry> {
        self.correct_written_by(glit_home, id, text, source, SEA_ACTOR_OWNER, now_ms)
    }

    /// 用户原话提供了逐字证据，Agent 据此纠正并接替旧条目。
    pub(crate) fn owner_evidence_correct(
        &mut self,
        glit_home: &Path,
        id: &str,
        text: &str,
        source: &str,
        now_ms: u64,
    ) -> Result<WrittenEntry> {
        self.correct_written_by(
            glit_home,
            id,
            text,
            source,
            SEA_ACTOR_OWNER_EVIDENCE,
            now_ms,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn correct_written_by(
        &mut self,
        glit_home: &Path,
        id: &str,
        text: &str,
        source: &str,
        written_by: &str,
        now_ms: u64,
    ) -> Result<WrittenEntry> {
        let text = clean_text(text)?;
        let before = self.conscience.clone();
        let Some(old) = self
            .conscience
            .memories
            .iter_mut()
            .find(|m| m.id == id && m.invalid_at_ms.is_none())
        else {
            return Err(invalid(format!(
                "没有找到编号为 {id} 的往事（它可能已经过期或被抹除）。"
            )));
        };
        old.invalid_at_ms = Some(now_ms);
        let mut replacement = old.clone();
        replacement.id = new_memory_id();
        replacement.content = text.clone();
        replacement.valid_from_ms = now_ms;
        replacement.invalid_at_ms = None;
        replacement.untrusted = false;
        replacement.salience = replacement.salience.max(0.9);
        replacement.provenance = ProvenanceRecord {
            written_by: String::from(written_by),
            at_ms: now_ms,
            source_event_ids: vec![String::from(source)],
            model: None,
            supersedes: Some(String::from(id)),
            dependencies: Vec::new(),
        };
        let written = WrittenEntry {
            id: replacement.id.clone(),
            layer: String::from(replacement.authority.as_str()),
            text,
            audit_seq: None,
        };
        self.conscience.memories.push(replacement);
        let mut written = written;
        written.audit_seq =
            self.finish_sea_write(glit_home, before, written_by, "纠正一条", now_ms)?;
        Ok(written)
    }

    /// 本人要求某条往事「不主动提」，或者解除这个要求。
    pub(crate) fn owner_set_muted(
        &mut self,
        glit_home: &Path,
        id: &str,
        muted: bool,
        now_ms: u64,
    ) -> Result<WrittenEntry> {
        self.set_muted_written_by(glit_home, id, muted, SEA_ACTOR_OWNER, now_ms)
    }

    /// 用户原话提供了逐字证据，Agent 据此停止或恢复主动召回。
    pub(crate) fn owner_evidence_set_muted(
        &mut self,
        glit_home: &Path,
        id: &str,
        muted: bool,
        now_ms: u64,
    ) -> Result<WrittenEntry> {
        self.set_muted_written_by(glit_home, id, muted, SEA_ACTOR_OWNER_EVIDENCE, now_ms)
    }

    fn set_muted_written_by(
        &mut self,
        glit_home: &Path,
        id: &str,
        muted: bool,
        written_by: &str,
        now_ms: u64,
    ) -> Result<WrittenEntry> {
        let before = self.conscience.clone();
        let Some(entry) = self.conscience.memories.iter_mut().find(|m| m.id == id) else {
            return Err(invalid(format!("没有找到编号为 {id} 的往事。")));
        };
        entry.muted = muted;
        let written = WrittenEntry {
            id: entry.id.clone(),
            layer: String::from(entry.authority.as_str()),
            text: entry.content.clone(),
            audit_seq: None,
        };
        let summary = if muted {
            "一条往事不再主动提"
        } else {
            "恢复一条往事的主动提"
        };
        let mut written = written;
        written.audit_seq =
            self.finish_sea_write(glit_home, before, written_by, summary, now_ms)?;
        Ok(written)
    }

    /// 抹除单独一条往事：从良知与检索索引里拿掉，并销毁它的钥匙。不可恢复。
    pub(crate) fn owner_erase(
        &mut self,
        glit_home: &Path,
        id: &str,
        now_ms: u64,
    ) -> Result<Option<u64>> {
        if !self.conscience.memories.iter().any(|m| m.id == id) {
            return Err(invalid(format!("没有找到编号为 {id} 的往事。")));
        }
        let before = self.conscience.clone();
        self.conscience.memories.retain(|m| m.id != id);
        self.finish_sea_write(glit_home, before, SEA_ACTOR_OWNER, "本人抹除了一条", now_ms)
    }

    /// 本人要忘掉一件事：连同被它接替的旧说法一起抹除。
    pub(crate) fn owner_forget(
        &mut self,
        glit_home: &Path,
        id: &str,
        now_ms: u64,
    ) -> Result<Option<u64>> {
        if !self.conscience.memories.iter().any(|m| m.id == id) {
            return Err(invalid(format!("没有找到编号为 {id} 的往事。")));
        }
        let mut erased = Vec::new();
        let mut next = Some(String::from(id));
        while let Some(memory) =
            next.and_then(|id| self.conscience.memories.iter().find(|m| m.id == id))
        {
            next = memory.provenance.supersedes.clone();
            erased.push(memory.clone());
        }
        // 先清由它长出来的：这一步没写成就什么都不抹，再试一次就好。
        crate::reflection::ReflectionLedger::update(glit_home, |ledger| {
            for memory in &erased {
                ledger.forget(memory);
            }
        })?;
        crate::reflection::drop_sent(glit_home)?;
        let before = self.conscience.clone();
        let mut next = Some(String::from(id));
        while let Some(id) = next {
            next = self
                .conscience
                .memories
                .iter()
                .position(|m| m.id == id)
                .and_then(|at| self.conscience.memories.remove(at).provenance.supersedes);
        }
        self.finish_sea_write(glit_home, before, SEA_ACTOR_OWNER, "本人抹除了一条", now_ms)
    }

    /// 按外部来源删除派生内容：先规划，再清往事，再清图，最后一次性落盘。
    ///
    /// 规划规则见 `Conscience::plan_source_deletion`：无依赖保留、系统派生的单源或
    /// 混合来源销毁、用户亲手写的显式引用进入待确认。这里只负责把图写到磁盘，并把
    /// 内存图与良知推进到写成功之后；连接文件里的来源账本与游标是调用方的第二笔写，
    /// 必须在图保存成功之后单独原子落盘，再上报远端游标。连接写失败不回滚已落盘的图，
    /// 重试靠快照哈希与来源账本幂等。
    pub(crate) fn erase_source_projection(
        &mut self,
        glit_home: &Path,
        source: &SourceDependency,
        sayit_key: Option<&SayItSourceKey>,
        removal: SayItTombstoneKind,
        now_ms: u64,
    ) -> Result<SourceEraseOutcome> {
        let plan = self.conscience.plan_source_deletion(source);
        let mut outcome = SourceEraseOutcome {
            plan: plan.clone(),
            ..SourceEraseOutcome::default()
        };
        if plan.erase_memory_ids.is_empty() && sayit_key.is_none() {
            return Ok(outcome);
        }

        let before = self.conscience.clone();
        let mut staged_conscience = before.clone();
        let mut staged_graph = self.graph.clone();
        let mut key_blobs: Vec<String> = Vec::new();

        // 先在副本上删图：失败时还没碰往事与脊柱，直接原样返回。
        if let Some(key) = sayit_key {
            let erased = match removal {
                SayItTombstoneKind::ScopeExcluded => {
                    staged_graph.exclude_sayit_subtree_at(key, source.revision, now_ms)
                }
                SayItTombstoneKind::SourceDeleted => {
                    staged_graph.erase_sayit_subtree_at(key, source.revision, now_ms)
                }
                SayItTombstoneKind::Erased => staged_graph.erase_sayit_subtree(key, now_ms),
            };
            match erased {
                Ok(Some(result)) => {
                    outcome.graph_erased = true;
                    outcome.redacted_node_ids = result.redacted_node_ids;
                    outcome.tombstone_snapshot_sha256 = Some(result.tombstone.snapshot_sha256);
                }
                Ok(None) => {}
                Err(err) => {
                    return Err(err);
                }
            }
        }

        for id in &plan.erase_memory_ids {
            if !staged_conscience
                .memories
                .iter()
                .any(|entry| &entry.id == id)
            {
                continue;
            }
            staged_conscience.memories.retain(|entry| &entry.id != id);
            let _ = staged_graph.redact_entry(id, now_ms);
            key_blobs.push(gleanit_ewave::journal::entry_key_blob_name(
                gleanit_ewave::journal::SeaLayer::Memory,
                id,
            ));
            outcome.erased_memory_ids.push(id.clone());
        }

        if outcome.erased_memory_ids.is_empty() && !outcome.graph_erased {
            return Ok(outcome);
        }

        // 图先落盘，写成功后才推进内存；写失败时良知与图都保持原样，重试会重新规划。
        {
            let DaemonMutableState {
                ref mut persisted,
                ref mut graph,
                ..
            } = *self;
            persist_staged_graph(graph, staged_graph, |graph| {
                save_graph_snapshot(glit_home, persisted, graph)
            })?;
        }
        self.conscience = staged_conscience;
        outcome.audit_seq =
            self.finish_owner_write(glit_home, before, "按来源删除派生内容", now_ms)?;
        Ok(outcome)
    }

    /// 撤回一次纠正时用：让被接替的那一条重新生效。
    pub(crate) fn restore_superseded(
        &mut self,
        glit_home: &Path,
        id: &str,
        now_ms: u64,
    ) -> Result<()> {
        let before = self.conscience.clone();
        let Some(entry) = self
            .conscience
            .memories
            .iter_mut()
            .find(|m| m.id == id && m.invalid_at_ms.is_some())
        else {
            return Ok(());
        };
        entry.invalid_at_ms = None;
        self.finish_sea_write(
            glit_home,
            before,
            SEA_ACTOR_SYSTEM,
            "撤回了一次无法核对的纠正",
            now_ms,
        )
        .map(|_| ())
    }

    /// 模型自己提出要记的事。经仲裁器按不可信信号处理；被放行时返回写下的条目。
    pub(crate) fn model_remember(
        &mut self,
        glit_home: &Path,
        note: &Note<'_>,
        now_ms: u64,
    ) -> Result<Option<WrittenEntry>> {
        let text = clean_text(note.text)?;
        let before = self.conscience.clone();
        let target_id = new_memory_id();
        let proposal = Proposal {
            id: format!("prop-{}", Uuid::new_v4().simple()),
            target_id: target_id.clone(),
            target_authority: Authority::Memory,
            new_value: text.clone(),
            rationale: None,
            signal: SignalKind::S8,
            evidence_episode_ids: Vec::new(),
            reflector: host_model_ref(note.source),
            additional_agreements: Vec::new(),
            evidence_hash: String::new(),
            policy_version: String::from("host-session/v1"),
            origin_is_group_non_owner: false,
            owner_device_sig_verified: false,
            supersedes: None,
            created_at_ms: now_ms,
        };
        let DaemonMutableState {
            ref mut arbiter,
            ref mut conscience,
            ref mut graph,
            ref mut kernel,
            ..
        } = *self;
        let report = match arbiter.evaluate_proposals(
            &[proposal],
            conscience,
            graph,
            kernel.spine_mut(),
            now_ms,
        ) {
            Ok(report) => report,
            Err(err) => {
                self.conscience = before;
                return Err(err);
            }
        };
        let accepted = report
            .evaluations
            .first()
            .is_some_and(|evaluation| evaluation.status == ProposalStatus::Accepted);
        if !accepted {
            self.conscience = before;
            return Ok(None);
        }
        // 仲裁器只管放不放行；是谁的事、别的说法、从哪来的在这里补上。
        if let Some(entry) = self
            .conscience
            .memories
            .iter_mut()
            .find(|memory| memory.id == target_id)
        {
            entry.about = note.about.tags();
            entry.triggers = clean_phrasings(&note.also);
            entry.provenance.source_event_ids = vec![String::from(note.source)];
        }
        self.finish_sea_write(
            glit_home,
            before,
            SEA_ACTOR_ARBITER,
            "他自己的一条判断，只当参考",
            now_ms,
        )?;
        Ok(Some(WrittenEntry {
            id: target_id,
            layer: String::from(Authority::Memory.as_str()),
            text,
            audit_seq: None,
        }))
    }
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]
mod staged_graph_save_tests {
    use super::persist_staged_graph;
    use gleanit_ewave::{GraphOptions, ObserveOptions, SerpentineGraph};
    use gleanit_types::GleanItError;

    #[test]
    fn a_failed_graph_save_keeps_the_live_graph_and_retry_persists_the_redaction() {
        let mut live = SerpentineGraph::new(GraphOptions::default()).expect("图");
        let observed = live
            .observe(
                serde_json::json!({ "role": "fact" }),
                ObserveOptions {
                    id: Some(String::from("n_delete")),
                    text: Some(String::from("要删的正文")),
                    ..ObserveOptions::default()
                },
            )
            .expect("节点");
        let mut staged = live.clone();
        staged
            .redact_nodes(std::slice::from_ref(&observed.node.id), 10)
            .expect("抹除节点");
        let live_before = live.to_json_v2().expect("序列化");
        let mut disk: Option<String> = None;
        let mut attempts = 0u32;

        let first = persist_staged_graph(&mut live, staged.clone(), |_graph| {
            attempts += 1;
            Err(GleanItError::StorageError {
                detail: String::from("模拟写盘失败"),
            })
        });
        assert!(first.is_err(), "第一次保存必须失败");
        assert_eq!(attempts, 1);
        assert_eq!(
            live.to_json_v2().expect("序列化"),
            live_before,
            "保存失败时内存图不得推进"
        );
        assert!(disk.is_none(), "失败的保存不得写盘");

        persist_staged_graph(&mut live, staged, |graph| {
            attempts += 1;
            disk = Some(graph.to_json_v2()?);
            Ok(())
        })
        .expect("第二次保存应成功");
        assert_eq!(attempts, 2, "重试必须真的再写一次");
        let disk = disk.expect("第二次必须落盘");
        assert!(!disk.contains("要删的正文"), "落盘快照不得残留已删正文");
        assert!(
            !live.to_json_v2().expect("序列化").contains("要删的正文"),
            "成功后才推进内存图"
        );
    }
}
