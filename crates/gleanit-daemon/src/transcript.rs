//! 按进度续读宿主的对话记录，供后台回想使用。
//!
//! 对话记录只增不减，一段相处可以跨很多天。这里从上次读到的字节位置接着读，
//! 每次取出一段大小合适的文字，并给出新的位置；调用方在这一段真正沉淀之后才保存位置，
//! 所以中途失败不会漏掉任何一段。无痕期间说的话不会被取出来。

use std::fs;
use std::io::{BufRead, BufReader, Seek, SeekFrom};
use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::host_sessions::{detect_off_record_switch, owner_words, typed_user_text};

/// 单条消息最多取这么多字符：整段粘贴的日志、文件不会挤掉前后的对话。
const MAX_MESSAGE_CHARS: usize = 8_000;

/// 宿主以用户身份插入、并非用户说的内容，开头的标记。
const HOST_INSERTED_PREFIXES: &[&str] = &[
    "<command-message>",
    "<command-args>",
    "<local-command-",
    "<bash-input>",
    "<bash-stdout>",
    "<bash-stderr>",
    "<environment_context>",
    "<user_instructions>",
];

/// 一段相处读到了哪里。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct ReadMark {
    pub offset: u64,
    /// 读到这里时是否处在无痕状态。
    #[serde(default)]
    pub off_record: bool,
}

/// 从对话记录里取出的一段。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct TranscriptChunk {
    /// 双方说的话；这一段里没有可回想的内容时为空。
    pub text: String,
    /// 其中用户亲手输入的部分，用来核对纠正的证据。
    pub user_text: String,
    /// 这一段最早一条消息的时间（宿主记录的原文）。
    pub began_at: Option<String>,
    /// 沉淀之后应当保存的位置。
    pub next: ReadMark,
}

fn assistant_text(line: &Value) -> Option<String> {
    let (content, kind) = if line.get("type").and_then(Value::as_str) == Some("response_item") {
        let payload = line.get("payload")?;
        if payload.get("role").and_then(Value::as_str) != Some("assistant") {
            return None;
        }
        (payload.get("content")?, "output_text")
    } else {
        if line.get("type").and_then(Value::as_str) != Some("assistant")
            || line.get("isSidechain").and_then(Value::as_bool) == Some(true)
        {
            return None;
        }
        (line.get("message")?.get("content")?, "text")
    };
    match content {
        Value::String(text) => Some(text.clone()),
        Value::Array(blocks) => Some(
            blocks
                .iter()
                .filter(|b| b.get("type").and_then(Value::as_str) == Some(kind))
                .filter_map(|b| b.get("text").and_then(Value::as_str))
                .collect::<Vec<_>>()
                .join("\n"),
        ),
        _ => None,
    }
}

/// 斜杠命令在对话记录里是带命令名的标记；还原成用户敲的样子。
fn command_in(text: &str) -> Option<&str> {
    let (_, rest) = text.split_once("<command-name>")?;
    Some(rest.split_once("</command-name>")?.0.trim())
}

fn clipped(text: &str) -> String {
    let mut out: String = text.chars().take(MAX_MESSAGE_CHARS).collect();
    if out.len() < text.len() {
        out.push_str("…（后文略）");
    }
    out
}

/// 从 `mark` 接着读，最多取约 `max_chars` 个字符。
///
/// 末尾还没写完的一行留到下次。文件比上次读到的位置还短，说明它被宿主换过，从头读。
pub(crate) fn read_chunk(
    path: &Path,
    mark: ReadMark,
    max_chars: usize,
) -> std::io::Result<TranscriptChunk> {
    let mut file = fs::File::open(path)?;
    let mut at = if file.metadata()?.len() < mark.offset {
        ReadMark::default()
    } else {
        mark
    };
    file.seek(SeekFrom::Start(at.offset))?;
    let mut reader = BufReader::new(file);
    let mut chunk = TranscriptChunk::default();
    let mut lines: Vec<String> = Vec::new();
    let mut user_lines: Vec<String> = Vec::new();
    let mut chars = 0usize;
    let mut raw = Vec::new();
    loop {
        raw.clear();
        let read = reader.read_until(b'\n', &mut raw)?;
        if read == 0 || raw.last() != Some(&b'\n') {
            break;
        }
        let after = at.offset + read as u64;
        let Ok(line) = serde_json::from_slice::<Value>(&raw) else {
            at.offset = after;
            continue;
        };
        let (speaker, text, off_record) =
            if let Some(text) = typed_user_text(&line).map(|text| owner_words(&text)) {
                let switch = detect_off_record_switch(command_in(&text).unwrap_or(&text));
                // 开关无痕的那句话本身也不取。
                if let Some(state) = switch {
                    at = ReadMark {
                        offset: after,
                        off_record: state,
                    };
                    continue;
                }
                ("用户", text, at.off_record)
            } else if let Some(text) = assistant_text(&line) {
                ("模型", text, at.off_record)
            } else {
                at.offset = after;
                continue;
            };
        let text = text.trim();
        if off_record
            || text.is_empty()
            || command_in(text).is_some()
            || HOST_INSERTED_PREFIXES.iter().any(|p| text.starts_with(p))
        {
            at.offset = after;
            continue;
        }
        let text = clipped(text);
        let cost = text.chars().count();
        // 装不下就留给下一段；第一条总是收下，保证每次都有进展。
        if !lines.is_empty() && chars + cost > max_chars {
            break;
        }
        chars += cost;
        if chunk.began_at.is_none() {
            chunk.began_at = line
                .get("timestamp")
                .and_then(Value::as_str)
                .map(String::from);
        }
        if speaker == "用户" {
            user_lines.push(text.clone());
        }
        lines.push(format!("{speaker}：{text}"));
        at.offset = after;
    }
    chunk.text = lines.join("\n");
    chunk.user_text = user_lines.join("\n");
    chunk.next = at;
    Ok(chunk)
}

#[cfg(test)]
mod tests {
    use super::{ReadMark, read_chunk};
    use std::io::Write;
    use std::path::PathBuf;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn file_with(name: &str, lines: &[serde_json::Value]) -> std::io::Result<PathBuf> {
        let path = std::env::temp_dir().join(format!("glit-chunk-{name}-{}", std::process::id()));
        let body: String = lines.iter().map(|line| format!("{line}\n")).collect();
        std::fs::write(&path, body)?;
        Ok(path)
    }

    fn user(text: &str) -> serde_json::Value {
        serde_json::json!({"type": "user", "timestamp": "2026-12-01T08:00:00Z",
            "message": {"role": "user", "content": text}})
    }

    fn assistant(text: &str) -> serde_json::Value {
        serde_json::json!({"type": "assistant",
            "message": {"role": "assistant", "content": [{"type": "text", "text": text}]}})
    }

    #[test]
    fn every_part_of_a_long_talk_is_read_exactly_once() -> TestResult {
        let said: Vec<_> = (0..40).map(|i| user(&format!("第{i:02}件事"))).collect();
        let path = file_with("long", &said)?;
        let mut mark = ReadMark::default();
        let mut seen = Vec::new();
        loop {
            let chunk = read_chunk(&path, mark, 30)?;
            if chunk.text.is_empty() {
                break;
            }
            assert!(chunk.next.offset > mark.offset, "每次都要有进展");
            seen.extend(chunk.user_text.lines().map(String::from));
            mark = chunk.next;
        }
        let expected: Vec<String> = (0..40).map(|i| format!("第{i:02}件事")).collect();
        assert_eq!(seen, expected);

        // 之后接着聊的，从上次的位置续上；没写完的一行等写完再读。
        let mut file = std::fs::OpenOptions::new().append(true).open(&path)?;
        writeln!(file, "{}", user("后来又聊了一句"))?;
        write!(file, "{{\"type\":\"user\"")?;
        let chunk = read_chunk(&path, mark, 1_000)?;
        assert_eq!(chunk.user_text, "后来又聊了一句");
        assert_eq!(read_chunk(&path, chunk.next, 1_000)?.next, chunk.next);
        std::fs::remove_file(&path)?;
        Ok(())
    }

    #[test]
    fn what_was_said_off_the_record_is_never_read_even_across_chunks() -> TestResult {
        let path = file_with(
            "off",
            &[
                user("公开的事"),
                user("接下来这段无痕"),
                user("秘密一"),
                assistant("关于秘密的回答"),
                user("好了，恢复记录"),
                user("后来的事"),
                user("<command-name>/gleanit:off-record</command-name>"),
                user("秘密二"),
            ],
        )?;
        let mut mark = ReadMark::default();
        let mut all = String::new();
        for _ in 0..8 {
            let chunk = read_chunk(&path, mark, 1)?;
            all.push_str(&chunk.text);
            mark = chunk.next;
        }
        assert!(
            all.contains("公开的事") && all.contains("后来的事"),
            "{all}"
        );
        assert!(!all.contains("秘密"), "{all}");
        assert!(mark.off_record, "无痕状态要跟着位置一起记住");
        std::fs::remove_file(&path)?;
        Ok(())
    }

    #[test]
    fn codex_talks_are_read_and_host_inserted_text_is_not() -> TestResult {
        let path = file_with(
            "codex",
            &[
                serde_json::json!({"type": "response_item", "payload": {"role": "user",
                    "content": [{"type": "input_text", "text": "我下周搬家"}],
                    "internal_chat_message_metadata_passthrough": {"content_item_kinds": ["user.text"]}}}),
                serde_json::json!({"type": "response_item", "payload": {"role": "user",
                    "content": [{"type": "input_text", "text": "编程工具塞进来的说明"}]}}),
                serde_json::json!({"type": "response_item", "payload": {"role": "assistant",
                    "content": [{"type": "output_text", "text": "需要列清单吗"}]}}),
                user("<system-reminder>别当成用户说的</system-reminder>"),
            ],
        )?;
        let chunk = read_chunk(&path, ReadMark::default(), 1_000)?;
        assert_eq!(chunk.text, "用户：我下周搬家\n模型：需要列清单吗");
        assert_eq!(chunk.user_text, "我下周搬家");
        std::fs::remove_file(&path)?;
        Ok(())
    }
}
