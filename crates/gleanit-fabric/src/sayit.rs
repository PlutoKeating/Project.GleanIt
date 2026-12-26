//! SayIt 对外只读接口 v1 的客户端：按修订号增量取记录、上报游标。
//!
//! 写只有上报游标一处；交回内容在 `product_client`。

use gleanit_crypto::hex_encode;
use gleanit_types::{GleanItError, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::product_client::{GetBytesFailure, ProductClient, error_code};
use crate::product_connections::Target;

/// 单份快照的硬上限。超过就报错，绝不截断。
pub const SNAPSHOT_MAX_BYTES: usize = 32 * 1024 * 1024;

/// 变更流一页（`GET /v1/changes`）。`next` 是下一次请求用的 `after`，不要用最后一条的 `rev`。
///
/// `next` 与 `head_rev` 是分页控制字段：契约要求每个 200 响应都带它们。缺任意一个都按
/// 协议错误处理，避免把“没拿到 head”误当成“已经到 head”而提前清理或推进游标。
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SayItChangesPage {
    pub changes: Vec<SayItChange>,
    pub next: u64,
    pub head_rev: u64,
}

/// 一条变更。不认识的 `op` 落到 `Unknown`，消费方跳过。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum SayItChange {
    Sealed {
        rev: u64,
        user_hash: String,
        slice_id: String,
        session_id: String,
        snapshot_sha256: String,
        compiled_at: u64,
    },
    Edited {
        rev: u64,
        user_hash: String,
        slice_id: String,
        session_id: String,
        snapshot_sha256: String,
        compiled_at: u64,
    },
    Deleted {
        rev: u64,
        user_hash: String,
        slice_id: String,
        session_id: String,
    },
    VocabPut {
        rev: u64,
        term: String,
        aliases: Vec<String>,
        source: String,
    },
    VocabDeleted {
        rev: u64,
        term: String,
    },
    /// 用户在 SayIt 里删掉了这边交回去的一条。
    ContextDeleted {
        rev: u64,
        id: String,
        digest: String,
    },
    #[serde(other)]
    Unknown,
}

/// 变更流与快照读取的错误。非 `410 cursor_too_old` 仍走既有 `GleanItError` 体系。
#[derive(Debug)]
pub enum SayItReadError {
    CursorTooOld,
    SnapshotNotFound,
    SnapshotTooLarge { bytes: usize, limit: usize },
    Other(GleanItError),
}

impl std::fmt::Display for SayItReadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::CursorTooOld => f.write_str(
                "SayIt 变更流游标早于已清理位置（cursor_too_old）：从 after=0 重新拉一遍当前全量",
            ),
            Self::SnapshotNotFound => f.write_str(
                "SayIt 快照不存在（可能已被新版取代或不在令牌范围内）：继续读变更流，稍后可重试",
            ),
            Self::SnapshotTooLarge { bytes, limit } => write!(
                f,
                "SayIt 快照超过 {limit} 字节上限（实际 {bytes} 字节，不截断）"
            ),
            Self::Other(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for SayItReadError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Other(e) => Some(e),
            _ => None,
        }
    }
}

impl From<SayItReadError> for GleanItError {
    fn from(error: SayItReadError) -> Self {
        match error {
            SayItReadError::Other(e) => e,
            other => Self::StorageError {
                detail: other.to_string(),
            },
        }
    }
}

/// 校验快照字节的 sha256。接受大小写十六进制，不接受长度或内容不符。
pub fn verify_snapshot_sha256(expected: &str, bytes: &[u8]) -> Result<()> {
    let expected = expected.trim();
    if expected.len() != 64 || !expected.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(GleanItError::IntegrityViolation {
            detail: format!("快照 sha256 不是 64 位十六进制（长度 {}）", expected.len()),
        });
    }
    let actual = hex_encode(&Sha256::digest(bytes));
    if actual.eq_ignore_ascii_case(expected) {
        Ok(())
    } else {
        Err(GleanItError::IntegrityViolation {
            detail: format!("快照字节的 sha256 与地址不符（期望 {expected}，实际 {actual}）"),
        })
    }
}

/// 变更流一页的 JSON 上限与快照上限同量级；正常一页远小于它。
const CHANGES_MAX_BYTES: usize = SNAPSHOT_MAX_BYTES;

/// 修订号要从 `after` 之后起逐条变大，且不超过 `next`。范围之外的记录会跳过号，不要求连着；
/// 乱了次序就说明丢过或重发过，整页不收，不推进游标。
fn in_order(body: &[u8], after: u64, next: u64) -> bool {
    #[derive(Deserialize)]
    struct Revisions {
        changes: Vec<Revision>,
    }
    #[derive(Deserialize)]
    struct Revision {
        rev: u64,
    }
    serde_json::from_slice::<Revisions>(body).is_ok_and(|page| {
        let mut last = after;
        page.changes
            .iter()
            .all(|change| std::mem::replace(&mut last, change.rev) < change.rev)
            && last <= next
    })
}

/// Product /me has exactly seven required fields. Null project_ids means all
/// projects; a missing field must never silently widen the resource scope.
#[derive(Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SayItAccount {
    pub connection_id: String,
    pub consumer_id: String,
    pub agent_id: String,
    pub generation: u64,
    pub scopes: Vec<String>,
    #[serde(deserialize_with = "required_projects")]
    pub project_ids: Option<Vec<String>>,
    pub head_rev: u64,
}

fn required_projects<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> std::result::Result<Option<Vec<String>>, D::Error> {
    Option::<Vec<String>>::deserialize(d)
}

fn net(what: &str) -> GleanItError {
    GleanItError::StorageError {
        detail: format!("SayIt {what} 失败"),
    }
}

/// 读 SayIt 的记录；交回内容走 [`SayItClient::product`]。
pub struct SayItClient(ProductClient);

impl SayItClient {
    pub fn new(token: &str) -> Result<Self> {
        ProductClient::new(Target::SayIt, token).map(Self)
    }

    #[cfg(feature = "product-test-support")]
    pub fn for_loopback(addr: std::net::SocketAddr, token: &str) -> Result<Self> {
        ProductClient::for_loopback(Target::SayIt, addr, token).map(Self)
    }

    pub fn product(&self) -> &ProductClient {
        &self.0
    }

    /// 按 `rev` 增量取变更。`next` 是下一次的 `after`。
    pub async fn changes(
        &self,
        after: u64,
        limit: u32,
    ) -> std::result::Result<SayItChangesPage, SayItReadError> {
        let path = format!("/v1/changes?after={after}&limit={limit}");
        let raw = match self.0.get_bytes(&path, CHANGES_MAX_BYTES).await {
            Ok(raw) => raw,
            Err(GetBytesFailure::TooLarge { bytes, limit }) => {
                return Err(SayItReadError::Other(GleanItError::StorageError {
                    detail: format!(
                        "SayIt 变更流响应超过 {limit} 字节上限（实际 {bytes}，不截断）"
                    ),
                }));
            }
            Err(GetBytesFailure::Other(e)) => return Err(SayItReadError::Other(e)),
        };
        if raw.status == 410 {
            if error_code(&raw.body).as_deref() == Some("cursor_too_old") {
                return Err(SayItReadError::CursorTooOld);
            }
            return Err(SayItReadError::Other(net("变更流")));
        }
        if raw.status != 200 {
            return Err(SayItReadError::Other(net("变更流")));
        }
        let page: SayItChangesPage = serde_json::from_slice(&raw.body)
            .map_err(|_| SayItReadError::Other(net("解析变更流")))?;
        if !in_order(&raw.body, after, page.next) {
            return Err(SayItReadError::Other(net("核对变更流的先后")));
        }
        Ok(page)
    }

    /// 取快照原始字节；成功后逐字节校验地址里的 sha256。
    pub async fn snapshot(&self, sha: &str) -> std::result::Result<Vec<u8>, SayItReadError> {
        if sha.len() != 64 || !sha.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(SayItReadError::Other(net("快照 sha256")));
        }
        let path = format!("/v1/snapshots/{sha}");
        let raw = match self.0.get_bytes(&path, SNAPSHOT_MAX_BYTES).await {
            Ok(raw) => raw,
            Err(GetBytesFailure::TooLarge { bytes, limit }) => {
                return Err(SayItReadError::SnapshotTooLarge { bytes, limit });
            }
            Err(GetBytesFailure::Other(e)) => return Err(SayItReadError::Other(e)),
        };
        if raw.status == 404 {
            return Err(SayItReadError::SnapshotNotFound);
        }
        if raw.status != 200 {
            return Err(SayItReadError::Other(net("快照")));
        }
        verify_snapshot_sha256(sha, &raw.body).map_err(SayItReadError::Other)?;
        Ok(raw.body)
    }

    pub async fn me(&self) -> Result<SayItAccount> {
        let raw = self
            .0
            .get_bytes("/v1/me", 32 * 1024)
            .await
            .map_err(|e| self.0.unreadable(e))?;
        if raw.status != 200 {
            return Err(net("身份核对"));
        }
        serde_json::from_slice(&raw.body).map_err(|_| net("解析身份"))
    }

    /// 已经合并并落盘之后才调用。
    pub async fn put_cursor(&self, consumer_id: &str, rev: u64) -> Result<()> {
        if consumer_id.is_empty()
            || consumer_id.len() > 80
            || !consumer_id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_:.@-".contains(&b))
        {
            return Err(net("游标 consumer"));
        }
        let path = format!("/v1/consumers/{consumer_id}/cursor");
        let body = serde_json::json!({ "rev": rev });
        let raw = self.0.put_json(&path, &body, "上报游标").await?;
        if raw.status != 200 {
            return Err(net("上报游标"));
        }
        #[derive(Deserialize)]
        struct Cursor {
            rev: u64,
        }
        let ack: Cursor = serde_json::from_slice(&raw.body).map_err(|_| net("解析游标"))?;
        if ack.rev < rev {
            return Err(net("游标未确认"));
        }
        Ok(())
    }
}
