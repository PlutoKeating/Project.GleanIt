#![forbid(unsafe_code)]
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::todo)]

//! `FabricNode`：设备间数据端点。按签名名册授权对端设备，在已确认身份的直连上承载
//! 数据 RPC、加密包取回、配对密钥、入站与群协议。

use std::collections::{BTreeMap, BTreeSet};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::str::FromStr;
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use crate::net::{
    Connection, Endpoint, EndpointAddr, EndpointId, Permit, Sign, WeakConnectionHandle,
};
use crate::transport::stun;
use gleanit_crypto::{DeviceIdentity, EpochKeyRing, SealedPackfile, hex_encode};
use gleanit_types::{AgentId, DeviceId, GleanItError, Result};
use rustls::client::WebPkiServerVerifier;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{CryptoProvider, verify_tls12_signature, verify_tls13_signature};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use serde::{Deserialize, Serialize};

use crate::worker_pool::{
    NodeCapabilityAnnouncement, NodeCapabilitySpec, RemoteWorkerTaskResult, RemoteWorkerTaskSpec,
};

/// 数据 RPC 的协议标识。
pub const FABRIC_ALPN: &[u8] = b"/gleanit/fabric/data/3";
#[path = "pack_store.rs"]
mod pack_store;
#[path = "rendezvous.rs"]
mod rendezvous;
use pack_store::{ObjectPlane, Wire};

const MAX_FABRIC_RPC_BYTES: usize = 32 * 1024 * 1024;

// Local test diagnostics only: no protocol fields or error Display values enter this registry.
type SyncStageSample = (&'static str, &'static str, [usize; 4]);
static SYNC_STAGES: Mutex<BTreeMap<u64, SyncStageSample>> = Mutex::new(BTreeMap::new());
static SYNC_SEQUENCE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Opt-in, in-memory stage sampling for the direct-sync acceptance test.
#[doc(hidden)]
pub struct SyncDiagnostic {
    id: Option<u64>,
    unfinished: &'static str,
}

impl SyncDiagnostic {
    pub fn enabled() -> bool {
        cfg!(debug_assertions)
            && std::env::var("GLEANIT_SYNC_DIAGNOSTIC").as_deref() == Ok("stages")
    }

    pub fn new(operation: &'static str, unfinished: &'static str) -> Self {
        let id = Self::enabled()
            .then(|| SYNC_SEQUENCE.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1);
        if let Some(id) = id
            && let Ok(mut stages) = SYNC_STAGES.lock()
        {
            stages.insert(id, (operation, "ENTER", [0; 4]));
            eprintln!("sync-stage id={id} op={operation} stage=ENTER");
        }
        Self { id, unfinished }
    }

    pub fn stage(&self, stage: &'static str) {
        if let Some(id) = self.id
            && let Ok(mut stages) = SYNC_STAGES.lock()
            && let Some((op, current, _)) = stages.get_mut(&id)
        {
            *current = stage;
            eprintln!("sync-stage id={id} op={op} stage={stage}");
        }
    }

    // Tick counts: targets, entered, completed (including errors), cancelled.
    pub fn counts(&self, counts: [usize; 4]) {
        if let Some(id) = self.id
            && let Ok(mut stages) = SYNC_STAGES.lock()
            && let Some((_, _, current)) = stages.get_mut(&id)
        {
            *current = counts;
            eprintln!(
                "sync-tick id={id} targets={} entered={} completed={} cancelled={}",
                counts[0], counts[1], counts[2], counts[3]
            );
        }
    }

    pub fn finish<T>(&mut self, result: &Result<T>) {
        self.end(match result {
            Ok(_) => "OK",
            Err(error) => error.code().as_str(),
        });
    }

    pub fn end(&mut self, outcome: &'static str) {
        if let Some(id) = self.id.take()
            && let Ok(mut stages) = SYNC_STAGES.lock()
            && let Some((op, stage, counts)) = stages.remove(&id)
        {
            eprintln!(
                "sync-end id={id} op={op} stage={stage} outcome={outcome} targets={} entered={} completed={} cancelled={}",
                counts[0], counts[1], counts[2], counts[3]
            );
        }
    }

    pub fn snapshot() {
        if Self::enabled()
            && let Ok(stages) = SYNC_STAGES.lock()
        {
            eprintln!("sync-deadline inflight={}", stages.len());
            for (id, (op, stage, counts)) in stages.iter() {
                eprintln!(
                    "sync-inflight id={id} op={op} stage={stage} targets={} entered={} completed={} cancelled={}",
                    counts[0], counts[1], counts[2], counts[3]
                );
            }
        }
    }
}

impl Drop for SyncDiagnostic {
    fn drop(&mut self) {
        self.end(self.unfinished);
    }
}

#[derive(Debug)]
struct PinnedOrCaCertVerifier {
    webpki: Option<Arc<WebPkiServerVerifier>>,
    pinned_der: Vec<Vec<u8>>,
    provider: Arc<CryptoProvider>,
}

impl ServerCertVerifier for PinnedOrCaCertVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        server_name: &ServerName<'_>,
        ocsp_response: &[u8],
        now: UnixTime,
    ) -> std::result::Result<ServerCertVerified, rustls::Error> {
        if let Some(verifier) = &self.webpki
            && let Ok(ok) = verifier.verify_server_cert(
                end_entity,
                intermediates,
                server_name,
                ocsp_response,
                now,
            )
        {
            return Ok(ok);
        }
        if self
            .pinned_der
            .iter()
            .any(|p| p.as_slice() == end_entity.as_ref())
        {
            return Ok(ServerCertVerified::assertion());
        }
        Err(rustls::Error::General(String::from(
            "untrusted server certificate (neither CA-verified nor pinned)",
        )))
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> std::result::Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls12_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> std::result::Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls13_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
        self.provider
            .signature_verification_algorithms
            .supported_schemes()
    }
}

/// 产品与账号服务 HTTPS 客户端的 TLS 配置。
///
/// 未给自定义证书时信任内置的公共根与操作系统的根；给了自定义证书时只信任它们
/// （作为根签发的链，或与对端证书逐字节相同）。
pub(crate) fn build_rustls_client_config(
    custom_ca_certs_der: &[Vec<u8>],
) -> Result<rustls::ClientConfig> {
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let builder = rustls::ClientConfig::builder_with_provider(Arc::clone(&provider))
        .with_safe_default_protocol_versions()
        .map_err(|e| GleanItError::StorageError {
            detail: format!("构造 TLS ClientConfig 失败: {e}"),
        })?;
    if custom_ca_certs_der.is_empty() {
        let mut store = rustls::RootCertStore::empty();
        store.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
        for cert in rustls_native_certs::load_native_certs().certs {
            let _ = store.add(cert);
        }
        return Ok(builder.with_root_certificates(store).with_no_client_auth());
    }
    let mut store = rustls::RootCertStore::empty();
    for der in custom_ca_certs_der {
        let _ = store.add(CertificateDer::from(der.clone()));
    }
    let webpki = if store.is_empty() {
        None
    } else {
        WebPkiServerVerifier::builder_with_provider(Arc::new(store), Arc::clone(&provider))
            .build()
            .ok()
    };
    Ok(builder
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(PinnedOrCaCertVerifier {
            webpki,
            pinned_der: custom_ca_certs_der.to_vec(),
            provider,
        }))
        .with_no_client_auth())
}

/// `FabricNode` 启动配置。
#[derive(Clone)]
pub struct FabricNodeConfig {
    pub agent_id: AgentId,
    pub device: DeviceIdentity,
    pub epoch_ring: EpochKeyRing,
    /// 数据端口的绑定地址。未给出或 IP 未指定时，取本机默认出口的 IPv4 地址。
    pub bind_ipv4: Option<SocketAddr>,
    pub enable_mdns: bool,
    pub discover_overlay_interfaces: bool,
    pub local_capabilities: Option<NodeCapabilitySpec>,
}

/// 对等节点当前的传输路径。设备间只有直连，没有中继路径。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PeerPathKind {
    DirectIp { addr: SocketAddr, rtt_ms: u64 },
    Disconnected,
}

/// 对等节点综合状态快照（供 `glit nodes` 与调度器查询）。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PeerStatusSnapshot {
    pub device_id: DeviceId,
    pub endpoint_id_hex: String,
    pub authorized: bool,
    pub path: PeerPathKind,
    pub capabilities: Option<NodeCapabilityAnnouncement>,
}

/// 数据端口经公共 STUN 探测到的外侧地址与 NAT 映射判定。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReflexiveSnapshot {
    pub nat: crate::registry_witness::discovery::Nat,
    pub mapped: Vec<SocketAddr>,
    pub port_step: Option<i32>,
}

/// 跨节点 RPC 请求帧。
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum FabricRpcRequest {
    Ping {
        agent_id: AgentId,
        sender_device_id: DeviceId,
    },
    PushPackfiles {
        agent_id: AgentId,
        sender_device_id: DeviceId,
        packs: Vec<SealedPackfile>,
    },
    PullPackfiles {
        agent_id: AgentId,
        sender_device_id: DeviceId,
        known_heads: Vec<(DeviceId, u64)>,
    },
    VoluntaryLeaseHandoff {
        agent_id: AgentId,
        from_device_id: DeviceId,
        released_epoch: u64,
        latest_packs: Vec<SealedPackfile>,
    },
    AnnounceCapabilities {
        announcement: NodeCapabilityAnnouncement,
    },
    ExecuteRemoteWorkerTask {
        agent_id: AgentId,
        requester_device_id: DeviceId,
        witness_epoch: u64,
        task: RemoteWorkerTaskSpec,
    },
}

/// 跨节点 RPC 响应帧。
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum FabricRpcResponse {
    Pong {
        responder_device_id: DeviceId,
        capability: Option<NodeCapabilityAnnouncement>,
    },
    PackfilesAck {
        ingested_events: usize,
    },
    PackfilesBatch {
        packs: Vec<SealedPackfile>,
    },
    HistoryPage {
        packs: Vec<SealedPackfile>,
        seen_sender_seq: u64,
    },
    LeaseHandoffAccepted {
        new_holder_device_id: DeviceId,
        new_witness_epoch: u64,
    },
    CapabilityAck,
    RemoteWorkerTaskCompleted {
        result: Box<RemoteWorkerTaskResult>,
    },
    Error {
        code: String,
        detail: String,
    },
}

/// 应用层挂载在 `FabricNode` 上的入站 RPC 处理器。
pub trait FabricRpcHandler: Send + Sync + 'static {
    fn history_page(
        &self,
        _sender: DeviceId,
        _heads: Vec<(DeviceId, u64)>,
    ) -> Result<(Vec<SealedPackfile>, u64)> {
        Err(waiting_direct())
    }
    /// Origin-only signed hint. No forwarding or subscription interface.
    fn receive_notice(&self, _peer: DeviceId, _frame: &[u8; 72]) -> bool {
        false
    }
    fn handle_rpc(
        &self,
        authenticated_peer_device: DeviceId,
        req: FabricRpcRequest,
    ) -> FabricRpcResponse;
}

#[derive(Default)]
struct AuthorizedPeerDirectory {
    registry: Option<crate::registry_witness::VerifiedPeers>,
    xwing_hashes: BTreeMap<DeviceId, [u8; 32]>,
    epoch: u64,
    object_key: Option<gleanit_crypto::EpochKey>,
    pubkey_to_device: BTreeMap<[u8; 32], DeviceId>,
    device_to_pubkey: BTreeMap<DeviceId, [u8; 32]>,
    capabilities: BTreeMap<DeviceId, NodeCapabilityAnnouncement>,
}

impl AuthorizedPeerDirectory {
    fn authorized(&self, pk: &[u8; 32]) -> Option<DeviceId> {
        let dev = *self.pubkey_to_device.get(pk)?;
        if let Some(registry) = &self.registry
            && !registry.permits(self.epoch, dev, pk, self.xwing_hashes.get(&dev)?)
        {
            return None;
        }
        Some(dev)
    }
    fn from_ring(ring: &EpochKeyRing, local_device_id: DeviceId) -> Self {
        let mut dir = Self::default();
        dir.sync_from_ring(ring, local_device_id);
        dir
    }

    fn sync_from_ring(&mut self, ring: &EpochKeyRing, local_device_id: DeviceId) {
        self.epoch = ring.current_epoch().get();
        self.object_key = ring.current_epoch_key().cloned();
        self.pubkey_to_device.clear();
        self.xwing_hashes.clear();
        self.device_to_pubkey.clear();
        if !ring.active_devices().contains_key(&local_device_id) {
            self.capabilities.clear();
            return;
        }
        for (&dev_id, rec) in ring.active_devices() {
            if dev_id == local_device_id {
                continue;
            }
            self.pubkey_to_device.insert(rec.ed25519_pubkey, dev_id);
            self.xwing_hashes
                .insert(dev_id, *blake3::hash(&rec.xwing_pubkey).as_bytes());
            self.device_to_pubkey.insert(dev_id, rec.ed25519_pubkey);
        }
        self.capabilities
            .retain(|dev_id, _| self.device_to_pubkey.contains_key(dev_id));
    }
}

fn inspect_connection_best_path(conn: &Connection) -> PeerPathKind {
    if conn.close_reason().is_some() {
        return PeerPathKind::Disconnected;
    }
    PeerPathKind::DirectIp {
        addr: conn.remote_addr(),
        rtt_ms: 0,
    }
}

fn extract_sender_device_from_req(
    agent_id: AgentId,
    req: &FabricRpcRequest,
) -> Result<(AgentId, DeviceId)> {
    match req {
        FabricRpcRequest::Ping {
            agent_id: a,
            sender_device_id: d,
        }
        | FabricRpcRequest::PushPackfiles {
            agent_id: a,
            sender_device_id: d,
            ..
        }
        | FabricRpcRequest::PullPackfiles {
            agent_id: a,
            sender_device_id: d,
            ..
        } => Ok((*a, *d)),
        FabricRpcRequest::VoluntaryLeaseHandoff {
            agent_id: a,
            from_device_id: d,
            ..
        } => Ok((*a, *d)),
        FabricRpcRequest::AnnounceCapabilities { announcement } => {
            Ok((announcement.agent_id, announcement.device_id))
        }
        FabricRpcRequest::ExecuteRemoteWorkerTask {
            agent_id: a,
            requester_device_id: d,
            ..
        } => Ok((*a, *d)),
        #[allow(unreachable_patterns)]
        _ => Err(GleanItError::SerializationError {
            detail: format!("unknown RPC for {agent_id}"),
        }),
    }
}

fn waiting_direct() -> GleanItError {
    GleanItError::StorageError {
        detail: String::from("waiting_direct: 等待数据端点直连"),
    }
}
/// 会话是否仍可承载数据：协议标识属于本节点，且会话未关闭。
/// 对等连接在会话建立前已直连并确认身份，这里不存在需要等待的路径升级。
pub(crate) fn require_direct(conn: &Connection) -> Result<()> {
    if (conn.alpn() == FABRIC_ALPN
        || conn.alpn() == pack_store::ALPN
        || conn.alpn() == crate::peer_keys::KEYS_ALPN
        || conn.alpn() == crate::ingress_peer::INGRESS_ALPN
        || conn.alpn() == crate::group_peer::GROUP_ALPN)
        && conn.close_reason().is_none()
    {
        Ok(())
    } else {
        Err(waiting_direct())
    }
}

/// 本机默认出口的 IPv4 地址。只做路由查询，不发任何报文；查不到时用回环地址。
fn default_local_ipv4() -> Ipv4Addr {
    std::net::UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0))
        .and_then(|sock| {
            sock.connect(SocketAddr::from((Ipv4Addr::new(192, 0, 2, 1), 9)))?;
            sock.local_addr()
        })
        .ok()
        .and_then(|addr| match addr.ip() {
            IpAddr::V4(ip) if !ip.is_unspecified() => Some(ip),
            _ => None,
        })
        .unwrap_or(Ipv4Addr::LOCALHOST)
}

type NodeCloseFuture = std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>>;

#[derive(Default)]
struct NodeShutdown {
    pending: Option<NodeCloseFuture>,
    finished: bool,
}

/// 设备间数据端点。克隆共享同一节点。
#[derive(Clone)]
pub struct FabricNode {
    agent_id: AgentId,
    root_verifying_key: [u8; 32],
    device_id: DeviceId,
    endpoint: Endpoint,
    keys: crate::peer_keys::KeyService,
    ingress: crate::ingress_peer::IngressService,
    group: crate::group_peer::GroupPeerService,
    objects: ObjectPlane,
    peers: Arc<RwLock<AuthorizedPeerDirectory>>,
    weak_conns: Arc<Mutex<BTreeMap<EndpointId, Vec<WeakConnectionHandle>>>>,
    pooled_conns: Arc<Mutex<BTreeMap<EndpointId, Connection>>>,
    reflexive: Arc<RwLock<Option<ReflexiveSnapshot>>>,
    /// 局域网发现；节点的最后一个克隆释放时停止。
    lan: Option<Arc<crate::lan::LanDiscovery>>,
    accept_task: Arc<Mutex<Option<tokio::task::JoinHandle<()>>>>,
    shutdown: Arc<tokio::sync::Mutex<NodeShutdown>>,
}

impl FabricNode {
    pub async fn bind(
        config: FabricNodeConfig,
        rpc_handler: Option<Arc<dyn FabricRpcHandler>>,
    ) -> Result<Self> {
        Self::bind_with_membership(config, rpc_handler, None).await
    }

    pub async fn bind_with_direct_objects(
        config: FabricNodeConfig,
        rpc_handler: Option<Arc<dyn FabricRpcHandler>>,
        enable_direct_objects: bool,
    ) -> Result<Self> {
        Self::bind_configured(config, rpc_handler, None, enable_direct_objects).await
    }

    pub async fn bind_with_membership(
        config: FabricNodeConfig,
        rpc_handler: Option<Arc<dyn FabricRpcHandler>>,
        registry: Option<crate::registry_witness::VerifiedPeers>,
    ) -> Result<Self> {
        Self::bind_configured(config, rpc_handler, registry, pack_store::enabled()).await
    }

    async fn bind_configured(
        config: FabricNodeConfig,
        rpc_handler: Option<Arc<dyn FabricRpcHandler>>,
        registry: Option<crate::registry_witness::VerifiedPeers>,
        enable_direct_objects: bool,
    ) -> Result<Self> {
        if config.epoch_ring.agent_id() != config.agent_id {
            return Err(GleanItError::IntegrityViolation {
                detail: String::from("FabricNodeConfig agent_id 与 EpochKeyRing 不一致"),
            });
        }
        let local_dev_id = config.device.device_id();
        let local_id = EndpointId::from_bytes(config.device.ed25519_public_key()).map_err(|e| {
            GleanItError::IntegrityViolation {
                detail: format!("设备公钥无效: {e}"),
            }
        })?;
        let keys = crate::peer_keys::KeyService::new(
            config.agent_id,
            config.device.clone(),
            registry.clone(),
        );
        let ingress = crate::ingress_peer::IngressService::new(
            config.agent_id,
            *config.epoch_ring.root_verifying_key(),
            &config.device,
            registry.clone(),
        );
        let group = crate::group_peer::GroupPeerService::new(local_dev_id);
        let mut directory = AuthorizedPeerDirectory::from_ring(&config.epoch_ring, local_dev_id);
        directory.registry = registry;
        let peers = Arc::new(RwLock::new(directory));
        let weak_conns: Arc<Mutex<BTreeMap<EndpointId, Vec<WeakConnectionHandle>>>> =
            Arc::new(Mutex::new(BTreeMap::new()));
        let objects_enabled = enable_direct_objects && cfg!(feature = "direct-objects");

        // 授权每次现查：数据与取包看签名名册，配对、入站、群各看自己的许可。
        // 对等连接本身只要任一协议认可该设备即可建立。
        let permit: Permit = {
            let (peers, keys, ingress, group) =
                (peers.clone(), keys.clone(), ingress.clone(), group.clone());
            Arc::new(move |pk, alpn| {
                let data = || {
                    peers
                        .read()
                        .map(|g| g.authorized(pk).is_some())
                        .unwrap_or(false)
                };
                match alpn.map(str::as_bytes) {
                    None => data() || keys.allowed(pk) || ingress.allowed(pk) || group.allowed(pk),
                    Some(a) if a == crate::ingress_peer::INGRESS_ALPN => ingress.allowed(pk),
                    Some(a) if a == crate::group_peer::GROUP_ALPN => group.allowed(pk),
                    Some(a) if a == crate::peer_keys::KEYS_ALPN => keys.allowed(pk),
                    Some(a) if a == FABRIC_ALPN => data(),
                    Some(a) if objects_enabled && a == pack_store::ALPN => data(),
                    Some(_) => false,
                }
            })
        };
        let sign: Sign = {
            let device = config.device.clone();
            Arc::new(move |message| {
                device
                    .sign_bytes(message)
                    .map_err(|e| std::io::Error::other(e.to_string()))
            })
        };
        let mut alpns: Vec<&[u8]> = vec![
            FABRIC_ALPN,
            crate::peer_keys::KEYS_ALPN,
            crate::ingress_peer::INGRESS_ALPN,
            crate::group_peer::GROUP_ALPN,
        ];
        if objects_enabled {
            alpns.push(pack_store::ALPN);
        }
        // 给出具体地址时只绑它。否则：`discover_overlay_interfaces` 为真时在每个本机地址上各绑一个
        // 套接字（局域网、虚拟网与默认出口都可直达），为假时只绑默认出口所在的地址。
        let unspecified = IpAddr::V4(Ipv4Addr::UNSPECIFIED);
        let bind_addr = match config.bind_ipv4 {
            Some(addr) if !addr.ip().is_unspecified() => addr,
            requested => {
                let port = requested.map_or(0, |addr| addr.port());
                let ip = if config.discover_overlay_interfaces {
                    unspecified
                } else {
                    IpAddr::V4(default_local_ipv4())
                };
                SocketAddr::new(ip, port)
            }
        };
        let lan_permit = permit.clone();
        let endpoint = Endpoint::bind(bind_addr, local_id, sign, &alpns, permit)
            .await
            .map_err(|e| GleanItError::StorageError {
                detail: format!("绑定 FabricNode UDP 地址失败 ({bind_addr}): {e}"),
            })?;

        // 局域网发现失败（没有可用网卡、多播被禁）不影响节点启动：其余拨号途径照常可用。
        let lan = config
            .enable_mdns
            .then(|| {
                crate::lan::LanDiscovery::start(
                    endpoint.clone(),
                    Arc::new(move |pk| lan_permit(pk, None)),
                )
                .ok()
            })
            .flatten()
            .map(Arc::new);

        let local_cap_ann = match &config.local_capabilities {
            Some(spec) => Some(NodeCapabilityAnnouncement::sign_new(
                config.agent_id,
                &config.device,
                spec,
                0,
                0,
            )?),
            None => None,
        };

        let ep_accept = endpoint.clone();
        let objects = ObjectPlane::new(
            endpoint.clone(),
            peers.clone(),
            config.agent_id,
            objects_enabled,
        );
        let accept_objects = objects.clone();
        let peers_accept = Arc::clone(&peers);
        let weak_accept = Arc::clone(&weak_conns);
        let agent_id = config.agent_id;
        let keys_accept = keys.clone();
        let ingress_accept = ingress.clone();
        let group_accept = group.clone();

        let accept_join = tokio::spawn(async move {
            while let Some(conn) = ep_accept.accept().await {
                let peers_conn = Arc::clone(&peers_accept);
                let weak_conn = Arc::clone(&weak_accept);
                let handler_conn = rpc_handler.clone();
                let objects = accept_objects.clone();
                let local_cap_clone = local_cap_ann.clone();
                let keys_conn = keys_accept.clone();
                let ingress_conn = ingress_accept.clone();
                let group_conn = group_accept.clone();

                tokio::spawn(async move {
                    let track = |conn: &Connection| {
                        weak_conn.lock().is_ok_and(|mut conns| {
                            let list = conns.entry(conn.remote_id()).or_default();
                            list.retain(|w| w.upgrade().is_some());
                            list.push(conn.weak_handle());
                            true
                        })
                    };
                    if conn.alpn() == crate::ingress_peer::INGRESS_ALPN {
                        if ingress_conn.track(&conn).is_ok() && track(&conn) {
                            ingress_conn.serve(conn).await;
                        } else {
                            conn.close(403u32.into(), b"ingress authorization unavailable");
                        }
                        return;
                    }
                    if conn.alpn() == crate::peer_keys::KEYS_ALPN {
                        if keys_conn.track(&conn).is_ok() && track(&conn) {
                            keys_conn.serve(conn).await;
                        } else {
                            conn.close(403u32.into(), b"key authorization unavailable");
                        }
                        return;
                    }
                    if conn.alpn() == crate::group_peer::GROUP_ALPN {
                        if group_conn.track(&conn).is_ok() && track(&conn) {
                            group_conn.serve(conn).await;
                        } else {
                            conn.close(403u32.into(), b"group authorization unavailable");
                        }
                        return;
                    }
                    let remote_id = conn.remote_id();
                    let auth_dev = peers_conn
                        .read()
                        .ok()
                        .and_then(|g| g.authorized(remote_id.as_bytes()));
                    let Some(peer_device_id) = auth_dev else {
                        conn.close(403u32.into(), b"unauthorized device");
                        return;
                    };
                    if !track(&conn) {
                        conn.close(403u32.into(), b"session tracking unavailable");
                        return;
                    }
                    if conn.alpn() == pack_store::ALPN {
                        objects.serve(conn).await;
                        return;
                    }

                    while let Ok((mut send, mut recv)) = conn.accept_bi().await {
                        if require_direct(&conn).is_err() {
                            conn.close(403u32.into(), b"waiting for DirectIp");
                            break;
                        }
                        // 每次收到新流前再次校验该设备未被动态吊销！
                        let still_active = peers_conn
                            .read()
                            .ok()
                            .and_then(|g| g.authorized(remote_id.as_bytes()))
                            == Some(peer_device_id);
                        if !still_active {
                            conn.close(403u32.into(), b"device revoked");
                            break;
                        }

                        let peers_stream = Arc::clone(&peers_conn);
                        let handler_stream = handler_conn.clone();
                        let cap_stream = local_cap_clone.clone();
                        let stream_conn = conn.clone();
                        let objects = objects.clone();

                        tokio::spawn(async move {
                            let mut diagnostic =
                                SyncDiagnostic::new("RPC_INBOUND", "EARLY_RETURN_OR_CANCELLED");
                            diagnostic.stage("RPC_READ");
                            let mut len_buf = [0u8; 4];
                            if recv.read_exact(&mut len_buf).await.is_err() {
                                return;
                            }
                            let frame_len = u32::from_be_bytes(len_buf) as usize;
                            if frame_len == 0 {
                                // A zero prefix reserves the entire rest of this stream for
                                // one fixed frame. Require FIN; never decode as a payload RPC.
                                let Ok(Ok(bytes)) = tokio::time::timeout(
                                    Duration::from_secs(2),
                                    recv.read_to_end(72),
                                )
                                .await
                                else {
                                    return;
                                };
                                let Ok(frame) = <[u8; 72]>::try_from(bytes) else {
                                    return;
                                };
                                if require_direct(&stream_conn).is_ok()
                                    && peers_stream
                                        .read()
                                        .ok()
                                        .and_then(|p| p.authorized(remote_id.as_bytes()))
                                        == Some(peer_device_id)
                                    && handler_stream
                                        .is_some_and(|h| h.receive_notice(peer_device_id, &frame))
                                {
                                    let _ = send.write_all(&[1]).await;
                                    let _ = send.finish();
                                }
                                return;
                            }
                            if frame_len > MAX_FABRIC_RPC_BYTES {
                                return;
                            }
                            let mut body = vec![0u8; frame_len];
                            if recv.read_exact(&mut body).await.is_err() {
                                return;
                            }
                            let Ok(wire) = serde_json::from_slice::<Wire<FabricRpcRequest>>(&body)
                            else {
                                return;
                            };
                            let page = wire.page;
                            if page && !matches!(&wire.rpc, FabricRpcRequest::PullPackfiles { .. })
                            {
                                return;
                            }
                            diagnostic.stage("OBJECT_DECODE");
                            let req = match objects.decode(&stream_conn, wire).await {
                                Ok(req) => req,
                                Err(error) => {
                                    diagnostic.end(error.code().as_str());
                                    return;
                                }
                            };

                            if require_direct(&stream_conn).is_err() {
                                return;
                            }
                            diagnostic.stage("HANDLER");
                            let resp = match extract_sender_device_from_req(agent_id, &req) {
                                Ok((req_agent, claimed_dev))
                                    if req_agent == agent_id && claimed_dev == peer_device_id =>
                                {
                                    if let FabricRpcRequest::AnnounceCapabilities {
                                        ref announcement,
                                    } = req
                                        && let Ok(mut pg) = peers_stream.write()
                                    {
                                        pg.capabilities
                                            .insert(peer_device_id, announcement.clone());
                                    }
                                    match (req, handler_stream) {
                                        (FabricRpcRequest::Ping { .. }, None) => {
                                            FabricRpcResponse::Pong {
                                                responder_device_id: local_dev_id,
                                                capability: cap_stream,
                                            }
                                        }
                                        (r, Some(h)) => {
                                            let res = tokio::task::spawn_blocking(move || {
                                                if page
                                                    && let FabricRpcRequest::PullPackfiles {
                                                        known_heads,
                                                        ..
                                                    } = r
                                                {
                                                    return match h
                                                        .history_page(peer_device_id, known_heads)
                                                    {
                                                        Ok((packs, seen_sender_seq)) => {
                                                            FabricRpcResponse::HistoryPage {
                                                                packs,
                                                                seen_sender_seq,
                                                            }
                                                        }
                                                        Err(e) => FabricRpcResponse::Error {
                                                            code: e.code().as_str().into(),
                                                            detail: e.to_string(),
                                                        },
                                                    };
                                                }
                                                h.handle_rpc(peer_device_id, r)
                                            })
                                            .await;
                                            match res {
                                                Ok(mut out) => {
                                                    if let FabricRpcResponse::Pong {
                                                        ref mut responder_device_id,
                                                        ref mut capability,
                                                    } = out
                                                    {
                                                        *responder_device_id = local_dev_id;
                                                        if capability.is_none() {
                                                            *capability = cap_stream;
                                                        }
                                                    }
                                                    out
                                                }
                                                Err(e) => FabricRpcResponse::Error {
                                                    code: String::from("STORAGE_ERROR"),
                                                    detail: e.to_string(),
                                                },
                                            }
                                        }
                                        (_, None) => FabricRpcResponse::Error {
                                            code: String::from("PERMISSION_DENIED"),
                                            detail: String::from("no RPC handler mounted"),
                                        },
                                    }
                                }
                                _ => FabricRpcResponse::Error {
                                    code: String::from("PERMISSION_DENIED"),
                                    detail: String::from(
                                        "RPC agent_id or sender_device_id mismatch with authenticated EndpointId",
                                    ),
                                },
                            };

                            diagnostic.stage("OBJECT_ENCODE");
                            match objects.encode(&stream_conn, resp).await {
                                Ok(wire) => {
                                    diagnostic.stage("RESPONSE_WRITE");
                                    let result = write_rpc_frame(&mut send, &wire).await;
                                    diagnostic.finish(&result);
                                }
                                Err(error) => diagnostic.end(error.code().as_str()),
                            }
                        });
                    }
                });
            }
        });

        Ok(Self {
            agent_id: config.agent_id,
            root_verifying_key: *config.epoch_ring.root_verifying_key(),
            device_id: local_dev_id,
            endpoint,
            keys,
            ingress,
            group,
            objects,
            peers,
            weak_conns,
            pooled_conns: Arc::new(Mutex::new(BTreeMap::new())),
            reflexive: Arc::new(RwLock::new(None)),
            lan,
            accept_task: Arc::new(Mutex::new(Some(accept_join))),
            shutdown: Arc::new(tokio::sync::Mutex::new(NodeShutdown::default())),
        })
    }

    pub fn endpoint_id(&self) -> Result<EndpointId> {
        Ok(self.endpoint.id())
    }

    /// Caller supplies the already verified account A/U for this node's Registry.
    /// Actual node Agent/root must match; A/U cannot be repinned on this node.
    /// Handler borrows the existing Inbox, never opens a competing writer.
    pub fn install_ingress_handler(
        &self,
        scope: crate::ingress_peer::IngressScope,
        handler: Arc<dyn crate::ingress_peer::IngressHandler>,
    ) -> crate::ingress_peer::IngressResult<()> {
        self.ingress.install(scope, handler)
    }

    /// Immediately closes all Inbox exchanges, retaining the fixed account binding.
    pub fn remove_ingress_handler(&self) -> crate::ingress_peer::IngressResult<()> {
        self.ingress.remove()
    }

    /// Direct data candidates only. 没有其他拨号途径。
    pub async fn open_ingress(
        &self,
        peer_addr: EndpointAddr,
    ) -> crate::ingress_peer::IngressResult<crate::ingress_peer::IngressChannel> {
        self.ingress.open(&self.endpoint, peer_addr).await
    }

    /// Install the restricted cross-Agent group material handler. The handler
    /// re-derives room permission from its own verified metadata on every read.
    pub fn install_group_handler(
        &self,
        handler: Arc<dyn crate::group_peer::GroupPeerHandler>,
    ) -> crate::group_peer::GroupPeerResult<()> {
        self.group.install(handler)
    }

    /// Immediately closes all group exchanges, retaining the fixed device identity.
    pub fn remove_group_handler(&self) -> crate::group_peer::GroupPeerResult<()> {
        self.group.remove()
    }

    /// Direct data candidates only. 没有其他拨号途径。
    pub async fn open_group(
        &self,
        peer_addr: EndpointAddr,
    ) -> crate::group_peer::GroupPeerResult<crate::group_peer::GroupPeerChannel> {
        self.group.open(&self.endpoint, peer_addr).await
    }

    /// One-shot dial permit for a device that is not yet a room member (the invited
    /// joiner fetching its Welcome). It covers only this key, is consumed by the
    /// first successful group reply, and never widens ordinary `open_group`.
    pub fn permit_group_peer(&self, peer_key: [u8; 32]) -> crate::group_peer::GroupPeerResult<()> {
        self.group.permit(peer_key)
    }

    /// Drop an unused or failed permit so it cannot outlive its single join attempt.
    pub fn revoke_group_peer_permit(
        &self,
        peer_key: &[u8; 32],
    ) -> crate::group_peer::GroupPeerResult<()> {
        self.group.revoke_permit(peer_key)
    }

    /// Dial only a peer covered by a live one-shot permit.
    pub async fn open_group_permitted(
        &self,
        peer_addr: EndpointAddr,
    ) -> crate::group_peer::GroupPeerResult<crate::group_peer::GroupPeerChannel> {
        self.group.open_permitted(&self.endpoint, peer_addr).await
    }

    /// Install the restricted key handler. Scope must come from the same pinned
    /// deployment/account as this node's Registry view. Replacement revokes all
    /// existing key sessions and permits; ordinary RPC authorization is unchanged.
    /// Without Registry, the keys scope may target another Agent for pairing;
    /// the node's original data Agent/root remains fixed until close and rebind.
    pub fn install_peer_key_handler(
        &self,
        scope: crate::peer_keys::KeyScope,
        handler: Arc<dyn crate::peer_keys::PeerKeyHandler>,
    ) -> Result<()> {
        self.keys.install(scope, handler)
    }

    /// Only after verified invitation/join and independent full fingerprint approval.
    pub fn install_pairing_permit(&self, permit: crate::peer_keys::PairingPermit) -> Result<()> {
        self.keys.permit(permit)
    }

    /// Replay complete v2 history against the independent Start/local root pin
    /// and retained checkpoint. This only supplies Members/Epoch content checks
    /// for this pairing; it never authorizes ordinary RPC or replaces live Registry.
    pub fn install_pairing_checkpoint(
        &self,
        pairing_id: &str,
        pinned_root: [u8; 32],
        retained_checkpoint: &gleanit_crypto::roster::Checkpoint,
        roster_entries: &[gleanit_crypto::roster::RosterEntry],
    ) -> Result<()> {
        self.keys
            .install_checkpoint(pairing_id, pinned_root, retained_checkpoint, roster_entries)
    }

    /// Immediately closes key connections for the permit's pinned Ed25519 key.
    pub fn revoke_pairing_permit(&self, pairing_id: &str) -> Result<()> {
        self.keys.revoke_permit(pairing_id)
    }

    pub async fn open_peer_keys(
        &self,
        peer_addr: EndpointAddr,
    ) -> Result<crate::peer_keys::PeerKeyChannel> {
        self.keys.open(&self.endpoint, peer_addr).await
    }

    pub fn endpoint_addr(&self) -> Result<EndpointAddr> {
        Ok(self.endpoint.addr())
    }

    /// 从数据端口向公共 STUN 服务器探测外侧地址，判定 NAT 映射行为并记下结果。
    /// 探测到的地址随后出现在 [`Self::endpoint_addr`] 里。
    pub async fn probe_reflexive(
        &self,
        servers: &[SocketAddr],
        timeout: Duration,
    ) -> ReflexiveSnapshot {
        let seen = self.endpoint.probe(servers, timeout).await;
        let locals = self.endpoint.bound_sockets();
        let found = stun::classify(&seen, |ip| locals.iter().any(|a| a.ip() == ip));
        let snapshot = ReflexiveSnapshot {
            nat: found.nat,
            mapped: found.mapped,
            port_step: found.port_step,
        };
        if let Ok(mut slot) = self.reflexive.write() {
            *slot = Some(snapshot.clone());
        }
        snapshot
    }

    /// 最近一次 [`Self::probe_reflexive`] 的结果。
    pub fn reflexive(&self) -> Option<ReflexiveSnapshot> {
        self.reflexive.read().ok().and_then(|slot| slot.clone())
    }

    pub fn direct_objects_enabled(&self) -> bool {
        self.objects.enabled()
    }

    pub fn direct_objects_configured() -> bool {
        pack_store::enabled()
    }

    #[must_use]
    pub const fn agent_id(&self) -> AgentId {
        self.agent_id
    }

    #[must_use]
    pub const fn device_id(&self) -> DeviceId {
        self.device_id
    }

    /// 记下某台设备的直达地址（局域网发现、虚拟网、会合结果或手动登记）。
    pub fn register_peer_addr(&self, addr: EndpointAddr) {
        self.endpoint.add_peer_addr(&addr);
    }

    /// 断开已不被任何协议认可的设备的对等连接。
    fn disconnect_unpermitted(&self) {
        for id in self.endpoint.connected_peers() {
            let pk = id.as_bytes();
            let data = self
                .peers
                .read()
                .map(|g| g.authorized(pk).is_some())
                .unwrap_or(false);
            if !(data
                || self.keys.allowed(pk)
                || self.ingress.allowed(pk)
                || self.group.allowed(pk))
            {
                self.endpoint
                    .disconnect(&id, 403u32.into(), b"membership changed");
            }
        }
    }

    /// Update membership only within this node's original Agent/root. Adoption
    /// must shut this node down and bind a new node; keys scope is not data scope.
    pub fn sync_membership(&self, epoch_ring: &EpochKeyRing) -> Result<()> {
        if epoch_ring.agent_id() != self.agent_id
            || epoch_ring.root_verifying_key() != &self.root_verifying_key
        {
            return Err(GleanItError::PermissionDenied {
                detail: "membership Agent/root changed; close and rebind after adoption".into(),
            });
        }
        let mut guard = self.peers.write().map_err(|_| GleanItError::StorageError {
            detail: "membership directory unavailable".into(),
        })?;
        let mut tracked = self
            .weak_conns
            .lock()
            .map_err(|_| GleanItError::StorageError {
                detail: "membership connection tracking unavailable".into(),
            })?;
        let rotated = epoch_ring.current_epoch().get() != guard.epoch;
        guard.sync_from_ring(epoch_ring, self.device_id);
        tracked.retain(|peer, handles| {
            if !rotated && guard.authorized(peer.as_bytes()).is_some() {
                return true;
            }
            for conn in handles.iter().filter_map(|h| h.upgrade()) {
                conn.close(403u32.into(), b"membership changed");
            }
            false
        });
        drop(tracked);
        drop(guard);
        self.disconnect_unpermitted();
        Ok(())
    }

    pub async fn revoke_peer_and_disconnect(&self, revoked_device_id: DeviceId) {
        self.ingress.revoke(revoked_device_id);
        self.keys.revoke_device(revoked_device_id);
        let maybe_pk = if let Ok(mut guard) = self.peers.write() {
            let pk = guard.device_to_pubkey.remove(&revoked_device_id);
            if let Some(p) = pk {
                guard.pubkey_to_device.remove(&p);
            }
            guard.capabilities.remove(&revoked_device_id);
            pk
        } else {
            None
        };

        if let Some(pk) = maybe_pk
            && let Ok(ep_id) = EndpointId::from_bytes(&pk)
        {
            if let Ok(mut pool) = self.pooled_conns.lock()
                && let Some(conn) = pool.remove(&ep_id)
            {
                conn.close(403u32.into(), b"device revoked");
            }
            if let Ok(mut wc) = self.weak_conns.lock()
                && let Some(handles) = wc.remove(&ep_id)
            {
                for h in handles {
                    if let Some(conn) = h.upgrade() {
                        conn.close(403u32.into(), b"device revoked");
                    }
                }
            }
            self.endpoint
                .disconnect(&ep_id, 403u32.into(), b"device revoked");
        }
    }

    pub async fn connect_peer(&self, peer_addr: EndpointAddr) -> Result<()> {
        self.data_connection(peer_addr).await.map(|_| ())
    }

    async fn data_connection(&self, peer_addr: EndpointAddr) -> Result<Connection> {
        let mut diagnostic = SyncDiagnostic::new("DIAL_OUTBOUND", "CANCELLED");
        let result = tokio::time::timeout(Duration::from_secs(4), self.dial_data(peer_addr))
            .await
            .map_err(|_| {
                diagnostic.stage("DIAL_TIMEOUT");
                waiting_direct()
            })
            .and_then(|result| result);
        diagnostic.finish(&result);
        result
    }

    async fn dial_data(&self, peer_addr: EndpointAddr) -> Result<Connection> {
        let mut diagnostic =
            SyncDiagnostic::new("DIAL_SOURCE_OUTBOUND", "EARLY_RETURN_OR_CANCELLED");
        let remote_id = peer_addr.id;
        if let Ok(pool) = self.pooled_conns.lock()
            && let Some(existing) = pool.get(&remote_id)
            && existing.close_reason().is_none()
        {
            diagnostic.stage("POOL_DIRECT_IP");
            diagnostic.end("OK");
            return Ok(existing.clone());
        }
        // 没有任何可拨的地址、也没有现成的对等连接：等会合或发现给出地址。
        if peer_addr.ip_addrs().next().is_none()
            && !self.endpoint.is_connected(&remote_id)
            && self.endpoint.known_addrs(&remote_id).is_empty()
        {
            diagnostic.end("NO_CANDIDATES");
            return Err(waiting_direct());
        }
        diagnostic.stage("DIRECT_CONNECT");
        let conn = self
            .endpoint
            .connect(peer_addr, FABRIC_ALPN)
            .await
            .map_err(|_| waiting_direct())?;
        require_direct(&conn)?;
        diagnostic.stage("DIRECT_IP");
        if let Ok(mut pool) = self.pooled_conns.lock() {
            pool.insert(remote_id, conn.clone());
        }
        diagnostic.end("OK");
        Ok(conn)
    }

    /// 等到与该设备有可用的数据会话，返回其对端地址。
    pub async fn wait_for_direct_path(
        &self,
        peer_id: EndpointId,
        timeout: Duration,
    ) -> Result<SocketAddr> {
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(addr) = self.current_direct_addr_for(peer_id) {
                return Ok(addr);
            }
            if Instant::now() >= deadline {
                return Err(GleanItError::StorageError {
                    detail: format!("等待与对等节点 {peer_id} 建立直连超时"),
                });
            }
            tokio::time::sleep(Duration::from_millis(40)).await;
        }
    }

    fn current_direct_addr_for(&self, peer_id: EndpointId) -> Option<SocketAddr> {
        if let Ok(pool) = self.pooled_conns.lock()
            && let Some(conn) = pool.get(&peer_id)
            && conn.close_reason().is_none()
        {
            return Some(conn.remote_addr());
        }
        if let Ok(wc) = self.weak_conns.lock()
            && let Some(handles) = wc.get(&peer_id)
        {
            for h in handles {
                if let Some(conn) = h.upgrade()
                    && conn.alpn() == FABRIC_ALPN
                    && conn.close_reason().is_none()
                {
                    return Some(conn.remote_addr());
                }
            }
        }
        None
    }

    async fn send_rpc_over_conn(
        &self,
        conn: &Connection,
        req: &FabricRpcRequest,
        page: bool,
    ) -> Result<FabricRpcResponse> {
        let mut diagnostic = SyncDiagnostic::new("RPC_OUTBOUND", "CANCELLED");
        let result = async {
            diagnostic.stage("DIRECT_PATH_CHECK");
            require_direct(conn)?;
            diagnostic.stage("RPC_OPEN");
            let (mut send, mut recv) =
                conn.open_bi()
                    .await
                    .map_err(|e| GleanItError::StorageError {
                        detail: format!("打开 双向流失败: {e}"),
                    })?;
            require_direct(conn)?;
            diagnostic.stage("OBJECT_ENCODE");
            let mut wire = self.objects.encode(conn, req.clone()).await?;
            wire.page = page;
            diagnostic.stage("RPC_WRITE");
            write_rpc_frame(&mut send, &wire).await?;

            diagnostic.stage("RESPONSE_READ");
            let mut len_buf = [0u8; 4];
            recv.read_exact(&mut len_buf)
                .await
                .map_err(|e| GleanItError::PermissionDenied {
                    detail: format!("读取 RPC 响应长度失败（连接可能被对端授权拦截）: {e}"),
                })?;
            let resp_len = u32::from_be_bytes(len_buf) as usize;
            if resp_len == 0 || resp_len > MAX_FABRIC_RPC_BYTES {
                return Err(GleanItError::SerializationError {
                    detail: format!("远端 RPC 响应长度非法: {resp_len}"),
                });
            }
            let mut resp_bytes = vec![0u8; resp_len];
            recv.read_exact(&mut resp_bytes)
                .await
                .map_err(|e| GleanItError::StorageError {
                    detail: format!("读取 RPC 响应载荷失败: {e}"),
                })?;
            require_direct(conn)?;
            let wire: Wire<FabricRpcResponse> =
                serde_json::from_slice(&resp_bytes).map_err(|e| {
                    GleanItError::SerializationError {
                        detail: format!("解析 RPC 响应 JSON 失败: {e}"),
                    }
                })?;
            diagnostic.stage("OBJECT_DECODE");
            let resp = self.objects.decode(conn, wire).await?;
            if let FabricRpcResponse::Error { code, detail } = &resp
                && code == "PERMISSION_DENIED"
            {
                return Err(GleanItError::PermissionDenied {
                    detail: detail.clone(),
                });
            }
            Ok(resp)
        }
        .await;
        diagnostic.finish(&result);
        result
    }

    pub async fn send_rpc(
        &self,
        peer_addr: EndpointAddr,
        req: &FabricRpcRequest,
    ) -> Result<FabricRpcResponse> {
        let remote_id = peer_addr.id;
        let conn = self.data_connection(peer_addr).await?;
        let response = self.send_rpc_over_conn(&conn, req, false).await;
        if response.is_err()
            && let Ok(mut pool) = self.pooled_conns.lock()
        {
            pool.remove(&remote_id);
        }
        response
    }

    pub async fn pull_history_page(
        &self,
        peer: EndpointAddr,
        heads: Vec<(DeviceId, u64)>,
    ) -> Result<(Vec<SealedPackfile>, u64)> {
        let conn = self.data_connection(peer).await?;
        let req = FabricRpcRequest::PullPackfiles {
            agent_id: self.agent_id,
            sender_device_id: self.device_id,
            known_heads: heads,
        };
        match self.send_rpc_over_conn(&conn, &req, true).await? {
            FabricRpcResponse::HistoryPage {
                packs,
                seen_sender_seq,
            } => Ok((packs, seen_sender_seq)),
            _ => Err(waiting_direct()),
        }
    }

    /// Only an already established, authorized data connection may carry a wake.
    pub async fn send_notice(&self, peer: EndpointId, frame: &[u8; 72]) -> Result<()> {
        let conn = self
            .pooled_conns
            .lock()
            .ok()
            .and_then(|pool| pool.get(&peer).cloned())
            .ok_or_else(waiting_direct)?;
        let (mut tx, mut rx) = conn.open_bi().await.map_err(|_| waiting_direct())?;
        require_direct(&conn)?;
        if self
            .peers
            .read()
            .ok()
            .and_then(|dir| dir.authorized(peer.as_bytes()))
            .is_none()
        {
            return Err(waiting_direct());
        }
        let mut wire = [0u8; 76];
        wire[4..].copy_from_slice(frame);
        tx.write_all(&wire).await.map_err(|_| waiting_direct())?;
        tx.finish().map_err(|_| waiting_direct())?;
        if rx.read_to_end(1).await.map_err(|_| waiting_direct())? != [1] {
            return Err(waiting_direct());
        }
        Ok(())
    }

    /// Return only connected, authorized data peers for handoff and worker dispatch.
    #[must_use]
    pub fn peer_endpoint_addrs(&self) -> Vec<EndpointAddr> {
        self.peer_statuses()
            .into_iter()
            .filter_map(|p| {
                let PeerPathKind::DirectIp { addr, .. } = p.path else {
                    return None;
                };
                Some(
                    EndpointAddr::new(EndpointId::from_str(&p.endpoint_id_hex).ok()?)
                        .with_ip_addr(addr),
                )
            })
            .collect()
    }

    #[must_use]
    pub fn peer_statuses(&self) -> Vec<PeerStatusSnapshot> {
        let Ok(dir) = self.peers.read() else {
            return Vec::new();
        };
        let mut out = Vec::with_capacity(dir.device_to_pubkey.len());
        for (&dev_id, pubkey) in &dir.device_to_pubkey {
            if dir.authorized(pubkey).is_none() {
                continue;
            }
            let endpoint_id_hex = hex_encode(pubkey);
            let mut path = PeerPathKind::Disconnected;
            if let Ok(ep_id) = EndpointId::from_bytes(pubkey) {
                if let Ok(pool) = self.pooled_conns.lock()
                    && let Some(conn) = pool.get(&ep_id)
                    && conn.close_reason().is_none()
                {
                    path = inspect_connection_best_path(conn);
                }
                if path == PeerPathKind::Disconnected
                    && let Ok(wc) = self.weak_conns.lock()
                    && let Some(handles) = wc.get(&ep_id)
                {
                    for h in handles {
                        if let Some(conn) = h.upgrade()
                            && conn.alpn() == FABRIC_ALPN
                            && conn.close_reason().is_none()
                        {
                            let cand = inspect_connection_best_path(&conn);
                            if matches!(cand, PeerPathKind::DirectIp { .. }) {
                                path = cand;
                                break;
                            }
                            path = cand;
                        }
                    }
                }
            }
            out.push(PeerStatusSnapshot {
                device_id: dev_id,
                endpoint_id_hex,
                authorized: true,
                path,
                capabilities: dir.capabilities.get(&dev_id).cloned(),
            });
        }
        out
    }

    /// 结束接入循环并关闭端点：现有会话收到关闭通知，对等连接随之断开。
    /// 并发调用共享同一次关闭；等待者被取消时保留未完成的关闭，供其他调用者继续。
    pub async fn shutdown(&self) {
        let mut state = self.shutdown.lock().await;
        if state.finished {
            return;
        }
        let pending = state.pending.get_or_insert_with(|| {
            // 即使锁中毒，接入任务的回收义务仍在。
            let task = self
                .accept_task
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .take();
            if let Some(task) = &task {
                task.abort();
            }
            let data = self.endpoint.clone();
            let pool = self.pooled_conns.clone();
            let lan = self.lan.clone();
            Box::pin(async move {
                if let Some(task) = task {
                    match task.await {
                        Ok(()) => (),
                        Err(error) if error.is_cancelled() => (), // 上面刚请求过
                        Err(error) => std::panic::resume_unwind(error.into_panic()),
                    }
                }
                {
                    let mut pool = pool
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    for (_, conn) in std::mem::take(&mut *pool) {
                        conn.close(0u32.into(), b"shutdown");
                    }
                }
                if let Some(lan) = lan {
                    lan.stop().await;
                }
                data.close().await;
            })
        });
        pending.as_mut().await;
        state.pending = None;
        state.finished = true;
    }
}

async fn write_rpc_frame<T: Serialize>(send: &mut crate::net::SendStream, msg: &T) -> Result<()> {
    let payload = serde_json::to_vec(msg).map_err(|e| GleanItError::SerializationError {
        detail: format!("编码 RPC 帧失败: {e}"),
    })?;
    let len_u32 = u32::try_from(payload.len()).map_err(|_| GleanItError::SerializationError {
        detail: String::from("RPC 帧超过 u32 上限"),
    })?;
    send.write_all(&len_u32.to_be_bytes())
        .await
        .map_err(|e| GleanItError::StorageError {
            detail: format!("写入 流长度头失败: {e}"),
        })?;
    send.write_all(&payload)
        .await
        .map_err(|e| GleanItError::StorageError {
            detail: format!("写入 流消息体失败: {e}"),
        })?;
    send.finish().map_err(|e| GleanItError::StorageError {
        detail: format!("关闭 发送流失败: {e}"),
    })?;
    Ok(())
}

/// 租约见证记录。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LeaseWitnessRecord {
    pub agent_id: AgentId,
    pub holder_device_id: String,
    pub witness_epoch: u64,
    pub expires_at_ms: i64,
    pub updated_at_ms: i64,
}

#[cfg(test)]
mod authorization_tests {
    use super::*;

    #[tokio::test]
    async fn membership_lock_errors_are_returned_without_partial_directory_update()
    -> std::result::Result<(), Box<dyn std::error::Error + Send + Sync>> {
        let agent_id = AgentId::new_v4();
        let root = gleanit_crypto::AccountRootKey::generate()?;
        let device = DeviceIdentity::generate(DeviceId::new_v4())?;
        let peer = DeviceIdentity::generate(DeviceId::new_v4())?;
        let ring = EpochKeyRing::new_genesis(agent_id, &root, device.public_record())?;
        let config = || FabricNodeConfig {
            agent_id,
            device: device.clone(),
            epoch_ring: ring.clone(),
            bind_ipv4: Some(([127, 0, 0, 1], 0).into()),
            enable_mdns: false,
            discover_overlay_interfaces: false,
            local_capabilities: None,
        };
        let node = FabricNode::bind(config(), None).await?;
        let directory = node.peers.clone();
        assert!(
            std::thread::spawn(move || {
                if let Ok(_guard) = directory.write() {
                    std::panic::resume_unwind(Box::new("synthetic directory poison"));
                }
            })
            .join()
            .is_err()
        );
        assert!(node.sync_membership(&ring).is_err());
        node.shutdown().await;
        let node = FabricNode::bind(config(), None).await?;
        let connections = node.weak_conns.clone();
        assert!(
            std::thread::spawn(move || {
                if let Ok(_guard) = connections.lock() {
                    std::panic::resume_unwind(Box::new("synthetic connection tracking poison"));
                }
            })
            .join()
            .is_err()
        );
        let mut added = ring.clone();
        added.add_device(&root, peer.public_record())?;
        assert!(node.sync_membership(&added).is_err());
        assert!(
            node.peers
                .read()
                .is_ok_and(|dir| dir.pubkey_to_device.is_empty()),
            "failed update must not publish a partially changed directory"
        );
        node.shutdown().await;
        Ok(())
    }

    struct NoMaterial;
    impl crate::peer_keys::PeerKeyHandler for NoMaterial {
        fn revalidate_cached_page(
            &self,
            _: &crate::peer_keys::PeerKeyContext,
            _: &crate::peer_keys::KeyRequest,
            _: &crate::peer_keys::KeyPage,
        ) -> Result<()> {
            Err(crate::peer_keys::snapshot_expired())
        }
        fn page(
            &self,
            _: &crate::peer_keys::PeerKeyContext,
            _: &crate::peer_keys::KeyRequest,
        ) -> Result<crate::peer_keys::KeyPage> {
            Err(waiting_direct())
        }
        fn pair_ack(
            &self,
            _: &crate::peer_keys::PeerKeyContext,
            _: &crate::peer_keys::PairAck,
        ) -> Result<()> {
            Err(waiting_direct())
        }
    }

    #[tokio::test]
    async fn independent_agent_pairing_does_not_authorize_data_or_scoped_objects()
    -> std::result::Result<(), Box<dyn std::error::Error + Send + Sync>> {
        let agent_a = AgentId::new_v4();
        let agent_b = AgentId::new_v4();
        let a = DeviceIdentity::generate(DeviceId::new_v4())?;
        let b = DeviceIdentity::generate(DeviceId::new_v4())?;
        let root_a = gleanit_crypto::AccountRootKey::generate()?;
        let root_b = gleanit_crypto::AccountRootKey::generate()?;
        let config = |agent_id, device: DeviceIdentity, epoch_ring| FabricNodeConfig {
            agent_id,
            device,
            epoch_ring,
            bind_ipv4: Some(([127, 0, 0, 1], 0).into()),
            enable_mdns: false,
            discover_overlay_interfaces: false,
            local_capabilities: None,
        };
        let na = FabricNode::bind_with_direct_objects(
            config(
                agent_a,
                a.clone(),
                EpochKeyRing::new_genesis(agent_a, &root_a, a.public_record())?,
            ),
            None,
            true,
        )
        .await?;
        let nb = FabricNode::bind_with_direct_objects(
            config(
                agent_b,
                b.clone(),
                EpochKeyRing::new_genesis(agent_b, &root_b, b.public_record())?,
            ),
            None,
            true,
        )
        .await?;
        let scope = crate::peer_keys::KeyScope {
            authority: [1; 32],
            subject: [2; 32],
            agent_id: agent_a,
            checkpoint: gleanit_crypto::roster::Checkpoint::default(),
        };
        for (node, peer) in [(&na, b.public_record()), (&nb, a.public_record())] {
            node.install_peer_key_handler(scope.clone(), Arc::new(NoMaterial))?;
            node.install_pairing_permit(crate::peer_keys::PairingPermit::new(
                "ab".repeat(32),
                agent_a,
                peer,
                Instant::now() + Duration::from_secs(30),
            )?)?;
        }
        let _ab = na.open_peer_keys(nb.endpoint_addr()?).await?;
        let _ba = nb.open_peer_keys(na.endpoint_addr()?).await?;
        for (from, to) in [(&na, &nb), (&nb, &na)] {
            assert_eq!(
                from.direct_objects_enabled(),
                cfg!(feature = "direct-objects")
            );
            for alpn in [FABRIC_ALPN, pack_store::ALPN] {
                assert!(
                    from.endpoint
                        .connect(to.endpoint_addr()?, alpn)
                        .await
                        .is_err()
                );
            }
        }
        na.shutdown().await;
        nb.shutdown().await;
        Ok(())
    }
}
