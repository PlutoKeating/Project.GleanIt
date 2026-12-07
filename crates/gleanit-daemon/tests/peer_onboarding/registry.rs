use super::*;
use gleanit_fabric::{
    ControlPlaneConfig,
    registry_witness::{RegistryPinStore, RegistryWitness},
};
use gleanit_types::Result as GResult;
use std::{
    io::{Read, Write},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::Duration,
};

struct Pins {
    root: [u8; 32],
    checkpoint: Mutex<Checkpoint>,
}
impl RegistryPinStore for Pins {
    fn load(&self, _: &[u8; 32], _: AgentId) -> GResult<([u8; 32], Checkpoint)> {
        Ok((
            self.root,
            self.checkpoint
                .lock()
                .map_err(|_| gleanit_types::GleanItError::StorageError {
                    detail: "pin lock".into(),
                })?
                .clone(),
        ))
    }
    fn advance(
        &self,
        _: &[u8; 32],
        _: AgentId,
        root: &[u8; 32],
        old: &Checkpoint,
        new: &Checkpoint,
    ) -> GResult<()> {
        let mut cp =
            self.checkpoint
                .lock()
                .map_err(|_| gleanit_types::GleanItError::StorageError {
                    detail: "pin lock".into(),
                })?;
        if root != &self.root || &*cp != old {
            return Err(gleanit_types::GleanItError::IntegrityViolation {
                detail: "pin CAS".into(),
            });
        }
        *cp = new.clone();
        Ok(())
    }
}
pub(super) struct Registry {
    pub config: ControlPlaneConfig,
    pub ca: Vec<u8>,
    pub body: Arc<Mutex<serde_json::Value>>,
    pub default_agent: Arc<Mutex<Option<serde_json::Value>>>,
    pub requests: Arc<Mutex<Vec<String>>>,
    stop: Arc<AtomicBool>,
    worker: Option<thread::JoinHandle<()>>,
}
impl Registry {
    pub fn new() -> Result<Self, Box<dyn Error>> {
        let cert = rcgen::generate_simple_self_signed(vec!["localhost".into()])?;
        let ca = cert.cert.der().to_vec();
        let tls = Arc::new(
            rustls::ServerConfig::builder_with_provider(Arc::new(
                rustls::crypto::ring::default_provider(),
            ))
            .with_safe_default_protocol_versions()?
            .with_no_client_auth()
            .with_single_cert(
                vec![cert.cert.der().clone()],
                rustls::pki_types::PrivateKeyDer::Pkcs8(cert.signing_key.serialize_der().into()),
            )?,
        );
        let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
        listener.set_nonblocking(true)?;
        let origin = format!("https://localhost:{}", listener.local_addr()?.port());
        let config =
            ControlPlaneConfig::custom(&origin, &format!("{origin}/"), "synthetic", &origin, 7842)?;
        let stop = Arc::new(AtomicBool::new(false));
        let body = Arc::new(Mutex::new(serde_json::json!({})));
        let default_agent = Arc::new(Mutex::new(None));
        let requests = Arc::new(Mutex::new(Vec::new()));
        let default_reply = default_agent.clone();
        let observed = requests.clone();
        let quitting = stop.clone();
        let reply = body.clone();
        let worker = thread::spawn(move || {
            while !quitting.load(Ordering::SeqCst) {
                let (socket, _) = match listener.accept() {
                    Ok(s) => s,
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(5));
                        continue;
                    }
                    Err(_) => break,
                };
                let handle = || -> Result<(), Box<dyn Error>> {
                    socket.set_read_timeout(Some(Duration::from_secs(3)))?;
                    let mut stream = rustls::StreamOwned::new(
                        rustls::ServerConnection::new(tls.clone())?,
                        socket,
                    );
                    let mut header = Vec::new();
                    let mut buf = [0; 4096];
                    while !header.windows(4).any(|w| w == b"\r\n\r\n") {
                        let n = stream.read(&mut buf)?;
                        if n == 0 {
                            return Err("closed".into());
                        }
                        header.extend_from_slice(&buf[..n]);
                    }
                    let end = header
                        .windows(4)
                        .position(|w| w == b"\r\n\r\n")
                        .ok_or("header")?
                        + 4;
                    let head = String::from_utf8(header[..end].to_vec())?;
                    let length = head
                        .lines()
                        .find_map(|line| {
                            line.to_ascii_lowercase()
                                .strip_prefix("content-length: ")
                                .and_then(|n| n.parse::<usize>().ok())
                        })
                        .unwrap_or(0);
                    while header.len() < end + length {
                        let n = stream.read(&mut buf)?;
                        if n == 0 {
                            return Err("closed body".into());
                        }
                        header.extend_from_slice(&buf[..n]);
                    }
                    let path = head.split_whitespace().nth(1).ok_or("path")?;
                    observed
                        .lock()
                        .map_err(|_| "requests lock")?
                        .push(path.to_string());
                    let data = match path {
                        "/api/agents/default" => default_reply.lock().map_err(|_| "default lock")?.clone().unwrap_or_else(|| serde_json::json!({"state":"absent"})),
                        "/.well-known/openid-configuration" => serde_json::json!({"issuer":format!("{origin}/"), "authorization_endpoint":format!("{origin}/authorize"), "token_endpoint":format!("{origin}/token"), "userinfo_endpoint":format!("{origin}/userinfo")}),
                        "/token" => serde_json::json!({"access_token":"synthetic-peer-access", "refresh_token":"synthetic-peer-refresh", "token_type":"Bearer", "scope":"openid gleanit.devices.read gleanit.devices.write offline_access", "expires_in":3600}),
                        "/userinfo" => serde_json::json!({"sub":"synthetic-peer-owner"}),
                        _ => reply.lock().map_err(|_| "body lock")?.clone(),
                    }.to_string();
                    write!(
                        stream,
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{data}",
                        data.len()
                    )?;
                    stream.flush()?;
                    Ok(())
                };
                if let Err(error) = handle() {
                    eprintln!("synthetic registry: {error}");
                }
            }
        });
        Ok(Self {
            config,
            ca,
            body,
            default_agent,
            requests,
            stop,
            worker: Some(worker),
        })
    }
    pub async fn login(
        &self,
        home: &std::path::Path,
        agent: AgentId,
        device: &DeviceIdentity,
    ) -> Result<gleanit_daemon::account_session::AccountSession, Box<dyn Error>> {
        let session = gleanit_daemon::account_session::AccountSession::open(
            home,
            agent,
            device.clone(),
            self.config.clone(),
            1,
            Some(self.ca.clone()),
        )?;
        let (url, attempt) = session.begin(49123).await?;
        let state = url
            .split_once('?')
            .ok_or("query")?
            .1
            .split('&')
            .find_map(|q| q.strip_prefix("state="))
            .ok_or("state")?;
        let callback = format!(
            "http://127.0.0.1:49123{}?code=synthetic&state={state}",
            gleanit_fabric::account::issuer_callback_path(&self.config)
        );
        session.finish(attempt, &callback).await?;
        Ok(session)
    }
    pub fn witness(
        &self,
        agent: AgentId,
        root: [u8; 32],
        device: &DeviceIdentity,
    ) -> GResult<RegistryWitness> {
        RegistryWitness::with_ca(
            &self.config,
            [2; 32],
            agent,
            device.clone(),
            root,
            1,
            "synthetic".into(),
            Arc::new(Pins {
                root,
                checkpoint: Mutex::new(Checkpoint::default()),
            }),
            Some(&self.ca),
        )
    }
}
impl Drop for Registry {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}
