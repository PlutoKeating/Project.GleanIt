use super::{
    AccountAccess, DefaultAgent, EnrollmentRequest, MetadataClient, MetadataError as E,
    MetadataResult as R, PairJoin, PairStart, PairingResponse, PairingScope, RESPONSE_LIMIT,
    dto::decode,
};
use crate::ControlPlaneConfig;
use reqwest::{Method, StatusCode};
use serde::de::DeserializeOwned;
use std::{sync::Arc, time::Duration};

impl MetadataClient {
    /// Extra CA is a trust anchor, never a leaf-pin/name-verification bypass.
    /// No network IO occurs here. Credentials are supplied only at request time.
    pub fn new(config: &ControlPlaneConfig, extra_ca_der: Option<&[u8]>) -> R<Self> {
        let mut roots = rustls::RootCertStore::empty();
        for cert in rustls_native_certs::load_native_certs().certs {
            roots.add(cert).map_err(|_| E::InvalidConfiguration)?;
        }
        if let Some(der) = extra_ca_der {
            roots
                .add(rustls_pki_types::CertificateDer::from(der.to_vec()))
                .map_err(|_| E::InvalidConfiguration)?;
        }
        let tls = rustls::ClientConfig::builder_with_provider(Arc::new(
            rustls::crypto::ring::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .map_err(|_| E::InvalidConfiguration)?
        .with_root_certificates(roots)
        .with_no_client_auth();
        let http = reqwest::Client::builder()
            .tls_backend_preconfigured(tls)
            .https_only(true)
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(20))
            .build()
            .map_err(|_| E::InvalidConfiguration)?;
        Ok(Self {
            config: config.clone(),
            http,
        })
    }
    pub async fn default_agent(&self, access: &AccountAccess<'_>) -> R<DefaultAgent> {
        let result: DefaultAgent = self.request(access, "/api/agents/default", None).await?;
        result.validate().map_err(|_| E::InvalidResponse)?;
        Ok(result)
    }
    /// Revalidates a persisted public intent, then sends the original bytes once.
    /// Success is still a locator; retain the root generated locally, not this one.
    pub async fn enroll(&self, access: &AccountAccess<'_>, exact_body: &[u8]) -> R<DefaultAgent> {
        access.check(&self.config, true)?;
        let request: EnrollmentRequest = decode(exact_body)?;
        request.verify(access)?;
        let result: DefaultAgent = self
            .request(access, "/api/agents/default", Some(exact_body))
            .await?;
        result.matches_enrollment(&request)?;
        Ok(result)
    }
    pub async fn pairing(
        &self,
        access: &AccountAccess<'_>,
        scope: &PairingScope,
        now_ms: u64,
    ) -> R<PairingResponse> {
        self.check_scope(access, scope, false)?;
        let result: PairingResponse = self.request(access, &path(scope), None).await?;
        result.verify(scope, now_ms)?;
        Ok(result)
    }
    pub async fn start_pairing(
        &self,
        access: &AccountAccess<'_>,
        scope: &PairingScope,
        exact_body: &[u8],
        now_ms: u64,
    ) -> R<PairingResponse> {
        self.check_scope(access, scope, true)?;
        let request: PairStart = decode(exact_body)?;
        request.verify(scope, now_ms)?;
        let result: PairingResponse = self.request(access, &path(scope), Some(exact_body)).await?;
        result.verify(scope, now_ms)?;
        if result.start != request {
            return Err(E::Integrity);
        }
        Ok(result)
    }
    pub async fn join_pairing(
        &self,
        access: &AccountAccess<'_>,
        scope: &PairingScope,
        exact_body: &[u8],
        now_ms: u64,
    ) -> R<PairingResponse> {
        self.check_scope(access, scope, true)?;
        let request: PairJoin = decode(exact_body)?;
        request.verify_signature(scope)?;
        if request.issued_at > now_ms.saturating_add(2000) {
            return Err(E::Expired);
        }
        let result: PairingResponse = self.request(access, &path(scope), Some(exact_body)).await?;
        result.verify(scope, now_ms)?;
        if result.join.as_ref() != Some(&request) {
            return Err(E::Integrity);
        }
        Ok(result)
    }
    fn check_scope(&self, access: &AccountAccess<'_>, scope: &PairingScope, write: bool) -> R<()> {
        access.check(&self.config, write)?;
        scope.check(access)
    }
    pub(super) async fn request<T: DeserializeOwned>(
        &self,
        access: &AccountAccess<'_>,
        path: &str,
        body: Option<&[u8]>,
    ) -> R<T> {
        self.request_with(
            access,
            path,
            body,
            reqwest::header::HeaderMap::new(),
            RESPONSE_LIMIT,
        )
        .await
    }
    pub(super) async fn request_with<T: DeserializeOwned>(
        &self,
        access: &AccountAccess<'_>,
        path: &str,
        body: Option<&[u8]>,
        mut headers: reqwest::header::HeaderMap,
        response_limit: usize,
    ) -> R<T> {
        access.check(&self.config, body.is_some())?;
        let mut authorization =
            reqwest::header::HeaderValue::from_str(&format!("Bearer {}", access.token))
                .map_err(|_| E::AuthRequired)?;
        authorization.set_sensitive(true);
        headers.insert(reqwest::header::AUTHORIZATION, authorization);
        self.exchange(path, body, headers, response_limit).await
    }
    /// 不带任何凭据。
    pub(super) async fn anonymous<T: DeserializeOwned>(
        &self,
        path: &str,
        body: Option<&[u8]>,
        response_limit: usize,
    ) -> R<T> {
        self.exchange(
            path,
            body,
            reqwest::header::HeaderMap::new(),
            response_limit,
        )
        .await
    }
    async fn exchange<T: DeserializeOwned>(
        &self,
        path: &str,
        body: Option<&[u8]>,
        headers: reqwest::header::HeaderMap,
        response_limit: usize,
    ) -> R<T> {
        let mut request = self
            .http
            .request(
                if body.is_some() {
                    Method::POST
                } else {
                    Method::GET
                },
                format!("{}{path}", self.config.control_origin()),
            )
            .header(reqwest::header::ACCEPT, "application/json")
            .headers(headers);
        if let Some(bytes) = body {
            request = request
                .header(reqwest::header::CONTENT_TYPE, "application/json")
                .body(bytes.to_vec());
        }
        let mut response = request.send().await.map_err(|_| E::Transport)?;
        let status = response.status();
        if status.is_redirection() {
            return Err(E::RedirectRejected);
        }
        if status != StatusCode::OK {
            return Err(match status.as_u16() {
                401 => E::AuthRequired,
                403 => E::Forbidden,
                404 => E::NotFound,
                409 => E::Conflict,
                410 => E::AccountDeleted,
                413 => E::RequestTooLarge,
                429 => E::RateLimited,
                500..=599 => E::Unavailable,
                _ => E::RequestRejected,
            });
        }
        if response
            .content_length()
            .is_some_and(|n| n > response_limit as u64)
        {
            return Err(E::ResponseTooLarge);
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|_| E::Transport)? {
            if chunk.len() > response_limit - bytes.len() {
                return Err(E::ResponseTooLarge);
            }
            bytes.extend_from_slice(&chunk);
        }
        super::json::parse(&bytes).map_err(|_| E::InvalidResponse)
    }
}
fn path(scope: &PairingScope) -> String {
    format!(
        "/api/agents/{}/pairings/{}",
        scope.agent_id, scope.pairing_id
    )
}
