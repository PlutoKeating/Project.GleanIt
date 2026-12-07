use super::*;
use reqwest::Url;
use std::sync::Arc;
use tokio_websockets::{ClientBuilder, Connector, Limits, MaybeTlsStream, WebSocketStream};
pub(super) type Socket = WebSocketStream<MaybeTlsStream<tokio::net::TcpStream>>;

/// Explicit trusted endpoints and extra CA roots. No insecure TLS mode; WS discovery
/// must match one of the exact configured origins, never an arbitrary returned URL.
pub struct TransportConfig {
    api: Url,
    websocket_origins: Vec<Url>,
    extra_ca: Vec<Vec<u8>>,
}
impl fmt::Debug for TransportConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("TransportConfig([redacted])")
    }
}
fn origin(input: &str, scheme: &str) -> Result<Url> {
    let u = Url::parse(input).map_err(|_| Error::Configuration)?;
    if u.scheme() != scheme
        || u.host_str().is_none()
        || !u.username().is_empty()
        || u.password().is_some()
        || u.query().is_some()
        || u.fragment().is_some()
        || u.path() != "/"
    {
        return Err(Error::Configuration);
    }
    Ok(u)
}
impl TransportConfig {
    pub fn new(
        api_origin: &str,
        websocket_origins: &[&str],
        extra_ca_der: Vec<Vec<u8>>,
    ) -> Result<Self> {
        Ok(Self {
            api: origin(api_origin, "https")?,
            websocket_origins: websocket_origins
                .iter()
                .map(|s| origin(s, "wss"))
                .collect::<Result<_>>()?,
            extra_ca: extra_ca_der,
        })
    }
}
pub(super) struct Transport {
    config: TransportConfig,
    client: reqwest::Client,
    tls: Connector,
}
impl Transport {
    pub fn new(config: TransportConfig) -> Result<Self> {
        let mut roots = rustls::RootCertStore::empty();
        for cert in rustls_native_certs::load_native_certs().certs {
            roots.add(cert).map_err(|_| Error::Configuration)?;
        }
        for cert in &config.extra_ca {
            roots
                .add(rustls_pki_types::CertificateDer::from(cert.clone()))
                .map_err(|_| Error::Configuration)?;
        }
        let tls = rustls::ClientConfig::builder_with_provider(Arc::new(
            rustls::crypto::ring::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .map_err(|_| Error::Configuration)?
        .with_root_certificates(roots)
        .with_no_client_auth();
        let client = reqwest::Client::builder()
            .tls_backend_preconfigured(tls.clone())
            .https_only(true)
            .redirect(reqwest::redirect::Policy::none())
            .no_proxy()
            .timeout(IO_TIMEOUT)
            .pool_max_idle_per_host(0)
            .build()
            .map_err(|_| Error::Configuration)?;
        Ok(Self {
            config,
            client,
            tls: Connector::Rustls(Arc::new(tls).into()),
        })
    }
    pub async fn post(&self, path: &str, data: &serde_json::Value) -> Result<serde_json::Value> {
        let url = self
            .config
            .api
            .join(path)
            .map_err(|_| Error::Configuration)?;
        let mut response = self
            .client
            .post(url)
            .json(data)
            .send()
            .await
            .map_err(|_| Error::Transport)?;
        let status = response.status().as_u16();
        if status == 409 {
            return Err(Error::PollConflict);
        }
        if status != 200 {
            return Err(Error::Rejected(status));
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|_| Error::Transport)? {
            if bytes.len() + chunk.len() > MAX_WIRE {
                return Err(Error::Limit);
            }
            bytes.extend_from_slice(&chunk);
        }
        json(&bytes)
    }
    pub fn websocket_url(&self, value: &str) -> Result<Url> {
        if value.len() > 8192 {
            return Err(Error::Limit);
        }
        let u = Url::parse(value).map_err(|_| Error::Protocol)?;
        if u.scheme() != "wss"
            || !u.username().is_empty()
            || u.password().is_some()
            || u.fragment().is_some()
            || !self.config.websocket_origins.iter().any(|o| {
                o.host_str() == u.host_str()
                    && o.port_or_known_default() == u.port_or_known_default()
            })
        {
            return Err(Error::Configuration);
        }
        Ok(u)
    }
    pub async fn connect(&self, url: &Url) -> Result<Socket> {
        let builder = ClientBuilder::new()
            .uri(url.as_str())
            .map_err(|_| Error::Protocol)?
            .connector(&self.tls)
            .limits(Limits::default().max_payload_len(Some(MAX_WIRE)));
        let (socket, _) = tokio::time::timeout(IO_TIMEOUT, builder.connect())
            .await
            .map_err(|_| Error::Transport)?
            .map_err(|_| Error::Transport)?;
        Ok(socket)
    }
}
