#![forbid(unsafe_code)]
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::todo)]

//! `gleanit-daemon` — 单物理主机独占脊柱守护进程 `gleanitd`、防 DNS 重绑定本地 IPC 与薄客户端协议。

pub mod access;
pub mod account_session;
pub mod approvals;
pub mod daemon;
pub mod fabric;
pub mod host_connect;
pub mod host_connect_codex;
pub mod host_connect_dsh;
pub mod host_connect_opencode;
pub mod host_hook;
pub mod host_mcp;
pub mod host_sessions;
pub mod jellit_pull;
mod leanings;
pub mod local_ipc;
pub mod naming;
pub mod network_account;
pub mod notes_import;
mod open_archive;
mod origin;
pub mod owner_identity;
pub mod pair_adopt;
pub mod peer_key_material;
pub mod product_connections;
pub mod product_desk;
pub mod product_giving;
pub mod product_tokens;
pub mod reflection;
pub mod registry_pins;
mod sayit_memory;
pub mod sayit_pull;
pub mod sea_archive;
pub mod sea_governance;
mod sea_ops;
mod sea_sync;
mod sense;
pub mod standing;
mod transcript;
pub mod web_console;

pub use daemon::{
    DaemonConfig, DaemonHandle, DaemonRuntimeInfo, DaemonStatus, DelegateRunRequest,
    DelegateRunResponse, GleanItDaemon, export_offline_or_via_ipc, resolve_gleanit_home,
    resolve_web_console_dir, restore_offline,
};
pub use fabric::{FabricNodesReport, FabricPeerRow, FabricStatus};
pub use local_ipc::{IpcClient, IpcRequest, IpcResponse, validate_loopback_host_and_origin};

/// 匿名反馈的网页：只带产品、平台、版本这三样，本机程序不发请求。
#[must_use]
pub fn feedback_page_url() -> String {
    format!(
        "https://id.causally.xyz/experience?product=gleanit&platform={}&app={}",
        std::env::consts::OS,
        env!("CARGO_PKG_VERSION")
    )
}
