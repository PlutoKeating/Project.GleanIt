use gleanit_channels::{connectors::*, inbox::*};
use rcgen::{BasicConstraints, CertificateParams, IsCa, KeyPair};
use serde_json::Value;
use std::{sync::Arc, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
    sync::{Mutex, mpsc},
    task::JoinHandle,
};
pub type TestResult<T = ()> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

pub fn binding() -> Binding {
    Binding {
        authority: "11".repeat(32),
        owner: "22".repeat(32),
        agent_id: "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa".into(),
        source_id: "33".repeat(32),
    }
}
pub fn run() -> Run {
    Run {
        run_id: 1,
        witness_epoch: 1,
        tip: "44".repeat(32),
    }
}
pub fn authorization(target: AckTarget) -> AuthorizedAck {
    AuthorizedAck {
        binding: binding(),
        id: AckId { run_id: 1, seq: 1 },
        target,
        checkpoint: CheckpointRef {
            run_id: 1,
            seq: 1,
            commitment: "55".repeat(32),
        },
    }
}
pub async fn next_batch(session: &mut Session) -> TestResult<Batch> {
    Ok(
        tokio::time::timeout(Duration::from_secs(3), session.next_batch())
            .await??
            .ok_or("closed")?,
    )
}
pub fn tls(san: &str) -> TestResult<(Vec<u8>, tokio_rustls::TlsAcceptor)> {
    let mut params = CertificateParams::new(vec!["test-ca.invalid".into()])?;
    params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    let key = KeyPair::generate()?;
    let ca = params.self_signed(&key)?;
    let issuer = rcgen::Issuer::from_params(&params, &key);
    let leaf_key = KeyPair::generate()?;
    let leaf = CertificateParams::new(vec![san.into()])?.signed_by(&leaf_key, &issuer)?;
    let config = rustls::ServerConfig::builder_with_provider(Arc::new(
        rustls::crypto::ring::default_provider(),
    ))
    .with_safe_default_protocol_versions()?
    .with_no_client_auth()
    .with_single_cert(
        vec![leaf.der().clone()],
        rustls_pki_types::PrivatePkcs8KeyDer::from(leaf_key.serialize_der()).into(),
    )?;
    Ok((
        ca.der().to_vec(),
        tokio_rustls::TlsAcceptor::from(Arc::new(config)),
    ))
}
pub struct HttpServer {
    pub origin: String,
    pub ca: Vec<u8>,
    replies: mpsc::Sender<(u16, String)>,
    requests: Arc<Mutex<Vec<String>>>,
    worker: JoinHandle<()>,
}

use futures_util::{SinkExt, StreamExt};
use tokio_websockets::{Message, ServerBuilder};
enum WsCommand {
    Frame(Message),
    Raw(Vec<u8>),
}
pub struct WsServer {
    pub origin: String,
    pub ca: Vec<u8>,
    pub request: oneshot::Receiver<String>,
    pub received: mpsc::Receiver<Message>,
    pub disconnected: oneshot::Receiver<()>,
    commands: mpsc::Sender<WsCommand>,
    worker: JoinHandle<()>,
}
use tokio::sync::oneshot;
impl WsServer {
    pub async fn start(san: &str) -> TestResult<Self> {
        let (ca, tls) = tls(san)?;
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let origin = format!("wss://localhost:{}", listener.local_addr()?.port());
        let (commands, mut rx) = mpsc::channel(32);
        let (tx, received) = mpsc::channel(32);
        let (req, request) = oneshot::channel();
        let (done, disconnected) = oneshot::channel();
        let worker = tokio::spawn(async move {
            let Ok((tcp, _)) = listener.accept().await else {
                return;
            };
            let Ok(tls) = tls.accept(tcp).await else {
                return;
            };
            let Ok((request, mut socket)) = ServerBuilder::new().accept(tls).await else {
                return;
            };
            let _ = req.send(request.uri().to_string());
            loop {
                tokio::select! {
                    cmd=rx.recv()=>match cmd {
                        Some(WsCommand::Frame(msg))=>if socket.send(msg).await.is_err() {break},
                        Some(WsCommand::Raw(bytes))=>{
                            if socket.get_mut().write_all(&bytes).await.is_err() {break}
                            let _=socket.get_mut().flush().await;
                        },
                        None=>break,
                    },
                    msg=socket.next()=>match msg {
                        Some(Ok(m))=>{if m.is_close() {break};if tx.send(m).await.is_err(){break}},
                        _=>break,
                    }
                }
            }
            drop(socket);
            let _ = done.send(());
        });
        Ok(Self {
            origin,
            ca,
            request,
            received,
            disconnected,
            commands,
            worker,
        })
    }
    pub async fn send(&self, msg: Message) -> TestResult {
        self.commands
            .send(WsCommand::Frame(msg))
            .await
            .map_err(|_| "server stopped")?;
        Ok(())
    }
    pub async fn raw(&self, bytes: Vec<u8>) -> TestResult {
        self.commands
            .send(WsCommand::Raw(bytes))
            .await
            .map_err(|_| "server stopped")?;
        Ok(())
    }
    pub async fn data(&mut self) -> TestResult<Message> {
        loop {
            let m = tokio::time::timeout(Duration::from_secs(3), self.received.recv())
                .await?
                .ok_or("closed")?;
            if m.is_text() || m.is_binary() {
                return Ok(m);
            }
        }
    }
    pub fn transport(&self, http: &HttpServer) -> TestResult<TransportConfig> {
        Ok(TransportConfig::new(
            &http.origin,
            &[&self.origin],
            vec![http.ca.clone(), self.ca.clone()],
        )?)
    }
    pub async fn close(self) {
        self.worker.abort();
        let _ = self.worker.await;
    }
}
impl HttpServer {
    pub async fn start(san: &str) -> TestResult<Self> {
        let (ca, tls) = tls(san)?;
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let origin = format!("https://localhost:{}", listener.local_addr()?.port());
        let (tx, mut rx) = mpsc::channel::<(u16, String)>(16);
        let requests = Arc::new(Mutex::new(Vec::new()));
        let seen = requests.clone();
        let worker = tokio::spawn(async move {
            while let Ok((tcp, _)) = listener.accept().await {
                let Ok(mut stream) = tls.accept(tcp).await else {
                    continue;
                };
                let mut bytes = Vec::new();
                loop {
                    let Ok(b) = stream.read_u8().await else {
                        return;
                    };
                    bytes.push(b);
                    if bytes.ends_with(b"\r\n\r\n") {
                        break;
                    }
                    if bytes.len() > 16384 {
                        return;
                    }
                }
                let head = String::from_utf8_lossy(&bytes).into_owned();
                let len = head
                    .lines()
                    .find_map(|l| {
                        l.to_ascii_lowercase()
                            .strip_prefix("content-length: ")
                            .and_then(|x| x.parse::<usize>().ok())
                    })
                    .unwrap_or(0);
                let mut body = vec![0; len];
                if stream.read_exact(&mut body).await.is_err() {
                    return;
                }
                bytes.extend(body);
                seen.lock()
                    .await
                    .push(String::from_utf8_lossy(&bytes).into_owned());
                let Some((status, body)) = rx.recv().await else {
                    return;
                };
                let reply = format!(
                    "HTTP/1.1 {status} Test\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\nLocation: https://credential-canary.invalid/\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(reply.as_bytes()).await;
                let _ = stream.shutdown().await;
            }
        });
        Ok(Self {
            origin,
            ca,
            replies: tx,
            requests,
            worker,
        })
    }
    pub fn transport(&self) -> TestResult<TransportConfig> {
        Ok(TransportConfig::new(
            &self.origin,
            &[],
            vec![self.ca.clone()],
        )?)
    }
    pub async fn reply(&self, status: u16, body: Value) {
        let _ = self.replies.send((status, body.to_string())).await;
    }
    pub async fn requests(&self) -> Vec<String> {
        self.requests.lock().await.clone()
    }
    pub async fn close(self) {
        self.worker.abort();
        let _ = self.worker.await;
    }
}
