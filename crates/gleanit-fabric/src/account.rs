//! Account OAuth only: public-client PKCE, refresh, and HTTPS userinfo identity.
//!
//! No disk IO, refresh lock, Product authorization, or unverified JWT identity.
//! Callers must atomically seal PendingAccountTokens before verify_pending and
//! serialize refresh attempts. Failed userinfo can then be retried without a
//! second token exchange. A lost token response (or crash before sealing it) has
//! an unknown remote outcome and cannot be recovered by this client; it never
//! retries token exchange. oauth2/reqwest/serde/TLS temporary allocations
//! do not provide a whole-process memory-erasure guarantee.

mod pending;
mod transport;

use std::{collections::BTreeSet, fmt, time::SystemTime};

use oauth2::{
    AuthType, AuthUrl, AuthorizationCode, ClientId, CsrfToken, EndpointNotSet, EndpointSet,
    PkceCodeChallenge, PkceCodeVerifier, RedirectUrl, RefreshToken, RequestTokenError, Scope,
    TokenResponse, TokenUrl,
    basic::{
        BasicClient, BasicErrorResponse, BasicErrorResponseType, BasicTokenResponse, BasicTokenType,
    },
};
use reqwest::Url;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

use crate::ControlPlaneConfig;
use transport::Transport;

const REQUESTED_SCOPES: [&str; 4] = [
    "openid",
    "gleanit.devices.read",
    "gleanit.devices.write",
    "offline_access",
];
type OAuthClient =
    BasicClient<EndpointSet, EndpointNotSet, EndpointNotSet, EndpointNotSet, EndpointSet>;
pub type AccountResult<T> = Result<T, AccountError>;

/// Fixed categories only: no upstream descriptions, URLs, bodies, or secrets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AccountError {
    InvalidConfiguration,
    InvalidDiscovery,
    InvalidRedirect,
    InvalidCallback,
    AuthorityMismatch,
    SubjectMismatch,
    AuthRequired,
    ScopeMissing,
    InvalidResponse,
    TokenRejected,
    UserinfoRejected,
    RedirectRejected,
    ResponseTooLarge,
    Transport,
}
impl fmt::Display for AccountError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::InvalidConfiguration => "account invalid_configuration",
            Self::InvalidDiscovery => "account invalid_discovery",
            Self::InvalidRedirect => "account invalid_redirect",
            Self::InvalidCallback => "account invalid_callback",
            Self::AuthorityMismatch => "account authority_mismatch",
            Self::SubjectMismatch => "account subject_mismatch",
            Self::AuthRequired => "account auth_required",
            Self::ScopeMissing => "account scope_missing",
            Self::InvalidResponse => "account invalid_response",
            Self::TokenRejected => "account token_rejected",
            Self::UserinfoRejected => "account userinfo_rejected",
            Self::RedirectRejected => "account redirect_rejected",
            Self::ResponseTooLarge => "account response_too_large",
            Self::Transport => "account transport_failed",
        })
    }
}
impl std::error::Error for AccountError {}

/// Owns the single selected deployment and its validated discovery endpoints.
pub struct AccountClient {
    config: ControlPlaneConfig,
    oauth: OAuthClient,
    userinfo: Url,
    transport: Transport,
}

/// A move-only, one-use authorization attempt. Never serialize or log it.
pub struct PendingAuthorization {
    authority: [u8; 32],
    issuer: String,
    client_id: String,
    redirect: String,
    state: Zeroizing<String>,
    verifier: Zeroizing<String>,
}

/// Non-secret identity/expiry data; `subject_hash` is SHA-256 of HTTPS userinfo sub.
/// An absent expiry means the issuer supplied none, not an infinite lifetime.
#[derive(Clone, PartialEq, Eq)]
pub struct AccountMetadata {
    pub authority: [u8; 32],
    pub issuer: String,
    pub client_id: String,
    pub subject_hash: [u8; 32],
    pub expires_at: Option<SystemTime>,
    pub granted_scopes: Vec<String>,
}

/// Secrets are explicitly exposed only to the trusted local persistence/HTTP caller.
/// No Clone or serde implementation: publishing/logging the container is not allowed.
pub struct AccountTokens {
    access: Zeroizing<String>,
    refresh: Option<Zeroizing<String>>,
    metadata: AccountMetadata,
}

/// Token-endpoint success awaiting userinfo. This is NOT an authorized session:
/// there are no access/refresh getters or conversion to AccountTokens. Seal and
/// atomically store it before verify_pending; retain it on verification failure.
///
/// ```compile_fail
/// use gleanit_fabric::account::PendingAccountTokens;
/// fn cannot_use_as_session(pending: PendingAccountTokens) {
///     let bearer = pending.access_token();
/// }
/// ```
/// ```compile_fail
/// use gleanit_fabric::account::PendingAccountTokens;
/// fn cannot_serialize_implicitly(pending: PendingAccountTokens) {
///     let json = serde_json::to_string(&pending);
/// }
/// ```
pub struct PendingAccountTokens {
    authority: [u8; 32],
    expected_subject: Option<[u8; 32]>,
    access: Zeroizing<String>,
    refresh: Option<Zeroizing<String>>,
    expires_at: Option<SystemTime>,
    granted_scopes: Vec<String>,
}

/// A refresh credential bound to both the deployment and previously verified owner.
pub struct AccountRefreshToken {
    authority: [u8; 32],
    subject_hash: [u8; 32],
    secret: Zeroizing<String>,
    granted_scopes: Vec<String>,
}

macro_rules! redacted_debug {
    ($($name:ty),+ $(,)?) => {$(
        impl fmt::Debug for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(concat!(stringify!($name), " { [REDACTED] }"))
            }
        }
    )+};
}
redacted_debug!(
    AccountClient,
    PendingAuthorization,
    AccountTokens,
    PendingAccountTokens,
    AccountRefreshToken,
    AccountMetadata
);

impl AccountTokens {
    pub fn access_token(&self) -> &str {
        &self.access
    }
    pub fn refresh_token(&self) -> Option<&str> {
        self.refresh.as_ref().map(|s| s.as_str())
    }
    pub fn metadata(&self) -> &AccountMetadata {
        &self.metadata
    }

    pub fn refresh_credentials(&self) -> AccountResult<AccountRefreshToken> {
        Ok(AccountRefreshToken {
            authority: self.metadata.authority,
            subject_hash: self.metadata.subject_hash,
            secret: self
                .refresh
                .as_ref()
                .ok_or(AccountError::AuthRequired)?
                .clone(),
            granted_scopes: self.metadata.granted_scopes.clone(),
        })
    }
}

impl AccountRefreshToken {
    /// Rehydrate ONLY from trusted local storage. The caller must authenticate the
    /// stored (authority, owner, scopes, secret) tuple, never relabel it from current
    /// config. This verifies its deployment binding, not its provenance on disk.
    pub fn from_stored(
        config: &ControlPlaneConfig,
        stored_authority: [u8; 32],
        subject_hash: [u8; 32],
        secret: Zeroizing<String>,
        granted_scopes: Vec<String>,
    ) -> AccountResult<Self> {
        if stored_authority != config.authority_binding_digest() {
            return Err(AccountError::AuthorityMismatch);
        }
        if secret.trim().is_empty() {
            return Err(AccountError::AuthRequired);
        }
        check_scopes(&granted_scopes)?;
        Ok(Self {
            authority: stored_authority,
            subject_hash,
            secret,
            granted_scopes,
        })
    }
}

#[derive(Deserialize)]
struct Discovery {
    issuer: String,
    authorization_endpoint: String,
    token_endpoint: String,
    userinfo_endpoint: String,
}
#[derive(Deserialize)]
struct Userinfo {
    sub: String,
}

impl AccountClient {
    /// Discovers endpoints over verified HTTPS. An explicit DER CA replaces the
    /// default roots (useful for self-hosting); SAN verification remains enabled.
    pub async fn new(
        config: &ControlPlaneConfig,
        custom_ca_der: Option<&[u8]>,
    ) -> AccountResult<Self> {
        let transport = Transport::new(custom_ca_der)?;
        let discovery_url = format!(
            "{}/.well-known/openid-configuration",
            config.issuer().trim_end_matches('/')
        );
        let body = transport
            .get(https_endpoint(&discovery_url)?, None, 64 * 1024)
            .await?;
        let discovery: Discovery =
            serde_json::from_slice(&body).map_err(|_| AccountError::InvalidDiscovery)?;
        // Compare the original strings, not URL-normalized values (including '/').
        if discovery.issuer != config.issuer() {
            return Err(AccountError::InvalidDiscovery);
        }
        let auth = https_endpoint(&discovery.authorization_endpoint)?;
        let token = https_endpoint(&discovery.token_endpoint)?;
        let userinfo = https_endpoint(&discovery.userinfo_endpoint)?;
        let oauth = BasicClient::new(ClientId::new(config.client_id().into()))
            .set_auth_type(AuthType::RequestBody)
            .set_auth_uri(AuthUrl::from_url(auth))
            .set_token_uri(TokenUrl::from_url(token));
        Ok(Self {
            config: config.clone(),
            oauth,
            userinfo,
            transport,
        })
    }

    /// Loopback port may vary; the callback path is fixed for the exact issuer.
    /// The AS must register this issuer-specific path (not a wildcard/shared path).
    pub fn loopback_redirect_uri(&self, port: u16) -> AccountResult<Url> {
        if port == 0 {
            return Err(AccountError::InvalidRedirect);
        }
        Url::parse(&format!(
            "http://127.0.0.1:{port}{}",
            issuer_callback_path(&self.config)
        ))
        .map_err(|_| AccountError::InvalidRedirect)
    }

    /// The returned URL contains state: deliver it through the local browser
    /// handoff, not command arguments or logs. Redirects are canonical, query-free
    /// HTTP(S) URLs on literal 127.0.0.1 or [::1], with issuer_callback_path(config).
    /// Shared paths, custom schemes and localhost DNS aliases are not accepted.
    /// Separate AS redirect registrations prevent mix-up even without RFC 9207
    /// iss support. A supplied iss is still required to match the exact issuer.
    pub fn begin(&self, redirect_uri: &str) -> AccountResult<(Url, PendingAuthorization)> {
        let redirect = redirect_url(redirect_uri)?;
        if redirect.path() != issuer_callback_path(&self.config) {
            return Err(AccountError::InvalidRedirect);
        }
        let (challenge, verifier) = PkceCodeChallenge::new_random_sha256();
        let oauth = self
            .oauth
            .clone()
            .set_redirect_uri(RedirectUrl::from_url(redirect));
        let (url, state) = oauth
            .authorize_url(CsrfToken::new_random)
            .add_scopes(REQUESTED_SCOPES.map(|s| Scope::new(s.into())))
            .set_pkce_challenge(challenge)
            .url();
        let pending = PendingAuthorization {
            authority: self.config.authority_binding_digest(),
            issuer: self.config.issuer().into(),
            client_id: self.config.client_id().into(),
            redirect: redirect_uri.into(),
            state: Zeroizing::new(state.secret().clone()),
            verifier: Zeroizing::new(verifier.secret().clone()),
        };
        Ok((url, pending))
    }

    /// Consumes the attempt even on failure. All callback checks precede token IO.
    /// Returns unverified credentials without contacting userinfo: seal pending
    /// first, then call verify_pending. No initial-login one-step path exists.
    pub async fn finish(
        &self,
        pending: PendingAuthorization,
        callback: &str,
    ) -> AccountResult<PendingAccountTokens> {
        if pending.authority != self.config.authority_binding_digest()
            || pending.issuer != self.config.issuer()
            || pending.client_id != self.config.client_id()
        {
            return Err(AccountError::AuthorityMismatch);
        }
        let code = pending.callback_code(callback)?;
        let oauth = self.oauth.clone().set_redirect_uri(
            RedirectUrl::new(pending.redirect.clone())
                .map_err(|_| AccountError::InvalidRedirect)?,
        );
        let send = |request| self.transport.token(request);
        let issued_at = SystemTime::now();
        let response = oauth
            .exchange_code(AuthorizationCode::new(code.to_string()))
            .set_pkce_verifier(PkceCodeVerifier::new(pending.verifier.to_string()))
            .request_async(&send)
            .await
            .map_err(token_error)?;
        self.pending_tokens(response, None, issued_at)
    }

    /// One network attempt, no disk changes. An omitted replacement refresh token
    /// retains the previous credential per RFC 6749 §6. Missing scope retains the
    /// previous grant. Returns before userinfo so the replacement can be sealed
    /// atomically; never refresh the prior credential after receiving this value.
    /// Scope and subject checks happen in verify_pending before session publication.
    pub async fn refresh(
        &self,
        credential: &AccountRefreshToken,
    ) -> AccountResult<PendingAccountTokens> {
        if credential.authority != self.config.authority_binding_digest() {
            return Err(AccountError::AuthorityMismatch);
        }
        let secret = RefreshToken::new(credential.secret.to_string());
        let send = |request| self.transport.token(request);
        let issued_at = SystemTime::now();
        let response = self
            .oauth
            .exchange_refresh_token(&secret)
            .request_async(&send)
            .await
            .map_err(token_error)?;
        self.pending_tokens(response, Some(credential), issued_at)
    }

    fn pending_tokens(
        &self,
        response: BasicTokenResponse,
        prior: Option<&AccountRefreshToken>,
        issued_at: SystemTime,
    ) -> AccountResult<PendingAccountTokens> {
        if response.token_type() != &BasicTokenType::Bearer
            || response.access_token().secret().trim().is_empty()
            || response
                .refresh_token()
                .is_some_and(|s| s.secret().trim().is_empty())
        {
            return Err(AccountError::InvalidResponse);
        }
        let granted_scopes = response
            .scopes()
            .map(|scopes| scopes.iter().map(|s| s.as_str().to_owned()).collect())
            .unwrap_or_else(|| {
                prior
                    .map(|p| p.granted_scopes.clone())
                    .unwrap_or_else(|| REQUESTED_SCOPES.map(str::to_owned).to_vec())
            });
        let expires_at = response
            .expires_in()
            .map(|duration| {
                issued_at
                    .checked_add(duration)
                    .ok_or(AccountError::InvalidResponse)
            })
            .transpose()?;
        let access = Zeroizing::new(response.access_token().secret().clone());
        let refresh = response
            .refresh_token()
            .map(|s| Zeroizing::new(s.secret().clone()))
            .or_else(|| prior.map(|p| p.secret.clone()));
        Ok(PendingAccountTokens {
            authority: self.config.authority_binding_digest(),
            expected_subject: prior.map(|p| p.subject_hash),
            access,
            refresh,
            expires_at,
            granted_scopes,
        })
    }

    /// Only userinfo is retried. Borrows rather than consumes pending so every
    /// failure/cancellation leaves its replacement credentials available to seal
    /// or retry. Publish the verified result and clear stored pending atomically.
    pub async fn verify_pending(
        &self,
        pending: &PendingAccountTokens,
    ) -> AccountResult<AccountTokens> {
        if pending.authority != self.config.authority_binding_digest() {
            return Err(AccountError::AuthorityMismatch);
        }
        check_scopes(&pending.granted_scopes)?;
        let body = self
            .transport
            .get(self.userinfo.clone(), Some(&pending.access), 32 * 1024)
            .await?;
        let user: Userinfo =
            serde_json::from_slice(&body).map_err(|_| AccountError::InvalidResponse)?;
        if user.sub.trim().is_empty() {
            return Err(AccountError::InvalidResponse);
        }
        let subject_hash = Sha256::digest(user.sub.as_bytes()).into();
        if pending
            .expected_subject
            .is_some_and(|expected| expected != subject_hash)
        {
            return Err(AccountError::SubjectMismatch);
        }
        Ok(AccountTokens {
            access: pending.access.clone(),
            refresh: pending.refresh.clone(),
            metadata: AccountMetadata {
                authority: self.config.authority_binding_digest(),
                issuer: self.config.issuer().into(),
                client_id: self.config.client_id().into(),
                subject_hash,
                expires_at: pending.expires_at,
                granted_scopes: pending.granted_scopes.clone(),
            },
        })
    }
}

/// Registration contract, usable without network IO: `/oauth/callback/` followed
/// by lowercase SHA-256 hex of the issuer with exactly one trailing slash, so the
/// registered path survives an issuer that adds or drops it. Each AS must register
/// only its own path for this client; wildcard redirect paths defeat issuer
/// isolation. The loopback port may vary.
pub fn issuer_callback_path(config: &ControlPlaneConfig) -> String {
    let issuer = format!("{}/", config.issuer().trim_end_matches('/'));
    let hash: String = Sha256::digest(issuer.as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    format!("/oauth/callback/{hash}")
}

impl PendingAuthorization {
    fn callback_url(&self, callback: &str) -> AccountResult<Url> {
        if callback.len() > 16 * 1024
            || callback.split_once('?').map(|(base, _)| base) != Some(self.redirect.as_str())
        {
            return Err(AccountError::InvalidCallback);
        }
        let url = Url::parse(callback).map_err(|_| AccountError::InvalidCallback)?;
        if url.fragment().is_some() || url.as_str() != callback {
            return Err(AccountError::InvalidCallback);
        }
        Ok(url)
    }

    /// True when `callback` is a well-formed callback of this attempt carrying its
    /// `state`. A replayed or foreign callback is false, so the caller can reject
    /// it without consuming the attempt.
    pub fn owns_callback(&self, callback: &str) -> bool {
        self.callback_url(callback).is_ok_and(|url| {
            url.query_pairs()
                .filter(|(key, _)| key == "state")
                .map(|(_, value)| value == self.state.as_str())
                .eq([true])
        })
    }

    /// True only for this attempt's own interruption callback: exact redirect,
    /// matching `state`, no `code`, and `error=login_required|interaction_required`.
    /// CausallyID sends it when the user returns to the app after a login was
    /// interrupted; the caller may then start one fresh authorization.
    pub fn is_login_interrupted(&self, callback: &str) -> bool {
        let Ok(url) = self.callback_url(callback) else {
            return false;
        };
        let mut keys = BTreeSet::new();
        let (mut state_ok, mut interrupted) = (false, false);
        for (key, value) in url.query_pairs() {
            if !keys.insert(key.to_string()) {
                return false;
            }
            match key.as_ref() {
                "state" => state_ok = value == self.state.as_str(),
                "error" => {
                    interrupted =
                        matches!(value.as_ref(), "login_required" | "interaction_required")
                }
                "iss" if value != self.issuer => return false,
                _ => (),
            }
        }
        state_ok && interrupted && !keys.contains("code")
    }

    fn callback_code(&self, callback: &str) -> AccountResult<Zeroizing<String>> {
        let url = self.callback_url(callback)?;
        let mut keys = BTreeSet::new();
        let mut state = None;
        let mut code = None;
        for (key, value) in url.query_pairs() {
            if !keys.insert(key.to_string()) || key == "error" {
                return Err(AccountError::InvalidCallback);
            }
            match key.as_ref() {
                "state" => state = Some(CsrfToken::new(value.into_owned())),
                "code" => code = Some(Zeroizing::new(value.into_owned())),
                "iss" if value != self.issuer => return Err(AccountError::InvalidCallback),
                _ => (),
            }
        }
        if state.as_ref() != Some(&CsrfToken::new(self.state.to_string())) {
            return Err(AccountError::InvalidCallback);
        }
        code.filter(|s| !s.trim().is_empty())
            .ok_or(AccountError::InvalidCallback)
    }
}

fn check_scopes(scopes: &[String]) -> AccountResult<()> {
    // offline_access requests a refresh grant; a server may omit that grant.
    if REQUESTED_SCOPES[..3]
        .iter()
        .any(|required| !scopes.iter().any(|s| s == required))
    {
        return Err(AccountError::ScopeMissing);
    }
    Ok(())
}

fn https_endpoint(raw: &str) -> AccountResult<Url> {
    let url = Url::parse(raw).map_err(|_| AccountError::InvalidDiscovery)?;
    if url.scheme() != "https"
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
        || url.port() == Some(0)
        || url.as_str() != raw
    {
        return Err(AccountError::InvalidDiscovery);
    }
    // Discovery may supply static endpoint query parameters, but cannot override
    // the security parameters the OAuth client is about to add.
    if url.query_pairs().any(|(k, _)| {
        matches!(
            k.as_ref(),
            "client_id"
                | "client_secret"
                | "redirect_uri"
                | "response_type"
                | "scope"
                | "state"
                | "code"
                | "code_challenge"
                | "code_challenge_method"
                | "code_verifier"
                | "access_token"
                | "refresh_token"
                | "grant_type"
        )
    }) {
        return Err(AccountError::InvalidDiscovery);
    }
    Ok(url)
}

fn redirect_url(raw: &str) -> AccountResult<Url> {
    let url = Url::parse(raw).map_err(|_| AccountError::InvalidRedirect)?;
    let loopback = matches!(url.host_str(), Some("127.0.0.1" | "[::1]"));
    if !matches!(url.scheme(), "http" | "https")
        || !loopback
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || url.port() == Some(0)
        || url.as_str() != raw
    {
        return Err(AccountError::InvalidRedirect);
    }
    Ok(url)
}

fn token_error(error: RequestTokenError<AccountError, BasicErrorResponse>) -> AccountError {
    match error {
        RequestTokenError::Request(error) => error,
        RequestTokenError::ServerResponse(error) => match error.error() {
            BasicErrorResponseType::InvalidGrant => AccountError::AuthRequired,
            BasicErrorResponseType::InvalidScope => AccountError::ScopeMissing,
            _ => AccountError::TokenRejected,
        },
        RequestTokenError::Parse(_, _) => AccountError::InvalidResponse,
        RequestTokenError::Other(_) => AccountError::TokenRejected,
    }
}
