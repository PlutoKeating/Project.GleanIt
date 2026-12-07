#![allow(dead_code, unused_imports)]
#![forbid(unsafe_code)]
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::todo)]

//! 成员历史与账号吊销回归：
//! - 同步诊断只在显式 opt-in 时输出；
//! - `glit pair revoke` 对未知设备必须给出类型化错误而不是静默 ACK；
//! - 损坏或缺签名的成员状态必须阻断每次守护进程重启。

#[path = "account_controller/common.rs"]
mod account_fixture;
mod common;
#[path = "account_controller/public_pair.rs"]
mod public_pair;

use std::error::Error;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};

use gleanit_daemon::{DaemonConfig, GleanItDaemon};
use gleanit_types::DeviceId;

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

fn offline_config(glit_home: &Path) -> DaemonConfig {
    let mut cfg = DaemonConfig::new_with_witness_mode(
        glit_home.to_path_buf(),
        gleanit_daemon::registry_lease::WitnessMode::Disabled,
    );
    cfg.discovery_search_paths = Some(Vec::new());
    cfg
}

#[test]
fn corrupt_or_unsigned_membership_state_blocks_every_daemon_restart() -> TestResult {
    let tmp = TempDirGuard::new("glit_membership_corrupt")?;
    let glit_home = tmp.path().join("home");
    fs::create_dir_all(&glit_home)?;
    // 先正常生成主权身份（离线也走同一条 load_or_init 成员重放路径）。
    {
        let mut genesis = GleanItDaemon::start(offline_config(&glit_home))?;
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
            let error = GleanItDaemon::start(offline_config(&glit_home))
                .err()
                .ok_or("损坏或缺签名的成员状态不能回退为 genesis")?;
            assert_eq!(error.code().as_str(), "INTEGRITY_VIOLATION");
            assert_eq!(fs::read_to_string(&membership_path)?, invalid);
        }
    }

    Ok(())
}
