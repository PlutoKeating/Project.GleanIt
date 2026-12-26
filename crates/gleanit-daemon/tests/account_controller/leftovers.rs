//! 测试无论怎么结束，都不留下后台程序与目录；家目录没了，后台程序自己退。
use super::common::Home;
use std::{
    fs,
    io::{BufRead, BufReader},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

type TestResult = Result<(), Box<dyn std::error::Error>>;
const WORKER: &str = "GLEANIT_LEFTOVER_WORKER";

fn within(limit: Duration, mut done: impl FnMut() -> bool) -> bool {
    let end = Instant::now() + limit;
    while !done() {
        if Instant::now() >= end {
            return false;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    true
}

fn pid(home: &Path) -> Result<u32, Box<dyn std::error::Error>> {
    let info: serde_json::Value = serde_json::from_slice(&fs::read(home.join("run/daemon.json"))?)?;
    Ok(u32::try_from(info["pid"].as_u64().ok_or("pid")?)?)
}

/// 正在跑的才算；已经退出、等着被收的不算。
fn running(pid: u32) -> bool {
    fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|stat| {
        !stat
            .rsplit(')')
            .next()
            .unwrap_or_default()
            .starts_with(" Z")
    })
}

#[test]
fn a_killed_test_leaves_no_daemon_and_no_directory() -> TestResult {
    if std::env::var_os(WORKER).is_some() {
        let home = Home::new()?;
        assert!(home.cli(&["up"])?.status.success());
        println!("worker {} {}", pid(&home.0)?, home.0.display());
        std::thread::sleep(Duration::from_secs(60));
        return Ok(());
    }
    let mut worker = Command::new(std::env::current_exe()?)
        .args(["--exact", "--nocapture"])
        .arg("leftovers::a_killed_test_leaves_no_daemon_and_no_directory")
        .env(WORKER, "1")
        .stdout(Stdio::piped())
        .spawn()?;
    let said = BufReader::new(worker.stdout.take().ok_or("stdout")?)
        .lines()
        .map_while(Result::ok)
        .find_map(|line| line.split_once("worker ").map(|(_, rest)| rest.to_owned()));
    worker.kill()?;
    worker.wait()?;
    let said = said.ok_or("worker said nothing")?;
    let (pid, home) = said.split_once(' ').ok_or("worker line")?;
    let pid = pid.parse::<u32>()?;
    let root = PathBuf::from(home).parent().ok_or("root")?.to_owned();
    assert!(
        within(Duration::from_secs(15), || !running(pid) && !root.exists()),
        "残留：后台程序 {}，目录 {}",
        running(pid),
        root.exists()
    );
    Ok(())
}

#[test]
fn a_daemon_whose_home_is_gone_exits_and_leaves_its_successor_alone() -> TestResult {
    let home = Home::new()?;
    assert!(home.cli(&["up"])?.status.success());
    let old = pid(&home.0)?;
    fs::remove_dir_all(&home.0)?;
    // 不等旧的退：在原处马上再起一个。
    assert!(home.cli(&["up"])?.status.success());
    let new = pid(&home.0)?;
    assert_ne!(old, new);
    assert!(
        within(Duration::from_secs(10), || !running(old)),
        "家目录没了，旧的后台程序还在"
    );
    assert!(running(new));
    assert!(
        home.cli(&["status"])?.status.success(),
        "旧的退出时碰坏了新的"
    );
    assert_eq!(pid(&home.0)?, new);
    Ok(())
}
