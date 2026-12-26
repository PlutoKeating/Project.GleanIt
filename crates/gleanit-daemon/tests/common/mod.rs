#![allow(dead_code)]

//! 守护进程集成测试共享工具：短路径临时目录。
//!
//! 守护进程会在 `GLEANIT_HOME` 下绑定 `run/daemon.sock`，而 Unix 域套接字路径受
//! Linux `SUN_LEN`（108 字节，含结尾 NUL）硬限制。仓库位于深层目录或 `TMPDIR` 较长时，
//! 普通测试目录名会让 socket 绑定以晦涩错误失败，因此这里统一使用极短的
//! `<临时根目录>/q<pid>-<tag>-<6hex>` 目录，并在创建时提前校验路径预算。

pub mod scratch;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

/// 合成的一片海：`about.md` 是自述，`past.md` 是往事，`you.md` 是关于本人的。
pub fn sea_fixture() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/sea")
}

/// 让他在一个会话里改自己的名字或自述，走的是宿主里真正会走的那条路。
pub fn write_myself(
    client: &gleanit_daemon::IpcClient,
    arguments: serde_json::Value,
) -> Result<(), Box<dyn std::error::Error>> {
    use gleanit_daemon::{IpcRequest, IpcResponse};
    client.call(&IpcRequest::HostToolTicket {
        host: String::from("claude-code"),
        session_id: String::from("seed"),
        tool: String::from("myself"),
        arguments: arguments.clone(),
    })?;
    match client.call(&IpcRequest::HostToolCall {
        host: Some(String::from("claude-code")),
        tool: String::from("myself"),
        arguments,
    })? {
        IpcResponse::HostToolResult {
            is_error: false, ..
        } => Ok(()),
        other => Err(format!("他没改成自己的名字或自述: {other:?}").into()),
    }
}

/// 播种一片海：他给自己起名字、写自述，再带进笔记。
pub fn seed_sea(client: &gleanit_daemon::IpcClient) -> Result<(), Box<dyn std::error::Error>> {
    use gleanit_daemon::{IpcRequest, IpcResponse};
    let fixture = sea_fixture();
    write_myself(
        client,
        serde_json::json!({
            "name": "青羽",
            "about": std::fs::read_to_string(fixture.join("about.md"))?,
            "why": "这是我想用的名字",
        }),
    )?;
    for (file, about_me, expected) in [("past.md", false, 3), ("you.md", true, 2)] {
        match client.call(&IpcRequest::ImportNotes {
            paths: vec![fixture.join(file)],
            about_me,
        })? {
            IpcResponse::ImportNotes(report) if report.added == expected => {}
            other => return Err(format!("带不进 {file}: {other:?}").into()),
        }
    }
    Ok(())
}

/// Unix 域套接字路径预算：`sun_path` 上限 108 字节，预留嵌套片段与安全余量后按 100 校验。
pub const UNIX_SOCKET_PATH_BUDGET: usize = 100;

/// 为最长的嵌套 socket 片段（如 `/gleanit_home/run/daemon.sock`）预留的字节数。
const NESTED_SOCKET_BUDGET: usize = 40;

/// 进程内单调递增序号，配合 pid 与时间熵避免并行测试目录撞名。
static SEQ: AtomicU64 = AtomicU64::new(0);

/// 创建单个测试独占的短临时目录 `<temp>/q<pid>-<tag>-<6hex>`，名称总长 ≤ 24 字节。
///
/// 若 `TMPDIR` 过长导致嵌套 socket 路径逼近 `SUN_LEN`，返回清晰错误而不是等到
/// 绑定 socket 时才失败；目录由调用方守卫负责递归清理。
pub fn temp_root(prefix: &str) -> std::io::Result<PathBuf> {
    let base = scratch::root()?;
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos() as u64);
    let nonce = (nanos ^ (u64::from(std::process::id()) << 20) ^ seq) & 0xff_ffff;
    let tag: String = prefix.chars().take(6).collect();
    let dir = base.join(format!("q{}-{tag}-{nonce:06x}", std::process::id()));
    std::fs::create_dir_all(&dir)?;
    enforce_socket_budget(&dir)?;
    Ok(dir)
}

/// 若目录加上最坏嵌套 socket 片段后仍逼近 `SUN_LEN`，直接给出可诊断的错误。
fn enforce_socket_budget(dir: &Path) -> std::io::Result<()> {
    let worst = dir.as_os_str().len() + NESTED_SOCKET_BUDGET;
    if worst >= UNIX_SOCKET_PATH_BUDGET {
        let dir = dir.display();
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!(
                "测试临时目录过长：{worst} 字节（含嵌套预留 {NESTED_SOCKET_BUDGET}）≥ \
                 {UNIX_SOCKET_PATH_BUDGET} 字节安全上限，Unix socket 路径将超过 SUN_LEN(108)；\
                 请缩短 TMPDIR，当前目录 {dir}"
            ),
        ));
    }
    Ok(())
}
