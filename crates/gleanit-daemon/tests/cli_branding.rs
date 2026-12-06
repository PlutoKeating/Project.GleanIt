#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

//! 公开命令行、后台入口与环境变量统一采用新命名。

use std::process::Command;

fn stdout_of(bin: &str, args: &[&str]) -> String {
    let output = Command::new(bin).args(args).output().expect("运行命令行");
    assert!(output.status.success(), "{} {:?} 退出失败", bin, args);
    String::from_utf8_lossy(&output.stdout).into_owned()
}

#[test]
fn glit_version_banner_uses_gleanit() {
    let banner = stdout_of(env!("CARGO_BIN_EXE_glit"), &["--version"]);
    assert!(banner.contains("glit (GleanIt CLI)"), "{banner}");
    assert!(!banner.contains("Quetzalcoatl"), "{banner}");
    assert!(!banner.starts_with("qz "), "{banner}");
}

#[test]
fn gleanitd_help_names_gleanit_home_and_keeps_the_env_var() {
    let help = stdout_of(env!("CARGO_BIN_EXE_gleanitd"), &["--help"]);
    assert!(help.contains("GleanIt home directory"), "{help}");
    assert!(help.contains("GLEANIT_HOME"), "{help}");
    assert!(!help.contains("Quetzalcoatl home directory"), "{help}");
    assert!(!help.contains("QUETZALCOATL_HOME"), "{help}");
}

#[test]
fn host_connect_copy_uses_gleanit_when_detaching_and_trusting_hooks() {
    let source = include_str!("../src/bin/glit.rs");
    for required in [
        "不再有 GleanIt 的任何东西",
        "profile 里不再有 GleanIt",
        "信任 GleanIt 的钩子",
    ] {
        assert!(source.contains(required), "缺少 `{required}`");
    }
    assert!(!source.contains("不再有 Quetzalcoatl"));
    assert!(!source.contains("信任 Quetzalcoatl"));
}
