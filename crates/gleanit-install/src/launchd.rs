//! macOS 登录自启：一个 launchd 用户代理，只管一个数据目录。

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::InstallError;

/// 用户代理的名字，也是属性表的文件名。
pub const LAUNCHD_LABEL: &str = "beer.plutokeating.gleanit";

fn xml(value: &Path) -> Result<String, InstallError> {
    let text = value
        .to_str()
        .filter(|text| !text.chars().any(char::is_control))
        .ok_or_else(|| InstallError::Io(format!("路径不能写进属性表: {}", value.display())))?;
    Ok(text
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;"))
}

fn plist_path(user_home: &Path) -> PathBuf {
    user_home.join(format!("Library/LaunchAgents/{LAUNCHD_LABEL}.plist"))
}

/// 写下用户代理的属性表，返回它的路径。
///
/// # Errors
/// 路径含控制字符或不是 UTF-8、目录或文件写不进去时返回 [`InstallError::Io`]。
pub fn write_macos_user_agent(
    user_home: &Path,
    glit_home: &Path,
    daemon: &Path,
) -> Result<PathBuf, InstallError> {
    let path = plist_path(user_home);
    let io = |e: std::io::Error| InstallError::Io(format!("{}: {e}", path.display()));
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).map_err(io)?;
    }
    let (daemon, home) = (xml(daemon)?, xml(glit_home)?);
    fs::write(
        &path,
        format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key><string>{LAUNCHD_LABEL}</string>
  <key>ProgramArguments</key>
  <array><string>{daemon}</string></array>
  <key>EnvironmentVariables</key>
  <dict><key>GLEANIT_HOME</key><string>{home}</string></dict>
  <key>RunAtLoad</key><true/>
  <key>KeepAlive</key>
  <dict><key>SuccessfulExit</key><false/></dict>
  <key>ThrottleInterval</key><integer>5</integer>
</dict>
</plist>
"#
        ),
    )
    .map_err(io)?;
    Ok(path)
}

/// 写下用户代理并换成新的这一份；旧的先卸下，升级后指向新程序。
///
/// # Errors
/// 写不进去，或 `launchctl` 不接受时返回 [`InstallError::Io`]。
pub fn install_macos_user_agent(
    user_home: &Path,
    glit_home: &Path,
    daemon: &Path,
) -> Result<(), InstallError> {
    let path = write_macos_user_agent(user_home, glit_home, daemon)?;
    let _ = launchctl(&["unload".as_ref(), path.as_os_str()]);
    if launchctl(&["load".as_ref(), path.as_os_str()]) {
        return Ok(());
    }
    Err(InstallError::Io(format!(
        "launchctl 没有接受 {}",
        path.display()
    )))
}

/// 卸下并删除用户代理；本来就没有时也算成功。数据目录与此无关。
///
/// # Errors
/// 属性表删不掉时返回 [`InstallError::Io`]。
pub fn remove_macos_user_agent(user_home: &Path) -> Result<(), InstallError> {
    let path = plist_path(user_home);
    if !path.exists() {
        return Ok(());
    }
    let _ = launchctl(&["unload".as_ref(), path.as_os_str()]);
    fs::remove_file(&path).map_err(|e| InstallError::Io(format!("{}: {e}", path.display())))
}

fn launchctl(args: &[&std::ffi::OsStr]) -> bool {
    Command::new("launchctl")
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}
