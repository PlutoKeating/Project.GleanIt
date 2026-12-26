//! 接 JellIt：授权码兑换，以及读它那边的事做成了没有。标题只以封给本机的密文出现。
use gleanit_types::{GleanItError, Result};
use serde::Deserialize;
use sha2::{Digest, Sha256};

use crate::product_client::{ProductClient, error_code};
use crate::product_connections::Target;

const MAX_BYTES: usize = 32 * 1024 * 1024;
const V1: &str = "jellit.behavior.v1";

pub struct BehaviorClient(
    reqwest::Client,
    #[cfg(feature = "product-test-support")] Option<std::net::SocketAddr>,
);

pub const PRODUCT_CLIENT: &str = "gleanit-runtime";

#[derive(Clone, Copy)]
pub enum Consent {
    Owner,
    Product(crate::product_connections::Purpose),
}

impl Consent {
    fn client(self) -> &'static str {
        PRODUCT_CLIENT
    }
}
const CALLBACK: &str = "xyz.causally.gleanit://auth";
const AUTHORIZE: &str = "https://id.causally.xyz/oauth2/auth";
const TOKEN: &str = "https://id.causally.xyz/oauth2/token";

/// Short-lived authorization code + S256 verifier. Only carried on authenticated local IPC.
#[derive(Clone, serde::Serialize, serde::Deserialize, zeroize::ZeroizeOnDrop)]
pub struct CodeProof {
    code: String,
    verifier: String,
    /// 从哪个地址回来的；没有就是登记的应用地址。
    #[serde(default)]
    redirect: Option<String>,
}
impl std::fmt::Debug for CodeProof {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("CodeProof([redacted])")
    }
}

/// 本机后台程序接回调的地址，与登录用同一条，端口由系统分配。
#[must_use]
pub fn loopback_callback(port: u16) -> String {
    let issuer = gleanit_crypto::hex_encode(&Sha256::digest("https://id.causally.xyz/"));
    format!("http://127.0.0.1:{port}/oauth/callback/{issuer}")
}

pub fn consent_url(consent: Consent, challenge: &str, state: &str) -> Result<String> {
    consent_url_to(consent, challenge, state, CALLBACK)
}

pub fn consent_url_to(
    consent: Consent,
    challenge: &str,
    state: &str,
    redirect: &str,
) -> Result<String> {
    let mut url = reqwest::Url::parse(AUTHORIZE).map_err(|_| failure("invalid issuer endpoint"))?;
    let scope = match consent {
        Consent::Owner => "openid".to_owned(),
        Consent::Product(purpose) => {
            url.query_pairs_mut().append_pair("prompt", "consent");
            purpose.scopes().join(" ")
        }
    };
    url.query_pairs_mut().extend_pairs([
        ("client_id", consent.client()),
        ("response_type", "code"),
        ("redirect_uri", redirect),
        ("scope", scope.as_str()),
        ("code_challenge_method", "S256"),
        ("code_challenge", challenge),
        ("state", state),
    ]);
    Ok(url.into())
}

pub fn callback_proof(raw: &str, state: &str, verifier: String) -> Result<CodeProof> {
    callback_proof_at(raw, CALLBACK, state, verifier)
}

pub fn callback_proof_at(
    raw: &str,
    redirect: &str,
    state: &str,
    verifier: String,
) -> Result<CodeProof> {
    let mut verifier = zeroize::Zeroizing::new(verifier);
    let (base, _) = raw
        .split_once('?')
        .ok_or_else(|| failure("需要登记的完整回调地址"))?;
    let url = reqwest::Url::parse(raw).map_err(|_| failure("无效回调地址"))?;
    if base != redirect || url.fragment().is_some() {
        return Err(failure("回调地址不匹配"));
    }
    let mut states = url
        .query_pairs()
        .filter(|(k, _)| k == "state")
        .map(|(_, v)| v);
    if states.next().as_deref() != Some(state) || states.next().is_some() {
        return Err(failure("回调 state 不匹配"));
    }
    if url.query_pairs().any(|(k, _)| k == "error") {
        return Err(failure(
            "Luwu 未授予所请求的权限；请确认独立 scope 登记，未连接",
        ));
    }
    let mut codes = url
        .query_pairs()
        .filter(|(k, _)| k == "code")
        .map(|(_, v)| v);
    let code = codes
        .next()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| failure("回调缺少授权码"))?;
    if codes.next().is_some() {
        return Err(failure("回调包含重复授权码"));
    }
    Ok(CodeProof {
        code: code.into_owned(),
        verifier: std::mem::take(&mut *verifier),
        redirect: (redirect != CALLBACK).then(|| String::from(redirect)),
    })
}

impl BehaviorClient {
    fn oauth_endpoint(&self, path: &str) -> String {
        #[cfg(feature = "product-test-support")]
        if let Some(addr) = self.1 {
            return format!("http://{addr}{path}");
        }
        format!("https://id.causally.xyz{path}")
    }

    #[cfg(feature = "product-test-support")]
    pub fn for_loopback(addr: std::net::SocketAddr) -> Result<Self> {
        if !addr.ip().is_loopback() || addr.port() == 0 {
            return Err(failure("non-loopback test endpoint"));
        }
        let mut client = Self::new()?;
        client.1 = Some(addr);
        Ok(client)
    }

    /// Standard authorization_code redemption only; no RFC 8693 exchange, refresh, or client secret.
    pub async fn redeem(
        &self,
        consent: Consent,
        proof: &CodeProof,
    ) -> Result<zeroize::Zeroizing<String>> {
        let mut form = reqwest::Url::parse(TOKEN).map_err(|_| failure("invalid token endpoint"))?;
        form.query_pairs_mut().extend_pairs([
            ("client_id", consent.client()),
            ("grant_type", "authorization_code"),
            (
                "redirect_uri",
                proof.redirect.as_deref().unwrap_or(CALLBACK),
            ),
            ("code", &proof.code),
            ("code_verifier", &proof.verifier),
        ]);
        let r = self
            .0
            .post(self.oauth_endpoint("/oauth2/token"))
            .header("content-type", "application/x-www-form-urlencoded")
            .body(form.query().unwrap_or_default().to_owned())
            .send()
            .await
            .map_err(|_| failure("Luwu 令牌请求失败"))?;
        if !r.status().is_success() {
            return Err(failure("Luwu 拒绝授权码或 scope；未取得授权"));
        }
        #[derive(serde::Deserialize)]
        struct Tokens {
            #[serde(deserialize_with = "secret_string")]
            access_token: zeroize::Zeroizing<String>,
            token_type: String,
            refresh_token: Option<serde::de::IgnoredAny>,
        }
        let bytes = bounded_oauth_body(r).await?;
        let tokens: Tokens =
            serde_json::from_slice(&bytes).map_err(|_| failure("Luwu 令牌响应无效"))?;
        if tokens.refresh_token.is_some() {
            return Err(failure("Product 授权不允许刷新令牌"));
        }
        if !tokens.token_type.eq_ignore_ascii_case("bearer") || tokens.access_token.is_empty() {
            return Err(failure("Luwu 未返回 bearer"));
        }
        Ok(tokens.access_token)
    }

    pub async fn owner_subject(&self, proof: &CodeProof) -> Result<String> {
        let token = self.redeem(Consent::Owner, proof).await?;
        let r = self
            .0
            .get(self.oauth_endpoint("/userinfo"))
            .bearer_auth(token.as_str())
            .send()
            .await
            .map_err(|_| failure("无法向 Luwu 核对所有者"))?;
        if !r.status().is_success() {
            return Err(failure("Luwu 所有者会话无效"));
        }
        #[derive(serde::Deserialize)]
        struct Owner {
            sub: String,
        }
        let bytes = bounded_oauth_body(r).await?;
        let owner: Owner =
            serde_json::from_slice(&bytes).map_err(|_| failure("Luwu 所有者响应无效"))?;
        if owner.sub.is_empty() {
            return Err(failure("Luwu 未返回所有者 sub"));
        }
        Ok(owner.sub)
    }
}

fn secret_string<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> std::result::Result<zeroize::Zeroizing<String>, D::Error> {
    String::deserialize(d).map(zeroize::Zeroizing::new)
}

async fn bounded_oauth_body(
    mut response: reqwest::Response,
) -> Result<zeroize::Zeroizing<Vec<u8>>> {
    const MAX: usize = 32 * 1024;
    let mut bytes = zeroize::Zeroizing::new(Vec::with_capacity(MAX));
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| failure("授权响应未完成"))?
    {
        if chunk.len() > MAX - bytes.len() {
            return Err(failure("授权响应过大"));
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

fn failure(reason: &str) -> GleanItError {
    GleanItError::StorageError {
        detail: format!("JellIt: {reason}"),
    }
}

pub fn deletion_capability(verified_subject: &str) -> String {
    gleanit_crypto::hex_encode(&Sha256::digest(verified_subject.as_bytes()))
}

impl BehaviorClient {
    pub fn new() -> Result<Self> {
        Ok(Self(
            reqwest::Client::builder()
                .tls_backend_preconfigured(crate::endpoint::build_rustls_client_config(&[])?)
                .redirect(reqwest::redirect::Policy::none())
                .retry(reqwest::retry::never())
                .no_proxy()
                .timeout(std::time::Duration::from_secs(30))
                .build()
                .map_err(|_| failure("HTTP initialization failed"))?,
            #[cfg(feature = "product-test-support")]
            None,
        ))
    }
}

/// 那边的一件事：现在怎样了；做完或放下之后，由用户的浏览器把标题封给本机。
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct JellItItem {
    pub item_id: String,
    pub revision: u64,
    pub status: String,
    pub updated_at: String,
    #[serde(default)]
    pub sealed: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct JellItSnapshot {
    schema_version: String,
    pub head_cursor: u64,
    pub items: Vec<JellItItem>,
}

/// 从某处往后发生的事。这里只用得上「删掉了哪件」。
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct JellItEvents {
    schema_version: String,
    pub next_after: u64,
    pub has_more: bool,
    pub events: Vec<JellItEvent>,
    /// 用户在 JellIt 里删掉的、本机交过去的几条。
    #[serde(default)]
    pub context: Vec<JellItRefused>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct JellItEvent {
    pub aggregate_type: String,
    pub aggregate_id: String,
    pub tombstone: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct JellItRefused {
    pub id: String,
    pub digest: String,
}

/// 用这条连接的凭据读 JellIt；交过去的走 [`JellItClient::product`]。
pub struct JellItClient(ProductClient);

impl JellItClient {
    pub fn new(token: &str) -> Result<Self> {
        ProductClient::new(Target::JellIt, token).map(Self)
    }

    #[cfg(feature = "product-test-support")]
    pub fn for_loopback(addr: std::net::SocketAddr, token: &str) -> Result<Self> {
        ProductClient::for_loopback(Target::JellIt, addr, token).map(Self)
    }

    pub fn product(&self) -> &ProductClient {
        &self.0
    }

    pub async fn snapshot(&self) -> Result<JellItSnapshot> {
        let raw = self
            .0
            .get_bytes("/v1/behavior/snapshot", MAX_BYTES)
            .await
            .map_err(|e| self.0.unreadable(e))?;
        serde_json::from_slice::<JellItSnapshot>(&raw.body)
            .ok()
            .filter(|snapshot| raw.status == 200 && snapshot.schema_version == V1)
            .ok_or_else(|| self.0.failed("读取事项"))
    }

    /// 那边已经不留这么早的变更时为 `None`，要从快照重新开始。
    pub async fn events(&self, after: u64) -> Result<Option<JellItEvents>> {
        let raw = self
            .0
            .get_bytes(
                &format!("/v1/behavior/events?after={after}&limit=500"),
                MAX_BYTES,
            )
            .await
            .map_err(|e| self.0.unreadable(e))?;
        if matches!(raw.status, 409 | 410)
            && matches!(
                error_code(&raw.body).as_deref(),
                Some("cursor_ahead" | "cursor_too_old")
            )
        {
            return Ok(None);
        }
        serde_json::from_slice::<JellItEvents>(&raw.body)
            .ok()
            .filter(|page| {
                raw.status == 200
                    && page.schema_version == V1
                    && (!page.has_more || page.next_after > after)
            })
            .map(Some)
            .ok_or_else(|| self.0.failed("读取变更"))
    }
}
