//! 按进度续读宿主的对话记录，供后台回想使用。
//!
//! 对话记录只增不减，一段相处可以跨很多天。这里从上次读到的字节位置接着读，
//! 每次取出一段大小合适的文字，并给出新的位置；调用方在这一段真正沉淀之后才保存位置，
//! 所以中途失败不会漏掉任何一段。无痕期间说的话不会被取出来。

use std::fs;
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};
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
    /// 读到第几个字节；压缩过的记录按解压之后算。
    pub offset: u64,
    /// 压缩过的记录读到末尾时文件有多大：之后只要大小没变，就没有新内容。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub packed_len: Option<u64>,
    /// 读到这里时是否处在无痕状态。
    #[serde(default)]
    pub off_record: bool,
}

impl ReadMark {
    /// 文件现在这么大，是不是还有没读过的。
    pub(crate) fn has_more(&self, file_len: u64) -> bool {
        file_len != self.packed_len.unwrap_or(self.offset)
    }
}

/// zstd 数据开头的四个字节。
const ZSTD_MAGIC: [u8; 4] = [0x28, 0xb5, 0x2f, 0xfd];

/// dsh 把记录逐批压缩后追加；其余宿主写明文。
fn is_packed(file: &mut fs::File) -> std::io::Result<bool> {
    let mut magic = Vec::new();
    file.by_ref().take(4).read_to_end(&mut magic)?;
    file.seek(SeekFrom::Start(0))?;
    Ok(magic == ZSTD_MAGIC)
}

/// 解压着读。最后一批可能正写到一半：读到那里就算到头，留到下次。
struct Unpacked<R: Read>(R);

impl<R: Read> Read for Unpacked<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        match self.0.read(buf) {
            Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => Ok(0),
            other => other,
        }
    }
}

/// 记录末尾最多 `max` 个字节，以及它是否就是从头开始的全部。
pub(crate) fn read_tail(path: &Path, max: u64) -> std::io::Result<(Vec<u8>, bool)> {
    let mut file = fs::File::open(path)?;
    let mut bytes = Vec::new();
    if is_packed(&mut file)? {
        Unpacked(zstd::Decoder::new(file)?).read_to_end(&mut bytes)?;
        let extra = (bytes.len() as u64).saturating_sub(max);
        bytes.drain(..usize::try_from(extra).unwrap_or(usize::MAX));
        return Ok((bytes, extra == 0));
    }
    let start = file.metadata()?.len().saturating_sub(max);
    file.seek(SeekFrom::Start(start))?;
    file.read_to_end(&mut bytes)?;
    Ok((bytes, start == 0))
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
    } else if line.get("type").and_then(Value::as_str) == Some("assistant/message") {
        (line.pointer("/data/message/content")?, "text")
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

/// 这一行是什么时候说的。dsh 记的是毫秒数，其余宿主记的是文字。
fn said_at(line: &Value) -> Option<String> {
    if let Some(text) = line.get("timestamp").and_then(Value::as_str) {
        return Some(String::from(text));
    }
    let seconds = line.get("time")?.as_i64()? / 1_000;
    time::OffsetDateTime::from_unix_timestamp(seconds)
        .ok()?
        .format(&time::format_description::well_known::Rfc3339)
        .ok()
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
    let file_len = file.metadata()?.len();
    let packed = is_packed(&mut file)?;
    let mut at = ReadMark {
        packed_len: None,
        ..mark
    };
    let mut reader: Box<dyn BufRead> = if packed {
        let mut unpacked = BufReader::new(Unpacked(zstd::Decoder::new(file)?));
        let skipped = std::io::copy(&mut unpacked.by_ref().take(at.offset), &mut std::io::sink())?;
        if skipped < at.offset {
            return read_chunk(path, ReadMark::default(), max_chars);
        }
        Box::new(unpacked)
    } else {
        if file_len < at.offset {
            at = ReadMark::default();
        }
        file.seek(SeekFrom::Start(at.offset))?;
        Box::new(BufReader::new(file))
    };
    let mut chunk = TranscriptChunk::default();
    let mut lines: Vec<String> = Vec::new();
    let mut user_lines: Vec<String> = Vec::new();
    let mut chars = 0usize;
    let mut raw = Vec::new();
    loop {
        raw.clear();
        let read = reader.read_until(b'\n', &mut raw)?;
        if read == 0 || raw.last() != Some(&b'\n') {
            at.packed_len = packed.then_some(file_len);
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
                        packed_len: None,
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
            chunk.began_at = said_at(&line);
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
    fn dsh_talks_are_read_from_a_log_that_grows_in_compressed_batches() -> TestResult {
        let said = |kind: &str, text: &str| {
            serde_json::json!({"type": "user/message", "seq": 1, "time": 1_798_000_000_000_u64,
                "data": {"role": "user", "content": [{"type": "text", "text": text}],
                    "source": {"kind": kind}}})
        };
        let batch = |lines: &[serde_json::Value]| {
            let text: String = lines.iter().map(|line| format!("{line}\n")).collect();
            zstd::encode_all(text.as_bytes(), 3)
        };
        let path = std::env::temp_dir().join(format!("glit-chunk-dsh-{}", std::process::id()));
        let mut log = batch(&[
            serde_json::json!({"type": "session", "version": 4}),
            said("user", "我下周搬家"),
            said("gleanit", "带进来的往事"),
        ])?;
        log.extend(batch(&[
            serde_json::json!({"type": "assistant/message", "data": {"message":
            {"role": "assistant", "content": [{"type": "reasoning", "text": "想一想"},
                {"type": "text", "text": "需要列清单吗"}]}}}),
        ])?);
        std::fs::write(&path, &log)?;
        let first = read_chunk(&path, ReadMark::default(), 1_000)?;
        assert_eq!(first.text, "用户：我下周搬家\n模型：需要列清单吗");
        assert_eq!(first.user_text, "我下周搬家");
        assert_eq!(first.began_at.as_deref(), Some("2026-12-23T04:26:40Z"));
        assert!(!first.next.has_more(log.len() as u64), "读完了就不再重复读");

        // 又聊了一句，最后一批只写了一半：先读写完的，写完之后再续上。
        let later = batch(&[said("user", "清单不用了")])?;
        let last = batch(&[said("user", "改成月底搬")])?;
        log.extend(&later);
        let half = [log.as_slice(), &last[..last.len() / 2]].concat();
        std::fs::write(&path, &half)?;
        assert!(first.next.has_more(half.len() as u64));
        let second = read_chunk(&path, first.next, 1_000)?;
        assert_eq!(second.user_text, "清单不用了");
        log.extend(&last);
        std::fs::write(&path, &log)?;
        assert_eq!(
            read_chunk(&path, second.next, 1_000)?.user_text,
            "改成月底搬"
        );
        use crate::host_sessions::transcript_contains_prompt as holds;
        assert_eq!(holds(&path, "改成月底搬"), Some(true));
        assert_eq!(
            holds(&path, "带进来的往事"),
            Some(false),
            "我们附上的不算用户说的"
        );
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
