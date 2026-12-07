#![allow(dead_code, unused_imports)]
#![forbid(unsafe_code)]
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::todo)]

//! 守护进程与 `glit` CLI 的接入回归测试：
//! 1. 未配置账号时不建网络节点、不写 Hub 会话；本地签名成员历史持久化后可重启；
//! 2. 公开 Registry 的 `glit login` / `glit pair` / `glit nodes` / `glit status`；
//! 3. Go Hub 二进制缓存生命周期。

#[path = "account_controller/common.rs"]
mod account_fixture;
mod common;
#[path = "account_controller/public_pair.rs"]
mod public_pair;

use std::error::Error;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

use gleanit_daemon::{DaemonConfig, GleanItDaemon, IpcClient, IpcRequest, IpcResponse};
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

/// Go Hub 构建缓存：并行 runner 共享同一目标目录，串行化避免互相抢文件。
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

fn offline_config(glit_home: &Path) -> DaemonConfig {
    let mut cfg = DaemonConfig::new_with_witness_mode(
        glit_home.to_path_buf(),
        gleanit_daemon::registry_lease::WitnessMode::Disabled,
    );
    cfg.discovery_search_paths = Some(Vec::new());
    cfg
}

#[test]
fn default_offline_start_preserves_membership_without_creating_network_sessions() -> TestResult {
    let _serial = hub_serial();
    let tmp = TempDirGuard::new("glit_fabric_disabled")?;
    let glit_home = tmp.path().join("home");
    let mut daemon = GleanItDaemon::start(offline_config(&glit_home))?;
    let client = IpcClient::from_runtime_info(daemon.runtime_info(), daemon.ipc_token().to_owned());

    // 1. 状态明确报告 disabled，且既有字段保持不变。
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

    // 2. 未配置账号的公开配对与离线节点查询必须明确拒绝。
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

    // 3. 本地签名成员历史不依赖联网；未登录不能隐式创建账号或旧 Hub 会话。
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

    // 4. 既有 glit status 仍以 0 退出并报告 disabled。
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
    let mut restarted = GleanItDaemon::start(offline_config(&glit_home))?;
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
            !home.0.join("fabric/hub_session.json").exists(),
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
