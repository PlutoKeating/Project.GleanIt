//! Narrow HTTP surface of the JellIt edge behavior contract. No mutation or `/now` method.
use gleanit_types::{GleanItError, Result};
use sha2::{Digest, Sha256};

const MAX_BYTES: usize = 32 * 1024 * 1024;

pub struct BehaviorClient(
    reqwest::Client,
    #[cfg(feature = "product-test-support")] Option<std::net::SocketAddr>,
);

pub const PRODUCT_CLIENT: &str = "gleanit-runtime";
pub const READ_SCOPE: &str = "jellit.behavior.read";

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
}
impl std::fmt::Debug for CodeProof {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("CodeProof([redacted])")
    }
}

pub fn consent_url(consent: Consent, challenge: &str, state: &str) -> Result<String> {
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
        ("redirect_uri", CALLBACK),
        ("scope", scope.as_str()),
        ("code_challenge_method", "S256"),
        ("code_challenge", challenge),
        ("state", state),
    ]);
    Ok(url.into())
}

pub fn callback_proof(raw: &str, state: &str, verifier: String) -> Result<CodeProof> {
    let mut verifier = zeroize::Zeroizing::new(verifier);
    let (base, _) = raw
        .split_once('?')
        .ok_or_else(|| failure("需要登记的完整回调地址"))?;
    let url = reqwest::Url::parse(raw).map_err(|_| failure("无效回调地址"))?;
    if base != CALLBACK || url.fragment().is_some() {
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
            ("redirect_uri", CALLBACK),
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
    use serde::Deserialize;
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

pub enum Reply {
    Json(Vec<u8>),
    AuthRequired,
    AccountGone,
    CursorGone,
    MissingReceipt,
}

fn failure(reason: &str) -> GleanItError {
    GleanItError::StorageError {
        detail: format!("JellIt: {reason}"),
    }
}

fn sensitive(token: &str) -> Result<reqwest::header::HeaderValue> {
    let value = zeroize::Zeroizing::new(format!("Product {token}"));
    let mut header = reqwest::header::HeaderValue::from_str(&value)
        .map_err(|_| failure("invalid credential"))?;
    header.set_sensitive(true);
    Ok(header)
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

    pub async fn snapshot(&self, token: &str) -> Result<Reply> {
        self.get("snapshot", Some(token)).await
    }

    pub async fn events(&self, token: &str, after: u64, limit: u64) -> Result<Reply> {
        self.get(&format!("events?after={after}&limit={limit}"), Some(token))
            .await
    }

    pub async fn deletion(&self, capability: &str) -> Result<Reply> {
        if capability.len() != 64 || !capability.bytes().all(|c| c.is_ascii_hexdigit()) {
            return Err(failure("invalid deletion capability"));
        }
        self.get(&format!("deletion/{capability}"), None).await
    }

    async fn get(&self, path: &str, token: Option<&str>) -> Result<Reply> {
        let edge = crate::product_connections::Target::JellIt
            .origin()
            .map_err(|_| failure("地址无效"))?;
        #[cfg(feature = "product-test-support")]
        let edge = self.1.map_or(edge, |addr| format!("http://{addr}"));
        let mut request = self.0.get(format!("{edge}/v1/behavior/{path}"));
        if let Some(token) = token {
            request = request.header("authorization", sensitive(token)?);
        }
        // Never format request errors (URL can contain the deletion capability).
        let mut response = request.send().await.map_err(|_| failure("read failed"))?;
        let status = response.status().as_u16();
        match status {
            401 | 403 if token.is_some() => return Ok(Reply::AuthRequired),
            404 if token.is_none() => return Ok(Reply::MissingReceipt),
            200 | 410 => (),
            _ => return Err(failure(&format!("HTTP {status}"))),
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|_| failure("incomplete response"))?
        {
            if chunk.len() > MAX_BYTES - bytes.len() {
                return Err(failure("response too large"));
            }
            bytes.extend_from_slice(&chunk);
        }
        if status == 200 {
            return Ok(Reply::Json(bytes));
        }
        let value: serde_json::Value =
            serde_json::from_slice(&bytes).map_err(|_| failure("unknown 410"))?;
        match value.get("detail").and_then(|v| v.as_str()) {
            Some("cursor too old") if path.starts_with("events?") => Ok(Reply::CursorGone),
            Some("account deleted") if token.is_some() => Ok(Reply::AccountGone),
            _ => Err(failure("unknown 410")),
        }
    }
}
