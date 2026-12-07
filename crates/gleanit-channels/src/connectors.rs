//! Runtime-owned source I/O. No Inbox, lease, filesystem, host task or implicit reconnect.
//! `AuthorizedAck` is a trusted caller input obtained from Inbox after an authenticated
//! metadata receipt; this layer checks binding/run/physical connection, not cloud authority.
mod dingtalk;
mod feishu;
mod telegram;
mod transport;
mod websocket;

use crate::inbox::{AckTarget, AuthorizedAck, Batch, Binding, ClosedWebSocket, Run};
use std::{fmt, time::Duration};
use tokio::{
    sync::{mpsc, oneshot, watch},
    task::JoinHandle,
};
pub use transport::TransportConfig;

pub type Result<T> = std::result::Result<T, Error>;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Configuration,
    Transport,
    Rejected(u16),
    Identity,
    WebhookConflict,
    PollConflict,
    Protocol,
    Limit,
    Authorization,
    Closed,
}
impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "source connector: {self:?}")
    }
}
impl std::error::Error for Error {}

/// Credentials are never serialized or exposed via Debug. Ingress identities are explicit,
/// independent of the legacy outbound driver identity.
pub struct Source {
    kind: Kind,
    identity: String,
    secret: String,
    bot_id: u64,
}
#[derive(Clone, Copy)]
enum Kind {
    Telegram,
    Feishu,
    DingTalk,
}
impl Source {
    pub fn telegram(token: impl Into<String>, expected_bot_id: u64) -> Self {
        Self {
            kind: Kind::Telegram,
            identity: String::new(),
            secret: token.into(),
            bot_id: expected_bot_id,
        }
    }
    pub fn feishu(app_id: impl Into<String>, app_secret: impl Into<String>) -> Self {
        Self {
            kind: Kind::Feishu,
            identity: app_id.into(),
            secret: app_secret.into(),
            bot_id: 0,
        }
    }
    pub fn dingtalk(client_id: impl Into<String>, client_secret: impl Into<String>) -> Self {
        Self {
            kind: Kind::DingTalk,
            identity: client_id.into(),
            secret: client_secret.into(),
            bot_id: 0,
        }
    }
    pub fn official_transport(&self) -> Result<TransportConfig> {
        match self.kind {
            Kind::Telegram => TransportConfig::new("https://api.telegram.org", &[], vec![]),
            Kind::Feishu => TransportConfig::new(
                "https://open.feishu.cn",
                &["wss://msg-frontier.feishu.cn"],
                vec![],
            ),
            Kind::DingTalk => TransportConfig::new(
                "https://api.dingtalk.com",
                &["wss://wss-open-connection.dingtalk.com"],
                vec![],
            ),
        }
    }
}
impl fmt::Debug for Source {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Source([redacted])")
    }
}

struct Command {
    ack: AuthorizedAck,
    reply: oneshot::Sender<Result<()>>,
}
pub struct Session {
    commands: mpsc::Sender<Command>,
    events: mpsc::Receiver<Result<Batch>>,
    cancel: watch::Sender<bool>,
    worker: Option<JoinHandle<CloseReport>>,
}
impl fmt::Debug for Session {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Session([redacted])")
    }
}
#[derive(Debug)]
pub struct CloseReport {
    /// Only produced after the actual socket has been dropped and its I/O task joined.
    pub closed_websocket: Option<ClosedWebSocket>,
    pub outcome: Result<()>,
}
impl Session {
    /// Must run inside an existing Tokio runtime. One session owns at most one physical WS.
    /// Reconnect requires a new session and renewed caller eligibility; IDs never carry over.
    pub fn start(
        source: Source,
        config: TransportConfig,
        binding: Binding,
        run: Run,
    ) -> Result<Self> {
        if source.secret.is_empty()
            || source.secret.len() > 4096
            || run.run_id == 0
            || (matches!(source.kind, Kind::Telegram)
                && (source.bot_id == 0
                    || !source
                        .secret
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"_:-".contains(&b))))
            || (!matches!(source.kind, Kind::Telegram) && source.identity.is_empty())
        {
            return Err(Error::Configuration);
        }
        let runtime = tokio::runtime::Handle::try_current().map_err(|_| Error::Configuration)?;
        let transport = transport::Transport::new(config)?;
        let (commands, rx) = mpsc::channel(8);
        let (tx, events) = mpsc::channel(8);
        let (cancel, mut stop) = watch::channel(false);
        let worker = runtime.spawn(async move {
            let mut context = Context {
                binding,
                run,
                commands: rx,
                events: tx,
                closed: None,
            };
            // Dropping the entire I/O future cancels requests, partial reads and blocked writes.
            // All sockets are owned by that future; there are no detached transport tasks here.
            let outcome = tokio::select! { biased;
                _=stop.changed()=>Ok(()),
                result=async {
                    match source.kind {
                        Kind::Telegram=>telegram::run(&source,&transport,&mut context).await,
                        _=>websocket::run(&source,&transport,&mut context).await,
                    }
                }=>result,
            };
            if let Err(error) = outcome {
                let _ = context.events.try_send(Err(error));
            }
            CloseReport {
                closed_websocket: context.closed,
                outcome,
            }
        });
        Ok(Self {
            commands,
            events,
            cancel,
            worker: Some(worker),
        })
    }
    pub async fn next_batch(&mut self) -> Result<Option<Batch>> {
        self.events.recv().await.transpose()
    }
    pub async fn acknowledge(&self, ack: AuthorizedAck) -> Result<()> {
        let (reply, rx) = oneshot::channel();
        self.commands
            .send(Command { ack, reply })
            .await
            .map_err(|_| Error::Closed)?;
        rx.await.map_err(|_| Error::Closed)?
    }
    /// Nonblocking cancellation request; call close to join and obtain closure facts.
    pub fn cancel(&self) {
        let _ = self.cancel.send(true);
    }
    pub async fn close(mut self) -> Result<CloseReport> {
        self.cancel();
        self.worker
            .take()
            .ok_or(Error::Closed)?
            .await
            .map_err(|_| Error::Transport)
    }
}
impl Drop for Session {
    fn drop(&mut self) {
        self.cancel();
    }
}
struct Context {
    binding: Binding,
    run: Run,
    commands: mpsc::Receiver<Command>,
    events: mpsc::Sender<Result<Batch>>,
    closed: Option<ClosedWebSocket>,
}
impl Context {
    fn authorized(&self, ack: &AuthorizedAck) -> Result<()> {
        if ack.binding != self.binding
            || ack.id.run_id != self.run.run_id
            || ack.checkpoint.run_id != ack.id.run_id
            || ack.checkpoint.seq != ack.id.seq
            || ack.id.seq == 0
        {
            Err(Error::Authorization)
        } else {
            Ok(())
        }
    }
    async fn emit(&self, batch: Batch) -> Result<()> {
        self.events.send(Ok(batch)).await.map_err(|_| Error::Closed)
    }
}
const MAX_BODY: usize = 256 * 1024;
const MAX_WIRE: usize = 1024 * 1024;
const IO_TIMEOUT: Duration = Duration::from_secs(45);

fn string<'a>(value: &'a serde_json::Value, path: &[&str]) -> Result<&'a str> {
    let mut v = value;
    for key in path {
        v = v.get(*key).ok_or(Error::Protocol)?;
    }
    v.as_str().ok_or(Error::Protocol)
}
fn identifier(s: &str) -> Result<String> {
    if s.is_empty() || s.len() > 512 {
        Err(Error::Protocol)
    } else {
        Ok(s.into())
    }
}
fn json(bytes: &[u8]) -> Result<serde_json::Value> {
    serde_json::from_slice(bytes).map_err(|_| Error::Protocol)
}
fn body(value: &serde_json::Value) -> Result<Vec<u8>> {
    let bytes = serde_json::to_vec(value).map_err(|_| Error::Protocol)?;
    if bytes.len() > MAX_BODY {
        Err(Error::Limit)
    } else {
        Ok(bytes)
    }
}
