//! Disk-backed account lifecycle against a synthetic HTTPS issuer only.
use gleanit_crypto::{DeviceIdentity, roster::Checkpoint};
use gleanit_daemon::account_session::{AccountSession, SessionError, SessionState};
use gleanit_fabric::{ControlPlaneConfig, registry_witness::RegistryPinStore};
use gleanit_types::{AgentId, DeviceId};
use rcgen::{BasicConstraints, CertificateParams, IsCa, KeyPair};
use rusqlite::Connection;
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{Read, Write},
    net::TcpListener,
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;
const ACCESS: &str = "account-test-access-secret";
const REFRESH: &str = "account-test-refresh-secret";
const ROTATED: &str = "account-test-rotated-secret";
const SUB: &str = "account-test-private-subject";

#[path = "common/scratch.rs"]
#[allow(dead_code)]
mod scratch;

struct Home(PathBuf);
impl Home {
    fn new() -> TestResult<Self> {
        let path = scratch::root()?.join(format!("account-session-{}", uuid::Uuid::new_v4()));
        fs::create_dir(&path)?;
        Ok(Self(path))
    }
    fn db(&self) -> TestResult<Connection> {
        Ok(Connection::open(self.0.join("fabric/account-v2.sqlite"))?)
    }
    fn assert_secrets_sealed(&self) -> TestResult {
        for entry in fs::read_dir(self.0.join("fabric"))? {
            let path = entry?.path();
            let bytes = fs::read(&path)?;
            for secret in [ACCESS, REFRESH, ROTATED, SUB] {
                assert!(!bytes.windows(secret.len()).any(|b| b == secret.as_bytes()));
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                assert_eq!(fs::metadata(path)?.permissions().mode() & 0o777, 0o600);
            }
        }
        Ok(())
    }
}
impl Drop for Home {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[derive(Default)]
struct IssuerState {
    tokens: usize,
    refreshes: usize,
    userinfos: usize,
    userinfo_fails: bool,
    userinfo_unauthorized: bool,
    lose_refresh: bool,
    /// 轮换后短时间内仍接受旧令牌。
    replay_grace: bool,
    invalid_grant: bool,
    slow: bool,
    other_subject: bool,
    expires: u64,
    omit_expiry: bool,
}
struct Issuer {
    config: ControlPlaneConfig,
    ca: Vec<u8>,
    state: Arc<Mutex<IssuerState>>,
    stop: Arc<AtomicBool>,
    worker: Option<thread::JoinHandle<()>>,
}
impl Issuer {
    fn new() -> TestResult<Self> {
        let mut params = CertificateParams::new(vec!["account-test-ca.invalid".into()])?;
        params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        let key = KeyPair::generate()?;
        let ca = params.self_signed(&key)?;
        let signer = rcgen::Issuer::from_params(&params, &key);
        let leaf_key = KeyPair::generate()?;
        let leaf =
            CertificateParams::new(vec!["127.0.0.1".into()])?.signed_by(&leaf_key, &signer)?;
        let tls = Arc::new(
            rustls::ServerConfig::builder_with_provider(Arc::new(
                rustls::crypto::ring::default_provider(),
            ))
            .with_safe_default_protocol_versions()?
            .with_no_client_auth()
            .with_single_cert(
                vec![leaf.der().clone()],
                rustls::pki_types::PrivatePkcs8KeyDer::from(leaf_key.serialize_der()).into(),
            )?,
        );
        let listener = TcpListener::bind("127.0.0.1:0")?;
        listener.set_nonblocking(true)?;
        let base = format!("https://{}/", listener.local_addr()?);
        let config = ControlPlaneConfig::custom(&base, &base, "account-test-client", &[])?;
        let state = Arc::new(Mutex::new(IssuerState {
            expires: 3600,
            ..Default::default()
        }));
        let stop = Arc::new(AtomicBool::new(false));
        let (worker_state, worker_stop) = (state.clone(), stop.clone());
        let worker = thread::spawn(move || {
            while !worker_stop.load(Ordering::SeqCst) {
                let Ok((socket, _)) = listener.accept() else {
                    thread::sleep(Duration::from_millis(2));
                    continue;
                };
                let _ = socket.set_read_timeout(Some(Duration::from_secs(3)));
                let Ok(conn) = rustls::ServerConnection::new(tls.clone()) else {
                    return;
                };
                let mut stream = rustls::StreamOwned::new(conn, socket);
                let _ = serve(&mut stream, &base, &worker_state);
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
    fn open(
        &self,
        home: &Home,
        agent: AgentId,
        device: &DeviceIdentity,
    ) -> TestResult<AccountSession> {
        Ok(AccountSession::open(
            &home.0,
            agent,
            device.clone(),
            self.config.clone(),
            1,
            Some(self.ca.clone()),
        )?)
    }
    fn edit(&self, f: impl FnOnce(&mut IssuerState)) -> TestResult {
        f(&mut *self.state.lock().map_err(|_| "poisoned")?);
        Ok(())
    }
    fn counts(&self) -> TestResult<(usize, usize, usize)> {
        let s = self.state.lock().map_err(|_| "poisoned")?;
        Ok((s.tokens, s.refreshes, s.userinfos))
    }
}
impl Drop for Issuer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(w) = self.worker.take() {
            let _ = w.join();
        }
    }
}
fn serve(
    stream: &mut rustls::StreamOwned<rustls::ServerConnection, std::net::TcpStream>,
    base: &str,
    state: &Mutex<IssuerState>,
) -> TestResult {
    let mut bytes = Vec::new();
    let mut buf = [0; 4096];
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
    let len = headers
        .lines()
        .find_map(|l| {
            l.to_ascii_lowercase()
                .strip_prefix("content-length: ")
                .map(str::to_owned)
        })
        .unwrap_or_default()
        .parse::<usize>()
        .unwrap_or(0);
    while bytes.len() < end + len {
        let n = stream.read(&mut buf)?;
        if n == 0 {
            return Ok(());
        }
        bytes.extend_from_slice(&buf[..n]);
    }
    let request = String::from_utf8(bytes)?;
    let path = request.split_whitespace().nth(1).ok_or("path")?;
    let (status, body, slow) = {
        let mut s = state.lock().map_err(|_| "poisoned")?;
        match path {
            "/.well-known/openid-configuration" => (
                200,
                json!({"issuer":base,"authorization_endpoint":format!("{base}authorize"),"token_endpoint":format!("{base}token"),"userinfo_endpoint":format!("{base}userinfo")}),
                false,
            ),
            "/token" => {
                s.tokens += 1;
                let refresh = request.contains("grant_type=refresh_token");
                if refresh {
                    s.refreshes += 1;
                }
                if refresh && s.lose_refresh {
                    return Ok(());
                }
                if refresh
                    && (s.invalid_grant
                        || (s.refreshes > 1 && !s.replay_grace && request.contains(REFRESH)))
                {
                    (400, json!({"error":"invalid_grant"}), false)
                } else {
                    let mut body = json!({"access_token":ACCESS,"refresh_token":if refresh { ROTATED } else { REFRESH },"token_type":"Bearer","scope":"openid gleanit.devices.read gleanit.devices.write offline_access","expires_in":s.expires});
                    if s.omit_expiry {
                        body.as_object_mut()
                            .ok_or("token object")?
                            .remove("expires_in");
                    }
                    (200, body, s.slow)
                }
            }
            "/userinfo" => {
                s.userinfos += 1;
                (
                    if s.userinfo_unauthorized {
                        401
                    } else if s.userinfo_fails {
                        500
                    } else {
                        200
                    },
                    json!({"sub":if s.other_subject {"other-account-test-subject"} else {SUB}}),
                    s.slow,
                )
            }
            _ => return Err("unexpected path".into()),
        }
    };
    if slow {
        thread::sleep(Duration::from_millis(500));
    }
    let body = body.to_string();
    write!(
        stream,
        "HTTP/1.1 {status} Test\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    )?;
    stream.flush()?;
    Ok(())
}
async fn login(
    session: &AccountSession,
) -> TestResult<gleanit_daemon::account_session::AccountAccess> {
    let (url, attempt) = session.begin(49123).await?;
    // Authorization URL is returned only to the local browser/controller, never logged.
    let query = url.split_once('?').ok_or("query")?.1;
    let state = query
        .split('&')
        .find_map(|s| s.strip_prefix("state="))
        .ok_or("state")?;
    let redirect = format!(
        "http://127.0.0.1:49123{}",
        gleanit_fabric::account::issuer_callback_path(&session.profile().config)
    );
    Ok(session
        .finish(
            attempt,
            &format!("{redirect}?code=synthetic-code&state={state}"),
        )
        .await?)
}
fn device() -> TestResult<DeviceIdentity> {
    Ok(DeviceIdentity::from_seeds(
        DeviceId::new_v4(),
        [17; 32],
        [29; 32],
    )?)
}

#[tokio::test]
async fn legacy_qad_account_requires_new_login_and_remains_untouched() -> TestResult {
    let (home, server, device, agent) =
        (Home::new()?, Issuer::new()?, device()?, AgentId::new_v4());
    fs::create_dir(home.0.join("fabric"))?;
    let legacy = home.0.join("fabric/account.sqlite");
    let db = Connection::open(&legacy)?;
    db.execute_batch(
        "CREATE TABLE config (id INTEGER PRIMARY KEY, profile TEXT, seal_agent_id TEXT, device TEXT, sealed_profile TEXT)",
    )?;
    let profile = json!({
        "version": 1, "authority": vec![0u8; 32], "revision": 1,
        "origin": "https://legacy.invalid", "issuer": "https://issuer.invalid/",
        "client": "account-test-client", "bootstrap": "https://bootstrap.invalid",
        "qad_url": "https://qad.invalid", "qad_port": 7842, "custom_ca_der": null,
    });
    db.execute(
        "INSERT INTO config VALUES (1, ?1, ?2, 'legacy-device', 'legacy-seal')",
        [profile.to_string(), agent.to_string()],
    )?;
    drop(db);
    let before = fs::read(&legacy)?;
    assert!(AccountSession::reopen(&home.0, agent, device.clone())?.is_none());
    let session = server.open(&home, agent, &device)?;
    assert_eq!(session.status()?.state, SessionState::AuthRequired);
    login(&session).await?;
    drop(session);
    let reopened = AccountSession::reopen(&home.0, agent, device)?.ok_or("missing profile")?;
    assert_eq!(reopened.access().await?.access_token(), ACCESS);
    assert_eq!(fs::read(legacy)?, before);
    Ok(())
}

#[tokio::test]
async fn login_persists_only_sealed_secrets_and_survives_agent_change() -> TestResult {
    let (home, server, device, agent) =
        (Home::new()?, Issuer::new()?, device()?, AgentId::new_v4());
    let session = server.open(&home, agent, &device)?;
    assert_eq!(session.status()?.state, SessionState::AuthRequired);
    let access = login(&session).await?;
    assert_eq!(access.access_token(), ACCESS);
    assert_eq!(access.subject_hash(), <[u8; 32]>::from(Sha256::digest(SUB)));
    assert_eq!(access.metadata().issuer, server.config.issuer());
    assert_eq!(access.metadata().client_id, server.config.client_id());
    assert_eq!(
        access.metadata().authority,
        server.config.authority_binding_digest()
    );
    assert!(
        access
            .metadata()
            .granted_scopes
            .iter()
            .any(|s| s == "gleanit.devices.write")
    );
    let diagnostics = format!("{session:?} {access:?} {:?}", session.status()?);
    for secret in [ACCESS, REFRESH, SUB] {
        assert!(!diagnostics.contains(secret));
    }
    assert_eq!(session.status()?.seal_agent_id, agent);
    assert!(
        server.open(&home, agent, &device).is_err(),
        "one controller per home"
    );
    home.assert_secrets_sealed()?;
    let db = home.db()?;
    assert_eq!(
        db.query_row("PRAGMA journal_mode", [], |r| r.get::<_, String>(0))?,
        "wal"
    );
    let sealed: String = db.query_row("SELECT current FROM session", [], |r| r.get(0))?;
    assert!(sealed.contains("account.session/"));
    assert!(!sealed.contains("sea.entry-key/") && !sealed.contains("epoch-key/"));
    drop(db);
    drop(session);
    let reopened = server.open(&home, AgentId::new_v4(), &device)?;
    assert_eq!(reopened.status()?.seal_agent_id, agent);
    assert_eq!(reopened.access().await?.access_token(), ACCESS);
    assert_eq!(server.counts()?, (1, 0, 1));
    drop(reopened);
    let wrong = DeviceIdentity::from_seeds(device.device_id(), [18; 32], [29; 32])?;
    assert!(server.open(&home, agent, &wrong).is_err());
    let wrong = DeviceIdentity::from_seeds(device.device_id(), [17; 32], [30; 32])?;
    assert!(server.open(&home, agent, &wrong).is_err());
    let wrong = DeviceIdentity::from_seeds(DeviceId::new_v4(), [17; 32], [29; 32])?;
    assert!(server.open(&home, agent, &wrong).is_err());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(home.0.join("fabric"))?.permissions().mode() & 0o777,
            0o700
        );
        assert_eq!(
            fs::metadata(home.0.join("fabric/account-v2.sqlite"))?
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
    }
    Ok(())
}

#[tokio::test]
async fn rotated_pending_restarts_with_only_userinfo_and_promotes_atomically() -> TestResult {
    let (home, server, device, agent) =
        (Home::new()?, Issuer::new()?, device()?, AgentId::new_v4());
    let session = server.open(&home, agent, &device)?;
    let first = login(&session).await?;
    server.edit(|s| s.userinfo_fails = true)?;
    assert!(session.refresh_rejected(first.generation()).await.is_err());
    assert_eq!(session.status()?.state, SessionState::PendingVerification);
    assert_eq!(server.counts()?, (2, 1, 2));
    home.assert_secrets_sealed()?;
    drop(session);
    let session = server.open(&home, agent, &device)?;
    server.edit(|s| s.userinfo_fails = false)?;
    let db = home.db()?;
    db.execute_batch("CREATE TRIGGER fail_promote BEFORE UPDATE OF current ON session WHEN NEW.pending IS NULL BEGIN SELECT RAISE(ABORT, 'synthetic promote fault'); END;")?;
    assert!(session.resume().await.is_err());
    assert_eq!(session.status()?.state, SessionState::PendingVerification);
    let (current, pending): (Option<String>, Option<String>) =
        db.query_row("SELECT current,pending FROM session", [], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })?;
    assert!(current.is_some() && pending.is_some());
    db.execute_batch("DROP TRIGGER fail_promote;")?;
    let next = session.resume().await?;
    assert_ne!(next.generation(), first.generation());
    assert_eq!(server.counts()?, (2, 1, 4));
    assert_eq!(session.status()?.state, SessionState::Ready);
    assert!(
        db.query_row("SELECT pending IS NULL FROM session", [], |r| r
            .get::<_, bool>(0))?
    );
    drop(db);
    drop(session);
    let session = server.open(&home, agent, &device)?;
    session.refresh_rejected(next.generation()).await?;
    assert_eq!(
        server.counts()?,
        (3, 2, 5),
        "rotated credential survived restart"
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_401_refreshes_once_and_status_never_waits_for_http() -> TestResult {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (home, server, device, agent) =
                (Home::new()?, Issuer::new()?, device()?, AgentId::new_v4());
            let session = Arc::new(server.open(&home, agent, &device)?);
            let first = login(&session).await?;
            server.edit(|s| s.slow = true)?;
            let mut workers = Vec::new();
            for _ in 0..8 {
                let session = session.clone();
                let generation = first.generation();
                workers.push(tokio::task::spawn_local(async move {
                    session.refresh_rejected(generation).await
                }));
            }
            tokio::time::timeout(Duration::from_secs(3), async {
                while server.counts()?.1 == 0 {
                    tokio::task::yield_now().await;
                }
                TestResult::Ok(())
            })
            .await??;
            let start = Instant::now();
            assert_eq!(session.status()?.state, SessionState::RefreshInFlight);
            assert!(start.elapsed() < Duration::from_millis(200));
            let mut generation = None;
            for w in workers {
                let access = w.await??;
                assert!(generation.is_none_or(|g| g == access.generation()));
                generation = Some(access.generation());
            }
            assert_eq!(server.counts()?, (2, 1, 2));
            Ok(())
        })
        .await
}

#[tokio::test]
async fn a_lost_refresh_is_retried_and_only_a_refusal_requires_new_login() -> TestResult {
    let (home, server, device, agent) =
        (Home::new()?, Issuer::new()?, device()?, AgentId::new_v4());
    let session = server.open(&home, agent, &device)?;
    let first = login(&session).await?;
    server.edit(|s| {
        s.lose_refresh = true;
        s.replay_grace = true;
    })?;
    assert!(session.refresh_rejected(first.generation()).await.is_err());
    assert_eq!(session.status()?.state, SessionState::Ready);
    // 进程在这时退出再起来，授权也还在。
    drop(session);
    let session = server.open(&home, agent, &device)?;
    assert_eq!(session.status()?.state, SessionState::Ready);
    server.edit(|s| s.lose_refresh = false)?;
    let second = session.refresh_rejected(first.generation()).await?;
    assert!(second.generation() != first.generation());
    server.edit(|s| s.invalid_grant = true)?;
    assert!(session.refresh_rejected(second.generation()).await.is_err());
    assert_eq!(session.status()?.state, SessionState::AuthRequired);
    drop(session);
    let session = server.open(&home, agent, &device)?;
    assert!(matches!(
        session.access().await,
        Err(SessionError::AuthRequired)
    ));
    assert_eq!(server.counts()?, (4, 3, 2));
    Ok(())
}

#[tokio::test]
async fn owner_authority_and_full_profile_revision_cannot_be_relabelled() -> TestResult {
    let (home, server, device, agent) =
        (Home::new()?, Issuer::new()?, device()?, AgentId::new_v4());
    let session = server.open(&home, agent, &device)?;
    let first = login(&session).await?;
    server.edit(|s| s.other_subject = true)?;
    assert!(session.refresh_rejected(first.generation()).await.is_err());
    assert!(session.access().await.is_err());
    drop(session);
    for (config, revision) in [
        (server.config.clone(), 2),
        (
            ControlPlaneConfig::custom(
                server.config.control_origin(),
                server.config.issuer(),
                server.config.client_id(),
                &[String::from("other-stun.invalid:3478")],
            )?,
            1,
        ),
        (
            ControlPlaneConfig::custom(
                "https://other-control.invalid",
                server.config.issuer(),
                server.config.client_id(),
                &[],
            )?,
            1,
        ),
    ] {
        assert!(
            AccountSession::open(
                &home.0,
                agent,
                device.clone(),
                config,
                revision,
                Some(server.ca.clone())
            )
            .is_err()
        );
    }
    Ok(())
}

#[tokio::test]
async fn pins_are_confirmed_immutable_monotonic_and_bound_to_current_owner() -> TestResult {
    let (home, server, device, agent) =
        (Home::new()?, Issuer::new()?, device()?, AgentId::new_v4());
    let session = server.open(&home, agent, &device)?;
    let access = login(&session).await?;
    let pins = session.pin_store()?;
    let cp = Checkpoint {
        height: 1,
        tip: "01".repeat(32),
    };
    assert!(pins.load(&access.subject_hash(), agent).is_err());
    session.confirm_pin(agent, [4; 32], cp.clone())?;
    assert_eq!(
        pins.load(&access.subject_hash(), agent)?,
        ([4; 32], cp.clone())
    );
    assert!(pins.load(&[8; 32], agent).is_err());
    assert!(
        pins.load(&access.subject_hash(), AgentId::new_v4())
            .is_err()
    );
    assert!(session.confirm_pin(agent, [5; 32], cp.clone()).is_err());
    let next = Checkpoint {
        height: 2,
        tip: "02".repeat(32),
    };
    pins.advance(&access.subject_hash(), agent, &[4; 32], &cp, &next)?;
    assert!(
        pins.advance(&access.subject_hash(), agent, &[4; 32], &next, &cp)
            .is_err()
    );
    assert!(
        pins.advance(
            &access.subject_hash(),
            agent,
            &[4; 32],
            &next,
            &Checkpoint {
                height: 2,
                tip: "03".repeat(32)
            }
        )
        .is_err()
    );
    assert!(
        pins.advance(&access.subject_hash(), agent, &[4; 32], &cp, &next)
            .is_err()
    );
    assert!(session.confirm_pin(agent, [4; 32], cp).is_err());
    assert_eq!(pins.load(&access.subject_hash(), agent)?.1, next);
    drop(pins);
    drop(session);
    let adopted = server.open(&home, AgentId::new_v4(), &device)?;
    assert_eq!(adopted.status()?.seal_agent_id, agent);
    assert_eq!(
        adopted.pin_store()?.load(&access.subject_hash(), agent)?.1,
        next
    );
    Ok(())
}

#[tokio::test]
async fn expired_verified_current_rehydrates_refresh_after_restart() -> TestResult {
    let (home, server, device, agent) =
        (Home::new()?, Issuer::new()?, device()?, AgentId::new_v4());
    server.edit(|s| s.expires = 0)?;
    let session = server.open(&home, agent, &device)?;
    let first = login(&session).await?;
    drop(session);
    server.edit(|s| s.expires = 3600)?;
    let session = server.open(&home, agent, &device)?;
    let next = session.resume().await?;
    assert_ne!(first.generation(), next.generation());
    assert_eq!(server.counts()?, (2, 1, 2));
    Ok(())
}

#[tokio::test]
async fn initial_pending_and_stage_failure_have_different_recovery_paths() -> TestResult {
    let (home, server, device, agent) =
        (Home::new()?, Issuer::new()?, device()?, AgentId::new_v4());
    let session = server.open(&home, agent, &device)?;
    server.edit(|s| s.userinfo_fails = true)?;
    assert!(login(&session).await.is_err());
    assert_eq!(session.status()?.subject_hash, None);
    assert_eq!(session.status()?.state, SessionState::PendingVerification);
    drop(session);
    server.edit(|s| s.userinfo_fails = false)?;
    let session = server.open(&home, agent, &device)?;
    let access = session.resume().await?;
    assert_eq!(server.counts()?, (1, 0, 2));
    let db = home.db()?;
    db.execute_batch("CREATE TRIGGER fail_stage BEFORE UPDATE OF pending ON session WHEN NEW.pending IS NOT NULL BEGIN SELECT RAISE(ABORT, 'synthetic stage failure'); END;")?;
    assert!(session.refresh_rejected(access.generation()).await.is_err());
    assert_eq!(
        server.counts()?,
        (2, 1, 2),
        "never verify before durable stage"
    );
    assert_eq!(session.status()?.state, SessionState::RefreshInFlight);
    db.execute_batch("DROP TRIGGER fail_stage")?;
    drop(db);
    drop(session);
    server.edit(|s| s.replay_grace = true)?;
    let session = server.open(&home, agent, &device)?;
    assert_eq!(session.status()?.state, SessionState::Ready);
    session.refresh_rejected(access.generation()).await?;
    assert_eq!(server.counts()?, (3, 2, 3));
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_refresh_cancelled_in_flight_keeps_the_grant_for_the_next_try() -> TestResult {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (home, server, device, agent) =
                (Home::new()?, Issuer::new()?, device()?, AgentId::new_v4());
            let session = Arc::new(server.open(&home, agent, &device)?);
            let first = login(&session).await?;
            server.edit(|s| s.slow = true)?;
            let worker_session = session.clone();
            let generation = first.generation();
            let worker = tokio::task::spawn_local(async move {
                worker_session.refresh_rejected(generation).await
            });
            tokio::time::timeout(Duration::from_secs(3), async {
                while server.counts()?.1 == 0 {
                    tokio::task::yield_now().await;
                }
                TestResult::Ok(())
            })
            .await??;
            assert_eq!(session.status()?.state, SessionState::RefreshInFlight);
            worker.abort();
            assert!(worker.await.is_err());
            drop(session);
            let session = server.open(&home, agent, &device)?;
            assert_eq!(session.status()?.state, SessionState::Ready);
            server.edit(|s| {
                s.slow = false;
                s.replay_grace = true;
            })?;
            let next = session.refresh_rejected(generation).await?;
            assert!(next.generation() != generation);
            Ok(())
        })
        .await
}

#[tokio::test]
async fn sealed_profile_and_owner_reject_sql_relabelling_and_foreign_stamps() -> TestResult {
    let server = Issuer::new()?;
    let device = device()?;
    let agent = AgentId::new_v4();
    for field in [
        "revision",
        "stun_servers",
        "owner",
        "generation",
        "operation",
        "purpose",
    ] {
        let home = Home::new()?;
        let session = server.open(&home, agent, &device)?;
        login(&session).await?;
        let db = home.db()?;
        drop(session);
        let mut config = server.config.clone();
        let mut revision = 1;
        match field {
            "revision" | "stun_servers" => {
                let text: String = db.query_row("SELECT profile FROM config", [], |r| r.get(0))?;
                let mut p: serde_json::Value = serde_json::from_str(&text)?;
                match field {
                    "revision" => {
                        revision = 2;
                        p["revision"] = json!(2);
                    }
                    _ => {
                        p["stun_servers"] = json!(["other-stun.invalid:3478"]);
                        config = ControlPlaneConfig::custom(
                            config.control_origin(),
                            config.issuer(),
                            config.client_id(),
                            &[String::from("other-stun.invalid:3478")],
                        )?;
                    }
                }
                db.execute("UPDATE config SET profile=?1", [p.to_string()])?;
            }
            "owner" => {
                db.execute("UPDATE session SET owner=?1", [&[7u8; 32][..]])?;
            }
            "generation" => {
                db.execute("UPDATE session SET generation=generation+1", [])?;
            }
            "purpose" => {
                db.execute(
                    "UPDATE session SET state=3,pending=current,operation='wrong'",
                    [],
                )?;
            }
            _ => {
                // The pending operation is sealed, not a relabelable database hint.
                drop(db);
                let session = server.open(&home, agent, &device)?;
                let access = session.access().await?;
                server.edit(|s| s.userinfo_fails = true)?;
                // Use a newly issued grant for each fixture, not a reused refresh.
                server.edit(|s| s.refreshes = 0)?;
                assert!(session.refresh_rejected(access.generation()).await.is_err());
                server.edit(|s| s.userinfo_fails = false)?;
                drop(session);
                let db = home.db()?;
                db.execute("UPDATE session SET operation='replacement-operation'", [])?;
            }
        }
        assert!(
            AccountSession::open(
                &home.0,
                agent,
                device.clone(),
                config,
                revision,
                Some(server.ca.clone())
            )
            .is_err(),
            "accepted {field}"
        );
    }
    let (home, other_home) = (Home::new()?, Home::new()?);
    let a = server.open(&home, agent, &device)?;
    let first = login(&a).await?;
    server.edit(|s| s.other_subject = true)?;
    let b = server.open(&other_home, agent, &device)?;
    let second = login(&b).await?;
    assert_eq!(
        b.refresh_rejected(first.generation()).await.err(),
        Some(SessionError::OwnerMismatch)
    );
    assert_eq!(
        a.refresh_rejected(second.generation()).await.err(),
        Some(SessionError::OwnerMismatch)
    );
    Ok(())
}

#[tokio::test]
async fn copying_pin_ciphertext_between_authorities_or_owners_fails() -> TestResult {
    let (home, other_home, server, device, agent) = (
        Home::new()?,
        Home::new()?,
        Issuer::new()?,
        device()?,
        AgentId::new_v4(),
    );
    let session = server.open(&home, agent, &device)?;
    let access = login(&session).await?;
    session.confirm_pin(
        agent,
        [4; 32],
        Checkpoint {
            height: 1,
            tip: "01".repeat(32),
        },
    )?;
    let sealed: String = home
        .db()?
        .query_row("SELECT sealed FROM pins", [], |r| r.get(0))?;
    let config = ControlPlaneConfig::custom(
        "https://other-authority.invalid",
        server.config.issuer(),
        server.config.client_id(),
        &[],
    )?;
    let other = AccountSession::open(
        &other_home.0,
        agent,
        device.clone(),
        config.clone(),
        1,
        Some(server.ca.clone()),
    )?;
    let other_access = login(&other).await?;
    assert_eq!(
        other.refresh_rejected(access.generation()).await.err(),
        Some(SessionError::ProfileMismatch)
    );
    let db = other_home.db()?;
    db.execute(
        "INSERT INTO pins VALUES(?1,?2,?3,?4)",
        rusqlite::params![
            config.authority_binding_digest().as_slice(),
            other_access.subject_hash().as_slice(),
            agent.to_string(),
            sealed
        ],
    )?;
    assert!(
        other
            .pin_store()?
            .load(&other_access.subject_hash(), agent)
            .is_err()
    );
    let db = home.db()?;
    db.execute("UPDATE pins SET owner=?1", [&[9u8; 32][..]])?;
    let pins = session.pin_store()?;
    assert!(pins.load(&access.subject_hash(), agent).is_err());
    assert!(pins.load(&[9; 32], agent).is_err());
    Ok(())
}

#[tokio::test]
async fn terminal_pending_rejection_allows_reauth_but_never_old_refresh() -> TestResult {
    let (home, server, device, agent) =
        (Home::new()?, Issuer::new()?, device()?, AgentId::new_v4());
    let session = server.open(&home, agent, &device)?;
    let first = login(&session).await?;
    server.edit(|s| s.userinfo_unauthorized = true)?;
    assert_eq!(
        session.refresh_rejected(first.generation()).await.err(),
        Some(SessionError::AuthRequired)
    );
    assert_eq!(session.status()?.state, SessionState::AuthRequired);
    assert!(session.access().await.is_err());
    assert_eq!(server.counts()?, (2, 1, 2));
    drop(session);
    let session = server.open(&home, agent, &device)?;
    server.edit(|s| s.userinfo_unauthorized = false)?;
    let next = login(&session).await?;
    assert_ne!(next.generation(), first.generation());
    assert_eq!(server.counts()?, (3, 1, 3));
    Ok(())
}

#[tokio::test]
async fn changing_signing_identity_cannot_relabel_ciphertext_with_same_xwing_seed() -> TestResult {
    let (home, server, device, agent) =
        (Home::new()?, Issuer::new()?, device()?, AgentId::new_v4());
    let session = server.open(&home, agent, &device)?;
    login(&session).await?;
    drop(session);
    let changed = DeviceIdentity::from_seeds(device.device_id(), [18; 32], [29; 32])?;
    home.db()?.execute(
        "UPDATE config SET device=?1",
        [serde_json::to_string(&changed.public_record())?],
    )?;
    assert!(server.open(&home, agent, &changed).is_err());
    Ok(())
}

#[tokio::test]
async fn expiryless_concurrent_old_401s_share_one_rotation_but_access_rechecks() -> TestResult {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (home, server, device, agent) =
                (Home::new()?, Issuer::new()?, device()?, AgentId::new_v4());
            server.edit(|s| s.omit_expiry = true)?;
            let session = Arc::new(server.open(&home, agent, &device)?);
            let first = login(&session).await?;
            assert_eq!(first.expires_at(), None);
            let mut workers = Vec::new();
            for _ in 0..8 {
                let session = session.clone();
                let stamp = first.generation();
                workers.push(tokio::task::spawn_local(async move {
                    session.refresh_rejected(stamp).await
                }));
            }
            let mut returned = Vec::new();
            for worker in workers {
                returned.push(worker.await??.generation());
            }
            assert!(returned.iter().all(|stamp| *stamp == returned[0]));
            assert_ne!(returned[0], first.generation());
            assert_eq!(server.counts()?, (2, 1, 2));
            let next = session.access().await?;
            assert_ne!(next.generation(), returned[0]);
            assert_eq!(next.expires_at(), None);
            assert_eq!(
                server.counts()?,
                (3, 2, 3),
                "ordinary access cannot assume infinite validity"
            );
            Ok(())
        })
        .await
}

#[tokio::test]
async fn delayed_old_401_refreshes_a_newer_but_explicitly_expired_generation() -> TestResult {
    let (home, server, device, agent) =
        (Home::new()?, Issuer::new()?, device()?, AgentId::new_v4());
    let session = server.open(&home, agent, &device)?;
    let first = login(&session).await?;
    server.edit(|s| s.expires = 1)?;
    let second = session.refresh_rejected(first.generation()).await?;
    assert_ne!(second.generation(), first.generation());
    let expires = second.expires_at().ok_or("missing explicit expiry")?;
    let remaining = expires
        .duration_since(std::time::SystemTime::now())
        .unwrap_or_default();
    tokio::time::sleep(remaining + Duration::from_millis(10)).await;
    assert!(expires <= std::time::SystemTime::now());
    assert_eq!(server.counts()?, (2, 1, 2));

    server.edit(|s| s.expires = 3600)?;
    let next = session.refresh_rejected(first.generation()).await?;
    assert_ne!(next.generation(), second.generation());
    assert!(
        next.expires_at()
            .is_some_and(|e| e > std::time::SystemTime::now())
    );
    assert_eq!(
        server.counts()?,
        (3, 2, 3),
        "a late old 401 must not reuse an explicitly expired replacement"
    );
    Ok(())
}

#[tokio::test]
async fn reopen_recovers_self_hosted_profile_revision_ca_and_pending_without_arguments()
-> TestResult {
    let (home, server, device, agent) =
        (Home::new()?, Issuer::new()?, device()?, AgentId::new_v4());
    assert!(AccountSession::reopen(&home.0, agent, device.clone())?.is_none());
    assert!(!home.0.join("fabric/account-v2.sqlite").exists());
    {
        let config = ControlPlaneConfig::custom(
            server.config.control_origin(),
            server.config.issuer(),
            "persisted-custom-client",
            &[String::from("stun-synthetic.invalid:9911")],
        )?;
        let configured = AccountSession::open(
            &home.0,
            agent,
            device.clone(),
            config,
            37,
            Some(server.ca.clone()),
        )?;
        assert_eq!(configured.status()?.state, SessionState::AuthRequired);
    } // Drop the entire controller and original config before reopening.
    let reopened = AccountSession::reopen(&home.0, AgentId::new_v4(), device.clone())?
        .ok_or("missing profile")?;
    let profile = reopened.profile();
    assert_eq!(
        profile.config.stun_servers(),
        ["stun-synthetic.invalid:9911"]
    );
    assert_eq!(profile.config.client_id(), "persisted-custom-client");
    assert_eq!(profile.revision, 37);
    assert_eq!(profile.custom_ca_der.as_deref(), Some(server.ca.as_slice()));
    assert_eq!(reopened.status()?.seal_agent_id, agent);
    assert_eq!(
        server.counts()?,
        (0, 0, 0),
        "reopen is offline, including before login"
    );
    assert_eq!(
        AccountSession::reopen(&home.0, agent, device.clone()).err(),
        Some(SessionError::Busy)
    );
    server.edit(|s| s.userinfo_fails = true)?;
    assert!(login(&reopened).await.is_err());
    assert_eq!(reopened.status()?.state, SessionState::PendingVerification);
    drop(profile);
    drop(reopened);
    server.edit(|s| s.userinfo_fails = false)?;
    let resumed =
        AccountSession::reopen(&home.0, AgentId::new_v4(), device)?.ok_or("missing profile")?;
    assert_eq!(server.counts()?, (1, 0, 1));
    let access = resumed.resume().await?;
    assert_eq!(
        access.metadata().authority,
        resumed.profile().config.authority_binding_digest()
    );
    assert_eq!(
        server.counts()?,
        (1, 0, 2),
        "saved CA verifies HTTPS and pending only resumes userinfo"
    );
    Ok(())
}

#[test]
fn a_login_at_the_retired_official_address_is_dropped_so_the_next_one_goes_to_the_new_one()
-> TestResult {
    let (home, device, agent) = (Home::new()?, device()?, AgentId::new_v4());
    let official = ControlPlaneConfig::official();
    let retired = ControlPlaneConfig::custom(
        "https://gleanit.plutokeating.beer",
        official.issuer(),
        official.client_id(),
        official.stun_servers(),
    )?;
    drop(AccountSession::open(
        &home.0,
        agent,
        device.clone(),
        retired,
        1,
        None,
    )?);
    assert!(AccountSession::reopen(&home.0, agent, device.clone())?.is_none());
    drop(AccountSession::open(
        &home.0,
        agent,
        device.clone(),
        official.clone(),
        1,
        None,
    )?);
    let session = AccountSession::reopen(&home.0, agent, device)?.ok_or("missing profile")?;
    assert_eq!(session.profile().config, official);
    Ok(())
}

#[test]
fn reopen_authenticates_configuration_before_any_login_and_refuses_explicit_changes() -> TestResult
{
    let (home, server, device, agent) =
        (Home::new()?, Issuer::new()?, device()?, AgentId::new_v4());
    drop(server.open(&home, agent, &device)?);
    let db = home.db()?;
    let original: String = db.query_row("SELECT profile FROM config", [], |r| r.get(0))?;
    for (key, value) in [
        ("authority", json!(vec![9; 32])),
        ("revision", json!(2)),
        ("version", json!(99)),
        ("stun_servers", json!(["changed-stun.invalid:3478"])),
        ("custom_ca_der", json!(null)),
    ] {
        let mut changed: serde_json::Value = serde_json::from_str(&original)?;
        changed[key] = value;
        db.execute("UPDATE config SET profile=?1", [changed.to_string()])?;
        assert!(
            AccountSession::reopen(&home.0, agent, device.clone()).is_err(),
            "accepted {key}"
        );
    }
    db.execute("UPDATE config SET profile=?1", [original])?;
    let wrong = DeviceIdentity::from_seeds(device.device_id(), [18; 32], [29; 32])?;
    assert!(AccountSession::reopen(&home.0, agent, wrong).is_err());
    assert!(
        AccountSession::open(
            &home.0,
            agent,
            device.clone(),
            server.config.clone(),
            1,
            None
        )
        .is_err()
    );
    assert!(
        AccountSession::open(
            &home.0,
            agent,
            device.clone(),
            server.config.clone(),
            2,
            Some(server.ca.clone())
        )
        .is_err()
    );
    assert!(
        AccountSession::open(
            &home.0,
            agent,
            device.clone(),
            ControlPlaneConfig::official(),
            1,
            Some(server.ca.clone())
        )
        .is_err()
    );
    assert!(AccountSession::reopen(&home.0, agent, device)?.is_some());
    assert_eq!(server.counts()?, (0, 0, 0));
    Ok(())
}
