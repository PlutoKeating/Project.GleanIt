//! SayIt 对外只读接口 v1 的客户端：按修订号增量取记录、上报游标。
//!
//! 写只有两处：上报游标，以及用户同意后把封好的几条交回去（`PUT /v1/context`）。

use gleanit_crypto::{hex_encode, product_envelope::NextLibrary};
use gleanit_types::{GleanItError, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::endpoint::build_rustls_client_config;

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

struct HttpBytes {
    status: u16,
    body: Vec<u8>,
}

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

impl HttpBytes {
    /// 对方还没开放这个接口：三种答法都见过。
    fn not_open(&self) -> bool {
        match self.status {
            404 => true,
            503 => error_code(&self.body).as_deref() == Some("not_ready"),
            403 => error_code(&self.body).as_deref() == Some("product_operation_forbidden"),
            _ => false,
        }
    }
}

enum GetBytesFailure {
    TooLarge { bytes: usize, limit: usize },
    Other(GleanItError),
}

fn error_code(body: &[u8]) -> Option<String> {
    serde_json::from_slice::<serde_json::Value>(body)
        .ok()
        .and_then(|value| {
            value
                .get("error")
                .and_then(|code| code.as_str())
                .map(str::to_owned)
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

/// 交回去的一条。`id` 与 `digest` 对方看得到，都不透出内容；`sealed` 是信封。
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct SayItContextItem {
    pub id: String,
    pub digest: String,
    pub sealed: String,
}

/// 用户在 SayIt 里点开这个请求之前三项都没有。
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct SayItReaderReply {
    #[serde(default)]
    pub b: Option<String>,
    #[serde(default, rename = "gen")]
    pub generation: Option<u64>,
    #[serde(default)]
    pub library: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct SayItLibrary {
    pub product: String,
    #[serde(rename = "gen")]
    pub generation: u64,
    #[serde(rename = "pub")]
    pub public: String,
    pub next: Vec<NextLibrary>,
}

#[derive(Deserialize)]
struct SayItContextReply {
    refused: Vec<String>,
}

/// 交回去之后对方怎么说。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SayItContextOutcome {
    /// 收下了；里面是用户删过、没有收下的编号。
    Stored(Vec<String>),
    /// 用户在 SayIt 里停用了交回来的内容。
    Paused,
    /// 对方刚换过库钥匙，要重新取一次再封。
    Moved,
    /// 对方还没开这个接口。
    NotOpen,
}

/// Product-only reader. Credentials are opaque and are never exposed by Debug/serde.
///
/// ```compile_fail
/// use gleanit_fabric::sayit::SayItClient;
/// fn requires_debug<T: std::fmt::Debug>() {}
/// requires_debug::<SayItClient>();
/// ```
/// ```compile_fail
/// use gleanit_fabric::sayit::SayItClient;
/// fn requires_serialize<T: serde::Serialize>() {}
/// requires_serialize::<SayItClient>();
/// ```
pub struct SayItClient {
    http: reqwest::Client,
    base_url: String,
    authorization: reqwest::header::HeaderValue,
}

fn net(what: &str, _error: impl std::fmt::Display) -> GleanItError {
    GleanItError::StorageError {
        // Never format reqwest/serde errors, target bodies or URLs into IPC/logs.
        detail: format!("SayIt {what} 失败"),
    }
}

impl SayItClient {
    pub fn new(token: &str) -> Result<Self> {
        if token.is_empty()
            || token.len() > 16 * 1024
            || !token.bytes().all(|b| b.is_ascii_graphic())
        {
            return Err(net("凭据格式", "invalid"));
        }
        let value = zeroize::Zeroizing::new(format!("Product {token}"));
        let mut authorization = reqwest::header::HeaderValue::from_str(&value)
            .map_err(|_| net("凭据格式", "invalid"))?;
        authorization.set_sensitive(true);
        let tls = build_rustls_client_config(&[])?;
        let http = reqwest::Client::builder()
            .tls_backend_preconfigured(tls)
            .timeout(std::time::Duration::from_secs(30))
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .no_proxy()
            .build()
            .map_err(|e| net("客户端初始化", e))?;
        Ok(Self {
            http,
            base_url: crate::product_connections::Target::SayIt
                .origin()
                .map_err(|_| net("地址", "invalid"))?,
            authorization,
        })
    }

    #[cfg(feature = "product-test-support")]
    pub fn for_loopback(addr: std::net::SocketAddr, token: &str) -> Result<Self> {
        if !addr.ip().is_loopback() {
            return Err(net("测试地址", "non-loopback"));
        }
        let mut client = Self::new(token)?;
        client.base_url = format!("http://{addr}");
        Ok(client)
    }

    /// 取原始字节：先看 `content-length`，再按实际读到的长度查上限。超过直接报错，不截断。
    async fn get_bytes(
        &self,
        path: &str,
        max_bytes: usize,
    ) -> std::result::Result<HttpBytes, GetBytesFailure> {
        let resp = self
            .http
            .get(format!("{}{path}", self.base_url))
            .header(reqwest::header::AUTHORIZATION, self.authorization.clone())
            .send()
            .await
            .map_err(|e| GetBytesFailure::Other(net("请求", e)))?;
        Self::read_bytes(resp, max_bytes).await
    }

    async fn read_bytes(
        mut resp: reqwest::Response,
        max_bytes: usize,
    ) -> std::result::Result<HttpBytes, GetBytesFailure> {
        let status = resp.status().as_u16();
        // Error envelopes have a separate small limit; only 410's exact code is inspected.
        let max_bytes = if status == 200 { max_bytes } else { 32 * 1024 };
        if let Some(declared) = resp.content_length()
            && declared > max_bytes as u64
        {
            return Err(GetBytesFailure::TooLarge {
                bytes: usize::try_from(declared).unwrap_or(usize::MAX),
                limit: max_bytes,
            });
        }
        let mut body = Vec::new();
        while let Some(chunk) = resp
            .chunk()
            .await
            .map_err(|e| GetBytesFailure::Other(net("读取应答", e)))?
        {
            let next = body.len().saturating_add(chunk.len());
            if next > max_bytes {
                return Err(GetBytesFailure::TooLarge {
                    bytes: next,
                    limit: max_bytes,
                });
            }
            body.extend_from_slice(&chunk);
        }
        // 对方还没开放的接口也答 403，这时凭据没有问题。
        if status == 401
            || (status == 403
                && error_code(&body).as_deref() != Some("product_operation_forbidden"))
        {
            return Err(GetBytesFailure::Other(GleanItError::CredentialRejected {
                detail: String::from("SayIt Product 凭据被拒绝；请重新授权，已提交数据保留。"),
            }));
        }
        Ok(HttpBytes { status, body })
    }

    /// 按 `rev` 增量取变更。`next` 是下一次的 `after`。
    pub async fn changes(
        &self,
        after: u64,
        limit: u32,
    ) -> std::result::Result<SayItChangesPage, SayItReadError> {
        let path = format!("/v1/changes?after={after}&limit={limit}");
        let raw = match self.get_bytes(&path, CHANGES_MAX_BYTES).await {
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
            return Err(SayItReadError::Other(net("变更流", raw.status)));
        }
        if raw.status != 200 {
            return Err(SayItReadError::Other(net("变更流", raw.status)));
        }
        let page: SayItChangesPage = serde_json::from_slice(&raw.body)
            .map_err(|e| SayItReadError::Other(net("解析变更流", e)))?;
        if !in_order(&raw.body, after, page.next) {
            return Err(SayItReadError::Other(net("核对变更流的先后", "order")));
        }
        Ok(page)
    }

    /// 取快照原始字节；成功后逐字节校验地址里的 sha256。
    pub async fn snapshot(&self, sha: &str) -> std::result::Result<Vec<u8>, SayItReadError> {
        if sha.len() != 64 || !sha.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(SayItReadError::Other(net("快照 sha256", "invalid")));
        }
        let path = format!("/v1/snapshots/{sha}");
        let raw = match self.get_bytes(&path, SNAPSHOT_MAX_BYTES).await {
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
            return Err(SayItReadError::Other(net("快照", raw.status)));
        }
        verify_snapshot_sha256(sha, &raw.body).map_err(SayItReadError::Other)?;
        Ok(raw.body)
    }

    pub async fn me(&self) -> Result<SayItAccount> {
        let raw = self
            .get_bytes("/v1/me", 32 * 1024)
            .await
            .map_err(byte_error)?;
        if raw.status != 200 {
            return Err(net("身份核对", raw.status));
        }
        serde_json::from_slice(&raw.body).map_err(|e| net("解析身份", e))
    }

    /// 用这条连接的凭据问一次：它是不是已经在 SayIt 那边撤销了。
    pub async fn revoked(&self) -> Result<bool> {
        let resp = self
            .http
            .get(format!("{}/v1/me", self.base_url))
            .header(reqwest::header::AUTHORIZATION, self.authorization.clone())
            .send()
            .await
            .map_err(|e| net("查连接状态", e))?;
        let status = resp.status().as_u16();
        let body = resp.bytes().await.map_err(|e| net("查连接状态", e))?;
        match (status, error_code(&body).as_deref()) {
            (200, _) => Ok(false),
            (403, Some("product_connection_forbidden")) => Ok(true),
            _ => Err(net("查连接状态", status)),
        }
    }

    /// 点同意的一步：先只送承诺，看到对方的随机数与库公钥之后，再送公钥与自己的随机数。
    /// SayIt 还没开这个接口时为 `None`。
    pub async fn put_reader(
        &self,
        commit: &str,
        revealed: Option<(&str, &str)>,
    ) -> Result<Option<SayItReaderReply>> {
        let mut body = serde_json::json!({ "commit": commit });
        if let Some((public, a)) = revealed {
            body["public"] = public.into();
            body["a"] = a.into();
        }
        let resp = self
            .http
            .put(format!("{}/v1/reader", self.base_url))
            .header(reqwest::header::AUTHORIZATION, self.authorization.clone())
            .json(&body)
            .send()
            .await
            .map_err(|e| net("登记读者", e))?;
        let raw = Self::read_bytes(resp, 32 * 1024)
            .await
            .map_err(byte_error)?;
        match raw.status {
            200 => serde_json::from_slice(&raw.body)
                .map(Some)
                .map_err(|e| net("解析读者答复", e)),
            _ if raw.not_open() => Ok(None),
            status => Err(net("登记读者", status)),
        }
    }

    /// SayIt 现在用第几代库公钥，以及换代时留给这个读者的凭据。
    pub async fn library(&self) -> Result<Option<SayItLibrary>> {
        let raw = self
            .get_bytes("/v1/vault/key", 64 * 1024)
            .await
            .map_err(byte_error)?;
        match raw.status {
            200 => serde_json::from_slice(&raw.body)
                .map(Some)
                .map_err(|e| net("解析库公钥", e)),
            _ if raw.not_open() => Ok(None),
            status => Err(net("取库公钥", status)),
        }
    }

    /// 把封好的几条整份交回去，空列表即清空。连接的用途要能写回。
    pub async fn put_context(&self, items: &[SayItContextItem]) -> Result<SayItContextOutcome> {
        let resp = self
            .http
            .put(format!("{}/v1/context", self.base_url))
            .header(reqwest::header::AUTHORIZATION, self.authorization.clone())
            .json(&serde_json::json!({ "items": items }))
            .send()
            .await
            .map_err(|e| net("交回", e))?;
        let raw = Self::read_bytes(resp, 32 * 1024)
            .await
            .map_err(byte_error)?;
        match (raw.status, error_code(&raw.body).as_deref()) {
            (200, _) => serde_json::from_slice::<SayItContextReply>(&raw.body)
                .map(|reply| SayItContextOutcome::Stored(reply.refused))
                .map_err(|e| net("解析交回结果", e)),
            (409, Some("context_paused")) => Ok(SayItContextOutcome::Paused),
            (412, _) => Ok(SayItContextOutcome::Moved),
            _ if raw.not_open() => Ok(SayItContextOutcome::NotOpen),
            (status, _) => Err(net("交回", status)),
        }
    }

    /// 已经合并并落盘之后才调用。
    pub async fn put_cursor(&self, consumer_id: &str, rev: u64) -> Result<()> {
        if consumer_id.is_empty()
            || consumer_id.len() > 80
            || !consumer_id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_:.@-".contains(&b))
        {
            return Err(net("游标 consumer", "invalid"));
        }
        let resp = self
            .http
            .put(format!(
                "{}/v1/consumers/{consumer_id}/cursor",
                self.base_url
            ))
            .header(reqwest::header::AUTHORIZATION, self.authorization.clone())
            .json(&serde_json::json!({ "rev": rev }))
            .send()
            .await
            .map_err(|e| net("上报游标", e))?;
        let raw = Self::read_bytes(resp, 32 * 1024)
            .await
            .map_err(byte_error)?;
        if raw.status != 200 {
            return Err(net("上报游标", raw.status));
        }
        #[derive(Deserialize)]
        struct Cursor {
            rev: u64,
        }
        let ack: Cursor = serde_json::from_slice(&raw.body).map_err(|e| net("解析游标", e))?;
        if ack.rev < rev {
            return Err(net("游标未确认", "behind"));
        }
        Ok(())
    }
}

fn byte_error(error: GetBytesFailure) -> GleanItError {
    match error {
        GetBytesFailure::Other(error) => error,
        GetBytesFailure::TooLarge { .. } => net("应答超限", "too large"),
    }
}
