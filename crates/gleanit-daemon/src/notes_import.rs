//! 把你已有的东西带进来：笔记（Markdown、纯文本）、宿主的规则与记忆文件、各家对话导出包、角色卡；
//! 也可以登记一个只读的笔记目录，守护进程定时重读：新增的带进来、改了的接替、删了的抹除。
//!
//! 每次导入是一批，有自己的编号；整批可以撤回（撤回就是逐条抹除，真删）。
//! 导入的内容记作往事，或者按你说的记进「关于我」，都标明来源；不会成为他的核心或你的底线。

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use gleanit_types::{GleanItError, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::daemon::{SharedDaemonCore, now_unix_ms};
use crate::sea_ops::NewMemory;

const WRITTEN_BY: &str = "import";
/// 同一毫秒里的几批也要有不同的编号。
static BATCH_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
/// 一批最多带进这么多条：再多就该先整理。
const MAX_PER_BATCH: usize = 5_000;
const MAX_CHUNK_CHARS: usize = 3_000;
const MIN_CHUNK_CHARS: usize = 12;
/// 单个文件超过这个大小就跳过。
const MAX_FILE_BYTES: u64 = 32 * 1024 * 1024;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportReport {
    pub batch_id: String,
    pub files: usize,
    pub added: usize,
    pub skipped_files: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UndoReport {
    pub batch_id: String,
    pub erased: usize,
}

fn new_batch_id() -> String {
    format!(
        "b{}{:02}",
        now_unix_ms(),
        BATCH_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed) % 100
    )
}

/// 一段要带进来的内容：话题（文件名或对话标题）与正文。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Chunk {
    pub topic: String,
    pub text: String,
    pub origin: String,
}

/// 太长的一段切成几条，一个字也不丢。优先在换行处切，整行都太长时才从中间切。
fn split_long(text: &str) -> Vec<String> {
    let mut parts = Vec::new();
    let mut rest = text;
    while let Some((limit, _)) = rest.char_indices().nth(MAX_CHUNK_CHARS) {
        let cut = rest[..limit].rfind('\n').map_or(limit, |at| at + 1);
        parts.push(String::from(rest[..cut].trim_end()));
        rest = &rest[cut..];
    }
    parts.push(String::from(rest.trim_end()));
    parts.retain(|part| !part.trim().is_empty());
    parts
}

fn chunks_of(topic: &str, origin: &str, text: &str) -> impl Iterator<Item = Chunk> {
    split_long(text).into_iter().map(move |text| Chunk {
        topic: String::from(topic),
        text,
        origin: String::from(origin),
    })
}

/// Markdown 与纯文本：按标题切段，没有标题的按空行切段。
/// 太短的段合进下一段，最后剩下的合进上一段；整篇只有几个字也原样带进来。
pub(crate) fn chunk_markdown(topic: &str, origin: &str, raw: &str) -> Vec<Chunk> {
    let body = raw
        .strip_prefix("---")
        .and_then(|rest| rest.split_once("\n---").map(|(_, after)| after))
        .unwrap_or(raw);
    let mut sections: Vec<String> = Vec::new();
    let mut current = String::new();
    let has_headings = body.lines().any(|line| line.starts_with('#'));
    for line in body.lines() {
        let boundary = if has_headings {
            line.starts_with('#')
        } else {
            line.trim().is_empty()
        };
        if boundary && current.trim().chars().count() >= MIN_CHUNK_CHARS {
            sections.push(current.trim().to_owned());
            current.clear();
        }
        if !(line.trim().is_empty() && current.is_empty()) {
            current.push_str(line);
            current.push('\n');
        }
    }
    let last = current.trim();
    match sections.last_mut() {
        Some(previous) if last.chars().count() < MIN_CHUNK_CHARS => {
            if !last.is_empty() {
                previous.push('\n');
                previous.push_str(last);
            }
        }
        _ => sections.push(last.to_owned()),
    }
    sections
        .iter()
        .flat_map(|text| chunks_of(topic, origin, text))
        .collect()
}

/// 对话导出包（ChatGPT 的 conversations.json、Claude 的 conversations.json）：
/// 一段对话一条，只取用户自己说的话。
pub(crate) fn chunk_chat_export(origin: &str, raw: &str) -> Option<Vec<Chunk>> {
    let value: Value = serde_json::from_str(raw).ok()?;
    let conversations = value.as_array()?;
    let mut out = Vec::new();
    for conversation in conversations {
        let title = conversation["title"]
            .as_str()
            .or_else(|| conversation["name"].as_str())
            .unwrap_or("对话")
            .trim()
            .to_owned();
        let mut said: Vec<String> = Vec::new();
        // Claude 导出：chat_messages[{sender, text}]
        if let Some(messages) = conversation["chat_messages"].as_array() {
            for message in messages {
                if message["sender"].as_str() == Some("human")
                    && let Some(text) = message["text"].as_str()
                {
                    said.push(text.trim().to_owned());
                }
            }
        }
        // ChatGPT 导出：mapping{id: {message: {author: {role}, content: {parts}}}}
        if let Some(mapping) = conversation["mapping"].as_object() {
            let mut entries: Vec<(f64, String)> = mapping
                .values()
                .filter_map(|node| {
                    let message = node.get("message")?;
                    if message["author"]["role"].as_str() != Some("user") {
                        return None;
                    }
                    let text = message["content"]["parts"]
                        .as_array()?
                        .iter()
                        .filter_map(Value::as_str)
                        .collect::<Vec<_>>()
                        .join("\n");
                    let at = message["create_time"].as_f64().unwrap_or(0.0);
                    Some((at, text.trim().to_owned()))
                })
                .collect();
            entries.sort_by(|a, b| a.0.total_cmp(&b.0));
            said.extend(entries.into_iter().map(|(_, text)| text));
        }
        said.retain(|text| !text.is_empty());
        if said.is_empty() {
            continue;
        }
        out.extend(chunks_of(
            &title,
            origin,
            &format!("对话「{title}」里我说过：\n{}", said.join("\n")),
        ));
    }
    Some(out)
}

/// 角色卡（Character Card V1/V2/V3 的 JSON）：设定、性格、场景各一条，只作为往事，不改他的核心。
pub(crate) fn chunk_character_card(origin: &str, value: &Value) -> Option<Vec<Chunk>> {
    let spec = value["spec"].as_str().unwrap_or_default();
    let data = if spec.starts_with("chara_card") {
        &value["data"]
    } else {
        value
    };
    let name = data["name"].as_str()?.trim();
    let has_card_fields = ["description", "personality", "scenario"]
        .iter()
        .any(|field| data[*field].is_string());
    if name.is_empty() || !has_card_fields {
        return None;
    }
    let mut out = Vec::new();
    for (field, label) in [
        ("description", "设定"),
        ("personality", "性格"),
        ("scenario", "场景"),
    ] {
        let text = data[field].as_str().unwrap_or_default().trim();
        if !text.is_empty() {
            out.extend(chunks_of(
                name,
                origin,
                &format!("角色卡「{name}」的{label}：{text}"),
            ));
        }
    }
    (!out.is_empty()).then_some(out)
}

/// PNG 角色卡：卡片 JSON 以 base64 放在 `chara`（V2）或 `ccv3`（V3）文本块里。
pub(crate) fn card_json_from_png(bytes: &[u8]) -> Option<Value> {
    use base64::Engine as _;
    const SIGNATURE: &[u8] = b"\x89PNG\r\n\x1a\n";
    let mut rest = bytes.strip_prefix(SIGNATURE)?;
    let mut found: Option<Value> = None;
    while rest.len() >= 12 {
        let len = u32::from_be_bytes(rest.get(0..4)?.try_into().ok()?) as usize;
        let kind = rest.get(4..8)?;
        let data = rest.get(8..8 + len)?;
        if kind == b"tEXt"
            && let Some(zero) = data.iter().position(|b| *b == 0)
        {
            let (keyword, text) = (&data[..zero], &data[zero + 1..]);
            if keyword == b"ccv3" || (keyword == b"chara" && found.is_none()) {
                let decoded = base64::engine::general_purpose::STANDARD
                    .decode(text)
                    .ok()
                    .and_then(|raw| serde_json::from_slice::<Value>(&raw).ok());
                if decoded.is_some() {
                    found = decoded;
                }
            }
        }
        rest = rest.get(12 + len..)?;
    }
    found
}

/// 收集一个路径下的全部文件。返回是否每个目录都读到了：读漏了就不能拿来判断谁被删了。
fn collect_files(path: &Path, out: &mut Vec<PathBuf>) -> bool {
    let mut complete = true;
    if path.is_dir() {
        let Ok(entries) = fs::read_dir(path) else {
            return false;
        };
        let mut children: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
        children.sort();
        for child in children {
            let hidden = child
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with('.'));
            if !hidden {
                complete &= collect_files(&child, out);
            }
        }
    } else if path.is_file() {
        out.push(path.to_path_buf());
    } else {
        complete = false;
    }
    complete
}

/// 把若干路径（文件或目录）读成要带进来的段落。
pub(crate) fn read_chunks(paths: &[PathBuf]) -> (Vec<Chunk>, usize, Vec<String>) {
    let mut files = Vec::new();
    for path in paths {
        collect_files(path, &mut files);
    }
    let mut chunks = Vec::new();
    let mut skipped = Vec::new();
    let mut read = 0usize;
    for file in files {
        let display = file.display().to_string();
        let ext = file
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase();
        let too_big = fs::metadata(&file).is_ok_and(|m| m.len() > MAX_FILE_BYTES);
        if too_big {
            skipped.push(display);
            continue;
        }
        if ext == "png" {
            match fs::read(&file)
                .ok()
                .and_then(|bytes| card_json_from_png(&bytes))
                .and_then(|card| chunk_character_card(&display, &card))
            {
                Some(mut found) => {
                    read += 1;
                    chunks.append(&mut found);
                }
                None => skipped.push(display),
            }
            continue;
        }
        let Ok(raw) = fs::read_to_string(&file) else {
            skipped.push(display);
            continue;
        };
        let topic = file
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("笔记")
            .to_owned();
        let parsed = match ext.as_str() {
            "md" | "markdown" | "txt" | "text" => Some(chunk_markdown(&topic, &display, &raw)),
            "json" => serde_json::from_str::<Value>(&raw)
                .ok()
                .and_then(|card| chunk_character_card(&display, &card))
                .or_else(|| chunk_chat_export(&display, &raw)),
            _ => None,
        };
        match parsed {
            Some(mut found) => {
                read += 1;
                chunks.append(&mut found);
            }
            None => skipped.push(display),
        }
    }
    (chunks, read, skipped)
}

/// 配对时放到一边的海所在的目录。
#[must_use]
pub fn set_aside_seas(home: &Path) -> Vec<PathBuf> {
    let mut seas: Vec<PathBuf> = fs::read_dir(home)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| {
            entry
                .file_name()
                .to_string_lossy()
                .starts_with("before-pairing-")
        })
        .map(|entry| entry.path())
        .filter(|path| path.join("spine/spine.sqlite").is_file())
        .collect();
    seas.sort();
    seas
}

fn source_tag(batch_id: &str) -> String {
    format!("import:{batch_id}")
}

impl SharedDaemonCore {
    /// 带进一批。返回批次编号，整批可以撤回。
    pub(crate) fn import_notes(&self, paths: &[PathBuf], about_me: bool) -> Result<ImportReport> {
        let (chunks, files, skipped_files) = read_chunks(paths);
        if chunks.len() > MAX_PER_BATCH {
            return Err(GleanItError::StorageError {
                detail: format!(
                    "这一批有 {} 段，超过 {MAX_PER_BATCH} 段的上限：分几次带进来，或者先整理一下。",
                    chunks.len()
                ),
            });
        }
        let batch_id = new_batch_id();
        let home = self.config.gleanit_home.clone();
        let mut guard = self.state.lock().map_err(|_| GleanItError::StorageError {
            detail: String::from("后台程序状态锁中毒"),
        })?;
        let added = chunks.len();
        let tag = source_tag(&batch_id);
        let items = chunks
            .into_iter()
            .map(|chunk| NewMemory {
                source: format!("{tag}:{}", chunk.origin),
                text: chunk.text,
                topic: chunk.topic,
            })
            .collect();
        guard.remember_many(&home, items, about_me, WRITTEN_BY, now_unix_ms())?;
        Ok(ImportReport {
            batch_id,
            files,
            added,
            skipped_files,
        })
    }

    /// 这台机器配对之前自己记下的往事，带进现在这片海。已经有的（同样的正文）不重复带。
    pub(crate) fn import_before_pairing(&self) -> Result<ImportReport> {
        let home = self.config.gleanit_home.clone();
        let batch_id = new_batch_id();
        let tag = source_tag(&batch_id);
        let mut report = ImportReport {
            batch_id,
            ..ImportReport::default()
        };
        let mut found = Vec::new();
        for aside in set_aside_seas(&home) {
            let origin = aside.file_name().unwrap_or_default().to_string_lossy();
            if let Some(sea) = crate::daemon::read_set_aside_sea(&aside)? {
                report.files += 1;
                found.extend(sea.memories.into_iter().map(|mut entry| {
                    entry.provenance.source_event_ids =
                        vec![format!("{tag}:{origin}/{}", entry.id)];
                    entry
                }));
            }
        }
        let mut guard = self.state.lock().map_err(|_| GleanItError::StorageError {
            detail: String::from("后台程序状态锁中毒"),
        })?;
        let mut known: BTreeSet<String> = guard
            .conscience
            .memories
            .iter()
            .map(|entry| entry.content.clone())
            .collect();
        found.retain(|entry| entry.invalid_at_ms.is_none() && known.insert(entry.content.clone()));
        for entry in &mut found {
            entry.id = crate::sea_ops::new_memory_id();
            entry.provenance.supersedes = None;
            entry.provenance.dependencies.clear();
        }
        report.added = found.len();
        guard.add_memories(&home, found, WRITTEN_BY, now_unix_ms())?;
        Ok(report)
    }

    /// 撤回一批：这一批带进来的每一条都抹除（真删）。
    pub(crate) fn undo_import(&self, batch_id: &str) -> Result<UndoReport> {
        let home = self.config.gleanit_home.clone();
        let prefix = format!("{}:", source_tag(batch_id));
        let mut guard = self.state.lock().map_err(|_| GleanItError::StorageError {
            detail: String::from("后台程序状态锁中毒"),
        })?;
        let doomed: BTreeSet<String> = guard
            .conscience
            .memories
            .iter()
            .filter(|m| {
                m.provenance
                    .source_event_ids
                    .iter()
                    .any(|s| s.starts_with(&prefix))
            })
            .map(|m| m.id.clone())
            .collect();
        let erased = guard.owner_erase_many(&home, &doomed, now_unix_ms())?;
        Ok(UndoReport {
            batch_id: String::from(batch_id),
            erased,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::{
        MAX_CHUNK_CHARS, card_json_from_png, chunk_character_card, chunk_chat_export,
        chunk_markdown, split_long,
    };

    #[test]
    fn a_long_passage_is_cut_into_pieces_without_losing_a_character() {
        let line = "湖边第三棵柳树下面埋着一只铁盒。".repeat(20);
        let text = vec![line.as_str(); 30].join("\n") + &"甲".repeat(MAX_CHUNK_CHARS * 2 + 7);
        let parts = split_long(&text);
        assert!(parts.len() > 3);
        assert!(parts.iter().all(|p| p.chars().count() <= MAX_CHUNK_CHARS));
        assert_eq!(parts.concat().replace('\n', ""), text.replace('\n', ""));
        assert_eq!(split_long("短的一段"), ["短的一段"]);
    }

    #[test]
    fn character_cards_come_in_as_plain_memories_from_json_and_png() {
        use base64::Engine as _;
        let card = serde_json::json!({
            "spec": "chara_card_v2",
            "data": {"name": "阿砚", "description": "在旧书店打工的研究生，熟悉每一本绝版书的位置。", "personality": "慢热，讲话很轻，但对书的事一点不含糊。", "first_mes": "欢迎光临。"}
        });
        let chunks = chunk_character_card("c.json", &card).unwrap_or_default();
        assert_eq!(chunks.len(), 2);
        assert!(chunks[0].text.starts_with("角色卡「阿砚」的设定"));
        assert!(
            !chunks.iter().any(|c| c.text.contains("欢迎光临")),
            "开场白不带进来"
        );
        assert!(chunk_character_card("x.json", &serde_json::json!({"name": "只有名字"})).is_none());

        // 手搓一张最小的 PNG：签名 + 一个 tEXt「chara」块 + IEND。
        let payload = base64::engine::general_purpose::STANDARD.encode(card.to_string());
        let mut text = b"chara\0".to_vec();
        text.extend_from_slice(payload.as_bytes());
        let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
        for (kind, data) in [(&b"tEXt"[..], text.as_slice()), (&b"IEND"[..], &b""[..])] {
            png.extend_from_slice(&u32::try_from(data.len()).unwrap_or(0).to_be_bytes());
            png.extend_from_slice(kind);
            png.extend_from_slice(data);
            png.extend_from_slice(&[0, 0, 0, 0]);
        }
        let parsed = card_json_from_png(&png).unwrap_or_default();
        assert_eq!(parsed["data"]["name"], "阿砚");
        assert!(card_json_from_png(b"not a png").is_none());
    }

    #[test]
    fn markdown_is_split_by_headings_and_short_bits_are_merged() {
        let raw = "---\ntitle: x\n---\n# 发布\n发布日定在周四，发版前跑完全量门禁。\n# 杂\n好\n# 数据库\n迁移先在预发环境演练。";
        let chunks = chunk_markdown("项目笔记", "a.md", raw);
        assert_eq!(chunks.len(), 2, "{chunks:?}");
        assert!(chunks[0].text.contains("发布日定在周四"));
        assert!(chunks[1].text.contains("迁移先在预发环境演练"));
        assert!(!chunks.iter().any(|c| c.text.contains("title: x")));
    }

    #[test]
    fn a_few_words_are_never_dropped() {
        let texts = |raw| {
            chunk_markdown("a", "a.md", raw)
                .into_iter()
                .map(|c| c.text)
                .collect::<Vec<_>>()
        };
        assert_eq!(texts("她怕黑\n"), ["她怕黑"]);
        let tail = texts("发布日定在周四，发版前跑完全量门禁。\n\n别忘了");
        assert_eq!(tail, ["发布日定在周四，发版前跑完全量门禁。\n别忘了"]);
        assert!(texts(" \n\n").is_empty());
    }

    #[test]
    fn chat_exports_keep_only_what_the_user_said() {
        let claude = r#"[{"name":"旅行","chat_messages":[{"sender":"human","text":"我十月去京都"},{"sender":"assistant","text":"好的"}]}]"#;
        let chunks = chunk_chat_export("c.json", claude).unwrap_or_default();
        assert_eq!(chunks.len(), 1);
        assert!(chunks[0].text.contains("我十月去京都"));
        assert!(!chunks[0].text.contains("好的"));
        let chatgpt = r#"[{"title":"代码","mapping":{"a":{"message":{"author":{"role":"user"},"create_time":1,"content":{"parts":["帮我看看这个函数"]}}},"b":{"message":{"author":{"role":"assistant"},"content":{"parts":["当然"]}}}}}]"#;
        let chunks = chunk_chat_export("g.json", chatgpt).unwrap_or_default();
        assert_eq!(chunks.len(), 1);
        assert!(chunks[0].text.contains("帮我看看这个函数"));
        assert!(!chunks[0].text.contains("当然"));
        assert!(chunk_chat_export("x.json", "{\"not\":\"a list\"}").is_none());
    }
}

/// 登记的只读笔记目录：每个文件一批，记下它的摘要与批次编号。
const SOURCES_FILE: &str = "imports/sources.json";

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct WatchedFile {
    sha256: String,
    batch_id: String,
    /// 上一轮就没见到它。连续两轮都不在才算真的删了。
    #[serde(default)]
    missing: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct WatchedSource {
    #[serde(default)]
    files: std::collections::BTreeMap<String, WatchedFile>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct SourcesLedger {
    /// 这本账记的是带进谁的海。配对换了海之后，看过的目录要对新的海重新带一遍。
    #[serde(default)]
    agent: Option<gleanit_types::AgentId>,
    #[serde(default)]
    sources: std::collections::BTreeMap<String, WatchedSource>,
}

fn load_sources(glit_home: &Path, agent: gleanit_types::AgentId) -> SourcesLedger {
    let mut ledger: SourcesLedger = fs::read(glit_home.join(SOURCES_FILE))
        .ok()
        .and_then(|raw| serde_json::from_slice(&raw).ok())
        .unwrap_or_default();
    if ledger.agent.replace(agent).is_some_and(|old| old != agent) {
        for source in ledger.sources.values_mut() {
            source.files.clear();
        }
    }
    ledger
}

fn save_sources(glit_home: &Path, ledger: &SourcesLedger) -> Result<()> {
    let bytes = serde_json::to_vec_pretty(ledger).map_err(|e| GleanItError::StorageError {
        detail: format!("无法写出笔记来源: {e}"),
    })?;
    crate::daemon::write_private_file(&glit_home.join(SOURCES_FILE), &bytes)
}

/// 一次重读的结果。
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WatchReport {
    pub sources: Vec<String>,
    pub added: usize,
    pub updated: usize,
    pub erased: usize,
    /// 这一轮读不全的目录（没挂上、没权限）：里面的往事原样留着。
    pub unavailable: Vec<String>,
}

fn digest(bytes: &[u8]) -> String {
    use sha2::Digest as _;
    gleanit_crypto::hex_encode(&sha2::Sha256::digest(bytes))
}

impl SharedDaemonCore {
    /// 登记（或取消登记）一个只读笔记目录，并立即重读一次。取消登记时已经带进来的留着。
    pub(crate) fn watch_notes(&self, path: Option<&Path>, stop: bool) -> Result<WatchReport> {
        let home = self.config.gleanit_home.clone();
        if let Some(path) = path {
            let key = path.to_string_lossy().into_owned();
            let mut ledger = load_sources(&home, self.runtime_info.agent_id);
            if stop {
                ledger.sources.remove(&key);
            } else {
                if !path.is_dir() {
                    return Err(GleanItError::StorageError {
                        detail: format!("{key} 不是一个目录"),
                    });
                }
                ledger.sources.entry(key).or_default();
            }
            save_sources(&home, &ledger)?;
        }
        self.sync_watched_notes()
    }

    /// 重读每个登记的目录：新文件带进来，改了的由新内容接替，连续两轮都不在的抹除。
    pub(crate) fn sync_watched_notes(&self) -> Result<WatchReport> {
        let home = self.config.gleanit_home.clone();
        let mut ledger = load_sources(&home, self.runtime_info.agent_id);
        let mut report = WatchReport {
            sources: ledger.sources.keys().cloned().collect(),
            ..WatchReport::default()
        };
        for root in report.sources.clone() {
            let mut files = Vec::new();
            let complete = collect_files(Path::new(&root), &mut files);
            let known = ledger.sources.entry(root.clone()).or_default();
            // 读不全，或者原来有东西、现在整个空了：多半是没挂上，不当作删除。
            if !complete || (files.is_empty() && !known.files.is_empty()) {
                report.unavailable.push(root);
                continue;
            }
            let mut seen = BTreeSet::new();
            for file in files {
                let key = file.to_string_lossy().into_owned();
                seen.insert(key.clone());
                let Ok(bytes) = fs::read(&file) else {
                    continue;
                };
                let sha = digest(&bytes);
                let source = ledger.sources.entry(root.clone()).or_default();
                if let Some(entry) = source.files.get_mut(&key) {
                    entry.missing = false;
                    if entry.sha256 == sha {
                        continue;
                    }
                }
                // 先带进新的、记下账，再抹除旧的：中途断了只会多一份，不会丢。
                let imported = self.import_notes(std::slice::from_ref(&file), false)?;
                let previous = if imported.added == 0 {
                    source.files.remove(&key)
                } else {
                    source.files.insert(
                        key,
                        WatchedFile {
                            sha256: sha,
                            batch_id: imported.batch_id,
                            missing: false,
                        },
                    )
                };
                save_sources(&home, &ledger)?;
                match previous {
                    Some(old) => {
                        self.undo_import(&old.batch_id)?;
                        report.updated += 1;
                    }
                    None if imported.added > 0 => report.added += 1,
                    None => {}
                }
            }
            let source = ledger.sources.entry(root).or_default();
            let mut gone = Vec::new();
            for (key, entry) in &mut source.files {
                if !seen.contains(key) {
                    if entry.missing {
                        gone.push(key.clone());
                    }
                    entry.missing = true;
                }
            }
            for key in gone {
                if let Some(old) = source.files.remove(&key) {
                    self.undo_import(&old.batch_id)?;
                    report.erased += 1;
                }
            }
        }
        save_sources(&home, &ledger)?;
        Ok(report)
    }
}
