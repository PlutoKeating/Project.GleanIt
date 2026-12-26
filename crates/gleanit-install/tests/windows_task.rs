#![forbid(unsafe_code)]
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

//! 真实的 Windows 登录自启用例：登记、查询、删除一条临时的。
//! 默认忽略；CI 的 `windows-rust` 任务以 `cargo test -p gleanit-install -- --ignored windows_task` 运行。

use std::path::Path;
use std::process::Command;

use gleanit_install::{register_logon_task, remove_logon_task};

const RUN_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";

#[test]
#[ignore = "会写当前用户的注册表；在 Windows 或 wine 里以 --ignored windows_task 运行"]
fn windows_task_register_query_remove() {
    if !cfg!(windows) {
        // 非 Windows 上没有注册表；这里只确认非 Windows 的桩返回 Unsupported。
        assert_eq!(
            register_logon_task("GleanItInstallProbe", Path::new("/bin/true"), &[]),
            Err(gleanit_install::InstallError::Unsupported)
        );
        return;
    }

    let name = format!("GleanItInstallTest-{}", std::process::id());
    let comspec =
        std::env::var("COMSPEC").unwrap_or_else(|_| r"C:\Windows\System32\cmd.exe".to_owned());
    let exe = Path::new(&comspec);

    register_logon_task(&name, exe, &["/c", "exit", "0"]).expect("登记自启");

    let query = Command::new("reg")
        .args(["query", RUN_KEY, "/v", &name])
        .output()
        .expect("运行 reg query");
    assert!(query.status.success(), "登记后应能查到");

    remove_logon_task(&name).expect("删除自启");

    let after = Command::new("reg")
        .args(["query", RUN_KEY, "/v", &name])
        .output()
        .expect("运行 reg query");
    assert!(!after.status.success(), "删除后不应再查到");

    // 删除不存在的一条必须是幂等的（卸载可以重复执行）。
    remove_logon_task(&name).expect("重复删除应当成功");
}
