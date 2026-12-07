use gleanit_crypto::{
    AccountRootKey, DeviceIdentity, EpochKeyRing,
    roster::{Checkpoint, RosterEntry, verify_prefix},
};
use gleanit_daemon::{
    account_session::{AccountAccess, AccountSession},
    ingress_runtime::*,
};
use gleanit_fabric::{
    ControlPlaneConfig, FabricNode, FabricNodeConfig, LeaseWitnessBackend,
    ingress_peer::IngressScope,
    metadata::{self, EnrollmentRequest, MetadataClient},
    registry_witness::RegistryWitness,
};
use gleanit_types::{AgentId, DeviceId};
use serde_json::{Value, json};
use std::{
    fs,
    io::{BufRead, BufReader},
    path::PathBuf,
    process::{Child, Command, Stdio},
    sync::Arc,
    time::{Duration, Instant},
};
pub type TestResult<T = ()> = std::result::Result<T, Box<dyn std::error::Error>>;

pub struct Fixture {
    pub home: PathBuf,
    pub config: ControlPlaneConfig,
    pub ca: Vec<u8>,
    child: Child,
}
impl Fixture {
    pub fn new() -> TestResult<Self> {
        let home = PathBuf::from("/tmp/opencode")
            .join(format!("ingress-runtime-{}", uuid::Uuid::new_v4()));
        fs::create_dir(&home)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&home, fs::Permissions::from_mode(0o700))?;
        }
        let mut params = rcgen::CertificateParams::new(vec!["fixture.invalid".into()])?;
        params
            .distinguished_name
            .push(rcgen::DnType::CommonName, "ingress fixture CA");
        params.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
        let key = rcgen::KeyPair::generate()?;
        let ca = params.self_signed(&key)?;
        let issuer = rcgen::Issuer::from_params(&params, &key);
        let leaf_key = rcgen::KeyPair::generate()?;
        let leaf = rcgen::CertificateParams::new(vec!["127.0.0.1".into()])?
            .signed_by(&leaf_key, &issuer)?;
        fs::write(home.join("ca.pem"), ca.pem())?;
        fs::write(home.join("cert.pem"), leaf.pem())?;
        fs::write(home.join("key.pem"), leaf_key.serialize_pem())?;
        let service = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../services/gleanit-api");
        assert!(
            Command::new("npm")
                .args(["run", "build:node"])
                .current_dir(&service)
                .env_clear()
                .env("PATH", std::env::var_os("PATH").unwrap_or_default())
                .env("HOME", &home)
                .env("npm_config_cache", home.join("npm-cache"))
                .output()?
                .status
                .success()
        );
        let mut child = Command::new("node")
            .arg(
                PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/ingress_runtime/fixture.mjs"),
            )
            .arg(service)
            .arg(&home)
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .env("HOME", &home)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()?;
        let mut line = String::new();
        BufReader::new(child.stdout.take().ok_or("stdout")?).read_line(&mut line)?;
        let origin = line.trim();
        let config = ControlPlaneConfig::custom(
            origin,
            origin,
            "gleanit-runtime",
            "https://bootstrap.invalid",
            7842,
        )?;
        Ok(Self {
            home,
            config,
            ca: ca.der().to_vec(),
            child,
        })
    }
    pub fn settings(&self, value: Value) -> TestResult {
        fs::write(
            self.home.join("ingress-settings.json"),
            serde_json::to_vec(&value)?,
        )?;
        Ok(())
    }
    pub fn observed(&self) -> TestResult<Value> {
        Ok(serde_json::from_slice(&fs::read(
            self.home.join("ingress-observed.json"),
        )?)?)
    }
    pub async fn wait(&self, predicate: impl Fn(&Value) -> bool) -> TestResult<Value> {
        let deadline = Instant::now() + Duration::from_secs(8);
        loop {
            if let Ok(value) = self.observed()
                && predicate(&value)
            {
                return Ok(value);
            }
            if Instant::now() >= deadline {
                return Err(format!("fixture observation timeout: {:?}", self.observed()).into());
            }
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
    }
    pub async fn account(
        &self,
        name: &str,
        agent: AgentId,
        device: &DeviceIdentity,
    ) -> TestResult<AccountSession> {
        let home = self.home.join(name);
        fs::create_dir(&home)?;
        let account = AccountSession::open(
            &home,
            agent,
            device.clone(),
            self.config.clone(),
            1,
            Some(self.ca.clone()),
        )?;
        let (url, attempt) = account.begin(18888).await?;
        let browser = Command::new("node").args(["--input-type=module", "-e", "import https from 'node:https'; import fs from 'node:fs'; https.get(process.argv[1],{ca:fs.readFileSync(process.argv[2])},r=>{process.stdout.write(r.headers.location);r.resume()});"])
            .env_clear().env("PATH", std::env::var_os("PATH").unwrap_or_default()).env("HOME", &home)
            .arg(&url).arg(self.home.join("ca.pem")).output()?;
        assert!(
            browser.status.success(),
            "synthetic browser: {}",
            String::from_utf8_lossy(&browser.stderr)
        );
        account
            .finish(attempt, std::str::from_utf8(&browser.stdout)?)
            .await?;
        Ok(account)
    }
    pub fn transport(&self) -> TestResult<Option<gleanit_channels::connectors::TransportConfig>> {
        let ws = self.config.control_origin().replace("https:", "wss:");
        Ok(Some(gleanit_channels::connectors::TransportConfig::new(
            self.config.control_origin(),
            &[&ws],
            vec![self.ca.clone()],
        )?))
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        drop(self.child.stdin.take());
        let _ = self.child.wait();
        let _ = fs::remove_dir_all(&self.home);
    }
}
pub fn borrowed(access: &AccountAccess) -> metadata::AccountAccess<'_> {
    metadata::AccountAccess::from_verified(access.metadata(), access.access_token())
}

pub struct Peers {
    pub agent: AgentId,
    pub ring: EpochKeyRing,
    pub devices: Vec<DeviceIdentity>,
    pub accounts: Vec<AccountSession>,
    pub witnesses: Vec<RegistryWitness>,
    pub client: MetadataClient,
    pub scope: IngressScope,
}
impl Peers {
    pub async fn new(f: &Fixture, count: usize) -> TestResult<Self> {
        let agent = AgentId::new_v4();
        let root = AccountRootKey::generate()?;
        let devices = (0..count)
            .map(|_| DeviceIdentity::generate(DeviceId::new_v4()))
            .collect::<gleanit_types::Result<Vec<_>>>()?;
        let mut accounts = Vec::new();
        for (i, d) in devices.iter().enumerate() {
            accounts.push(f.account(&format!("peer-{i}"), agent, d).await?);
        }
        let access = accounts[0].access().await?;
        let mut ring = EpochKeyRing::new_genesis(agent, &root, devices[0].public_record())?;
        let genesis = RosterEntry::sign(
            &root,
            &devices[0],
            ring.epoch_key(ring.current_epoch()).ok_or("epoch")?,
            &access.subject_hash(),
            &Checkpoint::default(),
            ring.membership_log()[0].clone(),
        )?;
        let cp = verify_prefix(
            &access.subject_hash(),
            agent,
            &root.verifying_key_bytes()?,
            &Checkpoint::default(),
            std::slice::from_ref(&genesis),
        )?
        .checkpoint;
        let client = MetadataClient::new(&f.config, Some(&f.ca))?;
        let enrollment = EnrollmentRequest::new(
            &borrowed(&access),
            &devices[0],
            agent,
            &root.verifying_key_bytes()?,
            genesis,
        )?;
        client
            .enroll(&borrowed(&access), &enrollment.to_bytes()?)
            .await?;
        let scope = IngressScope {
            authority: access.authority(),
            owner: access.subject_hash(),
            agent_id: agent,
            root_verifying_key: root.verifying_key_bytes()?,
        };
        let mut witnesses = Vec::new();
        for (i, account) in accounts.iter().enumerate() {
            account.confirm_pin(agent, scope.root_verifying_key, cp.clone())?;
            let a = account.access().await?;
            witnesses.push(RegistryWitness::with_ca(
                &f.config,
                scope.owner,
                agent,
                devices[i].clone(),
                scope.root_verifying_key,
                1,
                a.access_token().into(),
                Arc::new(account.pin_store()?),
                Some(&f.ca),
            )?);
        }
        for device in devices.iter().skip(1) {
            let snapshot = witnesses[0].refresh_roster().await?;
            let change = ring.add_device(&root, device.public_record())?;
            let entry = RosterEntry::sign(
                &root,
                &devices[0],
                ring.epoch_key(ring.current_epoch()).ok_or("epoch")?,
                &scope.owner,
                &snapshot.verified.checkpoint,
                change,
            )?;
            witnesses[0]
                .append_exact(&serde_json::to_vec(&entry)?)
                .await?;
        }
        for witness in &witnesses {
            witness.refresh_roster().await?;
        }
        Ok(Self {
            agent,
            ring,
            devices,
            accounts,
            witnesses,
            client,
            scope,
        })
    }
    pub async fn node(&self, i: usize) -> TestResult<FabricNode> {
        Ok(FabricNode::bind_with_membership(
            FabricNodeConfig {
                agent_id: self.agent,
                device: self.devices[i].clone(),
                epoch_ring: self.ring.clone(),
                bind_ipv4: Some(([127, 0, 0, 1], 0).into()),
                enable_mdns: false,
                discover_overlay_interfaces: false,
                relay: None,
                local_capabilities: None,
            },
            None,
            Some(self.witnesses[i].verified_peers()),
        )
        .await?)
    }
    pub async fn runtime(
        &self,
        f: &Fixture,
        i: usize,
        config: SourceConfig,
    ) -> TestResult<Arc<IngressRuntime>> {
        Ok(IngressRuntime::open(
            &f.home.join(format!("inbox-{i}.sqlite")),
            &self.accounts[i].access().await?,
            self.scope.clone(),
            self.devices[i].clone(),
            config,
        )?)
    }
    pub async fn lease(&self, i: usize, runtime: &IngressRuntime, ttl: u64) -> TestResult<Lease> {
        let start = Instant::now();
        let grant = self.witnesses[i]
            .acquire_lease(self.agent, self.devices[i].device_id(), 0, ttl)
            .await?;
        let snapshot = self.witnesses[i].refresh_roster().await?;
        Ok(runtime
            .verify_lease(
                &self.accounts[i].access().await?,
                &self.client,
                &snapshot,
                &grant,
                start,
            )
            .await?)
    }
    pub fn source(identity: SourceIdentity) -> SourceConfig {
        SourceConfig {
            source_id: "ab".repeat(32),
            identity,
        }
    }
}
pub fn settings(f: &Fixture, peer: usize) -> Value {
    json!({ "db": f.home.join(format!("inbox-{peer}.sqlite")) })
}
pub fn credentials() -> Option<Credentials> {
    Some(Credentials::new("synthetic-secret".into()))
}
