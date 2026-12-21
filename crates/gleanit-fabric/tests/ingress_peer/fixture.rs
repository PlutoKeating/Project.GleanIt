use gleanit_crypto::{
    AccountRootKey, DeviceIdentity, EpochKeyRing,
    roster::{Checkpoint, RosterEntry, verify_prefix},
};
use gleanit_fabric::{
    ControlPlaneConfig, FabricNode, FabricNodeConfig,
    ingress_peer::*,
    net,
    registry_witness::{RegistryPinStore, RegistryWitness},
};
use gleanit_types::{AgentId, DeviceId, GleanItError, Result};
use std::{
    io::{Read, Write},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::Duration,
};

pub type TestResult<T = ()> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

struct Pins {
    root: [u8; 32],
    checkpoint: Mutex<Checkpoint>,
}
impl RegistryPinStore for Pins {
    fn load(&self, _: &[u8; 32], _: AgentId) -> Result<([u8; 32], Checkpoint)> {
        Ok((
            self.root,
            self.checkpoint.lock().map_err(|_| error())?.clone(),
        ))
    }
    fn advance(
        &self,
        _: &[u8; 32],
        _: AgentId,
        root: &[u8; 32],
        old: &Checkpoint,
        new: &Checkpoint,
    ) -> Result<()> {
        let mut cp = self.checkpoint.lock().map_err(|_| error())?;
        if root != &self.root || *cp != *old {
            return Err(error());
        }
        *cp = new.clone();
        Ok(())
    }
}
fn error() -> GleanItError {
    GleanItError::PermissionDenied {
        detail: "synthetic registry".into(),
    }
}

/// Real TLS metadata transport + signed roster replay + independently pinned root.
/// No public verified structs or internal VerifiedPeers fields are manufactured.
pub struct Fixture {
    pub root: AccountRootKey,
    pub ring: EpochKeyRing,
    pub a: DeviceIdentity,
    pub b: DeviceIdentity,
    pub author: DeviceIdentity,
    pub na: FabricNode,
    pub nb: FabricNode,
    pub wa: RegistryWitness,
    pub wb: RegistryWitness,
    pub scope: IngressScope,
    pub handler: Arc<Material>,
    pub body: Arc<Mutex<serde_json::Value>>,
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<TestResult>>,
}
impl Fixture {
    pub async fn new() -> TestResult<Self> {
        let _ = rustls::crypto::ring::default_provider().install_default();
        let a = DeviceIdentity::generate(DeviceId::new_v4())?;
        let b = DeviceIdentity::generate(DeviceId::new_v4())?;
        let author = DeviceIdentity::generate(DeviceId::new_v4())?;
        let agent = AgentId::new_v4();
        let root = AccountRootKey::generate()?;
        let mut ring = EpochKeyRing::new_genesis(agent, &root, author.public_record())?;
        ring.add_device(&root, a.public_record())?;
        ring.add_device(&root, b.public_record())?;
        let sub = [2; 32];
        let body = Arc::new(Mutex::new(roster_body(&root, &author, &ring, &sub)?));
        let cert = rcgen::generate_simple_self_signed(vec!["localhost".into()])?;
        let ca = cert.cert.der().to_vec();
        let tls = Arc::new(
            rustls::ServerConfig::builder()
                .with_no_client_auth()
                .with_single_cert(
                    vec![cert.cert.der().clone()],
                    rustls_pki_types::PrivateKeyDer::Pkcs8(cert.signing_key.serialize_der().into()),
                )?,
        );
        let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
        listener.set_nonblocking(true)?;
        let origin = format!("https://localhost:{}", listener.local_addr()?.port());
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = stop.clone();
        let served = body.clone();
        let thread = std::thread::spawn(move || -> TestResult {
            while !stopped.load(Ordering::SeqCst) {
                let socket = match listener.accept() {
                    Ok((s, _)) => s,
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(5));
                        continue;
                    }
                    Err(e) => return Err(e.into()),
                };
                socket.set_read_timeout(Some(Duration::from_secs(2)))?;
                let mut stream =
                    rustls::StreamOwned::new(rustls::ServerConnection::new(tls.clone())?, socket);
                let mut header = Vec::new();
                let mut buf = [0; 4096];
                while !header.windows(4).any(|w| w == b"\r\n\r\n") {
                    let n = stream.read(&mut buf)?;
                    if n == 0 {
                        return Err("early close".into());
                    }
                    header.extend_from_slice(&buf[..n]);
                }
                assert!(header.starts_with(b"GET "));
                let data = served.lock().map_err(|_| "body lock")?.to_string();
                write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{data}",
                    data.len()
                )?;
                stream.flush()?;
            }
            Ok(())
        });
        let control = ControlPlaneConfig::custom(&origin, &format!("{origin}/"), "synthetic", &[])?;
        let scope = IngressScope {
            authority: control.authority_binding_digest(),
            owner: sub,
            agent_id: agent,
            root_verifying_key: root.verifying_key_bytes()?,
        };
        let witness = |device: &DeviceIdentity| {
            RegistryWitness::with_ca(
                &control,
                sub,
                agent,
                device.clone(),
                scope.root_verifying_key,
                ring.current_epoch().get(),
                "synthetic".into(),
                Arc::new(Pins {
                    root: scope.root_verifying_key,
                    checkpoint: Mutex::new(Checkpoint::default()),
                }),
                Some(&ca),
            )
        };
        let wa = witness(&a)?;
        let wb = witness(&b)?;
        wa.refresh_roster().await?;
        wb.refresh_roster().await?;
        let na =
            FabricNode::bind_with_membership(config(&a, &ring), None, Some(wa.verified_peers()))
                .await?;
        let nb =
            FabricNode::bind_with_membership(config(&b, &ring), None, Some(wb.verified_peers()))
                .await?;
        let handler = Arc::new(Material::new(scope.clone(), author.device_id()));
        na.install_ingress_handler(scope.clone(), handler.clone())?;
        nb.install_ingress_handler(scope.clone(), handler.clone())?;
        Ok(Self {
            root,
            ring,
            a,
            b,
            author,
            na,
            nb,
            wa,
            wb,
            scope,
            handler,
            body,
            stop,
            thread: Some(thread),
        })
    }
    pub fn request(&self, part: IngressPart) -> IngressRequest {
        IngressRequest {
            scope: self.scope.clone(),
            source_id: "ab".repeat(32),
            checkpoint: CheckpointRef {
                run_id: 1,
                seq: 2,
                commitment: "cd".repeat(32),
            },
            part,
        }
    }
    pub async fn revoke_b(&mut self) -> TestResult {
        self.ring.revoke_device(&self.root, self.b.device_id())?;
        *self.body.lock().map_err(|_| "body lock")? =
            roster_body(&self.root, &self.author, &self.ring, &self.scope.owner)?;
        self.wa.refresh_roster().await?;
        Ok(())
    }
    pub async fn close(mut self) -> TestResult {
        self.na.shutdown().await;
        self.nb.shutdown().await;
        self.stop.store(true, Ordering::SeqCst);
        if let Some(thread) = self.thread.take() {
            thread.join().map_err(|_| "registry thread")??;
        }
        Ok(())
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}
pub fn config(device: &DeviceIdentity, ring: &EpochKeyRing) -> FabricNodeConfig {
    FabricNodeConfig {
        agent_id: ring.agent_id(),
        device: device.clone(),
        epoch_ring: ring.clone(),
        bind_ipv4: Some(([127, 0, 0, 1], 0).into()),
        enable_mdns: false,
        discover_overlay_interfaces: false,
        local_capabilities: None,
    }
}
fn roster_body(
    root: &AccountRootKey,
    writer: &DeviceIdentity,
    ring: &EpochKeyRing,
    sub: &[u8; 32],
) -> TestResult<serde_json::Value> {
    let mut entries = Vec::new();
    let mut cp = Checkpoint::default();
    for change in ring.membership_log() {
        entries.push(RosterEntry::sign(
            root,
            writer,
            ring.epoch_key(change.epoch).ok_or("epoch")?,
            sub,
            &cp,
            change.clone(),
        )?);
        cp = verify_prefix(
            sub,
            ring.agent_id(),
            &root.verifying_key_bytes()?,
            &cp,
            &entries,
        )?
        .checkpoint;
    }
    Ok(
        serde_json::json!({"height":cp.height,"tip":cp.tip,"witness_epoch":0,"entries":entries,"freshness":"global_latest_unknown"}),
    )
}

pub struct Material {
    scope: IngressScope,
    pub original_manifest: Vec<u8>,
    pub calls: AtomicUsize,
    pub checks: AtomicUsize,
    pub missing: AtomicBool,
    pub large: AtomicBool,
    pub oversize: AtomicBool,
    pub changed: AtomicBool,
    pub on_check: Mutex<Option<Box<dyn Fn() + Send + Sync>>>,
}
impl Material {
    pub fn new(scope: IngressScope, author: DeviceId) -> Self {
        Self {
            scope,
            original_manifest: format!("synthetic-original-manifest-signed-by-{author}")
                .into_bytes(),
            calls: AtomicUsize::new(0),
            checks: AtomicUsize::new(0),
            missing: AtomicBool::new(false),
            large: AtomicBool::new(false),
            oversize: AtomicBool::new(false),
            changed: AtomicBool::new(false),
            on_check: Mutex::new(None),
        }
    }
}
impl IngressHandler for Material {
    fn read(&self, ctx: &IngressContext, req: &IngressRequest) -> IngressResult<IngressReply> {
        self.revalidate(ctx, req)?;
        self.calls.fetch_add(1, Ordering::SeqCst);
        match &req.part {
            IngressPart::Manifest => Ok(IngressReply {
                bytes: self.original_manifest.clone(),
                last_key: None,
                done: true,
            }),
            IngressPart::Page { after, .. } if after.is_none() => {
                let length = if self.oversize.load(Ordering::SeqCst) {
                    MAX_PAGE_BYTES + 1
                } else if self.large.load(Ordering::SeqCst) {
                    MAX_PAGE_BYTES
                } else {
                    19
                };
                Ok(IngressReply {
                    bytes: vec![
                        if self.changed.load(Ordering::SeqCst) {
                            8
                        } else {
                            7
                        };
                        length
                    ],
                    last_key: Some("events/0001".into()),
                    done: false,
                })
            }
            IngressPart::Page { after, .. } if after.as_deref() == Some("events/0001") => {
                Ok(IngressReply {
                    bytes: b"original-second-page".to_vec(),
                    last_key: Some("events/0002".into()),
                    done: true,
                })
            }
            _ => Err(IngressError::InvalidRequest),
        }
    }
    fn revalidate(&self, ctx: &IngressContext, req: &IngressRequest) -> IngressResult<()> {
        self.checks.fetch_add(1, Ordering::SeqCst);
        if ctx.scope() != &self.scope || req.source_id != "ab".repeat(32) {
            return Err(IngressError::Unauthorized);
        }
        if self.missing.load(Ordering::SeqCst)
            || req.checkpoint.run_id != 1
            || req.checkpoint.seq != 2
            || req.checkpoint.commitment != "cd".repeat(32)
        {
            return Err(IngressError::SnapshotUnavailable);
        }
        if let Some(hook) = self
            .on_check
            .lock()
            .map_err(|_| IngressError::Unauthorized)?
            .as_ref()
        {
            hook();
        }
        Ok(())
    }
}
/// A bare loopback endpoint holding `device`'s key. It accepts any peer; whether the
/// node under test serves it is decided by that node's own authorization.
pub async fn raw(device: &DeviceIdentity) -> TestResult<net::Endpoint> {
    Ok(net::Endpoint::bind_local(device.ed25519_seed(), &[INGRESS_ALPN]).await?)
}
/// Dial with a short outer bound: an unpermitted dial gets no answer at all.
pub async fn dial(
    raw: &net::Endpoint,
    addr: gleanit_fabric::EndpointAddr,
) -> TestResult<net::Connection> {
    Ok(tokio::time::timeout(Duration::from_secs(5), raw.connect(addr, INGRESS_ALPN)).await??)
}
pub async fn frame(send: &mut net::SendStream, bytes: &[u8]) -> TestResult {
    send.write_all(&(bytes.len() as u32).to_be_bytes()).await?;
    send.write_all(bytes).await?;
    send.finish()?;
    Ok(())
}
