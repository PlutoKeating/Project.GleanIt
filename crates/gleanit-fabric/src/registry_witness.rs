//! Registry-only client. No Hub, spine store, pack transport or root secret is accepted here.
mod append;
pub mod discovery;
mod object;
use crate::ControlPlaneConfig;
use crate::account::AccountMetadata;
pub use append::AppendReceipt;
use gleanit_crypto::{
    DeviceIdentity,
    roster::{Checkpoint, RosterEntry, VerifiedRosterPrefix, verify_prefix},
};
use gleanit_types::{AgentId, DeviceId, GleanItError, Result};
use serde::{Deserialize, de::DeserializeOwned};
use std::{
    sync::{
        Arc, RwLock,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

fn denied(reason: &str) -> GleanItError {
    GleanItError::PermissionDenied {
        detail: reason.into(),
    }
}
/// 没问成的那一类原因。只写哪一类，不带地址与内容。
fn unreachable_because(err: &reqwest::Error) -> GleanItError {
    let why = if err.is_timeout() {
        "timed out"
    } else if err.is_connect() {
        "could not connect"
    } else {
        "connection closed early"
    };
    GleanItError::StorageError {
        detail: format!("registry unavailable: {why}"),
    }
}
fn unavailable() -> GleanItError {
    GleanItError::StorageError {
        detail: "registry unavailable".into(),
    }
}
pub(crate) fn now() -> Result<u64> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|d| d.as_millis().try_into().ok())
        .ok_or_else(unavailable)
}

/// A local owner-confirmed external anchor, never initialized from an HTTP response.
pub trait RegistryPinStore: Send + Sync {
    fn load(&self, sub: &[u8; 32], agent: AgentId) -> Result<([u8; 32], Checkpoint)>;
    /// Compare-and-swap the old root AND checkpoint before trusting the new head.
    fn advance(
        &self,
        sub: &[u8; 32],
        agent: AgentId,
        root: &[u8; 32],
        old: &Checkpoint,
        new: &Checkpoint,
    ) -> Result<()>;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LocalMembership {
    Active,
    NotMember,
    Revoked,
}

/// Fully replayed public history, not permission to use payload or install keys.
#[derive(Clone)]
pub struct RegistrySnapshot {
    pub entries: Arc<[RosterEntry]>,
    pub verified: Arc<VerifiedRosterPrefix>,
    pub membership: LocalMembership,
}

/// 当前认可的设备名册。
///
/// 名册是根签名的只增链，注册表只负责送达。只有验证过的更新链能改变它：注册表连不上、
/// 拒绝请求或返回坏数据，都不影响已经验证过的名册，同一网段里的设备照常彼此认得。
#[derive(Clone, Default)]
pub struct VerifiedPeers(Arc<RwLock<Option<Arc<VerifiedRosterPrefix>>>>);

impl VerifiedPeers {
    pub(crate) fn current(&self) -> Option<Arc<VerifiedRosterPrefix>> {
        self.0.read().ok()?.clone()
    }
    pub(crate) fn permits(
        &self,
        device: DeviceId,
        signing: &[u8; 32],
        xwing_hash: &[u8; 32],
    ) -> bool {
        self.current().is_some_and(|roster| {
            roster.active.get(&device).is_some_and(|keys| {
                &keys.ed25519_pubkey == signing && keys.xwing_pubkey_blake3.as_bytes() == xwing_hash
            })
        })
    }
}

/// 一条连接歇多久就不再用。紧接着的几次请求仍走同一条。
const IDLE_KEPT: Duration = Duration::from_secs(2);

pub struct RegistryWitness {
    peers: VerifiedPeers,
    events: AtomicU64,
    /// 取到的 STUN 清单，和它用到什么时候。
    stun: tokio::sync::Mutex<Option<(Instant, Vec<String>)>>,
    /// 最近一次从注册表读到的完整链；追加成员变更前要求它足够新。
    snapshot: RwLock<Option<(Instant, RegistrySnapshot)>>,
    refresh_lock: tokio::sync::Mutex<()>,
    http: reqwest::Client,
    base: String,
    config: ControlPlaneConfig,
    token: RwLock<AccessToken>,
    sub: [u8; 32],
    agent: AgentId,
    device: DeviceIdentity,
    local_root: [u8; 32],
    local_epoch: u64,
    pins: Arc<dyn RegistryPinStore>,
}
struct AccessToken {
    value: Option<zeroize::Zeroizing<String>>,
    expires_at: Option<SystemTime>,
}
#[derive(Deserialize)]
#[serde(remote = "Self", deny_unknown_fields)]
struct Page {
    height: u64,
    tip: String,
    entries: Vec<append::WireEntry>,
    freshness: String,
}
object::object_deserialize!(Page);

async fn metadata<T: DeserializeOwned>(
    request: reqwest::RequestBuilder,
    limit: usize,
) -> Result<T> {
    let mut response = request
        .send()
        .await
        .map_err(|err| unreachable_because(&err))?;
    if response.status() == reqwest::StatusCode::UNAUTHORIZED {
        return Err(GleanItError::CredentialRejected {
            detail: "registry access rejected".into(),
        });
    }
    if response.status() == reqwest::StatusCode::CONFLICT {
        return Err(denied("registry conflict"));
    }
    if !response.status().is_success() {
        return Err(denied("registry did not authorize request"));
    }
    let mut data = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| unavailable())? {
        if chunk.len() > limit - data.len() {
            return Err(denied("registry response too large"));
        }
        data.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&data).map_err(|_| denied("invalid registry response"))
}

impl RegistryWitness {
    pub fn verified_peers(&self) -> VerifiedPeers {
        self.peers.clone()
    }
    /// Uses exactly the selected deployment; callers must bind token and pins to
    /// its authority digest before passing them here. No implicit origin fallback.
    #[expect(
        clippy::too_many_arguments,
        reason = "deployment selection is explicit; keep the existing trust inputs unchanged"
    )]
    pub fn new(
        config: &ControlPlaneConfig,
        sub: [u8; 32],
        agent: AgentId,
        device: DeviceIdentity,
        local_root: [u8; 32],
        local_epoch: u64,
        token: String,
        pins: Arc<dyn RegistryPinStore>,
    ) -> Result<Self> {
        Self::with_ca(
            config,
            sub,
            agent,
            device,
            local_root,
            local_epoch,
            Some(token),
            pins,
            None,
        )
    }

    /// Same Registry client with explicitly supplied DER trust anchors. Certificate
    /// identity verification remains enabled; no HTTP or invalid-certificate mode.
    /// Without a token only `restore_roster` works until `update_access` supplies one.
    #[expect(
        clippy::too_many_arguments,
        reason = "preserve existing explicit trust inputs"
    )]
    pub fn with_ca(
        config: &ControlPlaneConfig,
        sub: [u8; 32],
        agent: AgentId,
        device: DeviceIdentity,
        local_root: [u8; 32],
        local_epoch: u64,
        token: Option<String>,
        pins: Arc<dyn RegistryPinStore>,
        custom_ca_der: Option<&[u8]>,
    ) -> Result<Self> {
        if token
            .as_ref()
            .is_some_and(|t| t.is_empty() || !t.bytes().all(|b| b.is_ascii_graphic()))
            || pins.load(&sub, agent)?.0 != local_root
        {
            return Err(denied("confirmed registry root or access token missing"));
        }
        let mut roots = rustls::RootCertStore::empty();
        for cert in rustls_native_certs::load_native_certs().certs {
            roots.add(cert).map_err(|_| denied("invalid registry CA"))?;
        }
        if let Some(der) = custom_ca_der {
            roots
                .add(rustls_pki_types::CertificateDer::from(der.to_vec()))
                .map_err(|_| denied("invalid registry CA"))?;
        }
        let tls = rustls::ClientConfig::builder_with_provider(Arc::new(
            rustls::crypto::ring::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .map_err(|_| unavailable())?
        .with_root_certificates(roots)
        .with_no_client_auth();
        let http = reqwest::Client::builder()
            .tls_backend_preconfigured(tls)
            .https_only(!cfg!(test))
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .no_proxy()
            // 两次之间常隔几分钟，对面多半已经关了旧连接；歇过的不再用，免得正好撞上它关。
            .pool_idle_timeout(IDLE_KEPT)
            .timeout(Duration::from_secs(5))
            .build()
            .map_err(|_| unavailable())?;
        Ok(Self {
            peers: VerifiedPeers::default(),
            events: AtomicU64::new(0),
            stun: tokio::sync::Mutex::new(None),
            snapshot: RwLock::new(None),
            refresh_lock: tokio::sync::Mutex::new(()),
            http,
            base: config.registry_agent_url(agent),
            config: config.clone(),
            token: RwLock::new(AccessToken {
                value: token.map(zeroize::Zeroizing::new),
                expires_at: None,
            }),
            sub,
            agent,
            device,
            local_root,
            local_epoch,
            pins,
        })
    }

    /// Metadata must come from the authenticated account session, not JWT claims.
    /// Rotation cannot change this client's authority or owner. No IO or refresh.
    pub fn update_access(&self, metadata: &AccountMetadata, token: &str) -> Result<()> {
        if metadata.authority != self.config.authority_binding_digest()
            || metadata.issuer != self.config.issuer()
            || metadata.client_id != self.config.client_id()
            || metadata.subject_hash != self.sub
        {
            return Err(denied("registry credential binding mismatch"));
        }
        if ["gleanit.devices.read", "gleanit.devices.write"]
            .iter()
            .any(|scope| !metadata.granted_scopes.iter().any(|s| s == scope))
        {
            return Err(denied("registry scope missing"));
        }
        if token.is_empty()
            || !token.bytes().all(|b| b.is_ascii_graphic())
            || metadata
                .expires_at
                .is_some_and(|expiry| expiry <= SystemTime::now())
        {
            return Err(GleanItError::CredentialRejected {
                detail: "registry access expired or missing".into(),
            });
        }
        *self.token.write().map_err(|_| unavailable())? = AccessToken {
            value: Some(zeroize::Zeroizing::new(token.into())),
            expires_at: metadata.expires_at,
        };
        Ok(())
    }

    fn access(&self) -> Result<zeroize::Zeroizing<String>> {
        let token = self.token.read().map_err(|_| unavailable())?;
        if token
            .expires_at
            .is_some_and(|expiry| expiry <= SystemTime::now())
        {
            return Err(GleanItError::CredentialRejected {
                detail: "registry access expired".into(),
            });
        }
        token
            .value
            .clone()
            .ok_or_else(|| GleanItError::CredentialRejected {
                detail: "registry access missing".into(),
            })
    }

    /// 公共 STUN 服务器清单：优先用 `gleanit-api` 下发的，取不到或下发的清单无效时用本次登录配置里的。
    /// 这个请求失败不影响注册表授权状态。
    /// 取到的清单用一天。
    pub async fn stun_servers(&self) -> Vec<String> {
        let mut kept = self.stun.lock().await;
        if let Some((until, servers)) = kept.as_ref()
            && Instant::now() < *until
        {
            return servers.clone();
        }
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct List {
            servers: Vec<String>,
        }
        let config = &self.config;
        let url = format!("{}/api/stun", config.control_origin());
        let issued = metadata::<List>(self.http.get(url), 1024)
            .await
            .ok()
            .filter(|list| !list.servers.is_empty())
            .and_then(|list| {
                // 复用登录配置的校验：格式、去重与数量上限。
                ControlPlaneConfig::custom(
                    config.control_origin(),
                    config.issuer(),
                    config.client_id(),
                    &list.servers,
                )
                .ok()
            });
        // 没取到时先用登录配置里的，过一阵再取。
        let hours = if issued.is_some() { 24 } else { 1 };
        let servers = issued.as_ref().unwrap_or(config).stun_servers().to_vec();
        *kept = Some((
            Instant::now() + Duration::from_secs(hours * 3_600),
            servers.clone(),
        ));
        servers
    }

    /// 有事发生：换了网络、连接有变化、用户打开了界面。读名册与约对端都因此提前。
    pub fn nudge(&self) {
        self.events.fetch_add(1, Ordering::Relaxed);
    }
    pub fn events(&self) -> u64 {
        self.events.load(Ordering::Relaxed)
    }

    /// 从注册表读完整名册并公布。读取失败时，已公布的名册保持不变。
    pub async fn refresh_roster(&self) -> Result<RegistrySnapshot> {
        let _guard = self.refresh_lock.lock().await;
        let until = Instant::now() + Duration::from_secs(20);
        let snapshot = self.read_members().await?;
        self.publish(&snapshot)?;
        *self.snapshot.write().map_err(|_| unavailable())? = Some((until, snapshot.clone()));
        Ok(snapshot)
    }

    /// 公布本机存下的名册，不经过注册表。它要通过与在线读取相同的校验，且不能短于本机锚点。
    pub fn restore_roster(&self, entries: Vec<RosterEntry>) -> Result<RegistrySnapshot> {
        let snapshot = self.verify(entries)?;
        self.publish(&snapshot)?;
        Ok(snapshot)
    }

    /// 本机仍在名册里才认可其他设备。
    fn publish(&self, snapshot: &RegistrySnapshot) -> Result<()> {
        *self.peers.0.write().map_err(|_| unavailable())? = (snapshot.membership
            == LocalMembership::Active)
            .then(|| Arc::clone(&snapshot.verified));
        Ok(())
    }

    async fn read_members(&self) -> Result<RegistrySnapshot> {
        let old = self.pins.load(&self.sub, self.agent)?.1;
        let mut log = Vec::new();
        let mut target = None;
        let checkpoint = loop {
            let page: Page = metadata(
                self.http
                    .get(format!("{}/roster?after={}", self.base, log.len()))
                    .bearer_auth(self.access()?.as_str()),
                256 * 1024,
            )
            .await?;
            let head = Checkpoint {
                height: page.height,
                tip: page.tip,
            };
            if page.freshness != "global_latest_unknown"
                || page.entries.is_empty()
                || page.entries.len() > 64
                || head.height > 4096
                || head.height < old.height
                || head.tip.len() != 64
                || target.as_ref().is_some_and(|t| t != &head)
                || page.entries.iter().any(|e| {
                    e.parent.len() != 64
                        || e.signature.len() != 128
                        || e.change.root_signature.len() != 64
                })
            {
                return Err(denied("incomplete or changing registry snapshot"));
            }
            log.extend(page.entries.into_iter().map(RosterEntry::from));
            if log.len() as u64 > head.height {
                return Err(denied("invalid registry page"));
            }
            if log.len() as u64 == head.height {
                break head;
            }
            target = Some(head);
        };
        let snapshot = self.verify(log)?;
        if snapshot.verified.checkpoint != checkpoint {
            return Err(denied("registry head does not match verified history"));
        }
        Ok(snapshot)
    }

    /// 从创世起重放整条链，核对根、本机锚点与本机的设备钥匙，并把锚点推进到链头。
    fn verify(&self, log: Vec<RosterEntry>) -> Result<RegistrySnapshot> {
        let agent = self.agent;
        let device = self.device.device_id();
        let (root, old) = self.pins.load(&self.sub, agent)?;
        if root != self.local_root {
            return Err(denied("local root mismatch"));
        }
        let verified = verify_prefix(&self.sub, agent, &root, &old, &log)?;
        if verified.epoch.get() < self.local_epoch {
            return Err(denied("registry epoch is behind this device"));
        }
        // Retain even a verified revocation of THIS device before denying its access.
        self.pins
            .advance(&self.sub, agent, &root, &old, &verified.checkpoint)?;
        let membership = if let Some(mine) = verified.active.get(&device) {
            if &mine.ed25519_pubkey != self.device.ed25519_public_key()
                || mine.xwing_pubkey_blake3.as_bytes()
                    != blake3::hash(self.device.xwing_public_key()).as_bytes()
            {
                return Err(denied("device keys mismatch"));
            }
            LocalMembership::Active
        } else if log.iter().any(|e| e.change.device_id == device) {
            LocalMembership::Revoked
        } else {
            LocalMembership::NotMember
        };
        Ok(RegistrySnapshot {
            entries: log.into(),
            verified: Arc::new(verified),
            membership,
        })
    }
}

#[cfg(test)]
mod tests {
    mod deployment;
    mod discovery_client;
    mod idle;
    mod refresh_append;
    mod shapes;
    mod tls;
    use super::*;
    use gleanit_crypto::{
        AccountRootKey, EpochKey, MemberOperation, hex_decode_fixed, verify_ed25519_signature,
    };
    use gleanit_types::Epoch;
    use serde_json::{Value, json};
    use std::sync::Mutex;
    use tokio::{
        io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
        net::{TcpListener, TcpStream},
    };

    struct Pins([u8; 32], Mutex<Checkpoint>);
    impl RegistryPinStore for Pins {
        fn load(&self, _: &[u8; 32], _: AgentId) -> Result<([u8; 32], Checkpoint)> {
            Ok((self.0, self.1.lock().map_err(|_| unavailable())?.clone()))
        }
        fn advance(
            &self,
            _: &[u8; 32],
            _: AgentId,
            root: &[u8; 32],
            old: &Checkpoint,
            new: &Checkpoint,
        ) -> Result<()> {
            let mut floor = self.1.lock().map_err(|_| unavailable())?;
            if root != &self.0 || *floor != *old {
                return Err(unavailable());
            }
            *floor = new.clone();
            Ok(())
        }
    }
    async fn receive(listener: &TcpListener) -> Result<(TcpStream, String, Vec<u8>)> {
        let (mut socket, _) = listener.accept().await.map_err(|_| unavailable())?;
        let mut input = BufReader::new(&mut socket);
        let mut line = String::new();
        input
            .read_line(&mut line)
            .await
            .map_err(|_| unavailable())?;
        let mut method = line.clone();
        let mut len = 0;
        loop {
            line.clear();
            if input
                .read_line(&mut line)
                .await
                .map_err(|_| unavailable())?
                == 0
            {
                return Err(unavailable());
            }
            if line == "\r\n" {
                break;
            }
            method.push_str(&line);
            if let Some((k, v)) = line.split_once(':')
                && k.eq_ignore_ascii_case("content-length")
            {
                len = v.trim().parse().map_err(|_| unavailable())?;
            }
        }
        let mut data = vec![0; len];
        input
            .read_exact(&mut data)
            .await
            .map_err(|_| unavailable())?;
        Ok((socket, method, data))
    }
    async fn send(mut socket: TcpStream, body: Value) -> Result<()> {
        let body = body.to_string();
        socket.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).as_bytes()).await.map_err(|_|unavailable())
    }

    #[tokio::test]
    async fn real_client_checks_prefix_before_signing_and_keeps_revocation() -> Result<()> {
        let agent = AgentId::new_v4();
        let dev = DeviceIdentity::generate(DeviceId::new_v4())?;
        let peer = DeviceIdentity::generate(DeviceId::new_v4())?;
        let root = AccountRootKey::generate()?;
        let vk = root.verifying_key_bytes()?;
        let sub = [3; 32];
        let pins = Arc::new(Pins(vk, Mutex::new(Checkpoint::default())));
        let mut chain = Vec::new();
        let genesis = Checkpoint::default();
        let mut head = genesis.clone();
        let mut heads = Vec::new();
        let first_key = EpochKey::generate()?;
        let next_key = EpochKey::generate()?;
        for (member, op, epoch) in [
            (&dev, MemberOperation::AddDevice, 1),
            (&peer, MemberOperation::AddDevice, 1),
            (&dev, MemberOperation::RevokeDevice, 2),
        ] {
            let change =
                root.sign_membership_change(agent, Epoch::new(epoch), op, &member.public_record())?;
            let (writer, key) = if epoch == 1 {
                (&dev, &first_key)
            } else {
                (&peer, &next_key)
            };
            chain.push(RosterEntry::sign(&root, writer, key, &sub, &head, change)?);
            head = verify_prefix(&sub, agent, &vk, &head, &chain)?.checkpoint;
            heads.push(head.clone());
        }
        let mut client = RegistryWitness::new(
            &ControlPlaneConfig::official(),
            sub,
            agent,
            dev,
            vk,
            1,
            "synthetic-token".into(),
            pins.clone(),
        )?;
        let net = TcpListener::bind("127.0.0.1:0")
            .await
            .map_err(|_| unavailable())?;
        client.base = format!(
            "http://{}/api/agents/{agent}",
            net.local_addr().map_err(|_| unavailable())?
        );
        let server = async {
            // Two growing prefixes, then signed revocation and a stale (otherwise valid) prefix.
            for height in [1usize, 2, 3, 2] {
                let (socket, line, empty) = receive(&net).await?;
                assert!(line.starts_with(&format!("GET /api/agents/{agent}/roster?after=0 ")));
                assert!(empty.is_empty());
                let tip = &heads[height - 1].tip;
                send(socket,json!({"height":height,"tip":tip,"freshness":"global_latest_unknown","entries":&chain[..height]})).await?;
            }
            Ok::<(), GleanItError>(())
        };
        let requests = async {
            assert_eq!(
                client.refresh_roster().await?.membership,
                LocalMembership::Active
            );
            assert_eq!(
                client.refresh_roster().await?.membership,
                LocalMembership::Active
            );
            assert_eq!(
                client.refresh_roster().await?.membership,
                LocalMembership::Revoked
            );
            assert!(client.refresh_roster().await.is_err());
            assert_eq!(pins.load(&sub, agent)?.1, head);
            Ok::<(), GleanItError>(())
        };
        tokio::time::timeout(Duration::from_secs(10), async {
            tokio::try_join!(server, requests)
        })
        .await
        .map_err(|_| unavailable())??;
        Ok(())
    }
}
