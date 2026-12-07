//! Synthetic public records and real loopback TLS only; no production issuer.
use gleanit_crypto::{
    AccountRootKey, DeviceIdentity, EpochKey, MemberOperation, hex_encode,
    roster::{Checkpoint, RosterEntry},
};
use gleanit_fabric::{ControlPlaneConfig, account::AccountMetadata, metadata::*};
use gleanit_types::{AgentId, DeviceId, Epoch};
use serde_json::json;
use sha2::{Digest, Sha256};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;
const NOW: u64 = 1_800_000_000_000;
fn config() -> TestResult<ControlPlaneConfig> {
    Ok(ControlPlaneConfig::custom(
        "https://metadata.invalid",
        "https://issuer.invalid/",
        "synthetic-client",
        "https://bootstrap.invalid",
        7842,
    )?)
}
fn account(c: &ControlPlaneConfig) -> AccountMetadata {
    AccountMetadata {
        authority: c.authority_binding_digest(),
        issuer: c.issuer().into(),
        client_id: c.client_id().into(),
        subject_hash: Sha256::digest(b"synthetic-owner").into(),
        expires_at: None,
        granted_scopes: vec![
            "gleanit.devices.read".into(),
            "gleanit.devices.write".into(),
        ],
    }
}
struct Fixture {
    account: AccountMetadata,
    device: DeviceIdentity,
    other: DeviceIdentity,
    root: [u8; 32],
    agent: AgentId,
    genesis: RosterEntry,
}
impl Fixture {
    fn new(c: &ControlPlaneConfig) -> TestResult<Self> {
        let account = account(c);
        let device = DeviceIdentity::from_seeds(
            "11111111-1111-4111-8111-111111111111".parse::<DeviceId>()?,
            [1; 32],
            [2; 32],
        )?;
        let other = DeviceIdentity::from_seeds(
            "22222222-2222-4222-8222-222222222222".parse::<DeviceId>()?,
            [3; 32],
            [4; 32],
        )?;
        let root = AccountRootKey::from_bytes([5; 32]);
        let agent = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa".parse::<AgentId>()?;
        let change = root.sign_membership_change(
            agent,
            Epoch::new(1),
            MemberOperation::AddDevice,
            &device.public_record(),
        )?;
        let genesis = RosterEntry::sign(
            &root,
            &device,
            &EpochKey::from_bytes([6; 32]),
            &account.subject_hash,
            &Checkpoint::default(),
            change,
        )?;
        Ok(Self {
            account,
            device,
            other,
            root: root.verifying_key_bytes()?,
            agent,
            genesis,
        })
    }
    fn access(&self) -> AccountAccess<'_> {
        AccountAccess::from_verified(&self.account, "synthetic-access-secret")
    }
    fn scope(&self) -> MetadataResult<PairingScope> {
        PairingScope::new(
            self.account.authority,
            self.account.subject_hash,
            self.agent,
            "ab".repeat(32),
        )
    }
    fn start(&self) -> TestResult<PairStart> {
        Ok(PairStart::new(
            &self.scope()?,
            &self.device,
            &self.root,
            &Checkpoint::default(),
            std::slice::from_ref(&self.genesis),
            NOW,
            NOW + 600_000,
            vec!["192.0.2.1:1234".into()],
            NOW,
        )?)
    }
}

#[test]
fn signed_enrollment_and_pair_are_public_and_bound() -> TestResult {
    let f = Fixture::new(&config()?)?;
    let enrollment =
        EnrollmentRequest::new(&f.access(), &f.device, f.agent, &f.root, f.genesis.clone())?;
    let bytes = enrollment.to_bytes()?;
    let v: serde_json::Value = serde_json::from_slice(&bytes)?;
    assert_eq!(v["device"], json!(f.device.public_record()));
    assert!(!String::from_utf8(bytes)?.contains("secret"));
    let start = f.start()?;
    let join = PairJoin::new(&f.scope()?, &f.other, &start, NOW + 1, vec![], NOW + 1)?;
    let pair = PairingResponse {
        start: start.clone(),
        join: Some(join),
    };
    pair.verify(&f.scope()?, NOW + 1)?;
    verify_invitation(&f.scope()?, &start, &pair, NOW + 1)?;
    let fingerprint = pair.confirmation_fingerprint(&f.scope()?, NOW + 1)?;
    pair.verify_confirmation(&f.scope()?, &fingerprint, NOW + 1)?;
    assert_eq!(
        pair.verify_confirmation(&f.scope()?, &"00".repeat(32), NOW + 1),
        Err(MetadataError::FingerprintMismatch)
    );
    assert_eq!(
        pair.verify(&f.scope()?, NOW + 600_000),
        Err(MetadataError::Expired)
    );
    Ok(())
}

#[test]
fn pair_tampering_and_wrong_out_of_band_pin_fail() -> TestResult {
    let f = Fixture::new(&config()?)?;
    let start = f.start()?;
    let join = PairJoin::new(&f.scope()?, &f.other, &start, NOW + 1, vec![], NOW + 1)?;
    let pair = PairingResponse {
        start: start.clone(),
        join: Some(join),
    };
    for field in ["root_key_hex", "signature"] {
        let mut v = json!(pair);
        v["start"][field] = json!("00".repeat(if field == "signature" { 64 } else { 32 }));
        let bad: PairingResponse = serde_json::from_value(v)?;
        assert!(bad.verify(&f.scope()?, NOW + 1).is_err());
    }
    let mut wrong = f.scope()?;
    wrong.subject_hash = [9; 32];
    assert!(pair.verify(&wrong, NOW + 1).is_err());
    wrong = f.scope()?;
    wrong.authority_digest = [9; 32];
    assert!(pair.verify(&wrong, NOW + 1).is_err());
    let mut pin = start;
    pin.root_key_hex = "00".repeat(32);
    assert!(verify_invitation(&f.scope()?, &pin, &pair, NOW + 1).is_err());
    let mut v = json!(pair);
    v["start"]["device"]["seed"] = json!("never allowed");
    assert!(serde_json::from_value::<PairingResponse>(v).is_err());
    Ok(())
}

use rcgen::{BasicConstraints, CertificateParams, IsCa, KeyPair};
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
#[derive(Clone)]
struct Reply {
    status: u16,
    body: String,
    chunked: bool,
}
struct Server {
    config: ControlPlaneConfig,
    ca: Vec<u8>,
    state: Arc<Mutex<(Reply, Vec<String>)>>,
    stop: Arc<AtomicBool>,
    worker: Option<thread::JoinHandle<()>>,
}
impl Server {
    fn new(san: &str) -> TestResult<Self> {
        let mut params = CertificateParams::new(vec!["synthetic-ca.invalid".into()])?;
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
        let listener = TcpListener::bind("127.0.0.1:0")?;
        listener.set_nonblocking(true)?;
        let origin = format!("https://{}", listener.local_addr()?);
        let config = ControlPlaneConfig::custom(
            &origin,
            "https://synthetic-issuer.invalid/",
            "test-client",
            "https://bootstrap.invalid",
            7842,
        )?;
        let state = Arc::new(Mutex::new((
            Reply {
                status: 200,
                body: json!({"state":"absent"}).to_string(),
                chunked: false,
            },
            Vec::new(),
        )));
        let stop = Arc::new(AtomicBool::new(false));
        let worker_state = state.clone();
        let worker_stop = stop.clone();
        let tls = Arc::new(tls);
        let worker = thread::spawn(move || {
            while !worker_stop.load(Ordering::SeqCst) {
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
                let _ = serve(&mut stream, &worker_state);
            }
        });
        Ok(Self {
            config,
            ca: ca.der().to_vec(),
            state,
            stop,
            worker: Some(worker),
        })
    }
    fn client(&self) -> MetadataResult<MetadataClient> {
        MetadataClient::new(&self.config, Some(&self.ca))
    }
    fn reply(&self, status: u16, body: String, chunked: bool) -> TestResult {
        self.state.lock().map_err(|_| "poisoned")?.0 = Reply {
            status,
            body,
            chunked,
        };
        Ok(())
    }
    fn requests(&self) -> TestResult<Vec<String>> {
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
    let header_end = loop {
        let n = stream.read(&mut buf)?;
        if n == 0 {
            return Ok(());
        }
        bytes.extend_from_slice(&buf[..n]);
        if let Some(pos) = bytes.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos + 4;
        }
    };
    let headers = String::from_utf8(bytes[..header_end].to_vec())?;
    let length: usize = headers
        .lines()
        .find_map(|s| {
            s.to_ascii_lowercase()
                .strip_prefix("content-length: ")
                .map(str::to_owned)
        })
        .unwrap_or_else(|| "0".into())
        .parse()?;
    while bytes.len() < header_end + length {
        let n = stream.read(&mut buf)?;
        if n == 0 {
            return Ok(());
        }
        bytes.extend_from_slice(&buf[..n]);
    }
    let reply = {
        let mut state = state.lock().map_err(|_| "poisoned")?;
        state.1.push(String::from_utf8(bytes)?);
        state.0.clone()
    };
    write!(
        stream,
        "HTTP/1.1 {} Test\r\nConnection: close\r\nContent-Type: application/json\r\nLocation: https://forbidden.invalid/?secret=upstream\r\n",
        reply.status
    )?;
    if reply.chunked {
        write!(stream, "Transfer-Encoding: chunked\r\n\r\n")?;
        for chunk in reply.body.as_bytes().chunks(512) {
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

#[tokio::test]
async fn https_default_exact_retry_and_fresh_borrowed_tokens() -> TestResult {
    let s = Server::new("127.0.0.1")?;
    let f = Fixture::new(&s.config)?;
    let c = s.client()?;
    assert_eq!(c.default_agent(&f.access()).await?, DefaultAgent::Absent {});
    let req = EnrollmentRequest::new(&f.access(), &f.device, f.agent, &f.root, f.genesis.clone())?;
    // Persisted JSON need not have canonical whitespace. Re-encoding before a
    // retry would silently change this intent; compare the actual wire bytes.
    let mut bytes = b"\n ".to_vec();
    bytes.extend(req.to_bytes()?);
    bytes.extend_from_slice(b" \n");
    let tip = hex_encode(&Sha256::digest(gleanit_crypto::hex_decode_fixed::<64>(
        "signature",
        &f.genesis.signature,
    )?));
    s.reply(200, json!({"state":"registered","agent_id":f.agent,"root_key_hex":hex_encode(&f.root),"checkpoint":{"height":1,"tip":tip}}).to_string(), false)?;
    c.enroll(&f.access(), &bytes).await?;
    c.enroll(
        &AccountAccess::from_verified(&f.account, "fresh-token"),
        &bytes,
    )
    .await?;
    let requests = s.requests()?;
    assert_eq!(requests.len(), 3);
    for r in &requests[1..] {
        assert!(r.starts_with("POST /api/agents/default HTTP/1.1"));
        assert_eq!(r.split_once("\r\n\r\n").ok_or("body")?.1.as_bytes(), &bytes);
    }
    assert!(requests[1].contains("Bearer synthetic-access-secret"));
    assert!(requests[2].contains("Bearer fresh-token"));
    assert!(!format!("{:?} {:?}", f.access(), c).contains("synthetic-access-secret"));
    assert!(!requests.join("").contains("refresh"));
    Ok(())
}

#[tokio::test]
async fn status_limits_unknown_fields_and_authority_fail_closed() -> TestResult {
    let s = Server::new("127.0.0.1")?;
    let f = Fixture::new(&s.config)?;
    let c = s.client()?;
    for (status, error) in [
        (401, MetadataError::AuthRequired),
        (403, MetadataError::Forbidden),
        (409, MetadataError::Conflict),
        (410, MetadataError::AccountDeleted),
        (429, MetadataError::RateLimited),
        (500, MetadataError::Unavailable),
        (503, MetadataError::Unavailable),
        (404, MetadataError::NotFound),
        (302, MetadataError::RedirectRejected),
    ] {
        s.reply(
            status,
            "synthetic-access-secret upstream body".into(),
            false,
        )?;
        assert_eq!(c.default_agent(&f.access()).await, Err(error));
        assert!(!format!("{error:?} {error}").contains("secret"));
    }
    for chunked in [true, false] {
        s.reply(200, " ".repeat(RESPONSE_LIMIT + 1), chunked)?;
        assert_eq!(
            c.default_agent(&f.access()).await,
            Err(MetadataError::ResponseTooLarge)
        );
    }
    for v in [
        json!({"state":"absent","root_key_hex":"00"}),
        json!({"state":"registered"}),
        json!({"state":"unknown"}),
    ] {
        s.reply(200, v.to_string(), false)?;
        assert_eq!(
            c.default_agent(&f.access()).await,
            Err(MetadataError::InvalidResponse)
        );
    }
    let count = s.requests()?.len();
    let mut wrong = f.account.clone();
    wrong.authority = [99; 32];
    assert_eq!(
        c.default_agent(&AccountAccess::from_verified(&wrong, "token"))
            .await,
        Err(MetadataError::AuthorityMismatch)
    );
    wrong = f.account.clone();
    wrong.issuer.push('/');
    assert_eq!(
        c.default_agent(&AccountAccess::from_verified(&wrong, "token"))
            .await,
        Err(MetadataError::AuthorityMismatch)
    );
    wrong = f.account.clone();
    wrong.client_id.push('x');
    assert_eq!(
        c.default_agent(&AccountAccess::from_verified(&wrong, "token"))
            .await,
        Err(MetadataError::AuthorityMismatch)
    );
    assert_eq!(
        c.enroll(&f.access(), &vec![b' '; POST_LIMIT + 1]).await,
        Err(MetadataError::RequestTooLarge)
    );
    assert_eq!(s.requests()?.len(), count);
    Ok(())
}

#[tokio::test]
async fn tls_wrong_ca_and_san_are_rejected() -> TestResult {
    let good = Server::new("127.0.0.1")?;
    let bad = Server::new("wrong.invalid")?;
    let account = account(&bad.config);
    let access = AccountAccess::from_verified(&account, "token");
    assert_eq!(
        bad.client()?.default_agent(&access).await,
        Err(MetadataError::Transport)
    );
    assert_eq!(
        MetadataClient::new(&bad.config, Some(&good.ca))?
            .default_agent(&access)
            .await,
        Err(MetadataError::Transport)
    );
    assert!(bad.requests()?.is_empty());
    Ok(())
}

#[tokio::test]
async fn https_pair_responses_are_verified_and_bound_to_exact_post() -> TestResult {
    let s = Server::new("127.0.0.1")?;
    let f = Fixture::new(&s.config)?;
    let c = s.client()?;
    let scope = f.scope()?;
    let start = f.start()?;
    let mut pair = PairingResponse {
        start: start.clone(),
        join: None,
    };
    s.reply(200, json!(pair).to_string(), false)?;
    assert_eq!(
        c.start_pairing(&f.access(), &scope, &start.to_bytes()?, NOW)
            .await?,
        pair
    );
    assert_eq!(c.pairing(&f.access(), &scope, NOW).await?, pair);
    let join = PairJoin::new(&scope, &f.other, &start, NOW + 1, vec![], NOW + 1)?;
    pair.join = Some(join.clone());
    s.reply(200, json!(pair).to_string(), false)?;
    assert_eq!(
        c.join_pairing(&f.access(), &scope, &join.to_bytes()?, NOW + 1)
            .await?,
        pair
    );
    let mut bad = pair.clone();
    bad.start.signature = "00".repeat(64);
    s.reply(200, json!(bad).to_string(), false)?;
    assert!(c.pairing(&f.access(), &scope, NOW + 1).await.is_err());
    bad = pair;
    bad.join = None;
    s.reply(200, json!(bad).to_string(), false)?;
    assert_eq!(
        c.join_pairing(&f.access(), &scope, &join.to_bytes()?, NOW + 1)
            .await,
        Err(MetadataError::Integrity)
    );
    Ok(())
}

#[test]
fn node_crypto_independent_frozen_signatures() -> TestResult {
    let f = Fixture::new(&config()?)?;
    let scope = f.scope()?;
    let enrollment =
        EnrollmentRequest::new(&f.access(), &f.device, f.agent, &f.root, f.genesis.clone())?;
    let start = f.start()?;
    let join = PairJoin::new(&scope, &f.other, &start, NOW + 1, vec![], NOW + 1)?;
    let input = json!({"A":hex_encode(&scope.authority_digest),"U":hex_encode(&scope.subject_hash),"agent":scope.agent_id,"id":scope.pairing_id,"enrollment":enrollment,"start":start,"join":join});
    // Independent Node crypto reconstructs J, signs using synthetic seeds and
    // verifies public-key signatures, then emits a frozen four-value vector.
    let script = r#"
const {createPrivateKey,createPublicKey,sign,verify,createHash}=require('node:crypto');
let text=''; process.stdin.on('data',c=>text+=c); process.stdin.on('end',()=>{
 const x=JSON.parse(text),e=x.enrollment,s=x.start,j=x.join;
 const P=d=>[d.device_id,Buffer.from(d.ed25519_pubkey).toString('hex'),Buffer.from(d.xwing_pubkey).toString('hex')];
 const J=p=>Buffer.from(JSON.stringify(p));
 const rows=[
  [1,e,J(['gleanit/enroll/v1',x.A,x.U,x.agent,e.root_key_hex,e.genesis.signature,P(e.device)])],
  [1,s,J(['gleanit/pair-start/v1',x.A,x.U,x.agent,x.id,s.issued_at,s.expires_at,s.root_key_hex,s.checkpoint.height,s.checkpoint.tip,P(s.device),s.candidates])],
  [3,j,J(['gleanit/pair-join/v1',x.A,x.U,x.agent,x.id,j.start_signature,j.issued_at,P(j.device),j.candidates])]
 ];
 const output=rows.map(([seed,v,message])=>{
  const key=createPrivateKey({key:Buffer.concat([Buffer.from('302e020100300506032b657004220420','hex'),Buffer.alloc(32,seed)]),format:'der',type:'pkcs8'});
  const pub=createPublicKey({key:Buffer.concat([Buffer.from('302a300506032b6570032100','hex'),Buffer.from(v.device.ed25519_pubkey)]),format:'der',type:'spki'});
  const sig=sign(null,message,key).toString('hex');
  if(sig!==v.signature || !verify(null,message,pub,Buffer.from(v.signature,'hex'))) process.exit(1);
  return sig;
 });
 output.push(createHash('sha256').update(J(['gleanit/pair-confirm/v1',s.signature,j.signature])).digest('hex'));
 process.stdout.write(output.join('\n'));
});"#;
    let mut child = std::process::Command::new("node")
        .args(["-e", script])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()?;
    child
        .stdin
        .take()
        .ok_or("stdin")?
        .write_all(input.to_string().as_bytes())?;
    let result = child.wait_with_output()?;
    assert!(result.status.success());
    let frozen = String::from_utf8(result.stdout)?;
    assert_eq!(
        frozen,
        concat!(
            "0fa22bc7a5ebf4706804fb8312d51e678bece73fb61c7c5a6fbe12d63c456e70bc4ae10735c9ccb4f580e86563d0e4e7fe9546d14fb03573e3cfbf4c9ab50d0f\n",
            "4b608808c25a6d29ae2ca5b3b78bf165f300aca9c926d7c02204f0add34ae5efd0152648eeb33b2b8c2dc539c516026a13b7a182d2d415ac8b4b6c72bc3bd40b\n",
            "ca48f237390343c583e88fcb3b014e2f906fdf91643ed5967c2b3cfe142096d15e793557d270e543ffcd7fc5572338e40965cf76f65e103d04fa3a6c56da3c01\n",
            "344ad4cc2a9e1e96d57a21381e9bafdf9654f99b00493f725f818f7d75cc40d4"
        )
    );
    let pair = PairingResponse {
        start,
        join: Some(join),
    };
    assert_eq!(
        frozen.lines().last(),
        Some(pair.confirmation_fingerprint(&scope, NOW + 1)?.as_str())
    );
    Ok(())
}

#[test]
fn signature_fields_candidates_ttl_and_genesis_negative_matrix() -> TestResult {
    let f = Fixture::new(&config()?)?;
    let scope = f.scope()?;
    let start = f.start()?;
    let join = PairJoin::new(&scope, &f.other, &start, NOW + 1, vec![], NOW + 1)?;
    let pair = PairingResponse {
        start: start.clone(),
        join: Some(join),
    };
    for (pointer, value) in [
        ("/start/issued_at", json!(NOW + 1)),
        ("/start/expires_at", json!(NOW + 599_999)),
        ("/start/checkpoint/tip", json!("ff".repeat(32))),
        ("/start/checkpoint/height", json!(2)),
        (
            "/start/device/ed25519_pubkey",
            json!(f.other.public_record().ed25519_pubkey),
        ),
        (
            "/start/device/xwing_pubkey",
            json!(f.other.public_record().xwing_pubkey),
        ),
        ("/start/candidates", json!(["192.0.2.2:1234"])),
        ("/join/start_signature", json!("ff".repeat(64))),
        ("/join/issued_at", json!(NOW + 2)),
        (
            "/join/device/ed25519_pubkey",
            json!(f.device.public_record().ed25519_pubkey),
        ),
        (
            "/join/device/xwing_pubkey",
            json!(f.device.public_record().xwing_pubkey),
        ),
        ("/join/candidates", json!(["192.0.2.3:1234"])),
    ] {
        let mut v = json!(pair);
        *v.pointer_mut(pointer).ok_or("pointer")? = value;
        let bad: PairingResponse = serde_json::from_value(v)?;
        assert!(bad.verify(&scope, NOW + 2).is_err(), "{pointer}");
    }
    let mut wrong = scope.clone();
    wrong.agent_id = AgentId::new_v4();
    assert!(pair.verify(&wrong, NOW + 1).is_err());
    wrong = scope.clone();
    wrong.pairing_id = "ff".repeat(32);
    assert!(pair.verify(&wrong, NOW + 1).is_err());
    let bad_candidates = [
        vec!["127.0.0.1:10".into()],
        vec!["0.0.0.0:10".into()],
        vec!["224.1.1.1:10".into()],
        vec!["192.0.2.1:0".into()],
        vec!["[::1]:10".into()],
        vec!["[::]:10".into()],
        vec!["[fe80::1]:10".into()],
        vec!["[::ffff:192.0.2.1]:10".into()],
        vec!["[2001:DB8::1]:10".into()],
        vec!["192.0.2.1:10".into(); 2],
        (1..=9).map(|i| format!("192.0.2.{i}:10")).collect(),
    ];
    for candidates in bad_candidates {
        assert!(PairJoin::new(&scope, &f.other, &start, NOW + 1, candidates, NOW + 1).is_err());
    }
    assert!(
        PairStart::new(
            &scope,
            &f.device,
            &f.root,
            &Checkpoint::default(),
            std::slice::from_ref(&f.genesis),
            NOW,
            NOW + 600_001,
            vec![],
            NOW
        )
        .is_err()
    );
    assert!(
        PairStart::new(
            &scope,
            &f.other,
            &f.root,
            &Checkpoint::default(),
            std::slice::from_ref(&f.genesis),
            NOW,
            NOW + 600_000,
            vec![],
            NOW
        )
        .is_err()
    );
    assert!(
        PairStart::new(
            &scope,
            &f.device,
            &[8; 32],
            &Checkpoint::default(),
            std::slice::from_ref(&f.genesis),
            NOW,
            NOW + 600_000,
            vec![],
            NOW
        )
        .is_err()
    );
    assert!(PairJoin::new(&scope, &f.other, &start, NOW - 1, vec![], NOW).is_err());
    assert!(PairJoin::new(&scope, &f.other, &start, NOW + 2001, vec![], NOW).is_err());
    assert!(
        EnrollmentRequest::new(&f.access(), &f.other, f.agent, &f.root, f.genesis.clone()).is_err()
    );
    assert!(
        EnrollmentRequest::new(&f.access(), &f.device, f.agent, &[8; 32], f.genesis.clone())
            .is_err()
    );
    Ok(())
}

#[tokio::test]
async fn malformed_or_foreign_intents_do_not_reach_network() -> TestResult {
    let s = Server::new("127.0.0.1")?;
    let f = Fixture::new(&s.config)?;
    let c = s.client()?;
    let enrollment =
        EnrollmentRequest::new(&f.access(), &f.device, f.agent, &f.root, f.genesis.clone())?;
    for pointer in ["", "/device", "/genesis", "/genesis/change"] {
        let mut value = json!(enrollment);
        value
            .pointer_mut(pointer)
            .and_then(|v| v.as_object_mut())
            .ok_or("object")?
            .insert("secret".into(), json!("must not leave device"));
        assert_eq!(
            c.enroll(&f.access(), value.to_string().as_bytes()).await,
            Err(MetadataError::InvalidRequest)
        );
    }
    let mut wrong = f.account.clone();
    wrong.subject_hash = [99; 32];
    assert!(
        c.enroll(
            &AccountAccess::from_verified(&wrong, "token"),
            &enrollment.to_bytes()?
        )
        .await
        .is_err()
    );
    let mut scope = f.scope()?;
    scope.subject_hash = [99; 32];
    assert_eq!(
        c.pairing(&f.access(), &scope, NOW).await,
        Err(MetadataError::SubjectMismatch)
    );
    let mut v = json!(enrollment);
    v["agent_id"] = json!(f.agent.to_string().to_uppercase());
    assert_eq!(
        c.enroll(&f.access(), v.to_string().as_bytes()).await,
        Err(MetadataError::InvalidRequest)
    );
    assert!(s.requests()?.is_empty());
    Ok(())
}

#[test]
fn proxy_environment_is_not_used() -> TestResult {
    let output = std::process::Command::new(std::env::current_exe()?)
        .args([
            "--exact",
            "https_default_exact_retry_and_fresh_borrowed_tokens",
        ])
        .env("HTTPS_PROXY", "http://127.0.0.1:1")
        .env("https_proxy", "http://127.0.0.1:1")
        .env("ALL_PROXY", "http://127.0.0.1:1")
        .env("NO_PROXY", "")
        .env("no_proxy", "")
        .output()?;
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stdout)
    );
    Ok(())
}

#[tokio::test]
async fn enrollment_reply_binding_unknown_nested_and_failure_never_success() -> TestResult {
    let s = Server::new("127.0.0.1")?;
    let f = Fixture::new(&s.config)?;
    let c = s.client()?;
    let request =
        EnrollmentRequest::new(&f.access(), &f.device, f.agent, &f.root, f.genesis.clone())?
            .to_bytes()?;
    let tip = hex_encode(&Sha256::digest(gleanit_crypto::hex_decode_fixed::<64>(
        "signature",
        &f.genesis.signature,
    )?));
    let good = json!({"state":"registered","agent_id":f.agent,"root_key_hex":hex_encode(&f.root),"checkpoint":{"height":1,"tip":tip}});
    for (pointer, value) in [
        ("/agent_id", json!(AgentId::new_v4())),
        ("/root_key_hex", json!("ff".repeat(32))),
        ("/checkpoint/tip", json!("ff".repeat(32))),
        ("/checkpoint/height", json!(0)),
    ] {
        let mut bad = good.clone();
        *bad.pointer_mut(pointer).ok_or("pointer")? = value;
        s.reply(200, bad.to_string(), false)?;
        assert!(c.enroll(&f.access(), &request).await.is_err());
    }
    let mut bad = good;
    bad["checkpoint"]["seed"] = json!("secret");
    s.reply(200, bad.to_string(), false)?;
    assert_eq!(
        c.enroll(&f.access(), &request).await,
        Err(MetadataError::InvalidResponse)
    );
    s.reply(200, json!({"state":"absent"}).to_string(), false)?;
    assert_eq!(
        c.enroll(&f.access(), &request).await,
        Err(MetadataError::Integrity)
    );
    let before = s.requests()?.len();
    s.reply(503, "unknown outcome - no retry".into(), false)?;
    assert_eq!(
        c.enroll(&f.access(), &request).await,
        Err(MetadataError::Unavailable)
    );
    assert_eq!(s.requests()?.len(), before + 1);
    s.reply(200, "".into(), false)?;
    assert_eq!(
        c.default_agent(&f.access()).await,
        Err(MetadataError::InvalidResponse)
    );
    Ok(())
}

#[tokio::test]
async fn pair_shape_and_signed_but_different_start_are_rejected() -> TestResult {
    let s = Server::new("127.0.0.1")?;
    let f = Fixture::new(&s.config)?;
    let c = s.client()?;
    let scope = f.scope()?;
    let start = f.start()?;
    for value in [
        json!({"start":start}),
        json!({"start":start,"join":null,"F":"00"}),
        json!({"start":start,"join":{}}),
    ] {
        s.reply(200, value.to_string(), false)?;
        assert_eq!(
            c.pairing(&f.access(), &scope, NOW).await,
            Err(MetadataError::InvalidResponse)
        );
    }
    let alternate = PairStart::new(
        &scope,
        &f.device,
        &f.root,
        &Checkpoint::default(),
        std::slice::from_ref(&f.genesis),
        NOW,
        NOW + 500_000,
        vec![],
        NOW,
    )?;
    let pair = PairingResponse {
        start: alternate,
        join: None,
    };
    assert_eq!(
        verify_invitation(&scope, &start, &pair, NOW),
        Err(MetadataError::InvitationMismatch)
    );
    s.reply(200, json!(pair).to_string(), false)?;
    assert_eq!(
        c.start_pairing(&f.access(), &scope, &start.to_bytes()?, NOW)
            .await,
        Err(MetadataError::Integrity)
    );
    Ok(())
}

// Work on the raw JSON, not a Value roundtrip: the overwritten value is exactly
// what must never be transmitted even when the resulting DTO/signature matches.
fn duplicate_before(
    value: &serde_json::Value,
    object_pointer: &str,
    raw_key: &str,
    ignored_value: &str,
) -> TestResult<String> {
    let object = value.pointer(object_pointer).ok_or("object pointer")?;
    assert!(object.is_object());
    let original = object.to_string();
    let replacement = format!("{{\"{raw_key}\":{ignored_value},{}", &original[1..]);
    Ok(value.to_string().replacen(&original, &replacement, 1))
}

#[tokio::test]
async fn duplicate_keys_in_signed_intents_never_leave_the_device() -> TestResult {
    let s = Server::new("127.0.0.1")?;
    let f = Fixture::new(&s.config)?;
    let c = s.client()?;
    let scope = f.scope()?;
    let start = f.start()?;
    let pair = PairingResponse {
        start: start.clone(),
        join: None,
    };
    s.reply(200, json!(pair).to_string(), false)?;
    let hidden = r#"{"private_seed":"synthetic-secret-ignored"}"#;
    for (pointer, key) in [
        ("/checkpoint", "height"),
        ("/checkpoint", r"\u0068eight"),
        ("/device", "device_id"),
        ("/device", r"\u0064evice_id"),
        ("", "candidates"),
    ] {
        let raw = duplicate_before(&json!(start), pointer, key, hidden)?;
        let result = c
            .start_pairing(&f.access(), &scope, raw.as_bytes(), NOW)
            .await;
        assert_eq!(s.requests()?.len(), 0, "duplicate-key intent reached HTTPS");
        assert_eq!(result, Err(MetadataError::InvalidRequest));
        let error = result.err().ok_or("missing error")?;
        assert!(!format!("{error:?} {error}").contains("private_seed"));
        assert!(!format!("{error:?} {error}").contains("synthetic-secret-ignored"));
    }
    let enrollment =
        EnrollmentRequest::new(&f.access(), &f.device, f.agent, &f.root, f.genesis.clone())?;
    for (pointer, key) in [
        ("/device", "ed25519_pubkey"),
        ("/genesis", "height"),
        ("/genesis/change", "epoch"),
        ("/genesis/change", r"\u0065poch"),
    ] {
        // Include object/array nesting in overwritten values as well as directly
        // duplicated fields of every reused crypto DTO.
        let raw = duplicate_before(
            &json!(enrollment),
            pointer,
            key,
            r#"[{"nested":[{"private_seed":"synthetic-secret-ignored","\u0070rivate_seed":null}]}]"#,
        )?;
        assert_eq!(
            c.enroll(&f.access(), raw.as_bytes()).await,
            Err(MetadataError::InvalidRequest)
        );
        assert_eq!(s.requests()?.len(), 0);
    }
    let join = PairJoin::new(&scope, &f.other, &start, NOW + 1, vec![], NOW + 1)?;
    let raw = duplicate_before(&json!(join), "/device", "device_id", hidden)?;
    assert_eq!(
        c.join_pairing(&f.access(), &scope, raw.as_bytes(), NOW + 1)
            .await,
        Err(MetadataError::InvalidRequest)
    );
    assert_eq!(s.requests()?.len(), 0);
    Ok(())
}

#[tokio::test]
async fn duplicate_keys_in_https_responses_are_rejected() -> TestResult {
    let s = Server::new("127.0.0.1")?;
    let f = Fixture::new(&s.config)?;
    let c = s.client()?;
    let scope = f.scope()?;
    let start = f.start()?;
    let pair = PairingResponse {
        start: start.clone(),
        join: None,
    };
    for (pointer, key) in [
        ("/start/checkpoint", "height"),
        ("/start/device", r"\u0064evice_id"),
        ("", "join"),
    ] {
        let raw = duplicate_before(
            &json!(pair),
            pointer,
            key,
            r#"{"private_seed":"synthetic-secret-ignored"}"#,
        )?;
        s.reply(200, raw, true)?;
        assert_eq!(
            c.pairing(&f.access(), &scope, NOW).await,
            Err(MetadataError::InvalidResponse)
        );
        assert_eq!(
            c.start_pairing(&f.access(), &scope, &start.to_bytes()?, NOW)
                .await,
            Err(MetadataError::InvalidResponse)
        );
    }
    let locator = json!({"state":"registered","agent_id":f.agent,"root_key_hex":hex_encode(&f.root),"checkpoint":start.checkpoint});
    for (pointer, key) in [("/checkpoint", r"\u0068eight"), ("", "state")] {
        s.reply(
            200,
            duplicate_before(&locator, pointer, key, r#"["synthetic-secret-ignored"]"#)?,
            false,
        )?;
        assert_eq!(
            c.default_agent(&f.access()).await,
            Err(MetadataError::InvalidResponse)
        );
    }
    Ok(())
}

#[test]
fn duplicate_keys_in_direct_dto_deserialization_are_rejected() -> TestResult {
    let f = Fixture::new(&config()?)?;
    let start = f.start()?;
    for key in ["height", r"\u0068eight"] {
        let raw = duplicate_before(
            &json!(start),
            "/checkpoint",
            key,
            r#"{"private_seed":"synthetic-secret-ignored"}"#,
        )?;
        let result = serde_json::from_str::<PairStart>(&raw);
        assert!(result.is_err());
        let error = result.err().ok_or("missing error")?.to_string();
        assert!(!error.contains("private_seed"));
        assert!(!error.contains("synthetic-secret-ignored"));
    }
    Ok(())
}
