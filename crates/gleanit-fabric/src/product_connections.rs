//! Fixed-origin Product connection management.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

const MAX_ENVELOPE_BYTES: usize = 32 * 1024;
const MAX_TOKEN_BYTES: usize = 16 * 1024;
const MAX_TTL_MS: u64 = 30 * 24 * 60 * 60 * 1000;
const MAX_SAFE_INTEGER: u64 = 9_007_199_254_740_991;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target {
    SayIt,
    JellIt,
}

impl Target {
    pub const fn default_origin(self) -> &'static str {
        match self {
            Self::SayIt => "https://sayit.causally.xyz",
            Self::JellIt => "https://jellit.causally.xyz",
        }
    }

    /// 改地址用的环境变量，由启动后台程序的那个环境给出。
    pub const fn origin_variable(self) -> &'static str {
        match self {
            Self::SayIt => "GLEANIT_SAYIT_ORIGIN",
            Self::JellIt => "GLEANIT_JELLIT_ORIGIN",
        }
    }

    /// 实际连的地址。写错的地址直接报错，不悄悄换回默认。
    pub fn origin(self) -> Result<String, TransportError> {
        match std::env::var(self.origin_variable()) {
            Ok(value) => parse_origin(&value),
            Err(std::env::VarError::NotPresent) => Ok(self.default_origin().into()),
            Err(_) => Err(TransportError::InvalidInput),
        }
    }
}

/// 只收 https 的源站：带路径、账号、查询串的都不收，产品令牌不会被送到别处。
fn parse_origin(value: &str) -> Result<String, TransportError> {
    let url = reqwest::Url::parse(value).map_err(|_| TransportError::InvalidInput)?;
    let origin = url.origin().ascii_serialization();
    if url.scheme() != "https" || (value != origin && value != format!("{origin}/")) {
        return Err(TransportError::InvalidInput);
    }
    Ok(origin)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Purpose {
    GleanItStructure,
    /// 读结构，另可把用户同意的几条交回 SayIt。
    GleanItStructureContext,
    Behavior,
    /// 读做成了什么，另可把用户同意的几条交给 JellIt。
    BehaviorContext,
    Feedback,
}

impl Purpose {
    pub const fn name(self) -> &'static str {
        match self {
            Self::GleanItStructure => "gleanit_structure",
            Self::GleanItStructureContext => "gleanit_structure_context",
            Self::Behavior => "behavior",
            Self::BehaviorContext => "behavior_context",
            Self::Feedback => "feedback",
        }
    }
    pub const fn scopes(self) -> &'static [&'static str] {
        match self {
            Self::GleanItStructure => &["sayit.cursor.write", "sayit.records.read"],
            Self::GleanItStructureContext => &[
                "sayit.context.write",
                "sayit.cursor.write",
                "sayit.records.read",
            ],
            Self::Behavior => &["jellit.behavior.read"],
            Self::BehaviorContext => &["jellit.behavior.read", "jellit.context.write"],
            Self::Feedback => &["jellit.feedback.write"],
        }
    }
}

/// Static categories only: no URL, response body, token or underlying error is retained.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TransportError {
    InvalidInput,
    Initialization,
    ReauthorizationRequired,
    /// 对方明说这个接口还没开（`503 not_ready`）：这一次什么都没建成。
    NotReady,
    Conflict,
    /// 连接在对方那里已经变过（`409 stale_connection`），要先查它现在的状态。
    Stale,
    ConnectionGone,
    OtherGone,
    Retryable,
    Rejected,
    /// Keep the durable operation key and intent; the target may already have committed.
    UnknownOutcome,
}

impl std::fmt::Display for TransportError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::InvalidInput => "invalid connection operation input",
            Self::Initialization => "connection transport initialization failed",
            Self::ReauthorizationRequired => "fresh authorization required",
            Self::NotReady => "the product has not opened this yet; nothing was created",
            Self::Conflict => "connection operation conflict",
            Self::Stale => "the connection changed on the product side",
            Self::ConnectionGone => "connection gone",
            Self::OtherGone => "unconfirmed gone response",
            Self::Retryable => "connection service temporarily unavailable; retain operation key",
            Self::Rejected => "connection operation rejected",
            Self::UnknownOutcome => "connection outcome unknown; retain operation key",
        })
    }
}
impl std::error::Error for TransportError {}

fn safe_id(value: &str) -> bool {
    (1..=128).contains(&value.len())
        && value.as_bytes()[0].is_ascii_alphanumeric()
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'-'))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConnectionId(String);
impl ConnectionId {
    pub fn parse(value: &str) -> Result<Self, TransportError> {
        // Deliberately narrower than arbitrary path segments (and compatible with target UUIDs).
        if !safe_id(value) || value.bytes().any(|b| matches!(b, b'.' | b':')) {
            return Err(TransportError::InvalidInput);
        }
        Ok(Self(value.into()))
    }
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OperationKey(String);
impl OperationKey {
    pub fn parse(value: &str) -> Result<Self, TransportError> {
        if value.len() < 16 || !safe_id(value) {
            return Err(TransportError::InvalidInput);
        }
        Ok(Self(value.into()))
    }
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Fresh consented Bearer supplied by the caller; no decoding or authentication inference.
/// ```compile_fail
/// use gleanit_fabric::product_connections::AccessToken;
/// fn no_debug(x: AccessToken) { let _ = format!("{x:?}"); }
/// ```
/// ```compile_fail
/// use gleanit_fabric::product_connections::AccessToken;
/// fn no_clone(x: AccessToken) { let _ = x.clone(); }
/// ```
/// ```compile_fail
/// use gleanit_fabric::product_connections::AccessToken;
/// fn no_serialize(x: AccessToken) { let _ = serde_json::to_string(&x); }
/// ```
/// ```compile_fail
/// use gleanit_fabric::product_connections::AccessToken;
/// let _ = serde_json::from_str::<AccessToken>("\"secret\"");
/// ```
pub struct AccessToken(Zeroizing<String>);
impl AccessToken {
    pub fn new(value: Zeroizing<String>) -> Result<Self, TransportError> {
        validate_token(&value).map_err(|_| TransportError::InvalidInput)?;
        Ok(Self(value))
    }
}

/// Opaque target credential. Only the target authenticates its HS256 claims.
/// ```compile_fail
/// use gleanit_fabric::product_connections::ProductToken;
/// fn no_debug(x: ProductToken) { let _ = format!("{x:?}"); }
/// ```
/// ```compile_fail
/// use gleanit_fabric::product_connections::ProductToken;
/// fn no_clone(x: ProductToken) { let _ = x.clone(); }
/// ```
/// ```compile_fail
/// use gleanit_fabric::product_connections::ProductToken;
/// fn no_serialize(x: ProductToken) { let _ = serde_json::to_string(&x); }
/// ```
/// ```compile_fail
/// use gleanit_fabric::product_connections::ProductToken;
/// let _ = serde_json::from_str::<ProductToken>("\"secret\"");
/// ```
pub struct ProductToken(Zeroizing<String>);
impl ProductToken {
    pub fn expose(&self) -> &str {
        &self.0
    }
    pub fn into_secret(self) -> Zeroizing<String> {
        self.0
    }
}

fn validate_token(value: &str) -> Result<(), TransportError> {
    if value.is_empty()
        || value.len() > MAX_TOKEN_BYTES
        || !value.bytes().all(|b| matches!(b, 0x21..=0x7e))
    {
        return Err(TransportError::UnknownOutcome);
    }
    Ok(())
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResourceScope {
    // Missing is not equivalent to the target's explicit null (all projects) grant.
    #[serde(deserialize_with = "Deserialize::deserialize")]
    project_ids: Option<Vec<String>>,
}
impl ResourceScope {
    pub fn project_ids(&self) -> Option<&[String]> {
        self.project_ids.as_deref()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct SayItContext {
    subject_hash: String,
    agent_id: String,
    resource_scope: ResourceScope,
}

/// Validated fixed product/purpose pairing. No handoff authority is representable.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Contract {
    target: Target,
    purpose: Purpose,
    sayit: Option<SayItContext>,
}
impl Contract {
    /// `verified_subject` comes from the caller's authenticated user context, never decoded JWT claims.
    /// Explicit projects must already be sorted, unique, and 1..=50 safe target IDs.
    pub fn sayit(
        verified_subject: &str,
        agent_id: &str,
        project_ids: Option<Vec<String>>,
        give_back: bool,
    ) -> Result<Self, TransportError> {
        if verified_subject.is_empty()
            || !safe_id(agent_id)
            || project_ids.as_ref().is_some_and(|ids| {
                ids.is_empty()
                    || ids.len() > 50
                    || ids.iter().any(|id| !safe_id(id))
                    || ids.windows(2).any(|w| w[0] >= w[1])
            })
        {
            return Err(TransportError::InvalidInput);
        }
        let mut hash = Sha256::new();
        hash.update(b"sayit-product-sub-v1\0");
        hash.update(verified_subject.as_bytes());
        Ok(Self {
            target: Target::SayIt,
            purpose: if give_back {
                Purpose::GleanItStructureContext
            } else {
                Purpose::GleanItStructure
            },
            sayit: Some(SayItContext {
                subject_hash: gleanit_crypto::hex_encode(&hash.finalize()),
                agent_id: agent_id.into(),
                resource_scope: ResourceScope { project_ids },
            }),
        })
    }
    pub fn jellit(purpose: Purpose) -> Result<Self, TransportError> {
        if matches!(
            purpose,
            Purpose::GleanItStructure | Purpose::GleanItStructureContext
        ) {
            return Err(TransportError::InvalidInput);
        }
        Ok(Self {
            target: Target::JellIt,
            purpose,
            sayit: None,
        })
    }
    pub fn target(&self) -> Target {
        self.target
    }
    pub fn purpose(&self) -> Purpose {
        self.purpose
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Create,
    Rotate,
    Revoke,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Intent {
    contract: Contract,
    kind: Kind,
    connection_id: Option<ConnectionId>,
    generation: u64,
    key: OperationKey,
}

/// Caller-owned authoritative tuple, restored from its durable operation record after a restart.
/// This is expected context, not proof of ownership or target authentication.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExistingConnection {
    contract: Contract,
    connection_id: ConnectionId,
    generation: u64,
}
impl ExistingConnection {
    pub fn new(
        contract: Contract,
        connection_id: ConnectionId,
        generation: u64,
    ) -> Result<Self, TransportError> {
        if generation == 0 || generation > MAX_SAFE_INTEGER {
            return Err(TransportError::InvalidInput);
        }
        Ok(Self {
            contract,
            connection_id,
            generation,
        })
    }
}

/// Immutable expected operation; the caller persists its key and intent before sending.
/// Reusing this value after an unknown result does not advance the expected generation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Operation {
    intent: Intent,
    observed: Option<ConnectionMetadata>,
}
impl Operation {
    pub fn create(contract: Contract, key: OperationKey) -> Self {
        Self {
            intent: Intent {
                contract,
                kind: Kind::Create,
                connection_id: None,
                generation: 1,
                key,
            },
            observed: None,
        }
    }
    pub fn rotate(prior: &ExistingConnection, key: OperationKey) -> Result<Self, TransportError> {
        if prior.generation >= MAX_SAFE_INTEGER {
            return Err(TransportError::InvalidInput);
        }
        Ok(Self {
            intent: Intent {
                contract: prior.contract.clone(),
                kind: Kind::Rotate,
                connection_id: Some(prior.connection_id.clone()),
                generation: prior.generation + 1,
                key,
            },
            observed: None,
        })
    }
    pub fn revoke(prior: &ExistingConnection, key: OperationKey) -> Self {
        Self {
            intent: Intent {
                contract: prior.contract.clone(),
                kind: Kind::Revoke,
                connection_id: Some(prior.connection_id.clone()),
                generation: prior.generation,
                key,
            },
            observed: None,
        }
    }
    /// Bind an already observed result to this exact key, target, purpose, action and prior generation.
    pub fn expect_replay(&self, observed: &ConnectionMetadata) -> Result<Self, TransportError> {
        if self.intent != observed.receipt
            || self.observed.as_ref().is_some_and(|old| old != observed)
        {
            return Err(TransportError::InvalidInput);
        }
        Ok(Self {
            intent: self.intent.clone(),
            observed: Some(observed.clone()),
        })
    }
    pub fn key(&self) -> &OperationKey {
        &self.intent.key
    }
}

/// Validated metadata only; private receipt binds same-generation replay to the operation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConnectionMetadata {
    connection_id: ConnectionId,
    generation: u64,
    expires_at_ms: u64,
    consumer_id: Option<String>,
    receipt: Intent,
}
impl ConnectionMetadata {
    pub fn existing(&self) -> ExistingConnection {
        ExistingConnection {
            contract: self.receipt.contract.clone(),
            connection_id: self.connection_id.clone(),
            generation: self.generation,
        }
    }
    pub fn connection_id(&self) -> &ConnectionId {
        &self.connection_id
    }
    pub fn generation(&self) -> u64 {
        self.generation
    }
    pub fn expires_at_ms(&self) -> u64 {
        self.expires_at_ms
    }
    pub fn contract(&self) -> &Contract {
        &self.receipt.contract
    }
    pub fn consumer_id(&self) -> Option<&str> {
        self.consumer_id.as_deref()
    }
    pub fn agent_id(&self) -> Option<&str> {
        self.receipt
            .contract
            .sayit
            .as_ref()
            .map(|s| s.agent_id.as_str())
    }
    pub fn resource_scope(&self) -> Option<&ResourceScope> {
        self.receipt
            .contract
            .sayit
            .as_ref()
            .map(|s| &s.resource_scope)
    }
}

/// Validated issuance with a separately owned secret.
/// ```compile_fail
/// use gleanit_fabric::product_connections::IssuedConnection;
/// fn no_debug(x: IssuedConnection) { let _ = format!("{x:?}"); }
/// ```
/// ```compile_fail
/// use gleanit_fabric::product_connections::IssuedConnection;
/// fn no_clone(x: IssuedConnection) { let _ = x.clone(); }
/// ```
/// ```compile_fail
/// use gleanit_fabric::product_connections::IssuedConnection;
/// fn no_serialize(x: IssuedConnection) { let _ = serde_json::to_string(&x); }
/// ```
/// ```compile_fail
/// use gleanit_fabric::product_connections::IssuedConnection;
/// let _ = serde_json::from_str::<IssuedConnection>("{}");
/// ```
pub struct IssuedConnection {
    pub metadata: ConnectionMetadata,
    pub token: ProductToken,
}

/// Secret-bearing replies deliberately have no Debug, Clone or serde implementation.
/// ```compile_fail
/// use gleanit_fabric::product_connections::ConnectionReply;
/// fn no_debug(x: ConnectionReply) { let _ = format!("{x:?}"); }
/// ```
/// ```compile_fail
/// use gleanit_fabric::product_connections::ConnectionReply;
/// fn no_clone(x: ConnectionReply) { let _ = x.clone(); }
/// ```
/// ```compile_fail
/// use gleanit_fabric::product_connections::ConnectionReply;
/// fn no_serialize(x: ConnectionReply) { let _ = serde_json::to_string(&x); }
/// ```
/// ```compile_fail
/// use gleanit_fabric::product_connections::ConnectionReply;
/// let _ = serde_json::from_str::<ConnectionReply>("{}");
/// ```
pub enum ConnectionReply {
    Issued(Box<IssuedConnection>),
    Revoked(ConnectionId),
}

#[derive(Serialize)]
struct CreateBody<'a> {
    schema_version: &'static str,
    purpose: &'static str,
    scopes: &'static [&'static str],
    #[serde(skip_serializing_if = "Option::is_none")]
    agent_id: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    resource_scope: Option<&'a ResourceScope>,
}

// The only secret deserialization boundary; successful allocations move straight into Zeroizing.
fn secret<'de, D: serde::Deserializer<'de>>(d: D) -> Result<ProductToken, D::Error> {
    String::deserialize(d).map(|s| ProductToken(Zeroizing::new(s)))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct JellItEnvelope {
    connection_id: String,
    generation: u64,
    purpose: String,
    scopes: Vec<String>,
    expires_at: u64,
    #[serde(deserialize_with = "secret")]
    product_token: ProductToken,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SayItEnvelope {
    connection_id: String,
    generation: u64,
    purpose: String,
    scopes: Vec<String>,
    expires_at: u64,
    agent_id: String,
    resource_scope: ResourceScope,
    consumer_id: String,
    #[serde(deserialize_with = "secret")]
    product_token: ProductToken,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RevokedEnvelope {
    connection_id: String,
    status: String,
}

fn consumer_id(context: &SayItContext, connection_id: &str) -> String {
    let mut hash = Sha256::new();
    hash.update(b"sayit-gleanit-consumer-v1\0");
    hash.update(context.subject_hash.as_bytes());
    hash.update(b"\0");
    hash.update(context.agent_id.as_bytes());
    hash.update(b"\0");
    hash.update(connection_id.as_bytes());
    format!(
        "gsi_{}",
        &gleanit_crypto::hex_encode(&hash.finalize())[..40]
    )
}

fn now_ms() -> Result<u64, TransportError> {
    let elapsed = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|_| TransportError::InvalidInput)?;
    u64::try_from(elapsed.as_millis()).map_err(|_| TransportError::InvalidInput)
}

/// No arbitrary-origin or custom-client constructor exists in production.
pub struct Client {
    http: reqwest::Client,
    #[cfg(any(test, feature = "product-test-support"))]
    test_origin: Option<std::net::SocketAddr>,
}

impl Client {
    pub fn new() -> Result<Self, TransportError> {
        Self::build(std::time::Duration::from_secs(30))
    }

    fn build(timeout: std::time::Duration) -> Result<Self, TransportError> {
        let tls = crate::endpoint::build_rustls_client_config(&[])
            .map_err(|_| TransportError::Initialization)?;
        let http = reqwest::Client::builder()
            .tls_backend_preconfigured(tls)
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .no_proxy()
            .timeout(timeout)
            .build()
            .map_err(|_| TransportError::Initialization)?;
        Ok(Self {
            http,
            #[cfg(any(test, feature = "product-test-support"))]
            test_origin: None,
        })
    }

    /// Non-default acceptance support; never permits a remote origin.
    #[cfg(feature = "product-test-support")]
    pub fn for_loopback(addr: std::net::SocketAddr) -> Result<Self, TransportError> {
        if !addr.ip().is_loopback() || addr.port() == 0 {
            return Err(TransportError::InvalidInput);
        }
        let mut client = Self::new()?;
        client.test_origin = Some(addr);
        Ok(client)
    }

    pub async fn execute(
        &self,
        op: &Operation,
        access: &AccessToken,
    ) -> Result<ConnectionReply, TransportError> {
        let intent = &op.intent;
        let origin = intent.contract.target.origin()?;
        #[cfg(any(test, feature = "product-test-support"))]
        let origin = self
            .test_origin
            .map(|addr| format!("http://{addr}"))
            .unwrap_or(origin);
        let (method, path) = match (intent.kind, &intent.connection_id) {
            (Kind::Create, None) => (reqwest::Method::POST, "/v1/connections".to_owned()),
            (Kind::Rotate, Some(id)) => (
                reqwest::Method::POST,
                format!("/v1/connections/{}/rotate", id.as_str()),
            ),
            (Kind::Revoke, Some(id)) => (
                reqwest::Method::DELETE,
                format!("/v1/connections/{}", id.as_str()),
            ),
            _ => return Err(TransportError::InvalidInput),
        };
        // HeaderValue is a necessary reqwest-owned copy; mark sensitive to suppress HTTP Debug.
        let bearer = Zeroizing::new(format!("Bearer {}", access.0.as_str()));
        let mut auth = reqwest::header::HeaderValue::from_str(&bearer)
            .map_err(|_| TransportError::InvalidInput)?;
        auth.set_sensitive(true);
        let mut request = self
            .http
            .request(method, format!("{origin}{path}"))
            .header(reqwest::header::AUTHORIZATION, auth)
            .header("Idempotency-Key", intent.key.as_str());
        if intent.kind == Kind::Create {
            let context = intent.contract.sayit.as_ref();
            request = request.json(&CreateBody {
                schema_version: "product.connection.v1",
                purpose: intent.contract.purpose.name(),
                scopes: intent.contract.purpose.scopes(),
                agent_id: context.map(|s| s.agent_id.as_str()),
                resource_scope: context.map(|s| &s.resource_scope),
            });
        }
        let mut response = request
            .send()
            .await
            .map_err(|_| TransportError::UnknownOutcome)?;
        let status = response.status().as_u16();
        match status {
            401 | 403 => return Err(TransportError::ReauthorizationRequired),
            429 | 500..=502 | 504..=599 => return Err(TransportError::Retryable),
            409 | 410 | 503 => {}
            s if s
                == if intent.kind == Kind::Create {
                    201
                } else {
                    200
                } => {}
            400..=499 => return Err(TransportError::Rejected),
            _ => return Err(TransportError::UnknownOutcome),
        }
        if response
            .content_length()
            .is_some_and(|n| n > MAX_ENVELOPE_BYTES as u64)
        {
            return Err(TransportError::UnknownOutcome);
        }
        // Allocate once to avoid leaving secret copies in a reallocated application buffer.
        let mut bytes = Zeroizing::new(Vec::with_capacity(MAX_ENVELOPE_BYTES));
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|_| TransportError::UnknownOutcome)?
        {
            if chunk.len() > MAX_ENVELOPE_BYTES - bytes.len() {
                return Err(TransportError::UnknownOutcome);
            }
            bytes.extend_from_slice(&chunk);
        }
        match status {
            410 => return Err(classify_gone(intent, &bytes)),
            409 if says(&bytes, "stale_connection") => return Err(TransportError::Stale),
            409 => return Err(TransportError::Conflict),
            503 if says(&bytes, "not_ready") => return Err(TransportError::NotReady),
            503 => return Err(TransportError::Retryable),
            _ => {}
        }
        decode(op, &bytes)
    }
}

/// 出错应答里的错误名：SayIt 写在 `error`，JellIt 写在 `detail`。
fn says(bytes: &[u8], code: &str) -> bool {
    #[derive(Deserialize)]
    struct Failure {
        #[serde(alias = "detail")]
        error: String,
    }
    serde_json::from_slice::<Failure>(bytes).is_ok_and(|failure| failure.error == code)
}

fn classify_gone(intent: &Intent, bytes: &[u8]) -> TransportError {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct SayItGone {
        error: String,
        message: String,
    }
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct JellItGone {
        detail: String,
    }
    let exact = match intent.contract.target {
        Target::SayIt => serde_json::from_slice::<SayItGone>(bytes)
            .is_ok_and(|v| v.error == "connection_gone" && v.message == "Connection gone"),
        Target::JellIt => {
            serde_json::from_slice::<JellItGone>(bytes).is_ok_and(|v| v.detail == "connection_gone")
        }
    };
    if exact && intent.kind != Kind::Create {
        TransportError::ConnectionGone
    } else {
        TransportError::OtherGone
    }
}

fn decode(op: &Operation, bytes: &[u8]) -> Result<ConnectionReply, TransportError> {
    let unknown = || TransportError::UnknownOutcome;
    let intent = &op.intent;
    if intent.kind == Kind::Revoke {
        let value: RevokedEnvelope = serde_json::from_slice(bytes).map_err(|_| unknown())?;
        let id = ConnectionId::parse(&value.connection_id).map_err(|_| unknown())?;
        if Some(&id) != intent.connection_id.as_ref() || value.status != "revoked" {
            return Err(unknown());
        }
        return Ok(ConnectionReply::Revoked(id));
    }
    let (value, consumer) = match &intent.contract.sayit {
        Some(context) => {
            let value: SayItEnvelope = serde_json::from_slice(bytes).map_err(|_| unknown())?;
            if value.agent_id != context.agent_id
                || value.resource_scope != context.resource_scope
                || value.consumer_id != consumer_id(context, &value.connection_id)
            {
                return Err(unknown());
            }
            (
                JellItEnvelope {
                    connection_id: value.connection_id,
                    generation: value.generation,
                    purpose: value.purpose,
                    scopes: value.scopes,
                    expires_at: value.expires_at,
                    product_token: value.product_token,
                },
                Some(value.consumer_id),
            )
        }
        None => (
            serde_json::from_slice::<JellItEnvelope>(bytes).map_err(|_| unknown())?,
            None,
        ),
    };
    let id = ConnectionId::parse(&value.connection_id).map_err(|_| unknown())?;
    // Both target builders issue canonical UUIDs; never publish arbitrary response strings as metadata.
    let uuid = uuid::Uuid::parse_str(id.as_str()).map_err(|_| unknown())?;
    let now = now_ms().map_err(|_| unknown())?;
    if uuid.to_string() != id.as_str()
        || intent
            .connection_id
            .as_ref()
            .is_some_and(|expected| expected != &id)
        || value.generation != intent.generation
        || value.purpose != intent.contract.purpose.name()
        || value.scopes != intent.contract.purpose.scopes()
        || value.expires_at <= now
        || value.expires_at > now.saturating_add(MAX_TTL_MS + 5_000)
        || value.expires_at % 1000 != 0
    {
        return Err(unknown());
    }
    validate_token(value.product_token.expose())?;
    let metadata = ConnectionMetadata {
        connection_id: id,
        generation: value.generation,
        expires_at_ms: value.expires_at,
        consumer_id: consumer,
        receipt: intent.clone(),
    };
    if op.observed.as_ref().is_some_and(|prior| prior != &metadata) {
        return Err(unknown());
    }
    Ok(ConnectionReply::Issued(Box::new(IssuedConnection {
        metadata,
        token: value.product_token,
    })))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::*;
    use serde_json::{Value, json};
    use std::io::{Read, Write};
    use std::net::TcpListener;

    const ACCESS: &str = "ACCESS_CANARY_task2b2";
    const PRODUCT: &str = "PRODUCT_CANARY_task2b2.opaque-not-authenticated-claims";
    const ID: &str = "aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee";
    const KEY: &str = "Operation-0001._:exact";
    const SUBJECT: &str = "synthetic-subject";
    const AGENT: &str = "synthetic-agent";

    fn contract(purpose: Purpose) -> Contract {
        match purpose {
            Purpose::GleanItStructure | Purpose::GleanItStructureContext => Contract::sayit(
                SUBJECT,
                AGENT,
                Some(vec!["project-a".into(), "project-b".into()]),
                purpose == Purpose::GleanItStructureContext,
            )
            .unwrap(),
            _ => Contract::jellit(purpose).unwrap(),
        }
    }

    fn operation(purpose: Purpose) -> Operation {
        Operation::create(contract(purpose), OperationKey::parse(KEY).unwrap())
    }

    // Shape: SayIt d4761fea productResponse; JellIt d12d6d0a responseBody.
    // Values are synthetic, and the opaque token intentionally is not a valid JWT.
    fn fixture(purpose: Purpose, generation: u64) -> Value {
        let (name, scopes) = match purpose {
            Purpose::GleanItStructure => (
                "gleanit_structure",
                vec!["sayit.cursor.write", "sayit.records.read"],
            ),
            Purpose::GleanItStructureContext => (
                "gleanit_structure_context",
                vec![
                    "sayit.context.write",
                    "sayit.cursor.write",
                    "sayit.records.read",
                ],
            ),
            Purpose::Behavior => ("behavior", vec!["jellit.behavior.read"]),
            Purpose::BehaviorContext => (
                "behavior_context",
                vec!["jellit.behavior.read", "jellit.context.write"],
            ),
            Purpose::Feedback => ("feedback", vec!["jellit.feedback.write"]),
        };
        let mut value = json!({"connection_id":ID,"generation":generation,"purpose":name,
            "scopes":scopes,"expires_at":now_ms().unwrap()/1000*1000+2_592_000_000_u64,"product_token":PRODUCT});
        if contract(purpose).target() == Target::SayIt {
            value["agent_id"] = json!(AGENT);
            value["resource_scope"] = json!({"project_ids":["project-a","project-b"]});
            // Independent known vector from producer's two SHA-256 derivations.
            value["consumer_id"] = json!(consumer_vector());
        }
        value
    }

    fn consumer_vector() -> &'static str {
        "gsi_3e1744dd64734c06d6b7eff2f077576146bbf3e3"
    }

    fn response(status: u16, body: &str) -> Vec<u8> {
        format!("HTTP/1.1 {status} Test\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).into_bytes()
    }

    fn server(raw: Vec<u8>) -> (Client, std::thread::JoinHandle<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let mut client = Client::new().unwrap();
        client.test_origin = Some(listener.local_addr().unwrap());
        let handle = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(std::time::Duration::from_secs(3)))
                .unwrap();
            let mut request = Vec::new();
            let mut buf = [0; 1024];
            loop {
                let n = stream.read(&mut buf).unwrap();
                if n == 0 {
                    break;
                }
                request.extend_from_slice(&buf[..n]);
                if let Some(end) = request.windows(4).position(|w| w == b"\r\n\r\n") {
                    let headers = String::from_utf8_lossy(&request[..end]).to_lowercase();
                    let len = headers
                        .lines()
                        .find_map(|line| line.strip_prefix("content-length: "))
                        .map(|n| n.parse::<usize>().unwrap())
                        .unwrap_or(0);
                    if request.len() >= end + 4 + len {
                        break;
                    }
                }
            }
            // A size-limited client may close while an oversized response is still being written.
            let _ = stream.write_all(&raw);
            String::from_utf8(request).unwrap()
        });
        (client, handle)
    }

    async fn exchange(
        op: &Operation,
        status: u16,
        value: Value,
    ) -> Result<ConnectionReply, TransportError> {
        let (client, capture) = server(response(status, &value.to_string()));
        let result = client
            .execute(
                op,
                &AccessToken::new(Zeroizing::new(ACCESS.into())).unwrap(),
            )
            .await;
        capture.join().unwrap();
        result
    }

    fn issued(reply: ConnectionReply) -> IssuedConnection {
        match reply {
            ConnectionReply::Issued(value) => *value,
            _ => panic!("expected issuance"),
        }
    }

    #[test]
    fn origins_are_the_live_hosts_and_only_https_origins_can_replace_them() {
        assert_eq!(Target::SayIt.default_origin(), "https://sayit.causally.xyz");
        assert_eq!(
            Target::JellIt.default_origin(),
            "https://jellit.causally.xyz"
        );
        for good in ["https://sayit.example", "https://sayit.example:8443/"] {
            assert_eq!(
                parse_origin(good).as_deref(),
                Ok(good.trim_end_matches('/'))
            );
        }
        for bad in [
            "",
            "sayit.example",
            "http://sayit.example",
            "https://sayit.example/v1",
            "https://user@sayit.example",
            "https://sayit.example/?x=1",
        ] {
            assert!(parse_origin(bad).is_err(), "{bad}");
        }
    }

    #[tokio::test]
    async fn product_connections_capture_all_create_contracts_and_replays() {
        for purpose in [
            Purpose::GleanItStructure,
            Purpose::GleanItStructureContext,
            Purpose::Behavior,
            Purpose::BehaviorContext,
            Purpose::Feedback,
        ] {
            let op = operation(purpose);
            let value = fixture(purpose, 1);
            let (client, capture) = server(response(201, &value.to_string()));
            let result = issued(
                client
                    .execute(
                        &op,
                        &AccessToken::new(Zeroizing::new(ACCESS.into())).unwrap(),
                    )
                    .await
                    .unwrap(),
            );
            assert_eq!(result.token.expose(), PRODUCT);
            assert_eq!(result.metadata.connection_id().as_str(), ID);
            assert_eq!(result.metadata.generation(), 1);
            let raw = capture.join().unwrap();
            let (headers, body) = raw.split_once("\r\n\r\n").unwrap();
            assert!(headers.starts_with("POST /v1/connections HTTP/1.1\r\n"));
            assert!(headers.contains(&format!("authorization: Bearer {ACCESS}\r\n")));
            assert!(headers.contains(&format!("idempotency-key: {KEY}\r\n")));
            assert!(!headers.lines().next().unwrap().contains(ACCESS));
            let mut expected = json!({"schema_version":"product.connection.v1","purpose":value["purpose"],"scopes":value["scopes"]});
            if contract(purpose).target() == Target::SayIt {
                expected["agent_id"] = json!(AGENT);
                expected["resource_scope"] = json!({"project_ids":["project-a","project-b"]});
            }
            assert_eq!(serde_json::from_str::<Value>(body).unwrap(), expected);
            let replay = op.expect_replay(&result.metadata).unwrap();
            assert!(exchange(&replay, 201, value.clone()).await.is_ok());
            let mut changed_expiry = value.clone();
            changed_expiry["expires_at"] = json!(result.metadata.expires_at_ms() - 1000);
            assert!(matches!(
                exchange(&replay, 201, changed_expiry).await,
                Err(TransportError::UnknownOutcome)
            ));
            for secret in [ACCESS, PRODUCT] {
                assert!(!format!("{:?}", result.metadata).contains(secret));
            }
            let other = Operation::create(
                contract(purpose),
                OperationKey::parse("different-key-0001").unwrap(),
            );
            assert!(other.expect_replay(&result.metadata).is_err());
            let mut wrong = value;
            wrong["connection_id"] = json!("bbbbbbbb-bbbb-4ccc-8ddd-eeeeeeeeeeee");
            assert!(matches!(
                exchange(&replay, 201, wrong).await,
                Err(TransportError::UnknownOutcome)
            ));
        }
    }

    #[tokio::test]
    async fn product_connections_rotate_revoke_have_no_create_body() {
        for purpose in [
            Purpose::GleanItStructure,
            Purpose::Behavior,
            Purpose::BehaviorContext,
            Purpose::Feedback,
        ] {
            let first = issued(
                exchange(&operation(purpose), 201, fixture(purpose, 1))
                    .await
                    .unwrap(),
            );
            let rotate = Operation::rotate(
                &first.metadata.existing(),
                OperationKey::parse("rotate-operation-01").unwrap(),
            )
            .unwrap();
            let replay_value = fixture(purpose, 2);
            let (client, capture) = server(response(200, &replay_value.to_string()));
            let result = issued(
                client
                    .execute(
                        &rotate,
                        &AccessToken::new(Zeroizing::new(ACCESS.into())).unwrap(),
                    )
                    .await
                    .unwrap(),
            );
            let raw = capture.join().unwrap();
            assert!(raw.starts_with(&format!("POST /v1/connections/{ID}/rotate HTTP/1.1\r\n")));
            assert!(raw.ends_with("\r\n\r\n"));
            assert!(raw.contains("idempotency-key: rotate-operation-01\r\n"));
            assert!(raw.contains(&format!("authorization: Bearer {ACCESS}\r\n")));
            let replay = rotate.expect_replay(&result.metadata).unwrap();
            assert!(exchange(&replay, 200, replay_value).await.is_ok());
            assert!(matches!(
                exchange(&rotate, 200, fixture(purpose, 1)).await,
                Err(TransportError::UnknownOutcome)
            ));
            assert!(matches!(
                exchange(&rotate, 200, fixture(purpose, 3)).await,
                Err(TransportError::UnknownOutcome)
            ));
            let revoke = Operation::revoke(
                &result.metadata.existing(),
                OperationKey::parse("revoke-operation-01").unwrap(),
            );
            let (client, capture) = server(response(
                200,
                &json!({"connection_id":ID,"status":"revoked"}).to_string(),
            ));
            assert!(matches!(
                client
                    .execute(
                        &revoke,
                        &AccessToken::new(Zeroizing::new(ACCESS.into())).unwrap()
                    )
                    .await,
                Ok(ConnectionReply::Revoked(_))
            ));
            let raw = capture.join().unwrap();
            assert!(raw.starts_with(&format!("DELETE /v1/connections/{ID} HTTP/1.1\r\n")));
            assert!(raw.ends_with("\r\n\r\n"));
            assert!(raw.contains("idempotency-key: revoke-operation-01\r\n"));
            assert!(raw.contains(&format!("authorization: Bearer {ACCESS}\r\n")));
            assert!(matches!(
                exchange(&revoke, 200, json!({"connection_id":ID,"status":"active"})).await,
                Err(TransportError::UnknownOutcome)
            ));
        }
    }

    #[tokio::test]
    async fn product_connections_reject_metadata_mismatch_and_unknown_fields() {
        for purpose in [
            Purpose::GleanItStructure,
            Purpose::Behavior,
            Purpose::BehaviorContext,
            Purpose::Feedback,
        ] {
            let mut changes = vec![
                ("purpose", json!("handoff")),
                ("scopes", json!([])),
                (
                    "scopes",
                    json!(["jellit.behavior.read", "jellit.feedback.write"]),
                ),
                ("generation", json!(0)),
                ("generation", json!(2)),
                ("generation", json!(-1)),
                ("generation", json!(1.5)),
                ("connection_id", json!("../secret")),
                ("expires_at", json!(now_ms().unwrap() / 1000)),
                ("expires_at", json!(now_ms().unwrap() + 9_000_000_000_u64)),
                ("extra", json!(ACCESS)),
                ("product_token", json!("bad\r\ntoken")),
                ("product_token", json!("bad token")),
                ("product_token", json!("坏")),
                ("product_token", json!("")),
                ("product_token", json!("x".repeat(MAX_TOKEN_BYTES + 1))),
            ];
            if contract(purpose).target() == Target::SayIt {
                changes.extend([
                    ("agent_id", json!("other")),
                    ("consumer_id", json!("gsi_wrong")),
                    ("resource_scope", json!({"project_ids":null})),
                ]);
            } else {
                changes.push(("agent_id", json!(AGENT)));
            }
            for (field, bad) in changes {
                let mut value = fixture(purpose, 1);
                value[field] = bad;
                assert!(
                    matches!(
                        exchange(&operation(purpose), 201, value).await,
                        Err(TransportError::UnknownOutcome)
                    ),
                    "field {field}"
                );
            }
        }
    }

    #[tokio::test]
    async fn product_connections_status_classification_and_error_privacy() {
        for purpose in [Purpose::GleanItStructure, Purpose::Behavior] {
            let first = issued(
                exchange(&operation(purpose), 201, fixture(purpose, 1))
                    .await
                    .unwrap(),
            );
            let op = Operation::rotate(
                &first.metadata.existing(),
                OperationKey::parse("rotate-operation-01").unwrap(),
            )
            .unwrap();
            for (status, expected) in [
                (401, TransportError::ReauthorizationRequired),
                (403, TransportError::ReauthorizationRequired),
                (409, TransportError::Conflict),
                (429, TransportError::Retryable),
                (503, TransportError::Retryable),
                (500, TransportError::Retryable),
                (400, TransportError::Rejected),
                (404, TransportError::Rejected),
                (202, TransportError::UnknownOutcome),
            ] {
                let error = exchange(
                    &op,
                    status,
                    json!({"detail":format!("{ACCESS} {PRODUCT} CODE_CANARY raw-body") }),
                )
                .await
                .err()
                .unwrap();
                assert_eq!(error, expected);
                let formatted = format!("{error} {error:?}");
                for secret in [ACCESS, PRODUCT, "CODE_CANARY", "raw-body", "http"] {
                    assert!(!formatted.contains(secret));
                }
            }
            let gone = if contract(purpose).target() == Target::SayIt {
                json!({"error":"connection_gone","message":"Connection gone"})
            } else {
                json!({"detail":"connection_gone"})
            };
            assert!(matches!(
                exchange(&op, 410, gone.clone()).await,
                Err(TransportError::ConnectionGone)
            ));
            let revoke = Operation::revoke(
                &first.metadata.existing(),
                OperationKey::parse("revoke-operation-01").unwrap(),
            );
            assert!(matches!(
                exchange(&revoke, 410, gone.clone()).await,
                Err(TransportError::ConnectionGone)
            ));
            assert!(matches!(
                exchange(&operation(purpose), 410, gone.clone()).await,
                Err(TransportError::OtherGone)
            ));
            for body in [
                json!({"detail":"account deleted"}),
                json!({"error":"account_deleted","message":"Account deleted"}),
                json!({"detail":"connection_gone","extra":true}),
                json!({"detail":"connection_gone suffix"}),
            ] {
                assert!(matches!(
                    exchange(&op, 410, body).await,
                    Err(TransportError::OtherGone)
                ));
            }
        }
    }

    #[tokio::test]
    async fn product_connections_no_redirect_and_bounded_real_stream() {
        let destination = TcpListener::bind("127.0.0.1:0").unwrap();
        destination.set_nonblocking(true).unwrap();
        let redirect = format!("HTTP/1.1 307 Redirect\r\nLocation: http://{}/leak\r\nContent-Length: 0\r\nConnection: close\r\n\r\n", destination.local_addr().unwrap()).into_bytes();
        let huge = "x".repeat(MAX_ENVELOPE_BYTES + 1);
        let chunked = format!("HTTP/1.1 201 Test\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n{:x}\r\n{}\r\n0\r\n\r\n",huge.len(),huge).into_bytes();
        let malformed = format!("{{\"product_token\":\"{PRODUCT}\",\"broken\":");
        let mut invalid_utf8 =
            b"HTTP/1.1 201 Test\r\nContent-Length: 1\r\nConnection: close\r\n\r\n".to_vec();
        invalid_utf8.push(0xff);
        for raw in [
            redirect,
            invalid_utf8,
            response(201, &huge),
            chunked,
            response(201, &malformed),
            Vec::new(),
            b"HTTP/1.1 201 Test\r\nContent-Length: 400\r\n\r\n{".to_vec(),
            response(200, &fixture(Purpose::Behavior, 1).to_string()),
        ] {
            let (client, capture) = server(raw);
            assert!(matches!(
                client
                    .execute(
                        &operation(Purpose::Behavior),
                        &AccessToken::new(Zeroizing::new(ACCESS.into())).unwrap()
                    )
                    .await,
                Err(TransportError::UnknownOutcome)
            ));
            capture.join().unwrap();
        }
        assert!(
            matches!(destination.accept(), Err(error) if error.kind()==std::io::ErrorKind::WouldBlock)
        );
        // The envelope bound must not disable ordinary chunked responses.
        let body = fixture(Purpose::Feedback, 1).to_string();
        let middle = body.len() / 2;
        let chunked = format!(
            "HTTP/1.1 201 Test\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n{:x}\r\n{}\r\n{:x}\r\n{}\r\n0\r\n\r\n",
            middle,
            &body[..middle],
            body.len() - middle,
            &body[middle..]
        );
        let (client, capture) = server(chunked.into_bytes());
        assert!(
            client
                .execute(
                    &operation(Purpose::Feedback),
                    &AccessToken::new(Zeroizing::new(ACCESS.into())).unwrap()
                )
                .await
                .is_ok()
        );
        capture.join().unwrap();
    }

    #[test]
    fn product_connections_reject_unsafe_inputs() {
        for key in [
            "",
            "short",
            " operation-key-01",
            "operation-key-01\r\n",
            "../operation-key-01",
        ] {
            assert!(OperationKey::parse(key).is_err());
        }
        for id in ["", ".", "..", "x/y", "x%2fy", "x?token=secret", "x\\y"] {
            assert!(ConnectionId::parse(id).is_err());
        }
        assert!(Contract::jellit(Purpose::GleanItStructure).is_err());
        assert!(Contract::jellit(Purpose::GleanItStructureContext).is_err());
    }

    #[tokio::test]
    async fn product_connections_missing_null_scope_is_not_an_explicit_grant() {
        let op = Operation::create(
            Contract::sayit(SUBJECT, AGENT, None, false).unwrap(),
            OperationKey::parse(KEY).unwrap(),
        );
        let mut value = fixture(Purpose::GleanItStructure, 1);
        value["resource_scope"] = json!({"project_ids":null});
        assert!(exchange(&op, 201, value.clone()).await.is_ok());
        value["resource_scope"] = json!({});
        assert!(matches!(
            exchange(&op, 201, value).await,
            Err(TransportError::UnknownOutcome)
        ));
    }

    #[tokio::test]
    async fn product_connections_invalid_inputs_never_send() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let mut client = Client::new().unwrap();
        client.test_origin = Some(listener.local_addr().unwrap());
        for key in ["short", "bad/key-0000000000", "operation-0000000\n"] {
            let result = async {
                let op = Operation::create(contract(Purpose::Behavior), OperationKey::parse(key)?);
                client
                    .execute(&op, &AccessToken::new(Zeroizing::new(ACCESS.into()))?)
                    .await
            }
            .await;
            assert!(matches!(result, Err(TransportError::InvalidInput)));
        }
        for token in [
            "",
            "with space",
            "with\tcontrol",
            "with\u{7f}control",
            "非ASCII",
        ] {
            assert!(AccessToken::new(Zeroizing::new(token.into())).is_err());
        }
        for id in ["..", "a%2fb", "a/b", "a\\b", "a?credential=bad"] {
            let result = async {
                let prior = ExistingConnection::new(
                    contract(Purpose::Behavior),
                    ConnectionId::parse(id)?,
                    1,
                )?;
                let op = Operation::rotate(&prior, OperationKey::parse(KEY)?)?;
                client
                    .execute(&op, &AccessToken::new(Zeroizing::new(ACCESS.into()))?)
                    .await
            }
            .await;
            assert!(matches!(result, Err(TransportError::InvalidInput)));
        }
        let invalid_purpose = async {
            let op = Operation::create(
                Contract::jellit(Purpose::GleanItStructure)?,
                OperationKey::parse(KEY)?,
            );
            client
                .execute(&op, &AccessToken::new(Zeroizing::new(ACCESS.into()))?)
                .await
        }
        .await;
        assert!(matches!(invalid_purpose, Err(TransportError::InvalidInput)));
        for projects in [
            vec![],
            vec!["b".into(), "a".into()],
            vec!["a".into(), "a".into()],
            vec!["x/y".into()],
        ] {
            assert!(Contract::sayit(SUBJECT, AGENT, Some(projects), false).is_err());
        }
        assert!(matches!(listener.accept(),Err(e) if e.kind()==std::io::ErrorKind::WouldBlock));
    }

    #[tokio::test]
    async fn product_connections_resume_durable_expected_tuple() {
        let expected = ExistingConnection::new(
            contract(Purpose::Feedback),
            ConnectionId::parse(ID).unwrap(),
            7,
        )
        .unwrap();
        let key = OperationKey::parse("durable-operation-0001").unwrap();
        let op = Operation::rotate(&expected, key).unwrap();
        assert_eq!(op.key().as_str(), "durable-operation-0001");
        let result = issued(
            exchange(&op, 200, fixture(Purpose::Feedback, 8))
                .await
                .unwrap(),
        );
        assert_eq!(result.metadata.generation(), 8);
        assert!(
            ExistingConnection::new(
                contract(Purpose::Feedback),
                ConnectionId::parse(ID).unwrap(),
                0
            )
            .is_err()
        );
        assert!(
            ExistingConnection::new(
                contract(Purpose::Feedback),
                ConnectionId::parse(ID).unwrap(),
                MAX_SAFE_INTEGER + 1
            )
            .is_err()
        );
    }

    #[tokio::test]
    async fn product_connections_timeout_keeps_key_for_caller_retry() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let mut client = Client::build(std::time::Duration::from_millis(25)).unwrap();
        client.test_origin = Some(listener.local_addr().unwrap());
        let stalled = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(std::time::Duration::from_secs(2)))
                .unwrap();
            let mut request = vec![];
            let mut buf = [0; 2048];
            loop {
                let n = stream.read(&mut buf).unwrap();
                if n == 0 {
                    break;
                }
                request.extend_from_slice(&buf[..n]);
                if request.windows(4).any(|w| w == b"\r\n\r\n") {
                    break;
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(75));
            String::from_utf8(request).unwrap()
        });
        let op = operation(Purpose::Behavior);
        let access = AccessToken::new(Zeroizing::new(ACCESS.into())).unwrap();
        assert!(matches!(
            client.execute(&op, &access).await,
            Err(TransportError::UnknownOutcome)
        ));
        assert!(
            stalled
                .join()
                .unwrap()
                .contains(&format!("idempotency-key: {KEY}\r\n"))
        );
        let (client, capture) = server(response(201, &fixture(Purpose::Behavior, 1).to_string()));
        assert!(client.execute(&op, &access).await.is_ok());
        assert!(
            capture
                .join()
                .unwrap()
                .contains(&format!("idempotency-key: {KEY}\r\n"))
        );
    }
}
