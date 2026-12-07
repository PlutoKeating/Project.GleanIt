#![allow(dead_code, unused_imports)]
#![forbid(unsafe_code)]
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::todo)]

//! Task 2.3 守护进程与 `glit` CLI 的 fabric 接入回归测试：
//! 1. 未配置账号时不建网络节点、不写账号/Hub会话；本地签名成员历史持久化后可重启；
//! 2. 对接真实 Go `gleanit-hub` 子进程，验证 `glit login` / `glit pair start|join|approve` / `glit nodes` / `glit status`；
//! 3. 错误 PIN 与非法配对短码必须返回类型化错误码，绝不出现 `Ack: ...` 伪装。

#[path = "account_controller/common.rs"]
mod account_fixture;
mod common;
#[path = "account_controller/public_pair.rs"]
mod public_pair;

use std::error::Error;
use std::fs;
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

use gleanit_crypto::{AccountRootKey, DeviceIdentity, hex_encode};
use gleanit_daemon::{
    DaemonConfig, DaemonFabricConfig, GleanItDaemon, GroupRoomRuntime, IpcClient, IpcRequest,
    IpcResponse,
};
use gleanit_fabric::{HubClient, HubClientConfig};
use gleanit_types::{AgentId, DeviceId};
use rcgen::{
    BasicConstraints, CertificateParams, DistinguishedName, DnType, ExtendedKeyUsagePurpose, IsCa,
    Issuer, KeyPair, KeyUsagePurpose, SanType,
};
use uuid::Uuid;

type TestResult = Result<(), Box<dyn Error + Send + Sync>>;

struct TempDirGuard {
    path: PathBuf,
}

impl TempDirGuard {
    fn new(prefix: &str) -> Result<Self, Box<dyn Error + Send + Sync>> {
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
/// Go Hub 集成用例共享本机端口与 Go 构建缓存：并行跑会互相抢端口，
/// 表现为偶发的 `address already in use` / `gleanit-hub exited early`。
/// 用例串行化后 CI 结果才确定；单跑与串行跑语义完全一致。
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

fn repo_root() -> Result<PathBuf, Box<dyn Error + Send + Sync>> {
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

fn compiled_go_hub_binary() -> Result<PathBuf, Box<dyn Error + Send + Sync>> {
    static HUB_BIN: OnceLock<std::result::Result<PathBuf, String>> = OnceLock::new();
    let cached = HUB_BIN.get_or_init(|| {
        let out_dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("glit_go_hub_bin_cache");
        if let Err(e) = fs::create_dir_all(&out_dir) {
            return Err(format!("create hub bin cache dir failed: {e}"));
        }
        // 进程唯一路径：并行 runner 不会互相覆盖/exec 同一文件，也不会无界累积。
        prune_stale_hub_binaries(&out_dir);
        let bin_path = out_dir.join(hub_bin_name());
        build_hub_binary(&bin_path).map(|()| bin_path)
    });
    let path = match cached {
        Ok(path) => path.clone(),
        Err(msg) => return Err(msg.clone().into()),
    };
    if !path.exists() {
        // 上一次 spawn 后已 unlink 运行中的二进制：按需重建到同一路径。
        build_hub_binary(&path)?;
    }
    Ok(path)
}

/// 为单次 spawn 复制一份唯一可执行文件：并行测试绝不共享同一 inode/路径。
fn spawn_copy_of_hub_binary(master: &Path) -> Result<PathBuf, Box<dyn Error + Send + Sync>> {
    let unique = format!(
        "{}-run-{}",
        master.file_name().and_then(|n| n.to_str()).unwrap_or("hub"),
        Uuid::new_v4()
    );
    let path = master.with_file_name(unique);
    fs::copy(master, &path)?;
    Ok(path)
}

fn reserve_free_tcp_port() -> Result<u16, Box<dyn Error + Send + Sync>> {
    let l = TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, 0)))?;
    Ok(l.local_addr()?.port())
}

fn reserve_free_udp_port() -> Result<u16, Box<dyn Error + Send + Sync>> {
    let s = UdpSocket::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, 0)))?;
    Ok(s.local_addr()?.port())
}

struct RunningGoHub {
    _tmp: TempDirGuard,
    https_url: String,
    qad_port: u16,
    ca_cert_der: Vec<u8>,
    ca_cert_pem: String,
    child: Child,
}

struct TestPki {
    ca_cert_der: Vec<u8>,
    ca_cert_pem: String,
    server_cert_pem: String,
    server_key_pem: String,
}

fn generate_test_ca_and_hub_cert() -> Result<TestPki, Box<dyn Error + Send + Sync>> {
    let mut ca_params = CertificateParams::default();
    ca_params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    ca_params.key_usages = vec![
        KeyUsagePurpose::KeyCertSign,
        KeyUsagePurpose::CrlSign,
        KeyUsagePurpose::DigitalSignature,
    ];
    let mut ca_dn = DistinguishedName::new();
    ca_dn.push(DnType::CommonName, "GleanIt Daemon Test Root CA");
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

impl RunningGoHub {
    fn spawn() -> Result<Self, Box<dyn Error + Send + Sync>> {
        let master = compiled_go_hub_binary()?;
        let bin = spawn_copy_of_hub_binary(&master)?;
        let tmp = TempDirGuard::new("glit_daemon_fabric_hub")?;
        let data_dir = tmp.path().join("hub_data");
        fs::create_dir_all(&data_dir)?;

        let pki = generate_test_ca_and_hub_cert()?;
        let cert_path = tmp.path().join("server_cert.pem");
        let key_path = tmp.path().join("server_key.pem");
        fs::write(&cert_path, &pki.server_cert_pem)?;
        fs::write(&key_path, &pki.server_key_pem)?;

        let https_port = reserve_free_tcp_port()?;
        let qad_port = reserve_free_udp_port()?;
        let https_addr = format!("127.0.0.1:{https_port}");
        let qad_addr = format!("127.0.0.1:{qad_port}");
        let https_url = format!("https://127.0.0.1:{https_port}");

        let log_path = tmp.path().join("hub.log");
        let log_file = fs::File::create(&log_path)?;
        let log_err = log_file.try_clone()?;

        let mut child = Command::new(&bin)
            .env("GLEANIT_HUB_ADDR", &https_addr)
            .env("GLEANIT_HUB_QAD_ADDR", &qad_addr)
            .env("GLEANIT_HUB_TLS", "1")
            .env("GLEANIT_HUB_TLS_CERT_FILE", &cert_path)
            .env("GLEANIT_HUB_TLS_KEY_FILE", &key_path)
            .env("GLEANIT_HUB_PUBLIC_URL", &https_url)
            .env("GLEANIT_HUB_DATA_DIR", &data_dir)
            .env("GLEANIT_HUB_RP_ID", "localhost")
            .env("GLEANIT_HUB_WEBHOOK_SECRET_WEBHOOK", "test-webhook-secret")
            .env(
                "GLEANIT_HUB_ALLOWED_ORIGINS",
                format!("https://localhost,{https_url}"),
            )
            .stdin(Stdio::null())
            .stdout(Stdio::from(log_file))
            .stderr(Stdio::from(log_err))
            .spawn()?;
        // 二进制已映射进进程：立即 unlink，运行结束时不会留下任何副本。
        let _ = fs::remove_file(&bin);

        let deadline = Instant::now() + Duration::from_secs(15);
        let mut ready = false;
        while Instant::now() < deadline {
            if let Some(exit) = child.try_wait()? {
                let logs = fs::read_to_string(&log_path).unwrap_or_default();
                return Err(format!("gleanit-hub exited early ({exit}): {logs}").into());
            }
            if TcpStream::connect_timeout(
                &SocketAddr::from((Ipv4Addr::LOCALHOST, https_port)),
                Duration::from_millis(50),
            )
            .is_ok()
            {
                ready = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(30));
        }
        if !ready {
            let _ = child.kill();
            let logs = fs::read_to_string(&log_path).unwrap_or_default();
            return Err(format!("gleanit-hub did not listen in 15s: {logs}").into());
        }

        Ok(Self {
            _tmp: tmp,
            https_url,
            qad_port,
            ca_cert_der: pki.ca_cert_der,
            ca_cert_pem: pki.ca_cert_pem,
            child,
        })
    }
}

impl RunningGoHub {
    fn signal(&self, signal: &str) -> TestResult {
        let pid = self.child.id().to_string();
        let status = Command::new("kill").args([signal, &pid]).status()?;
        if !status.success() {
            return Err(format!("kill {signal} {pid} failed").into());
        }
        Ok(())
    }

    fn pause(&self) -> TestResult {
        self.signal("-STOP")
    }

    fn resume(&self) -> TestResult {
        self.signal("-CONT")
    }
}

impl Drop for RunningGoHub {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn glit_bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_glit"))
}

struct GlitOutput {
    success: bool,
    args: String,
    stdout: String,
    stderr: String,
}

fn run_glit(glit_home: &Path, args: &[&str]) -> Result<GlitOutput, Box<dyn Error + Send + Sync>> {
    let out = Command::new(glit_bin())
        .env("GLEANIT_HOME", glit_home)
        .args(args)
        .output()?;
    Ok(GlitOutput {
        success: out.status.success(),
        args: args.join(" "),
        stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
    })
}

fn read_sovereign_identity(
    glit_home: &Path,
) -> Result<(AgentId, DeviceIdentity, AccountRootKey), Box<dyn Error + Send + Sync>> {
    let path = glit_home.join("identity/sovereign_state.json");
    let raw = fs::read(&path)?;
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
    let ed_seed = hex32(keys["ed25519_seed_hex"].as_str().ok_or("missing seed")?)?;
    let xw_seed = hex32(
        keys["xwing_seed_hex"]
            .as_str()
            .ok_or("missing xwing seed")?,
    )?;
    let root_bytes = hex32(
        keys["root_key_hex"]
            .as_str()
            .ok_or("missing root_key_hex")?,
    )?;
    Ok((
        agent_id,
        DeviceIdentity::from_seeds(device_id, ed_seed, xw_seed)?,
        AccountRootKey::from_bytes(root_bytes),
    ))
}

fn hex32(raw: &str) -> Result<[u8; 32], Box<dyn Error + Send + Sync>> {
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

fn register_daemon_agent_on_hub(
    hub: &RunningGoHub,
    agent_id: AgentId,
    device: &DeviceIdentity,
    root_key: &AccountRootKey,
) -> Result<String, Box<dyn Error + Send + Sync>> {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    let anon = HubClient::new(HubClientConfig {
        base_url: hub.https_url.clone(),
        session_token: None,
        custom_ca_certs_der: vec![hub.ca_cert_der.clone()],
    })?;
    let mut last_err: Option<String> = None;
    let mut session = None;
    for _ in 0..20 {
        match rt.block_on(anon.register_agent_with_eddsa_passkey(agent_id, device, root_key)) {
            Ok(s) => {
                session = Some(s);
                break;
            }
            Err(e) => {
                last_err = Some(e.to_string());
                std::thread::sleep(Duration::from_millis(100));
            }
        }
    }
    let session = session.ok_or_else(|| {
        format!(
            "hub passkey registration never succeeded: {}",
            last_err.unwrap_or_default()
        )
    })?;
    let token = session.session_token.clone();
    let authenticated = anon.with_session_token(session.session_token);
    rt.block_on(authenticated.register_opaque_pin(agent_id, b"842619", root_key))?;
    Ok(token)
}

fn fabric_disabled_config(glit_home: &Path) -> DaemonConfig {
    let mut cfg = DaemonConfig::new(glit_home.to_path_buf());
    cfg.fabric = None;
    cfg
}

#[test]
fn default_offline_start_preserves_membership_without_creating_network_sessions() -> TestResult {
    let _serial = hub_serial();
    // 1. 空环境变量绝不激活 fabric；显式覆盖项按契约解析。
    assert!(DaemonFabricConfig::from_env_pairs(&[]).is_none());
    let enabled = DaemonFabricConfig::from_env_pairs(&[
        (
            String::from("GLEANIT_FABRIC_HUB_URL"),
            String::from("https://hub.example"),
        ),
        (
            String::from("GLEANIT_FABRIC_QAD_PORT"),
            String::from("9999"),
        ),
        (String::from("GLEANIT_FABRIC_MDNS"), String::from("0")),
    ])
    .ok_or("fabric env should enable the section")?;
    assert_eq!(enabled.hub_url, "https://hub.example");
    assert_eq!(enabled.relay_url, "https://hub.example");
    assert_eq!(enabled.qad_port, 9999);
    assert!(!enabled.enable_mdns);
    assert!(enabled.hub_ca_file.is_none());

    let tmp = TempDirGuard::new("glit_fabric_disabled")?;
    let glit_home = tmp.path().join("home");
    let mut daemon = GleanItDaemon::start(fabric_disabled_config(&glit_home))?;
    let client = IpcClient::from_runtime_info(daemon.runtime_info(), daemon.ipc_token().to_owned());

    // 2. 状态明确报告 disabled，且既有字段保持不变。
    match client.call(&IpcRequest::Status)? {
        IpcResponse::Status(st) => {
            assert!(st.pid > 0);
            assert_eq!(st.agent_id, daemon.runtime_info().agent_id);
            assert!(!st.fabric.enabled);
            assert_eq!(st.fabric.lease, "disabled");
            assert!(st.fabric.hub_url.is_none());
            assert!(st.fabric.peer_count == 0);
        }
        other => return Err(format!("expected status, got {other:?}").into()),
    }

    // 3. 未配置账号的公开配对与离线节点查询必须明确拒绝。
    for req in [
        IpcRequest::Account(gleanit_daemon::network_account::Command::Pair(
            gleanit_daemon::network_account::PairCommand::Start,
        )),
        IpcRequest::FabricNodes,
        IpcRequest::Account(gleanit_daemon::network_account::Command::Pair(
            gleanit_daemon::network_account::PairCommand::Resume { passphrase: None },
        )),
        IpcRequest::Account(gleanit_daemon::network_account::Command::Pair(
            gleanit_daemon::network_account::PairCommand::Approve {
                fingerprint: "0".repeat(64),
                passphrase: None,
            },
        )),
    ] {
        match client.call(&req)? {
            IpcResponse::Error { code, detail } => {
                assert_eq!(code, "PERMISSION_DENIED", "unexpected code for {req:?}");
                assert!(!detail.starts_with("Ack"));
            }
            other => return Err(format!("expected PERMISSION_DENIED, got {other:?}").into()),
        }
    }

    for method in [
        "fabric_pair_start",
        "fabric_pair_join",
        "fabric_pair_approve",
    ] {
        let old = serde_json::json!({"method":method,"params":{"pairing_id":"fixture","short_code":"AAAA-BBBB"}});
        assert!(
            serde_json::from_value::<IpcRequest>(old).is_err(),
            "removed short-code IPC must not remain a compatibility path"
        );
    }

    // 4. 本地签名成员历史不依赖联网；未登录不能隐式创建账号或旧Hub会话。
    let membership_path = glit_home.join("fabric/membership_state.json");
    let original_membership = fs::read(&membership_path)?;
    let membership: serde_json::Value = serde_json::from_slice(&original_membership)?;
    assert_eq!(
        membership["membership_log"].as_array().map(Vec::len),
        Some(1)
    );
    assert!(!glit_home.join("fabric/account.sqlite").exists());
    assert!(!glit_home.join("fabric/hub_session.json").exists());
    match client.call(&IpcRequest::Account(
        gleanit_daemon::network_account::Command::Status,
    ))? {
        IpcResponse::Account(gleanit_daemon::network_account::Reply::Status(status)) => {
            assert_eq!(status.state, "auth_required");
            assert!(!status.configured);
        }
        other => return Err(format!("expected account status, got {other:?}").into()),
    }

    // 5. 既有 glit status 仍以 0 退出并报告 disabled。
    let status = run_glit(&glit_home, &["status", "--json"])?;
    assert!(
        status.success,
        "glit status 必须保持成功: {}",
        status.stderr
    );
    let status_json: serde_json::Value = serde_json::from_str(&status.stdout)?;
    assert_eq!(status_json["fabric"]["enabled"], false);
    assert_eq!(status_json["fabric"]["lease"], "disabled");

    let nodes = run_glit(&glit_home, &["nodes"])?;
    assert!(!nodes.success, "fabric 未启用时 glit nodes 必须非零退出");
    assert!(
        nodes.stderr.contains("PERMISSION_DENIED"),
        "glit nodes 必须给出类型化错误: {}",
        nodes.stderr
    );
    assert!(!nodes.stderr.contains("Ack"));

    let original_agent = daemon.runtime_info().agent_id;
    daemon.shutdown()?;
    drop(daemon);
    let mut restarted = GleanItDaemon::start(fabric_disabled_config(&glit_home))?;
    assert_eq!(restarted.runtime_info().agent_id, original_agent);
    assert_eq!(fs::read(&membership_path)?, original_membership);
    assert!(!glit_home.join("fabric/account.sqlite").exists());
    assert!(!glit_home.join("fabric/hub_session.json").exists());
    restarted.shutdown()?;
    Ok(())
}

#[test]
fn glit_login_pair_nodes_and_status_via_public_registry() -> TestResult {
    let fixture = account_fixture::Fixture::new().map_err(|e| e.to_string())?;
    fixture.settings(serde_json::json!({}))?;
    let a = account_fixture::Home::new()?;
    let b = account_fixture::Home::new()?;
    for (index, home) in [&a, &b].iter().enumerate() {
        assert!(home.cli(&["up"])?.status.success());
        assert_eq!(
            public_pair::json(fixture.login(home)?)?["state"],
            if index == 0 {
                "registry_active"
            } else {
                "pairing_required"
            }
        );
    }
    let before = public_pair::json(a.cli(&["status", "--json"])?)?;
    assert_eq!(before["fabric"]["enabled"], true);
    assert_eq!(before["fabric"]["data_sync"], "waiting_direct");
    assert_eq!(
        before["fabric"]["last_direct_sync_ms"],
        serde_json::Value::Null
    );
    assert!(a.cli(&["down"])?.status.success());
    assert!(a.cli(&["up"])?.status.success());
    let reopened = public_pair::json(a.cli(&["login", "--refresh", "--json"])?)?;
    assert_eq!(reopened["state"], "registry_active");
    assert_eq!(reopened["origin"], fixture.origin);
    assert_eq!(fixture.counts().map_err(|e| e.to_string())?["token"], 2);
    public_pair::complete(&a, &b)?;
    let a_id = public_pair::json(a.cli(&["status", "--json"])?)?["device_id"].clone();
    let b_id = public_pair::json(b.cli(&["status", "--json"])?)?["device_id"].clone();
    assert!(a_id != b_id);
    for (home, local, remote) in [(&a, &a_id, &b_id), (&b, &b_id, &a_id)] {
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            let state = public_pair::json(home.cli(&["login", "--status", "--json"])?)?;
            if state["network"]["state"] == "synced" {
                break;
            }
            assert!(Instant::now() < deadline, "public peer did not sync");
            std::thread::sleep(Duration::from_millis(100));
        }
        let nodes = public_pair::json(home.cli(&["nodes", "--json"])?)?;
        assert_eq!(nodes["enabled"], true);
        assert_eq!(&nodes["local_device_id"], local);
        assert!(nodes["peers"].as_array().is_some_and(|peers| {
            peers
                .iter()
                .any(|peer| &peer["device_id"] == remote && peer["path_kind"] == "direct")
        }));
        assert!(home.cli(&["nodes"])?.status.success());
        assert!(home.cli(&["status"])?.status.success());
        let probe = Instant::now();
        assert_eq!(
            public_pair::json(home.cli(&["pair", "status", "--json"])?)?["agent_id"],
            reopened["agent_id"]
        );
        assert!(
            probe.elapsed() < Duration::from_secs(5),
            "status must not wait on the peer"
        );
        assert!(
            gleanit_daemon::load_persisted_session(&home.0).is_none(),
            "public account must not create a Hub token session"
        );
    }
    assert_eq!(fixture.counts().map_err(|e| e.to_string())?["enroll"], 1);
    assert_eq!(
        fixture.counts().map_err(|e| e.to_string())?["appendPosts"],
        1
    );
    Ok(())
}

fn group_json(output: &GlitOutput) -> Result<serde_json::Value, Box<dyn Error + Send + Sync>> {
    if !output.success {
        return Err(format!(
            "glit command failed: `glit {}` stdout={} stderr={}",
            output.args, output.stdout, output.stderr
        )
        .into());
    }
    Ok(serde_json::from_str(&output.stdout)?)
}

// Keep the not-yet-replaced capability/lease runtime assertions independent of
// public account pairing. This uses its existing IPC fixture, never revives the
// removed PIN/token CLI or short-code pairing entry.

fn group_data(
    value: &serde_json::Value,
) -> Result<&serde_json::Value, Box<dyn Error + Send + Sync>> {
    value
        .get("data")
        .ok_or_else(|| "missing IpcResponse data".into())
}

fn group_fabric_config(glit_home: &Path, hub: &RunningGoHub, ca_pem: &Path) -> DaemonConfig {
    let mut cfg = DaemonConfig::new(glit_home.to_path_buf());
    cfg.witness_mode = gleanit_daemon::registry_lease::WitnessMode::Disabled;
    cfg.fabric = Some(DaemonFabricConfig {
        hub_url: hub.https_url.clone(),
        hub_ca_file: Some(ca_pem.to_path_buf()),
        relay_url: hub.https_url.clone(),
        qad_port: hub.qad_port,
        enable_mdns: false,
        enable_direct_objects: false,
        tick_interval_ms: 1_000,
    });
    cfg.discovery_search_paths = Some(Vec::new());
    cfg
}

fn login_with_token(
    glit_home: &Path,
    hub: &RunningGoHub,
    ca_pem: &Path,
    token: &str,
) -> TestResult {
    let out = run_glit(
        glit_home,
        &[
            "login",
            "--hub",
            &hub.https_url,
            "--ca-file",
            &ca_pem.to_string_lossy(),
            "--token",
            token,
            "--json",
        ],
    )?;
    if !out.success {
        return Err(format!("glit login --token failed: {} {}", out.stdout, out.stderr).into());
    }
    Ok(())
}

#[test]
fn go_hub_binary_cache_is_bounded_to_one_copy() -> TestResult {
    let _serial = hub_serial();
    // 生命周期：构建 1 份主副本 → 每次 spawn 用唯一副本（spawn 后立即 unlink）
    // → 进程内始终只有 1 份；死 PID 与旧共享路径在下次启动被清理。
    let dir = std::env::temp_dir().join(format!("glit-hub-cache-{}", Uuid::new_v4()));
    fs::create_dir_all(&dir)?;
    let prefix = format!("gleanit-hub-{}-", std::process::id());
    let count = |dir: &Path| -> usize {
        fs::read_dir(dir)
            .map(|entries| {
                entries
                    .flatten()
                    .filter(|entry| entry.file_name().to_string_lossy().starts_with(&prefix))
                    .count()
            })
            .unwrap_or(0)
    };

    let master = dir.join(hub_bin_name());
    build_hub_binary(&master)?;
    assert_eq!(count(&dir), 1, "build must leave exactly one master copy");

    let run_copy = spawn_copy_of_hub_binary(&master)?;
    assert_eq!(count(&dir), 2, "spawn uses a private copy");
    let mut child = Command::new(&run_copy)
        .env("GLEANIT_HUB_ADDR", "127.0.0.1:0")
        .env("GLEANIT_HUB_DATA_DIR", dir.join("hub-data"))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    fs::remove_file(&run_copy)?;
    let _ = child.kill();
    let _ = child.wait();
    assert_eq!(count(&dir), 1, "only the master copy may remain in-process");

    let stale = dir.join("gleanit-hub-999999-deadbeef");
    fs::write(&stale, b"stale")?;
    let legacy = dir.join("gleanit-hub");
    fs::write(&legacy, b"legacy")?;
    prune_stale_hub_binaries(&dir);
    assert!(!stale.exists(), "dead-pid copies must be pruned");
    assert!(!legacy.exists(), "legacy shared-path copy must be pruned");
    let _ = fs::remove_file(&master);
    let _ = fs::remove_dir_all(&dir);
    Ok(())
}
