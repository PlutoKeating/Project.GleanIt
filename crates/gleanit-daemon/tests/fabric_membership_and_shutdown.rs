#![allow(dead_code, unused_imports)]
#![forbid(unsafe_code)]
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::todo)]

//! Fix Round 1 守护进程回归：
//! - Important #3：Hub 黑洞不可达时心跳在飞，`Status` 仍须在毫秒级返回（内核锁绝不跨网络 I/O）；
//! - Important #4：`glit pair approve` 后新设备真实加入本地 `EpochKeyRing` 并可握手，`glit pair revoke` 后立即被拒；
//! - Important #5：优雅退出时把 `witness_epoch` 主动移交给在线对等节点。

#[path = "account_controller/common.rs"]
mod account_fixture;
mod common;
#[path = "account_controller/public_pair.rs"]
mod public_pair;

use std::collections::BTreeMap;
use std::error::Error;
use std::fs;
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::str::FromStr;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use gleanit_crypto::{AccountRootKey, DeviceIdentity, DevicePublicRecord, EpochKey, EpochKeyRing};
use gleanit_daemon::{
    DaemonConfig, DaemonFabricConfig, FabricStatus, GleanItDaemon, IpcClient, IpcRequest,
    IpcResponse,
};
use gleanit_fabric::{
    FabricNode, FabricNodeConfig, FabricRelaySettings, FabricRpcHandler, FabricRpcRequest,
    FabricRpcResponse, HubClient, HubClientConfig, SpineSyncActor,
};
use gleanit_kernel::{BlindKernel, HeartScheduler, LeasePosture, SleepPhase};
use gleanit_sandbox::{SandboxConfig, SandboxManager};
use gleanit_spine::{MaterializedStore, RusqliteWalStore, SpineEngine};
use gleanit_types::{AgentId, DeviceId, HlcTimestamp};
use iroh::EndpointAddr;
use rcgen::{
    BasicConstraints, CertificateParams, DistinguishedName, DnType, ExtendedKeyUsagePurpose, IsCa,
    Issuer, KeyPair, KeyUsagePurpose, SanType,
};
use uuid::Uuid;

type TestResult = Result<(), Box<dyn Error + Send + Sync>>;
type BoxError = Box<dyn Error + Send + Sync>;

struct TempDirGuard {
    path: PathBuf,
}

impl TempDirGuard {
    fn new(prefix: &str) -> Result<Self, BoxError> {
        let path = common::temp_root(prefix)?;
        Ok(Self { path })
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

/// 本进程专属的 Hub 二进制缓存名（PID + 启动随机后缀），并行 runner 绝不互相覆盖。
/// Go Hub 集成用例共享本机端口：并行跑会偶发抢端口（`address already in use` /
/// `hub exited early`）。用例串行化，保证 CI 确定性。
fn hub_serial() -> MutexGuard<'static, ()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn hub_bin_name() -> &'static str {
    static NAME: OnceLock<String> = OnceLock::new();
    NAME.get_or_init(|| {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos() as u64);
        format!("gleanit-hub-{}-{:08x}", std::process::id(), nanos as u32)
    })
}

/// 清理陈旧缓存：仅删除 PID 已不存在的副本来；绝不碰其他进程或用例的文件。
fn prune_stale_hub_binaries(dir: &Path) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let self_name = hub_bin_name();
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name == self_name {
            continue;
        }
        if !name.starts_with("gleanit-hub") {
            continue;
        }
        // 旧共享路径（gleanit-hub）与无法解析 PID 的历史文件一律清理。
        let pid_alive = name
            .strip_prefix("gleanit-hub-")
            .and_then(|rest| rest.split('-').next())
            .and_then(|pid| pid.parse::<u32>().ok())
            .is_some_and(|pid| Path::new(&format!("/proc/{pid}")).exists());
        if !pid_alive {
            let _ = fs::remove_file(entry.path());
        }
    }
}

fn repo_root() -> Result<PathBuf, BoxError> {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let root = manifest_dir
        .parent()
        .and_then(Path::parent)
        .ok_or("cannot locate workspace root")?;
    Ok(root.to_path_buf())
}

fn build_hub_binary(bin_path: &Path) -> Result<(), String> {
    let root = repo_root().map_err(|e| e.to_string())?;
    let output = Command::new("go")
        .current_dir(root.join("hub"))
        .env("CGO_ENABLED", "0")
        .args([
            "build",
            "-o",
            &bin_path.to_string_lossy(),
            "./cmd/gleanit-hub",
        ])
        .output()
        .map_err(|e| e.to_string())?;
    if output.status.success() {
        Ok(())
    } else {
        Err(format!(
            "go build gleanit-hub failed: {}",
            String::from_utf8_lossy(&output.stderr)
        ))
    }
}

fn compiled_go_hub_binary() -> Result<PathBuf, BoxError> {
    static HUB_BIN: OnceLock<Result<PathBuf, String>> = OnceLock::new();
    let cached = HUB_BIN.get_or_init(|| {
        let out_dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("glit_go_hub_bin_cache");
        fs::create_dir_all(&out_dir).map_err(|e| e.to_string())?;
        // 进程唯一路径：并行 runner 不会互相覆盖/exec 同一文件，也不会无界累积。
        prune_stale_hub_binaries(&out_dir);
        let bin_path = out_dir.join(hub_bin_name());
        build_hub_binary(&bin_path).map(|()| bin_path)
    });
    let path = match cached {
        Ok(p) => p.clone(),
        Err(msg) => return Err(msg.clone().into()),
    };
    if !path.exists() {
        // 上一次 spawn 后已 unlink 运行中的二进制：按需重建到同一路径。
        build_hub_binary(&path)?;
    }
    Ok(path)
}

/// 为单次 spawn 复制一份唯一可执行文件：并行测试绝不共享同一 inode/路径。
fn spawn_copy_of_hub_binary(master: &Path) -> Result<PathBuf, BoxError> {
    let unique = format!(
        "{}-run-{}",
        master.file_name().and_then(|n| n.to_str()).unwrap_or("hub"),
        Uuid::new_v4()
    );
    let path = master.with_file_name(unique);
    fs::copy(master, &path)?;
    Ok(path)
}

fn reserve_tcp_port() -> Result<u16, BoxError> {
    Ok(
        TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, 0)))?
            .local_addr()?
            .port(),
    )
}

fn reserve_udp_port() -> Result<u16, BoxError> {
    Ok(UdpSocket::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, 0)))?
        .local_addr()?
        .port())
}

struct TestPki {
    ca_cert_der: Vec<u8>,
    ca_cert_pem: String,
    server_cert_pem: String,
    server_key_pem: String,
}

fn generate_pki() -> Result<TestPki, BoxError> {
    let mut ca_params = CertificateParams::default();
    ca_params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    ca_params.key_usages = vec![
        KeyUsagePurpose::KeyCertSign,
        KeyUsagePurpose::CrlSign,
        KeyUsagePurpose::DigitalSignature,
    ];
    let mut ca_dn = DistinguishedName::new();
    ca_dn.push(DnType::CommonName, "GleanIt Membership Test CA");
    ca_params.distinguished_name = ca_dn;
    let ca_key = KeyPair::generate()?;
    let ca_cert = ca_params.self_signed(&ca_key)?;
    let ca_issuer = Issuer::from_params(&ca_params, ca_key);

    let mut leaf_params = CertificateParams::default();
    leaf_params.is_ca = IsCa::NoCa;
    leaf_params.key_usages = vec![KeyUsagePurpose::DigitalSignature];
    leaf_params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
    leaf_params.subject_alt_names = vec![
        SanType::IpAddress(std::net::IpAddr::V4(Ipv4Addr::LOCALHOST)),
        SanType::DnsName("localhost".try_into()?),
    ];
    let mut leaf_dn = DistinguishedName::new();
    leaf_dn.push(DnType::CommonName, "127.0.0.1");
    leaf_params.distinguished_name = leaf_dn;
    let leaf_key = KeyPair::generate()?;
    let leaf_cert = leaf_params.signed_by(&leaf_key, &ca_issuer)?;
    Ok(TestPki {
        ca_cert_der: ca_cert.der().to_vec(),
        ca_cert_pem: ca_cert.pem(),
        server_cert_pem: leaf_cert.pem(),
        server_key_pem: leaf_key.serialize_pem(),
    })
}

struct RunningGoHub {
    _tmp: TempDirGuard,
    https_url: String,
    qad_port: u16,
    ca_cert_der: Vec<u8>,
    ca_cert_pem: String,
    child: Child,
}

impl RunningGoHub {
    fn spawn() -> Result<Self, BoxError> {
        let master = compiled_go_hub_binary()?;
        let bin = spawn_copy_of_hub_binary(&master)?;
        let tmp = TempDirGuard::new("glit_daemon_membership_hub")?;
        let data_dir = tmp.path().join("hub_data");
        fs::create_dir_all(&data_dir)?;
        let pki = generate_pki()?;
        let cert_path = tmp.path().join("server_cert.pem");
        let key_path = tmp.path().join("server_key.pem");
        fs::write(&cert_path, &pki.server_cert_pem)?;
        fs::write(&key_path, &pki.server_key_pem)?;

        let https_port = reserve_tcp_port()?;
        let qad_port = reserve_udp_port()?;
        let https_url = format!("https://127.0.0.1:{https_port}");

        let log_path = tmp.path().join("hub.log");
        let log_file = fs::File::create(&log_path)?;
        let log_err = log_file.try_clone()?;
        let mut child = Command::new(&bin)
            .env("GLEANIT_HUB_ADDR", format!("127.0.0.1:{https_port}"))
            .env("GLEANIT_HUB_QAD_ADDR", format!("127.0.0.1:{qad_port}"))
            .env("GLEANIT_HUB_TLS", "1")
            .env("GLEANIT_HUB_TLS_CERT_FILE", &cert_path)
            .env("GLEANIT_HUB_TLS_KEY_FILE", &key_path)
            .env("GLEANIT_HUB_PUBLIC_URL", &https_url)
            .env("GLEANIT_HUB_DATA_DIR", &data_dir)
            .env("GLEANIT_HUB_RP_ID", "localhost")
            .env(
                "GLEANIT_HUB_ALLOWED_ORIGINS",
                format!("https://localhost,{https_url}"),
            )
            .stdin(Stdio::null())
            .stdout(Stdio::from(log_file))
            .stderr(Stdio::from(log_err))
            .spawn()?;
        // 二进制已映射进进程：立即 unlink，运行结束后不留副本。
        let _ = fs::remove_file(&bin);

        let deadline = Instant::now() + Duration::from_secs(15);
        while Instant::now() < deadline {
            if let Some(exit) = child.try_wait()? {
                let logs = fs::read_to_string(&log_path).unwrap_or_default();
                return Err(format!("hub exited early ({exit}): {logs}").into());
            }
            if TcpStream::connect_timeout(
                &SocketAddr::from((Ipv4Addr::LOCALHOST, https_port)),
                Duration::from_millis(50),
            )
            .is_ok()
            {
                return Ok(Self {
                    _tmp: tmp,
                    https_url,
                    qad_port,
                    ca_cert_der: pki.ca_cert_der,
                    ca_cert_pem: pki.ca_cert_pem,
                    child,
                });
            }
            thread::sleep(Duration::from_millis(30));
        }
        let _ = child.kill();
        Err("hub did not listen in 15s".into())
    }
}

impl RunningGoHub {
    fn kill(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Drop for RunningGoHub {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn hex32(raw: &str) -> Result<[u8; 32], BoxError> {
    let bytes = raw.trim().as_bytes();
    if bytes.len() != 64 {
        return Err("expected 64 hex chars".into());
    }
    let mut out = [0u8; 32];
    for i in 0..32 {
        let hi = (bytes[i * 2] as char).to_digit(16).ok_or("invalid hex")?;
        let lo = (bytes[i * 2 + 1] as char)
            .to_digit(16)
            .ok_or("invalid hex")?;
        out[i] = u8::try_from((hi << 4) | lo)?;
    }
    Ok(out)
}

struct SovereignIdentity {
    agent_id: AgentId,
    device: DeviceIdentity,
    root_key: AccountRootKey,
    epoch1_key: [u8; 32],
}

fn read_sovereign_identity(glit_home: &Path) -> Result<SovereignIdentity, BoxError> {
    let raw = fs::read(glit_home.join("identity/sovereign_state.json"))?;
    let val: serde_json::Value = serde_json::from_slice(&raw)?;
    let agent_id: AgentId = val["agent_id"]
        .as_str()
        .ok_or("missing agent_id")?
        .parse()?;
    let device_id: DeviceId = val["device_id"]
        .as_str()
        .ok_or("missing device_id")?
        .parse()?;
    // 密钥材料与身份分开存放。
    let keys: serde_json::Value =
        serde_json::from_slice(&fs::read(glit_home.join("identity/keys.json"))?)?;
    let ed = hex32(keys["ed25519_seed_hex"].as_str().ok_or("seed")?)?;
    let xw = hex32(keys["xwing_seed_hex"].as_str().ok_or("xwing seed")?)?;
    let root = hex32(keys["root_key_hex"].as_str().ok_or("root")?)?;
    let epoch1 = hex32(keys["epoch1_key_hex"].as_str().ok_or("epoch1")?)?;
    Ok(SovereignIdentity {
        agent_id,
        device: DeviceIdentity::from_seeds(device_id, ed, xw)?,
        root_key: AccountRootKey::from_bytes(root),
        epoch1_key: epoch1,
    })
}

fn register_agent_on_hub(
    hub: &RunningGoHub,
    agent_id: AgentId,
    device: &DeviceIdentity,
    root_key: &AccountRootKey,
) -> Result<(), BoxError> {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    let anon = HubClient::new(HubClientConfig {
        base_url: hub.https_url.clone(),
        session_token: None,
        custom_ca_certs_der: vec![hub.ca_cert_der.clone()],
    })?;
    let mut last_err: Option<String> = None;
    for _ in 0..20 {
        match rt.block_on(anon.register_agent_with_eddsa_passkey(agent_id, device, root_key)) {
            Ok(session) => {
                rt.block_on(
                    anon.with_session_token(session.session_token)
                        .register_opaque_pin(agent_id, b"842619", root_key),
                )?;
                return Ok(());
            }
            Err(e) => {
                last_err = Some(e.to_string());
                thread::sleep(Duration::from_millis(100));
            }
        }
    }
    Err(format!("hub registration failed: {}", last_err.unwrap_or_default()).into())
}

fn glit(args: &[&str], glit_home: &Path) -> Result<(bool, String, String), BoxError> {
    let out = Command::new(PathBuf::from(env!("CARGO_BIN_EXE_glit")))
        .env("GLEANIT_HOME", glit_home)
        .args(args)
        .output()?;
    Ok((
        out.status.success(),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    ))
}

fn run_json(args: &[&str], glit_home: &Path) -> Result<serde_json::Value, BoxError> {
    let (ok, stdout, stderr) = glit(args, glit_home)?;
    if !ok {
        return Err(format!("glit {args:?} failed: {stderr}").into());
    }
    Ok(serde_json::from_str(&stdout)?)
}

fn bootstrap_identity(glit_home: &Path, hub: &RunningGoHub) -> Result<SovereignIdentity, BoxError> {
    {
        let mut genesis = GleanItDaemon::start(disabled_config(glit_home))?;
        genesis.shutdown()?;
    }
    let identity = read_sovereign_identity(glit_home)?;
    register_agent_on_hub(hub, identity.agent_id, &identity.device, &identity.root_key)?;
    Ok(identity)
}

fn disabled_config(glit_home: &Path) -> DaemonConfig {
    let mut cfg = DaemonConfig::new(glit_home.to_path_buf());
    cfg.fabric = None;
    cfg
}

fn fabric_config(glit_home: &Path, hub: &RunningGoHub, ca_pem: &Path) -> DaemonConfig {
    let mut cfg = DaemonConfig::new(glit_home.to_path_buf());
    cfg.witness_mode = gleanit_daemon::registry_lease::WitnessMode::Disabled;
    cfg.fabric = Some(DaemonFabricConfig {
        hub_url: hub.https_url.clone(),
        hub_ca_file: Some(ca_pem.to_path_buf()),
        relay_url: hub.https_url.clone(),
        qad_port: hub.qad_port,
        enable_mdns: false,
        enable_direct_objects: true,
        tick_interval_ms: 500,
    });
    cfg.discovery_search_paths = Some(Vec::new());
    cfg
}

fn login_with_pin(glit_home: &Path, hub: &RunningGoHub) -> Result<(), BoxError> {
    let (ok, _out, err) = glit(
        &[
            "login",
            "--hub",
            &hub.https_url,
            "--pin",
            "842619",
            "--json",
        ],
        glit_home,
    )?;
    if !ok {
        return Err(format!("glit login failed: {err}").into());
    }
    Ok(())
}

/// 让 daemon 与 joiner 都可用的同一 Agent 纪元环（含 epoch1 与双方设备）。
fn membership_ring(
    identity: &SovereignIdentity,
    extra_device: &DevicePublicRecord,
) -> Result<EpochKeyRing, BoxError> {
    let mut ring = EpochKeyRing::new_genesis_with_key(
        identity.agent_id,
        &identity.root_key,
        identity.device.public_record(),
        EpochKey::from_bytes(identity.epoch1_key),
    )?;
    let _ = ring.add_device(&identity.root_key, extra_device.clone())?;
    Ok(ring)
}

fn read_pending_joiner(glit_home: &Path) -> Result<DeviceIdentity, BoxError> {
    let raw = fs::read(glit_home.join("fabric/pending_joiner.json"))?;
    let val: serde_json::Value = serde_json::from_slice(&raw)?;
    let device_id: DeviceId = val["device_id"].as_str().ok_or("joiner device")?.parse()?;
    let ed = hex32(val["ed25519_seed_hex"].as_str().ok_or("joiner seed")?)?;
    let xw = hex32(val["xwing_seed_hex"].as_str().ok_or("joiner xwing")?)?;
    Ok(DeviceIdentity::from_seeds(device_id, ed, xw)?)
}

fn relay_settings(hub: &RunningGoHub) -> FabricRelaySettings {
    FabricRelaySettings {
        relay_url: hub.https_url.clone(),
        qad_port: hub.qad_port,
        auth_token: None,
        custom_ca_certs_der: vec![hub.ca_cert_der.clone()],
    }
}

fn daemon_endpoint_id_hex(client: &IpcClient) -> Result<String, BoxError> {
    match client.call(&IpcRequest::Status)? {
        IpcResponse::Status(st) => st
            .fabric
            .endpoint_id_hex
            .ok_or_else(|| "status 缺少 fabric endpoint_id_hex".into()),
        other => Err(format!("unexpected status: {other:?}").into()),
    }
}

fn relay_addr(endpoint_hex: &str, hub: &RunningGoHub) -> Result<EndpointAddr, BoxError> {
    let id = iroh::EndpointId::from_str(endpoint_hex)?;
    Ok(EndpointAddr::new(id).with_relay_url(hub.https_url.parse()?))
}

fn sample_handoff_status(
    client: &IpcClient,
    stage: Option<&str>,
) -> Result<FabricStatus, BoxError> {
    match client.call(&IpcRequest::Status)? {
        IpcResponse::Status(status) => {
            let st = status.fabric;
            if let Some(stage) = stage {
                eprintln!(
                    "handoff {stage}: lease={} witness_epoch={:?} highest_seen_epoch={} direct_objects_enabled={}",
                    st.lease, st.witness_epoch, st.highest_seen_epoch, st.direct_objects_enabled
                );
            }
            Ok(st)
        }
        other => Err(format!("unexpected fabric status: {other:?}").into()),
    }
}

/// 真实合入同步包，并记录优雅退出移交请求的对等节点处理器。
struct HandoffProbe {
    seen: Arc<AtomicBool>,
    counter: Arc<AtomicUsize>,
    sync_pushes: Arc<AtomicUsize>,
    sync_pulls: Arc<AtomicUsize>,
    kernel: Mutex<BlindKernel<RusqliteWalStore>>,
    local_device: DeviceId,
    accepted_epoch: u64,
}

impl FabricRpcHandler for HandoffProbe {
    fn handle_rpc(
        &self,
        _authenticated_peer_device: DeviceId,
        req: FabricRpcRequest,
    ) -> FabricRpcResponse {
        match req {
            FabricRpcRequest::VoluntaryLeaseHandoff { released_epoch, .. } => {
                eprintln!(
                    "handoff probe: observed VoluntaryLeaseHandoff released_epoch={released_epoch}"
                );
                self.seen.store(true, Ordering::SeqCst);
                self.counter.fetch_add(1, Ordering::SeqCst);
                FabricRpcResponse::LeaseHandoffAccepted {
                    new_holder_device_id: self.local_device,
                    new_witness_epoch: self.accepted_epoch,
                }
            }
            FabricRpcRequest::Ping { .. } => FabricRpcResponse::Pong {
                responder_device_id: self.local_device,
                capability: None,
            },
            FabricRpcRequest::PushPackfiles { packs, .. } => {
                if gleanit_fabric::endpoint::SyncDiagnostic::enabled() {
                    eprintln!("sync-handler op=PUSH stage=ENTER packs={}", packs.len());
                }
                let result = (|| -> Result<_, BoxError> {
                    let mut kernel = self
                        .kernel
                        .lock()
                        .map_err(|_| "probe kernel lock poisoned")?;
                    let wall =
                        u64::try_from(SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis())?;
                    Ok(
                        SpineSyncActor::ingest_packfiles_and_rehydrate(&mut kernel, &packs, wall)?
                            .0,
                    )
                })();
                match result {
                    Ok(ingested_events) => {
                        self.sync_pushes.fetch_add(1, Ordering::SeqCst);
                        eprintln!(
                            "handoff probe: accepted sync push packs={} ingested_events={ingested_events}",
                            packs.len()
                        );
                        FabricRpcResponse::PackfilesAck { ingested_events }
                    }
                    Err(error) => {
                        sample_probe_error("PUSH", error.as_ref());
                        FabricRpcResponse::Error {
                            code: String::from("STORAGE_ERROR"),
                            detail: error.to_string(),
                        }
                    }
                }
            }
            FabricRpcRequest::PullPackfiles { known_heads, .. } => {
                if gleanit_fabric::endpoint::SyncDiagnostic::enabled() {
                    eprintln!("sync-handler op=PULL stage=ENTER");
                }
                let result = (|| -> Result<_, BoxError> {
                    let kernel = self
                        .kernel
                        .lock()
                        .map_err(|_| "probe kernel lock poisoned")?;
                    let heads: BTreeMap<DeviceId, u64> = known_heads.into_iter().collect();
                    Ok(kernel
                        .spine()
                        .store()
                        .list_packfiles()?
                        .into_iter()
                        .filter(|pack| {
                            pack.aad.last_seq > heads.get(&pack.aad.device_id).copied().unwrap_or(0)
                        })
                        .collect::<Vec<_>>())
                })();
                match result {
                    Ok(packs) => {
                        self.sync_pulls.fetch_add(1, Ordering::SeqCst);
                        eprintln!("handoff probe: accepted sync pull packs={}", packs.len());
                        FabricRpcResponse::PackfilesBatch { packs }
                    }
                    Err(error) => {
                        sample_probe_error("PULL", error.as_ref());
                        FabricRpcResponse::Error {
                            code: String::from("STORAGE_ERROR"),
                            detail: error.to_string(),
                        }
                    }
                }
            }
            _ => FabricRpcResponse::Error {
                code: String::from("PERMISSION_DENIED"),
                detail: String::from("unsupported op in handoff probe"),
            },
        }
    }
}

fn sample_probe_error(operation: &'static str, error: &(dyn std::error::Error + 'static)) {
    if gleanit_fabric::endpoint::SyncDiagnostic::enabled() {
        let code = error
            .downcast_ref::<gleanit_types::GleanItError>()
            .map_or("UNTYPED_FIXTURE_ERROR", |error| error.code().as_str());
        eprintln!("sync-handler op={operation} stage=ERR code={code}");
    }
}

fn sample_handoff_deadline(pushes: &AtomicUsize, pulls: &AtomicUsize) {
    if !gleanit_fabric::endpoint::SyncDiagnostic::enabled() {
        return;
    }
    gleanit_fabric::endpoint::SyncDiagnostic::snapshot();
    eprintln!(
        "sync-deadline pushes={} pulls={}",
        pushes.load(Ordering::SeqCst),
        pulls.load(Ordering::SeqCst)
    );
}

// Run only the selected regression in a child so opt-in and stderr are process-local.
fn diagnostic_child(name: &str, enabled: bool) -> Result<std::process::Output, BoxError> {
    let mut command = Command::new(std::env::current_exe()?);
    command
        .args([name, "--exact", "--nocapture", "--test-threads=1"])
        .env("GLEANIT_SYNC_DIAGNOSTIC_CHILD", "1")
        .env_remove("GLEANIT_SYNC_DIAGNOSTIC");
    if enabled {
        command.env("GLEANIT_SYNC_DIAGNOSTIC", "stages");
    }
    Ok(command.output()?)
}

#[test]
fn sync_diagnostic_deadline_requires_opt_in() -> TestResult {
    if std::env::var_os("GLEANIT_SYNC_DIAGNOSTIC_CHILD").is_some() {
        sample_handoff_deadline(&AtomicUsize::new(1), &AtomicUsize::new(2));
        return Ok(());
    }
    let off = diagnostic_child("sync_diagnostic_deadline_requires_opt_in", false)?;
    let on = diagnostic_child("sync_diagnostic_deadline_requires_opt_in", true)?;
    assert!(off.status.success() && on.status.success());
    assert!(!String::from_utf8(off.stderr)?.contains("sync-"));
    let output = String::from_utf8(on.stderr)?;
    if cfg!(debug_assertions) {
        assert!(output.contains("sync-deadline inflight=0"));
        assert!(output.contains("sync-deadline pushes=1 pulls=2"));
    } else {
        assert!(!output.contains("sync-"));
    }
    Ok(())
}

#[cfg(debug_assertions)]
struct ReacquireProbe {
    hub_db: PathBuf,
    pulls: Arc<AtomicUsize>,
    cancel_second: bool,
    release: Arc<AtomicBool>,
    blocked: Arc<AtomicBool>,
    local_device: DeviceId,
}

#[cfg(debug_assertions)]
impl FabricRpcHandler for ReacquireProbe {
    fn handle_rpc(&self, _: DeviceId, req: FabricRpcRequest) -> FabricRpcResponse {
        match req {
            FabricRpcRequest::Ping { .. } => FabricRpcResponse::Pong {
                responder_device_id: self.local_device,
                capability: None,
            },
            FabricRpcRequest::PushPackfiles { .. } => {
                FabricRpcResponse::PackfilesAck { ingested_events: 0 }
            }
            FabricRpcRequest::PullPackfiles { .. } => {
                let pull = self.pulls.fetch_add(1, Ordering::SeqCst) + 1;
                if pull == 1 {
                    // Expire only this synthetic Hub lease. The real renew then demotes
                    // the daemon, and the next tick must fetch before and after acquire.
                    let expired = rusqlite::Connection::open(&self.hub_db)
                        .and_then(|db| db.execute("UPDATE leases SET expires_at_ms = 0", []));
                    if !matches!(expired, Ok(1)) {
                        return FabricRpcResponse::Error {
                            code: "STORAGE_ERROR".into(),
                            detail: "fixture lease expiry failed".into(),
                        };
                    }
                }
                if pull >= 3 && self.cancel_second {
                    self.blocked.store(true, Ordering::SeqCst);
                    while !self.release.load(Ordering::SeqCst) {
                        thread::sleep(Duration::from_millis(10));
                    }
                }
                FabricRpcResponse::PackfilesBatch { packs: Vec::new() }
            }
            _ => FabricRpcResponse::Error {
                code: "PERMISSION_DENIED".into(),
                detail: "fixture control unsupported".into(),
            },
        }
    }
}

#[cfg(debug_assertions)]
struct ReleaseProbeOnDrop(Arc<AtomicBool>);

#[cfg(debug_assertions)]
impl Drop for ReleaseProbeOnDrop {
    fn drop(&mut self) {
        self.0.store(true, Ordering::SeqCst);
    }
}

#[cfg(debug_assertions)]
#[derive(Clone, Copy)]
enum ReacquireExit {
    Complete,
    Error,
    Unwind,
}

#[cfg(debug_assertions)]
fn sample_reacquire_tick(cancel_second: bool, exit: ReacquireExit) -> TestResult {
    let _serial = hub_serial();
    let hub = RunningGoHub::spawn()?;
    let tmp = TempDirGuard::new("glit_sync_counts")?;
    let home = tmp.path().join("home");
    fs::create_dir_all(&home)?;
    let ca = tmp.path().join("hub_ca.pem");
    fs::write(&ca, &hub.ca_cert_pem)?;
    let identity = bootstrap_identity(&home, &hub)?;
    let mut daemon = GleanItDaemon::start(fabric_config(&home, &hub, &ca))?;
    let client = IpcClient::from_runtime_info(daemon.runtime_info(), daemon.ipc_token().to_owned());
    login_with_pin(&home, &hub)?;
    let start = run_json(&["pair", "start", "--hub", &hub.https_url, "--json"], &home)?;
    let code = start["pair_code"].as_str().ok_or("pair code missing")?;
    for action in ["join", "approve"] {
        run_json(
            &[
                "pair",
                action,
                "--hub",
                &hub.https_url,
                "--code",
                code,
                "--json",
            ],
            &home,
        )?;
    }
    let joiner = read_pending_joiner(&home)?;
    let pulls = Arc::new(AtomicUsize::new(0));
    let release = Arc::new(AtomicBool::new(false));
    let blocked = Arc::new(AtomicBool::new(false));
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    // Declared after rt: on error/unwind this releases the blocking handler before
    // Tokio runtime Drop waits for it. Normal shutdown releases it explicitly too.
    let release_guard = ReleaseProbeOnDrop(Arc::clone(&release));
    let node = rt.block_on(FabricNode::bind_with_direct_objects(
        FabricNodeConfig {
            agent_id: identity.agent_id,
            device: joiner.clone(),
            epoch_ring: membership_ring(&identity, &joiner.public_record())?,
            bind_ipv4: Some(SocketAddr::from((Ipv4Addr::LOCALHOST, 0))),
            enable_mdns: false,
            discover_overlay_interfaces: false,
            relay: Some(relay_settings(&hub)),
            local_capabilities: None,
        },
        Some(Arc::new(ReacquireProbe {
            hub_db: hub._tmp.path().join("hub_data/hub.sqlite"),
            pulls: Arc::clone(&pulls),
            cancel_second,
            release: Arc::clone(&release),
            blocked: Arc::clone(&blocked),
            local_device: joiner.device_id(),
        })),
        true,
    ))?;
    let addr = relay_addr(&daemon_endpoint_id_hex(&client)?, &hub)?;
    node.register_peer_addr(addr.clone());
    let pong = rt.block_on(node.send_rpc(
        addr,
        &FabricRpcRequest::Ping {
            agent_id: identity.agent_id,
            sender_device_id: joiner.device_id(),
        },
    ))?;
    assert!(matches!(pong, FabricRpcResponse::Pong { .. }));
    let deadline = Instant::now() + Duration::from_secs(20);
    let reached = loop {
        if blocked.load(Ordering::SeqCst) {
            match exit {
                ReacquireExit::Complete => (),
                ReacquireExit::Error => {
                    eprintln!("fixture-early-exit mode=error handler_blocked=true");
                    return Err("injected status error".into());
                }
                ReacquireExit::Unwind => {
                    eprintln!("fixture-early-exit mode=unwind handler_blocked=true");
                    std::panic::resume_unwind(Box::new("injected status unwind"))
                }
            }
        }
        let status = sample_handoff_status(&client, None)?;
        if pulls.load(Ordering::SeqCst) >= 3
            && status.lease
                == if cancel_second {
                    "partition_local"
                } else {
                    "witnessed"
                }
        {
            break true;
        }
        if Instant::now() >= deadline {
            break false;
        }
        thread::sleep(Duration::from_millis(20));
    };
    drop(release_guard);
    daemon.shutdown()?;
    rt.block_on(node.shutdown());
    assert!(reached, "reacquisition must reach its second fetch");
    Ok(())
}

#[cfg(debug_assertions)]
fn assert_reacquire_counts(name: &str, cancel_second: bool) -> TestResult {
    if std::env::var_os("GLEANIT_SYNC_DIAGNOSTIC_CHILD").is_some() {
        return sample_reacquire_tick(cancel_second, ReacquireExit::Complete);
    }
    let output = diagnostic_child(name, true)?;
    assert!(output.status.success(), "reacquisition fixture failed");
    let stderr = String::from_utf8(output.stderr)?;
    let expected = if cancel_second {
        "targets=1 entered=2 completed=1 cancelled=1"
    } else {
        "targets=1 entered=2 completed=2 cancelled=0"
    };
    // Preserve only already-safe stage evidence, never arbitrary child errors.
    for line in stderr.lines().filter(|line| line.starts_with("sync-")) {
        eprintln!("{line}");
    }
    assert!(
        stderr.lines().any(|line| line.starts_with("sync-end ")
            && line.contains("op=TICK ")
            && line.ends_with(expected)),
        "tick must retain both fetch counts: {expected}"
    );
    Ok(())
}

#[test]
fn unreachable_hub_keeps_daemon_status_responsive_while_tick_is_in_flight() -> TestResult {
    let _serial = hub_serial();
    let tmp = TempDirGuard::new("glit_daemon_fabric_responsive")?;
    let glit_home = tmp.path().join("home");
    fs::create_dir_all(&glit_home)?;

    // 1. 黑洞 Hub：接受 TCP 连接但永不响应 TLS 握手，让 Hub 调用一直挂到 3s 硬超时。
    let blackhole = TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, 0)))?;
    let blackhole_port = blackhole.local_addr()?.port();
    let keep_alive: Arc<std::sync::Mutex<Vec<TcpStream>>> =
        Arc::new(std::sync::Mutex::new(Vec::new()));
    let keep_clone = Arc::clone(&keep_alive);
    let stop = Arc::new(AtomicBool::new(false));
    let stop_clone = Arc::clone(&stop);
    blackhole.set_nonblocking(true)?;
    let accept_thread = thread::spawn(move || {
        while !stop_clone.load(Ordering::Relaxed) {
            match blackhole.accept() {
                Ok((stream, _)) => {
                    if let Ok(mut guard) = keep_clone.lock() {
                        guard.push(stream);
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(10));
                }
                Err(_) => break,
            }
        }
    });

    // 2. 生成身份并伪造一份已登录会话（仅用于驱动心跳，Hub 永远不可达）。
    {
        let mut genesis = GleanItDaemon::start(disabled_config(&glit_home))?;
        genesis.shutdown()?;
    }
    let identity = read_sovereign_identity(&glit_home)?;
    let blackhole_url = format!("https://127.0.0.1:{blackhole_port}");
    let session = serde_json::json!({
        "hub_url": blackhole_url,
        "hub_ca_file": null,
        "relay_url": blackhole_url,
        "qad_port": 7842,
        "session_token": "synthetic-token-for-responsiveness-probe",
        "account_id": "synthetic",
        "agent_id": identity.agent_id.to_string(),
        "device_id": identity.device.device_id().to_string(),
    });
    fs::create_dir_all(glit_home.join("fabric"))?;
    fs::write(
        glit_home.join("fabric/hub_session.json"),
        serde_json::to_vec_pretty(&session)?,
    )?;

    let mut cfg = DaemonConfig::new(glit_home.clone());
    cfg.witness_mode = gleanit_daemon::registry_lease::WitnessMode::Disabled;
    cfg.fabric = Some(DaemonFabricConfig {
        hub_url: blackhole_url.clone(),
        hub_ca_file: None,
        relay_url: blackhole_url,
        qad_port: 7842,
        enable_mdns: false,
        enable_direct_objects: false,
        tick_interval_ms: 300,
    });
    cfg.discovery_search_paths = Some(Vec::new());
    let mut daemon = GleanItDaemon::start(cfg)?;
    let client = IpcClient::from_runtime_info(daemon.runtime_info(), daemon.ipc_token().to_owned());

    // 3. 至少覆盖两个心跳周期：轮询 Status 并在有心跳在飞时断言毫秒级响应。
    let sample_deadline = Instant::now() + Duration::from_secs(12);
    let mut max_latency = Duration::ZERO;
    let mut samples = 0usize;
    while Instant::now() < sample_deadline {
        let started = Instant::now();
        match client.call(&IpcRequest::Status)? {
            IpcResponse::Status(_) => {}
            other => return Err(format!("unexpected status response: {other:?}").into()),
        }
        let elapsed = started.elapsed();
        max_latency = max_latency.max(elapsed);
        samples += 1;
        thread::sleep(Duration::from_millis(20));
    }
    assert!(samples > 100, "采样次数过少: {samples}");
    assert!(
        max_latency < Duration::from_millis(500),
        "Hub 不可达时 Status 必须保持毫秒级响应（实测最大 {max_latency:?}）；内核锁严禁跨网络 I/O"
    );

    // 4. 心跳确实执行过（失败并被降级为分区受限），证明确有网络 tick 在采样期间发生。
    match client.call(&IpcRequest::Status)? {
        IpcResponse::Status(st) => {
            assert_eq!(st.fabric.lease, "partition_local");
            assert!(st.fabric.witness_epoch.is_none());
        }
        other => return Err(format!("unexpected status: {other:?}").into()),
    }

    daemon.shutdown()?;
    stop.store(true, Ordering::Relaxed);
    let _ = accept_thread.join();
    Ok(())
}

#[test]
fn revoke_of_unknown_device_is_a_typed_error_not_a_silent_ack() -> TestResult {
    let fixture = account_fixture::Fixture::new().map_err(|e| e.to_string())?;
    let home = account_fixture::Home::new()?;
    assert!(home.cli(&["up"])?.status.success());
    public_pair::json(fixture.login(&home)?)?;
    let membership = fs::read(home.0.join("fabric/membership_state.json"))?;
    let failed = home.cli(&[
        "pair",
        "revoke",
        "--device",
        &DeviceId::new_v4().to_string(),
        "--json",
    ])?;
    assert!(!failed.status.success());
    assert!(String::from_utf8_lossy(&failed.stderr).contains("[PERMISSION_DENIED]"));
    assert!(
        failed.stdout.is_empty(),
        "unknown device must not receive an ACK"
    );
    assert!(fs::read(home.0.join("fabric/membership_state.json"))? == membership);
    assert_eq!(
        fixture.counts().map_err(|e| e.to_string())?["appendPosts"],
        0
    );
    Ok(())
}

#[test]
fn corrupt_or_unsigned_membership_state_blocks_every_daemon_restart() -> TestResult {
    let _serial = hub_serial();
    let tmp = TempDirGuard::new("glit_membership_corrupt")?;
    let glit_home = tmp.path().join("home");
    fs::create_dir_all(&glit_home)?;
    // 先正常生成主权身份（fabric 关闭也走同一条 load_or_init 成员重放路径）。
    {
        let mut genesis = GleanItDaemon::start(disabled_config(&glit_home))?;
        genesis.shutdown()?;
    }

    let fabric_dir = glit_home.join("fabric");
    fs::create_dir_all(&fabric_dir)?;
    let membership_path = fabric_dir.join("membership_state.json");

    for invalid in [
        "{ this is not json",
        r#"{"extra_epoch_keys":[[7,"not-a-hex-key"]],"peer_devices":[]}"#,
        r#"{"extra_epoch_keys":[],"peer_devices":[]}"#,
        r#"{"extra_epoch_keys":[],"peer_devices":[],"membership_log":[]}"#,
    ] {
        fs::write(&membership_path, invalid)?;
        for _ in 0..2 {
            let error = GleanItDaemon::start(disabled_config(&glit_home))
                .err()
                .ok_or("损坏或缺签名的成员状态不能回退为 genesis")?;
            assert_eq!(error.code().as_str(), "INTEGRITY_VIOLATION");
            assert_eq!(fs::read_to_string(&membership_path)?, invalid);
        }
    }

    Ok(())
}

fn hex_encode_seed(seed: &[u8; 32]) -> String {
    let mut out = String::with_capacity(64);
    for b in seed {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

#[test]
fn channel_send_under_partition_local_queues_outbox_and_refuses_public_send() -> TestResult {
    let _serial = hub_serial();
    let tmp = TempDirGuard::new("glit_channel_outbox_fence")?;
    let glit_home = tmp.path().join("home");
    fs::create_dir_all(glit_home.join("secrets"))?;
    fs::write(
        glit_home.join("secrets/webhook.json"),
        serde_json::json!({"url": "https://127.0.0.1:9/hook"}).to_string(),
    )?;

    let blackhole = TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, 0)))?;
    let blackhole_port = blackhole.local_addr()?.port();
    let keep_alive: Arc<std::sync::Mutex<Vec<TcpStream>>> =
        Arc::new(std::sync::Mutex::new(Vec::new()));
    let keep_clone = Arc::clone(&keep_alive);
    let stop = Arc::new(AtomicBool::new(false));
    let stop_clone = Arc::clone(&stop);
    blackhole.set_nonblocking(true)?;
    let accept_thread = thread::spawn(move || {
        while !stop_clone.load(Ordering::Relaxed) {
            match blackhole.accept() {
                Ok((stream, _)) => {
                    if let Ok(mut guard) = keep_clone.lock() {
                        guard.push(stream);
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(10));
                }
                Err(_) => break,
            }
        }
    });

    {
        let mut genesis = GleanItDaemon::start(disabled_config(&glit_home))?;
        genesis.shutdown()?;
    }
    let identity = read_sovereign_identity(&glit_home)?;
    let blackhole_url = format!("https://127.0.0.1:{blackhole_port}");
    let session = serde_json::json!({
        "hub_url": blackhole_url,
        "hub_ca_file": null,
        "relay_url": blackhole_url,
        "qad_port": 7842,
        "session_token": "synthetic-partition-token",
        "account_id": "synthetic",
        "agent_id": identity.agent_id.to_string(),
        "device_id": identity.device.device_id().to_string(),
    });
    fs::create_dir_all(glit_home.join("fabric"))?;
    fs::write(
        glit_home.join("fabric/hub_session.json"),
        serde_json::to_vec_pretty(&session)?,
    )?;

    let mut cfg = DaemonConfig::new(glit_home.clone());
    cfg.witness_mode = gleanit_daemon::registry_lease::WitnessMode::Disabled;
    cfg.fabric = Some(DaemonFabricConfig {
        hub_url: blackhole_url.clone(),
        hub_ca_file: None,
        relay_url: blackhole_url,
        qad_port: 7842,
        enable_mdns: false,
        enable_direct_objects: false,
        tick_interval_ms: 250,
    });
    cfg.discovery_search_paths = Some(Vec::new());
    let mut daemon = GleanItDaemon::start(cfg)?;
    let client = IpcClient::from_runtime_info(daemon.runtime_info(), daemon.ipc_token().to_owned());
    for channel in ["webhook", "feishu"] {
        match client.call(&IpcRequest::ChannelEnable {
            channel: String::from(channel),
        })? {
            IpcResponse::ChannelUpdate(row) => assert!(row.enabled),
            other => return Err(format!("unexpected channel enable: {other:?}").into()),
        }
    }

    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        if let IpcResponse::Status(st) = client.call(&IpcRequest::Status)?
            && st.fabric.lease == "partition_local"
        {
            break;
        }
        if Instant::now() >= deadline {
            return Err("fabric never entered partition_local".into());
        }
        thread::sleep(Duration::from_millis(100));
    }

    match client.call(&IpcRequest::Status)? {
        IpcResponse::Status(st) => {
            let feishu = st
                .channels
                .iter()
                .find(|h| h.channel == "feishu")
                .ok_or("missing feishu health")?;
            assert_eq!(feishu.bound_witness_epoch, None);
            assert!(feishu.holder_device_id.is_none());
            assert_eq!(st.fabric.lease, "partition_local");
        }
        other => return Err(format!("unexpected status: {other:?}").into()),
    }

    for channel in ["webhook", "feishu"] {
        match client.call(&IpcRequest::ChannelDeliver {
            channel: String::from(channel),
            destination: None,
            text: format!("CANARY-PARTITION-OUTBOX-{channel}"),
        })? {
            IpcResponse::Error { code, .. } => assert_eq!(code, "PARTITION_RESTRICTED"),
            other => {
                return Err(format!("partition send must be queued, got {other:?}").into());
            }
        }
    }

    let db = rusqlite::Connection::open(glit_home.join("spine/spine.sqlite"))?;
    let payloads: Vec<String> = {
        let mut stmt = db.prepare(
            "SELECT payload_utf8 FROM spine_events WHERE payload_utf8 LIKE '%outbox_queued%'",
        )?;
        let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
        rows.collect::<std::result::Result<Vec<_>, _>>()?
    };
    assert!(
        payloads
            .iter()
            .any(|p| p.contains("CANARY-PARTITION-OUTBOX-webhook"))
    );
    assert!(
        payloads
            .iter()
            .any(|p| p.contains("CANARY-PARTITION-OUTBOX-feishu") && p.contains("feishu")),
        "stateful feishu send must also be persisted to Outbox"
    );

    daemon.shutdown()?;
    stop.store(true, Ordering::Relaxed);
    let _ = accept_thread.join();
    Ok(())
}

/// 以独立进程的方式跑 `glit`，带上连到测试 Hub 所需的环境（自签名证书、短心跳）。
fn glit_env(
    args: &[&str],
    glit_home: &Path,
    hub: &RunningGoHub,
    ca_pem: &Path,
) -> Result<std::process::Output, BoxError> {
    Ok(Command::new(PathBuf::from(env!("CARGO_BIN_EXE_glit")))
        .env("GLEANIT_HOME", glit_home)
        .env("GLEANIT_DAEMON_BIN", env!("CARGO_BIN_EXE_gleanitd"))
        .env("GLEANIT_LEASE_WITNESS", "legacy-hub")
        .env("GLEANIT_FABRIC_HUB_URL", &hub.https_url)
        .env("GLEANIT_FABRIC_HUB_CA_FILE", ca_pem)
        .env("GLEANIT_FABRIC_QAD_PORT", hub.qad_port.to_string())
        .env("GLEANIT_FABRIC_MDNS", "0")
        .env("GLEANIT_DIRECT_OBJECTS", "local-acceptance")
        .env("GLEANIT_FABRIC_TICK_MS", "400")
        .env("GLEANIT_HUB_URL", &hub.https_url)
        .env("GLEANIT_REFLECT", "0")
        .args(args)
        .stdin(Stdio::piped())
        .output()?)
}

fn memories_of(glit_home: &Path) -> Result<Vec<serde_json::Value>, BoxError> {
    let client = IpcClient::connect_from_home(glit_home)?.ok_or("守护进程没在运行")?;
    let response = serde_json::to_value(client.call(&IpcRequest::SeaMemories {
        query: None,
        state: Some(String::from("all")),
        cursor: None,
        limit: Some(200),
    })?)?;
    Ok(response["data"]["items"]
        .as_array()
        .cloned()
        .unwrap_or_default())
}
