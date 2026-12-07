#![forbid(unsafe_code)]
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::todo)]

//! `FabricNode`（`iroh 1.5.0` 端点封装、双向设备授权门禁、LAN mDNS / Overlay IP / Go Hub QAD 穿透）与 `HubClient`。

use std::collections::{BTreeMap, BTreeSet};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, SocketAddrV4};
use std::str::FromStr;
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use ed25519_dalek::{Signer, SigningKey};
use gleanit_crypto::{
    AccountRootKey, DeviceIdentity, DevicePublicRecord, EpochKeyRing, OpaqueMhfParams, PackAad,
    PackCompartment, RootWrapSlot, SealedPackfile, Slot4WrappedRootKey, WrappedRootKeySlot,
    XWING_ENC_LEN, XWING_PK_LEN, hex_decode, hex_decode_fixed, hex_encode,
    opaque_client_build_registration, opaque_client_finish_3dh, opaque_finalize_oprf,
    opaque_harden_randomized_pwd, opaque_open_envelope, opaque_oprf_blind_deterministic,
    opaque_random_scalar_and_point,
};
use gleanit_types::{AgentId, ArtifactId, DeviceId, Epoch, GleanItError, HlcTimestamp, Result};
use iroh::address_lookup::{EndpointInfo, MemoryLookup};
use iroh::endpoint::{
    AfterHandshakeOutcome, BeforeConnectOutcome, Connection, EndpointHooks, PortmapperConfig,
    WeakConnectionHandle, presets,
};
use iroh::tls::CaTlsConfig;
use iroh::{
    Endpoint, EndpointAddr, EndpointId, NetReportConfig, RelayConfig, RelayMap, RelayMode,
    RelayUrl, SecretKey, Watcher,
};
use iroh_mdns_address_lookup::MdnsAddressLookup;
use iroh_relay::RelayQuicConfig;
use rand_core::{OsRng, RngCore};
use rustls::client::WebPkiServerVerifier;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{CryptoProvider, verify_tls12_signature, verify_tls13_signature};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::worker_pool::{
    NodeCapabilityAnnouncement, NodeCapabilitySpec, RemoteWorkerTaskResult, RemoteWorkerTaskSpec,
};

/// `gleanit-fabric` 自定义 QUIC ALPN 协议标识。
pub const FABRIC_ALPN: &[u8] = b"/gleanit/fabric/data/2";
#[path = "pack_store.rs"]
mod pack_store;
#[path = "rendezvous.rs"]
mod rendezvous;
use pack_store::{ObjectPlane, Wire};
const BOOTSTRAP_ALPN: &[u8] = b"/gleanit/fabric/candidates/1";

const MAX_FABRIC_RPC_BYTES: usize = 32 * 1024 * 1024;
const OPAQUE_DEFAULT_CONTEXT: &[u8] = b"Quetzalcoatl-OPAQUE-Slot4-v1";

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

/// 解析 PEM 或原始 DER 格式的自定义根证书/固定服务端证书字节。
pub fn parse_ca_certs_pem_or_der(raw: &[u8]) -> Result<Vec<Vec<u8>>> {
    if let Ok(text) = std::str::from_utf8(raw)
        && text.contains("-----BEGIN CERTIFICATE-----")
    {
        let mut certs = Vec::new();
        let mut rest = text;
        while let Some(start) = rest.find("-----BEGIN CERTIFICATE-----") {
            let after_begin = &rest[start + "-----BEGIN CERTIFICATE-----".len()..];
            let Some(end) = after_begin.find("-----END CERTIFICATE-----") else {
                return Err(GleanItError::SerializationError {
                    detail: String::from("PEM 证书缺少 END CERTIFICATE 标记"),
                });
            };
            let b64_body: String = after_begin[..end]
                .chars()
                .filter(|c| !c.is_ascii_whitespace())
                .collect();
            let der = base64_std_decode(&b64_body)?;
            if !der.is_empty() {
                certs.push(der);
            }
            rest = &after_begin[end + "-----END CERTIFICATE-----".len()..];
        }
        if certs.is_empty() {
            return Err(GleanItError::SerializationError {
                detail: String::from("PEM 文件中未解析出有效证书"),
            });
        }
        return Ok(certs);
    }
    if raw.is_empty() {
        return Err(GleanItError::SerializationError {
            detail: String::from("证书内容为空"),
        });
    }
    Ok(vec![raw.to_vec()])
}

fn base64url_nopad_encode(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    let mut i = 0usize;
    while i + 3 <= bytes.len() {
        let n =
            (u32::from(bytes[i]) << 16) | (u32::from(bytes[i + 1]) << 8) | u32::from(bytes[i + 2]);
        out.push(char::from(TABLE[((n >> 18) & 0x3f) as usize]));
        out.push(char::from(TABLE[((n >> 12) & 0x3f) as usize]));
        out.push(char::from(TABLE[((n >> 6) & 0x3f) as usize]));
        out.push(char::from(TABLE[(n & 0x3f) as usize]));
        i += 3;
    }
    let rem = bytes.len() - i;
    if rem == 1 {
        let n = u32::from(bytes[i]) << 16;
        out.push(char::from(TABLE[((n >> 18) & 0x3f) as usize]));
        out.push(char::from(TABLE[((n >> 12) & 0x3f) as usize]));
    } else if rem == 2 {
        let n = (u32::from(bytes[i]) << 16) | (u32::from(bytes[i + 1]) << 8);
        out.push(char::from(TABLE[((n >> 18) & 0x3f) as usize]));
        out.push(char::from(TABLE[((n >> 12) & 0x3f) as usize]));
        out.push(char::from(TABLE[((n >> 6) & 0x3f) as usize]));
    }
    out
}

fn decode_b64_val(b: u8) -> Option<u8> {
    match b {
        b'A'..=b'Z' => Some(b - b'A'),
        b'a'..=b'z' => Some(b - b'a' + 26),
        b'0'..=b'9' => Some(b - b'0' + 52),
        b'+' | b'-' => Some(62),
        b'/' | b'_' => Some(63),
        _ => None,
    }
}

fn base64_std_decode(input: &str) -> Result<Vec<u8>> {
    let clean = input.trim_end_matches('=').as_bytes();
    let mut out = Vec::with_capacity(clean.len() * 3 / 4);
    let mut i = 0usize;
    while i + 4 <= clean.len() {
        let a = decode_b64_val(clean[i]).ok_or_else(|| GleanItError::SerializationError {
            detail: String::from("非法 Base64 字符"),
        })?;
        let b = decode_b64_val(clean[i + 1]).ok_or_else(|| GleanItError::SerializationError {
            detail: String::from("非法 Base64 字符"),
        })?;
        let c = decode_b64_val(clean[i + 2]).ok_or_else(|| GleanItError::SerializationError {
            detail: String::from("非法 Base64 字符"),
        })?;
        let d = decode_b64_val(clean[i + 3]).ok_or_else(|| GleanItError::SerializationError {
            detail: String::from("非法 Base64 字符"),
        })?;
        let n = (u32::from(a) << 18) | (u32::from(b) << 12) | (u32::from(c) << 6) | u32::from(d);
        out.push(((n >> 16) & 0xff) as u8);
        out.push(((n >> 8) & 0xff) as u8);
        out.push((n & 0xff) as u8);
        i += 4;
    }
    let rem = clean.len() - i;
    if rem == 2 {
        let a = decode_b64_val(clean[i]).ok_or_else(|| GleanItError::SerializationError {
            detail: String::from("非法 Base64 字符"),
        })?;
        let b = decode_b64_val(clean[i + 1]).ok_or_else(|| GleanItError::SerializationError {
            detail: String::from("非法 Base64 字符"),
        })?;
        let n = (u32::from(a) << 18) | (u32::from(b) << 12);
        out.push(((n >> 16) & 0xff) as u8);
    } else if rem == 3 {
        let a = decode_b64_val(clean[i]).ok_or_else(|| GleanItError::SerializationError {
            detail: String::from("非法 Base64 字符"),
        })?;
        let b = decode_b64_val(clean[i + 1]).ok_or_else(|| GleanItError::SerializationError {
            detail: String::from("非法 Base64 字符"),
        })?;
        let c = decode_b64_val(clean[i + 2]).ok_or_else(|| GleanItError::SerializationError {
            detail: String::from("非法 Base64 字符"),
        })?;
        let n = (u32::from(a) << 18) | (u32::from(b) << 12) | (u32::from(c) << 6);
        out.push(((n >> 16) & 0xff) as u8);
        out.push(((n >> 8) & 0xff) as u8);
    } else if rem == 1 {
        return Err(GleanItError::SerializationError {
            detail: String::from("非法 Base64 尾部长度"),
        });
    }
    Ok(out)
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

fn build_ca_tls_config(custom_ca_certs_der: &[Vec<u8>]) -> CaTlsConfig {
    if custom_ca_certs_der.is_empty() {
        return CaTlsConfig::embedded();
    }
    let certs_owned = custom_ca_certs_der.to_vec();
    CaTlsConfig::custom_server_cert_verifier(Arc::new(move |provider| {
        let mut store = rustls::RootCertStore::empty();
        for der in &certs_owned {
            let _ = store.add(CertificateDer::from(der.clone()));
        }
        let webpki = if store.is_empty() {
            None
        } else {
            WebPkiServerVerifier::builder_with_provider(Arc::new(store), Arc::clone(&provider))
                .build()
                .ok()
        };
        Ok(Arc::new(PinnedOrCaCertVerifier {
            webpki,
            pinned_der: certs_owned.clone(),
            provider,
        }))
    }))
}

pub(crate) fn build_rustls_client_config(
    custom_ca_certs_der: &[Vec<u8>],
) -> Result<rustls::ClientConfig> {
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let ca_cfg = if custom_ca_certs_der.is_empty() {
        CaTlsConfig::embedded().with_extra_roots(rustls_native_certs::load_native_certs().certs)
    } else {
        build_ca_tls_config(custom_ca_certs_der)
    };
    ca_cfg
        .client_config(provider)
        .map_err(|e| GleanItError::StorageError {
            detail: format!("构造 TLS ClientConfig 失败: {e}"),
        })
}

/// 探测本机已有的 Tailscale（`100.64.0.0/10` CGNAT）或 WireGuard Overlay 接口地址（零系统 VPN 槽位侵占）。
fn probe_overlay_ipv4_candidates(port_hint: u16) -> Vec<SocketAddr> {
    let mut found = BTreeSet::<Ipv4Addr>::new();
    // 尝试通过无发送 UDP connect 探测到 CGNAT 100.100.100.100 的本机源地址（若系统装有 Tailscale 等 Overlay 路由则命中 100.64.0.0/10）
    if let Ok(sock) = std::net::UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0))
        && sock
            .connect(SocketAddr::from((Ipv4Addr::new(100, 100, 100, 100), 53)))
            .is_ok()
        && let Ok(SocketAddr::V4(local)) = sock.local_addr()
    {
        let oct = local.ip().octets();
        if oct[0] == 100 && (oct[1] & 0xc0) == 64 {
            found.insert(*local.ip());
        }
    }
    found
        .into_iter()
        .filter(|ip| port_hint > 0 && !ip.is_unspecified())
        .map(|ip| SocketAddr::new(IpAddr::V4(ip), port_hint))
        .collect()
}

/// 自建或官方零知识 `gleanit-hub` 中继与 QAD 配置（默认完全禁用 n0 官方中继）。
#[derive(Clone, Debug)]
pub struct FabricRelaySettings {
    pub relay_url: String,
    pub qad_port: u16,
    pub auth_token: Option<String>,
    pub custom_ca_certs_der: Vec<Vec<u8>>,
}

/// `FabricNode` 启动配置。
#[derive(Clone)]
pub struct FabricNodeConfig {
    pub agent_id: AgentId,
    pub device: DeviceIdentity,
    pub epoch_ring: EpochKeyRing,
    pub bind_ipv4: Option<SocketAddr>,
    pub enable_mdns: bool,
    pub discover_overlay_interfaces: bool,
    pub relay: Option<FabricRelaySettings>,
    pub local_capabilities: Option<NodeCapabilitySpec>,
}

/// 对等节点当前活跃传输路径类型。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PeerPathKind {
    DirectIp { addr: SocketAddr, rtt_ms: u64 },
    Relay { relay_url: String, rtt_ms: u64 },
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

/// QAD（`/iroh-qad/0`）公网反射地址探测结果快照。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct QadReportSnapshot {
    pub udp_v4: bool,
    pub global_v4: Option<SocketAddrV4>,
    pub preferred_relay: Option<String>,
}

/// 跨节点 `iroh` RPC 请求帧。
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

/// 跨节点 `iroh` RPC 响应帧。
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

#[derive(Clone)]
struct SovereignAuthHook {
    alpn: &'static [u8],
    objects: bool,
    keys: Option<crate::peer_keys::KeyService>,
    ingress: Option<crate::ingress_peer::IngressService>,
    group: Option<crate::group_peer::GroupPeerService>,
    peers: Arc<RwLock<AuthorizedPeerDirectory>>,
    weak_conns: Arc<Mutex<BTreeMap<EndpointId, Vec<WeakConnectionHandle>>>>,
}

impl std::fmt::Debug for SovereignAuthHook {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SovereignAuthHook").finish_non_exhaustive()
    }
}

impl EndpointHooks for SovereignAuthHook {
    async fn before_connect<'a>(
        &'a self,
        remote_addr: &'a EndpointAddr,
        alpn: &'a [u8],
    ) -> BeforeConnectOutcome {
        if alpn == crate::ingress_peer::INGRESS_ALPN {
            return if self
                .ingress
                .as_ref()
                .is_some_and(|s| s.allowed(remote_addr.id.as_bytes()))
            {
                BeforeConnectOutcome::Accept
            } else {
                BeforeConnectOutcome::Reject
            };
        }
        if alpn == crate::group_peer::GROUP_ALPN {
            return if self
                .group
                .as_ref()
                .is_some_and(|s| s.allowed(remote_addr.id.as_bytes()))
            {
                BeforeConnectOutcome::Accept
            } else {
                BeforeConnectOutcome::Reject
            };
        }
        if alpn == crate::peer_keys::KEYS_ALPN {
            return if self
                .keys
                .as_ref()
                .is_some_and(|keys| keys.allowed(remote_addr.id.as_bytes()))
            {
                BeforeConnectOutcome::Accept
            } else {
                BeforeConnectOutcome::Reject
            };
        }
        if alpn != self.alpn && !(self.objects && alpn == pack_store::ALPN) {
            return BeforeConnectOutcome::Reject;
        }
        let allowed = self
            .peers
            .read()
            .map(|g| g.authorized(remote_addr.id.as_bytes()).is_some())
            .unwrap_or(false);
        if allowed {
            BeforeConnectOutcome::Accept
        } else {
            BeforeConnectOutcome::Reject
        }
    }

    async fn after_handshake<'a>(&'a self, conn: &'a Connection) -> AfterHandshakeOutcome {
        if conn.alpn() == crate::ingress_peer::INGRESS_ALPN {
            if let Some(ingress) = &self.ingress
                && ingress.track(conn).is_ok()
                && let Ok(mut conns) = self.weak_conns.lock()
            {
                let list = conns.entry(conn.remote_id()).or_default();
                list.retain(|w| w.upgrade().is_some());
                list.push(conn.weak_handle());
                return AfterHandshakeOutcome::Accept;
            }
            return AfterHandshakeOutcome::Reject {
                error_code: 403u32.into(),
                reason: b"ingress authorization unavailable".to_vec(),
            };
        }
        if conn.alpn() == crate::group_peer::GROUP_ALPN {
            if let Some(group) = &self.group
                && group.track(conn).is_ok()
                && let Ok(mut conns) = self.weak_conns.lock()
            {
                let list = conns.entry(conn.remote_id()).or_default();
                list.retain(|w| w.upgrade().is_some());
                list.push(conn.weak_handle());
                return AfterHandshakeOutcome::Accept;
            }
            return AfterHandshakeOutcome::Reject {
                error_code: 403u32.into(),
                reason: b"group authorization unavailable".to_vec(),
            };
        }
        if conn.alpn() == crate::peer_keys::KEYS_ALPN {
            if let Some(keys) = &self.keys
                && keys.track(conn).is_ok()
                && let Ok(mut conns) = self.weak_conns.lock()
            {
                let list = conns.entry(conn.remote_id()).or_default();
                list.retain(|w| w.upgrade().is_some());
                keys.observe_handshake(
                    conn,
                    list,
                    Arc::downgrade(&self.weak_conns),
                    BOOTSTRAP_ALPN,
                );
                list.push(conn.weak_handle());
                return AfterHandshakeOutcome::Accept;
            }
            return AfterHandshakeOutcome::Reject {
                error_code: 403u32.into(),
                reason: b"key authorization unavailable".to_vec(),
            };
        }
        if conn.alpn() != self.alpn && !(self.objects && conn.alpn() == pack_store::ALPN) {
            return AfterHandshakeOutcome::Reject {
                error_code: 400u32.into(),
                reason: b"unsupported ALPN".to_vec(),
            };
        }
        let remote_id = conn.remote_id();
        let dir = self.peers.read().ok();
        let allowed = dir
            .as_ref()
            .is_some_and(|g| g.authorized(remote_id.as_bytes()).is_some());
        if !allowed {
            return AfterHandshakeOutcome::Reject {
                error_code: 403u32.into(),
                reason: b"unauthorized or revoked device".to_vec(),
            };
        }
        if let Ok(mut conns) = self.weak_conns.lock() {
            let list = conns.entry(remote_id).or_default();
            list.retain(|w| w.upgrade().is_some());
            list.push(conn.weak_handle());
        } else {
            return AfterHandshakeOutcome::Reject {
                error_code: 403u32.into(),
                reason: b"session tracking unavailable".to_vec(),
            };
        }
        drop(dir);
        AfterHandshakeOutcome::Accept
    }
}

fn inspect_connection_best_path(conn: &Connection) -> PeerPathKind {
    let paths = conn.paths();
    if let Some(p) = paths.iter().find(|p| p.is_selected()) {
        let rtt_ms = u64::try_from(p.stats().rtt.as_millis()).unwrap_or(0);
        match p.remote_addr() {
            iroh::TransportAddr::Ip(addr) => PeerPathKind::DirectIp {
                addr: *addr,
                rtt_ms,
            },
            iroh::TransportAddr::Relay(url) => PeerPathKind::Relay {
                relay_url: url.to_string(),
                rtt_ms,
            },
            _ => PeerPathKind::Disconnected,
        }
    } else {
        PeerPathKind::Disconnected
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

pub(crate) fn require_direct(conn: &Connection) -> Result<()> {
    if (conn.alpn() == FABRIC_ALPN
        || conn.alpn() == pack_store::ALPN
        || conn.alpn() == crate::peer_keys::KEYS_ALPN
        || conn.alpn() == crate::ingress_peer::INGRESS_ALPN
        || conn.alpn() == crate::group_peer::GROUP_ALPN)
        && conn.close_reason().is_none()
        && matches!(
            inspect_connection_best_path(conn),
            PeerPathKind::DirectIp { .. }
        )
    {
        Ok(())
    } else {
        Err(waiting_direct())
    }
}

#[cfg(test)]
#[path = "ingress_peer/endpoint_tests.rs"]
mod ingress_endpoint_tests;

#[cfg(test)]
mod peer_key_bootstrap_tests {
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
            relay: None,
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
            relay: None,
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

    #[tokio::test]
    async fn keys_alpn_is_rejected_by_bootstrap_even_with_relay_only_candidates()
    -> std::result::Result<(), Box<dyn std::error::Error + Send + Sync>> {
        let agent_id = AgentId::new_v4();
        let root = gleanit_crypto::AccountRootKey::generate()?;
        let a = DeviceIdentity::generate(DeviceId::new_v4())?;
        let b = DeviceIdentity::generate(DeviceId::new_v4())?;
        let mut ring = EpochKeyRing::new_genesis(agent_id, &root, a.public_record())?;
        ring.add_device(&root, b.public_record())?;
        let config = |device: DeviceIdentity| FabricNodeConfig {
            agent_id,
            device,
            epoch_ring: ring.clone(),
            bind_ipv4: Some(([127, 0, 0, 1], 0).into()),
            enable_mdns: false,
            discover_overlay_interfaces: false,
            relay: None,
            local_capabilities: None,
        };
        let na = FabricNode::bind(config(a.clone()), None).await?;
        let nb = FabricNode::bind(config(b.clone()), None).await?;
        let scope = crate::peer_keys::KeyScope {
            authority: [1; 32],
            subject: [2; 32],
            agent_id,
            checkpoint: gleanit_crypto::roster::Checkpoint::default(),
        };
        for (node, peer) in [(&na, b.public_record()), (&nb, a.public_record())] {
            node.install_peer_key_handler(scope.clone(), Arc::new(NoMaterial))?;
            node.install_pairing_permit(crate::peer_keys::PairingPermit::new(
                "ab".repeat(32),
                agent_id,
                peer,
                Instant::now() + Duration::from_secs(30),
            )?)?;
        }
        let relay_only =
            EndpointAddr::new(nb.bootstrap.id()).with_relay_url("https://localhost:1".parse()?);
        assert!(
            na.bootstrap
                .connect(relay_only.clone(), crate::peer_keys::KEYS_ALPN)
                .await
                .is_err()
        );
        assert!(na.open_peer_keys(relay_only).await.is_err());
        // Exercise real QUIC TLS against the bootstrap socket without a client
        // hook: it does not advertise keys, even for an otherwise active member.
        let raw = Endpoint::builder(presets::Minimal)
            .secret_key(SecretKey::from_bytes(a.ed25519_seed()))
            .relay_mode(RelayMode::Disabled)
            .bind()
            .await?;
        assert!(
            raw.connect(nb.bootstrap.addr(), crate::peer_keys::KEYS_ALPN)
                .await
                .is_err()
        );
        raw.close().await;
        na.shutdown().await;
        nb.shutdown().await;
        Ok(())
    }
}

// The future owns only the task handles, endpoints and connection pool, never
// FabricNode or this state Arc. Await it by mutable reference so cancellation of
// a caller preserves both unfinished joins and iroh's non-restartable close.
type NodeCloseFuture = std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>>;

#[derive(Default)]
struct NodeShutdown {
    pending: Option<NodeCloseFuture>,
    finished: bool,
}

/// 真实 `iroh 1.5.0` P2P 加密平面节点。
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
    bootstrap: Endpoint,
    mem_lookup: MemoryLookup,
    peers: Arc<RwLock<AuthorizedPeerDirectory>>,
    weak_conns: Arc<Mutex<BTreeMap<EndpointId, Vec<WeakConnectionHandle>>>>,
    pooled_conns: Arc<Mutex<BTreeMap<EndpointId, Connection>>>,
    overlay_addrs: Vec<SocketAddr>,
    bootstrap_task: Arc<Mutex<Option<tokio::task::JoinHandle<()>>>>,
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
        let secret_key = SecretKey::from_bytes(config.device.ed25519_seed());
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
        let auth_hook = SovereignAuthHook {
            alpn: FABRIC_ALPN,
            objects: objects_enabled,
            keys: Some(keys.clone()),
            ingress: Some(ingress.clone()),
            group: Some(group.clone()),
            peers: Arc::clone(&peers),
            weak_conns: Arc::clone(&weak_conns),
        };
        let mem_lookup = MemoryLookup::new();

        // 使用 presets::Minimal，彻底禁用 n0 官方中继与 n0 Pkarr/DNS！
        let mut net_rep_cfg = NetReportConfig::default();
        net_rep_cfg.captive_portal_check = false;

        let mut builder = Endpoint::builder(presets::Minimal)
            .secret_key(secret_key.clone())
            .alpns(if auth_hook.objects {
                vec![
                    FABRIC_ALPN.to_vec(),
                    pack_store::ALPN.to_vec(),
                    crate::peer_keys::KEYS_ALPN.to_vec(),
                    crate::ingress_peer::INGRESS_ALPN.to_vec(),
                    crate::group_peer::GROUP_ALPN.to_vec(),
                ]
            } else {
                vec![
                    FABRIC_ALPN.to_vec(),
                    crate::peer_keys::KEYS_ALPN.to_vec(),
                    crate::ingress_peer::INGRESS_ALPN.to_vec(),
                    crate::group_peer::GROUP_ALPN.to_vec(),
                ]
            })
            .portmapper_config(PortmapperConfig::Disabled)
            .net_report_config(NetReportConfig::minimal())
            .relay_mode(RelayMode::Disabled)
            .hooks(auth_hook.clone())
            .address_lookup(mem_lookup.clone());

        // QAD uses the data socket's TLS client, independently of bootstrap.
        // Trust the configured CA bundle with normal chain/name verification;
        // without an explicit bundle retain iroh's default embedded roots so
        // direct-only bind does not require an operating-system CA store.
        if let Some(relay) = &config.relay
            && !relay.custom_ca_certs_der.is_empty()
        {
            let data_roots = relay
                .custom_ca_certs_der
                .iter()
                .cloned()
                .map(CertificateDer::from);
            builder = builder.ca_tls_config(CaTlsConfig::custom_roots(data_roots));
        }

        if let Some(bind_addr) = config.bind_ipv4 {
            builder = builder
                .clear_ip_transports()
                .bind_addr(bind_addr)
                .map_err(|e| GleanItError::StorageError {
                    detail: format!("绑定 FabricNode UDP 地址失败 ({bind_addr}): {e}"),
                })?;
        }

        if config.enable_mdns {
            builder = builder.address_lookup(MdnsAddressLookup::builder());
        }

        let mut bootstrap_builder = Endpoint::builder(presets::Minimal)
            .secret_key(secret_key)
            .alpns(vec![BOOTSTRAP_ALPN.to_vec()])
            .portmapper_config(PortmapperConfig::Disabled)
            .net_report_config(net_rep_cfg)
            .hooks(SovereignAuthHook {
                alpn: BOOTSTRAP_ALPN,
                objects: false,
                keys: None,
                ingress: None,
                group: None,
                ..auth_hook
            });
        if let Some(bind_addr) = config.bind_ipv4 {
            bootstrap_builder = bootstrap_builder
                .clear_ip_transports()
                .bind_addr(SocketAddr::new(bind_addr.ip(), 0))
                .map_err(|e| GleanItError::StorageError {
                    detail: e.to_string(),
                })?;
        }
        if let Some(relay_cfg) = &config.relay {
            let relay_url = RelayUrl::from_str(&relay_cfg.relay_url).map_err(|e| {
                GleanItError::StorageError {
                    detail: format!("非法 Hub Relay URL ({}): {e}", relay_cfg.relay_url),
                }
            })?;
            let mut rc =
                RelayConfig::new(relay_url, Some(RelayQuicConfig::new(relay_cfg.qad_port)));
            if let Some(tok) = &relay_cfg.auth_token {
                rc = rc.with_auth_token(tok.clone());
            }
            bootstrap_builder = bootstrap_builder
                .relay_mode(RelayMode::Custom(RelayMap::from(rc)))
                .ca_tls_config(build_ca_tls_config(&relay_cfg.custom_ca_certs_der));
        } else {
            bootstrap_builder = bootstrap_builder.relay_mode(RelayMode::Disabled);
        }

        let endpoint = builder
            .bind()
            .await
            .map_err(|e| GleanItError::StorageError {
                detail: format!("启动 iroh 1.5 Endpoint 失败: {e}"),
            })?;

        let bootstrap = bootstrap_builder
            .bind()
            .await
            .map_err(|e| GleanItError::StorageError {
                detail: e.to_string(),
            })?;
        let mut overlay_addrs = Vec::new();
        if config.discover_overlay_interfaces {
            let bound_v4_port = endpoint
                .bound_sockets()
                .into_iter()
                .find_map(|s| if s.is_ipv4() { Some(s.port()) } else { None })
                .unwrap_or(0);
            overlay_addrs = probe_overlay_ipv4_candidates(bound_v4_port);
            for ext in &overlay_addrs {
                endpoint.add_external_addr(*ext).await;
            }
        }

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
        // The control protocol only emits this node's bounded data-socket hints. It
        // has neither an RPC decoder nor a reference to the application handler.
        let control = bootstrap.clone();
        let data = endpoint.clone();
        let bootstrap_task = tokio::spawn(async move {
            while let Some(incoming) = control.accept().await {
                let candidates: Vec<_> = data.addr().ip_addrs().copied().take(16).collect();
                tokio::spawn(async move {
                    let Ok(conn) = incoming.await else { return };
                    let Ok(mut stream) = conn.open_uni().await else {
                        return;
                    };
                    if write_rpc_frame(&mut stream, &candidates).await.is_ok() {
                        let _ =
                            tokio::time::timeout(Duration::from_secs(5), stream.stopped()).await;
                    }
                });
            }
        });
        let peers_accept = Arc::clone(&peers);
        let weak_accept = Arc::clone(&weak_conns);
        let agent_id = config.agent_id;
        let keys_accept = keys.clone();
        let ingress_accept = ingress.clone();
        let group_accept = group.clone();

        let accept_join = tokio::spawn(async move {
            while let Some(incoming) = ep_accept.accept().await {
                let Ok(accepting) = incoming.accept() else {
                    continue;
                };
                let peers_conn = Arc::clone(&peers_accept);
                let weak_conn = Arc::clone(&weak_accept);
                let handler_conn = rpc_handler.clone();
                let objects = accept_objects.clone();
                let local_cap_clone = local_cap_ann.clone();
                let keys_conn = keys_accept.clone();
                let ingress_conn = ingress_accept.clone();
                let group_conn = group_accept.clone();

                tokio::spawn(async move {
                    let Ok(conn) = accepting.await else {
                        return;
                    };
                    if conn.alpn() == crate::ingress_peer::INGRESS_ALPN {
                        ingress_conn.serve(conn).await;
                        return;
                    }
                    if conn.alpn() == crate::peer_keys::KEYS_ALPN {
                        keys_conn.serve(conn).await;
                        return;
                    }
                    if conn.alpn() == crate::group_peer::GROUP_ALPN {
                        group_conn.serve(conn).await;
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
                    if let Ok(mut wc) = weak_conn.lock() {
                        wc.entry(remote_id).or_default().push(conn.weak_handle());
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
            bootstrap,
            mem_lookup,
            peers,
            weak_conns,
            pooled_conns: Arc::new(Mutex::new(BTreeMap::new())),
            overlay_addrs,
            bootstrap_task: Arc::new(Mutex::new(Some(bootstrap_task))),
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

    /// Direct data candidates only. No bootstrap dial or relay fallback.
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

    /// Direct data candidates only. No bootstrap dial or relay fallback.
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

    /// Configure QAD on the already-bound, relay-disabled data socket.
    ///
    /// In iroh 1.5, `insert_relay` updates the net-report map without creating a
    /// relay transport. Keep `RelayMode::Disabled` at bind time: even an empty
    /// `Custom` map would create a transport capable of carrying payloads.
    /// This schedules discovery; it does not imply a successful probe or dial.
    pub async fn configure_data_qad(&self, url: &str, port: u16) -> Result<()> {
        let invalid = || GleanItError::StorageError {
            detail: String::from("数据 QAD 要求 HTTPS URL、无用户信息/查询/片段及非零端口"),
        };
        let parsed = reqwest::Url::parse(url).map_err(|_| invalid())?;
        // The URL parser normalizes empty userinfo away, so also check authority.
        let authority = url
            .split_once("://")
            .and_then(|(_, rest)| rest.split(['/', '?', '#']).next())
            .ok_or_else(invalid)?;
        if parsed.scheme() != "https"
            || parsed.host_str().is_none()
            || !parsed.username().is_empty()
            || parsed.password().is_some()
            || authority.is_empty()
            || authority
                .chars()
                .any(|c| c == '@' || c == '\\' || c.is_ascii_whitespace())
            || parsed.query().is_some()
            || parsed.fragment().is_some()
            || parsed.port() == Some(0)
            || port == 0
        {
            return Err(invalid());
        }
        if self.endpoint.is_closed() {
            return Err(GleanItError::StorageError {
                detail: String::from("数据 QAD endpoint 已关闭"),
            });
        }
        let relay_url = RelayUrl::from(parsed);
        let config = RelayConfig::new(relay_url.clone(), Some(RelayQuicConfig::new(port)));
        self.endpoint
            .insert_relay(relay_url, Arc::new(config))
            .await;
        Ok(())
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

    #[must_use]
    pub fn discovered_overlay_addrs(&self) -> &[SocketAddr] {
        &self.overlay_addrs
    }

    pub fn register_peer_addr(&self, addr: EndpointAddr) {
        let data = addr
            .ip_addrs()
            .fold(EndpointAddr::new(addr.id), |a, ip| a.with_ip_addr(*ip));
        self.mem_lookup.add_endpoint_info(EndpointInfo::from(data));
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
        }
    }

    pub async fn wait_online(&self, timeout: Duration) -> Result<()> {
        tokio::time::timeout(timeout, self.bootstrap.online())
            .await
            .map_err(|_| GleanItError::StorageError {
                detail: format!("等待 FabricNode 连接到 Go Hub 中继超时 ({timeout:?})"),
            })
    }

    /// Wait for the bootstrap socket's QAD report (not the data socket).
    pub async fn wait_for_qad_global_v4(&self, timeout: Duration) -> Result<QadReportSnapshot> {
        Self::wait_for_endpoint_qad_global_v4(&self.bootstrap, timeout, "bootstrap").await
    }

    /// Wait for the data socket's QAD report after `configure_data_qad`.
    /// `preferred_relay` is net-report metadata, never a payload transport.
    pub async fn wait_for_data_qad_global_v4(
        &self,
        timeout: Duration,
    ) -> Result<QadReportSnapshot> {
        Self::wait_for_endpoint_qad_global_v4(&self.endpoint, timeout, "data").await
    }

    async fn wait_for_endpoint_qad_global_v4(
        endpoint: &Endpoint,
        timeout: Duration,
        plane: &str,
    ) -> Result<QadReportSnapshot> {
        let mut watcher = endpoint.net_report();
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(rep) = watcher.get()
                && rep.udp_v4
                && rep.global_v4.is_some()
            {
                return Ok(QadReportSnapshot {
                    udp_v4: rep.udp_v4,
                    global_v4: rep.global_v4,
                    preferred_relay: rep.preferred_relay.map(|u| u.to_string()),
                });
            }
            let now = Instant::now();
            if now >= deadline {
                return Err(GleanItError::StorageError {
                    detail: format!("等待 {plane} `/iroh-qad/0` 探测 global_v4 超时 ({timeout:?})"),
                });
            }
            let rem = deadline.saturating_duration_since(now);
            let _ =
                tokio::time::timeout(rem.min(Duration::from_millis(200)), watcher.updated()).await;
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
            diagnostic.stage(match inspect_connection_best_path(existing) {
                PeerPathKind::DirectIp { .. } => "POOL_DIRECT_IP",
                PeerPathKind::Disconnected => "POOL_DISCONNECTED",
                PeerPathKind::Relay { .. } => "POOL_NOT_DIRECT",
            });
            diagnostic.end("OK");
            return Ok(existing.clone());
        }
        let mut data_addr = peer_addr
            .ip_addrs()
            .fold(EndpointAddr::new(remote_id), |a, ip| a.with_ip_addr(*ip));
        if data_addr.ip_addrs().next().is_none() && peer_addr.relay_urls().next().is_some() {
            diagnostic.stage("DISCOVERY_BOOTSTRAP");
            let control = self
                .bootstrap
                .connect(peer_addr, BOOTSTRAP_ALPN)
                .await
                .map_err(|_| waiting_direct())?;
            let mut recv = control.accept_uni().await.map_err(|_| waiting_direct())?;
            let frame = recv.read_to_end(2048).await.map_err(|_| waiting_direct())?;
            let (len, body) = frame.split_at_checked(4).ok_or_else(waiting_direct)?;
            let expected = u32::try_from(body.len()).map_err(|_| waiting_direct())?;
            if len != expected.to_be_bytes() {
                return Err(waiting_direct());
            }
            let hints: Vec<SocketAddr> =
                serde_json::from_slice(body).map_err(|_| waiting_direct())?;
            for ip in hints.into_iter().take(16) {
                data_addr = data_addr.with_ip_addr(ip);
            }
        }
        diagnostic.stage("DIRECT_CONNECT");
        let conn = self
            .endpoint
            .connect(data_addr, FABRIC_ALPN)
            .await
            .map_err(|_| waiting_direct())?;
        while require_direct(&conn).is_err() {
            diagnostic.stage("WAIT_DIRECT_IP");
            if conn.close_reason().is_some() {
                diagnostic.end("DISCONNECTED");
                return Err(waiting_direct());
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        diagnostic.stage("DIRECT_IP");
        if let Ok(mut pool) = self.pooled_conns.lock() {
            pool.insert(remote_id, conn.clone());
        }
        diagnostic.end("OK");
        Ok(conn)
    }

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
                    detail: format!("等待对等节点 {peer_id} 升级为直连 QUIC IP 路径超时"),
                });
            }
            tokio::time::sleep(Duration::from_millis(40)).await;
        }
    }

    fn current_direct_addr_for(&self, peer_id: EndpointId) -> Option<SocketAddr> {
        if let Ok(pool) = self.pooled_conns.lock()
            && let Some(conn) = pool.get(&peer_id)
            && conn.close_reason().is_none()
            && let PeerPathKind::DirectIp { addr, .. } = inspect_connection_best_path(conn)
        {
            return Some(addr);
        }
        if let Ok(wc) = self.weak_conns.lock()
            && let Some(handles) = wc.get(&peer_id)
        {
            for h in handles {
                if let Some(conn) = h.upgrade()
                    && conn.alpn() == FABRIC_ALPN
                    && conn.close_reason().is_none()
                    && let PeerPathKind::DirectIp { addr, .. } = inspect_connection_best_path(&conn)
                {
                    return Some(addr);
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
                        detail: format!("打开 iroh 双向流失败: {e}"),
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
                    detail: format!("读取 iroh RPC 响应长度失败（连接可能被对端授权拦截）: {e}"),
                })?;
            let resp_len = u32::from_be_bytes(len_buf) as usize;
            if resp_len == 0 || resp_len > MAX_FABRIC_RPC_BYTES {
                return Err(GleanItError::SerializationError {
                    detail: format!("远端 iroh RPC 响应长度非法: {resp_len}"),
                });
            }
            let mut resp_bytes = vec![0u8; resp_len];
            recv.read_exact(&mut resp_bytes)
                .await
                .map_err(|e| GleanItError::StorageError {
                    detail: format!("读取 iroh RPC 响应载荷失败: {e}"),
                })?;
            require_direct(conn)?;
            let wire: Wire<FabricRpcResponse> =
                serde_json::from_slice(&resp_bytes).map_err(|e| {
                    GleanItError::SerializationError {
                        detail: format!("解析 iroh RPC 响应 JSON 失败: {e}"),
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

    /// Remote discovery cannot add dial targets or change a device's authenticated key.
    pub fn mesh_targets(&self, discovered: &[FabricPeerEndpoint]) -> Result<Vec<EndpointAddr>> {
        self.peer_statuses()
            .into_iter()
            .map(|peer| {
                let id = EndpointId::from_str(&peer.endpoint_id_hex)
                    .map_err(|e| GleanItError::invalid_id("EndpointId", e.to_string()))?;
                let mut addr = EndpointAddr::new(id);
                if let PeerPathKind::DirectIp { addr: ip, .. } = peer.path {
                    addr = addr.with_ip_addr(ip);
                } else if let Some(relay) = discovered
                    .iter()
                    .find(|hint| {
                        hint.device_id == peer.device_id
                            && hint.endpoint_id_hex == peer.endpoint_id_hex
                    })
                    .and_then(|hint| hint.relay_url.as_deref())
                    .and_then(|raw| raw.parse().ok())
                {
                    addr = addr.with_relay_url(relay);
                }
                Ok(addr)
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

    /// Join this node's accept loops and gracefully close both QUIC endpoints.
    /// Outstanding QAD/peer connections retain their protocol close/drain budget;
    /// this is not a sub-second cancellation API. Drop all node/endpoint clones
    /// afterwards to release the underlying UDP sockets.
    /// Concurrent callers share completion; cancelling a waiter preserves the
    /// unfinished shutdown so another caller can resume it without skipping work.
    pub async fn shutdown(&self) {
        let mut state = self.shutdown.lock().await;
        if state.finished {
            return;
        }
        let pending = state.pending.get_or_insert_with(|| {
            let tasks = [&self.bootstrap_task, &self.accept_task]
                .into_iter()
                .filter_map(|slot| {
                    // Even a poisoned slot still owns its join obligation.
                    slot.lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .take()
                })
                .collect::<Vec<_>>();
            for task in &tasks {
                task.abort();
            }
            let data = self.endpoint.clone();
            let bootstrap = self.bootstrap.clone();
            let pool = self.pooled_conns.clone();
            Box::pin(async move {
                for task in tasks {
                    match task.await {
                        Ok(()) => (),
                        Err(error) if error.is_cancelled() => (), // requested above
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
                tokio::join!(data.close(), bootstrap.close());
            })
        });
        pending.as_mut().await;
        state.pending = None;
        state.finished = true;
    }
}

#[cfg(test)]
mod node_shutdown_tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};

    type TestResult = std::result::Result<(), Box<dyn std::error::Error + Send + Sync>>;

    fn config() -> Result<FabricNodeConfig> {
        let agent_id = AgentId::new_v4();
        let device = DeviceIdentity::generate(DeviceId::new_v4())?;
        let root = AccountRootKey::generate()?;
        Ok(FabricNodeConfig {
            agent_id,
            epoch_ring: EpochKeyRing::new_genesis(agent_id, &root, device.public_record())?,
            device,
            // Same default-node flags as RegistryDirect::bind; all service addresses
            // below are fixture-owned loopback sockets, never production/home data.
            bind_ipv4: None,
            enable_mdns: true,
            discover_overlay_interfaces: true,
            relay: None,
            local_capabilities: None,
        })
    }

    fn take_tasks(node: &FabricNode) -> Vec<tokio::task::JoinHandle<()>> {
        [&node.bootstrap_task, &node.accept_task]
            .into_iter()
            .filter_map(|slot| slot.lock().ok()?.take())
            .collect()
    }

    /// Diagnostic matrix, deliberately not a <1s acceptance assertion. QAD uses
    /// the dependency's unchanged 999ms close timer. Observe actual UDP probes
    /// before timing close; no sleep-based assumption that QAD has started.
    #[tokio::test]
    async fn node_shutdown_qad_segments() -> TestResult {
        for (label, bootstrap_qad, data_qad, join_tasks) in [
            ("no_qad_abort", false, false, false),
            ("bootstrap_qad_abort", true, false, false),
            ("data_qad_abort", false, true, false),
            ("default_both_abort", true, true, false),
            ("default_both_join", true, true, true),
            ("default_public_shutdown", true, true, true),
        ] {
            // Hold both ports open without replying, like the account fixture's
            // non-answering QAD socket. This avoids ICMP errors shortening QUIC.
            let qad = tokio::net::UdpSocket::bind("127.0.0.1:0").await?;
            let https = std::net::TcpListener::bind("127.0.0.1:0")?;
            let url = format!("https://127.0.0.1:{}", https.local_addr()?.port());
            let port = qad.local_addr()?.port();
            let mut cfg = config()?;
            if bootstrap_qad {
                cfg.relay = Some(FabricRelaySettings {
                    relay_url: url.clone(),
                    qad_port: port,
                    auth_token: None,
                    custom_ca_certs_der: vec![],
                });
            }
            let node = FabricNode::bind(cfg, None).await?;
            if data_qad {
                node.configure_data_qad(&url, port).await?;
            }
            let mut data_seen = !data_qad;
            let mut bootstrap_seen = !bootstrap_qad;
            tokio::time::timeout(Duration::from_secs(5), async {
                let mut bytes = [0; 2048];
                while !data_seen || !bootstrap_seen {
                    let (_, source) = qad.recv_from(&mut bytes).await?;
                    data_seen |= node
                        .endpoint
                        .bound_sockets()
                        .iter()
                        .any(|s| s.port() == source.port());
                    bootstrap_seen |= node
                        .bootstrap
                        .bound_sockets()
                        .iter()
                        .any(|s| s.port() == source.port());
                }
                Ok::<_, std::io::Error>(())
            })
            .await??;
            let started = Instant::now();
            if label == "default_public_shutdown" {
                tokio::time::timeout(Duration::from_secs(6), node.shutdown()).await?;
                eprintln!(
                    "node-close case={label} total_us={}",
                    started.elapsed().as_micros()
                );
                assert!(node.endpoint.is_closed() && node.bootstrap.is_closed());
                drop(node);
                continue;
            }
            let tasks = take_tasks(&node);
            for task in &tasks {
                task.abort();
            }
            let finished_at_abort = tasks.iter().filter(|t| t.is_finished()).count();
            let mut tasks = Some(tasks);
            if join_tasks {
                for task in tasks.take().into_iter().flatten() {
                    let _ = task.await;
                }
            }
            let abort_join = started.elapsed();
            let (data, bootstrap) = tokio::time::timeout(Duration::from_secs(6), async {
                tokio::join!(
                    async {
                        let t = Instant::now();
                        node.endpoint.close().await;
                        t.elapsed()
                    },
                    async {
                        let t = Instant::now();
                        node.bootstrap.close().await;
                        t.elapsed()
                    },
                )
            })
            .await?;
            let total = started.elapsed();
            let finished_after_close = tasks
                .as_ref()
                .map(|ts| ts.iter().filter(|t| t.is_finished()).count());
            // Also join the diagnostic abort-only handles; the test leaves no tasks.
            for task in tasks.into_iter().flatten() {
                let _ = task.await;
            }
            assert!(node.endpoint.is_closed() && node.bootstrap.is_closed());
            eprintln!(
                "node-close case={label} abort_join_us={} data_us={} bootstrap_us={} total_us={} tasks_finished_at_abort={finished_at_abort} tasks_finished_after_close={finished_after_close:?}",
                abort_join.as_micros(),
                data.as_micros(),
                bootstrap.as_micros(),
                total.as_micros()
            );
            drop(node);
        }
        Ok(())
    }

    struct DropBarrier {
        entered: Arc<tokio::sync::Notify>,
        gate: Arc<(Mutex<bool>, std::sync::Condvar)>,
        finished: Arc<AtomicBool>,
    }
    impl Drop for DropBarrier {
        fn drop(&mut self) {
            self.entered.notify_one();
            if let Ok(guard) = self.gate.0.lock() {
                let _ = self
                    .gate
                    .1
                    .wait_timeout_while(guard, Duration::from_secs(3), |released| !*released);
            }
            self.finished.store(true, Ordering::SeqCst);
        }
    }

    /// Task cancellation is asynchronous. Shutdown must not report completion
    /// before destructors release the accept loop's owned resources/clones.
    #[tokio::test(flavor = "multi_thread", worker_threads = 3)]
    async fn node_shutdown_joins_aborted_accept_task_before_returning() -> TestResult {
        let mut cfg = config()?;
        cfg.enable_mdns = false;
        cfg.discover_overlay_interfaces = false;
        let node = FabricNode::bind(cfg, None).await?;
        for task in take_tasks(&node) {
            task.abort();
            let _ = task.await;
        }
        let entered = Arc::new(tokio::sync::Notify::new());
        let gate = Arc::new((Mutex::new(false), std::sync::Condvar::new()));
        let finished = Arc::new(AtomicBool::new(false));
        let barrier = DropBarrier {
            entered: entered.clone(),
            gate: gate.clone(),
            finished: finished.clone(),
        };
        let (ready, started) = tokio::sync::oneshot::channel();
        let task = tokio::spawn(async move {
            let _guard = barrier;
            let _ = ready.send(());
            std::future::pending::<()>().await;
        });
        started.await?;
        *node.accept_task.lock().map_err(|_| "accept task lock")? = Some(task);
        let closing = node.clone();
        let mut shutdown = tokio::spawn(async move {
            closing.shutdown().await;
        });
        tokio::time::timeout(Duration::from_secs(2), entered.notified()).await?;
        let returned_before_release =
            tokio::time::timeout(Duration::from_millis(100), &mut shutdown)
                .await
                .is_ok();
        *gate.0.lock().map_err(|_| "drop gate")? = true;
        gate.1.notify_all();
        if !returned_before_release {
            tokio::time::timeout(Duration::from_secs(2), shutdown).await??;
        }
        assert!(
            !returned_before_release,
            "shutdown returned before an aborted accept task released its resources"
        );
        assert!(finished.load(Ordering::SeqCst));
        Ok(())
    }

    #[tokio::test]
    async fn node_shutdown_closes_endpoints_but_udp_release_requires_last_clone_drop() -> TestResult
    {
        let mut cfg = config()?;
        cfg.bind_ipv4 = Some(([127, 0, 0, 1], 0).into());
        cfg.enable_mdns = false;
        cfg.discover_overlay_interfaces = false;
        let node = FabricNode::bind(cfg, None).await?;
        let retained = node.clone();
        let sockets: Vec<_> = node
            .endpoint
            .bound_sockets()
            .into_iter()
            .chain(node.bootstrap.bound_sockets())
            .collect();
        assert_eq!(sockets.len(), 2);
        node.shutdown().await;
        assert!(node.endpoint.is_closed() && node.bootstrap.is_closed());
        assert!(
            sockets
                .iter()
                .all(|s| std::net::UdpSocket::bind(s).is_err())
        );
        drop(node);
        assert!(
            sockets
                .iter()
                .all(|s| std::net::UdpSocket::bind(s).is_err())
        );
        drop(retained);
        // Assert real socket release, not merely is_closed or a detached close task.
        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                if sockets.iter().all(|s| std::net::UdpSocket::bind(s).is_ok()) {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await?;
        Ok(())
    }

    struct BlockingHandler {
        _drop_barrier: DropBarrier,
    }
    impl FabricRpcHandler for BlockingHandler {
        fn handle_rpc(&self, _: DeviceId, _: FabricRpcRequest) -> FabricRpcResponse {
            FabricRpcResponse::Error {
                code: "FIXTURE_UNUSED".into(),
                detail: "shutdown fixture never handles RPC".into(),
            }
        }
    }

    // Public API reproduction: the real accept loop owns the sole handler Arc.
    // No task handle replacement or simulated endpoint close is involved.
    async fn shutdown_waiters_share_handler_drain(cancel_first: bool) -> TestResult {
        let mut cfg = config()?;
        cfg.enable_mdns = false;
        cfg.discover_overlay_interfaces = false;
        let entered = Arc::new(tokio::sync::Notify::new());
        let gate = Arc::new((Mutex::new(false), std::sync::Condvar::new()));
        let finished = Arc::new(AtomicBool::new(false));
        let node = FabricNode::bind(
            cfg,
            Some(Arc::new(BlockingHandler {
                _drop_barrier: DropBarrier {
                    entered: entered.clone(),
                    gate: gate.clone(),
                    finished: finished.clone(),
                },
            })),
        )
        .await?;
        let closing = node.clone();
        let mut first = tokio::spawn(async move {
            closing.shutdown().await;
        });
        tokio::time::timeout(Duration::from_secs(2), entered.notified()).await?;
        if cancel_first {
            first.abort();
            assert!(
                tokio::time::timeout(Duration::from_secs(2), &mut first)
                    .await?
                    .is_err_and(|e| e.is_cancelled())
            );
        }
        let closing = node.clone();
        let mut second = tokio::spawn(async move {
            closing.shutdown().await;
        });
        let second_returned = tokio::time::timeout(Duration::from_millis(100), &mut second)
            .await
            .is_ok();
        let drop_finished_at_return = finished.load(Ordering::SeqCst);
        // Always release and join before asserting, including on the RED path.
        *gate.0.lock().map_err(|_| "drop gate")? = true;
        gate.1.notify_all();
        if !cancel_first {
            tokio::time::timeout(Duration::from_secs(2), first).await??;
        }
        if !second_returned {
            tokio::time::timeout(Duration::from_secs(2), second).await??;
        }
        tokio::time::timeout(Duration::from_secs(2), async {
            while !finished.load(Ordering::SeqCst) {
                tokio::task::yield_now().await;
            }
        })
        .await?;
        assert!(
            !second_returned,
            "second shutdown returned before handler destruction; cancel_first={cancel_first} handler_drop_finished={drop_finished_at_return}"
        );
        assert!(node.endpoint.is_closed() && node.bootstrap.is_closed());
        node.shutdown().await; // completed state is reusable, not a consumed future
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn node_shutdown_concurrent_second_waits_for_handler_drop() -> TestResult {
        shutdown_waiters_share_handler_drain(false).await
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn node_shutdown_cancel_first_then_retry_waits_for_handler_drop() -> TestResult {
        shutdown_waiters_share_handler_drain(true).await
    }

    #[tokio::test]
    async fn node_shutdown_cancel_during_qad_close_resumes_actual_close() -> TestResult {
        let qad = tokio::net::UdpSocket::bind("127.0.0.1:0").await?;
        let https = std::net::TcpListener::bind("127.0.0.1:0")?;
        let url = format!("https://127.0.0.1:{}", https.local_addr()?.port());
        let mut cfg = config()?;
        cfg.enable_mdns = false;
        cfg.discover_overlay_interfaces = false;
        let node = FabricNode::bind(cfg, None).await?;
        node.configure_data_qad(&url, qad.local_addr()?.port())
            .await?;
        tokio::time::timeout(Duration::from_secs(5), qad.recv_from(&mut [0; 2048])).await??;
        // iroh's closed notification signals at_close_start, before its drain.
        let close_started = node.endpoint.closed();
        let closing = node.clone();
        let first = tokio::spawn(async move {
            closing.shutdown().await;
        });
        tokio::time::timeout(Duration::from_secs(2), close_started).await?;
        assert!(!node.endpoint.is_closed());
        first.abort();
        assert!(first.await.is_err_and(|e| e.is_cancelled()));
        tokio::time::timeout(Duration::from_secs(5), node.shutdown()).await?;
        assert!(node.endpoint.is_closed() && node.bootstrap.is_closed());
        node.shutdown().await;
        Ok(())
    }
}

async fn write_rpc_frame<T: Serialize>(
    send: &mut iroh::endpoint::SendStream,
    msg: &T,
) -> Result<()> {
    let payload = serde_json::to_vec(msg).map_err(|e| GleanItError::SerializationError {
        detail: format!("编码 iroh RPC 帧失败: {e}"),
    })?;
    let len_u32 = u32::try_from(payload.len()).map_err(|_| GleanItError::SerializationError {
        detail: String::from("iroh RPC 帧超过 u32 上限"),
    })?;
    send.write_all(&len_u32.to_be_bytes())
        .await
        .map_err(|e| GleanItError::StorageError {
            detail: format!("写入 iroh 流长度头失败: {e}"),
        })?;
    send.write_all(&payload)
        .await
        .map_err(|e| GleanItError::StorageError {
            detail: format!("写入 iroh 流消息体失败: {e}"),
        })?;
    send.finish().map_err(|e| GleanItError::StorageError {
        detail: format!("关闭 iroh 发送流失败: {e}"),
    })?;
    Ok(())
}

/// `gleanit-hub` CAS 见证租约响应记录。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LeaseWitnessRecord {
    pub agent_id: AgentId,
    pub holder_device_id: String,
    pub witness_epoch: u64,
    pub expires_at_ms: i64,
    pub updated_at_ms: i64,
}

/// Hub 的元信息：版本、要求的最低客户端版本与公告。
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HubMeta {
    #[serde(default)]
    pub server_version: String,
    #[serde(default)]
    pub min_client_version: String,
    #[serde(default)]
    pub announcement: String,
}

/// `gleanit-hub` 认证会话信息。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HubAuthSession {
    pub session_token: String,
    pub account_id: String,
    pub agent_id: AgentId,
    pub device_id: DeviceId,
}

/// 已授权设备在 Hub 上的 P2P 拨号发现记录（`endpoint_id_hex` 即设备 Ed25519 公钥，零明文/零记忆内容）。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FabricPeerEndpoint {
    pub device_id: DeviceId,
    pub endpoint_id_hex: String,
    pub relay_url: Option<String>,
}

/// `/v1/pair/initiate` 响应。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairInitiateResponse {
    pub pairing_id: String,
    pub short_code: String,
    pub expires_at_ms: i64,
}

/// `/v1/pair/approve` 成功后由本机签发的 Slot 2 X-Wing HPKE 信封快照（供 `glit pair approve` 展示）。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairHpkeBundle {
    pub pairing_id: String,
    pub agent_id: AgentId,
    pub joiner_device_id: DeviceId,
    pub slot2_aad_utf8: String,
    pub slot2_nonce_hex: String,
    pub slot2_ciphertext_hex: String,
    pub slot2_hpke_enc_hex: String,
}

/// `/v1/pair/{pairing_id}` 状态查询响应。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairStatusResponse {
    pub pairing_id: String,
    pub agent_id: AgentId,
    pub new_device_id: String,
    pub new_device_ed25519_hex: String,
    pub new_device_xwing_pk_hex: String,
    pub expires_at_ms: i64,
}

/// `HubClient` 连接配置。
#[derive(Clone, Debug)]
pub struct HubClientConfig {
    pub base_url: String,
    pub session_token: Option<String>,
    pub custom_ca_certs_der: Vec<Vec<u8>>,
}

/// 面向 Go `gleanit-hub` 的零知识 HTTPS 客户端。
#[derive(Clone)]
pub struct HubClient {
    config: HubClientConfig,
    http: reqwest::Client,
}

impl HubClient {
    pub fn new(config: HubClientConfig) -> Result<Self> {
        let tls_cfg = build_rustls_client_config(&config.custom_ca_certs_der)?;
        let http = reqwest::Client::builder()
            .tls_backend_preconfigured(tls_cfg)
            .redirect(reqwest::redirect::Policy::none())
            .no_proxy()
            .timeout(Duration::from_secs(20))
            .build()
            .map_err(|e| GleanItError::StorageError {
                detail: format!("构造 HubClient HTTP 客户端失败: {e}"),
            })?;
        let mut normalized = config;
        normalized.base_url = normalized.base_url.trim_end_matches('/').to_owned();
        Ok(Self {
            config: normalized,
            http,
        })
    }

    #[must_use]
    pub fn base_url(&self) -> &str {
        &self.config.base_url
    }

    #[must_use]
    pub fn session_token(&self) -> Option<&str> {
        self.config.session_token.as_deref()
    }

    #[must_use]
    pub fn with_session_token(&self, token: impl Into<String>) -> Self {
        let mut next = self.clone();
        next.config.session_token = Some(token.into());
        next
    }

    fn require_token(&self) -> Result<&str> {
        self.config
            .session_token
            .as_deref()
            .filter(|t| !t.is_empty())
            .ok_or_else(|| GleanItError::CredentialRejected {
                detail: String::from(
                    "HubClient 尚未配置 session_token，请先执行 glit login 或 glit pair",
                ),
            })
    }

    fn parse_hub_error(status: reqwest::StatusCode, raw: &[u8]) -> GleanItError {
        if let Ok(val) = serde_json::from_slice::<serde_json::Value>(raw) {
            let code = val.get("code").and_then(|v| v.as_str()).unwrap_or("");
            let detail = val
                .get("detail")
                .and_then(|v| v.as_str())
                .unwrap_or("hub request error")
                .to_owned();
            match code {
                "STALE_LEASE_EPOCH" => {
                    let provided = val.get("provided").and_then(|v| v.as_u64()).unwrap_or(0);
                    let current = val.get("current").and_then(|v| v.as_u64()).unwrap_or(0);
                    return GleanItError::StaleLeaseEpoch { provided, current };
                }
                "CLOCK_DRIFT_EXCEEDED" => {
                    return GleanItError::ClockDriftExceeded {
                        remote_wall_ms: val
                            .get("remote_wall_ms")
                            .and_then(|v| v.as_u64())
                            .unwrap_or(0),
                        local_wall_ms: val
                            .get("local_wall_ms")
                            .and_then(|v| v.as_u64())
                            .unwrap_or(0),
                        max_drift_ms: val
                            .get("max_drift_ms")
                            .and_then(|v| v.as_u64())
                            .unwrap_or(300_000),
                    };
                }
                "CREDENTIAL_REJECTED" => {
                    return GleanItError::CredentialRejected { detail };
                }
                "PERMISSION_DENIED" => {
                    return GleanItError::PermissionDenied { detail };
                }
                "INTEGRITY_VIOLATION" => {
                    return GleanItError::IntegrityViolation { detail };
                }
                "WATERMARK_CONFLICT" => {
                    // 保留 Hub 给出的真实序号；缺省时也要落到类型化错误而不是 StorageError。
                    let last_seen_seq = val
                        .get("last_seen_seq")
                        .and_then(serde_json::Value::as_u64)
                        .unwrap_or(0);
                    let head_seq = val
                        .get("head_group_seq")
                        .or_else(|| val.get("head_seq"))
                        .and_then(serde_json::Value::as_u64)
                        .unwrap_or(0);
                    return GleanItError::WatermarkConflict {
                        last_seen_seq,
                        head_seq,
                    };
                }
                _ => {}
            }
        }
        let fallback = format!("HTTP {status}: {}", String::from_utf8_lossy(raw));
        if status.as_u16() == 401 {
            GleanItError::CredentialRejected { detail: fallback }
        } else if status.as_u16() == 403 {
            GleanItError::PermissionDenied { detail: fallback }
        } else {
            GleanItError::StorageError { detail: fallback }
        }
    }

    /// 使用 EdDSA (`COSE alg = -8`) WebAuthn + Slot 1 (`PasskeyPrf`) 在零知识 Hub 上完成初始主权 Agent 注册引导。
    pub async fn register_agent_with_eddsa_passkey(
        &self,
        agent_id: AgentId,
        device: &DeviceIdentity,
        root_key: &AccountRootKey,
    ) -> Result<HubAuthSession> {
        let root_vk = root_key.verifying_key_bytes()?;
        let begin_body = serde_json::json!({
            "agent_id": agent_id.to_string(),
            "device_id": device.device_id().to_string(),
            "root_verifying_key_hex": hex_encode(&root_vk),
            "device_ed25519_pubkey_hex": hex_encode(device.ed25519_public_key()),
            "device_xwing_pubkey_hex": hex_encode(device.xwing_public_key()),
        });

        let begin_resp = self
            .http
            .post(format!(
                "{}/v1/auth/passkey/register/begin",
                self.config.base_url
            ))
            .json(&begin_body)
            .send()
            .await
            .map_err(|e| GleanItError::StorageError {
                detail: format!("passkey/register/begin 网络错误: {e}"),
            })?;
        let begin_status = begin_resp.status();
        let begin_raw = begin_resp
            .bytes()
            .await
            .map_err(|e| GleanItError::StorageError {
                detail: e.to_string(),
            })?;
        if !begin_status.is_success() {
            return Err(Self::parse_hub_error(begin_status, &begin_raw));
        }
        let begin_json: serde_json::Value =
            serde_json::from_slice(&begin_raw).map_err(|e| GleanItError::SerializationError {
                detail: e.to_string(),
            })?;
        let challenge_id = begin_json["challenge_id"].as_str().ok_or_else(|| {
            GleanItError::SerializationError {
                detail: String::from("缺少 challenge_id"),
            }
        })?;
        let challenge_b64 = begin_json["challenge_b64"].as_str().ok_or_else(|| {
            GleanItError::SerializationError {
                detail: String::from("缺少 challenge_b64"),
            }
        })?;
        let rp_id = begin_json["rp_id"].as_str().unwrap_or("localhost");

        let mut cred_seed = [0u8; 32];
        let mut cred_id_bytes = [0u8; 16];
        let mut prf_out = [0u8; 32];
        OsRng.fill_bytes(&mut cred_seed);
        OsRng.fill_bytes(&mut cred_id_bytes);
        OsRng.fill_bytes(&mut prf_out);
        let cred_sk = SigningKey::from_bytes(&cred_seed);
        let cred_pk = cred_sk.verifying_key().to_bytes();

        let origin = self.config.base_url.clone();
        let client_data = serde_json::json!({
            "type": "webauthn.create",
            "challenge": challenge_b64,
            "origin": origin,
            "crossOrigin": false,
        });
        let client_data_bytes =
            serde_json::to_vec(&client_data).map_err(|e| GleanItError::SerializationError {
                detail: e.to_string(),
            })?;
        let rp_hash = Sha256::digest(rp_id.as_bytes());
        let mut auth_data = Vec::with_capacity(37);
        auth_data.extend_from_slice(&rp_hash);
        auth_data.push(0x05); // UP | UV
        auth_data.extend_from_slice(&1u32.to_be_bytes());

        let cd_hash = Sha256::digest(&client_data_bytes);
        let mut signed_msg = Vec::with_capacity(37 + 32);
        signed_msg.extend_from_slice(&auth_data);
        signed_msg.extend_from_slice(&cd_hash);
        let webauthn_sig = cred_sk.sign(&signed_msg).to_bytes();

        let wrapped_slot1: WrappedRootKeySlot =
            root_key.wrap_with_passkey_prf(agent_id, &prf_out)?;
        let finish_body = serde_json::json!({
            "challenge_id": challenge_id,
            "credential_id": hex_encode(&cred_id_bytes),
            "alg": -8,
            "public_key_hex": hex_encode(&cred_pk),
            "client_data_json_b64": base64url_nopad_encode(&client_data_bytes),
            "authenticator_data_b64": base64url_nopad_encode(&auth_data),
            "signature_b64": base64url_nopad_encode(&webauthn_sig),
            "slot1_envelope": {
                "agent_id": agent_id.to_string(),
                "slot": "passkey_prf",
                "aad_utf8": wrapped_slot1.aad_utf8,
                "nonce_hex": hex_encode(&wrapped_slot1.nonce),
                "ciphertext_hex": hex_encode(&wrapped_slot1.ciphertext),
            }
        });

        let fin_resp = self
            .http
            .post(format!(
                "{}/v1/auth/passkey/register/finish",
                self.config.base_url
            ))
            .json(&finish_body)
            .send()
            .await
            .map_err(|e| GleanItError::StorageError {
                detail: format!("passkey/register/finish 网络错误: {e}"),
            })?;
        let fin_status = fin_resp.status();
        let fin_raw = fin_resp
            .bytes()
            .await
            .map_err(|e| GleanItError::StorageError {
                detail: e.to_string(),
            })?;
        if !fin_status.is_success() {
            return Err(Self::parse_hub_error(fin_status, &fin_raw));
        }
        serde_json::from_slice(&fin_raw).map_err(|e| GleanItError::SerializationError {
            detail: format!("解析注册会话响应失败: {e}"),
        })
    }

    /// 注册 RFC 9807 `OPAQUE-Ristretto255-SHA512` 零知识 PIN 并写入 Slot 4 根密钥信封。
    pub async fn register_opaque_pin(
        &self,
        agent_id: AgentId,
        pin: &[u8],
        root_key: &AccountRootKey,
    ) -> Result<()> {
        let tok = self.require_token()?;
        let (blind_scalar, _) = opaque_random_scalar_and_point();
        let blinded = opaque_oprf_blind_deterministic(pin, &blind_scalar)?;

        let init_resp = self
            .http
            .post(format!(
                "{}/v1/auth/opaque/register/init",
                self.config.base_url
            ))
            .bearer_auth(tok)
            .json(&serde_json::json!({
                "agent_id": agent_id.to_string(),
                "blinded_element_hex": hex_encode(&blinded),
            }))
            .send()
            .await
            .map_err(|e| GleanItError::StorageError {
                detail: format!("opaque/register/init 网络错误: {e}"),
            })?;
        let init_st = init_resp.status();
        let init_raw = init_resp
            .bytes()
            .await
            .map_err(|e| GleanItError::StorageError {
                detail: e.to_string(),
            })?;
        if !init_st.is_success() {
            return Err(Self::parse_hub_error(init_st, &init_raw));
        }
        let init_json: serde_json::Value =
            serde_json::from_slice(&init_raw).map_err(|e| GleanItError::SerializationError {
                detail: e.to_string(),
            })?;
        let eval_hex = init_json["evaluated_element_hex"].as_str().ok_or_else(|| {
            GleanItError::SerializationError {
                detail: String::from("缺少 evaluated_element_hex"),
            }
        })?;
        let server_pk_hex = init_json["server_public_key_hex"].as_str().ok_or_else(|| {
            GleanItError::SerializationError {
                detail: String::from("缺少 server_public_key_hex"),
            }
        })?;
        let server_identity = init_json["server_identity"]
            .as_str()
            .unwrap_or("server:quetzalcoatl-hub:v2");
        let salt_hex = init_json["mhf"]["salt_hex"].as_str().ok_or_else(|| {
            GleanItError::SerializationError {
                detail: String::from("缺少 mhf.salt_hex"),
            }
        })?;
        #[allow(clippy::cast_possible_truncation)]
        let mhf = OpaqueMhfParams {
            memory_kib: init_json["mhf"]["memory_kib"].as_u64().unwrap_or(65_536) as u32,
            iterations: init_json["mhf"]["iterations"].as_u64().unwrap_or(3) as u32,
            parallelism: init_json["mhf"]["parallelism"].as_u64().unwrap_or(1) as u32,
            salt: hex_decode_fixed::<16>("mhf.salt_hex", salt_hex)?,
        };

        let evaluated = hex_decode_fixed::<32>("evaluated_element_hex", eval_hex)?;
        let server_pk = hex_decode_fixed::<32>("server_public_key_hex", server_pk_hex)?;
        let oprf_out = opaque_finalize_oprf(pin, &blind_scalar, &evaluated)?;
        let client_id_str = format!("agent:{agent_id}");
        let bundle = opaque_client_build_registration(
            &oprf_out,
            &mhf,
            &server_pk,
            server_identity.as_bytes(),
            client_id_str.as_bytes(),
        )?;
        let slot4 = root_key.wrap_slot4(agent_id, &bundle.export_key)?;

        let fin_resp = self
            .http
            .post(format!(
                "{}/v1/auth/opaque/register/finish",
                self.config.base_url
            ))
            .bearer_auth(tok)
            .json(&serde_json::json!({
                "agent_id": agent_id.to_string(),
                "credential_identifier": client_id_str,
                "client_public_key_hex": hex_encode(&bundle.client_public_key),
                "masking_key_hex": hex_encode(&bundle.masking_key),
                "envelope_hex": hex_encode(&bundle.envelope),
                "slot4_envelope": {
                    "aad_utf8": slot4.aad_utf8,
                    "nonce_hex": hex_encode(&slot4.nonce),
                    "ciphertext_hex": hex_encode(&slot4.ciphertext),
                }
            }))
            .send()
            .await
            .map_err(|e| GleanItError::StorageError {
                detail: format!("opaque/register/finish 网络错误: {e}"),
            })?;
        let fin_st = fin_resp.status();
        let fin_raw = fin_resp
            .bytes()
            .await
            .map_err(|e| GleanItError::StorageError {
                detail: e.to_string(),
            })?;
        if !fin_st.is_success() {
            return Err(Self::parse_hub_error(fin_st, &fin_raw));
        }
        Ok(())
    }

    /// 使用 RFC 9807 `OPAQUE` 零知识 PIN 执行 3DH 登录并解封恢复 `AccountRootKey`。
    pub async fn login_opaque_pin(
        &self,
        agent_id: AgentId,
        device_id: DeviceId,
        pin: &[u8],
    ) -> Result<(HubAuthSession, AccountRootKey)> {
        self.login_opaque_pin_as(agent_id, Some(device_id), pin)
            .await
    }

    /// 不绑定设备的口令登录：所有设备都丢了、在新机器上找回时用（只能读写这个 Agent 的应急恢复包等账户级的东西）。
    pub async fn login_opaque_pin_account(
        &self,
        agent_id: AgentId,
        pin: &[u8],
    ) -> Result<(HubAuthSession, AccountRootKey)> {
        self.login_opaque_pin_as(agent_id, None, pin).await
    }

    async fn login_opaque_pin_as(
        &self,
        agent_id: AgentId,
        device_id: Option<DeviceId>,
        pin: &[u8],
    ) -> Result<(HubAuthSession, AccountRootKey)> {
        let (blind_scalar, _) = opaque_random_scalar_and_point();
        let (client_eph_scalar, client_eph_pk) = opaque_random_scalar_and_point();
        let mut client_nonce = [0u8; 32];
        OsRng.fill_bytes(&mut client_nonce);
        let blinded = opaque_oprf_blind_deterministic(pin, &blind_scalar)?;

        let mut ke1 = Vec::with_capacity(96);
        ke1.extend_from_slice(&blinded);
        ke1.extend_from_slice(&client_nonce);
        ke1.extend_from_slice(&client_eph_pk);

        let client_id_str = format!("agent:{agent_id}");
        let start_resp = self
            .http
            .post(format!(
                "{}/v1/auth/opaque/login/start",
                self.config.base_url
            ))
            .json(&serde_json::json!({
                "agent_id": agent_id.to_string(),
                "device_id": device_id.map(|d| d.to_string()).unwrap_or_default(),
                "client_identity": client_id_str,
                "ke1_hex": hex_encode(&ke1),
            }))
            .send()
            .await
            .map_err(|e| GleanItError::StorageError {
                detail: format!("opaque/login/start 网络错误: {e}"),
            })?;
        let start_st = start_resp.status();
        let start_raw = start_resp
            .bytes()
            .await
            .map_err(|e| GleanItError::StorageError {
                detail: e.to_string(),
            })?;
        if !start_st.is_success() {
            return Err(Self::parse_hub_error(start_st, &start_raw));
        }
        let start_json: serde_json::Value =
            serde_json::from_slice(&start_raw).map_err(|e| GleanItError::SerializationError {
                detail: e.to_string(),
            })?;
        let login_id =
            start_json["login_id"]
                .as_str()
                .ok_or_else(|| GleanItError::SerializationError {
                    detail: String::from("缺少 login_id"),
                })?;
        let ke2_hex =
            start_json["ke2_hex"]
                .as_str()
                .ok_or_else(|| GleanItError::SerializationError {
                    detail: String::from("缺少 ke2_hex"),
                })?;
        let server_identity = start_json["server_identity"]
            .as_str()
            .unwrap_or("server:quetzalcoatl-hub:v2");
        let salt_hex = start_json["mhf"]["salt_hex"].as_str().ok_or_else(|| {
            GleanItError::SerializationError {
                detail: String::from("缺少 mhf.salt_hex"),
            }
        })?;
        #[allow(clippy::cast_possible_truncation)]
        let mhf = OpaqueMhfParams {
            memory_kib: start_json["mhf"]["memory_kib"].as_u64().unwrap_or(65_536) as u32,
            iterations: start_json["mhf"]["iterations"].as_u64().unwrap_or(3) as u32,
            parallelism: start_json["mhf"]["parallelism"].as_u64().unwrap_or(1) as u32,
            salt: hex_decode_fixed::<16>("mhf.salt_hex", salt_hex)?,
        };

        let ke2 = hex_decode("ke2_hex", ke2_hex)?;
        if ke2.len() != 320 {
            return Err(GleanItError::IntegrityViolation {
                detail: format!("KE2 长度必须为 320 字节，实际 {}", ke2.len()),
            });
        }
        let mut evaluated = [0u8; 32];
        let mut masking_nonce = [0u8; 32];
        let mut server_nonce = [0u8; 32];
        let mut server_eph_pk = [0u8; 32];
        let mut got_server_mac = [0u8; 64];
        evaluated.copy_from_slice(&ke2[0..32]);
        masking_nonce.copy_from_slice(&ke2[32..64]);
        let masked_resp = &ke2[64..192];
        let cred_resp = &ke2[0..192];
        server_nonce.copy_from_slice(&ke2[192..224]);
        server_eph_pk.copy_from_slice(&ke2[224..256]);
        got_server_mac.copy_from_slice(&ke2[256..320]);

        let oprf_out = opaque_finalize_oprf(pin, &blind_scalar, &evaluated)?;
        let randomized_pwd = opaque_harden_randomized_pwd(&oprf_out, &mhf)?;
        let (export_key, client_priv_scalar, server_pk) = opaque_open_envelope(
            &randomized_pwd,
            &evaluated,
            &masking_nonce,
            masked_resp,
            server_identity.as_bytes(),
            client_id_str.as_bytes(),
        )?;
        let (ke3_client_mac, expected_server_mac) = opaque_client_finish_3dh(
            OPAQUE_DEFAULT_CONTEXT,
            client_id_str.as_bytes(),
            server_identity.as_bytes(),
            &ke1,
            &client_priv_scalar,
            &client_eph_scalar,
            cred_resp,
            &server_nonce,
            &server_pk,
            &server_eph_pk,
        )?;
        if expected_server_mac != got_server_mac {
            return Err(GleanItError::CredentialRejected {
                detail: String::from("OPAQUE KE2 ServerMAC 校验失败"),
            });
        }

        let fin_resp = self
            .http
            .post(format!(
                "{}/v1/auth/opaque/login/finish",
                self.config.base_url
            ))
            .json(&serde_json::json!({
                "login_id": login_id,
                "ke3_hex": hex_encode(&ke3_client_mac),
            }))
            .send()
            .await
            .map_err(|e| GleanItError::StorageError {
                detail: format!("opaque/login/finish 网络错误: {e}"),
            })?;
        let fin_st = fin_resp.status();
        let fin_raw = fin_resp
            .bytes()
            .await
            .map_err(|e| GleanItError::StorageError {
                detail: e.to_string(),
            })?;
        if !fin_st.is_success() {
            return Err(Self::parse_hub_error(fin_st, &fin_raw));
        }
        let fin_json: serde_json::Value =
            serde_json::from_slice(&fin_raw).map_err(|e| GleanItError::SerializationError {
                detail: e.to_string(),
            })?;
        let session = HubAuthSession {
            session_token: fin_json["session_token"]
                .as_str()
                .unwrap_or_default()
                .to_owned(),
            account_id: fin_json["account_id"]
                .as_str()
                .unwrap_or_default()
                .to_owned(),
            agent_id,
            // 不绑定设备的会话：设备编号记为全零。
            device_id: device_id.unwrap_or_else(|| DeviceId::from(uuid::Uuid::nil())),
        };
        let s4 = &fin_json["slot4_envelope"];
        let wrapped_s4 = Slot4WrappedRootKey {
            aad_utf8: s4["aad_utf8"].as_str().unwrap_or_default().to_owned(),
            nonce: hex_decode_fixed::<24>(
                "slot4.nonce_hex",
                s4["nonce_hex"].as_str().unwrap_or_default(),
            )?,
            kek_debug_only: None,
            ciphertext: hex_decode(
                "slot4.ciphertext_hex",
                s4["ciphertext_hex"].as_str().unwrap_or_default(),
            )?,
        };
        let root_key = AccountRootKey::unwrap_slot4(agent_id, &export_key, &wrapped_s4)?;
        Ok((session, root_key))
    }

    pub async fn pair_initiate(&self, agent_id: AgentId) -> Result<PairInitiateResponse> {
        let tok = self.require_token()?;
        let resp = self
            .http
            .post(format!("{}/v1/pair/initiate", self.config.base_url))
            .bearer_auth(tok)
            .json(&serde_json::json!({ "agent_id": agent_id.to_string() }))
            .send()
            .await
            .map_err(|e| GleanItError::StorageError {
                detail: format!("pair/initiate 网络错误: {e}"),
            })?;
        let st = resp.status();
        let raw = resp.bytes().await.map_err(|e| GleanItError::StorageError {
            detail: e.to_string(),
        })?;
        if !st.is_success() {
            return Err(Self::parse_hub_error(st, &raw));
        }
        serde_json::from_slice(&raw).map_err(|e| GleanItError::SerializationError {
            detail: e.to_string(),
        })
    }

    pub async fn pair_join(
        &self,
        pairing_id: &str,
        short_code: &str,
        joiner_device: &DeviceIdentity,
    ) -> Result<()> {
        let resp = self
            .http
            .post(format!("{}/v1/pair/join", self.config.base_url))
            .json(&serde_json::json!({
                "pairing_id": pairing_id,
                "short_code": short_code,
                "device_id": joiner_device.device_id().to_string(),
                "ed25519_pubkey_hex": hex_encode(joiner_device.ed25519_public_key()),
                "xwing_pubkey_hex": hex_encode(joiner_device.xwing_public_key()),
            }))
            .send()
            .await
            .map_err(|e| GleanItError::StorageError {
                detail: format!("pair/join 网络错误: {e}"),
            })?;
        let st = resp.status();
        let raw = resp.bytes().await.map_err(|e| GleanItError::StorageError {
            detail: e.to_string(),
        })?;
        if !st.is_success() {
            return Err(Self::parse_hub_error(st, &raw));
        }
        Ok(())
    }

    pub async fn pair_get(&self, pairing_id: &str) -> Result<PairStatusResponse> {
        let tok = self.require_token()?;
        let resp = self
            .http
            .get(format!("{}/v1/pair/{pairing_id}", self.config.base_url))
            .bearer_auth(tok)
            .send()
            .await
            .map_err(|e| GleanItError::StorageError {
                detail: format!("pair/get 网络错误: {e}"),
            })?;
        let st = resp.status();
        let raw = resp.bytes().await.map_err(|e| GleanItError::StorageError {
            detail: e.to_string(),
        })?;
        if !st.is_success() {
            return Err(Self::parse_hub_error(st, &raw));
        }
        serde_json::from_slice(&raw).map_err(|e| GleanItError::SerializationError {
            detail: e.to_string(),
        })
    }

    pub async fn pair_approve(
        &self,
        pairing_id: &str,
        agent_id: AgentId,
        epoch: Epoch,
        root_key: &AccountRootKey,
        joiner_status: &PairStatusResponse,
    ) -> Result<()> {
        self.pair_approve_with_hpke_bundle(pairing_id, agent_id, epoch, root_key, joiner_status)
            .await
            .map(|_bundle| ())
    }

    /// 同 `pair_approve`，但额外回传本机生成的 Slot 2 X-Wing HPKE 信封快照（只含密文与非敏感 AAD）。
    pub async fn pair_approve_with_hpke_bundle(
        &self,
        pairing_id: &str,
        agent_id: AgentId,
        epoch: Epoch,
        root_key: &AccountRootKey,
        joiner_status: &PairStatusResponse,
    ) -> Result<PairHpkeBundle> {
        let tok = self.require_token()?;
        let joiner_dev_id = DeviceId::from_str(&joiner_status.new_device_id)?;
        let joiner_ed = hex_decode_fixed::<32>(
            "new_device_ed25519_hex",
            &joiner_status.new_device_ed25519_hex,
        )?;
        let joiner_xw = hex_decode_fixed::<XWING_PK_LEN>(
            "new_device_xwing_pk_hex",
            &joiner_status.new_device_xwing_pk_hex,
        )?;

        let pub_rec = DevicePublicRecord {
            device_id: joiner_dev_id,
            ed25519_pubkey: joiner_ed,
            xwing_pubkey: joiner_xw.to_vec(),
        };
        let signed = root_key.sign_membership_change(
            agent_id,
            epoch,
            gleanit_crypto::MemberOperation::AddDevice,
            &pub_rec,
        )?;
        let slot2 = root_key.wrap_with_pairing_hpke(agent_id, &joiner_xw)?;
        let hpke_enc = slot2
            .hpke_enc
            .ok_or_else(|| GleanItError::IntegrityViolation {
                detail: String::from("Slot2 缺少 X-Wing HPKE enc"),
            })?;

        let resp = self
            .http
            .post(format!("{}/v1/pair/approve", self.config.base_url))
            .bearer_auth(tok)
            .json(&serde_json::json!({
                "pairing_id": pairing_id,
                "epoch": epoch.get(),
                "xwing_pubkey_blake3_hex": signed.xwing_pubkey_blake3.to_hex(),
                "root_signature_hex": hex_encode(&signed.root_signature),
                "slot2_envelope": {
                    "agent_id": agent_id.to_string(),
                    "slot": "qr_pairing_hpke",
                    "aad_utf8": slot2.aad_utf8,
                    "nonce_hex": hex_encode(&slot2.nonce),
                    "ciphertext_hex": hex_encode(&slot2.ciphertext),
                    "hpke_enc_hex": hex_encode(&hpke_enc),
                }
            }))
            .send()
            .await
            .map_err(|e| GleanItError::StorageError {
                detail: format!("pair/approve 网络错误: {e}"),
            })?;
        let st = resp.status();
        let raw = resp.bytes().await.map_err(|e| GleanItError::StorageError {
            detail: e.to_string(),
        })?;
        if !st.is_success() {
            return Err(Self::parse_hub_error(st, &raw));
        }
        Ok(PairHpkeBundle {
            pairing_id: String::from(pairing_id),
            agent_id,
            joiner_device_id: joiner_dev_id,
            slot2_aad_utf8: slot2.aad_utf8.clone(),
            slot2_nonce_hex: hex_encode(&slot2.nonce),
            slot2_ciphertext_hex: hex_encode(&slot2.ciphertext),
            slot2_hpke_enc_hex: hex_encode(&hpke_enc),
        })
    }

    pub async fn pair_complete_and_unwrap(
        &self,
        pairing_id: &str,
        short_code: &str,
        joiner_device: &DeviceIdentity,
    ) -> Result<(HubAuthSession, AccountRootKey)> {
        let proof_msg = format!("quetzalcoatl/v2/pair-complete:{pairing_id}");
        let sig = joiner_device.sign_bytes(proof_msg.as_bytes())?;

        let resp = self
            .http
            .post(format!("{}/v1/pair/complete", self.config.base_url))
            .json(&serde_json::json!({
                "pairing_id": pairing_id,
                "short_code": short_code,
                "device_signature_hex": hex_encode(&sig),
            }))
            .send()
            .await
            .map_err(|e| GleanItError::StorageError {
                detail: format!("pair/complete 网络错误: {e}"),
            })?;
        let st = resp.status();
        let raw = resp.bytes().await.map_err(|e| GleanItError::StorageError {
            detail: e.to_string(),
        })?;
        if !st.is_success() {
            return Err(Self::parse_hub_error(st, &raw));
        }

        let json: serde_json::Value =
            serde_json::from_slice(&raw).map_err(|e| GleanItError::SerializationError {
                detail: e.to_string(),
            })?;
        let agent_str =
            json["agent_id"]
                .as_str()
                .ok_or_else(|| GleanItError::SerializationError {
                    detail: String::from("pair/complete 缺少 agent_id"),
                })?;
        let agent_id = AgentId::from_str(agent_str)?;
        let session = HubAuthSession {
            session_token: json["session_token"]
                .as_str()
                .unwrap_or_default()
                .to_owned(),
            account_id: json["account_id"].as_str().unwrap_or_default().to_owned(),
            agent_id,
            device_id: joiner_device.device_id(),
        };

        let s2 = &json["slot2_envelope"];
        let enc_bytes = hex_decode_fixed::<XWING_ENC_LEN>(
            "slot2.hpke_enc_hex",
            s2["hpke_enc_hex"].as_str().unwrap_or_default(),
        )?;
        let ct_bytes = hex_decode(
            "slot2.ciphertext_hex",
            s2["ciphertext_hex"].as_str().unwrap_or_default(),
        )?;
        let slot = WrappedRootKeySlot {
            slot: RootWrapSlot::QrPairingHpke,
            aad_utf8: s2["aad_utf8"].as_str().unwrap_or_default().to_owned(),
            nonce: [0u8; 24],
            ciphertext: ct_bytes,
            hpke_enc: Some(enc_bytes.to_vec()),
        };
        let root = AccountRootKey::unwrap_with_pairing_hpke(
            agent_id,
            joiner_device.xwing_keypair(),
            &slot,
        )?;
        Ok((session, root))
    }

    /// 从 Hub 拉取本 Agent 全部活跃设备的 iroh 拨号信息（endpoint id + Hub Relay 基址），
    /// 供空闲守护进程主动拨号建立 P2P 同步，无需任何入站流量或人工注册地址。
    pub async fn list_fabric_peers(&self, agent_id: AgentId) -> Result<Vec<FabricPeerEndpoint>> {
        let tok = self.require_token()?;
        let resp = self
            .http
            .get(format!(
                "{}/v1/auth/devices/{agent_id}",
                self.config.base_url
            ))
            .bearer_auth(tok)
            .send()
            .await
            .map_err(|e| GleanItError::StorageError {
                detail: format!("list_fabric_peers 网络错误: {e}"),
            })?;
        let st = resp.status();
        let raw = resp.bytes().await.map_err(|e| GleanItError::StorageError {
            detail: e.to_string(),
        })?;
        if !st.is_success() {
            return Err(Self::parse_hub_error(st, &raw));
        }
        let val: serde_json::Value =
            serde_json::from_slice(&raw).map_err(|e| GleanItError::SerializationError {
                detail: e.to_string(),
            })?;
        let relay_url = val["relay_url"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from)
            .or_else(|| Some(self.config.base_url.clone()));
        let mut out = Vec::new();
        if let Some(arr) = val["devices"].as_array() {
            for item in arr {
                if item["revoked"].as_bool().unwrap_or(false) {
                    continue;
                }
                let Some(dev_str) = item["device_id"].as_str() else {
                    continue;
                };
                let endpoint_hex = item["endpoint_id_hex"]
                    .as_str()
                    .or_else(|| item["ed25519_pubkey_hex"].as_str())
                    .unwrap_or("")
                    .trim()
                    .to_ascii_lowercase();
                if endpoint_hex.is_empty() {
                    continue;
                }
                out.push(FabricPeerEndpoint {
                    device_id: DeviceId::from_str(dev_str)?,
                    endpoint_id_hex: endpoint_hex,
                    relay_url: relay_url.clone(),
                });
            }
        }
        Ok(out)
    }

    /// 把一份封存好的秘密寄给 Agent 的某台设备（Hub 只转交密文）。
    pub async fn put_sealed_key(
        &self,
        agent_id: AgentId,
        device_id: DeviceId,
        name: &str,
        sealed: &gleanit_crypto::DeviceSealedSecret,
    ) -> Result<()> {
        let tok = self.require_token()?;
        let resp = self
            .http
            .put(format!(
                "{}/v1/keys/{agent_id}/{device_id}/{name}",
                self.config.base_url
            ))
            .bearer_auth(tok)
            .json(sealed)
            .send()
            .await
            .map_err(|e| GleanItError::StorageError {
                detail: format!("put_sealed_key 网络错误: {e}"),
            })?;
        let st = resp.status();
        if !st.is_success() {
            let raw = resp.bytes().await.unwrap_or_default();
            return Err(Self::parse_hub_error(st, &raw));
        }
        Ok(())
    }

    /// 交上（或替换）这个 Agent 的应急恢复包：已经用应急码封好，Hub 只看得到密文。
    pub async fn put_recovery_kit(
        &self,
        agent_id: AgentId,
        kit: &gleanit_crypto::PassphraseSealed,
    ) -> Result<()> {
        let tok = self.require_token()?;
        let resp = self
            .http
            .put(format!("{}/v1/recovery/{agent_id}", self.config.base_url))
            .bearer_auth(tok)
            .json(kit)
            .send()
            .await
            .map_err(|e| GleanItError::StorageError {
                detail: format!("put_recovery_kit 网络错误: {e}"),
            })?;
        let st = resp.status();
        if !st.is_success() {
            let raw = resp.bytes().await.unwrap_or_default();
            return Err(Self::parse_hub_error(st, &raw));
        }
        Ok(())
    }

    /// 把根私钥签过的吊销交给 Hub。Hub 核对签名后把那台设备标成已吊销：
    /// 它从此拿不到、续不了租约，传不上数据包，也登录不了。重复提交同一份是无害的。
    pub async fn revoke_device_on_hub(
        &self,
        change: &gleanit_crypto::SignedMembershipChange,
    ) -> Result<()> {
        let tok = self.require_token()?;
        let resp = self
            .http
            .post(format!("{}/v1/auth/devices/revoke", self.config.base_url))
            .bearer_auth(tok)
            .json(&serde_json::json!({
                "agent_id": change.agent_id.to_string(),
                "epoch": change.epoch.get(),
                "device_id": change.device_id.to_string(),
                "xwing_pubkey_blake3_hex": change.xwing_pubkey_blake3.to_hex(),
                "root_signature_hex": hex_encode(&change.root_signature),
            }))
            .send()
            .await
            .map_err(|e| GleanItError::StorageError {
                detail: format!("revoke_device_on_hub 网络错误: {e}"),
            })?;
        let st = resp.status();
        if !st.is_success() {
            let raw = resp.bytes().await.unwrap_or_default();
            return Err(Self::parse_hub_error(st, &raw));
        }
        Ok(())
    }

    /// 取回应急恢复包；还没有交过时返回 `None`。
    pub async fn get_recovery_kit(
        &self,
        agent_id: AgentId,
    ) -> Result<Option<gleanit_crypto::PassphraseSealed>> {
        let tok = self.require_token()?;
        let resp = self
            .http
            .get(format!("{}/v1/recovery/{agent_id}", self.config.base_url))
            .bearer_auth(tok)
            .send()
            .await
            .map_err(|e| GleanItError::StorageError {
                detail: format!("get_recovery_kit 网络错误: {e}"),
            })?;
        let st = resp.status();
        let raw = resp.bytes().await.unwrap_or_default();
        if st.as_u16() == 404 {
            return Ok(None);
        }
        if !st.is_success() {
            return Err(Self::parse_hub_error(st, &raw));
        }
        serde_json::from_slice(&raw)
            .map(Some)
            .map_err(|e| GleanItError::SerializationError {
                detail: format!("应急恢复包解析失败: {e}"),
            })
    }

    /// 删掉应急恢复包（换应急码、或者不要了）。
    pub async fn delete_recovery_kit(&self, agent_id: AgentId) -> Result<()> {
        let tok = self.require_token()?;
        let resp = self
            .http
            .delete(format!("{}/v1/recovery/{agent_id}", self.config.base_url))
            .bearer_auth(tok)
            .send()
            .await
            .map_err(|e| GleanItError::StorageError {
                detail: format!("delete_recovery_kit 网络错误: {e}"),
            })?;
        let st = resp.status();
        if !st.is_success() {
            let raw = resp.bytes().await.unwrap_or_default();
            return Err(Self::parse_hub_error(st, &raw));
        }
        Ok(())
    }

    /// 取走寄给本机设备的全部秘密：名字与密文。
    pub async fn list_sealed_keys(
        &self,
        agent_id: AgentId,
        device_id: DeviceId,
    ) -> Result<Vec<(String, gleanit_crypto::DeviceSealedSecret)>> {
        let tok = self.require_token()?;
        let resp = self
            .http
            .get(format!(
                "{}/v1/keys/{agent_id}/{device_id}",
                self.config.base_url
            ))
            .bearer_auth(tok)
            .send()
            .await
            .map_err(|e| GleanItError::StorageError {
                detail: format!("list_sealed_keys 网络错误: {e}"),
            })?;
        let st = resp.status();
        let raw = resp.bytes().await.map_err(|e| GleanItError::StorageError {
            detail: e.to_string(),
        })?;
        if !st.is_success() {
            return Err(Self::parse_hub_error(st, &raw));
        }
        let value: serde_json::Value =
            serde_json::from_slice(&raw).map_err(|e| GleanItError::SerializationError {
                detail: format!("解析封存钥匙列表失败: {e}"),
            })?;
        let mut out = Vec::new();
        for item in value["items"].as_array().cloned().unwrap_or_default() {
            let Some(name) = item["name"].as_str() else {
                continue;
            };
            out.push((
                String::from(name),
                gleanit_crypto::DeviceSealedSecret {
                    aad_utf8: item["aad_utf8"].as_str().unwrap_or_default().to_owned(),
                    ciphertext_hex: item["ciphertext_hex"]
                        .as_str()
                        .unwrap_or_default()
                        .to_owned(),
                    hpke_enc_hex: item["hpke_enc_hex"].as_str().unwrap_or_default().to_owned(),
                },
            ));
        }
        Ok(out)
    }

    /// 删掉某个名字在所有设备上的那一份（抹除时用）。
    pub async fn delete_sealed_key(&self, agent_id: AgentId, name: &str) -> Result<()> {
        let tok = self.require_token()?;
        let resp = self
            .http
            .delete(format!(
                "{}/v1/keys/{agent_id}/{name}",
                self.config.base_url
            ))
            .bearer_auth(tok)
            .send()
            .await
            .map_err(|e| GleanItError::StorageError {
                detail: format!("delete_sealed_key 网络错误: {e}"),
            })?;
        let st = resp.status();
        if !st.is_success() {
            let raw = resp.bytes().await.unwrap_or_default();
            return Err(Self::parse_hub_error(st, &raw));
        }
        Ok(())
    }

    /// 读 Hub 的元信息（不需要登录）。
    pub async fn get_meta(&self) -> Result<HubMeta> {
        let resp = self
            .http
            .get(format!("{}/v1/meta", self.config.base_url))
            .send()
            .await
            .map_err(|e| GleanItError::StorageError {
                detail: format!("get_meta 网络错误: {e}"),
            })?;
        let st = resp.status();
        let raw = resp.bytes().await.map_err(|e| GleanItError::StorageError {
            detail: e.to_string(),
        })?;
        if !st.is_success() {
            return Err(Self::parse_hub_error(st, &raw));
        }
        serde_json::from_slice(&raw).map_err(|e| GleanItError::SerializationError {
            detail: format!("解析 Hub 元信息失败: {e}"),
        })
    }

    pub async fn list_active_devices(&self, agent_id: AgentId) -> Result<Vec<DevicePublicRecord>> {
        let tok = self.require_token()?;
        let resp = self
            .http
            .get(format!(
                "{}/v1/auth/devices/{agent_id}",
                self.config.base_url
            ))
            .bearer_auth(tok)
            .send()
            .await
            .map_err(|e| GleanItError::StorageError {
                detail: format!("list_active_devices 网络错误: {e}"),
            })?;
        let st = resp.status();
        let raw = resp.bytes().await.map_err(|e| GleanItError::StorageError {
            detail: e.to_string(),
        })?;
        if !st.is_success() {
            return Err(Self::parse_hub_error(st, &raw));
        }
        let val: serde_json::Value =
            serde_json::from_slice(&raw).map_err(|e| GleanItError::SerializationError {
                detail: e.to_string(),
            })?;
        let mut out = Vec::new();
        if let Some(arr) = val["devices"].as_array() {
            for item in arr {
                if item["revoked"].as_bool().unwrap_or(false) {
                    continue;
                }
                let Some(dev_str) = item["device_id"].as_str() else {
                    continue;
                };
                let Some(ed_hex) = item["ed25519_pubkey_hex"].as_str() else {
                    continue;
                };
                let Some(xw_hex) = item["xwing_pubkey_hex"].as_str() else {
                    continue;
                };
                out.push(DevicePublicRecord {
                    device_id: DeviceId::from_str(dev_str)?,
                    ed25519_pubkey: hex_decode_fixed::<32>("ed25519_pubkey_hex", ed_hex)?,
                    xwing_pubkey: hex_decode("xwing_pubkey_hex", xw_hex)?,
                });
            }
        }
        Ok(out)
    }

    /// 执行三步式零知识 Packfile 上传（`/packs/presign` -> Presigned `PUT` -> `/packs/commit`）。
    pub async fn upload_packfile(&self, agent_id: AgentId, pack: &SealedPackfile) -> Result<u64> {
        let tok = self.require_token()?;
        let sha256_hex = hex_encode(&Sha256::digest(&pack.ciphertext));
        let content_len =
            i64::try_from(pack.ciphertext.len()).map_err(|_| GleanItError::StorageError {
                detail: String::from("Packfile 密文长度超出 i64"),
            })?;

        // 1. POST /v1/spine/{agent_id}/packs/presign
        let presign_resp = self
            .http
            .post(format!(
                "{}/v1/spine/{agent_id}/packs/presign",
                self.config.base_url
            ))
            .bearer_auth(tok)
            .json(&serde_json::json!({
                "pack_id": pack.pack_id.to_hex(),
                "content_length": content_len,
                "sha256_hex": sha256_hex,
            }))
            .send()
            .await
            .map_err(|e| GleanItError::StorageError {
                detail: format!("packs/presign 网络错误: {e}"),
            })?;
        let p_st = presign_resp.status();
        let p_raw = presign_resp
            .bytes()
            .await
            .map_err(|e| GleanItError::StorageError {
                detail: e.to_string(),
            })?;
        if !p_st.is_success() {
            return Err(Self::parse_hub_error(p_st, &p_raw));
        }
        let p_json: serde_json::Value =
            serde_json::from_slice(&p_raw).map_err(|e| GleanItError::SerializationError {
                detail: e.to_string(),
            })?;
        let upload_id =
            p_json["upload_id"]
                .as_str()
                .ok_or_else(|| GleanItError::SerializationError {
                    detail: String::from("缺少 upload_id"),
                })?;
        let put_url =
            p_json["put_url"]
                .as_str()
                .ok_or_else(|| GleanItError::SerializationError {
                    detail: String::from("缺少 put_url"),
                })?;

        // 2. PUT <put_url> 附带 required_headers
        let mut put_req = self.http.put(put_url).body(pack.ciphertext.clone());
        if let Some(hdrs) = p_json["required_headers"].as_object() {
            for (k, v) in hdrs {
                if let Some(vs) = v.as_str() {
                    put_req = put_req.header(k.as_str(), vs);
                }
            }
        }
        let put_resp = put_req
            .send()
            .await
            .map_err(|e| GleanItError::StorageError {
                detail: format!("Presigned PUT 上传密文块失败: {e}"),
            })?;
        let put_st = put_resp.status();
        if !put_st.is_success() {
            let put_raw = put_resp.bytes().await.unwrap_or_default();
            return Err(Self::parse_hub_error(put_st, &put_raw));
        }

        // 3. POST /v1/spine/{agent_id}/packs/commit
        let aad_utf8 = pack.aad.to_canonical_json();
        let comp_str = match pack.aad.compartment {
            PackCompartment::Core => "core",
            PackCompartment::ExternalChannel => "external_channel",
        };
        let commit_resp = self
            .http
            .post(format!(
                "{}/v1/spine/{agent_id}/packs/commit",
                self.config.base_url
            ))
            .bearer_auth(tok)
            .json(&serde_json::json!({
                "upload_id": upload_id,
                "pack_id": pack.pack_id.to_hex(),
                "aad": {
                    "agent_id": pack.aad.agent_id.to_string(),
                    "compartment": comp_str,
                    "device_id": pack.aad.device_id.to_string(),
                    "epoch": pack.aad.epoch,
                    "first_seq": pack.aad.first_seq,
                    "last_seq": pack.aad.last_seq,
                    "max_hlc": pack.aad.max_hlc.to_hex(),
                    "min_hlc": pack.aad.min_hlc.to_hex(),
                    "padded_len": pack.aad.padded_len,
                    "uncompressed_blake3": pack.aad.uncompressed_blake3.to_hex(),
                    "v": pack.aad.v,
                },
                "aad_utf8": aad_utf8,
                "dek_wrap_nonce_hex": hex_encode(&pack.dek_wrap_nonce),
                "wrapped_dek_hex": hex_encode(&pack.wrapped_dek),
                "pack_nonce_hex": hex_encode(&pack.pack_nonce),
                "content_length": content_len,
                "sha256_hex": sha256_hex,
            }))
            .send()
            .await
            .map_err(|e| GleanItError::StorageError {
                detail: format!("packs/commit 网络错误: {e}"),
            })?;
        let c_st = commit_resp.status();
        let c_raw = commit_resp
            .bytes()
            .await
            .map_err(|e| GleanItError::StorageError {
                detail: e.to_string(),
            })?;
        if !c_st.is_success() {
            return Err(Self::parse_hub_error(c_st, &c_raw));
        }
        let c_json: serde_json::Value =
            serde_json::from_slice(&c_raw).map_err(|e| GleanItError::SerializationError {
                detail: e.to_string(),
            })?;
        Ok(c_json["server_seq"].as_u64().unwrap_or(0))
    }

    pub async fn list_and_download_packfiles(
        &self,
        agent_id: AgentId,
        after_seq: u64,
        limit: u32,
    ) -> Result<(u64, Vec<SealedPackfile>)> {
        let tok = self.require_token()?;
        let list_resp = self
            .http
            .get(format!(
                "{}/v1/spine/{agent_id}/packs?after_seq={after_seq}&limit={limit}",
                self.config.base_url
            ))
            .bearer_auth(tok)
            .send()
            .await
            .map_err(|e| GleanItError::StorageError {
                detail: format!("GET packs 网络错误: {e}"),
            })?;
        let l_st = list_resp.status();
        let l_raw = list_resp
            .bytes()
            .await
            .map_err(|e| GleanItError::StorageError {
                detail: e.to_string(),
            })?;
        if !l_st.is_success() {
            return Err(Self::parse_hub_error(l_st, &l_raw));
        }
        let l_json: serde_json::Value =
            serde_json::from_slice(&l_raw).map_err(|e| GleanItError::SerializationError {
                detail: e.to_string(),
            })?;
        let Some(arr) = l_json["packs"].as_array() else {
            return Ok((after_seq, Vec::new()));
        };

        let mut max_seq = after_seq;
        let mut packs = Vec::with_capacity(arr.len());
        for rec in arr {
            let sseq = rec["server_seq"].as_u64().unwrap_or(0);
            if sseq > max_seq {
                max_seq = sseq;
            }
            let dl_url =
                rec["download_url"]
                    .as_str()
                    .ok_or_else(|| GleanItError::SerializationError {
                        detail: String::from("Pack 记录缺少 download_url"),
                    })?;
            let blob_resp =
                self.http
                    .get(dl_url)
                    .send()
                    .await
                    .map_err(|e| GleanItError::StorageError {
                        detail: format!("下载密文块失败: {e}"),
                    })?;
            let b_st = blob_resp.status();
            let blob_bytes = blob_resp
                .bytes()
                .await
                .map_err(|e| GleanItError::StorageError {
                    detail: e.to_string(),
                })?;
            if !b_st.is_success() {
                return Err(Self::parse_hub_error(b_st, &blob_bytes));
            }
            let expected_sha = rec["sha256_hex"].as_str().unwrap_or_default();
            let actual_sha = hex_encode(&Sha256::digest(&blob_bytes));
            if !expected_sha.eq_ignore_ascii_case(&actual_sha) {
                return Err(GleanItError::IntegrityViolation {
                    detail: String::from("下载的密文块 SHA-256 与元数据不符"),
                });
            }

            let pack_id = ArtifactId::from_str(rec["pack_id"].as_str().unwrap_or_default())?;
            let comp = match rec["compartment"].as_str().unwrap_or_default() {
                "core" => PackCompartment::Core,
                "external_channel" => PackCompartment::ExternalChannel,
                other => {
                    return Err(GleanItError::IntegrityViolation {
                        detail: format!("未知 PackCompartment: {other}"),
                    });
                }
            };
            let aad = PackAad {
                v: 2,
                agent_id: AgentId::from_str(rec["agent_id"].as_str().unwrap_or_default())?,
                device_id: DeviceId::from_str(rec["device_id"].as_str().unwrap_or_default())?,
                compartment: comp,
                epoch: rec["epoch"].as_u64().unwrap_or(0),
                first_seq: rec["first_seq"].as_u64().unwrap_or(0),
                last_seq: rec["last_seq"].as_u64().unwrap_or(0),
                min_hlc: HlcTimestamp::from_hex(rec["min_hlc"].as_str().unwrap_or_default())?,
                max_hlc: HlcTimestamp::from_hex(rec["max_hlc"].as_str().unwrap_or_default())?,
                padded_len: usize::try_from(rec["padded_len"].as_u64().unwrap_or(0)).unwrap_or(0),
                uncompressed_blake3: ArtifactId::from_str(
                    rec["uncompressed_blake3"].as_str().unwrap_or_default(),
                )?,
            };
            let aad_utf8 = rec["aad_utf8"]
                .as_str()
                .map(ToOwned::to_owned)
                .unwrap_or_else(|| aad.to_canonical_json());
            let mut wrapped_dek_arr = [0u8; 48];
            let wd_vec = hex_decode(
                "wrapped_dek_hex",
                rec["wrapped_dek_hex"].as_str().unwrap_or_default(),
            )?;
            let _ = &mut wrapped_dek_arr;
            packs.push(SealedPackfile {
                pack_id,
                aad,
                aad_utf8,
                dek_wrap_nonce: hex_decode_fixed::<24>(
                    "dek_wrap_nonce_hex",
                    rec["dek_wrap_nonce_hex"].as_str().unwrap_or_default(),
                )?,
                wrapped_dek: wd_vec,
                pack_nonce: hex_decode_fixed::<24>(
                    "pack_nonce_hex",
                    rec["pack_nonce_hex"].as_str().unwrap_or_default(),
                )?,
                ciphertext: blob_bytes.to_vec(),
            });
        }
        Ok((max_seq, packs))
    }

    pub async fn acquire_lease(
        &self,
        agent_id: AgentId,
        device_id: DeviceId,
        expected_epoch: u64,
        ttl_ms: u64,
    ) -> Result<LeaseWitnessRecord> {
        let tok = self.require_token()?;
        let resp = self
            .http
            .post(format!("{}/v1/lease/acquire", self.config.base_url))
            .bearer_auth(tok)
            .json(&serde_json::json!({
                "agent_id": agent_id.to_string(),
                "device_id": device_id.to_string(),
                "expected_epoch": expected_epoch,
                "ttl_ms": ttl_ms,
            }))
            .send()
            .await
            .map_err(|e| GleanItError::StorageError {
                detail: format!("lease/acquire 网络错误: {e}"),
            })?;
        let st = resp.status();
        let raw = resp.bytes().await.map_err(|e| GleanItError::StorageError {
            detail: e.to_string(),
        })?;
        if !st.is_success() {
            return Err(Self::parse_hub_error(st, &raw));
        }
        serde_json::from_slice(&raw).map_err(|e| GleanItError::SerializationError {
            detail: e.to_string(),
        })
    }

    pub async fn renew_lease(
        &self,
        agent_id: AgentId,
        device_id: DeviceId,
        witness_epoch: u64,
        ttl_ms: u64,
    ) -> Result<LeaseWitnessRecord> {
        let tok = self.require_token()?;
        let resp = self
            .http
            .post(format!("{}/v1/lease/renew", self.config.base_url))
            .bearer_auth(tok)
            .json(&serde_json::json!({
                "agent_id": agent_id.to_string(),
                "device_id": device_id.to_string(),
                "witness_epoch": witness_epoch,
                "ttl_ms": ttl_ms,
            }))
            .send()
            .await
            .map_err(|e| GleanItError::StorageError {
                detail: format!("lease/renew 网络错误: {e}"),
            })?;
        let st = resp.status();
        let raw = resp.bytes().await.map_err(|e| GleanItError::StorageError {
            detail: e.to_string(),
        })?;
        if !st.is_success() {
            return Err(Self::parse_hub_error(st, &raw));
        }
        serde_json::from_slice(&raw).map_err(|e| GleanItError::SerializationError {
            detail: e.to_string(),
        })
    }

    pub async fn release_lease(
        &self,
        agent_id: AgentId,
        device_id: DeviceId,
        witness_epoch: u64,
    ) -> Result<LeaseWitnessRecord> {
        let tok = self.require_token()?;
        let resp = self
            .http
            .post(format!("{}/v1/lease/release", self.config.base_url))
            .bearer_auth(tok)
            .json(&serde_json::json!({
                "agent_id": agent_id.to_string(),
                "device_id": device_id.to_string(),
                "witness_epoch": witness_epoch,
            }))
            .send()
            .await
            .map_err(|e| GleanItError::StorageError {
                detail: format!("lease/release 网络错误: {e}"),
            })?;
        let st = resp.status();
        let raw = resp.bytes().await.map_err(|e| GleanItError::StorageError {
            detail: e.to_string(),
        })?;
        if !st.is_success() {
            return Err(Self::parse_hub_error(st, &raw));
        }
        serde_json::from_slice(&raw).map_err(|e| GleanItError::SerializationError {
            detail: e.to_string(),
        })
    }

    /// `glit group create`：在零知识 Hub 上登记群房间元数据（无任何明文）。
    pub async fn create_group_room(
        &self,
        group_id: &str,
        owner_agent_id: AgentId,
        secrecy_level: u8,
    ) -> Result<GroupRoomRecord> {
        let tok = self.require_token()?;
        let resp = self
            .http
            .post(format!("{}/v1/groups", self.config.base_url))
            .bearer_auth(tok)
            .json(&serde_json::json!({
                "group_id": group_id,
                "owner_agent_id": owner_agent_id.to_string(),
                "secrecy_level": secrecy_level,
            }))
            .send()
            .await
            .map_err(|e| GleanItError::StorageError {
                detail: format!("groups/create 网络错误: {e}"),
            })?;
        let st = resp.status();
        let raw = resp.bytes().await.map_err(|e| GleanItError::StorageError {
            detail: e.to_string(),
        })?;
        if !st.is_success() {
            return Err(Self::parse_hub_error(st, &raw));
        }
        serde_json::from_slice(&raw).map_err(|e| GleanItError::SerializationError {
            detail: e.to_string(),
        })
    }

    /// 邀请成员：把 openmls 成员身份绑定到群房间。
    pub async fn add_group_member(
        &self,
        group_id: &str,
        agent_id: AgentId,
        role: &str,
    ) -> Result<GroupMemberRecord> {
        let tok = self.require_token()?;
        let resp = self
            .http
            .post(format!(
                "{}/v1/groups/{group_id}/members",
                self.config.base_url
            ))
            .bearer_auth(tok)
            .json(&serde_json::json!({
                "agent_id": agent_id.to_string(),
                "role": role,
            }))
            .send()
            .await
            .map_err(|e| GleanItError::StorageError {
                detail: format!("groups/members 网络错误: {e}"),
            })?;
        let st = resp.status();
        let raw = resp.bytes().await.map_err(|e| GleanItError::StorageError {
            detail: e.to_string(),
        })?;
        if !st.is_success() {
            return Err(Self::parse_hub_error(st, &raw));
        }
        serde_json::from_slice(&raw).map_err(|e| GleanItError::SerializationError {
            detail: e.to_string(),
        })
    }

    /// 列出群房间成员。
    pub async fn list_group_members(&self, group_id: &str) -> Result<Vec<GroupMemberRecord>> {
        let tok = self.require_token()?;
        let resp = self
            .http
            .get(format!(
                "{}/v1/groups/{group_id}/members",
                self.config.base_url
            ))
            .bearer_auth(tok)
            .send()
            .await
            .map_err(|e| GleanItError::StorageError {
                detail: format!("groups/members 网络错误: {e}"),
            })?;
        let st = resp.status();
        let raw = resp.bytes().await.map_err(|e| GleanItError::StorageError {
            detail: e.to_string(),
        })?;
        if !st.is_success() {
            return Err(Self::parse_hub_error(st, &raw));
        }
        let val: serde_json::Value =
            serde_json::from_slice(&raw).map_err(|e| GleanItError::SerializationError {
                detail: e.to_string(),
            })?;
        let mut out = Vec::new();
        if let Some(items) = val["members"].as_array() {
            for item in items {
                out.push(serde_json::from_value(item.clone()).map_err(|e| {
                    GleanItError::SerializationError {
                        detail: e.to_string(),
                    }
                })?);
            }
        }
        Ok(out)
    }

    /// 向 Hub 原子定序器提交 openmls 密文（只含密文与元数据）。
    #[allow(clippy::too_many_arguments)]
    pub async fn append_group_commit(
        &self,
        group_id: &str,
        sender_agent_id: AgentId,
        sender_device_id: DeviceId,
        mls_epoch: u64,
        causal_parent_seq: u64,
        mentions: &serde_json::Value,
        ciphertext_b64: &str,
        kind: &str,
        author_kind: &str,
        reencrypt_only: bool,
    ) -> Result<GroupCommitReceipt> {
        let tok = self.require_token()?;
        let resp = self
            .http
            .post(format!(
                "{}/v1/groups/{group_id}/commits",
                self.config.base_url
            ))
            .bearer_auth(tok)
            .json(&serde_json::json!({
                "mls_epoch": mls_epoch,
                "causal_parent_seq": causal_parent_seq,
                "sender_agent_id": sender_agent_id.to_string(),
                "sender_device_id": sender_device_id.to_string(),
                "mentions": mentions,
                "ciphertext_b64": ciphertext_b64,
                "kind": kind,
                "author_kind": author_kind,
                "reencrypt_only": reencrypt_only,
            }))
            .send()
            .await
            .map_err(|e| GleanItError::StorageError {
                detail: format!("groups/commits 网络错误: {e}"),
            })?;
        let st = resp.status();
        let raw = resp.bytes().await.map_err(|e| GleanItError::StorageError {
            detail: e.to_string(),
        })?;
        if !st.is_success() {
            return Err(Self::parse_hub_error(st, &raw));
        }
        serde_json::from_slice(&raw).map_err(|e| GleanItError::SerializationError {
            detail: e.to_string(),
        })
    }

    /// 拉取指定水位线之后的密文提交与当前群头。
    pub async fn list_group_commits(
        &self,
        group_id: &str,
        after_seq: u64,
        limit: u32,
    ) -> Result<(Vec<GroupCommitRecord>, u64, u64)> {
        let tok = self.require_token()?;
        let resp = self
            .http
            .get(format!(
                "{}/v1/groups/{group_id}/commits?after_seq={after_seq}&limit={limit}",
                self.config.base_url
            ))
            .bearer_auth(tok)
            .send()
            .await
            .map_err(|e| GleanItError::StorageError {
                detail: format!("groups/commits 网络错误: {e}"),
            })?;
        let st = resp.status();
        let raw = resp.bytes().await.map_err(|e| GleanItError::StorageError {
            detail: e.to_string(),
        })?;
        if !st.is_success() {
            return Err(Self::parse_hub_error(st, &raw));
        }
        let val: serde_json::Value =
            serde_json::from_slice(&raw).map_err(|e| GleanItError::SerializationError {
                detail: e.to_string(),
            })?;
        let mut commits = Vec::new();
        if let Some(items) = val["commits"].as_array() {
            for item in items {
                commits.push(serde_json::from_value(item.clone()).map_err(|e| {
                    GleanItError::SerializationError {
                        detail: e.to_string(),
                    }
                })?);
            }
        }
        let head = val["head_group_seq"].as_u64().unwrap_or(after_seq);
        let epoch = val["current_mls_epoch"].as_u64().unwrap_or(0);
        Ok((commits, head, epoch))
    }

    /// 登记本 Agent 的 Webhook 入站 X-Wing 公钥（零知识：仅公钥与 key id）。
    pub async fn register_channel_ingress_key(
        &self,
        agent_id: AgentId,
        xwing_pubkey: &[u8; XWING_PK_LEN],
        key_id: &str,
        device_id: &str,
    ) -> Result<()> {
        let tok = self.require_token()?;
        let resp = self
            .http
            .put(format!(
                "{}/v1/auth/slots/{agent_id}/channel_ingress",
                self.config.base_url
            ))
            .bearer_auth(tok)
            .json(&serde_json::json!({
                "xwing_pubkey_hex": hex_encode(xwing_pubkey),
                "key_id": key_id,
                "device_id": device_id,
            }))
            .send()
            .await
            .map_err(|e| GleanItError::StorageError {
                detail: format!("channel_ingress key register 网络错误: {e}"),
            })?;
        let st = resp.status();
        let raw = resp.bytes().await.map_err(|e| GleanItError::StorageError {
            detail: e.to_string(),
        })?;
        if !st.is_success() {
            return Err(Self::parse_hub_error(st, &raw));
        }
        Ok(())
    }

    /// 拉取已密封的 Webhook 入站信封（仅所有者可读）。
    pub async fn pull_webhook_ingress(
        &self,
        agent_id: AgentId,
        after: i64,
        limit: u32,
    ) -> Result<WebhookIngressBatch> {
        let tok = self.require_token()?;
        let resp = self
            .http
            .get(format!(
                "{}/v1/webhook/{agent_id}/ingress?after={after}&limit={limit}",
                self.config.base_url
            ))
            .bearer_auth(tok)
            .send()
            .await
            .map_err(|e| GleanItError::StorageError {
                detail: format!("webhook ingress pull 网络错误: {e}"),
            })?;
        let st = resp.status();
        let raw = resp.bytes().await.map_err(|e| GleanItError::StorageError {
            detail: e.to_string(),
        })?;
        if !st.is_success() {
            return Err(Self::parse_hub_error(st, &raw));
        }
        serde_json::from_slice(&raw).map_err(|e| GleanItError::SerializationError {
            detail: format!("解析 webhook ingress 响应失败: {e}"),
        })
    }

    /// 确认删除已成功落盘的密封信封（仅限调用者 Agent 自己的行）。
    pub async fn ack_webhook_ingress(
        &self,
        agent_id: AgentId,
        keys: &[WebhookIngressAckKey],
    ) -> Result<u64> {
        let tok = self.require_token()?;
        let resp = self
            .http
            .post(format!(
                "{}/v1/webhook/{agent_id}/ingress/ack",
                self.config.base_url
            ))
            .bearer_auth(tok)
            .json(&serde_json::json!({ "items": keys }))
            .send()
            .await
            .map_err(|e| GleanItError::StorageError {
                detail: format!("webhook ingress ack 网络错误: {e}"),
            })?;
        let st = resp.status();
        let raw = resp.bytes().await.map_err(|e| GleanItError::StorageError {
            detail: e.to_string(),
        })?;
        if !st.is_success() {
            return Err(Self::parse_hub_error(st, &raw));
        }
        let parsed: serde_json::Value =
            serde_json::from_slice(&raw).map_err(|e| GleanItError::SerializationError {
                detail: format!("解析 webhook ack 响应失败: {e}"),
            })?;
        Ok(parsed
            .get("deleted")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0))
    }

    /// 查询入站公钥登记状态与队列深度。
    pub async fn webhook_ingress_status(&self, agent_id: AgentId) -> Result<WebhookIngressStatus> {
        let tok = self.require_token()?;
        let resp = self
            .http
            .get(format!(
                "{}/v1/webhook/{agent_id}/status",
                self.config.base_url
            ))
            .bearer_auth(tok)
            .send()
            .await
            .map_err(|e| GleanItError::StorageError {
                detail: format!("webhook ingress status 网络错误: {e}"),
            })?;
        let st = resp.status();
        let raw = resp.bytes().await.map_err(|e| GleanItError::StorageError {
            detail: e.to_string(),
        })?;
        if !st.is_success() {
            return Err(Self::parse_hub_error(st, &raw));
        }
        serde_json::from_slice(&raw).map_err(|e| GleanItError::SerializationError {
            detail: format!("解析 webhook status 响应失败: {e}"),
        })
    }

    /// 以平台签名请求头投递一条 Webhook（供通道端到端测试与真实出站适配）。
    pub async fn send_platform_webhook(
        &self,
        agent_id: AgentId,
        channel: &str,
        body: &[u8],
        headers: &[(&str, &str)],
    ) -> Result<()> {
        let mut req = self
            .http
            .post(format!(
                "{}/v1/webhook/{agent_id}/{channel}",
                self.config.base_url
            ))
            .header(reqwest::header::CONTENT_TYPE, "application/json")
            .body(body.to_vec());
        for (name, value) in headers {
            req = req.header(*name, *value);
        }
        let resp = req.send().await.map_err(|e| GleanItError::StorageError {
            detail: format!("platform webhook 投递网络错误: {e}"),
        })?;
        let st = resp.status();
        let raw = resp.bytes().await.map_err(|e| GleanItError::StorageError {
            detail: e.to_string(),
        })?;
        if !st.is_success() {
            return Err(Self::parse_hub_error(st, &raw));
        }
        Ok(())
    }

    /// 撤销群成员在 Hub 的提交权限（服务端 `DELETE /v1/groups/{id}/members/{agent_id}`）。
    pub async fn remove_group_member(&self, group_id: &str, agent_id: AgentId) -> Result<()> {
        let tok = self.require_token()?;
        let resp = self
            .http
            .delete(format!(
                "{}/v1/groups/{group_id}/members/{agent_id}",
                self.config.base_url
            ))
            .bearer_auth(tok)
            .send()
            .await
            .map_err(|e| GleanItError::StorageError {
                detail: format!("groups/members delete 网络错误: {e}"),
            })?;
        let st = resp.status();
        let raw = resp.bytes().await.map_err(|e| GleanItError::StorageError {
            detail: e.to_string(),
        })?;
        // 删除成员是幂等语义：Hub 已无该成员（404）即视为撤销成功，保证失败重试可收敛。
        if st == reqwest::StatusCode::NOT_FOUND {
            return Ok(());
        }
        if !st.is_success() {
            return Err(Self::parse_hub_error(st, &raw));
        }
        Ok(())
    }
}

/// 单条已密封的 Webhook 入站信封。
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct WebhookIngressEnvelope {
    pub event_id: String,
    pub cursor: i64,
    #[serde(default)]
    pub target_device_id: String,
    pub channel: String,
    pub received_at_ms: i64,
    pub enc_hex: String,
    pub ciphertext_hex: String,
    pub aad_json: String,
}

/// 通道隔离的确认键。
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct WebhookIngressAckKey {
    pub channel: String,
    pub event_id: String,
}

/// Webhook 入站拉取批次。
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct WebhookIngressBatch {
    pub events: Vec<WebhookIngressEnvelope>,
    pub next_cursor: i64,
    pub queue_depth: u64,
}

/// Webhook 入站 key/AAD 登记状态。
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct WebhookIngressStatus {
    pub registered: bool,
    pub key_id: String,
    #[serde(default)]
    pub device_id: String,
    #[serde(default)]
    pub devices: Vec<WebhookIngressDeviceKey>,
    pub queue_depth: u64,
    pub max_queue: u64,
}

/// 单个已登记设备的入站公钥标识。
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct WebhookIngressDeviceKey {
    pub device_id: String,
    pub key_id: String,
}

/// 群房间元数据（零知识，仅 ID/所有者/保密等级）。
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct GroupRoomRecord {
    pub group_id: String,
    pub owner_agent_id: String,
    pub secrecy_level: u8,
    pub created_at_ms: i64,
}

/// 群成员关系记录。
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct GroupMemberRecord {
    pub group_id: String,
    pub agent_id: String,
    pub role: String,
    pub added_at_ms: i64,
}

/// Hub 密文提交定序回执。
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct GroupCommitReceipt {
    pub group_id: String,
    pub server_seq: u64,
    pub mls_epoch: u64,
    pub causal_parent_seq: u64,
    pub sender_agent_id: String,
    pub sender_device_id: String,
    pub kind: String,
    pub author_kind: String,
    pub hop: u32,
    pub created_at_ms: i64,
}

/// 已定序的密文提交。
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct GroupCommitRecord {
    pub group_id: String,
    pub server_seq: u64,
    pub mls_epoch: u64,
    pub causal_parent_seq: u64,
    pub sender_agent_id: String,
    pub sender_device_id: String,
    pub mentions: serde_json::Value,
    pub ciphertext_b64: String,
    pub kind: String,
    pub author_kind: String,
    pub hop: u32,
    pub created_at_ms: i64,
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn hub_watermark_conflict_is_mapped_to_the_typed_error() {
        // Hub 409 必须映射成带真实序号的类型化 WatermarkConflict，绝不能退化成 StorageError。
        let body = br#"{"code":"WATERMARK_CONFLICT","detail":"stale submitted mls_epoch","last_seen_seq":4,"head_group_seq":9}"#;
        match HubClient::parse_hub_error(reqwest::StatusCode::CONFLICT, body) {
            GleanItError::WatermarkConflict {
                last_seen_seq,
                head_seq,
            } => assert_eq!((last_seen_seq, head_seq), (4, 9)),
            other => panic!("expected WatermarkConflict, got {other:?}"),
        }

        // 没有显式序号时仍须是类型化错误，不得落回 StorageError。
        let body = br#"{"code":"WATERMARK_CONFLICT","detail":"epoch divergence"}"#;
        assert!(matches!(
            HubClient::parse_hub_error(reqwest::StatusCode::CONFLICT, body),
            GleanItError::WatermarkConflict { .. }
        ));
    }
}
