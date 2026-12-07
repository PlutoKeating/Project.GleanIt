//! One deployment contract for official and self-hosted Registry clients.
use gleanit_types::{AgentId, GleanItError, Result};
use reqwest::Url;
use sha2::{Digest, Sha256};

/// Validated public deployment metadata; never contains credentials or device roles.
///
/// Callers must bind stored tokens and root pins to `authority_binding_digest()`
/// before giving them to a Registry client. This type does not migrate or load them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ControlPlaneConfig {
    control_origin: String,
    issuer: String,
    client_id: String,
    bootstrap_url: String,
    qad_url: String,
    qad_port: u16,
}

fn invalid(field: &str) -> GleanItError {
    GleanItError::PermissionDenied {
        detail: format!("invalid control plane {field}"),
    }
}

/// Accept canonical HTTPS URLs, also allowing the omitted slash at an origin.
/// Reject parser repairs (whitespace, backslashes, dot segments, empty userinfo)
/// rather than silently changing an identity or accepting a non-origin path.
fn https_url(raw: &str, field: &str) -> Result<Url> {
    let url = Url::parse(raw).map_err(|_| invalid(field))?;
    if url.scheme() != "https"
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || url.port() == Some(0)
        || (url.as_str() != raw && url.origin().ascii_serialization() != raw)
    {
        return Err(invalid(field));
    }
    Ok(url)
}

impl ControlPlaneConfig {
    pub fn official() -> Self {
        Self {
            control_origin: "https://gleanit.plutokeating.beer".into(),
            issuer: "https://id.causally.xyz/".into(),
            client_id: "gleanit-runtime".into(),
            bootstrap_url: "https://gleanit-hub.plutokeating.beer".into(),
            qad_url: "https://gleanit-qad.plutokeating.beer".into(),
            qad_port: 7842,
        }
    }

    /// No missing/invalid field falls back to the official deployment.
    /// The issuer is kept byte-for-byte for exact OIDC issuer comparison.
    /// Bootstrap accepts an HTTPS relay URL, including an explicit path/port.
    /// QAD initially uses that URL's origin (without the relay path). Deployments
    /// with a separate UDP host must explicitly set it with `with_qad_url`.
    pub fn custom(
        control_origin: &str,
        issuer: &str,
        client_id: &str,
        bootstrap_url: &str,
        qad_port: u16,
    ) -> Result<Self> {
        let origin = https_url(control_origin, "origin")?;
        if origin.path() != "/" {
            return Err(invalid("origin"));
        }
        https_url(issuer, "issuer")?;
        let bootstrap = https_url(bootstrap_url, "bootstrap URL")?;
        if client_id.trim().is_empty()
            || client_id.trim() != client_id
            || client_id.chars().any(char::is_control)
        {
            return Err(invalid("client ID"));
        }
        if qad_port == 0 {
            return Err(invalid("QAD port"));
        }
        Ok(Self {
            control_origin: origin.origin().ascii_serialization(),
            issuer: issuer.into(),
            client_id: client_id.into(),
            bootstrap_url: bootstrap_url.into(),
            qad_url: bootstrap.origin().ascii_serialization(),
            qad_port,
        })
    }

    pub fn control_origin(&self) -> &str {
        &self.control_origin
    }

    pub fn issuer(&self) -> &str {
        &self.issuer
    }

    pub fn client_id(&self) -> &str {
        &self.client_id
    }

    /// HTTPS relay/bootstrap entry; it may be served through an HTTP tunnel.
    pub fn bootstrap_url(&self) -> &str {
        &self.bootstrap_url
    }

    /// HTTPS origin naming the QAD TLS identity and direct UDP discovery host.
    /// QAD uses `qad_port`, independently of the bootstrap relay/tunnel entry.
    pub fn qad_url(&self) -> &str {
        &self.qad_url
    }

    /// Explicitly select a QAD origin. Invalid input errors without fallback;
    /// this does not change the relay URL, UDP port or account authority binding.
    pub fn with_qad_url(mut self, qad_url: &str) -> Result<Self> {
        let origin = https_url(qad_url, "QAD URL")?;
        if origin.path() != "/" {
            return Err(invalid("QAD URL"));
        }
        self.qad_url = origin.origin().ascii_serialization();
        Ok(self)
    }

    pub fn qad_port(&self) -> u16 {
        self.qad_port
    }

    pub fn registry_agent_url(&self, agent: AgentId) -> String {
        format!("{}/api/agents/{agent}", self.control_origin)
    }

    /// Credential/pin namespace, not proof of authentication.
    ///
    /// SHA-256 of `b"gleanit/control-plane/authority/v1\0"` followed by origin,
    /// exact issuer and client ID, in that order. Each UTF-8 string is prefixed
    /// with its byte length as an unsigned 64-bit big-endian integer. Bootstrap
    /// and QAD are deliberately excluded: they do not issue account authority.
    pub fn authority_binding_digest(&self) -> [u8; 32] {
        let mut hash = Sha256::new();
        hash.update(b"gleanit/control-plane/authority/v1\0");
        for field in [&self.control_origin, &self.issuer, &self.client_id] {
            hash.update((field.len() as u64).to_be_bytes());
            hash.update(field.as_bytes());
        }
        hash.finalize().into()
    }
}
