//! Synthetic HTTPS fixtures only. No test-only seam in production clients.
#![allow(dead_code)]
use gleanit_crypto::{DeviceIdentity, hex_encode};
use gleanit_fabric::{
    ControlPlaneConfig,
    account::AccountMetadata,
    metadata::{AccountAccess, MetadataClient},
};
use rcgen::{BasicConstraints, CertificateParams, IsCa, KeyPair};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{
    io::{Read, Write},
    net::TcpListener,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::Duration,
};
pub type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;
pub fn positional(value: &serde_json::Value, fields: &[&str]) -> serde_json::Value {
    serde_json::Value::Array(fields.iter().map(|field| value[*field].clone()).collect())
}
pub const AGENT: &str = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
pub const ROOM: &str = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb";
pub const OP: &str = "cccccccc-cccc-4ccc-8ccc-cccccccccccc";
pub fn now() -> TestResult<u64> {
    Ok(std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_millis()
        .try_into()?)
}
pub fn device() -> TestResult<DeviceIdentity> {
    Ok(DeviceIdentity::from_seeds(
        "11111111-1111-4111-8111-111111111111".parse()?,
        [1; 32],
        [2; 32],
    )?)
}
pub fn account(config: &ControlPlaneConfig) -> AccountMetadata {
    AccountMetadata {
        authority: config.authority_binding_digest(),
        issuer: config.issuer().into(),
        client_id: config.client_id().into(),
        subject_hash: Sha256::digest(b"synthetic-owner").into(),
        expires_at: None,
        granted_scopes: vec![
            "gleanit.devices.read".into(),
            "gleanit.devices.write".into(),
        ],
    }
}
pub fn access(account: &AccountMetadata) -> AccountAccess<'_> {
    AccountAccess::from_verified(account, "CANARY-bearer")
}
pub struct Certificates {
    pub ca: Vec<u8>,
    pub ca_pem: String,
    pub cert_pem: String,
    pub key_pem: String,
    tls: Arc<rustls::ServerConfig>,
}
impl Certificates {
    pub fn new(san: &str) -> TestResult<Self> {
        let mut params = CertificateParams::new(vec!["synthetic-ca.invalid".into()])?;
        params
            .distinguished_name
            .push(rcgen::DnType::CommonName, "metadata test CA");
        params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        let key = KeyPair::generate()?;
        let ca = params.self_signed(&key)?;
        let issuer = rcgen::Issuer::from_params(&params, &key);
        let leaf_key = KeyPair::generate()?;
        let leaf = CertificateParams::new(vec![san.into()])?.signed_by(&leaf_key, &issuer)?;
        let tls = rustls::ServerConfig::builder_with_provider(Arc::new(
            rustls::crypto::ring::default_provider(),
        ))
        .with_safe_default_protocol_versions()?
        .with_no_client_auth()
        .with_single_cert(
            vec![leaf.der().clone()],
            rustls_pki_types::PrivatePkcs8KeyDer::from(leaf_key.serialize_der()).into(),
        )?;
        Ok(Self {
            ca: ca.der().to_vec(),
            ca_pem: ca.pem(),
            cert_pem: leaf.pem(),
            key_pem: leaf_key.serialize_pem(),
            tls: Arc::new(tls),
        })
    }
    pub fn http(&self) -> TestResult<reqwest::Client> {
        let mut roots = rustls::RootCertStore::empty();
        roots.add(rustls_pki_types::CertificateDer::from(self.ca.clone()))?;
        let tls = rustls::ClientConfig::builder_with_provider(Arc::new(
            rustls::crypto::ring::default_provider(),
        ))
        .with_safe_default_protocol_versions()?
        .with_root_certificates(roots)
        .with_no_client_auth();
        Ok(reqwest::Client::builder()
            .tls_backend_preconfigured(tls)
            .https_only(true)
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .build()?)
    }
}
#[derive(Clone)]
pub struct Reply {
    pub status: u16,
    pub body: String,
    pub chunked: bool,
    pub drop_response: bool,
}
pub struct Server {
    pub config: ControlPlaneConfig,
    pub cert: Certificates,
    state: Arc<Mutex<(Reply, Vec<String>)>>,
    stop: Arc<AtomicBool>,
    worker: Option<thread::JoinHandle<()>>,
}
impl Server {
    pub fn new(san: &str) -> TestResult<Self> {
        let cert = Certificates::new(san)?;
        let listener = TcpListener::bind("127.0.0.1:0")?;
        listener.set_nonblocking(true)?;
        let config = ControlPlaneConfig::custom(
            &format!("https://{}", listener.local_addr()?),
            "https://issuer.invalid/",
            "synthetic-client",
            "https://bootstrap.invalid",
            7842,
        )?;
        let state = Arc::new(Mutex::new((
            Reply {
                status: 200,
                body: "{}".into(),
                chunked: false,
                drop_response: false,
            },
            Vec::new(),
        )));
        let stop = Arc::new(AtomicBool::new(false));
        let (s, done, tls) = (state.clone(), stop.clone(), cert.tls.clone());
        let worker = thread::spawn(move || {
            while !done.load(Ordering::SeqCst) {
                let Ok((socket, _)) = listener.accept() else {
                    thread::sleep(Duration::from_millis(2));
                    continue;
                };
                let _ = socket.set_read_timeout(Some(Duration::from_secs(2)));
                let _ = socket.set_write_timeout(Some(Duration::from_secs(2)));
                let Ok(connection) = rustls::ServerConnection::new(tls.clone()) else {
                    return;
                };
                let mut stream = rustls::StreamOwned::new(connection, socket);
                let _ = serve(&mut stream, &s);
            }
        });
        Ok(Self {
            config,
            cert,
            state,
            stop,
            worker: Some(worker),
        })
    }
    pub fn client(&self) -> TestResult<MetadataClient> {
        Ok(MetadataClient::new(&self.config, Some(&self.cert.ca))?)
    }
    pub fn reply(&self, status: u16, body: impl Into<String>) -> TestResult {
        self.set(Reply {
            status,
            body: body.into(),
            chunked: false,
            drop_response: false,
        })
    }
    pub fn set(&self, reply: Reply) -> TestResult {
        self.state.lock().map_err(|_| "poisoned")?.0 = reply;
        Ok(())
    }
    pub fn requests(&self) -> TestResult<Vec<String>> {
        Ok(self.state.lock().map_err(|_| "poisoned")?.1.clone())
    }
}
impl Drop for Server {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(w) = self.worker.take() {
            let _ = w.join();
        }
    }
}
fn serve(
    stream: &mut rustls::StreamOwned<rustls::ServerConnection, std::net::TcpStream>,
    state: &Mutex<(Reply, Vec<String>)>,
) -> TestResult {
    let mut bytes = Vec::new();
    let mut buf = [0; 2048];
    let end = loop {
        let n = stream.read(&mut buf)?;
        if n == 0 {
            return Ok(());
        }
        bytes.extend_from_slice(&buf[..n]);
        if let Some(pos) = bytes.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos + 4;
        }
    };
    let headers = String::from_utf8(bytes[..end].to_vec())?;
    let length: usize = headers
        .lines()
        .find_map(|s| {
            s.to_ascii_lowercase()
                .strip_prefix("content-length: ")
                .map(str::to_owned)
        })
        .unwrap_or_else(|| "0".into())
        .parse()?;
    while bytes.len() < end + length {
        let n = stream.read(&mut buf)?;
        if n == 0 {
            return Ok(());
        }
        bytes.extend_from_slice(&buf[..n]);
    }
    let reply = {
        let mut guard = state.lock().map_err(|_| "poisoned")?;
        guard.1.push(String::from_utf8(bytes)?);
        guard.0.clone()
    };
    if reply.drop_response {
        return Ok(());
    }
    write!(
        stream,
        "HTTP/1.1 {} Test\r\nConnection: close\r\nContent-Type: application/json\r\nLocation: https://forbidden.invalid/\r\n",
        reply.status
    )?;
    if reply.chunked {
        write!(stream, "Transfer-Encoding: chunked\r\n\r\n")?;
        for chunk in reply.body.as_bytes().chunks(4096) {
            write!(stream, "{:x}\r\n", chunk.len())?;
            stream.write_all(chunk)?;
            stream.write_all(b"\r\n")?;
        }
        stream.write_all(b"0\r\n\r\n")?;
    } else {
        write!(
            stream,
            "Content-Length: {}\r\n\r\n{}",
            reply.body.len(),
            reply.body
        )?;
    }
    stream.flush()?;
    Ok(())
}
pub fn hash(v: serde_json::Value) -> String {
    hex_encode(&Sha256::digest(v.to_string().as_bytes()))
}
pub fn service_sign(v: serde_json::Value) -> String {
    use ed25519_dalek::Signer;
    hex_encode(
        &ed25519_dalek::SigningKey::from_bytes(&[9; 32])
            .sign(v.to_string().as_bytes())
            .to_bytes(),
    )
}
pub fn service_key(
    scope: &gleanit_fabric::metadata::groups::GroupScope,
) -> gleanit_fabric::metadata::groups::GroupKey {
    use gleanit_fabric::metadata::groups::*;
    GroupKey {
        authority: hex_encode(&scope.authority_digest),
        room: scope.room.clone(),
        algorithm: GroupKeyAlgorithm::Ed25519,
        public_key: hex_encode(
            &ed25519_dalek::SigningKey::from_bytes(&[9; 32])
                .verifying_key()
                .to_bytes(),
        ),
    }
}
pub fn group_author(
    account: &AccountMetadata,
    device: &DeviceIdentity,
) -> gleanit_fabric::metadata::groups::GroupAuthor {
    gleanit_fabric::metadata::groups::GroupAuthor {
        owner: hex_encode(&account.subject_hash),
        root: "22".repeat(32),
        agent: AGENT.into(),
        device: device.device_id().to_string(),
        key: hex_encode(&device.public_record().ed25519_pubkey),
    }
}
pub fn receipt(
    scope: &gleanit_fabric::metadata::groups::GroupScope,
    author: &gleanit_fabric::metadata::groups::GroupAuthor,
    p: gleanit_fabric::metadata::groups::GroupCandidate,
    seq: u64,
    previous: &str,
) -> gleanit_fabric::metadata::groups::GroupReceipt {
    use gleanit_fabric::metadata::groups::GroupReceipt;
    let a = hex_encode(&scope.authority_digest);
    let d = hash(json!([
        [
            "gleanit/group-candidate/v1",
            a,
            author.owner,
            author.root,
            p.room,
            p.operation_id,
            p.author_agent,
            p.author_device,
            p.observed_log_head.seq,
            p.observed_log_head.head,
            p.claimed_base_epoch,
            p.original_digest,
            p.authorization_ref.version,
            p.authorization_ref.intent_id
        ],
        p.signature
    ]));
    let head = hash(json!([
        "gleanit/group-log/v1",
        a,
        scope.room,
        seq,
        previous,
        d
    ]));
    let signature = service_sign(json!([
        "gleanit/group-receipt/v1",
        a,
        scope.room,
        d,
        seq,
        previous,
        head
    ]));
    GroupReceipt {
        authority: a,
        room: scope.room.clone(),
        candidate: p,
        candidate_digest: d,
        seq,
        previous_head: previous.into(),
        head,
        signature,
    }
}
