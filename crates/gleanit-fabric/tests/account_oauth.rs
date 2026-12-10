//! Only synthetic identities, in-memory CA keys, and real loopback HTTPS.
use std::{
    collections::BTreeMap,
    io::{Read, Write},
    net::TcpListener,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, SystemTime},
};

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use gleanit_fabric::{
    ControlPlaneConfig,
    account::{
        AccountClient, AccountError, AccountRefreshToken, AccountResult, AccountTokens,
        PendingAccountTokens, PendingAuthorization, issuer_callback_path,
    },
};
use rcgen::{BasicConstraints, CertificateParams, IsCa, KeyPair};
use reqwest::Url;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;
const ACCESS: &str = "synthetic-access-secret";
const REFRESH: &str = "synthetic-refresh-secret";
const CODE: &str = "synthetic-code-secret";
const SUB: &str = "synthetic-owner";
const REDIRECT: &str = "http://127.0.0.1:49123/callback";
const SCOPES: &str = "openid gleanit.devices.read gleanit.devices.write offline_access";

// Test convenience only. Production callers MUST seal pending between stages.
trait TestFlow {
    fn begin_bound(&self) -> TestResult<(Url, PendingAuthorization)>;
    async fn verified_finish(
        &self,
        pending: PendingAuthorization,
        callback: &str,
    ) -> AccountResult<AccountTokens>;
    async fn verified_refresh(
        &self,
        credential: &AccountRefreshToken,
    ) -> AccountResult<AccountTokens>;
}
impl TestFlow for AccountClient {
    fn begin_bound(&self) -> TestResult<(Url, PendingAuthorization)> {
        Ok(self.begin(self.loopback_redirect_uri(49123)?.as_str())?)
    }
    async fn verified_finish(
        &self,
        pending: PendingAuthorization,
        callback: &str,
    ) -> AccountResult<AccountTokens> {
        let pending = self.finish(pending, callback).await?;
        self.verify_pending(&pending).await
    }
    async fn verified_refresh(
        &self,
        credential: &AccountRefreshToken,
    ) -> AccountResult<AccountTokens> {
        let pending = self.refresh(credential).await?;
        self.verify_pending(&pending).await
    }
}

#[derive(Clone)]
struct Reply {
    status: u16,
    body: String,
    location: Option<String>,
}
impl Reply {
    fn json(body: Value) -> Self {
        Self {
            status: 200,
            body: body.to_string(),
            location: None,
        }
    }
}
#[derive(Default)]
struct State {
    replies: BTreeMap<String, Reply>,
    requests: Vec<String>,
    chunked: bool,
    single_use_refresh: bool,
    refresh_used: bool,
    registered_callback_path: Option<String>,
}
struct Issuer {
    base: String,
    ca: Vec<u8>,
    leaf: Vec<u8>,
    state: Arc<Mutex<State>>,
    stop: Arc<AtomicBool>,
    worker: Option<thread::JoinHandle<()>>,
}
impl Issuer {
    fn start(san: &str) -> TestResult<Self> {
        let mut ca_params = CertificateParams::new(vec!["synthetic-ca.invalid".into()])?;
        ca_params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        let ca_key = KeyPair::generate()?;
        let ca = ca_params.self_signed(&ca_key)?;
        let signer = rcgen::Issuer::from_params(&ca_params, &ca_key);
        let key = KeyPair::generate()?;
        let leaf = CertificateParams::new(vec![san.into()])?.signed_by(&key, &signer)?;
        let tls = rustls::ServerConfig::builder_with_provider(Arc::new(
            rustls::crypto::ring::default_provider(),
        ))
        .with_safe_default_protocol_versions()?
        .with_no_client_auth()
        .with_single_cert(
            vec![leaf.der().clone()],
            rustls_pki_types::PrivatePkcs8KeyDer::from(key.serialize_der()).into(),
        )?;
        let listener = TcpListener::bind("127.0.0.1:0")?;
        listener.set_nonblocking(true)?;
        let base = format!("https://{}/", listener.local_addr()?);
        let state = Arc::new(Mutex::new(State::default()));
        let stop = Arc::new(AtomicBool::new(false));
        let worker_state = state.clone();
        let worker_stop = stop.clone();
        let tls = Arc::new(tls);
        let worker = thread::spawn(move || {
            while !worker_stop.load(Ordering::SeqCst) {
                let socket = match listener.accept() {
                    Ok((socket, _)) => socket,
                    Err(_) => {
                        thread::sleep(Duration::from_millis(2));
                        continue;
                    }
                };
                let _ = socket.set_read_timeout(Some(Duration::from_secs(2)));
                let _ = socket.set_write_timeout(Some(Duration::from_secs(2)));
                let Ok(connection) = rustls::ServerConnection::new(tls.clone()) else {
                    return;
                };
                let mut stream = rustls::StreamOwned::new(connection, socket);
                let _ = serve(&mut stream, &worker_state);
            }
        });
        let server = Self {
            base,
            ca: ca.der().to_vec(),
            leaf: leaf.der().to_vec(),
            state,
            stop,
            worker: Some(worker),
        };
        server.reply("/.well-known/openid-configuration", Reply::json(json!({
            "issuer": server.base, "authorization_endpoint": format!("{}authorize", server.base),
            "token_endpoint": format!("{}token", server.base), "userinfo_endpoint": format!("{}userinfo", server.base)
        })))?;
        server.reply("/token", Reply::json(token()))?;
        server.reply("/userinfo", Reply::json(json!({"sub": SUB})))?;
        Ok(server)
    }
    fn config(&self) -> TestResult<ControlPlaneConfig> {
        Ok(ControlPlaneConfig::custom(
            &self.base,
            &self.base,
            "synthetic-client",
            &self.base,
            7842,
        )?)
    }
    async fn client(&self) -> TestResult<AccountClient> {
        Ok(AccountClient::new(&self.config()?, Some(&self.ca)).await?)
    }
    fn reply(&self, path: &str, reply: Reply) -> TestResult {
        self.state
            .lock()
            .map_err(|_| "poisoned")?
            .replies
            .insert(path.into(), reply);
        Ok(())
    }
    fn requests(&self, path: &str) -> TestResult<Vec<String>> {
        Ok(self
            .state
            .lock()
            .map_err(|_| "poisoned")?
            .requests
            .iter()
            .filter(|r| {
                r.lines()
                    .next()
                    .is_some_and(|l| l.split_whitespace().nth(1) == Some(path))
            })
            .cloned()
            .collect())
    }
}
impl Drop for Issuer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}
fn serve(
    stream: &mut rustls::StreamOwned<rustls::ServerConnection, std::net::TcpStream>,
    state: &Mutex<State>,
) -> TestResult {
    let mut bytes = Vec::new();
    let mut buf = [0; 2048];
    let header_end = loop {
        let n = stream.read(&mut buf)?;
        if n == 0 {
            return Ok(());
        }
        bytes.extend_from_slice(&buf[..n]);
        if let Some(p) = bytes.windows(4).position(|w| w == b"\r\n\r\n") {
            break p + 4;
        }
    };
    let header = String::from_utf8(bytes[..header_end].to_vec())?;
    let length: usize = header
        .lines()
        .find_map(|l| {
            l.to_ascii_lowercase()
                .strip_prefix("content-length: ")
                .map(str::to_owned)
        })
        .unwrap_or_default()
        .parse()
        .unwrap_or(0);
    while bytes.len() < header_end + length {
        let n = stream.read(&mut buf)?;
        if n == 0 {
            return Ok(());
        }
        bytes.extend_from_slice(&buf[..n]);
    }
    let request = String::from_utf8(bytes)?;
    let path = request.split_whitespace().nth(1).ok_or("path")?.to_owned();
    let (reply, chunked) = {
        let mut state = state.lock().map_err(|_| "poisoned")?;
        state.requests.push(request.clone());
        let reply = if path.starts_with("/authorize?") {
            let url = Url::parse(&format!("https://synthetic.invalid{path}"))?;
            let query: BTreeMap<_, _> = url.query_pairs().into_owned().collect();
            let mut redirect = Url::parse(query.get("redirect_uri").ok_or("redirect_uri")?)?;
            if state.registered_callback_path.as_deref() == Some(redirect.path()) {
                redirect
                    .query_pairs_mut()
                    .append_pair("code", CODE)
                    .append_pair("state", query.get("state").ok_or("state")?);
                Reply {
                    status: 302,
                    body: String::new(),
                    location: Some(redirect.to_string()),
                }
            } else {
                Reply {
                    status: 400,
                    body: "unregistered redirect".into(),
                    location: None,
                }
            }
        } else if path == "/token"
            && request.contains("grant_type=refresh_token")
            && state.single_use_refresh
        {
            if state.refresh_used {
                Reply {
                    status: 400,
                    body: json!({"error":"invalid_grant"}).to_string(),
                    location: None,
                }
            } else {
                state.refresh_used = true;
                state.replies.get(&path).cloned().ok_or("unknown path")?
            }
        } else {
            state.replies.get(&path).cloned().ok_or("unknown path")?
        };
        (reply, state.chunked)
    };
    // A recorded request followed by EOF simulates an ambiguous transport failure.
    if reply.status == 0 {
        return Ok(());
    }
    write!(
        stream,
        "HTTP/1.1 {} Test\r\nContent-Type: application/json\r\nConnection: close\r\n",
        reply.status,
    )?;
    if let Some(location) = reply.location {
        write!(stream, "Location: {location}\r\n")?;
    }
    if chunked {
        write!(stream, "Transfer-Encoding: chunked\r\n\r\n")?;
        for chunk in reply.body.as_bytes().chunks(2048) {
            write!(stream, "{:x}\r\n", chunk.len())?;
            stream.write_all(chunk)?;
            write!(stream, "\r\n")?;
        }
        write!(stream, "0\r\n\r\n")?;
    } else {
        write!(
            stream,
            "Content-Length: {}\r\n\r\n{}",
            reply.body.len(),
            reply.body
        )?;
    }
    stream.flush()?;
    Ok(())
}
fn token() -> Value {
    json!({"access_token": ACCESS, "refresh_token": REFRESH, "token_type": "Bearer", "expires_in": 3600, "scope": SCOPES, "id_token": "unverified.synthetic.jwt"})
}
fn callback(url: &Url) -> TestResult<String> {
    let state = url
        .query_pairs()
        .find(|(k, _)| k == "state")
        .ok_or("state")?
        .1
        .into_owned();
    let redirect = url
        .query_pairs()
        .find(|(k, _)| k == "redirect_uri")
        .ok_or("redirect_uri")?
        .1
        .into_owned();
    Ok(format!("{redirect}?code={CODE}&state={state}"))
}
fn assert_redacted(value: impl std::fmt::Debug) {
    let text = format!("{value:?}");
    for secret in [ACCESS, REFRESH, CODE, SUB, "unverified.synthetic.jwt"] {
        assert!(!text.contains(secret));
    }
}

#[tokio::test]
async fn pkce_exchange_uses_public_client_and_trusted_userinfo() -> TestResult {
    let server = Issuer::start("127.0.0.1")?;
    let client = server.client().await?;
    let (url, pending) = client.begin_bound()?;
    assert_redacted(&client);
    assert_redacted(&pending);
    let pending_debug = format!("{pending:?}");
    let query: BTreeMap<_, _> = url.query_pairs().into_owned().collect();
    assert_eq!(
        query.get("code_challenge_method").map(String::as_str),
        Some("S256")
    );
    assert_eq!(query.get("scope").map(String::as_str), Some(SCOPES));
    assert_eq!(query.get("response_type").map(String::as_str), Some("code"));
    let start = SystemTime::now();
    let tokens = client.verified_finish(pending, &callback(&url)?).await?;
    assert_redacted(&tokens);
    assert_eq!(tokens.access_token(), ACCESS);
    assert_eq!(tokens.refresh_token(), Some(REFRESH));
    assert_eq!(
        tokens.metadata().subject_hash,
        <[u8; 32]>::from(Sha256::digest(SUB.as_bytes()))
    );
    assert_eq!(
        tokens.metadata().authority,
        server.config()?.authority_binding_digest()
    );
    assert!(tokens.metadata().expires_at.is_some_and(|e| e > start));
    let requests = server.requests("/token")?;
    assert_eq!(requests.len(), 1);
    let request = &requests[0];
    assert!(!request.to_ascii_lowercase().contains("authorization:"));
    assert!(!request.contains("client_secret"));
    let body = request.split("\r\n\r\n").nth(1).ok_or("body")?;
    let form: BTreeMap<_, _> = Url::parse(&format!("https://synthetic.invalid/?{body}"))?
        .query_pairs()
        .into_owned()
        .collect();
    assert_eq!(form.get("code").map(String::as_str), Some(CODE));
    assert_eq!(
        form.get("client_id").map(String::as_str),
        Some("synthetic-client")
    );
    assert_eq!(form.get("redirect_uri"), query.get("redirect_uri"));
    let verifier = form.get("code_verifier").ok_or("verifier")?;
    assert!(!pending_debug.contains(verifier));
    assert!(!pending_debug.contains(query.get("state").ok_or("state")?));
    assert_eq!(
        query.get("code_challenge"),
        Some(&URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes())))
    );
    let userinfo = server.requests("/userinfo")?;
    assert_eq!(userinfo.len(), 1);
    assert!(userinfo[0].contains(&format!("Bearer {ACCESS}")));
    assert!(!userinfo[0].lines().next().ok_or("line")?.contains(ACCESS));
    Ok(())
}

#[tokio::test]
async fn callback_rejections_never_exchange_a_code() -> TestResult {
    let server = Issuer::start("127.0.0.1")?;
    let client = server.client().await?;
    for mutation in [
        "state",
        "code_duplicate",
        "state_duplicate",
        "error",
        "fragment",
        "redirect",
        "missing_code",
        "missing_state",
        "empty_code",
        "issuer",
        "duplicate_other",
        "normalized_path",
    ] {
        let (url, pending) = client.begin_bound()?;
        let valid = callback(&url)?;
        let bad = match mutation {
            "state" => valid.replace("state=", "state=wrong"),
            "code_duplicate" => format!("{valid}&code={CODE}"),
            "state_duplicate" => format!("{valid}&state=wrong"),
            "error" => format!("{valid}&error=access_denied"),
            "fragment" => format!("{valid}#fragment"),
            "redirect" => valid.replace(":49123/", ":49124/"),
            "missing_code" => valid.replace(&format!("code={CODE}&"), ""),
            "missing_state" => valid.split("&state=").next().ok_or("callback")?.into(),
            "empty_code" => valid.replace(CODE, ""),
            "issuer" => format!("{valid}&iss=https%3A%2F%2Fwrong.invalid"),
            "normalized_path" => valid.replace("/oauth/callback/", "/other/../oauth/callback/"),
            _ => format!("{valid}&x=1&x=2"),
        };
        let result = client.finish(pending, &bad).await;
        assert!(
            matches!(result, Err(AccountError::InvalidCallback)),
            "{mutation}: {result:?}"
        );
        assert_redacted(result);
    }
    assert!(server.requests("/token")?.is_empty());
    Ok(())
}

#[tokio::test]
async fn only_this_attempts_login_required_callback_counts_as_interrupted() -> TestResult {
    let server = Issuer::start("127.0.0.1")?;
    let client = server.client().await?;
    let (url, pending) = client.begin_bound()?;
    let valid = callback(&url)?;
    let state = valid.split("&state=").nth(1).ok_or("state")?.to_string();
    let base = valid.split_once('?').ok_or("base")?.0.to_string();
    let with = |query: &str| format!("{base}?{query}");
    for error in ["login_required", "interaction_required"] {
        assert!(pending.is_login_interrupted(&with(&format!("error={error}&state={state}"))));
    }
    // CausallyID also sends error_description; it does not change the verdict.
    assert!(pending.is_login_interrupted(&with(&format!(
        "error=login_required&error_description=Sign+in+again+to+continue&state={state}"
    ))));
    for bad in [
        format!("error=access_denied&state={state}"),
        format!("error=login_required&state=wrong{state}"),
        "error=login_required".to_string(),
        format!("error=login_required&code={CODE}&state={state}"),
        format!("error=login_required&error=login_required&state={state}"),
        format!("error=login_required&state={state}&iss=https%3A%2F%2Fwrong.invalid"),
        format!("state={state}"),
    ] {
        assert!(!pending.is_login_interrupted(&with(&bad)), "{bad}");
    }
    assert!(!pending.is_login_interrupted(&format!(
        "{}#x",
        with(&format!("error=login_required&state={state}"))
    )));
    assert!(!pending.is_login_interrupted(
        &with(&format!("error=login_required&state={state}")).replace(":49123/", ":49124/")
    ));
    // Ownership is only the state: replayed or foreign callbacks are not ours.
    assert!(pending.owns_callback(&with(&format!("error=access_denied&state={state}"))));
    assert!(pending.owns_callback(&valid));
    for foreign in [
        format!("error=login_required&state=old{state}"),
        "error=login_required".to_string(),
        format!("state={state}&state={state}"),
    ] {
        assert!(!pending.owns_callback(&with(&foreign)), "{foreign}");
    }
    assert!(!pending.owns_callback("http://127.0.0.1:1/x?state=a"));
    // An interruption is never a code exchange.
    let result = client
        .finish(
            pending,
            &with(&format!("error=login_required&state={state}")),
        )
        .await;
    assert!(matches!(result, Err(AccountError::InvalidCallback)));
    assert!(server.requests("/token")?.is_empty());
    Ok(())
}

#[tokio::test]
async fn discovery_rejects_mismatched_issuer_and_unsafe_endpoints() -> TestResult {
    let server = Issuer::start("127.0.0.1")?;
    for field in [
        "issuer",
        "authorization_endpoint",
        "token_endpoint",
        "userinfo_endpoint",
    ] {
        for bad in [
            "http://127.0.0.1/token",
            "https://user:pass@localhost/token",
            "https://localhost/token#fragment",
        ] {
            let mut discovery = json!({"issuer": server.base, "authorization_endpoint": format!("{}authorize", server.base), "token_endpoint": format!("{}token", server.base), "userinfo_endpoint": format!("{}userinfo", server.base)});
            discovery[field] = json!(bad);
            server.reply("/.well-known/openid-configuration", Reply::json(discovery))?;
            assert!(server.client().await.is_err(), "{field}");
        }
    }
    server.reply("/.well-known/openid-configuration", Reply::json(json!({"issuer": server.base.trim_end_matches('/'), "authorization_endpoint": format!("{}authorize", server.base), "token_endpoint": format!("{}token", server.base), "userinfo_endpoint": format!("{}userinfo", server.base)})))?;
    assert!(server.client().await.is_err());
    Ok(())
}

#[tokio::test]
async fn tls_rejects_untrusted_ca_and_wrong_san() -> TestResult {
    let server = Issuer::start("127.0.0.1")?;
    let other = Issuer::start("wrong.invalid")?;
    assert!(
        AccountClient::new(&server.config()?, Some(&other.ca))
            .await
            .is_err()
    );
    assert!(other.client().await.is_err());
    assert!(
        server
            .requests("/.well-known/openid-configuration")?
            .is_empty()
    );
    assert!(
        other
            .requests("/.well-known/openid-configuration")?
            .is_empty()
    );
    Ok(())
}

#[tokio::test]
async fn explicit_certificate_cannot_bypass_san_as_a_leaf_pin() -> TestResult {
    let server = Issuer::start("wrong.invalid")?;
    assert!(
        AccountClient::new(&server.config()?, Some(&server.leaf))
            .await
            .is_err()
    );
    assert!(
        server
            .requests("/.well-known/openid-configuration")?
            .is_empty()
    );
    Ok(())
}

#[tokio::test]
async fn every_network_stage_rejects_redirects_without_following() -> TestResult {
    for path in ["/.well-known/openid-configuration", "/token", "/userinfo"] {
        let server = Issuer::start("127.0.0.1")?;
        server.reply(
            path,
            Reply {
                status: 302,
                body: ACCESS.into(),
                location: Some(format!("{}leak", server.base)),
            },
        )?;
        if path.contains("well-known") {
            assert!(server.client().await.is_err());
        } else {
            let client = server.client().await?;
            let (url, pending) = client.begin_bound()?;
            let error = client
                .verified_finish(pending, &callback(&url)?)
                .await
                .err()
                .ok_or("accepted redirect")?;
            assert_redacted(error);
            assert!(!error.to_string().contains(ACCESS));
        }
        assert!(server.requests("/leak")?.is_empty());
    }
    Ok(())
}

#[tokio::test]
async fn malformed_tokens_and_missing_scopes_are_rejected() -> TestResult {
    let server = Issuer::start("127.0.0.1")?;
    let client = server.client().await?;
    for case in [
        "missing_type",
        "wrong_type",
        "empty_access",
        "empty_refresh",
        "scope",
        "null_type",
    ] {
        let mut body = token();
        match case {
            "missing_type" => {
                body.as_object_mut().ok_or("object")?.remove("token_type");
            }
            "wrong_type" => body["token_type"] = json!("MAC"),
            "empty_access" => body["access_token"] = json!(""),
            "empty_refresh" => body["refresh_token"] = json!(""),
            "scope" => body["scope"] = json!("openid"),
            _ => body["token_type"] = Value::Null,
        }
        server.reply("/token", Reply::json(body))?;
        let (url, pending) = client.begin_bound()?;
        let error = client
            .verified_finish(pending, &callback(&url)?)
            .await
            .err()
            .ok_or("accepted invalid token")?;
        if case == "scope" {
            assert_eq!(error, AccountError::ScopeMissing);
        }
        assert_redacted(error);
        assert!(!error.to_string().contains(ACCESS));
    }
    assert!(server.requests("/userinfo")?.is_empty());
    Ok(())
}

#[tokio::test]
async fn all_response_bodies_are_bounded() -> TestResult {
    for (path, limit) in [
        ("/.well-known/openid-configuration", 65536),
        ("/token", 32768),
        ("/userinfo", 32768),
    ] {
        let server = Issuer::start("127.0.0.1")?;
        server.reply(
            path,
            Reply {
                status: 200,
                body: "x".repeat(limit + 1),
                location: None,
            },
        )?;
        if path.contains("well-known") {
            assert!(server.client().await.is_err());
        } else {
            let client = server.client().await?;
            let (url, pending) = client.begin_bound()?;
            assert_eq!(
                client
                    .verified_finish(pending, &callback(&url)?)
                    .await
                    .err(),
                Some(AccountError::ResponseTooLarge)
            );
        }
    }
    Ok(())
}

#[tokio::test]
async fn userinfo_requires_a_nonempty_subject_and_ignores_id_token() -> TestResult {
    let server = Issuer::start("127.0.0.1")?;
    let client = server.client().await?;
    for body in [
        json!({}),
        json!({"sub": ""}),
        json!({"sub": "  "}),
        json!({"sub": 123}),
    ] {
        server.reply("/userinfo", Reply::json(body))?;
        let (url, pending) = client.begin_bound()?;
        assert_eq!(
            client
                .verified_finish(pending, &callback(&url)?)
                .await
                .err(),
            Some(AccountError::InvalidResponse)
        );
    }
    Ok(())
}

#[tokio::test]
async fn absent_refresh_is_not_fabricated_and_omitted_scope_keeps_requested_scope() -> TestResult {
    let server = Issuer::start("127.0.0.1")?;
    let client = server.client().await?;
    let mut body = token();
    let object = body.as_object_mut().ok_or("object")?;
    object.remove("refresh_token");
    object.remove("scope");
    server.reply("/token", Reply::json(body))?;
    let (url, pending) = client.begin_bound()?;
    let tokens = client.verified_finish(pending, &callback(&url)?).await?;
    assert_eq!(tokens.refresh_token(), None);
    assert_eq!(
        tokens.refresh_credentials().err(),
        Some(AccountError::AuthRequired)
    );
    assert!(
        tokens
            .metadata()
            .granted_scopes
            .iter()
            .any(|s| s == "gleanit.devices.write")
    );
    Ok(())
}

#[tokio::test]
async fn refresh_rotates_or_retains_refresh_and_keeps_subject_binding() -> TestResult {
    let server = Issuer::start("127.0.0.1")?;
    let client = server.client().await?;
    let (url, pending) = client.begin_bound()?;
    let tokens = client.verified_finish(pending, &callback(&url)?).await?;
    for replacement in [Some("synthetic-rotated-secret"), None] {
        let refresh = tokens.refresh_credentials()?;
        assert_redacted(&refresh);
        let mut body = token();
        let object = body.as_object_mut().ok_or("object")?;
        object.remove("scope");
        object.remove("refresh_token");
        if let Some(value) = replacement {
            object.insert("refresh_token".into(), json!(value));
        }
        server.reply("/token", Reply::json(body))?;
        let next = client.verified_refresh(&refresh).await?;
        assert_eq!(next.refresh_token(), Some(replacement.unwrap_or(REFRESH)));
        assert_eq!(next.metadata().subject_hash, tokens.metadata().subject_hash);
        assert_eq!(
            next.metadata().granted_scopes,
            tokens.metadata().granted_scopes
        );
        assert_redacted(next);
    }
    let requests = server.requests("/token")?;
    assert_eq!(requests.len(), 3);
    for request in &requests[1..] {
        assert!(request.contains("grant_type=refresh_token"));
        assert!(!request.contains("code_verifier="));
    }
    server.reply("/userinfo", Reply::json(json!({"sub": "another-owner"})))?;
    assert_eq!(
        client
            .verified_refresh(&tokens.refresh_credentials()?)
            .await
            .err(),
        Some(AccountError::SubjectMismatch)
    );
    Ok(())
}

#[tokio::test]
async fn refresh_errors_are_typed_redacted_and_never_retried() -> TestResult {
    let server = Issuer::start("127.0.0.1")?;
    let client = server.client().await?;
    let (url, pending) = client.begin_bound()?;
    let tokens = client.verified_finish(pending, &callback(&url)?).await?;
    for (status, body, expected) in [
        (
            400,
            json!({"error":"invalid_grant", "error_description": REFRESH}).to_string(),
            AccountError::AuthRequired,
        ),
        (
            400,
            json!({"error":"invalid_scope", "error_description": ACCESS}).to_string(),
            AccountError::ScopeMissing,
        ),
        (503, REFRESH.into(), AccountError::TokenRejected),
        (0, String::new(), AccountError::Transport),
    ] {
        let before = server.requests("/token")?.len();
        server.reply(
            "/token",
            Reply {
                status,
                body,
                location: None,
            },
        )?;
        let error = client
            .refresh(&tokens.refresh_credentials()?)
            .await
            .err()
            .ok_or("accepted failure")?;
        assert_eq!(error, expected);
        assert_redacted(error);
        assert!(!error.to_string().contains(REFRESH));
        assert_eq!(server.requests("/token")?.len(), before + 1);
    }
    Ok(())
}

#[tokio::test]
async fn authorities_cannot_mix_pending_or_refresh_including_rehydration() -> TestResult {
    let server = Issuer::start("127.0.0.1")?;
    let client = server.client().await?;
    let config = ControlPlaneConfig::custom(
        "https://other-control.invalid",
        &server.base,
        "synthetic-client",
        &server.base,
        7842,
    )?;
    let other = AccountClient::new(&config, Some(&server.ca)).await?;
    let (url, pending) = client.begin_bound()?;
    assert_eq!(
        other.finish(pending, &callback(&url)?).await.err(),
        Some(AccountError::AuthorityMismatch)
    );
    assert!(server.requests("/token")?.is_empty());
    let (url, pending) = client.begin_bound()?;
    let tokens = client.verified_finish(pending, &callback(&url)?).await?;
    assert_eq!(
        other.refresh(&tokens.refresh_credentials()?).await.err(),
        Some(AccountError::AuthorityMismatch)
    );
    assert_eq!(server.requests("/token")?.len(), 1);
    assert_eq!(
        AccountRefreshToken::from_stored(
            &config,
            tokens.metadata().authority,
            tokens.metadata().subject_hash,
            Zeroizing::new(REFRESH.into()),
            tokens.metadata().granted_scopes.clone()
        )
        .err(),
        Some(AccountError::AuthorityMismatch)
    );
    let restored = AccountRefreshToken::from_stored(
        &server.config()?,
        tokens.metadata().authority,
        tokens.metadata().subject_hash,
        Zeroizing::new(REFRESH.into()),
        tokens.metadata().granted_scopes.clone(),
    )?;
    client.verified_refresh(&restored).await?;
    Ok(())
}

#[tokio::test]
async fn chunked_responses_cannot_evade_byte_limits() -> TestResult {
    for (path, limit) in [
        ("/.well-known/openid-configuration", 65536),
        ("/token", 32768),
        ("/userinfo", 32768),
    ] {
        let server = Issuer::start("127.0.0.1")?;
        server.state.lock().map_err(|_| "poisoned")?.chunked = true;
        server.reply(
            path,
            Reply {
                status: 200,
                body: "x".repeat(limit + 1),
                location: None,
            },
        )?;
        if path.contains("well-known") {
            assert_eq!(
                AccountClient::new(&server.config()?, Some(&server.ca))
                    .await
                    .err(),
                Some(AccountError::ResponseTooLarge)
            );
        } else {
            let client = server.client().await?;
            let (url, pending) = client.begin_bound()?;
            assert_eq!(
                client
                    .verified_finish(pending, &callback(&url)?)
                    .await
                    .err(),
                Some(AccountError::ResponseTooLarge)
            );
        }
    }
    Ok(())
}

#[tokio::test]
async fn correct_issuer_path_does_not_authorize_remote_or_dns_callback_hosts() -> TestResult {
    let server = Issuer::start("127.0.0.1")?;
    let client = server.client().await?;
    let path = issuer_callback_path(&server.config()?);
    for origin in [
        "https://synthetic.invalid",
        "https://192.0.2.1:49123",
        "https://[2001:db8::1]:49123",
        "https://localhost:49123",
        "http://localhost:49123",
        "https://127.0.0.1.synthetic.invalid:49123",
    ] {
        assert_eq!(
            client.begin(&format!("{origin}{path}")).err(),
            Some(AccountError::InvalidRedirect)
        );
    }
    assert!(server.requests("/token")?.is_empty());
    Ok(())
}

#[tokio::test]
async fn authorization_attempts_are_random_and_redirects_are_strict() -> TestResult {
    let server = Issuer::start("127.0.0.1")?;
    let client = server.client().await?;
    for bad in [
        "http://elsewhere.invalid/cb",
        "http://localhost/cb",
        "http://127.0.0.1:0/cb",
        "http://127.0.0.1/cb?query=1",
        "http://127.0.0.1/cb#fragment",
        "https://user:pass@synthetic.invalid/cb",
        "http://127.0.0.1/x/../cb",
    ] {
        assert_eq!(client.begin(bad).err(), Some(AccountError::InvalidRedirect));
    }
    let path = issuer_callback_path(&server.config()?);
    for good in [
        format!("http://127.0.0.1:49123{path}"),
        format!("http://[::1]:49123{path}"),
        format!("https://127.0.0.1:49123{path}"),
        format!("https://[::1]:49123{path}"),
    ] {
        let (first, _) = client.begin(&good)?;
        let (second, _) = client.begin(&good)?;
        for key in ["state", "code_challenge"] {
            assert_ne!(
                first.query_pairs().find(|(k, _)| k == key),
                second.query_pairs().find(|(k, _)| k == key)
            );
        }
    }
    assert!(server.requests("/token")?.is_empty());
    Ok(())
}

#[tokio::test]
async fn discovery_cannot_override_pkce_or_inject_credentials_into_urls() -> TestResult {
    let server = Issuer::start("127.0.0.1")?;
    for field in [
        "authorization_endpoint",
        "token_endpoint",
        "userinfo_endpoint",
    ] {
        for key in [
            "state",
            "code_challenge",
            "redirect_uri",
            "client_id",
            "access_token",
            "refresh_token",
        ] {
            let mut discovery = json!({"issuer": server.base, "authorization_endpoint": format!("{}authorize", server.base), "token_endpoint": format!("{}token", server.base), "userinfo_endpoint": format!("{}userinfo", server.base)});
            discovery[field] = json!(format!("{}endpoint?{key}=synthetic-injected", server.base));
            server.reply("/.well-known/openid-configuration", Reply::json(discovery))?;
            assert!(server.client().await.is_err());
        }
    }
    assert!(server.requests("/token")?.is_empty());
    Ok(())
}

#[tokio::test]
async fn refresh_cannot_publish_narrowed_or_empty_replacement_credentials() -> TestResult {
    let server = Issuer::start("127.0.0.1")?;
    let client = server.client().await?;
    let (url, pending) = client.begin_bound()?;
    let tokens = client.verified_finish(pending, &callback(&url)?).await?;
    for (field, value, expected) in [
        (
            "scope",
            "openid gleanit.devices.read",
            AccountError::ScopeMissing,
        ),
        ("refresh_token", "", AccountError::InvalidResponse),
        ("access_token", "", AccountError::InvalidResponse),
        ("token_type", "MAC", AccountError::InvalidResponse),
    ] {
        let mut body = token();
        body[field] = json!(value);
        server.reply("/token", Reply::json(body))?;
        assert_eq!(
            client
                .verified_refresh(&tokens.refresh_credentials()?)
                .await
                .err(),
            Some(expected)
        );
    }
    assert_eq!(server.requests("/userinfo")?.len(), 1);
    Ok(())
}

#[tokio::test]
async fn upstream_errors_and_malformed_json_never_escape_in_diagnostics() -> TestResult {
    let server = Issuer::start("127.0.0.1")?;
    let client = server.client().await?;
    for (status, body) in [
        (
            400,
            json!({"error": ACCESS, "error_description": REFRESH, "error_uri": CODE}).to_string(),
        ),
        (200, format!("{{broken:{ACCESS}:{REFRESH}:{CODE}")),
        (400, format!("{{broken:{ACCESS}:{REFRESH}:{CODE}")),
        (
            200,
            format!(
                "{{\"access_token\":\"{ACCESS}\",\"access_token\":\"{REFRESH}\",\"token_type\":\"Bearer\"}}"
            ),
        ),
    ] {
        server.reply(
            "/token",
            Reply {
                status,
                body,
                location: None,
            },
        )?;
        let (url, pending) = client.begin_bound()?;
        let error = client
            .verified_finish(pending, &callback(&url)?)
            .await
            .err()
            .ok_or("accepted malformed response")?;
        assert_redacted(error);
        for secret in [ACCESS, REFRESH, CODE] {
            assert!(!error.to_string().contains(secret));
        }
        assert!(std::error::Error::source(&error).is_none());
    }
    assert!(server.requests("/userinfo")?.is_empty());
    Ok(())
}

#[tokio::test]
async fn userinfo_auth_failure_is_typed_without_trusting_id_token() -> TestResult {
    let server = Issuer::start("127.0.0.1")?;
    let client = server.client().await?;
    for (status, expected) in [
        (401, AccountError::AuthRequired),
        (403, AccountError::ScopeMissing),
        (500, AccountError::UserinfoRejected),
        (0, AccountError::Transport),
    ] {
        server.reply(
            "/userinfo",
            Reply {
                status,
                body: ACCESS.into(),
                location: None,
            },
        )?;
        let (url, pending) = client.begin_bound()?;
        let error = client
            .verified_finish(pending, &callback(&url)?)
            .await
            .err()
            .ok_or("accepted rejected userinfo")?;
        assert_eq!(error, expected);
        assert_redacted(error);
    }
    assert_eq!(server.requests("/userinfo")?.len(), 4);
    Ok(())
}

#[tokio::test]
async fn self_hosted_realm_uses_discovered_endpoints_not_guessed_paths() -> TestResult {
    let server = Issuer::start("127.0.0.1")?;
    let realm = format!("{}realm/synthetic/", server.base);
    let config =
        ControlPlaneConfig::custom(&server.base, &realm, "realm-client", &server.base, 7842)?;
    server.reply(
        "/realm/synthetic/.well-known/openid-configuration",
        Reply::json(json!({
            "issuer": realm,
            "authorization_endpoint": format!("{}custom/authorize?tenant=synthetic", server.base),
            "token_endpoint": format!("{}custom/exchange?tenant=synthetic", server.base),
            "userinfo_endpoint": format!("{}custom/identity?tenant=synthetic", server.base)
        })),
    )?;
    server.reply("/custom/exchange?tenant=synthetic", Reply::json(token()))?;
    server.reply(
        "/custom/identity?tenant=synthetic",
        Reply::json(json!({"sub": SUB})),
    )?;
    let client = AccountClient::new(&config, Some(&server.ca)).await?;
    let (url, pending) = client.begin_bound()?;
    assert_eq!(url.path(), "/custom/authorize");
    assert!(
        url.query_pairs()
            .any(|(k, v)| k == "client_id" && v == "realm-client")
    );
    assert!(
        url.query_pairs()
            .any(|(k, v)| k == "tenant" && v == "synthetic")
    );
    let tokens = client.verified_finish(pending, &callback(&url)?).await?;
    assert_eq!(tokens.metadata().issuer, realm);
    assert_eq!(
        tokens.metadata().authority,
        config.authority_binding_digest()
    );
    assert!(server.requests("/token")?.is_empty());
    assert!(server.requests("/userinfo")?.is_empty());
    assert_eq!(
        server.requests("/custom/exchange?tenant=synthetic")?.len(),
        1
    );
    assert_eq!(
        server.requests("/custom/identity?tenant=synthetic")?.len(),
        1
    );
    Ok(())
}

#[tokio::test]
async fn mixed_issuer_discovery_must_reject_shared_redirect_before_code_exchange() -> TestResult {
    let honest = Issuer::start("127.0.0.1")?;
    let attacker = Issuer::start("127.0.0.1")?;
    attacker.reply("/.well-known/openid-configuration", Reply::json(json!({
        "issuer": attacker.base, "authorization_endpoint": format!("{}authorize", honest.base),
        "token_endpoint": format!("{}token", attacker.base), "userinfo_endpoint": format!("{}userinfo", attacker.base)
    })))?;
    let client = attacker.client().await?;
    assert_eq!(
        client.begin(REDIRECT).err(),
        Some(AccountError::InvalidRedirect)
    );
    assert!(attacker.requests("/token")?.is_empty());
    Ok(())
}

fn bound_redirect(issuer: &str) -> String {
    let hash = Sha256::digest(issuer.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<String>();
    format!("http://127.0.0.1:49123/oauth/callback/{hash}")
}

#[tokio::test]
async fn honest_as_will_not_issue_a_code_for_another_issuers_callback_path() -> TestResult {
    let honest = Issuer::start("127.0.0.1")?;
    let attacker = Issuer::start("127.0.0.1")?;
    let honest_redirect = bound_redirect(&honest.base);
    honest
        .state
        .lock()
        .map_err(|_| "poisoned")?
        .registered_callback_path = Some(Url::parse(&honest_redirect)?.path().into());
    attacker.reply("/.well-known/openid-configuration", Reply::json(json!({
        "issuer": attacker.base, "authorization_endpoint": format!("{}authorize", honest.base),
        "token_endpoint": format!("{}token", attacker.base), "userinfo_endpoint": format!("{}userinfo", attacker.base)
    })))?;
    let client = attacker.client().await?;
    assert_eq!(
        client.begin(&honest_redirect).err(),
        Some(AccountError::InvalidRedirect)
    );
    let (url, _pending) = client.begin(&bound_redirect(&attacker.base))?;
    let mut roots = rustls::RootCertStore::empty();
    roots.add(rustls_pki_types::CertificateDer::from(honest.ca.clone()))?;
    let browser_tls = rustls::ClientConfig::builder_with_provider(Arc::new(
        rustls::crypto::ring::default_provider(),
    ))
    .with_safe_default_protocol_versions()?
    .with_root_certificates(roots)
    .with_no_client_auth();
    let browser = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .tls_backend_preconfigured(browser_tls)
        .build()?;
    let response = browser.get(url).send().await?;
    assert_eq!(response.status(), reqwest::StatusCode::BAD_REQUEST);
    assert!(response.headers().get("location").is_none());
    assert!(attacker.requests("/token")?.is_empty());
    // The same honest AS accepts its registered issuer-specific redirect even
    // without an authorization-response iss extension.
    let honest_client = honest.client().await?;
    let (url, pending) = honest_client.begin(&honest_redirect)?;
    let response = browser.get(url).send().await?;
    assert_eq!(response.status(), reqwest::StatusCode::FOUND);
    let callback = response
        .headers()
        .get("location")
        .ok_or("location")?
        .to_str()?;
    assert!(!Url::parse(callback)?.query_pairs().any(|(k, _)| k == "iss"));
    let pending_tokens = honest_client.finish(pending, callback).await?;
    let verified = honest_client.verify_pending(&pending_tokens).await?;
    assert_eq!(
        verified.metadata().subject_hash,
        <[u8; 32]>::from(Sha256::digest(SUB.as_bytes()))
    );
    assert!(attacker.requests("/token")?.is_empty());
    Ok(())
}

#[tokio::test]
async fn rotation_is_retained_before_userinfo_and_does_not_redeem_old_refresh_twice() -> TestResult
{
    let server = Issuer::start("127.0.0.1")?;
    let client = server.client().await?;
    let (url, pending) = client.begin_bound()?;
    let tokens = client.verified_finish(pending, &callback(&url)?).await?;
    server
        .state
        .lock()
        .map_err(|_| "poisoned")?
        .single_use_refresh = true;
    let mut rotated = token();
    rotated["refresh_token"] = json!("synthetic-rotated-secret");
    server.reply("/token", Reply::json(rotated))?;
    server.reply(
        "/userinfo",
        Reply {
            status: 500,
            body: REFRESH.into(),
            location: None,
        },
    )?;
    // Must deliver the replacement to the caller before attempting userinfo.
    let replacement = client.refresh(&tokens.refresh_credentials()?).await?;
    assert_eq!(server.requests("/userinfo")?.len(), 1);
    assert_eq!(server.requests("/token")?.len(), 2);
    assert_redacted(&replacement);
    assert!(!format!("{replacement:?}").contains("synthetic-rotated-secret"));
    // Simulate atomic sealed storage + process restart by round-tripping the
    // explicit secret buffer. This test keeps plaintext exclusively in memory.
    let saved = replacement.encode_for_storage()?;
    drop(replacement);
    let replacement = PendingAccountTokens::decode_from_storage(
        &server.config()?,
        Some(tokens.metadata().subject_hash),
        saved,
    )?;
    assert_eq!(
        client.verify_pending(&replacement).await.err(),
        Some(AccountError::UserinfoRejected)
    );
    assert_eq!(server.requests("/token")?.len(), 2);
    server.reply("/userinfo", Reply::json(json!({"sub": SUB})))?;
    let verified = client.verify_pending(&replacement).await?;
    assert_eq!(verified.refresh_token(), Some("synthetic-rotated-secret"));
    assert_eq!(verified.access_token(), ACCESS);
    assert_eq!(
        verified.metadata().subject_hash,
        tokens.metadata().subject_hash
    );
    assert_eq!(
        verified.metadata().granted_scopes,
        tokens.metadata().granted_scopes
    );
    assert!(verified.metadata().expires_at.is_some());
    assert_eq!(server.requests("/userinfo")?.len(), 3);
    assert_eq!(server.requests("/token")?.len(), 2);
    // Prove this fixture really rotates once: reusing the old grant is rejected.
    assert_eq!(
        client.refresh(&tokens.refresh_credentials()?).await.err(),
        Some(AccountError::AuthRequired)
    );
    Ok(())
}

#[tokio::test]
async fn stored_pending_rechecks_authority_expected_owner_and_response_owner() -> TestResult {
    let server = Issuer::start("127.0.0.1")?;
    let client = server.client().await?;
    let (url, auth) = client.begin_bound()?;
    let initial = client.finish(auth, &callback(&url)?).await?;
    assert!(server.requests("/userinfo")?.is_empty());
    let initial = PendingAccountTokens::decode_from_storage(
        &server.config()?,
        None,
        initial.encode_for_storage()?,
    )?;
    let tokens = client.verify_pending(&initial).await?;
    let pending = client.refresh(&tokens.refresh_credentials()?).await?;
    let other_config = ControlPlaneConfig::custom(
        "https://other-control.invalid",
        &server.base,
        "synthetic-client",
        &server.base,
        7842,
    )?;
    let other = AccountClient::new(&other_config, Some(&server.ca)).await?;
    assert_eq!(
        other.verify_pending(&pending).await.err(),
        Some(AccountError::AuthorityMismatch)
    );
    assert_eq!(
        PendingAccountTokens::decode_from_storage(
            &other_config,
            Some(tokens.metadata().subject_hash),
            pending.encode_for_storage()?
        )
        .err(),
        Some(AccountError::AuthorityMismatch)
    );
    for expected in [None, Some([4; 32])] {
        assert_eq!(
            PendingAccountTokens::decode_from_storage(
                &server.config()?,
                expected,
                pending.encode_for_storage()?
            )
            .err(),
            Some(AccountError::SubjectMismatch)
        );
    }
    assert_eq!(server.requests("/userinfo")?.len(), 1);
    let pending = PendingAccountTokens::decode_from_storage(
        &server.config()?,
        Some(tokens.metadata().subject_hash),
        pending.encode_for_storage()?,
    )?;
    server.reply(
        "/userinfo",
        Reply::json(json!({"sub": "different-subject"})),
    )?;
    assert_eq!(
        client.verify_pending(&pending).await.err(),
        Some(AccountError::SubjectMismatch)
    );
    assert_eq!(server.requests("/token")?.len(), 2);
    Ok(())
}

#[tokio::test]
async fn pending_storage_is_bounded_versioned_and_redacts_parse_failures() -> TestResult {
    let server = Issuer::start("127.0.0.1")?;
    let client = server.client().await?;
    let (url, auth) = client.begin_bound()?;
    let pending = client.finish(auth, &callback(&url)?).await?;
    let original = pending.encode_for_storage()?;
    for change in [
        "version",
        "access",
        "refresh",
        "unknown",
        "duplicate",
        "malformed",
        "oversize",
    ] {
        let mut json: Value = serde_json::from_slice(&original)?;
        match change {
            "version" => json["version"] = json!(2),
            "access" => json["access"] = json!(""),
            "refresh" => json["refresh"] = json!(""),
            "unknown" => json["secret"] = json!(ACCESS),
            _ => (),
        }
        let bytes = match change {
            "duplicate" => format!(
                "{{\"access\":\"{ACCESS}\",{}",
                &serde_json::to_string(&json)?[1..]
            )
            .into_bytes(),
            "malformed" => format!("{{{ACCESS}:{REFRESH}").into_bytes(),
            "oversize" => vec![b'x'; 128 * 1024 + 1],
            _ => serde_json::to_vec(&json)?,
        };
        let error = PendingAccountTokens::decode_from_storage(
            &server.config()?,
            None,
            Zeroizing::new(bytes),
        )
        .err()
        .ok_or("accepted invalid storage")?;
        assert_redacted(error);
        assert!(!error.to_string().contains(ACCESS));
    }
    assert!(server.requests("/userinfo")?.is_empty());
    Ok(())
}

#[tokio::test]
async fn scope_reduction_is_retained_but_cannot_become_a_verified_session() -> TestResult {
    let server = Issuer::start("127.0.0.1")?;
    let client = server.client().await?;
    let (url, auth) = client.begin_bound()?;
    let tokens = client.verified_finish(auth, &callback(&url)?).await?;
    let mut body = token();
    body["scope"] = json!("openid");
    body["refresh_token"] = json!("synthetic-rotated-secret");
    server.reply("/token", Reply::json(body))?;
    let pending = client.refresh(&tokens.refresh_credentials()?).await?;
    let pending = PendingAccountTokens::decode_from_storage(
        &server.config()?,
        Some(tokens.metadata().subject_hash),
        pending.encode_for_storage()?,
    )?;
    assert_eq!(
        client.verify_pending(&pending).await.err(),
        Some(AccountError::ScopeMissing)
    );
    assert_eq!(server.requests("/token")?.len(), 2);
    assert_eq!(server.requests("/userinfo")?.len(), 1);
    Ok(())
}

#[tokio::test]
async fn bound_redirect_hash_is_exact_and_ports_do_not_change_issuer_path() -> TestResult {
    assert_eq!(
        issuer_callback_path(&ControlPlaneConfig::official()),
        "/oauth/callback/b01c97465d10ef5b66f527d46c7cc38c32b8431d1599f2ab293a4d890bd68478"
    );
    let server = Issuer::start("127.0.0.1")?;
    let client = server.client().await?;
    let path = issuer_callback_path(&server.config()?);
    assert_eq!(
        format!("http://127.0.0.1:49123{path}"),
        bound_redirect(&server.base)
    );
    let no_slash = ControlPlaneConfig::custom(
        &server.base,
        server.base.trim_end_matches('/'),
        "synthetic-client",
        &server.base,
        7842,
    )?;
    assert_ne!(issuer_callback_path(&no_slash), path);
    for port in [12345, 54321] {
        let redirect = client.loopback_redirect_uri(port)?;
        assert_eq!(redirect.port(), Some(port));
        assert_eq!(redirect.path(), path);
        client.begin(redirect.as_str())?;
    }
    assert!(client.loopback_redirect_uri(0).is_err());
    assert!(client.begin("xyz.causally.gleanit://auth").is_err());
    for issuer in [&server.base, "https://incorrect-issuer.invalid/"] {
        let (url, pending) = client.begin_bound()?;
        let mut returned = Url::parse(&callback(&url)?)?;
        returned.query_pairs_mut().append_pair("iss", issuer);
        let result = client.finish(pending, returned.as_str()).await;
        if issuer == server.base {
            assert!(result.is_ok());
        } else {
            assert_eq!(result.err(), Some(AccountError::InvalidCallback));
        }
    }
    assert_eq!(server.requests("/token")?.len(), 1);
    Ok(())
}
