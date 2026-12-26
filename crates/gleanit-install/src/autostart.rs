//! Windows 登录自启。
//!
//! 写在当前用户的 `Run` 键里：不需要管理员，登录后以这个用户的身份启动。计划任务的登录触发
//! 要管理员才能创建，Windows 服务运行在 Session 0、不对应当前用户的 `%LOCALAPPDATA%`，所以都不用。
//! 非 Windows 平台返回 [`InstallError::Unsupported`]。

use std::path::Path;

use crate::InstallError;

#[cfg(windows)]
const RUN_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";

/// 登记登录时启动的程序；同名的已存在时覆盖。
///
/// # Errors
/// 非 Windows 返回 [`InstallError::Unsupported`]；路径不能写成一条命令，或 `reg` 不接受时返回
/// [`InstallError::Io`]。
pub fn register_logon_task(name: &str, exe: &Path, args: &[&str]) -> Result<(), InstallError> {
    #[cfg(windows)]
    {
        let command = run_command(exe, args)?;
        let output = reg(&[
            "add", RUN_KEY, "/v", name, "/t", "REG_SZ", "/d", &command, "/f",
        ])?;
        if output.status.success() {
            return Ok(());
        }
        Err(InstallError::Io(format!(
            "reg add 返回 {}：{}",
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        )))
    }
    #[cfg(not(windows))]
    {
        let _ = (name, exe, args);
        Err(InstallError::Unsupported)
    }
}

/// 删除登录自启；本就不存在时视为成功，卸载可以重复执行。
///
/// # Errors
/// 非 Windows 返回 [`InstallError::Unsupported`]；还在却删不掉时返回 [`InstallError::Io`]。
pub fn remove_logon_task(name: &str) -> Result<(), InstallError> {
    #[cfg(windows)]
    {
        if !reg(&["query", RUN_KEY, "/v", name])?.status.success() {
            return Ok(());
        }
        let output = reg(&["delete", RUN_KEY, "/v", name, "/f"])?;
        if output.status.success() {
            return Ok(());
        }
        Err(InstallError::Io(format!(
            "reg delete 返回 {}：{}",
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        )))
    }
    #[cfg(not(windows))]
    {
        let _ = name;
        Err(InstallError::Unsupported)
    }
}

#[cfg(windows)]
fn reg(args: &[&str]) -> Result<std::process::Output, InstallError> {
    std::process::Command::new("reg")
        .args(args)
        .output()
        .map_err(|e| InstallError::Io(format!("无法运行 reg: {e}")))
}

/// 可执行文件与参数拼成一条命令行，每一段都加引号，含空格的路径不会被拆开。
#[cfg(windows)]
fn run_command(exe: &Path, args: &[&str]) -> Result<String, InstallError> {
    let exe = exe
        .to_str()
        .ok_or_else(|| InstallError::Io("程序路径不是合法 UTF-8".to_owned()))?;
    std::iter::once(exe)
        .chain(args.iter().copied())
        .map(|part| {
            if part.is_empty() || part.contains('"') || part.chars().any(char::is_control) {
                return Err(InstallError::Io(format!("自启命令含非法字符: {part}")));
            }
            let tail = if part.ends_with('\\') { "\\" } else { "" };
            Ok(format!("\"{part}{tail}\""))
        })
        .collect::<Result<Vec<_>, _>>()
        .map(|parts| parts.join(" "))
}
