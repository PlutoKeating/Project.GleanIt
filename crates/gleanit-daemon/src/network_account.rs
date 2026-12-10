//! Account controller: one owned thread, persistent current-thread Runtime/LocalSet.
//! No HTTP future runs under the daemon state lock. Public status is a short snapshot.
mod controller;
pub(crate) use controller::ingress::StoredSource;
pub use controller::ingress::{
    IngressCommand, IngressResultView, SourceInput, SourceTransport, SourceView,
};
pub use controller::node::{NetworkStatus, PeerView};
pub use controller::pairing::{Invitation, PairCommand, PairStatus};
pub mod login;
mod operation;

use gleanit_fabric::ControlPlaneConfig;
use gleanit_types::{AgentId, DeviceId, GleanItError, Result};
use serde::{Deserialize, Serialize};
use std::{
    fmt,
    sync::{Arc, Mutex, mpsc},
    thread,
};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Deployment {
    pub origin: String,
    pub issuer: String,
    pub client_id: String,
    pub bootstrap: String,
    pub qad: String,
    pub qad_port: u16,
    pub ca_der: Option<Vec<u8>>,
}
impl Deployment {
    fn from_profile(profile: &crate::account_session::SessionProfile) -> Self {
        let config = &profile.config;
        Self {
            origin: config.control_origin().into(),
            issuer: config.issuer().into(),
            client_id: config.client_id().into(),
            bootstrap: config.bootstrap_url().into(),
            qad: config.qad_url().into(),
            qad_port: config.qad_port(),
            ca_der: profile.custom_ca_der.clone(),
        }
    }
    fn config(&self) -> Result<ControlPlaneConfig> {
        ControlPlaneConfig::custom(
            &self.origin,
            &self.issuer,
            &self.client_id,
            &self.bootstrap,
            self.qad_port,
        )?
        .with_qad_url(&self.qad)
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
    Pair(PairCommand),
    Ingress(IngressCommand),
    GroupSync {
        room: Option<String>,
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
    #[serde(default)]
    pub ingress: Vec<SourceView>,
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
    Ingress(Vec<SourceView>),
    IngressResult(Option<IngressResultView>),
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
}
impl Controller {
    pub(crate) fn status(&self) -> Result<Status> {
        self.status
            .lock()
            .map(|s| s.clone())
            .map_err(|_| error("status unavailable"))
    }
    pub(crate) fn call(&self, command: Command) -> Result<Reply> {
        if matches!(command, Command::Status) {
            return Ok(Reply::Status(self.status()?));
        }
        if matches!(command, Command::Pair(PairCommand::Status)) {
            return Ok(Reply::Pair(
                self.status()?
                    .pair
                    .unwrap_or_else(|| Box::new(PairStatus::idle())),
            ));
        }
        if let Command::Ingress(IngressCommand::Status { name }) = &command {
            let mut sources = self.status()?.ingress;
            if let Some(name) = name {
                sources.retain(|source| &source.name == name);
            }
            return Ok(Reply::Ingress(sources));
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
