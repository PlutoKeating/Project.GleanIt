//! Registry-only client. No Hub, spine store, pack transport or root secret is accepted here.
mod append;
pub mod discovery;
mod object;
use crate::account::AccountMetadata;
use crate::{ControlPlaneConfig, LeaseWitnessBackend, LeaseWitnessRecord};
pub use append::AppendReceipt;
use gleanit_crypto::{
    DeviceIdentity, hex_encode,
    roster::{Checkpoint, RosterEntry, VerifiedRosterPrefix, verify_prefix},
};
use gleanit_types::{AgentId, DeviceId, GleanItError, Result};
use serde::{Deserialize, de::DeserializeOwned};
use std::{
    future::Future,
    pin::Pin,
    sync::{Arc, RwLock},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

fn denied(reason: &str) -> GleanItError {
    GleanItError::PermissionDenied {
        detail: reason.into(),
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
    /// Compare-and-swap the old root AND checkpoint before signing any lease request.
    fn advance(
        &self,
        sub: &[u8; 32],
        agent: AgentId,
        root: &[u8; 32],
        old: &Checkpoint,
        new: &Checkpoint,
    ) -> Result<()>;
}

type ExpiringRoster = (Instant, Arc<VerifiedRosterPrefix>);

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
    pub witness_epoch: u64,
    pub membership: LocalMembership,
}

/// A short-lived read-only view of a pinned, replayed roster. A lease grant alone
/// never authorizes payload, and a standby device need not acquire the writer lease.
#[derive(Clone, Default)]
pub struct VerifiedPeers(Arc<RwLock<Option<ExpiringRoster>>>);

impl VerifiedPeers {
    pub(crate) fn current(&self) -> Option<Arc<VerifiedRosterPrefix>> {
        let guard = self.0.read().ok()?;
        let (until, roster) = guard.as_ref()?;
        (Instant::now() < *until).then(|| Arc::clone(roster))
    }
    pub(crate) fn permits(
        &self,
        epoch: u64,
        device: DeviceId,
        signing: &[u8; 32],
        xwing_hash: &[u8; 32],
    ) -> bool {
        self.0.read().ok().is_some_and(|guard| {
            guard.as_ref().is_some_and(|(until, roster)| {
                Instant::now() < *until
                    && roster.epoch.get() == epoch
                    && roster.active.get(&device).is_some_and(|keys| {
                        &keys.ed25519_pubkey == signing
                            && keys.xwing_pubkey_blake3.as_bytes() == xwing_hash
                    })
            })
        })
    }
}

pub struct RegistryWitness {
    peers: VerifiedPeers,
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
    value: zeroize::Zeroizing<String>,
    expires_at: Option<SystemTime>,
}
#[derive(Deserialize)]
#[serde(remote = "Self", deny_unknown_fields)]
struct Page {
    height: u64,
    tip: String,
    witness_epoch: u64,
    entries: Vec<append::WireEntry>,
    freshness: String,
}
object::object_deserialize!(Page);
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Grant {
    witness_at: u64,
    device_id: DeviceId,
    tip: String,
    witness_epoch: u64,
    expires_at: u64,
    freshness: String,
}

async fn metadata<T: DeserializeOwned>(
    request: reqwest::RequestBuilder,
    limit: usize,
) -> Result<T> {
    let mut response = request.send().await.map_err(|_| unavailable())?;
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
            token,
            pins,
            None,
        )
    }

    /// Same Registry client with explicitly supplied DER trust anchors. Certificate
    /// identity verification remains enabled; no HTTP or invalid-certificate mode.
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
        token: String,
        pins: Arc<dyn RegistryPinStore>,
        custom_ca_der: Option<&[u8]>,
    ) -> Result<Self> {
        if token.is_empty()
            || !token.bytes().all(|b| b.is_ascii_graphic())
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
            .timeout(Duration::from_secs(5))
            .build()
            .map_err(|_| unavailable())?;
        Ok(Self {
            peers: VerifiedPeers::default(),
            snapshot: RwLock::new(None),
            refresh_lock: tokio::sync::Mutex::new(()),
            http,
            base: config.registry_agent_url(agent),
            config: config.clone(),
            token: RwLock::new(AccessToken {
                value: zeroize::Zeroizing::new(token),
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
        let result = self.update_access_inner(metadata, token);
        if result.is_err() {
            self.withdraw()?;
        }
        result
    }

    fn update_access_inner(&self, metadata: &AccountMetadata, token: &str) -> Result<()> {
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
            value: zeroize::Zeroizing::new(token.into()),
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
            self.withdraw()?;
            return Err(GleanItError::CredentialRejected {
                detail: "registry access expired".into(),
            });
        }
        Ok(token.value.clone())
    }

    fn withdraw(&self) -> Result<()> {
        *self.peers.0.write().map_err(|_| unavailable())? = None;
        // Keep the bounded public proof for exact retries after unknown outcomes.
        // It cannot republish peer authority; only refresh_roster can do that.
        Ok(())
    }

    async fn request<T: DeserializeOwned>(
        &self,
        request: reqwest::RequestBuilder,
        limit: usize,
    ) -> Result<T> {
        let result = metadata(request, limit).await;
        if let Err(ref error) = result
            && !matches!(error, GleanItError::PermissionDenied { detail } if detail == "registry conflict")
        {
            self.withdraw()?;
        }
        result
    }

    /// 公共 STUN 服务器清单：优先用 `gleanit-api` 下发的，取不到或下发的清单无效时用本次登录配置里的。
    /// 这个请求失败不影响注册表授权状态。
    pub async fn stun_servers(&self) -> Vec<String> {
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
        issued.as_ref().unwrap_or(config).stun_servers().to_vec()
    }

    /// Refresh independently of any lease. Retain the verified floor even when
    /// this device was removed, but publish ordinary peer authority only if active.
    pub async fn refresh_roster(&self) -> Result<RegistrySnapshot> {
        let _guard = self.refresh_lock.lock().await;
        let start = Instant::now();
        let result = self.read_members().await;
        let snapshot = match result {
            Ok(snapshot) => snapshot,
            Err(error) => {
                self.withdraw()?;
                return Err(error);
            }
        };
        let until = start + Duration::from_secs(20);
        *self.peers.0.write().map_err(|_| unavailable())? = (snapshot.membership
            == LocalMembership::Active)
            .then(|| (until, Arc::clone(&snapshot.verified)));
        *self.snapshot.write().map_err(|_| unavailable())? = Some((until, snapshot.clone()));
        Ok(snapshot)
    }

    async fn read_members(&self) -> Result<RegistrySnapshot> {
        let agent = self.agent;
        let device = self.device.device_id();
        let (root, old) = self.pins.load(&self.sub, agent)?;
        if root != self.local_root {
            return Err(denied("local root mismatch"));
        }
        let mut log = Vec::new();
        let mut target = None;
        let (checkpoint, witness) = loop {
            let page: Page = self
                .request(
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
                || page.witness_epoch > 9_007_199_254_740_991
                || target
                    .as_ref()
                    .is_some_and(|(t, w)| t != &head || *w != page.witness_epoch)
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
                break (head, page.witness_epoch);
            }
            target = Some((head, page.witness_epoch));
        };
        let verified = verify_prefix(&self.sub, agent, &root, &old, &log)?;
        if verified.checkpoint != checkpoint || verified.epoch.get() < self.local_epoch {
            return Err(denied(
                "registry head or epoch does not match verified history",
            ));
        }
        // Retain even a verified revocation of THIS device before denying its access.
        self.pins
            .advance(&self.sub, agent, &root, &old, &checkpoint)?;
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
            witness_epoch: witness,
            membership,
        })
    }

    async fn claim(
        &self,
        agent: AgentId,
        device: DeviceId,
        expected: Option<u64>,
        ttl: u64,
    ) -> Result<LeaseWitnessRecord> {
        if agent != self.agent || device != self.device.device_id() || !(1..=30000).contains(&ttl) {
            return Err(denied("invalid lease request"));
        }
        let snapshot = self.refresh_roster().await?;
        if snapshot.membership != LocalMembership::Active {
            return Err(denied("device not active"));
        }
        let witness = snapshot.witness_epoch;
        let checkpoint = &snapshot.verified.checkpoint;
        if expected.is_some_and(|e| e != witness) {
            return Err(denied("lease fence changed"));
        }
        let expires = now()?.checked_add(ttl).ok_or_else(unavailable)?;
        let msg = format!(
            "gleanit/lease/v1:{}:{agent}:{device}:{}:{witness}:{expires}",
            hex_encode(&self.sub),
            checkpoint.tip
        );
        let proof = hex_encode(&self.device.sign_bytes(msg.as_bytes())?);
        let before_request = Instant::now();
        let request = self
            .http
            .post(format!("{}/lease", self.base))
            .bearer_auth(self.access()?.as_str())
            .json(&serde_json::json!({
                "device_id": device, "tip": checkpoint.tip, "expected_witness": witness,
                "expires_at": expires, "signature": proof
            }));
        let grant: Grant = self.request(request, 4096).await?;
        let at = now()?;
        if grant.device_id != device
            || grant.tip != checkpoint.tip
            || grant.expires_at != expires
            || before_request.elapsed()
                >= Duration::from_millis(expires.saturating_sub(grant.witness_at).min(ttl))
            || at >= expires
            || Some(grant.witness_epoch) != witness.checked_add(1)
            || grant.freshness != "witness_local_only"
        {
            self.withdraw()?;
            return Err(denied("invalid lease receipt"));
        }
        Ok(LeaseWitnessRecord {
            agent_id: agent,
            holder_device_id: device.to_string(),
            witness_epoch: grant.witness_epoch,
            expires_at_ms: expires.try_into().map_err(|_| unavailable())?,
            updated_at_ms: grant.witness_at.try_into().map_err(|_| unavailable())?,
        })
    }
}
type WitnessFuture<'a> = Pin<Box<dyn Future<Output = Result<LeaseWitnessRecord>> + Send + 'a>>;
impl LeaseWitnessBackend for RegistryWitness {
    fn acquire_lease<'a>(
        &'a self,
        agent: AgentId,
        device: DeviceId,
        expected: u64,
        ttl: u64,
    ) -> WitnessFuture<'a> {
        Box::pin(self.claim(agent, device, (expected != 0).then_some(expected), ttl))
    }
    fn renew_lease<'a>(
        &'a self,
        agent: AgentId,
        device: DeviceId,
        witness: u64,
        ttl: u64,
    ) -> WitnessFuture<'a> {
        Box::pin(self.claim(agent, device, Some(witness), ttl))
    }
    fn release_lease<'a>(&'a self, _: AgentId, _: DeviceId, _: u64) -> WitnessFuture<'a> {
        Box::pin(async {
            Err(denied(
                "registry grants expire; no early release or Hub handoff",
            ))
        })
    }
}

#[cfg(test)]
mod tests {
    mod deployment;
    mod discovery_client;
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
        let id = dev.device_id();
        let pk = *dev.ed25519_public_key();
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
            // Two successful calls, then signed revocation and a stale (otherwise valid) prefix.
            for (i, height) in [1usize, 2, 3, 2].into_iter().enumerate() {
                let (socket, line, empty) = receive(&net).await?;
                assert!(line.starts_with(&format!("GET /api/agents/{agent}/roster?after=0 ")));
                assert!(empty.is_empty());
                let tip = &heads[height - 1].tip;
                send(socket,json!({"height":height,"tip":tip,"witness_epoch":i,"freshness":"global_latest_unknown","entries":&chain[..height]})).await?;
                if i < 2 {
                    let (socket, line, data) = receive(&net).await?;
                    assert!(line.starts_with(&format!("POST /api/agents/{agent}/lease ")));
                    let p: Value = serde_json::from_slice(&data).map_err(|_| unavailable())?;
                    assert_eq!(p.as_object().map(|o| o.len()), Some(5));
                    assert_eq!(p["device_id"], json!(id));
                    assert_eq!(p["tip"], json!(tip));
                    assert_eq!(p["expected_witness"], json!(i));
                    let expires = p["expires_at"].as_u64().ok_or_else(unavailable)?;
                    let msg = format!(
                        "gleanit/lease/v1:{}:{agent}:{id}:{tip}:{i}:{expires}",
                        hex_encode(&sub)
                    );
                    verify_ed25519_signature(
                        &pk,
                        msg.as_bytes(),
                        &hex_decode_fixed(
                            "proof",
                            p["signature"].as_str().ok_or_else(unavailable)?,
                        )?,
                    )?;
                    send(socket,json!({"device_id":id,"tip":tip,"witness_epoch":i+1,"witness_at":now()?,"expires_at":expires,"freshness":"witness_local_only"})).await?;
                }
            }
            Ok::<(), GleanItError>(())
        };
        let requests = async {
            assert_eq!(
                client
                    .acquire_lease(agent, id, 0, 20000)
                    .await?
                    .witness_epoch,
                1
            );
            assert_eq!(
                client.renew_lease(agent, id, 1, 20000).await?.witness_epoch,
                2
            );
            assert!(client.renew_lease(agent, id, 2, 20000).await.is_err());
            assert!(client.acquire_lease(agent, id, 0, 20000).await.is_err());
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
