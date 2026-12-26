#![forbid(unsafe_code)]
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::todo)]

//! `glit` — GleanIt 唯一简写终端命令行入口（自动本地 IPC 薄客户端切换，杜绝 `SQLITE_BUSY`）。

use std::fs::{self, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use gleanit_daemon::host_connect::{
    ClaudeCodeTarget, StatusLineOutcome, connect_claude_code, disconnect_claude_code,
    doctor_claude_code,
};
use gleanit_daemon::host_hook::{HOST_CLAUDE_CODE, run_hook, run_status_line};
use gleanit_daemon::{
    DelegateRunRequest, IpcClient, IpcRequest, IpcResponse, export_offline_or_via_ipc,
    resolve_gleanit_home, restore_offline,
};
use gleanit_harness::{
    CodingAgentKind, DiscoveryConfig, discover_coding_agents, discover_coding_agents_patiently,
};
use gleanit_kernel::CleanRoomVerifierDag;
use gleanit_sandbox::SandboxCommand;
use gleanit_spine::ZipExportOptions;
use gleanit_types::{DeviceId, GleanItError, Result};

const VERSION_BANNER: &str = concat!("glit (GleanIt CLI) ", env!("CARGO_PKG_VERSION"));

const USAGE_TEXT: &str = "\
Usage:
  glit <COMMAND> [OPTIONS]

Commands:
  up          Start local gleanitd daemon and wait until it is ready
  install     Register an unpacked runtime (internal: used by the Windows installer);
              writes install/receipt.json and, on Windows, the logon task
  uninstall   Undo the sign-in start and every host connection, then stop the daemon; memories stay
              (Windows and macOS; on Linux use install.sh --uninstall)
  connect     Attach to the hosts on this machine (Claude Code, Codex, OpenCode, DeepSeek Harness);
              --undo detaches cleanly; --profile <p> picks the dsh profile (default web)
  doctor      Check, host by host, that his core, memories and signals get through
  down        Gracefully shut down running gleanitd
  open        Open the local governance surface (prints the URL when no desktop is available)
  feedback    Tell us how it feels: opens an anonymous form in your browser; nothing is sent from here
  status      Show daemon, sovereign spine and fabric status
  agents      Discover installed Coding Agents (<10ms parallel probe)
  rate        Who vouches for each host and how people rate it; --refresh fetches the latest ratings;
              rate <host> <1-5> [--why listens,honest] rates it anonymously (sent hours later, without your account);
              rate <host> --withhold drops one that has not been sent yet
  delegate    Hand one task to a local coding agent in an isolated worktree; verified in the clean room
  export      Export readable Markdown + Spine ZIP; with a passphrase it also carries a recovery bundle
  import      Restore an export into an empty home (asks for the export passphrase; --open reads the open format, no passphrase)
  approve     List what waits for your decision; approve <id> applies it, --deny drops it
  identity    Show his name and how he describes himself; he writes both
  bring       Bring in notes, host rule files, chat exports and character cards as memories;
              --about-me files them under what he knows about you;
              --undo <batch> takes a batch back out; --watch <dir> keeps a notes folder flowing in
              --before-pairing brings in what this machine remembered before it was paired
  reflect     Have him look back on recent sessions now (normally runs by itself while you are away);
              --quiet stops him from bringing things up first, --speak-first turns it back on;
              --explore sends him out to read about something he got curious about (read-only);
              --quiet-hours 23-8 keeps both out of those hours (off to clear);
              --show-sent prints exactly what was last sent to the model; names, places and
              numbers are masked first, --send-plain turns that off, --hide turns it back on
  login       Sign in with your browser; register this Agent or report pairing_required
  pair        Signed invitation pairing (start | join | approve | status | resume | cancel | revoke)
  nodes       List this Agent's devices and how each is connected
  sayit       Read your SayIt records: connect --projects id,id (or --all-projects) | reauthorize | status |
              disconnect (--local clears only this machine) | cancel | pull [--home DIR]
  jellit      Bring JellIt what he remembers, and read what got done: connect | link | giving | pull |
              status | reauthorize | disconnect

Host entry points (invoked by the attached host, not by people):
  hook        Host hook entry: reads the host event on stdin, never blocks the host
  mcp         Host tool channel (MCP over stdio)
  statusline  One line for the host status bar
";

fn locate_gleanitd_binary() -> PathBuf {
    if let Some(env_bin) = std::env::var_os("GLEANIT_DAEMON_BIN")
        && !env_bin.is_empty()
    {
        return PathBuf::from(env_bin);
    }
    if let Ok(curr) = std::env::current_exe()
        && let Some(dir) = curr.parent()
    {
        let name = if cfg!(windows) {
            "gleanitd.exe"
        } else {
            "gleanitd"
        };
        let sibling = dir.join(name);
        if sibling.is_file() {
            return sibling;
        }
        if let Some(parent_dir) = dir.parent() {
            let parent_sibling = parent_dir.join(name);
            if parent_sibling.is_file() {
                return parent_sibling;
            }
        }
    }
    PathBuf::from("gleanitd")
}

/// `glit up` 等守护进程就绪的上限。
const UP_READY_TIMEOUT: Duration = Duration::from_secs(30);

fn run_up(args: &[String]) -> Result<()> {
    let mut home: Option<PathBuf> = None;
    let mut foreground = false;
    let mut upstream_url: Option<String> = None;
    let mut i = 0usize;
    while i < args.len() {
        match args[i].as_str() {
            "--foreground" => foreground = true,
            "--home" => {
                i += 1;
                let v = args.get(i).ok_or_else(|| GleanItError::StorageError {
                    detail: String::from("--home 缺少目录参数"),
                })?;
                home = Some(PathBuf::from(v));
            }
            "--upstream-url" => {
                i += 1;
                let v = args.get(i).ok_or_else(|| GleanItError::StorageError {
                    detail: String::from("--upstream-url 缺少参数"),
                })?;
                upstream_url = Some(v.clone());
            }
            other => {
                return Err(GleanItError::StorageError {
                    detail: format!("glit up 未知参数: {other}"),
                });
            }
        }
        i += 1;
    }

    let glit_home = resolve_gleanit_home(home);
    if let Some(client) = IpcClient::connect_from_home(&glit_home)?
        && let Ok(IpcResponse::Status(st)) = client.call(&IpcRequest::Status)
    {
        println!(
            "gleanitd already online (pid={}, agent={}, ipc={})",
            st.pid, st.agent_id, st.ipc_http_addr
        );
        println!(
            "打开你的编程工具就能用。还没接上就执行 `glit connect`；想看看他记了什么，用 `glit open`。"
        );
        return Ok(());
    }

    if foreground {
        let mut daemon = Command::new(locate_gleanitd_binary());
        daemon.arg("--home").arg(&glit_home);
        if let Some(u) = upstream_url {
            daemon.arg("--upstream-url").arg(u);
        }
        let ended = daemon.status().map_err(|e| GleanItError::StorageError {
            detail: format!("启动 gleanitd 失败: {e}"),
        })?;
        if !ended.success() {
            return Err(GleanItError::StorageError {
                detail: format!("gleanitd 没有正常结束: {ended}"),
            });
        }
        return Ok(());
    }

    // 安装器装好了管这个家目录的用户服务时，交给服务去起：自己另起一个不归服务管的进程，
    // 升级后服务起的新版本拿不到锁，机器上就一直跑着旧版本。
    if upstream_url.is_none()
        && let Some(how) = start_user_service(&glit_home)
    {
        let deadline = Instant::now() + UP_READY_TIMEOUT;
        while Instant::now() < deadline {
            if let Some(client) = IpcClient::connect_from_home(&glit_home)?
                && let Ok(IpcResponse::Status(st)) = client.call(&IpcRequest::Status)
            {
                println!(
                    "gleanitd ready via {how} (pid={}, agent={}, ipc={})",
                    st.pid, st.agent_id, st.ipc_http_addr
                );
                println!(
                    "打开你的编程工具就能用。还没接上就执行 `glit connect`；想看看他记了什么，用 `glit open`。"
                );
                return Ok(());
            }
            thread::sleep(Duration::from_millis(100));
        }
        return Err(GleanItError::StorageError {
            detail: format!(
                "{how} 已启动，但 {} 秒内后台程序没有就绪；查看：{}",
                UP_READY_TIMEOUT.as_secs(),
                if cfg!(target_os = "macos") {
                    "launchctl print gui/$(id -u)/beer.plutokeating.gleanit"
                } else {
                    "journalctl --user -u gleanitd"
                }
            ),
        });
    }

    let run_dir = glit_home.join("run");
    fs::create_dir_all(&run_dir).map_err(|e| GleanItError::StorageError {
        detail: format!("创建 run 目录失败: {e}"),
    })?;
    let log_file_path = run_dir.join("daemon.log");
    let stdout_log = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log_file_path)
        .map_err(|e| GleanItError::StorageError {
            detail: format!("打开 daemon.log 失败: {e}"),
        })?;
    let stderr_log = stdout_log
        .try_clone()
        .map_err(|e| GleanItError::StorageError {
            detail: format!("克隆 daemon.log 句柄失败: {e}"),
        })?;

    let daemon_bin = locate_gleanitd_binary();
    let mut cmd = Command::new(&daemon_bin);
    cmd.arg("--home")
        .arg(&glit_home)
        .stdin(Stdio::null())
        .stdout(Stdio::from(stdout_log))
        .stderr(Stdio::from(stderr_log));
    if let Some(u) = upstream_url {
        cmd.arg("--upstream-url").arg(u);
    }

    let mut child = cmd.spawn().map_err(|e| GleanItError::StorageError {
        detail: format!("启动后台 gleanitd 失败 ({}): {e}", daemon_bin.display()),
    })?;

    // 接了账号的后台程序要先起组网节点才开本地接口，真实网络上要好几秒。
    let deadline = Instant::now() + UP_READY_TIMEOUT;
    while Instant::now() < deadline {
        if let Some(client) = IpcClient::connect_from_home(&glit_home)?
            && let Ok(IpcResponse::Status(st)) = client.call(&IpcRequest::Status)
        {
            println!(
                "gleanitd ready (pid={}, agent={}, ipc={})",
                st.pid, st.agent_id, st.ipc_http_addr
            );
            println!(
                "打开你的编程工具就能用。还没接上就执行 `glit connect`；想看看他记了什么，用 `glit open`。"
            );
            return Ok(());
        }
        if let Ok(Some(exit_status)) = child.try_wait() {
            let log_tail = fs::read_to_string(&log_file_path).unwrap_or_default();
            return Err(GleanItError::StorageError {
                detail: format!("gleanitd 启动后意外退出 (status={exit_status}): {log_tail}"),
            });
        }
        thread::sleep(Duration::from_millis(25));
    }

    Err(GleanItError::StorageError {
        detail: format!(
            "等待 gleanitd 就绪超时 ({}s)；日志在 {}",
            UP_READY_TIMEOUT.as_secs(),
            log_file_path.display()
        ),
    })
}

/// 安装器写下的 systemd 单元里管的是不是这个家目录。
fn systemd_unit_manages(unit: &str, glit_home: &Path) -> bool {
    let want = format!("Environment=GLEANIT_HOME={}", glit_home.display());
    unit.lines().any(|line| line.trim() == want)
}

/// 安装器写下的 launchd 用户代理里管的是不是这个家目录。
fn launchd_plist_manages(plist: &str, glit_home: &Path) -> bool {
    let want = format!(
        "<key>GLEANIT_HOME</key><string>{}</string>",
        glit_home.display()
    );
    plist.contains(&want)
}

use gleanit_install::LAUNCHD_LABEL;

/// 有管这个家目录的用户服务就让服务起守护进程，返回用的是哪一个；没有或起不来时返回 `None`。
fn start_user_service(glit_home: &Path) -> Option<&'static str> {
    if std::env::var("GLIT_NO_USER_SERVICE").ok().as_deref() == Some("1") {
        return None;
    }
    let home = std::env::var_os("HOME").map(PathBuf::from)?;
    if cfg!(target_os = "linux") {
        let config = std::env::var_os("XDG_CONFIG_HOME")
            .filter(|v| !v.is_empty())
            .map_or_else(|| home.join(".config"), PathBuf::from);
        let unit = fs::read_to_string(config.join("systemd/user/gleanitd.service")).ok()?;
        if !systemd_unit_manages(&unit, glit_home) {
            return None;
        }
        let started = Command::new("systemctl")
            .args(["--user", "start", "gleanitd.service"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success());
        return started.then_some("systemd user service");
    }
    if cfg!(target_os = "macos") {
        let plist_path = home.join(format!("Library/LaunchAgents/{LAUNCHD_LABEL}.plist"));
        let plist = fs::read_to_string(&plist_path).ok()?;
        if !launchd_plist_manages(&plist, glit_home) {
            return None;
        }
        let uid = Command::new("id").arg("-u").output().ok()?;
        let uid = String::from_utf8_lossy(&uid.stdout).trim().to_owned();
        let target = format!("gui/{uid}/{LAUNCHD_LABEL}");
        let quiet = |args: &[&str]| {
            Command::new("launchctl")
                .args(args)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .is_ok_and(|s| s.success())
        };
        // 没加载过就先加载（RunAtLoad 会顺带起来），已加载就踢一下。
        let started =
            quiet(&["kickstart", &target]) || quiet(&["load", &plist_path.to_string_lossy()]);
        return started.then_some("launchd agent");
    }
    None
}

fn console_url(addr: std::net::SocketAddr) -> String {
    format!("http://{addr}/")
}

/// 安装包把管理页的静态资源放在可执行文件旁的 `web/`；源码构建（`target/debug`）默认没有。
/// 只用于在打印管理页地址时给出诚实的说明，绝不阻断。
fn bundled_surface_available() -> bool {
    std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|dir| dir.join("web").join("index.html")))
        .is_some_and(|index| index.is_file())
}

/// 是否存在可用图形会话；无桌面（SSH/容器/CI）时只打印 URL，绝不尝试拉起浏览器。
fn desktop_session_available() -> bool {
    if cfg!(target_os = "linux") {
        std::env::var_os("DISPLAY").is_some_and(|v| !v.is_empty())
            || std::env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty())
    } else {
        true
    }
}

/// 返回平台默认浏览器启动器；`GLIT_NO_BROWSER=1` 强制只打印 URL（测试与无头环境）。
fn browser_opener() -> Option<(&'static str, &'static [&'static str])> {
    if std::env::var("GLIT_NO_BROWSER").ok().as_deref() == Some("1") || !desktop_session_available()
    {
        return None;
    }
    #[cfg(target_os = "linux")]
    {
        Some(("xdg-open", &[]))
    }
    #[cfg(target_os = "macos")]
    {
        Some(("open", &[]))
    }
    #[cfg(target_os = "windows")]
    {
        Some(("rundll32", &["url.dll,FileProtocolHandler"]))
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    {
        None
    }
}

/// 用默认浏览器打开一个地址；没有桌面、打不开都回 false，由调用方把地址印出来。
fn launch_browser(url: &str) -> bool {
    let Some((program, leading)) = browser_opener() else {
        return false;
    };
    // 浏览器启动器会继承并长期持有父进程的标准流：不重定向的话，
    // `glit open | tail`、CI 日志采集或脚本调用都会被挂住（实测可挂 5 分钟以上）。
    let spawned = Command::new(program)
        .args(leading)
        .arg(url)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
    match spawned {
        Ok(mut child) => {
            // 启动器可能长时间驻留（例如已运行的浏览器把 URL 转交后退出）；后台线程负责回收，避免僵尸进程。
            let _ = std::thread::spawn(move || {
                let _ = child.wait();
            });
            true
        }
        Err(e) => {
            eprintln!("note: could not launch the browser ({e}); the URL is below");
            false
        }
    }
}

/// `glit feedback`：打开匿名反馈的网页。这个程序自己不发任何东西，写什么、发不发都在网页上由你点。
/// `glit rate`：每个工具由谁担保、大家怎么说；给它打一份匿名的分。
fn run_rate(args: &[String]) -> Result<()> {
    let usage = || GleanItError::StorageError {
        detail: String::from(
            "用法: glit rate [--refresh] | glit rate <工具> <1-5> [--why 理由,理由] | glit rate <工具> --withhold",
        ),
    };
    let (mut home, mut refresh, mut withhold) = (None, false, false);
    let (mut agent, mut score, mut reasons) = (None, None, Vec::new());
    let mut i = 0usize;
    while i < args.len() {
        match args[i].as_str() {
            "--home" => home = Some(PathBuf::from(parse_flag_value(args, &mut i, "--home")?)),
            "--refresh" => refresh = true,
            "--withhold" => withhold = true,
            "--why" => {
                reasons = parse_flag_value(args, &mut i, "--why")?
                    .split(',')
                    .map(String::from)
                    .collect();
            }
            other if other.starts_with('-') => return Err(usage()),
            other if agent.is_none() => agent = Some(String::from(other)),
            other if score.is_none() => {
                score = Some(other.parse::<u8>().map_err(|_| usage())?);
            }
            _ => return Err(usage()),
        }
        i += 1;
    }
    let request = match (agent, score, withhold) {
        (None, None, false) => IpcRequest::SeaStanding { refresh },
        (Some(agent), Some(score), false) => IpcRequest::SeaAgentRate {
            agent,
            score,
            reasons,
        },
        (Some(agent), None, true) => IpcRequest::SeaAgentRateWithhold { agent },
        _ => return Err(usage()),
    };
    let rated = matches!(request, IpcRequest::SeaAgentRate { .. });
    let view = match require_daemon(&resolve_gleanit_home(home))?.call(&request)? {
        IpcResponse::SeaStanding(view) => view,
        IpcResponse::Error { code, detail } => return Err(map_ipc_error_code(&code, detail)),
        other => {
            return Err(GleanItError::StorageError {
                detail: format!("未知的 IPC 响应: {other:?}"),
            });
        }
    };
    if rated {
        println!(
            "记下了。半天之内匿名送出，只有工具、分数和勾选的理由；没送出之前可以用 --withhold 收回；以后只能在这台设备上改。"
        );
        return Ok(());
    }
    for agent in &view.agents {
        let vouch = if agent.vouched {
            format!("由我们担保，{} 起", agent.on)
        } else {
            format!("我们从 {} 起不再担保", agent.on)
        };
        match &agent.rated {
            Some(rated) => {
                println!(
                    "{}（{}）：{:.1} 分，{} 份",
                    agent.name, agent.id, rated.score, rated.total
                );
                println!(
                    "  1 到 5 分各有 {} 份",
                    rated.scores.map(|n| n.to_string()).join("、")
                );
                for reason in &rated.reasons {
                    println!("  {}：{} 人", reason.text, reason.count);
                }
                println!("  {vouch}");
            }
            None => println!("{}（{}）：{vouch}", agent.name, agent.id),
        }
        for why in &agent.why {
            println!("  {why}");
        }
        if let Some(mine) = &agent.mine {
            let state = match (mine.sent, mine.send_by_ms, &mine.problem) {
                (_, _, Some(problem)) => problem.as_str(),
                (true, _, None) => "已经送出",
                (false, Some(_), None) => "等着送出",
                (false, None, None) => "没有送出",
            };
            println!("  你打的：{} 分，{state}", mine.score);
        }
        if let Some(barrier) = &agent.barrier {
            println!("  {barrier}");
        }
    }
    println!(
        "满 {} 份才公布评分。可以勾的理由：{}",
        view.enough,
        view.reasons
            .iter()
            .map(|reason| format!("{}（{}）", reason.id, reason.text))
            .collect::<Vec<_>>()
            .join("、")
    );
    Ok(())
}

fn run_feedback(args: &[String]) -> Result<()> {
    if let Some(other) = args.first() {
        return Err(GleanItError::StorageError {
            detail: format!("未知选项: {other}"),
        });
    }
    let url = gleanit_daemon::feedback_page_url();
    if launch_browser(&url) {
        println!("opened {url}");
    } else {
        println!("{url}");
    }
    Ok(())
}

fn run_open(args: &[String]) -> Result<()> {
    let home = parse_optional_home(args)?;
    let glit_home = resolve_gleanit_home(home);
    let client =
        IpcClient::connect_from_home(&glit_home)?.ok_or_else(|| GleanItError::StorageError {
            detail: String::from("后台程序没在运行，先执行 glit up"),
        })?;
    match client.call(&IpcRequest::Status)? {
        IpcResponse::Status(st) => {
            let url = console_url(st.ipc_http_addr);
            if launch_browser(&url) {
                println!("opened {url}");
                return Ok(());
            }
            if !bundled_surface_available() {
                eprintln!(
                    "note: this build carries no bundled governance surface assets (installed releases do); the page will not load"
                );
            }
            println!("{url}");
            Ok(())
        }
        IpcResponse::Error { code, detail } => Err(map_ipc_error_code(&code, detail)),
        other => Err(GleanItError::StorageError {
            detail: format!("未知的 IPC 响应: {other:?}"),
        }),
    }
}

fn run_down(args: &[String]) -> Result<()> {
    let home = parse_optional_home(args)?;
    let glit_home = resolve_gleanit_home(home);
    let Some(client) = IpcClient::connect_from_home(&glit_home)? else {
        println!("gleanitd already stopped");
        return Ok(());
    };
    let _ = client.call(&IpcRequest::Shutdown)?;

    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        if IpcClient::connect_from_home(&glit_home)?.is_none()
            && !glit_home.join("run/daemon.json").exists()
        {
            println!("gleanitd stopped");
            return Ok(());
        }
        thread::sleep(Duration::from_millis(20));
    }
    println!("gleanitd shutdown signaled");
    Ok(())
}

fn run_status(args: &[String]) -> Result<()> {
    let (home, json_mode) = parse_home_and_json_flags(args)?;
    let glit_home = resolve_gleanit_home(home);
    if let Some(client) = IpcClient::connect_from_home(&glit_home)? {
        match client.call(&IpcRequest::Status)? {
            IpcResponse::Status(st) => {
                // Account status has a separate master-only IPC method. Do not add
                // it to DaemonStatus, which is also available to the Web surface.
                let account = gleanit_daemon::network_account::login::call(
                    &client,
                    gleanit_daemon::network_account::Command::Status,
                )?;
                let gleanit_daemon::network_account::Reply::Status(account) = account else {
                    return Err(GleanItError::StorageError {
                        detail: "invalid account status response".into(),
                    });
                };
                if json_mode {
                    let mut value = serde_json::to_value(&*st).map_err(|e| {
                        GleanItError::SerializationError {
                            detail: e.to_string(),
                        }
                    })?;
                    value["account"] = serde_json::to_value(&account).map_err(|e| {
                        GleanItError::SerializationError {
                            detail: e.to_string(),
                        }
                    })?;
                    value["reflection"] = serde_json::to_value(
                        gleanit_daemon::reflection::reflection_health(&glit_home),
                    )
                    .map_err(|e| GleanItError::SerializationError {
                        detail: e.to_string(),
                    })?;
                    let s = serde_json::to_string_pretty(&value).map_err(|e| {
                        GleanItError::SerializationError {
                            detail: e.to_string(),
                        }
                    })?;
                    println!("{s}");
                } else {
                    println!("在运行（进程 {}）", st.pid);
                    println!("记录: {} 条", st.spine_events_count);
                    println!("账号: {}", account_words(&account.state, &glit_home));
                    println!("别的设备: {}", devices_words(&st.fabric));
                    let reflection = gleanit_daemon::reflection::reflection_health(&glit_home);
                    println!("回想: {}", reflection.detail);
                }
                return Ok(());
            }
            IpcResponse::Error { detail, .. } => {
                return Err(GleanItError::StorageError { detail });
            }
            _ => {}
        }
    }

    if json_mode {
        println!("{{\"online\":false}}");
    } else {
        println!("没在运行。启动：glit up");
    }
    Ok(())
}

fn account_words<'a>(state: &'a str, home: &Path) -> &'a str {
    match state {
        "auth_required" if gleanit_daemon::network_account::signed_in_before(home) => {
            "登录失效了。重新登录：glit login"
        }
        "auth_required" => "没登录，只在这台设备上",
        "unavailable" => "连不上，稍后会自己再试",
        "root_unlock_required" => "等你输口令：glit login",
        "pairing_required" => "已登录，等着和你的另一台设备配对：glit pair",
        "adoption_awaiting_pin" => "配对还差最后一步：glit pair status",
        "login_pending" => "正在等你在浏览器里登录",
        "registration_required" => "已登录，正在登记这台设备",
        "registry_active" => "已登录",
        "not_member" => "已登录，这台设备还没配对：glit pair",
        "revoked" => "这台设备已经被移除",
        other => other,
    }
}

fn devices_words(fabric: &gleanit_daemon::FabricStatus) -> String {
    if !fabric.enabled || fabric.peer_count == 0 {
        return String::from("没有");
    }
    match fabric.last_direct_sync_ms {
        Some(ms) => format!(
            "{} 台，上次同步在 {}",
            fabric.peer_count,
            gleanit_daemon::host_sessions::format_day_utc(ms)
        ),
        None => format!("{} 台，还没有同步过", fabric.peer_count),
    }
}

/// 某个子命令自己的那几行说明。
fn command_usage(name: &str) -> Option<String> {
    let head = format!("  {name} ");
    let mut lines = USAGE_TEXT
        .lines()
        .skip_while(|line| !line.starts_with(&head));
    let mut out = format!("{}\n", lines.next()?.trim_start());
    for line in lines.take_while(|line| line.starts_with("     ")) {
        out.push_str(line);
        out.push('\n');
    }
    Some(out)
}

fn parse_flag_value<'a>(args: &'a [String], idx: &mut usize, flag: &str) -> Result<&'a String> {
    *idx += 1;
    args.get(*idx).ok_or_else(|| GleanItError::StorageError {
        detail: format!("{flag} 缺少参数"),
    })
}

fn require_daemon(glit_home: &Path) -> Result<IpcClient> {
    IpcClient::connect_from_home(glit_home)?.ok_or_else(|| GleanItError::StorageError {
        detail: String::from("后台程序没在运行，先执行 glit up"),
    })
}

fn run_login(args: &[String]) -> Result<()> {
    use gleanit_daemon::network_account::{Command as AccountCommand, Deployment, Reply, login};
    let mut home = None;
    let mut origin = None;
    let mut issuer = None;
    let mut client_id = None;
    let mut stun_servers = Vec::new();
    let mut ca = None;
    let mut json_mode = false;
    let mut action = "login";
    let mut passphrase_stdin = false;
    let invalid = || GleanItError::PermissionDenied {
        detail: "invalid login option; see glit login --help".into(),
    };
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--help" | "-h" => {
                println!(
                    "glit login [--home DIR] [--json] [--status | --cancel | --retry | --refresh]\n  --origin HTTPS --issuer HTTPS --client-id ID [--stun HOST:PORT]...\n  --ca-file DER                   Explicit self-hosted deployment (saved on this device)\n  --passphrase-stdin              Unlock the local root through private stdin when required"
                );
                return Ok(());
            }
            "--json" => json_mode = true,
            "--status" => action = "status",
            "--cancel" => action = "cancel",
            "--retry" => action = "retry",
            "--refresh" => action = "refresh",
            "--passphrase-stdin" => passphrase_stdin = true,
            "--home" => home = Some(PathBuf::from(parse_flag_value(args, &mut i, "--home")?)),
            "--origin" => origin = Some(parse_flag_value(args, &mut i, "--origin")?.clone()),
            "--issuer" => issuer = Some(parse_flag_value(args, &mut i, "--issuer")?.clone()),
            "--client-id" => {
                client_id = Some(parse_flag_value(args, &mut i, "--client-id")?.clone())
            }
            "--stun" => stun_servers.push(parse_flag_value(args, &mut i, "--stun")?.clone()),
            "--ca-file" => {
                ca = Some(
                    fs::read(parse_flag_value(args, &mut i, "--ca-file")?)
                        .map_err(|_| invalid())?,
                )
            }
            _ => return Err(invalid()),
        }
        i += 1;
    }
    let deployment = if origin.is_some()
        || issuer.is_some()
        || client_id.is_some()
        || !stun_servers.is_empty()
        || ca.is_some()
    {
        Some(Deployment {
            origin: origin.ok_or_else(invalid)?,
            issuer: issuer.ok_or_else(invalid)?,
            client_id: client_id.ok_or_else(invalid)?,
            stun_servers,
            ca_der: ca,
        })
    } else {
        None
    };
    let client =
        require_daemon(&resolve_gleanit_home(home))?.with_timeout(Duration::from_secs(120));
    let mut reply = match action {
        "status" => login::call(&client, AccountCommand::Status)?,
        "cancel" => login::call(&client, AccountCommand::Cancel { operation: None })?,
        "retry" => login::call(&client, AccountCommand::Register { passphrase: None })?,
        "refresh" => login::call(&client, AccountCommand::Refresh)?,
        _ => login::authorize(&client, deployment, |url| {
            // Only this non-secret literal-loopback address is ever printed or passed to argv.
            eprintln!("Open {url} (remote terminal: forward this loopback port first)");
            if let Some((program, prefix)) = browser_opener() {
                let _ = Command::new(program)
                    .args(prefix)
                    .arg(url)
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .spawn();
            }
        })?,
    };
    if matches!(&reply, Reply::Status(s) if s.state == "root_unlock_required") {
        use std::io::IsTerminal;
        if passphrase_stdin || io::stdin().is_terminal() {
            reply = login::call(
                &client,
                AccountCommand::Register {
                    passphrase: Some(read_passphrase(passphrase_stdin, "Unlock local root: ")?),
                },
            )?;
        }
    }
    match reply {
        Reply::Status(status) if json_mode => {
            println!("{}", serde_json::to_string(&status).map_err(|_| invalid())?)
        }
        Reply::Status(status) => println!("{}", status.state),
        Reply::Cancelled => println!("cancelled"),
        Reply::Authorization { .. } | Reply::Stale | Reply::Pair(_) | Reply::Standing(_) => {
            return Err(invalid());
        }
    }
    Ok(())
}

fn run_pair(args: &[String]) -> Result<()> {
    run_peer_pair(args)
}

fn run_peer_pair(args: &[String]) -> Result<()> {
    use gleanit_daemon::network_account::{
        Command as AccountCommand, Invitation, PairCommand, Reply, login,
    };
    let bad = || GleanItError::PermissionDenied {
        detail: "invalid pair option; see glit pair --help".into(),
    };
    if args.is_empty() || args.iter().any(|v| v == "--help" || v == "-h") {
        println!(
            "glit pair start [--out FILE] [--json]\nglit pair join --invitation FILE|- [--json]\nglit pair approve --fingerprint FULL_HEX [--passphrase-stdin]\nglit pair status|resume|cancel [--json]\nglit pair revoke --device UUID [--passphrase-stdin]\nAll commands accept --home DIR. Read the full fingerprint independently on the other device."
        );
        return Ok(());
    }
    let mut home = None;
    let mut json = false;
    let mut invitation = None;
    let mut fingerprint = None;
    let mut device = None;
    let mut out = None;
    let mut passphrase_stdin = false;
    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--home" => home = Some(PathBuf::from(parse_flag_value(args, &mut i, "--home")?)),
            "--json" => json = true,
            "--invitation" => {
                invitation = Some(parse_flag_value(args, &mut i, "--invitation")?.clone())
            }
            "--fingerprint" => {
                fingerprint = Some(parse_flag_value(args, &mut i, "--fingerprint")?.clone())
            }
            "--device" => {
                device = Some(
                    parse_flag_value(args, &mut i, "--device")?
                        .parse::<DeviceId>()
                        .map_err(|_| bad())?,
                )
            }
            "--out" => out = Some(PathBuf::from(parse_flag_value(args, &mut i, "--out")?)),
            "--passphrase-stdin" => passphrase_stdin = true,
            _ => return Err(bad()),
        }
        i += 1;
    }
    let home = resolve_gleanit_home(home);
    let client = require_daemon(&home)?.with_timeout(Duration::from_secs(90));
    let command = match args[0].as_str() {
        "start" => PairCommand::Start,
        "join" => {
            let path = invitation.ok_or_else(bad)?;
            let mut bytes = Vec::new();
            if path == "-" {
                io::stdin()
                    .take(65537)
                    .read_to_end(&mut bytes)
                    .map_err(|_| bad())?;
            } else {
                fs::File::open(path)
                    .map_err(|_| bad())?
                    .take(65537)
                    .read_to_end(&mut bytes)
                    .map_err(|_| bad())?;
            }
            PairCommand::Join {
                invitation: Box::new(Invitation::from_bytes(&bytes)?),
            }
        }
        "approve" => PairCommand::Approve {
            fingerprint: fingerprint.ok_or_else(bad)?,
            passphrase: passphrase_for_root(&home, passphrase_stdin)?,
        },
        "status" => PairCommand::Status,
        "resume" => PairCommand::Resume {
            passphrase: if passphrase_stdin {
                Some(read_passphrase(true, "Unlock local root: ")?)
            } else {
                None
            },
        },
        "cancel" => PairCommand::Cancel,
        "revoke" => PairCommand::Revoke {
            device: device.ok_or_else(bad)?,
            passphrase: passphrase_for_root(&home, passphrase_stdin)?,
        },
        _ => return Err(bad()),
    };
    let Reply::Pair(mut status) = login::call(&client, AccountCommand::Pair(command))? else {
        return Err(bad());
    };
    if status.state == "adoption_prepared" && args[0] == "resume" {
        let me = std::env::current_exe().map_err(|_| bad())?;
        if !Command::new(&me)
            .arg("down")
            .arg("--home")
            .arg(&home)
            .stdout(Stdio::null())
            .status()
            .map_err(|_| bad())?
            .success()
        {
            return Err(bad());
        }
        // Observe the actual same OS lifetime lock, not just deleted run files.
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            let file = fs::OpenOptions::new()
                .read(true)
                .write(true)
                .open(home.join("daemon.lock"))
                .map_err(|_| bad())?;
            if file.try_lock().is_ok() {
                drop(file);
                break;
            }
            if Instant::now() >= deadline {
                return Err(GleanItError::StorageError {
                    detail: "original writer/node have not stopped; adoption remains pending"
                        .into(),
                });
            }
            thread::sleep(Duration::from_millis(20));
        }
        if !Command::new(&me)
            .arg("up")
            .arg("--home")
            .arg(&home)
            .stdout(Stdio::null())
            .status()
            .map_err(|_| bad())?
            .success()
        {
            return Err(bad());
        }
        let client = require_daemon(&home)?.with_timeout(Duration::from_secs(90));
        let Reply::Pair(resumed) = login::call(
            &client,
            AccountCommand::Pair(PairCommand::Resume { passphrase: None }),
        )?
        else {
            return Err(bad());
        };
        status = resumed;
    }
    if let Some(path) = out {
        let invite = status.invitation.as_ref().ok_or_else(bad)?;
        let bytes = serde_json::to_vec_pretty(invite).map_err(|_| bad())?;
        let mut options = fs::OpenOptions::new();
        options.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(path).map_err(|_| bad())?;
        file.write_all(&bytes).map_err(|_| bad())?;
        file.sync_all().map_err(|_| bad())?;
    }
    if json {
        print_json(&status)?;
    } else {
        println!("{}", status.state);
        if let Some(fingerprint) = &status.fingerprint {
            println!("fingerprint: {fingerprint}");
        }
        if status.state == "paired"
            && !gleanit_daemon::notes_import::set_aside_seas(&home).is_empty()
        {
            println!(
                "这台机器配对之前自己记下的都还留着。要一起带进来：glit bring --before-pairing"
            );
        }
        if args[0] == "start"
            && let Some(invitation) = &status.invitation
        {
            print_json(invitation)?;
        }
    }
    Ok(())
}

/// 根私钥是否已经用口令封存（看本机的密钥文件，不经守护进程）。
fn root_key_sealed(glit_home: &Path) -> bool {
    fs::read(glit_home.join("identity/keys.json"))
        .ok()
        .and_then(|raw| serde_json::from_slice::<serde_json::Value>(&raw).ok())
        .is_some_and(|keys| keys.get("root_key_sealed").is_some())
}

/// 要用根私钥的命令：根私钥封存着时问口令，否则不问。
fn passphrase_for_root(glit_home: &Path, from_stdin: bool) -> Result<Option<String>> {
    if root_key_sealed(glit_home) {
        read_passphrase(from_stdin, "口令（根密钥用它锁着）: ").map(Some)
    } else {
        Ok(None)
    }
}

fn print_json<T: serde::Serialize>(value: &T) -> Result<()> {
    let s = serde_json::to_string_pretty(value).map_err(|e| GleanItError::SerializationError {
        detail: e.to_string(),
    })?;
    println!("{s}");
    Ok(())
}

fn run_nodes(args: &[String]) -> Result<()> {
    let (home, json_mode) = parse_home_and_json_flags(args)?;
    let glit_home = resolve_gleanit_home(home);
    let client = require_daemon(&glit_home)?;
    match client.call(&IpcRequest::FabricNodes)? {
        IpcResponse::FabricNodes(report) => {
            if json_mode {
                print_json(&*report)?;
                return Ok(());
            }
            if !report.enabled {
                println!(
                    "现在只有这一台设备。想在别的设备上也有他：glit login，再 glit pair start"
                );
                return Ok(());
            }
            println!("除了这台，还有 {} 台设备", report.peers.len());
            for p in &report.peers {
                let path = if p.path_detail.is_empty() {
                    p.path_kind.clone()
                } else {
                    format!("{}({})", p.path_kind, p.path_detail)
                };
                println!(
                    "  - [{}] {} endpoint={} path={}",
                    p.role, p.device_id, p.endpoint_id_hex, path
                );
            }
            Ok(())
        }
        IpcResponse::Error { code, detail } => Err(map_ipc_error_code(&code, detail)),
        other => Err(GleanItError::StorageError {
            detail: format!("未知的 IPC 响应: {other:?}"),
        }),
    }
}

fn run_agents(args: &[String]) -> Result<()> {
    let (home, json_mode) = parse_home_and_json_flags(args)?;
    let glit_home = resolve_gleanit_home(home);
    let report = if let Some(client) = IpcClient::connect_from_home(&glit_home)? {
        match client.call(&IpcRequest::Agents)? {
            IpcResponse::Agents(rep) => rep,
            IpcResponse::Error { detail, .. } => {
                return Err(GleanItError::StorageError { detail });
            }
            _ => discover_coding_agents(&DiscoveryConfig::default())?,
        }
    } else {
        discover_coding_agents(&DiscoveryConfig::default())?
    };

    if json_mode {
        let s = serde_json::to_string_pretty(&report).map_err(|e| {
            GleanItError::SerializationError {
                detail: e.to_string(),
            }
        })?;
        println!("{s}");
    } else {
        println!(
            "Discovered {} Coding Agent(s) in {}us:",
            report.agents.len(),
            report.elapsed_micros
        );
        for a in &report.agents {
            let rec = if a.is_default_recommended {
                " [DEFAULT RECOMMENDED]"
            } else {
                ""
            };
            println!(
                "  - {:?}: {} ({}){}",
                a.kind,
                a.binary_path.display(),
                a.version_banner,
                rec
            );
        }
    }
    Ok(())
}

/// `glit delegate`：把一件要做完的事委派给本机宿主（Coding Agent）。宿主在独立 worktree 里完成，
/// 结果经断网只读洁净室验收后才落回目标仓库。这是无人在场时的入口，不是对话。
fn run_delegate(args: &[String]) -> Result<()> {
    let mut home: Option<PathBuf> = None;
    let mut json_mode = false;
    let mut workspace_dir: Option<PathBuf> = None;
    let mut verifier_suite: Option<PathBuf> = None;
    let mut verifier_cmd: Option<String> = None;
    let mut task_parts = Vec::<String>::new();

    let mut i = 0usize;
    while i < args.len() {
        match args[i].as_str() {
            "--json" => json_mode = true,
            "--home" => {
                i += 1;
                let v = args.get(i).ok_or_else(|| GleanItError::StorageError {
                    detail: String::from("--home 缺少目录参数"),
                })?;
                home = Some(PathBuf::from(v));
            }
            "--workspace" => {
                i += 1;
                let v = args.get(i).ok_or_else(|| GleanItError::StorageError {
                    detail: String::from("--workspace 缺少目录参数"),
                })?;
                workspace_dir = Some(PathBuf::from(v));
            }
            "--verifier-suite" => {
                i += 1;
                let v = args.get(i).ok_or_else(|| GleanItError::StorageError {
                    detail: String::from("--verifier-suite 缺少目录参数"),
                })?;
                verifier_suite = Some(PathBuf::from(v));
            }
            "--verifier-cmd" => {
                i += 1;
                let v = args.get(i).ok_or_else(|| GleanItError::StorageError {
                    detail: String::from("--verifier-cmd 缺少命令参数"),
                })?;
                verifier_cmd = Some(v.clone());
            }
            other => task_parts.push(String::from(other)),
        }
        i += 1;
    }

    let workspace_dir = workspace_dir.ok_or_else(|| GleanItError::StorageError {
        detail: String::from("glit delegate 需要 --workspace <目标仓库目录>"),
    })?;
    let task = task_parts.join(" ");
    if task.trim().is_empty() {
        return Err(GleanItError::StorageError {
            detail: String::from("glit delegate 需要一句任务描述"),
        });
    }

    let glit_home = resolve_gleanit_home(home);
    let client =
        IpcClient::connect_from_home(&glit_home)?.ok_or_else(|| GleanItError::StorageError {
            detail: String::from("后台程序没在运行，先执行 glit up"),
        })?;

    let verifier_dag = match (verifier_suite, verifier_cmd) {
        (Some(suite), Some(cmd_str)) => Some(CleanRoomVerifierDag::single(
            "cli-verifier",
            suite,
            SandboxCommand::shell(cmd_str),
        )),
        _ => None,
    };

    let resp = client.call(&IpcRequest::DelegateRun(DelegateRunRequest {
        task,
        peer_id: None,
        workspace_dir,
        verifier_dag,
        router_attempted_forbidden_tools: Vec::new(),
        hold_for_approval: true,
    }))?;
    match resp {
        IpcResponse::DelegateRun(run) => {
            if json_mode {
                let s = serde_json::to_string_pretty(&*run).map_err(|e| {
                    GleanItError::SerializationError {
                        detail: e.to_string(),
                    }
                })?;
                println!("{s}");
            } else {
                println!("{}", run.final_text);
                if let Some(id) = &run.approval_id {
                    println!(
                        "\n验收通过，改了 {} 个文件，还没合进你的目录。合进去：glit approve {id}；不要：glit approve {id} --deny",
                        run.changed_files.len()
                    );
                }
            }
            let _ = io::stdout().flush();
            Ok(())
        }
        IpcResponse::Error { code, detail } => Err(map_ipc_error_code(&code, detail)),
        other => Err(GleanItError::StorageError {
            detail: format!("未知的 IPC 响应: {other:?}"),
        }),
    }
}

/// 宿主入口命令的参数解析：宽松处理，任何情况下都不报错（这些命令不能挡宿主的路）。
fn lenient_home_and_host(args: &[String]) -> (Option<PathBuf>, String) {
    let mut home = None;
    let mut host = String::from(HOST_CLAUDE_CODE);
    let mut i = 0usize;
    while i < args.len() {
        match args[i].as_str() {
            "--home" => {
                i += 1;
                home = args.get(i).map(PathBuf::from);
            }
            "--host" => {
                i += 1;
                if let Some(value) = args.get(i) {
                    host.clone_from(value);
                }
            }
            _ => {}
        }
        i += 1;
    }
    (home, host)
}

/// 读入宿主写到标准输入的事件；超出上限的部分丢弃。
fn read_host_event() -> String {
    const HOST_EVENT_LIMIT: u64 = 8 * 1024 * 1024;
    let mut input = String::new();
    let _ = io::stdin()
        .lock()
        .take(HOST_EVENT_LIMIT)
        .read_to_string(&mut input);
    input
}

/// `glit hook`：宿主钩子入口。无论发生什么都以成功码退出，也不在标准错误上说话。
fn run_host_hook(args: &[String]) -> Result<()> {
    let (home, host) = lenient_home_and_host(args);
    let glit_home = resolve_gleanit_home(home);
    let output = run_hook(&glit_home, &host, &read_host_event());
    if !output.is_empty() {
        print!("{output}");
        let _ = io::stdout().flush();
    }
    Ok(())
}

/// `glit statusline`：宿主状态栏的一行。
fn run_host_status_line(args: &[String]) -> Result<()> {
    let (home, host) = lenient_home_and_host(args);
    let glit_home = resolve_gleanit_home(home);
    let color = std::env::var_os("NO_COLOR").is_none();
    let line = run_status_line(&glit_home, &host, &read_host_event(), color);
    if !line.is_empty() {
        println!("{line}");
        let _ = io::stdout().flush();
    }
    Ok(())
}

/// `glit mcp`：宿主会话里的工具通道（标准输入输出上的 MCP 服务）。
fn run_host_mcp(args: &[String]) -> Result<()> {
    let (home, host) = lenient_home_and_host(args);
    // 没写明是谁就照实说没写明，不当成 Claude Code。
    let named = args.iter().any(|arg| arg == "--host").then_some(host);
    let glit_home = resolve_gleanit_home(home);
    let stdin = io::stdin();
    let stdout = io::stdout();
    let _ = gleanit_daemon::host_mcp::serve_stdio(
        &glit_home,
        named.as_deref(),
        stdin.lock(),
        stdout.lock(),
    );
    Ok(())
}

/// 正在运行的 `glit` 的真实路径，写进各编程工具的配置。
///
/// Windows 的规范路径带 `\\?\` 前缀，命令行解释器认不得，去掉它。
fn own_path() -> Result<PathBuf> {
    let path = std::env::current_exe()
        .and_then(fs::canonicalize)
        .map_err(|e| GleanItError::StorageError {
            detail: format!("无法确定 glit 自身的路径: {e}"),
        })?;
    Ok(
        match path.to_str().and_then(|text| text.strip_prefix(r"\\?\")) {
            Some(plain) => PathBuf::from(plain),
            None => path,
        },
    )
}

/// 找到本机的 Claude Code 并拼出接入所需的全部位置；找不到时返回 `None`。
fn locate_claude_code_target(glit_home: &Path) -> Result<Option<ClaudeCodeTarget>> {
    // 这是用户主动执行的命令，不在热路径上：给宿主的版本探测留足时间。
    let report = discover_coding_agents_patiently(&DiscoveryConfig {
        probe_timeout: Duration::from_secs(3),
        ..DiscoveryConfig::default()
    })?;
    let Some(agent) = report
        .agents
        .iter()
        .find(|agent| agent.kind == CodingAgentKind::ClaudeCode)
    else {
        return Ok(None);
    };
    let glit_bin = own_path()?;
    let claude_config_dir = std::env::var_os("CLAUDE_CONFIG_DIR")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .or_else(|| gleanit_harness::user_home().map(|home| home.join(".claude")))
        .ok_or_else(|| GleanItError::StorageError {
            detail: String::from("无法确定 Claude Code 的配置目录（缺少 HOME）"),
        })?;
    Ok(Some(ClaudeCodeTarget {
        glit_home: glit_home.to_path_buf(),
        glit_bin,
        claude_bin: agent.binary_path.clone(),
        claude_config_dir,
    }))
}

fn locate_codex_target(
    glit_home: &Path,
) -> Result<Option<gleanit_daemon::host_connect_codex::CodexTarget>> {
    let report = discover_coding_agents_patiently(&DiscoveryConfig {
        probe_timeout: Duration::from_secs(3),
        ..DiscoveryConfig::default()
    })?;
    let Some(agent) = report
        .agents
        .iter()
        .find(|agent| agent.kind == CodingAgentKind::Codex)
    else {
        return Ok(None);
    };
    let glit_bin = own_path()?;
    let Some(codex_home) = gleanit_daemon::host_connect_codex::codex_home_dir() else {
        return Ok(None);
    };
    Ok(Some(gleanit_daemon::host_connect_codex::CodexTarget {
        glit_home: glit_home.to_path_buf(),
        glit_bin,
        codex_bin: agent.binary_path.clone(),
        codex_home,
    }))
}

fn locate_opencode_target(
    glit_home: &Path,
) -> Result<Option<gleanit_daemon::host_connect_opencode::OpenCodeTarget>> {
    let report = discover_coding_agents_patiently(&DiscoveryConfig {
        probe_timeout: Duration::from_secs(3),
        ..DiscoveryConfig::default()
    })?;
    if !report
        .agents
        .iter()
        .any(|agent| agent.kind == CodingAgentKind::OpenCode)
    {
        return Ok(None);
    }
    let glit_bin = own_path()?;
    let Some(config_dir) = gleanit_daemon::host_connect_opencode::opencode_config_dir() else {
        return Ok(None);
    };
    Ok(Some(
        gleanit_daemon::host_connect_opencode::OpenCodeTarget {
            glit_home: glit_home.to_path_buf(),
            glit_bin,
            config_dir,
        },
    ))
}

fn locate_dsh_target(
    glit_home: &Path,
    profile: &str,
) -> Result<Option<gleanit_daemon::host_connect_dsh::DshTarget>> {
    let report = discover_coding_agents_patiently(&DiscoveryConfig {
        probe_timeout: Duration::from_secs(3),
        ..DiscoveryConfig::default()
    })?;
    let Some(agent) = report
        .agents
        .iter()
        .find(|agent| agent.kind == CodingAgentKind::Dsh)
    else {
        return Ok(None);
    };
    let dsh_bin = agent.binary_path.clone();
    let glit_bin = own_path()?;
    let Some(dsh_home) = gleanit_daemon::host_connect_dsh::dsh_home_dir() else {
        return Ok(None);
    };
    Ok(Some(gleanit_daemon::host_connect_dsh::DshTarget {
        glit_home: glit_home.to_path_buf(),
        glit_bin,
        dsh_home,
        dsh_bin,
        profile: profile.to_owned(),
    }))
}

/// Velopack 安装器与卸载器在生命周期的几个点调用主程序（见 `velopack` 的 App Hooks 文档）。
#[derive(Debug, PartialEq, Eq)]
enum VelopackHook {
    /// 解包之后、安装结束之前。参数是新版本号。
    Install(String),
    /// 卸载之前。
    Uninstall,
    /// 更新前后的通知；这里没有要做的事。
    Ignored,
}

/// 只认 Velopack 的参数形态；普通子命令返回 `None`，交给常规分发。
fn velopack_hook(args: &[String]) -> Option<VelopackHook> {
    match args.first().map(String::as_str)? {
        "--veloapp-install" => Some(VelopackHook::Install(
            args.get(1).cloned().unwrap_or_default(),
        )),
        "--veloapp-uninstall" => Some(VelopackHook::Uninstall),
        "--veloapp-updated" | "--veloapp-obsolete" => Some(VelopackHook::Ignored),
        _ => None,
    }
}

/// `glit uninstall`：撤下自启与各编程工具里的接入，停掉后台程序。记忆留在原处。
fn run_uninstall() -> Result<()> {
    #[cfg(windows)]
    {
        for task in ["GleanIt Daemon", "GleanIt Tray"] {
            if let Err(err) = gleanit_install::remove_logon_task(task) {
                eprintln!("删除自启任务失败：{err}");
            }
        }
        let _ = std::process::Command::new("taskkill")
            .args(["/IM", "gleanit-tray.exe", "/F"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    #[cfg(target_os = "macos")]
    if let Some(home) = std::env::var_os("HOME")
        && let Err(err) = gleanit_install::remove_macos_user_agent(Path::new(&home))
    {
        eprintln!("删除登录自启失败：{err}");
    }
    if cfg!(target_os = "linux") {
        return Err(GleanItError::StorageError {
            detail: String::from("Linux 上用安装脚本卸载：bash install.sh --uninstall"),
        });
    }
    if let Err(err) = run_connect(&[String::from("--undo")]) {
        eprintln!("撤下编程工具失败：{err}");
    }
    run_down(&[])
}

/// 执行 Velopack 钩子。钩子必须在时限内退出，且不能弹界面，所以：只做登记与接上，
/// 失败只打印，永远以成功码退出——否则安装器会把一次可用的安装当作失败。
fn run_velopack_hook(hook: VelopackHook) -> Result<()> {
    match hook {
        VelopackHook::Ignored => Ok(()),
        VelopackHook::Install(version) => {
            let exe = std::env::current_exe().and_then(fs::canonicalize).ok();
            let exe_dir = exe.as_deref().and_then(Path::parent).map(Path::to_path_buf);
            // Velopack 装在 `<程序目录>\current\glit.exe`；程序目录是 current 的上一层。
            let runtime_root = exe_dir
                .as_deref()
                .and_then(Path::parent)
                .map(Path::to_path_buf);
            let daemon = exe_dir.as_ref().map(|d| d.join("bin").join("gleanitd.exe"));
            if let (Some(root), Some(daemon)) = (runtime_root, daemon) {
                let mut args = vec![
                    String::from("--runtime-root"),
                    root.to_string_lossy().into_owned(),
                    String::from("--version"),
                    version.clone(),
                    String::from("--entry"),
                    String::from("installer"),
                    String::from("--register"),
                    String::from("--daemon"),
                    daemon.to_string_lossy().into_owned(),
                ];
                let tray = exe_dir
                    .as_ref()
                    .map(|d| {
                        d.join("bin").join(if cfg!(windows) {
                            "gleanit-tray.exe"
                        } else {
                            "gleanit-tray"
                        })
                    })
                    .filter(|p| p.is_file());
                if let Some(tray) = tray {
                    args.push(String::from("--tray"));
                    args.push(tray.to_string_lossy().into_owned());
                }
                if let Err(err) = run_install(&args) {
                    eprintln!("登记安装失败：{err}");
                }
            } else {
                eprintln!("无法确定程序目录，跳过登记");
            }
            if let Err(err) = run_connect(&[]) {
                eprintln!("接上编程工具失败：{err}");
            }
            // 守护进程不在这里等待就绪；拉起后立刻返回，钩子不能超过 30 秒。
            if let Some(d) = exe_dir.map(|d| d.join("glit.exe")) {
                let _ = d;
            }
            if let Ok(exe) = std::env::current_exe()
                && let Some(dir) = exe.parent()
            {
                let daemon = dir.join(if cfg!(windows) {
                    "gleanitd.exe"
                } else {
                    "gleanitd"
                });
                let _ = std::process::Command::new(daemon)
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .spawn();
            }
            Ok(())
        }
        VelopackHook::Uninstall => {
            // 数据目录（海）保留；只停止守护进程。
            let _ = run_uninstall();
            Ok(())
        }
    }
}

fn installation_timestamp(instant: time::OffsetDateTime) -> Result<String> {
    let instant = instant.to_offset(time::UtcOffset::UTC);
    let pattern = match instant.nanosecond() {
        0 => "[year]-[month]-[day]T[hour]:[minute]:[second]+00:00",
        n if n % 1_000_000 == 0 => {
            "[year]-[month]-[day]T[hour]:[minute]:[second].[subsecond digits:3]+00:00"
        }
        n if n % 1_000 == 0 => {
            "[year]-[month]-[day]T[hour]:[minute]:[second].[subsecond digits:6]+00:00"
        }
        _ => "[year]-[month]-[day]T[hour]:[minute]:[second].[subsecond digits:9]+00:00",
    };
    let invalid = || GleanItError::StorageError {
        detail: String::from("无法格式化安装回执时间"),
    };
    let format = time::format_description::parse_borrowed::<2>(pattern).map_err(|_| invalid())?;
    instant.format(&format).map_err(|_| invalid())
}

#[cfg(test)]
mod velopack_hook_tests {
    use super::{VelopackHook, velopack_hook};

    #[test]
    fn installation_timestamp_keeps_numeric_utc_and_fraction_groups()
    -> std::result::Result<(), Box<dyn std::error::Error>> {
        for (nanos, expected) in [
            (0, "1970-01-01T00:00:00+00:00"),
            (120_000_000, "1970-01-01T00:00:00.120+00:00"),
            (123_400_000, "1970-01-01T00:00:00.123400+00:00"),
            (123_456_700, "1970-01-01T00:00:00.123456700+00:00"),
            (-1, "1969-12-31T23:59:59.999999999+00:00"),
        ] {
            assert_eq!(
                super::installation_timestamp(time::OffsetDateTime::from_unix_timestamp_nanos(
                    nanos
                )?)?,
                expected
            );
        }
        let now = time::OffsetDateTime::now_utc();
        let text = super::installation_timestamp(now)?;
        assert_eq!(
            time::OffsetDateTime::parse(&text, &time::format_description::well_known::Rfc3339)?,
            now
        );
        Ok(())
    }

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn velopack_install_carries_the_new_version() {
        assert_eq!(
            velopack_hook(&args(&["--veloapp-install", "2.1.3"])),
            Some(VelopackHook::Install(String::from("2.1.3")))
        );
    }

    #[test]
    fn uninstall_and_update_notifications_are_recognised() {
        assert_eq!(
            velopack_hook(&args(&["--veloapp-uninstall", "2.1.3"])),
            Some(VelopackHook::Uninstall)
        );
        assert_eq!(
            velopack_hook(&args(&["--veloapp-updated", "2.1.3"])),
            Some(VelopackHook::Ignored)
        );
        assert_eq!(
            velopack_hook(&args(&["--veloapp-obsolete", "2.1.2"])),
            Some(VelopackHook::Ignored)
        );
    }

    #[test]
    fn ordinary_subcommands_are_not_hooks() {
        assert_eq!(velopack_hook(&args(&["doctor"])), None);
        assert_eq!(velopack_hook(&args(&[])), None);
    }
}

/// `glit install`：把已经解包的完整运行时登记成一次正式安装。
///
/// Windows 安装器解包之后调用它。它写入 `install/receipt.json`（含 `glit_bin`），
/// 并登记登录自启。下载与验签由安装器完成。
fn run_install(args: &[String]) -> Result<()> {
    let mut runtime_root: Option<PathBuf> = None;
    let mut version: Option<String> = None;
    let mut entry = String::from("installer");
    let mut daemon: Option<PathBuf> = None;
    let mut tray: Option<PathBuf> = None;
    let mut register = false;
    let mut home: Option<PathBuf> = None;
    let mut i = 0usize;
    while i < args.len() {
        match args[i].as_str() {
            "--runtime-root" => {
                runtime_root = Some(PathBuf::from(parse_flag_value(
                    args,
                    &mut i,
                    "--runtime-root",
                )?))
            }
            "--version" => version = Some(parse_flag_value(args, &mut i, "--version")?.to_owned()),
            "--entry" => entry = parse_flag_value(args, &mut i, "--entry")?.to_owned(),
            "--daemon" => daemon = Some(PathBuf::from(parse_flag_value(args, &mut i, "--daemon")?)),
            "--tray" => tray = Some(PathBuf::from(parse_flag_value(args, &mut i, "--tray")?)),
            "--register" => register = true,
            "--home" => home = Some(PathBuf::from(parse_flag_value(args, &mut i, "--home")?)),
            other => {
                return Err(GleanItError::StorageError {
                    detail: format!("glit install 不认识参数 `{other}`"),
                });
            }
        }
        i += 1;
    }
    let runtime_root = runtime_root.ok_or_else(|| GleanItError::StorageError {
        detail: String::from("glit install 需要 --runtime-root <目录>"),
    })?;
    let version = version.ok_or_else(|| GleanItError::StorageError {
        detail: String::from("glit install 需要 --version <版本>"),
    })?;
    let glit_home = resolve_gleanit_home(home);
    let glit_bin = own_path()?;
    let entry = match entry.as_str() {
        "installer" => gleanit_install::Entry::Installer,
        "dsh-bootstrap" => gleanit_install::Entry::DshBootstrap,
        "both" => gleanit_install::Entry::Both,
        other => {
            return Err(GleanItError::StorageError {
                detail: format!("未知安装入口 `{other}`"),
            });
        }
    };
    #[allow(unused_mut)]
    let mut daemon_task: Option<String> = None;
    if register {
        let daemon = daemon.ok_or_else(|| GleanItError::StorageError {
            detail: String::from("--register 需要 --daemon <gleanitd>"),
        })?;
        // 旧版还开着时，新版拿不到锁，就会一直是旧版在跑：先请它退出。
        run_down(&[
            String::from("--home"),
            glit_home.to_string_lossy().into_owned(),
        ])?;
        #[cfg(windows)]
        {
            let name = String::from("GleanIt Daemon");
            gleanit_install::register_logon_task(&name, &daemon, &[]).map_err(|e| {
                GleanItError::StorageError {
                    detail: e.to_string(),
                }
            })?;
            daemon_task = Some(name);
            if let Some(tray) = tray.as_deref() {
                gleanit_install::register_logon_task("GleanIt Tray", tray, &[]).map_err(|e| {
                    GleanItError::StorageError {
                        detail: e.to_string(),
                    }
                })?;
            }
        }
        #[cfg(target_os = "linux")]
        {
            let config_home = std::env::var_os("XDG_CONFIG_HOME")
                .map(PathBuf::from)
                .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
                .unwrap_or_else(|| glit_home.join(".config"));
            gleanit_install::install_linux_user_services(
                &config_home,
                &glit_home,
                &daemon,
                tray.as_deref(),
            )
            .map_err(|e| GleanItError::StorageError {
                detail: e.to_string(),
            })?;
        }
        #[cfg(target_os = "macos")]
        {
            let user_home = std::env::var_os("HOME").map(PathBuf::from).ok_or_else(|| {
                GleanItError::StorageError {
                    detail: String::from("没有 HOME，无法登记登录自启"),
                }
            })?;
            gleanit_install::install_macos_user_agent(&user_home, &glit_home, &daemon).map_err(
                |e| GleanItError::StorageError {
                    detail: e.to_string(),
                },
            )?;
        }
        #[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
        let _ = daemon;
    }
    let receipt = gleanit_install::Receipt {
        version,
        entry,
        install_root: runtime_root,
        data_root: glit_home.clone(),
        daemon_task,
        dsh_profile: std::env::var("GLEANIT_DSH_PROFILE").ok(),
        glit_bin: Some(glit_bin),
        installed_at: installation_timestamp(time::OffsetDateTime::now_utc())?,
    };
    gleanit_install::write_receipt(&glit_home.join("install").join("receipt.json"), &receipt)
        .map_err(|e| GleanItError::StorageError {
            detail: e.to_string(),
        })?;
    println!("已登记安装：{}", receipt.version);
    // 启动失败必须让调用方失败。
    // 保留调用方给的 home，不能在这里退回默认家目录。
    run_up(&[
        String::from("--home"),
        glit_home.to_string_lossy().into_owned(),
    ])?;
    if let Some(tray) = tray {
        // Linux 的托盘由刚启用的 systemd 用户服务启动；这里只负责 Windows。
        if cfg!(windows) && tray.is_file() {
            let mut command = Command::new(tray);
            command
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null());
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt as _;
                command.creation_flags(0x0800_0000);
            }
            let _ = command.spawn();
        }
    }
    Ok(())
}

/// `glit connect`：把他接进本机已有的宿主。`--undo` 撤下。
fn run_connect(args: &[String]) -> Result<()> {
    let mut home: Option<PathBuf> = None;
    let mut undo = false;
    let mut profile = std::env::var("GLEANIT_DSH_PROFILE")
        .unwrap_or_else(|_| String::from(gleanit_daemon::host_connect_dsh::DEFAULT_PROFILE));
    let mut i = 0usize;
    while i < args.len() {
        match args[i].as_str() {
            "--undo" => undo = true,
            "--home" => home = Some(PathBuf::from(parse_flag_value(args, &mut i, "--home")?)),
            "--profile" => profile = parse_flag_value(args, &mut i, "--profile")?.to_owned(),
            other => {
                return Err(GleanItError::StorageError {
                    detail: format!(
                        "glit connect 不认识参数 `{other}`（可用：--undo、--home <目录>、--profile <dsh profile>）"
                    ),
                });
            }
        }
        i += 1;
    }
    let glit_home = resolve_gleanit_home(home);
    let claude = locate_claude_code_target(&glit_home)?;
    let codex = locate_codex_target(&glit_home)?;
    let opencode = locate_opencode_target(&glit_home)?;
    let dsh = locate_dsh_target(&glit_home, &profile)?;
    if claude.is_none() && codex.is_none() && opencode.is_none() && dsh.is_none() {
        return Err(GleanItError::StorageError {
            detail: String::from(
                "本机没有找到 Claude Code、Codex、OpenCode 或 DeepSeek Harness。装好并登录其中一个之后，再执行 `glit connect`。",
            ),
        });
    }

    if undo {
        if let Some(target) = &claude {
            disconnect_claude_code(target)?;
            println!("已从 Claude Code 撤下。它的配置里不再有 GleanIt 的任何东西。");
        }
        if let Some(target) = &codex {
            gleanit_daemon::host_connect_codex::disconnect_codex(target)?;
            println!("已从 Codex 撤下。");
        }
        if let Some(target) = &opencode {
            gleanit_daemon::host_connect_opencode::disconnect_opencode(target)?;
            println!("已从 OpenCode 撤下。");
        }
        if let Some(target) = &dsh {
            gleanit_daemon::host_connect_dsh::disconnect_dsh(target)?;
            println!("已从 DeepSeek Harness 撤下。它的 profile 里不再有 GleanIt。");
        }
        return Ok(());
    }

    if let Some(target) = &dsh {
        match gleanit_daemon::host_connect_dsh::connect_dsh(target) {
            Ok(()) => {
                println!("已接上 DeepSeek Harness。");
                println!("  已经开着的 dsh 重启后生效");
            }
            Err(err) => println!(
                "DeepSeek Harness 没有接上：{}",
                err.detail().unwrap_or("写 profile 失败")
            ),
        }
    }

    if let Some(target) = &opencode {
        match gleanit_daemon::host_connect_opencode::connect_opencode(target) {
            Ok(()) => {
                println!("已接上 OpenCode。");
                println!("  它的后台服务会自己加载；没生效就执行 opencode service restart");
            }
            Err(err) => println!(
                "OpenCode 没有接上：{}",
                err.detail().unwrap_or("写插件目录失败")
            ),
        }
    }

    if let Some(target) = &codex {
        match gleanit_daemon::host_connect_codex::connect_codex(target) {
            Ok(()) => {
                println!("已接上 Codex。");
                println!(
                    "  第一次打开 Codex 时，在 /hooks 里信任 GleanIt 的钩子；工具通道不需要这一步"
                );
            }
            Err(err) => println!(
                "Codex 没有接上：{}",
                err.detail().unwrap_or("编程工具的插件命令失败")
            ),
        }
    }
    let Some(target) = claude else {
        println!("接好了，打开你的编程工具就能用。想确认每一步都通，执行 `glit doctor`。");
        return Ok(());
    };
    let report = connect_claude_code(&target)?;
    println!("已接上 Claude Code。");
    match report.status_line {
        StatusLineOutcome::Written | StatusLineOutcome::AlreadyOurs => {
            println!("  状态栏  会显示他的名字和这一轮带入了几条往事");
        }
        StatusLineOutcome::KeptUserOwn => {
            println!("  状态栏  你已经有自己的状态栏，没有改动");
        }
        StatusLineOutcome::SettingsUntouched => {
            println!("  状态栏  设置文件读不懂，没有改动");
        }
    }
    println!("接好了，打开你的 Claude Code 就能用。想确认每一步都通，执行 `glit doctor`。");
    Ok(())
}

/// `glit doctor`：按宿主体检。
fn run_doctor(args: &[String]) -> Result<()> {
    let (home, json_mode) = parse_home_and_json_flags(args)?;
    let glit_home = resolve_gleanit_home(home);
    let target = locate_claude_code_target(&glit_home)?;
    let lines = doctor_claude_code(&glit_home, target.as_ref());
    if json_mode {
        let encoded =
            serde_json::to_string_pretty(&lines).map_err(|e| GleanItError::SerializationError {
                detail: e.to_string(),
            })?;
        println!("{encoded}");
        return Ok(());
    }
    println!("Claude Code");
    for item in &lines {
        // 实心点 = 通；空心点 = 需要你看一眼。颜色之外另有文字，不靠颜色区分。
        let mark = if item.ok { "●" } else { "○" };
        println!("  {mark} {}  {}", item.label, item.detail);
    }
    if let Some(codex) = locate_codex_target(&glit_home)?
        && codex.plugin_source_dir().exists()
    {
        println!("Codex");
        for item in gleanit_daemon::host_connect_codex::doctor_codex(&glit_home, &codex) {
            let mark = if item.ok { "●" } else { "○" };
            println!("  {mark} {}  {}", item.label, item.detail);
        }
    }
    if let Some(opencode) = locate_opencode_target(&glit_home)?
        && opencode.plugin_dir().exists()
    {
        println!("OpenCode");
        for item in gleanit_daemon::host_connect_opencode::doctor_opencode(&glit_home, &opencode) {
            let mark = if item.ok { "●" } else { "○" };
            println!("  {mark} {}  {}", item.label, item.detail);
        }
    }
    if let Some(dsh) = locate_dsh_target(
        &glit_home,
        &gleanit_daemon::host_connect_dsh::connected_profile(&glit_home),
    )? && dsh.profile_manifest_exists()
    {
        println!("DeepSeek Harness");
        for item in gleanit_daemon::host_connect_dsh::doctor_dsh(&glit_home, &dsh) {
            let mark = if item.ok { "●" } else { "○" };
            println!("  {mark} {}  {}", item.label, item.detail);
        }
    }
    Ok(())
}

fn map_ipc_error_code(code: &str, detail: String) -> GleanItError {
    match code {
        "SANDBOX_VIOLATION" => GleanItError::SandboxViolation { detail },
        "CREDENTIAL_REJECTED" => GleanItError::CredentialRejected { detail },
        "MODEL_NOT_CONFIGURED" => GleanItError::ModelNotConfigured { detail },
        "PERMISSION_DENIED" => GleanItError::PermissionDenied { detail },
        "VERIFICATION_FAILED" => GleanItError::VerificationFailed { detail },
        "CONSCIENCE_VIOLATION" => GleanItError::ConscienceViolation { detail },
        "SERIALIZATION_ERROR" => GleanItError::SerializationError { detail },
        "INTEGRITY_VIOLATION" => GleanItError::IntegrityViolation { detail },
        _ => GleanItError::StorageError { detail },
    }
}

fn jellit_code(
    consent: gleanit_fabric::jellit::Consent,
    purpose: &str,
) -> Result<gleanit_fabric::jellit::CodeProof> {
    use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
    use rand_core::{OsRng, RngCore};
    use sha2::{Digest, Sha256};
    let mut entropy = zeroize::Zeroizing::new([0u8; 32]);
    OsRng.fill_bytes(&mut entropy[..]);
    let mut verifier = zeroize::Zeroizing::new(URL_SAFE_NO_PAD.encode(&entropy[..]));
    let state = zeroize::Zeroizing::new(uuid::Uuid::new_v4().to_string());
    let url = zeroize::Zeroizing::new(gleanit_fabric::jellit::consent_url(
        consent,
        &URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes())),
        &state,
    )?);
    open_product_consent(url)?;
    eprintln!(
        "{purpose}。浏览器授权后，将完整 xyz.causally.gleanit://auth 回调粘贴到隐藏输入；拒绝授权则不会发布连接。"
    );
    let callback = zeroize::Zeroizing::new(read_passphrase(false, "回调地址：")?);
    gleanit_fabric::jellit::callback_proof(&callback, &state, std::mem::take(&mut *verifier))
}

/// Hand only a non-secret loopback URL to the platform launcher. The authorization
/// URL (including PKCE state) lives in memory and is delivered once by HTTP redirect,
/// never in launcher argv, a file, or terminal output.
fn open_product_consent(url: zeroize::Zeroizing<String>) -> Result<()> {
    let blocked = || GleanItError::PermissionDenied {
        detail: "授权需要本机可用的系统浏览器和终端；当前交互被阻塞，未输出授权 URL".into(),
    };
    let (program, leading) = browser_opener().ok_or_else(blocked)?;
    let listener = std::net::TcpListener::bind("127.0.0.1:0").map_err(|_| blocked())?;
    listener.set_nonblocking(true).map_err(|_| blocked())?;
    let addr = listener.local_addr().map_err(|_| blocked())?;
    let path = format!("/authorize/{}", uuid::Uuid::new_v4());
    let mut child = Command::new(program)
        .args(leading)
        .arg(format!("http://{addr}{path}"))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| blocked())?;
    let _ = thread::spawn(move || {
        let _ = child.wait();
    });
    let deadline = Instant::now() + Duration::from_secs(30);
    while Instant::now() < deadline {
        match listener.accept() {
            Ok((mut stream, peer)) => {
                if !peer.ip().is_loopback() {
                    continue;
                }
                stream
                    .set_read_timeout(Some(Duration::from_secs(2)))
                    .map_err(|_| blocked())?;
                stream
                    .set_write_timeout(Some(Duration::from_secs(2)))
                    .map_err(|_| blocked())?;
                let mut request = [0u8; 4096];
                let n = stream.read(&mut request).map_err(|_| blocked())?;
                let request = std::str::from_utf8(&request[..n]).map_err(|_| blocked())?;
                if !request.starts_with(&format!("GET {path} HTTP/1.1\r\n")) {
                    continue;
                }
                let response = zeroize::Zeroizing::new(format!(
                    "HTTP/1.1 302 Found\r\nLocation: {}\r\nCache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                    url.as_str()
                ));
                stream
                    .write_all(response.as_bytes())
                    .map_err(|_| blocked())?;
                return Ok(());
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(20))
            }
            Err(_) => return Err(blocked()),
        }
    }
    Err(blocked())
}

fn run_jellit(args: &[String]) -> Result<()> {
    run_product(args, false)
}

fn run_sayit(args: &[String]) -> Result<()> {
    run_product(args, true)
}

fn run_product(args: &[String], sayit: bool) -> Result<()> {
    use gleanit_daemon::product_connections::{Command as ProductCommand, Kind, Purpose};
    use gleanit_fabric::{jellit::Consent, product_connections::Purpose as WirePurpose};
    let usage = || {
        GleanItError::invalid_id(
            "Product",
            "connect | reauthorize | status | disconnect（加 --local 只清掉这台机器上的）| cancel（仅取消尚未请求目标的新连接）；SayIt pull 仅接受可选 --home DIR；SayIt connect 必须 --projects id,id 或 --all-projects",
        )
    };
    let action = args.first().map(String::as_str).ok_or_else(usage)?;
    // 接 JellIt 只有一种接法：读做成了什么，也把他记得的交过去。
    let mut give_back = !sayit && action == "connect";
    let mut local = false;
    let (mut home, mut scope, mut purpose) = (
        None,
        None,
        if sayit {
            Some(Purpose::GleanItStructure)
        } else {
            None
        },
    );
    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--home" if home.is_none() => {
                home = Some(PathBuf::from(parse_flag_value(args, &mut i, "--home")?))
            }
            "--purpose" if !sayit && purpose.is_none() => {
                purpose = Some(
                    match parse_flag_value(args, &mut i, "--purpose")?.as_str() {
                        "behavior" => Purpose::Behavior,
                        "feedback" => Purpose::Feedback,
                        _ => return Err(usage()),
                    },
                )
            }
            "--local" if action == "disconnect" => local = true,
            "--give-back" if sayit && action == "connect" => give_back = true,
            "--all-projects" if sayit && action == "connect" && scope.is_none() => {
                scope = Some(
                    serde_json::from_value(serde_json::json!({"project_ids":null}))
                        .map_err(|_| usage())?,
                )
            }
            "--projects" if sayit && action == "connect" && scope.is_none() => {
                let mut ids: Vec<String> = parse_flag_value(args, &mut i, "--projects")?
                    .split(',')
                    .map(str::to_owned)
                    .collect();
                ids.sort();
                scope = Some(
                    serde_json::from_value(serde_json::json!({"project_ids":ids}))
                        .map_err(|_| usage())?,
                );
            }
            _ => return Err(usage()), // Never echo unknown arguments that might contain a secret.
        }
        i += 1;
    }
    let purpose = purpose.unwrap_or(Purpose::Behavior);
    if sayit && action == "connect" && scope.is_none() {
        return Err(usage());
    }
    let client =
        require_daemon(&resolve_gleanit_home(home))?.with_timeout(Duration::from_secs(300));
    if action == "pull" && !sayit {
        return match client.call(&IpcRequest::JellItPull)? {
            IpcResponse::JellItPull(report) => {
                println!(
                    "connected={} written={} erased={} unreadable={}",
                    report.connected, report.written, report.erased, report.unreadable,
                );
                Ok(())
            }
            IpcResponse::Error { code, detail } => Err(map_ipc_error_code(&code, detail)),
            _ => Err(usage()),
        };
    }
    if action == "pull" {
        return match client.call(&IpcRequest::SayItPull)? {
            IpcResponse::SayItPull(report) => {
                // Counts only: no source IDs, payload or credential metadata in the summary.
                println!(
                    "connected={} added={} updated={} erased={} cursor={} rebuilt={} needs_confirmation={}",
                    report.connected,
                    report.added,
                    report.updated,
                    report.erased,
                    report.cursor,
                    report.rebuilt,
                    report.deletion.needs_confirmation.len(),
                );
                Ok(())
            }
            IpcResponse::Error { code, detail } => Err(map_ipc_error_code(&code, detail)),
            _ => Err(usage()),
        };
    }
    let product = if sayit {
        ("SayIt", "sayit")
    } else {
        ("JellIt", "jellit")
    };
    if action == "giving" {
        return show_giving(&client, purpose, product);
    }
    if action == "link" {
        return link_product(&client, purpose, product);
    }
    let call = |command| -> Result<gleanit_daemon::product_connections::View> {
        match client.call(&IpcRequest::ProductConnection { purpose, command })? {
            IpcResponse::ProductConnection(view) => Ok(view),
            IpcResponse::Error { code, detail } => Err(map_ipc_error_code(&code, detail)),
            _ => Err(usage()),
        }
    };
    if action == "status" {
        return print_json(&call(ProductCommand::Status)?);
    }
    if action == "cancel" {
        let current = call(ProductCommand::Status)?;
        let operation = current.operation.ok_or_else(usage)?;
        return print_json(&call(ProductCommand::Cancel { operation })?);
    }
    if local {
        eprintln!("只清掉这台机器上的。产品那边的连接还在，请到产品的设置里断开。");
        return print_json(&call(ProductCommand::Forget)?);
    }
    let kind = match action {
        "connect" => Kind::Connect,
        "reauthorize" => Kind::Reauthorize,
        "disconnect" => Kind::Disconnect,
        _ => return Err(usage()),
    };
    let started = call(ProductCommand::Begin {
        kind,
        resource_scope: scope,
        give_back,
    })?;
    if started.state == "revoked" {
        return print_json(&started);
    }
    let operation = started.operation.ok_or_else(usage)?;
    eprintln!("当前 Agent: {}", operation.agent_id);
    let consent = match purpose {
        Purpose::GleanItStructure if started.give_back => WirePurpose::GleanItStructureContext,
        Purpose::GleanItStructure => WirePurpose::GleanItStructure,
        Purpose::Behavior if started.give_back => WirePurpose::BehaviorContext,
        Purpose::Behavior => WirePurpose::Behavior,
        Purpose::Feedback => WirePurpose::Feedback,
    };
    let owner = jellit_code(Consent::Owner, "确认本机所有者")?;
    let grant = jellit_code(Consent::Product(consent), "向同一账号授权此产品用途")?;
    let done = call(ProductCommand::Authorize {
        operation,
        owner,
        grant,
    })?;
    print_json(&done)?;
    if kind == Kind::Connect && done.give_back {
        eprintln!("还差一步，核对过六位数才开始送：glit {} link", product.1);
    }
    Ok(())
}

fn giving_of(
    client: &IpcClient,
    request: &IpcRequest,
) -> Result<gleanit_daemon::product_giving::GivingView> {
    match client.call(request)? {
        IpcResponse::ProductGiving(view) => Ok(view),
        IpcResponse::Error { code, detail } => Err(map_ipc_error_code(&code, detail)),
        other => Err(GleanItError::StorageError {
            detail: format!("未知的 IPC 响应: {other:?}"),
        }),
    }
}

/// `glit sayit giving`、`glit jellit giving`：逐条列出会交过去的内容。
fn show_giving(
    client: &IpcClient,
    purpose: gleanit_daemon::product_connections::Purpose,
    (name, command): (&str, &str),
) -> Result<()> {
    let view = giving_of(client, &IpcRequest::ProductGiving { purpose })?;
    if !view.allowed {
        println!("现在没有东西交给 {name}。");
        return Ok(());
    }
    for item in view.items.iter().filter(|item| !item.refused) {
        println!("{}", item.text);
    }
    println!(
        "以上 {} 条会封好交给 {name}，只有你的 {name} 设备打得开。给哪几类在 glit open 的「工具」页拨。",
        view.items.iter().filter(|item| !item.refused).count()
    );
    if view.refused > 0 {
        println!("你在 {name} 里删过的不会再送。");
    }
    if view.paused {
        println!("你在 {name} 里停用了交回来的内容，现在什么都不送。");
    }
    if view.stopped {
        println!("{name} 换过钥匙，要重新接一下：glit {command} link");
    } else if !view.paired {
        println!("还差一步，核对过才开始送：glit {command} link");
    }
    Ok(())
}

/// `glit sayit link`、`glit jellit link`：两边各显示六位数，一样才接上。
fn link_product(
    client: &IpcClient,
    purpose: gleanit_daemon::product_connections::Purpose,
    (name, command): (&str, &str),
) -> Result<()> {
    use gleanit_daemon::product_giving::LinkStep;
    let step = |step| giving_of(client, &IpcRequest::ProductLink { purpose, step });
    let mut view = step(LinkStep::Ask)?;
    if view.code.is_none() {
        if command == "jellit" {
            eprintln!("打开 JellIt 的设置，进「GleanIt」，点「核对」。");
        } else {
            eprintln!("在你的 {name} 里点开「GleanIt 想接上」。");
        }
    }
    let started = std::time::Instant::now();
    // 等人点开要好几分钟，中间网络断一下不算数。
    let mut missed = 0;
    while view.code.is_none() {
        if started.elapsed() > Duration::from_secs(600) {
            step(LinkStep::Stop)?;
            return Err(GleanItError::PermissionDenied {
                detail: String::from("十分钟里没有点开，这次作废。要接再运行一次。"),
            });
        }
        std::thread::sleep(Duration::from_secs(2));
        match step(LinkStep::Ask) {
            Ok(now) => (view, missed) = (now, 0),
            Err(GleanItError::StorageError { .. }) if missed < 5 => missed += 1,
            Err(error) => return Err(error),
        }
    }
    println!("{}", view.code.unwrap_or_default());
    eprint!("{name} 上显示的数和上面一样吗？一样输入 y：");
    let mut answer = String::new();
    std::io::stdin()
        .read_line(&mut answer)
        .map_err(|e| GleanItError::StorageError {
            detail: format!("读回答失败: {e}"),
        })?;
    if answer.trim().eq_ignore_ascii_case("y") {
        step(LinkStep::Same)?;
        eprintln!("在 {name} 那边也点一下「一样」。");
        // 那边点过之后才收；等一会儿，好让头一批马上到。
        let pull = if command == "sayit" {
            IpcRequest::SayItPull
        } else {
            IpcRequest::JellItPull
        };
        for _ in 0..30 {
            if let IpcResponse::Error { code, detail } = client.call(&pull)? {
                let error = map_ipc_error_code(&code, detail);
                if !matches!(error, GleanItError::StorageError { .. }) {
                    return Err(error);
                }
            }
            if giving_of(client, &IpcRequest::ProductGiving { purpose })?
                .last_given_ms
                .is_some()
            {
                println!("接上了，头一批已经送到。");
                return Ok(());
            }
            std::thread::sleep(Duration::from_secs(2));
        }
        println!("这边接上了。{name} 那边点过「一样」之后，几分钟内会自己送过去。");
    } else {
        step(LinkStep::Stop)?;
        println!("没有接上，什么都不会送。");
    }
    Ok(())
}

/// 读口令：`--passphrase-stdin` 时读标准输入的第一行；否则在终端上提示输入（不回显）。
///
/// 交互式输入统一走 `rpassword`（Unix 与 Windows 共用同一条路径）。绝不调用 `stty`：
/// Windows 上它静默失败，会把口令明文回显在终端里。
fn read_passphrase(from_stdin: bool, prompt: &str) -> Result<String> {
    use std::io::{BufRead, IsTerminal};
    let stdin = std::io::stdin();
    let interactive = !from_stdin && stdin.is_terminal();
    let line = if interactive {
        rpassword::prompt_password(prompt).map_err(|e| GleanItError::StorageError {
            detail: format!("读口令失败: {e}"),
        })?
    } else {
        let mut line = String::new();
        stdin
            .lock()
            .read_line(&mut line)
            .map_err(|e| GleanItError::StorageError {
                detail: format!("读口令失败: {e}"),
            })?;
        line
    };
    let passphrase = line.trim_end_matches(['\r', '\n']).to_owned();
    if passphrase.is_empty() {
        return Err(GleanItError::PermissionDenied {
            detail: String::from("没有输入口令。"),
        });
    }
    Ok(passphrase)
}

/// `glit approve`：列出等你拍板的事；`glit approve <编号>` 合进去，加 `--deny` 不要。
fn run_approve(args: &[String]) -> Result<()> {
    let mut home: Option<PathBuf> = None;
    let mut deny = false;
    let mut id: Option<String> = None;
    let mut i = 0usize;
    while i < args.len() {
        match args[i].as_str() {
            "--home" => home = Some(PathBuf::from(parse_flag_value(args, &mut i, "--home")?)),
            "--deny" => deny = true,
            other if !other.starts_with('-') && id.is_none() => id = Some(String::from(other)),
            other => {
                return Err(GleanItError::StorageError {
                    detail: format!("glit approve 不认识参数 {other}"),
                });
            }
        }
        i += 1;
    }
    let glit_home = resolve_gleanit_home(home);
    let client = require_daemon(&glit_home)?.with_timeout(Duration::from_secs(120));
    let Some(id) = id else {
        return match client.call(&IpcRequest::Approvals)? {
            IpcResponse::Approvals(items) if items.is_empty() => {
                println!("没有等你拍板的事。");
                Ok(())
            }
            IpcResponse::Approvals(items) => {
                for item in &items {
                    println!("{}  {}", item.id, item.task);
                    for file in &item.files {
                        println!("      {file}");
                    }
                }
                println!("合进去：glit approve <编号>；不要：glit approve <编号> --deny");
                Ok(())
            }
            IpcResponse::Error { code, detail } => Err(map_ipc_error_code(&code, detail)),
            other => Err(GleanItError::StorageError {
                detail: format!("未知的 IPC 响应: {other:?}"),
            }),
        };
    };
    match client.call(&IpcRequest::ApprovalDecide { id, approve: !deny })? {
        IpcResponse::ApprovalDecide(outcome) if outcome.approved => {
            println!(
                "已合进你的目录：{}",
                if outcome.applied_files.is_empty() {
                    String::from("（没有文件变化）")
                } else {
                    outcome.applied_files.join("、")
                }
            );
            Ok(())
        }
        IpcResponse::ApprovalDecide(outcome) => {
            println!("不要了：{} 的改动已丢掉，你的目录没动。", outcome.id);
            Ok(())
        }
        IpcResponse::Error { code, detail } => Err(map_ipc_error_code(&code, detail)),
        other => Err(GleanItError::StorageError {
            detail: format!("未知的 IPC 响应: {other:?}"),
        }),
    }
}

/// `glit bring <文件或目录>...`：把已有的笔记、规则与对话导出带进来；`--undo <批次>` 整批撤回。
fn run_bring(args: &[String]) -> Result<()> {
    let mut home: Option<PathBuf> = None;
    let mut undo: Option<String> = None;
    let mut watch: Option<(PathBuf, bool)> = None;
    let mut about_me = false;
    let mut before_pairing = false;
    let mut paths: Vec<PathBuf> = Vec::new();
    let mut i = 0usize;
    while i < args.len() {
        match args[i].as_str() {
            "--home" => home = Some(PathBuf::from(parse_flag_value(args, &mut i, "--home")?)),
            "--about-me" => about_me = true,
            "--before-pairing" => before_pairing = true,
            "--undo" => undo = Some(parse_flag_value(args, &mut i, "--undo")?.clone()),
            "--watch" => {
                watch = Some((
                    PathBuf::from(parse_flag_value(args, &mut i, "--watch")?),
                    false,
                ));
            }
            "--unwatch" => {
                watch = Some((
                    PathBuf::from(parse_flag_value(args, &mut i, "--unwatch")?),
                    true,
                ));
            }
            other => paths.push(PathBuf::from(other)),
        }
        i += 1;
    }
    let glit_home = resolve_gleanit_home(home);
    let client = require_daemon(&glit_home)?.with_timeout(Duration::from_secs(600));
    if let Some((dir, stop)) = watch {
        let dir = fs::canonicalize(&dir).unwrap_or(dir);
        return match client.call(&IpcRequest::ImportWatch {
            path: Some(dir.clone()),
            stop,
        })? {
            IpcResponse::ImportWatch(report) => {
                if stop {
                    println!("不再看 {}。已经带进来的留着。", dir.display());
                } else {
                    println!(
                        "会一直看着 {}：每五分钟重读一次，新增的带进来，改了的接替，连续两次都不在的抹除。",
                        dir.display()
                    );
                }
                println!(
                    "这一次：新增 {} 个文件，更新 {} 个，抹除 {} 个。",
                    report.added, report.updated, report.erased
                );
                for path in &report.unavailable {
                    println!(
                        "{path} 这次读不全，或者整个空了：可能是没挂上，带进来过的都先留着。真要全部撤掉，用 glit bring --undo <批次>。"
                    );
                }
                Ok(())
            }
            IpcResponse::Error { code, detail } => Err(map_ipc_error_code(&code, detail)),
            other => Err(GleanItError::StorageError {
                detail: format!("未知的 IPC 响应: {other:?}"),
            }),
        };
    }
    if let Some(batch_id) = undo {
        return match client.call(&IpcRequest::ImportUndo { batch_id })? {
            IpcResponse::ImportUndo(report) => {
                println!(
                    "已撤回批次 {}：抹除了 {} 条。",
                    report.batch_id, report.erased
                );
                Ok(())
            }
            IpcResponse::Error { code, detail } => Err(map_ipc_error_code(&code, detail)),
            other => Err(GleanItError::StorageError {
                detail: format!("未知的 IPC 响应: {other:?}"),
            }),
        };
    }
    if paths.is_empty() && !before_pairing {
        return Err(GleanItError::StorageError {
            detail: String::from(
                "用法: glit bring <文件或目录>...（Markdown、纯文本、对话导出的 conversations.json、角色卡 JSON 或 PNG）；--about-me 把这些记进「关于我」；glit bring --undo <批次>；glit bring --before-pairing 带进这台机器配对之前自己记下的；glit bring --watch <目录> 一直看着一个笔记目录（--unwatch 取消）",
            ),
        });
    }
    let paths = paths
        .into_iter()
        .map(|p| fs::canonicalize(&p).unwrap_or(p))
        .collect();
    let request = if before_pairing {
        IpcRequest::ImportBeforePairing
    } else {
        IpcRequest::ImportNotes { paths, about_me }
    };
    match client.call(&request)? {
        IpcResponse::ImportNotes(report) => {
            println!(
                "带进来 {} 条（来自 {} 处），批次 {}。不想要了：glit bring --undo {}",
                report.added, report.files, report.batch_id, report.batch_id
            );
            if !report.skipped_files.is_empty() {
                println!(
                    "没有读的文件（格式不认识或太大）：{}",
                    report.skipped_files.len()
                );
            }
            Ok(())
        }
        IpcResponse::Error { code, detail } => Err(map_ipc_error_code(&code, detail)),
        other => Err(GleanItError::StorageError {
            detail: format!("未知的 IPC 响应: {other:?}"),
        }),
    }
}

/// `glit reflect`：让他现在就回想一次最近的相处（平时在你不在场时自己进行）。
fn run_reflect(args: &[String]) -> Result<()> {
    let quiet = args.iter().any(|a| a == "--quiet");
    let speak = args.iter().any(|a| a == "--speak-first");
    let explore = args.iter().any(|a| a == "--explore");
    let hide = args.iter().any(|a| a == "--hide");
    let send_plain = args.iter().any(|a| a == "--send-plain");
    let show_sent = args.iter().any(|a| a == "--show-sent");
    let quiet_hours = args
        .iter()
        .position(|a| a == "--quiet-hours")
        .and_then(|i| args.get(i + 1))
        .cloned();
    let rest: Vec<String> = args
        .iter()
        .enumerate()
        .filter(|(i, a)| {
            !matches!(
                a.as_str(),
                "--quiet"
                    | "--speak-first"
                    | "--explore"
                    | "--quiet-hours"
                    | "--hide"
                    | "--send-plain"
                    | "--show-sent"
            ) && !(quiet_hours.is_some()
                && *i > 0
                && args.get(i - 1).map(String::as_str) == Some("--quiet-hours"))
        })
        .map(|(_, a)| a.clone())
        .collect();
    let home = parse_optional_home(&rest)?;
    let glit_home = resolve_gleanit_home(home);
    if let Some(window) = quiet_hours {
        let parsed = if window == "off" {
            None
        } else {
            let (start, end) = window
                .split_once('-')
                .and_then(|(a, b)| Some((a.parse::<u8>().ok()?, b.parse::<u8>().ok()?)))
                .filter(|(a, b)| *a < 24 && *b <= 24)
                .ok_or_else(|| GleanItError::StorageError {
                    detail: String::from("用法: glit reflect --quiet-hours 23-8（或 off）"),
                })?;
            Some((start, end))
        };
        gleanit_daemon::reflection::set_quiet_hours(&glit_home, parsed)?;
        match parsed {
            Some((start, end)) => println!("{start} 点到 {end} 点之间他不回想、也不出去读。"),
            None => println!("不再设不打扰的时段。"),
        }
        return Ok(());
    }
    if hide || send_plain {
        gleanit_daemon::reflection::set_hide(&glit_home, hide)?;
        println!(
            "{}",
            if hide {
                "他回想之前，会先在这台机器上把认得出的人名、单位、地点和号码换成代号，回来再换回去。"
            } else {
                "他回想时照原样送出去，只有密码一类仍会抹掉。用 glit reflect --hide 恢复。"
            }
        );
        return Ok(());
    }
    if show_sent {
        let view = gleanit_daemon::reflection::sent_view(&glit_home);
        println!(
            "现在{}。",
            if view.hide {
                "先抹掉再送"
            } else {
                "照原样送，只抹密码一类"
            }
        );
        match view.last {
            Some(sent) => println!("上一次送出去的原样：\n\n{}", sent.text),
            None => println!("还没有送出去过。"),
        }
        return Ok(());
    }
    if quiet || speak {
        gleanit_daemon::reflection::set_quiet(&glit_home, quiet)?;
        println!(
            "{}",
            if quiet {
                "他不再先开口。用 glit reflect --speak-first 恢复。"
            } else {
                "他会在有话想说时，在下次见面开场提一句（一天至多一次）。"
            }
        );
        return Ok(());
    }
    let client = require_daemon(&glit_home)?.with_timeout(Duration::from_secs(300));
    let request = if explore {
        IpcRequest::ExploreNow
    } else {
        IpcRequest::ReflectNow
    };
    match client.call(&request)? {
        IpcResponse::Reflection(report) => {
            if report.ran {
                println!(
                    "{}：提出 {} 条，留下 {} 条，{} 条等更多证据。",
                    report.note, report.proposed, report.accepted, report.pending
                );
            } else {
                println!("这次没有回想：{}。", report.note);
            }
            Ok(())
        }
        IpcResponse::Error { detail, .. } => Err(GleanItError::StorageError { detail }),
        other => Err(GleanItError::StorageError {
            detail: format!("意外的回答: {other:?}"),
        }),
    }
}

/// `glit identity`：看他现在叫什么、怎么说自己。名字和自述由他自己改，这里只看。
fn run_identity(args: &[String]) -> Result<()> {
    let client = require_daemon(&resolve_gleanit_home(parse_optional_home(args)?))?;
    match client.call(&IpcRequest::SeaSelf)? {
        IpcResponse::SeaSelf(view) => {
            if view.identity.is_empty() {
                println!("他还没给自己起名字。有想法可以在聊天时跟他说，用不用由他定。");
            }
            for block in &view.identity {
                println!("{}：{}", block.label, block.text);
            }
            for other in &view.elsewhere {
                println!(
                    "\n另一台设备（{}）上的他是这样写的，等他自己定以哪一版为准：",
                    other.device_id
                );
                for block in &other.identity {
                    println!("{}：{}", block.label, block.text);
                }
            }
            Ok(())
        }
        IpcResponse::Error { code, detail } => Err(map_ipc_error_code(&code, detail)),
        other => Err(GleanItError::StorageError {
            detail: format!("意外的回答: {other:?}"),
        }),
    }
}

/// `glit import <导出包>`：把导出恢复进一个空的家目录。
fn run_import(args: &[String]) -> Result<()> {
    let mut home: Option<PathBuf> = None;
    let mut zip_path: Option<PathBuf> = None;
    let mut from_stdin = false;
    let mut open = false;
    let mut i = 0usize;
    while i < args.len() {
        match args[i].as_str() {
            "--passphrase-stdin" => from_stdin = true,
            "--open" => open = true,
            "--home" => home = Some(PathBuf::from(parse_flag_value(args, &mut i, "--home")?)),
            other if zip_path.is_none() => zip_path = Some(PathBuf::from(other)),
            other => {
                return Err(GleanItError::StorageError {
                    detail: format!("glit import 多余或未知参数: {other}"),
                });
            }
        }
        i += 1;
    }
    let zip_path = zip_path.ok_or_else(|| GleanItError::StorageError {
        detail: String::from("用法: glit import <导出包> [--passphrase-stdin | --open]"),
    })?;
    let glit_home = resolve_gleanit_home(home);
    if open {
        let report = restore_offline(&glit_home, &zip_path, None)?;
        println!(
            "读回来了：{}，{} 条往事，{} 条记录。这台是新的身份，要同步先 glit login。运行 glit up 启动。",
            report.agent_name, report.memories, report.events_imported
        );
        return Ok(());
    }
    let passphrase = read_passphrase(from_stdin, "导出时的口令: ")?;
    let report = restore_offline(&glit_home, &zip_path, Some(&passphrase))?;
    println!(
        "{} 回来了：{} 条往事，{} 条记录。运行 glit up 启动，然后打开你的编程工具。",
        report.agent_name, report.memories, report.events_imported
    );
    Ok(())
}

fn run_export(args: &[String]) -> Result<()> {
    let mut home: Option<PathBuf> = None;
    let mut include_sealed_spine = true;
    let mut zip_path: Option<PathBuf> = None;
    let mut recoverable = true;
    let mut from_stdin = false;

    let mut i = 0usize;
    while i < args.len() {
        match args[i].as_str() {
            "--no-sealed-spine" => include_sealed_spine = false,
            "--readable-only" => recoverable = false,
            "--passphrase-stdin" => from_stdin = true,
            "--home" => {
                i += 1;
                let v = args.get(i).ok_or_else(|| GleanItError::StorageError {
                    detail: String::from("--home 缺少目录参数"),
                })?;
                home = Some(PathBuf::from(v));
            }
            other if zip_path.is_none() => zip_path = Some(PathBuf::from(other)),
            other => {
                return Err(GleanItError::StorageError {
                    detail: format!("glit export 多余或未知参数: {other}"),
                });
            }
        }
        i += 1;
    }

    let target_zip = zip_path.ok_or_else(|| GleanItError::StorageError {
        detail: String::from("用法: glit export <zip_path>"),
    })?;
    let glit_home = resolve_gleanit_home(home);
    // 没有终端、也没有用 --passphrase-stdin 时，问不了口令：只导出能读的那一份。
    let can_ask = from_stdin || std::io::IsTerminal::is_terminal(&std::io::stdin());
    let passphrase = if recoverable && can_ask {
        let first = !glit_home.join("identity/owner_passphrase.json").exists();
        let passphrase = read_passphrase(
            from_stdin,
            if first {
                "给恢复包设一个口令: "
            } else {
                "口令: "
            },
        )?;
        // 第一次是在设口令：打错一个字，以后就打不开了。
        if first && !from_stdin && read_passphrase(false, "再输一遍: ")? != passphrase {
            return Err(GleanItError::PermissionDenied {
                detail: String::from("两遍口令不一样，没有导出。"),
            });
        }
        Some(passphrase)
    } else {
        None
    };
    let (_via_ipc, can_restore) = export_offline_or_via_ipc(
        &glit_home,
        &target_zip,
        ZipExportOptions {
            include_spine_packs: include_sealed_spine,
        },
        passphrase.as_deref(),
    )?;
    if can_restore {
        println!(
            "已导出到 {}。在另一台机器上用 glit import 和这个口令恢复。",
            target_zip.display()
        );
    } else {
        println!(
            "已导出到 {}。没有封口令，用 glit import --open 可以凭它重新开始。",
            target_zip.display()
        );
    }
    Ok(())
}

fn parse_optional_home(args: &[String]) -> Result<Option<PathBuf>> {
    let mut home = None;
    let mut i = 0usize;
    while i < args.len() {
        if args[i] == "--home" {
            i += 1;
            let v = args.get(i).ok_or_else(|| GleanItError::StorageError {
                detail: String::from("--home 缺少目录参数"),
            })?;
            home = Some(PathBuf::from(v));
        } else {
            return Err(GleanItError::StorageError {
                detail: format!("未知选项: {}", args[i]),
            });
        }
        i += 1;
    }
    Ok(home)
}

fn parse_home_and_json_flags(args: &[String]) -> Result<(Option<PathBuf>, bool)> {
    let mut home = None;
    let mut json_mode = false;
    let mut i = 0usize;
    while i < args.len() {
        match args[i].as_str() {
            "--json" => json_mode = true,
            "--home" => {
                i += 1;
                let v = args.get(i).ok_or_else(|| GleanItError::StorageError {
                    detail: String::from("--home 缺少目录参数"),
                })?;
                home = Some(PathBuf::from(v));
            }
            other => {
                return Err(GleanItError::StorageError {
                    detail: format!("未知选项: {other}"),
                });
            }
        }
        i += 1;
    }
    Ok((home, json_mode))
}

fn dispatch_cli(raw_args: Vec<String>) -> Result<()> {
    let Some((subcmd, rest)) = raw_args.split_first() else {
        print!("{USAGE_TEXT}");
        return Ok(());
    };
    if let Some(hook) = velopack_hook(&raw_args) {
        return run_velopack_hook(hook);
    }
    // login 与 pair 有自己更细的说明。
    if !matches!(subcmd.as_str(), "login" | "pair")
        && matches!(rest.first().map(String::as_str), Some("--help" | "-h"))
        && let Some(usage) = command_usage(subcmd)
    {
        print!("{usage}");
        return Ok(());
    }
    match subcmd.as_str() {
        "-h" | "--help" | "help" => {
            print!("{USAGE_TEXT}");
            Ok(())
        }
        "-V" | "--version" | "version" => {
            println!("{VERSION_BANNER}");
            Ok(())
        }
        "up" => run_up(rest),
        "down" => run_down(rest),
        "open" => run_open(rest),
        "feedback" => run_feedback(rest),
        "status" => run_status(rest),
        "agents" => run_agents(rest),
        "rate" => run_rate(rest),
        "delegate" => run_delegate(rest),
        "connect" => run_connect(rest),
        "install" => run_install(rest),
        "uninstall" => run_uninstall(),
        "doctor" => run_doctor(rest),
        "hook" => run_host_hook(rest),
        "mcp" => run_host_mcp(rest),
        "statusline" => run_host_status_line(rest),
        "export" => run_export(rest),
        "identity" => run_identity(rest),
        "login" => run_login(rest),
        "pair" => run_pair(rest),
        "nodes" => run_nodes(rest),
        "sayit" => run_sayit(rest),
        "jellit" => run_jellit(rest),
        "import" => run_import(rest),
        "reflect" => run_reflect(rest),
        "bring" => run_bring(rest),
        "approve" => run_approve(rest),
        other => Err(GleanItError::StorageError {
            detail: format!("未知子命令 `{other}`\n{USAGE_TEXT}"),
        }),
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match dispatch_cli(args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            // 这两类错误的正文已经是给人看的一句话，不再套一层分类。
            let said = match &err {
                GleanItError::StorageError { detail }
                | GleanItError::PermissionDenied { detail } => detail.clone(),
                other => other.to_string(),
            };
            eprintln!("{said} [{}]", err.code());
            ExitCode::from(1)
        }
    }
}

#[cfg(test)]
mod user_service_tests {
    use super::*;

    #[test]
    fn each_command_can_explain_itself() {
        let connect = command_usage("connect").unwrap_or_default();
        assert!(
            connect.contains("--undo") && !connect.contains("doctor"),
            "{connect}"
        );
        assert!(command_usage("nodes").is_some_and(|text| text.lines().count() == 1));
        assert!(command_usage("nope").is_none());
    }

    #[test]
    fn systemd_unit_is_used_only_for_the_home_it_manages() {
        let unit = "[Service]\nExecStart=/p/bin/gleanitd\nEnvironment=GLEANIT_HOME=/h/.gleanit\n";
        assert!(systemd_unit_manages(unit, Path::new("/h/.gleanit")));
        // 测试与临时家目录绝不能把用户真实的服务拉起来。
        assert!(!systemd_unit_manages(unit, Path::new("/tmp/glit-test")));
        assert!(!systemd_unit_manages(unit, Path::new("/h/.gleanit/sub")));
    }

    #[test]
    fn launchd_plist_is_used_only_for_the_home_it_manages() {
        let plist = "<dict><key>GLEANIT_HOME</key><string>/Users/u/.gleanit</string></dict>";
        assert!(launchd_plist_manages(plist, Path::new("/Users/u/.gleanit")));
        assert!(!launchd_plist_manages(plist, Path::new("/Users/u/other")));
    }
}
