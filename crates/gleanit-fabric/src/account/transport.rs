use std::{sync::Arc, time::Duration};

use oauth2::{HttpRequest, HttpResponse};
use reqwest::{Client, Response, StatusCode, Url};
use zeroize::Zeroizing;

use super::{AccountError, AccountResult};

pub(super) struct Transport {
    client: Client,
}
impl Transport {
    pub(super) fn new(ca: Option<&[u8]>) -> AccountResult<Self> {
        let tls = if let Some(der) = ca {
            // Strict trust anchors only: never use the fabric's leaf-pin fallback.
            let mut roots = rustls::RootCertStore::empty();
            roots
                .add(rustls_pki_types::CertificateDer::from(der.to_vec()))
                .map_err(|_| AccountError::InvalidConfiguration)?;
            rustls::ClientConfig::builder_with_provider(Arc::new(
                rustls::crypto::ring::default_provider(),
            ))
            .with_safe_default_protocol_versions()
            .map_err(|_| AccountError::InvalidConfiguration)?
            .with_root_certificates(roots)
            .with_no_client_auth()
        } else {
            crate::endpoint::build_rustls_client_config(&[])
                .map_err(|_| AccountError::InvalidConfiguration)?
        };
        let client = Client::builder()
            .tls_backend_preconfigured(tls)
            .https_only(true)
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(20))
            .build()
            .map_err(|_| AccountError::InvalidConfiguration)?;
        Ok(Self { client })
    }

    pub(super) async fn get(
        &self,
        url: Url,
        bearer: Option<&str>,
        limit: usize,
    ) -> AccountResult<Zeroizing<Vec<u8>>> {
        let mut request = self
            .client
            .get(url)
            .header(reqwest::header::ACCEPT, "application/json");
        if let Some(bearer) = bearer {
            request = request.bearer_auth(bearer);
        }
        let response = request.send().await.map_err(|_| AccountError::Transport)?;
        if response.status().is_redirection() {
            return Err(AccountError::RedirectRejected);
        }
        if response.status() != StatusCode::OK {
            return Err(if bearer.is_some() {
                match response.status() {
                    StatusCode::UNAUTHORIZED => AccountError::AuthRequired,
                    StatusCode::FORBIDDEN => AccountError::ScopeMissing,
                    _ => AccountError::UserinfoRejected,
                }
            } else {
                AccountError::InvalidDiscovery
            });
        }
        bounded_body(response, limit).await
    }

    /// oauth2's built-in reqwest adapter uses 0.12; keep our single locked 0.13
    /// transport by adapting its http 1 request/response types directly.
    pub(super) async fn token(&self, request: HttpRequest) -> AccountResult<HttpResponse> {
        let request = reqwest::Request::try_from(request).map_err(|_| AccountError::Transport)?;
        let response = self
            .client
            .execute(request)
            .await
            .map_err(|_| AccountError::Transport)?;
        let status = response.status();
        if status.is_redirection() {
            return Err(AccountError::RedirectRejected);
        }
        if status != StatusCode::OK && status != StatusCode::BAD_REQUEST {
            return Err(AccountError::TokenRejected);
        }
        let headers = response.headers().clone();
        let body = bounded_body(response, 32 * 1024).await?;
        let mut result = HttpResponse::new(body.to_vec());
        *result.status_mut() = status;
        *result.headers_mut() = headers;
        Ok(result)
    }
}

async fn bounded_body(mut response: Response, limit: usize) -> AccountResult<Zeroizing<Vec<u8>>> {
    if response
        .content_length()
        .is_some_and(|len| len > limit as u64)
    {
        return Err(AccountError::ResponseTooLarge);
    }
    let mut body = Zeroizing::new(Vec::new());
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| AccountError::Transport)?
    {
        if chunk.len() > limit - body.len() {
            return Err(AccountError::ResponseTooLarge);
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}
