//! Account controller: one owned thread, persistent current-thread Runtime/LocalSet.
//! No HTTP future runs under the daemon state lock. Public status is a short snapshot.
mod controller;
pub use controller::node::{NetworkStatus, PeerView};
pub use controller::pairing::{Invitation, PairCommand, PairStatus};
pub mod login;
mod operation;

use gleanit_fabric::ControlPlaneConfig;
use gleanit_types::{AgentId, DeviceId, GleanItError, Result};
use serde::{Deserialize, Serialize};
use std::{
    fmt,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
        mpsc,
    },
    thread,
};

/// 这台设备以前登录并登记过，所以现在没登录是失效了，要重新登录。
pub fn signed_in_before(home: &std::path::Path) -> bool {
    home.join("fabric/enrollment.json").exists() || home.join("fabric/roster.json").exists()
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Deployment {
    pub origin: String,
    pub issuer: String,
    pub client_id: String,
    pub stun_servers: Vec<String>,
    pub ca_der: Option<Vec<u8>>,
}
impl Deployment {
    fn from_profile(profile: &crate::account_session::SessionProfile) -> Self {
        let config = &profile.config;
        Self {
            origin: config.control_origin().into(),
            issuer: config.issuer().into(),
            client_id: config.client_id().into(),
            stun_servers: config.stun_servers().to_vec(),
            ca_der: profile.custom_ca_der.clone(),
        }
    }
    fn config(&self) -> Result<ControlPlaneConfig> {
        ControlPlaneConfig::custom(
            &self.origin,
            &self.issuer,
            &self.client_id,
            &self.stun_servers,
        )
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum Command {
    Status,
    Begin {
        deployment: Option<Deployment>,
        port: u16,
    },
    Finish {
        operation: String,
        callback: String,
    },
    Cancel {
        operation: Option<String>,
    },
    Register {
        passphrase: Option<String>,
    },
    Refresh,
    /// 后台自己的节拍：到时候才问云端。本机接口上收不到。
    #[serde(skip)]
    Tick,
    Pair(PairCommand),
    /// 只由后台程序自己发起，本机接口上收不到。
    #[serde(skip)]
    Standing(StandingCall),
}
#[derive(Clone)]
pub enum StandingCall {
    /// 取公布的评分。不带账号。
    Fetch,
    /// 领票。带账号。
    Ticket { agent: String, blinded: String },
    /// 投票。不带账号。
    Rate(gleanit_fabric::metadata::Rating),
}
#[derive(Clone)]
pub enum StandingReply {
    Published(Box<gleanit_fabric::metadata::Published>),
    Stamped(gleanit_fabric::metadata::Stamped),
    Counted,
    /// 没做成。`again` 为假时，再试也是一样的回答。
    Refused {
        why: String,
        again: bool,
    },
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Status {
    pub state: String,
    pub configured: bool,
    pub origin: Option<String>,
    pub agent_id: AgentId,
    pub device_id: DeviceId,
    pub roster_height: Option<u64>,
    pub membership: Option<String>,
    pub error: Option<String>,
    #[serde(default)]
    pub network: Option<Box<NetworkStatus>>,
    #[serde(default)]
    pub pair: Option<Box<PairStatus>>,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(tag = "kind", content = "data", rename_all = "snake_case")]
pub enum Reply {
    Status(Status),
    Authorization {
        operation: String,
        url: String,
        callback_path: String,
    },
    /// The callback does not belong to the current attempt (replayed or foreign
    /// state); it was ignored and the attempt is unchanged.
    Stale,
    Cancelled,
    Pair(Box<PairStatus>),
    #[serde(skip)]
    Standing(StandingReply),
}
macro_rules! redacted {
    ($($t:ty),+) => {$(impl fmt::Debug for $t {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result { f.write_str("account [REDACTED]") }
    })+};
}
redacted!(Command, Reply);
pub(crate) fn error(detail: &str) -> GleanItError {
    GleanItError::PermissionDenied {
        detail: format!("account {detail}"),
    }
}
/// Fixed labels and elapsed time only: no identity, address, credential or data.
pub(crate) fn shutdown_elapsed(stage: &'static str, started: std::time::Instant) {
    eprintln!(
        "[shutdown] stage={stage} elapsed_us={}",
        started.elapsed().as_micros()
    );
}

struct Request {
    command: Command,
    response: mpsc::SyncSender<Result<Reply>>,
}
#[derive(Clone)]
pub(crate) struct Controller {
    tx: tokio::sync::mpsc::Sender<Request>,
    cancel: tokio::sync::mpsc::Sender<Request>,
    status: Arc<Mutex<Status>>,
    opened: Arc<Opened>,
}
/// 界面隔了一阵又来问状态，就是用户打开了它。
#[derive(Default)]
struct Opened {
    asked_ms: AtomicU64,
    notify: tokio::sync::Notify,
}
/// 开着的界面每隔几秒问一次；断了这么久再来问，算重新打开。
const REOPENED_MS: u64 = 60_000;
impl Controller {
    pub(crate) fn status(&self) -> Result<Status> {
        self.status
            .lock()
            .map(|s| s.clone())
            .map_err(|_| error("status unavailable"))
    }
    /// 用户正看着界面。隔了一阵才又来看，就立刻去问一次云端。
    pub(crate) fn looked_at(&self) {
        let now = crate::daemon::now_unix_ms();
        let last = self.opened.asked_ms.swap(now, Ordering::Relaxed);
        if now.saturating_sub(last) > REOPENED_MS {
            self.opened.notify.notify_one();
        }
    }
    pub(crate) fn call(&self, command: Command) -> Result<Reply> {
        if matches!(command, Command::Status) {
            self.looked_at();
            return Ok(Reply::Status(self.status()?));
        }
        if matches!(command, Command::Pair(PairCommand::Status)) {
            return Ok(Reply::Pair(
                self.status()?
                    .pair
                    .unwrap_or_else(|| Box::new(PairStatus::idle())),
            ));
        }
        let (response, rx) = mpsc::sync_channel(1);
        let sender = if matches!(command, Command::Cancel { .. }) {
            &self.cancel
        } else {
            &self.tx
        };
        sender
            .try_send(Request { command, response })
            .map_err(|_| error("busy or stopped"))?;
        rx.recv().map_err(|_| error("stopped"))?
    }
}
pub(crate) struct Runtime {
    stop: Option<tokio::sync::oneshot::Sender<()>>,
    thread: Option<thread::JoinHandle<()>>,
}
impl Runtime {
    pub(crate) fn stop(&mut self) -> Result<()> {
        let started = std::time::Instant::now();
        let running = self.thread.is_some();
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        let joined = self
            .thread
            .take()
            .map(|thread| thread.join())
            .transpose()
            .map_err(|_| error("account runtime thread panicked"));
        if running {
            shutdown_elapsed("account_runtime_join", started);
        }
        joined.map(|_| ())
    }
}
impl Drop for Runtime {
    fn drop(&mut self) {
        if let Err(error) = self.stop() {
            eprintln!("gleanitd account shutdown: {error}");
        }
    }
}

pub(crate) use controller::start;
