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
    stun_servers: Vec<String>,
}

/// 内置的公共 STUN 服务器，按探测顺序排列。第一项之外是国内可达的备选，没有可用性承诺；
/// `gleanit-api` 下发的清单优先于它。
const OFFICIAL_STUN_SERVERS: [&str; 3] = [
    "stun.cloudflare.com:3478",
    "stun.miwifi.com:3478",
    "stun.chat.bilibili.com:3478",
];
const MAX_STUN_SERVERS: usize = 8;

/// `主机:端口`：主机是域名或 IPv4 字面量，端口非零。不接受用户信息、路径或空白。
fn stun_server(raw: &str) -> Result<String> {
    let (host, port) = raw.rsplit_once(':').ok_or_else(|| invalid("STUN server"))?;
    if host.is_empty()
        || host.len() > 253
        || !host
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-')
        || host.starts_with(['.', '-'])
        || host.ends_with(['.', '-'])
        || port.parse::<u16>().ok().is_none_or(|p| p == 0)
        || port.starts_with('0')
    {
        return Err(invalid("STUN server"));
    }
    Ok(raw.to_ascii_lowercase())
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
            stun_servers: OFFICIAL_STUN_SERVERS.map(String::from).to_vec(),
        }
    }

    /// 任何字段缺失或无效都报错，不回退到官方部署。
    /// issuer 逐字节保留，用于 OIDC issuer 的精确比较。
    /// `stun_servers` 是 `主机:端口` 清单，可以为空（只在局域网或虚拟网内直连的部署）。
    pub fn custom(
        control_origin: &str,
        issuer: &str,
        client_id: &str,
        stun_servers: &[String],
    ) -> Result<Self> {
        let origin = https_url(control_origin, "origin")?;
        if origin.path() != "/" {
            return Err(invalid("origin"));
        }
        https_url(issuer, "issuer")?;
        if client_id.trim().is_empty()
            || client_id.trim() != client_id
            || client_id.chars().any(char::is_control)
        {
            return Err(invalid("client ID"));
        }
        if stun_servers.len() > MAX_STUN_SERVERS {
            return Err(invalid("STUN server"));
        }
        let mut servers = Vec::new();
        for raw in stun_servers {
            let server = stun_server(raw)?;
            if servers.contains(&server) {
                return Err(invalid("STUN server"));
            }
            servers.push(server);
        }
        Ok(Self {
            control_origin: origin.origin().ascii_serialization(),
            issuer: issuer.into(),
            client_id: client_id.into(),
            stun_servers: servers,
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

    /// 公共 STUN 服务器清单，按探测顺序排列。
    pub fn stun_servers(&self) -> &[String] {
        &self.stun_servers
    }

    pub fn registry_agent_url(&self, agent: AgentId) -> String {
        format!("{}/api/agents/{agent}", self.control_origin)
    }

    /// Credential/pin namespace, not proof of authentication.
    ///
    /// SHA-256 of `b"gleanit/control-plane/authority/v1\0"` followed by origin,
    /// exact issuer and client ID, in that order. Each UTF-8 string is prefixed
    /// with its byte length as an unsigned 64-bit big-endian integer. STUN servers
    /// are deliberately excluded: they do not issue account authority.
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
