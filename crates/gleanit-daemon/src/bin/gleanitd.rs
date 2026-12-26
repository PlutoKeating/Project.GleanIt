#![forbid(unsafe_code)]
// 登录任务拉起它时不弹出终端窗口；输出仍写进交给它的句柄。
#![cfg_attr(windows, windows_subsystem = "windows")]
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::todo)]

//! `gleanitd` — GleanIt 本机后台独占脊柱守护进程可执行入口。

use std::net::SocketAddr;
use std::path::PathBuf;
use std::process::ExitCode;

use gleanit_daemon::{DaemonConfig, GleanItDaemon, resolve_gleanit_home};
use gleanit_types::{GleanItError, Result};

const VERSION_BANNER: &str = concat!("gleanitd ", env!("CARGO_PKG_VERSION"));

const HELP_TEXT: &str = "\
Usage:
  gleanitd [OPTIONS]

Options:
  --home <dir>                GleanIt home directory (or GLEANIT_HOME)
  --ipc-addr <ip:port>        Loopback IPC bind address (default 127.0.0.1:0)
  --gateway-addr <ip:port>    Loopback LLM gateway bind address (default 127.0.0.1:0)
  --upstream-url <url>        Override upstream LLM base URL
  --worker-bin <path>         Override Worker Coding Agent binary path
  --web-dir <dir>             Serve the same-origin web console from this directory
  -V, --version               Print version
  -h, --help                  Print help
";

enum DaemonCli {
    Help,
    Version,
    Run(Box<DaemonConfig>),
}

fn parse_args(args: Vec<String>) -> Result<DaemonCli> {
    let mut home: Option<PathBuf> = None;
    let mut ipc_addr: Option<SocketAddr> = None;
    let mut gateway_addr: Option<SocketAddr> = None;
    let mut upstream_url: Option<String> = None;
    let mut worker_bin: Option<PathBuf> = None;
    let mut web_dir: Option<PathBuf> = None;

    let mut i = 0usize;
    while i < args.len() {
        match args[i].as_str() {
            "-h" | "--help" => return Ok(DaemonCli::Help),
            "-V" | "--version" => return Ok(DaemonCli::Version),
            "--home" => {
                i += 1;
                let v = args.get(i).ok_or_else(|| GleanItError::StorageError {
                    detail: String::from("--home 缺少目录参数"),
                })?;
                home = Some(PathBuf::from(v));
            }
            "--ipc-addr" => {
                i += 1;
                let v = args.get(i).ok_or_else(|| GleanItError::StorageError {
                    detail: String::from("--ipc-addr 缺少地址参数"),
                })?;
                ipc_addr =
                    Some(
                        v.parse::<SocketAddr>()
                            .map_err(|e| GleanItError::StorageError {
                                detail: format!("非法 --ipc-addr: {e}"),
                            })?,
                    );
            }
            "--gateway-addr" => {
                i += 1;
                let v = args.get(i).ok_or_else(|| GleanItError::StorageError {
                    detail: String::from("--gateway-addr 缺少地址参数"),
                })?;
                gateway_addr =
                    Some(
                        v.parse::<SocketAddr>()
                            .map_err(|e| GleanItError::StorageError {
                                detail: format!("非法 --gateway-addr: {e}"),
                            })?,
                    );
            }
            "--upstream-url" => {
                i += 1;
                let v = args.get(i).ok_or_else(|| GleanItError::StorageError {
                    detail: String::from("--upstream-url 缺少 URL 参数"),
                })?;
                upstream_url = Some(v.clone());
            }
            "--worker-bin" => {
                i += 1;
                let v = args.get(i).ok_or_else(|| GleanItError::StorageError {
                    detail: String::from("--worker-bin 缺少路径参数"),
                })?;
                worker_bin = Some(PathBuf::from(v));
            }
            "--web-dir" => {
                i += 1;
                let v = args.get(i).ok_or_else(|| GleanItError::StorageError {
                    detail: String::from("--web-dir 缺少目录参数"),
                })?;
                web_dir = Some(PathBuf::from(v));
            }
            other => {
                return Err(GleanItError::StorageError {
                    detail: format!("未知选项: {other}"),
                });
            }
        }
        i += 1;
    }

    let glit_home = resolve_gleanit_home(home);
    let mut cfg = DaemonConfig::new(glit_home);
    cfg.desktop_notifications = std::env::var("GLEANIT_NOTIFY").map_or(true, |v| v != "0");
    // 只在本机联调用的构建里有：登录与两款产品都换成这个回环地址。
    #[cfg(feature = "product-test-support")]
    if let Ok(origin) = std::env::var("GLEANIT_PRODUCT_TEST_ORIGIN") {
        cfg.product_test_origin =
            Some(
                origin
                    .parse::<SocketAddr>()
                    .map_err(|e| GleanItError::StorageError {
                        detail: format!("非法 GLEANIT_PRODUCT_TEST_ORIGIN: {e}"),
                    })?,
            );
    }
    if let Some(ia) = ipc_addr {
        cfg.ipc_bind_addr = ia;
    }
    if let Some(ga) = gateway_addr {
        cfg.gateway_bind_addr = ga;
    }
    if let Some(u) = upstream_url {
        cfg.upstream_endpoints.anthropic_base_url = u.clone();
        cfg.upstream_endpoints.openai_base_url = u.clone();
        cfg.upstream_endpoints.codex_chatgpt_base_url = u.clone();
        cfg.upstream_endpoints.gemini_base_url = u;
    }
    if let Some(wb) = worker_bin {
        cfg.worker_binary_override = Some(wb);
    }
    if let Some(dir) = web_dir {
        cfg.web_dir = Some(dir);
    }
    Ok(DaemonCli::Run(Box::new(cfg)))
}

fn main() -> ExitCode {
    let raw_args: Vec<String> = std::env::args().skip(1).collect();
    match parse_args(raw_args) {
        Ok(DaemonCli::Help) => {
            print!("{HELP_TEXT}");
            ExitCode::SUCCESS
        }
        Ok(DaemonCli::Version) => {
            println!("{VERSION_BANNER}");
            ExitCode::SUCCESS
        }
        Ok(DaemonCli::Run(cfg)) => match GleanItDaemon::start(*cfg) {
            Ok(mut handle) => match handle.wait_until_stopped() {
                Ok(()) => ExitCode::SUCCESS,
                Err(error) => {
                    eprintln!("gleanitd shutdown error [{}]: {error}", error.code());
                    ExitCode::from(1)
                }
            },
            Err(err) => {
                eprintln!("gleanitd error [{}]: {err}", err.code());
                ExitCode::from(1)
            }
        },
        Err(err) => {
            eprintln!("gleanitd cli error [{}]: {err}", err.code());
            ExitCode::from(2)
        }
    }
}
