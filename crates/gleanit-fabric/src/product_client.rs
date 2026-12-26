//! 用一条产品连接的凭据访问 SayIt 或 JellIt：两边交回内容的接口相同，都在这里。
//!
//! 写只有一处：用户同意后把封好的几条交回去（`PUT /v1/context`），以及为此核对钥匙。

use gleanit_crypto::product_envelope::NextLibrary;
use gleanit_types::{GleanItError, Result};
use serde::{Deserialize, Serialize};

use crate::endpoint::build_rustls_client_config;
use crate::product_connections::Target;

pub(crate) struct HttpBytes {
    pub(crate) status: u16,
    pub(crate) body: Vec<u8>,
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

pub(crate) enum GetBytesFailure {
    TooLarge { bytes: usize, limit: usize },
    Other(GleanItError),
}

/// 出错应答里的错误名：多数写在 `error`，JellIt 的「连接已断开」写在 `detail`。
pub(crate) fn error_code(body: &[u8]) -> Option<String> {
    serde_json::from_slice::<serde_json::Value>(body)
        .ok()
        .and_then(|value| {
            value
                .get("error")
                .or_else(|| value.get("detail"))
                .and_then(|code| code.as_str())
                .map(str::to_owned)
        })
}

/// 交回去的一条。`id` 与 `digest` 对方看得到，都不透出内容；`sealed` 是信封。
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ContextItem {
    pub id: String,
    pub digest: String,
    pub sealed: String,
}

/// 用户在产品里点开这个请求之前三项都没有。
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct ReaderReply {
    #[serde(default)]
    pub b: Option<String>,
    #[serde(default, rename = "gen")]
    pub generation: Option<u64>,
    #[serde(default)]
    pub library: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Library {
    pub product: String,
    #[serde(rename = "gen")]
    pub generation: u64,
    #[serde(rename = "pub")]
    pub public: String,
    pub next: Vec<NextLibrary>,
}

#[derive(Deserialize)]
struct ContextReply {
    refused: Vec<String>,
}

/// 交回去之后对方怎么说。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ContextOutcome {
    /// 收下了；里面是用户删过、没有收下的编号。
    Stored(Vec<String>),
    /// 用户在产品里停用了交回来的内容。
    Paused,
    /// 对方刚换过库钥匙，要重新取一次再封。
    Moved,
    /// 对方还没开这个接口。
    NotOpen,
}

/// Product-only client. Credentials are opaque and are never exposed by Debug/serde.
///
/// ```compile_fail
/// use gleanit_fabric::product_client::ProductClient;
/// fn requires_debug<T: std::fmt::Debug>() {}
/// requires_debug::<ProductClient>();
/// ```
/// ```compile_fail
/// use gleanit_fabric::product_client::ProductClient;
/// fn requires_serialize<T: serde::Serialize>() {}
/// requires_serialize::<ProductClient>();
/// ```
pub struct ProductClient {
    target: Target,
    http: reqwest::Client,
    base_url: String,
    authorization: reqwest::header::HeaderValue,
}

fn failed(what: &str) -> GleanItError {
    GleanItError::StorageError {
        detail: format!("Product {what} 失败"),
    }
}

impl ProductClient {
    pub fn new(target: Target, token: &str) -> Result<Self> {
        if token.is_empty()
            || token.len() > 16 * 1024
            || !token.bytes().all(|b| b.is_ascii_graphic())
        {
            return Err(failed("凭据格式"));
        }
        let value = zeroize::Zeroizing::new(format!("Product {token}"));
        let mut authorization =
            reqwest::header::HeaderValue::from_str(&value).map_err(|_| failed("凭据格式"))?;
        authorization.set_sensitive(true);
        let tls = build_rustls_client_config(&[])?;
        let http = reqwest::Client::builder()
            .tls_backend_preconfigured(tls)
            .timeout(std::time::Duration::from_secs(30))
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .no_proxy()
            .build()
            .map_err(|_| failed("客户端初始化"))?;
        Ok(Self {
            target,
            http,
            base_url: target.origin().map_err(|_| failed("地址"))?,
            authorization,
        })
    }

    #[cfg(feature = "product-test-support")]
    pub fn for_loopback(target: Target, addr: std::net::SocketAddr, token: &str) -> Result<Self> {
        if !addr.ip().is_loopback() {
            return Err(failed("测试地址"));
        }
        let mut client = Self::new(target, token)?;
        client.base_url = format!("http://{addr}");
        Ok(client)
    }

    pub(crate) fn failed(&self, what: &str) -> GleanItError {
        GleanItError::StorageError {
            // Never format reqwest/serde errors, target bodies or URLs into IPC/logs.
            detail: format!("{} {what} 失败", self.name()),
        }
    }

    pub(crate) fn name(&self) -> &'static str {
        match self.target {
            Target::SayIt => "SayIt",
            Target::JellIt => "JellIt",
        }
    }

    pub(crate) fn unreadable(&self, error: GetBytesFailure) -> GleanItError {
        match error {
            GetBytesFailure::Other(error) => error,
            GetBytesFailure::TooLarge { .. } => self.failed("应答超限"),
        }
    }

    /// 取原始字节：先看 `content-length`，再按实际读到的长度查上限。超过直接报错，不截断。
    pub(crate) async fn get_bytes(
        &self,
        path: &str,
        max_bytes: usize,
    ) -> std::result::Result<HttpBytes, GetBytesFailure> {
        self.send(
            self.http.get(format!("{}{path}", self.base_url)),
            "请求",
            max_bytes,
        )
        .await
    }

    /// 写一份小的 JSON，应答也只读小的。
    pub(crate) async fn put_json(
        &self,
        path: &str,
        body: &serde_json::Value,
        what: &str,
    ) -> Result<HttpBytes> {
        let request = self.http.put(format!("{}{path}", self.base_url)).json(body);
        self.send(request, what, 32 * 1024)
            .await
            .map_err(|e| self.unreadable(e))
    }

    async fn send(
        &self,
        request: reqwest::RequestBuilder,
        what: &str,
        max_bytes: usize,
    ) -> std::result::Result<HttpBytes, GetBytesFailure> {
        let mut resp = request
            .header(reqwest::header::AUTHORIZATION, self.authorization.clone())
            .send()
            .await
            .map_err(|_| GetBytesFailure::Other(self.failed(what)))?;
        let status = resp.status().as_u16();
        // Error envelopes have a separate small limit; only exact codes are inspected.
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
            .map_err(|_| GetBytesFailure::Other(self.failed("读取应答")))?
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
        let code = error_code(&body);
        if status == 401
            || (status == 403 && code.as_deref() != Some("product_operation_forbidden"))
            || (status == 410 && code.as_deref() == Some("connection_gone"))
        {
            return Err(GetBytesFailure::Other(GleanItError::CredentialRejected {
                detail: format!(
                    "{} Product 凭据被拒绝；请重新授权，已提交数据保留。",
                    self.name()
                ),
            }));
        }
        Ok(HttpBytes { status, body })
    }

    /// 用这条连接的凭据问一次：它是不是已经在产品那边断开了。
    pub async fn revoked(&self) -> Result<bool> {
        let path = match self.target {
            Target::SayIt => "/v1/me",
            Target::JellIt => "/v1/vault/key",
        };
        let failed = || self.failed("查连接状态");
        let resp = self
            .http
            .get(format!("{}{path}", self.base_url))
            .header(reqwest::header::AUTHORIZATION, self.authorization.clone())
            .send()
            .await
            .map_err(|_| failed())?;
        let status = resp.status().as_u16();
        let body = resp.bytes().await.map_err(|_| failed())?;
        match (self.target, status, error_code(&body).as_deref()) {
            (Target::SayIt, 200, _) | (Target::JellIt, 200 | 401 | 404, _) => Ok(false),
            (Target::SayIt, 403, Some("product_connection_forbidden"))
            | (Target::JellIt, 410, Some("connection_gone")) => Ok(true),
            _ => Err(failed()),
        }
    }

    /// 点同意的一步：先只送承诺，看到对方的随机数与库公钥之后，再送公钥与自己的随机数。
    /// 对方还没开这个接口时为 `None`。
    pub async fn put_reader(
        &self,
        commit: &str,
        revealed: Option<(&str, &str)>,
    ) -> Result<Option<ReaderReply>> {
        let mut body = serde_json::json!({ "commit": commit });
        if let Some((public, a)) = revealed {
            body["public"] = public.into();
            body["a"] = a.into();
        }
        let raw = self.put_json("/v1/reader", &body, "登记读者").await?;
        match raw.status {
            200 => serde_json::from_slice(&raw.body)
                .map(Some)
                .map_err(|_| self.failed("解析读者答复")),
            429 => Err(GleanItError::PermissionDenied {
                detail: format!("{} 说这会儿试得太多了，过十分钟再接", self.name()),
            }),
            _ if raw.not_open() => Ok(None),
            _ => Err(self.failed("登记读者")),
        }
    }

    /// 对方现在用第几代库公钥，以及换代时留给这个读者的凭据。
    pub async fn library(&self) -> Result<Option<Library>> {
        let raw = self
            .get_bytes("/v1/vault/key", 64 * 1024)
            .await
            .map_err(|e| self.unreadable(e))?;
        match raw.status {
            200 => serde_json::from_slice(&raw.body)
                .map(Some)
                .map_err(|_| self.failed("解析库公钥")),
            _ if raw.not_open() => Ok(None),
            _ => Err(self.failed("取库公钥")),
        }
    }

    /// 把封好的几条整份交回去，空列表即清空。连接的用途要能写回。
    pub async fn put_context(&self, items: &[ContextItem]) -> Result<ContextOutcome> {
        let body = serde_json::json!({ "items": items });
        let raw = self.put_json("/v1/context", &body, "交回").await?;
        match (raw.status, error_code(&raw.body).as_deref()) {
            (200, _) => serde_json::from_slice::<ContextReply>(&raw.body)
                .map(|reply| ContextOutcome::Stored(reply.refused))
                .map_err(|_| self.failed("解析交回结果")),
            (409, Some("context_paused")) => Ok(ContextOutcome::Paused),
            (412, _) => Ok(ContextOutcome::Moved),
            _ if raw.not_open() => Ok(ContextOutcome::NotOpen),
            _ => Err(self.failed("交回")),
        }
    }
}
