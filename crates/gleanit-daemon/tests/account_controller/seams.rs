//! Real-process lifecycle lock and daemon-owned adoption seams.
use super::*;

struct Process(Child);
impl Drop for Process {
    fn drop(&mut self) {
        if self.0.try_wait().ok().flatten().is_none() {
            let _ = self.0.kill();
        }
        let _ = self.0.wait();
    }
}
fn daemon(home: &Home) -> std::io::Result<Process> {
    let mut command = Command::new(
        std::env::var_os("GLEANIT_ACCOUNT_TEST_DAEMON")
            .unwrap_or_else(|| env!("CARGO_BIN_EXE_gleanitd").into()),
    );
    command.env_clear();
    for (key, value) in home.command(&[]).get_envs() {
        if let Some(value) = value {
            command.env(key, value);
        }
    }
    Ok(Process(
        command
            .arg("--home")
            .arg(&home.0)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()?,
    ))
}
fn ready(home: &Home) -> bool {
    wait_until(Duration::from_secs(5), || {
        gleanit_daemon::IpcClient::connect_from_home(&home.0)
            .ok()
            .flatten()
            .is_some()
    })
}

#[test]
fn independent_daemons_contend_on_one_private_home_lock() -> TestResult {
    let home = Home::new()?;
    let _first = daemon(&home)?;
    assert!(ready(&home));
    let mut second = daemon(&home)?;
    assert!(wait_until(Duration::from_secs(2), || second
        .0
        .try_wait()
        .ok()
        .flatten()
        .is_some()));
    assert!(!second.0.wait()?.success());
    assert!(home.0.join("daemon.lock").is_file());
    assert!(!home.0.join("spine/daemon.lock").exists());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(home.0.join("daemon.lock"))?
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
    }
    Ok(())
}

#[test]
fn repeated_shutdown_and_drop_cannot_remove_successor_runtime_files() -> TestResult {
    let home = Home::new()?;
    let mut config = gleanit_daemon::DaemonConfig::new_with_witness_mode(
        home.0.clone(),
        gleanit_daemon::registry_lease::WitnessMode::Disabled,
    );
    config.discovery_search_paths = Some(vec![]);
    let mut old = gleanit_daemon::GleanItDaemon::start(config)?;
    old.shutdown()?;
    let mut successor = daemon(&home)?;
    assert!(ready(&home));
    let info = fs::read(home.0.join("run/daemon.json"))?;
    let token = fs::read(home.0.join("run/daemon.token"))?;
    old.shutdown()?;
    drop(old);
    assert!(successor.0.try_wait()?.is_none());
    assert_eq!(fs::read(home.0.join("run/daemon.json"))?, info);
    assert_eq!(fs::read(home.0.join("run/daemon.token"))?, token);
    #[cfg(unix)]
    assert!(home.0.join("run/daemon.sock").exists());
    assert!(
        ready(&home),
        "old handle made the live successor unreachable"
    );
    Ok(())
}

#[test]
fn shutdown_drains_incomplete_ipc_and_gateway_connections_before_releasing_home() -> TestResult {
    use std::{
        io::{Read, Write},
        net::TcpStream,
    };
    let home = Home::new()?;
    let mut config = gleanit_daemon::DaemonConfig::new_with_witness_mode(
        home.0.clone(),
        gleanit_daemon::registry_lease::WitnessMode::Disabled,
    );
    config.discovery_search_paths = Some(vec![]);
    let mut handle = gleanit_daemon::GleanItDaemon::start(config)?;
    let mut ipc = TcpStream::connect(handle.runtime_info().ipc_http_addr)?;
    let mut gateway = TcpStream::connect(handle.runtime_info().gateway_addr)?;
    ipc.write_all(b"G")?;
    gateway.write_all(b"G")?;
    // Both requests remain incomplete. The harness unit test additionally
    // waits for the real worker reference, without a scheduling sleep.
    handle.shutdown()?;
    for (name, stream) in [("IPC", &mut ipc), ("gateway", &mut gateway)] {
        stream.set_read_timeout(Some(Duration::from_millis(300)))?;
        let mut bytes = Vec::new();
        let closed = match stream.read_to_end(&mut bytes) {
            Ok(_) => true,
            Err(e) => matches!(
                e.kind(),
                std::io::ErrorKind::ConnectionReset | std::io::ErrorKind::ConnectionAborted
            ),
        };
        let _ = stream.shutdown(std::net::Shutdown::Both);
        assert!(
            closed,
            "{name} worker survived successful shutdown and home unlock"
        );
    }
    Ok(())
}

#[cfg(target_os = "linux")]
#[test]
fn syscall_paused_shutdown_keeps_home_locked_through_sqlite_close_and_run_cleanup() -> TestResult {
    use gleanit_daemon::{DaemonRuntimeInfo, IpcClient, IpcRequest};
    let home = Home::new()?;
    assert!(home.cli(&["up"])?.status.success());
    assert!(home.cli(&["down"])?.status.success());
    let launch = |log: &PathBuf, injection: Option<&str>| -> std::io::Result<Process> {
        let mut cmd = Command::new("strace");
        cmd.env_clear();
        for (key, value) in home.command(&[]).get_envs() {
            if let Some(value) = value {
                cmd.env(key, value);
            }
        }
        cmd.args(["-f", "-yy", "-e", "trace=close,unlink,unlinkat", "-o"])
            .arg(log);
        if let Some(injection) = injection {
            cmd.arg("-e").arg(injection);
        }
        cmd.arg(
            std::env::var_os("GLEANIT_ACCOUNT_TEST_DAEMON")
                .unwrap_or_else(|| env!("CARGO_BIN_EXE_gleanitd").into()),
        )
        .arg("--home")
        .arg(&home.0)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
        Ok(Process(cmd.spawn()?))
    };
    let stop = || -> TestResult {
        let client = IpcClient::connect_from_home(&home.0)?.ok_or("daemon")?;
        client.call(&IpcRequest::Shutdown)?;
        Ok(())
    };
    let info = || -> Result<DaemonRuntimeInfo, Box<dyn std::error::Error>> {
        Ok(serde_json::from_slice(&fs::read(
            home.0.join("run/daemon.json"),
        )?)?)
    };
    let traces = std::env::var_os("GLEANIT_ACCOUNT_TEST_TRACE_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| home.0.clone());
    fs::create_dir_all(&traces)?;
    let calibration = traces.join("shutdown-calibration.log");
    let mut traced = launch(&calibration, None)?;
    assert!(ready(&home));
    let pid = info()?.pid.to_string();
    stop()?;
    assert!(traced.0.wait()?.success());
    let trace = fs::read_to_string(calibration)?;
    // Counts are calibrated for this actual executable and initialized home,
    // separately for the main thread; no hard-coded fd/syscall occurrence.
    let main: Vec<_> = trace
        .lines()
        .filter_map(|line| line.strip_prefix(&pid))
        .map(str::trim_start)
        .collect();
    let db = format!("{}>", home.0.join("spine/spine.sqlite").display());
    let json = home
        .0
        .join("run/daemon.json")
        .to_string_lossy()
        .into_owned();
    for (syscall, target) in [("close", db.as_str()), ("unlink", json.as_str())] {
        let occurrence = main
            .iter()
            .filter(|line| line.starts_with(&format!("{syscall}(")))
            .position(|line| line.contains(target))
            .ok_or("shutdown syscall missing")?
            + 1;
        let log = traces.join(format!("shutdown-{syscall}-pause.log"));
        let injection = format!("inject={syscall}:delay_enter=2s:when={occurrence}");
        let mut old = launch(&log, Some(&injection))?;
        assert!(ready(&home));
        let old_pid = info()?.pid.to_string();
        stop()?;
        let entered = wait_until(Duration::from_secs(1), || {
            fs::read_to_string(&log).is_ok_and(|trace| {
                trace.lines().any(|line| {
                    line.strip_prefix(&old_pid).is_some_and(|line| {
                        let line = line.trim_start();
                        line.starts_with(&format!("{syscall}("))
                            && line.contains(target)
                            && !line.contains(" = ")
                    })
                })
            })
        });
        let mut challenger = daemon(&home)?;
        let rejected = wait_until(Duration::from_millis(700), || {
            challenger.0.try_wait().ok().flatten().is_some()
        });
        if !rejected {
            challenger.0.kill()?;
        }
        let challenger_status = challenger.0.wait()?;
        assert!(old.0.wait()?.success());
        assert!(
            entered,
            "did not pause at the intended real shutdown syscall"
        );
        assert!(
            rejected && !challenger_status.success(),
            "a second process entered before {syscall} completed"
        );
        let completed = fs::read_to_string(&log)?;
        let release = completed
            .lines()
            .position(|line| {
                line.contains("close(")
                    && line.contains(&format!("{}>", home.0.join("daemon.lock").display()))
            })
            .ok_or("lock close missing")?;
        let cleanup = completed
            .lines()
            .position(|line| line.contains("unlink(") && line.contains(&json))
            .ok_or("run cleanup missing")?;
        let db_close = completed
            .lines()
            .position(|line| line.contains("close(") && line.contains(&db))
            .ok_or("SQLite close missing")?;
        assert!(
            release > cleanup && release > db_close,
            "home lock was not the last lifetime step"
        );
        let mut successor = daemon(&home)?;
        assert!(ready(&home));
        assert_eq!(info()?.pid, successor.0.id());
        assert!(home.cli(&["down"])?.status.success());
        assert!(successor.0.wait()?.success());
    }
    Ok(())
}

#[test]
fn moving_spine_cannot_admit_a_second_daemon_and_process_exit_releases_home_lock() -> TestResult {
    let home = Home::new()?;
    let mut first = daemon(&home)?;
    assert!(ready(&home));
    let keys = fs::read(home.0.join("identity/keys.json"))?;
    // Fault-inject the same directory rename as the adoption boundary. No
    // second writer may enter while the original process owns the home guard.
    let moved = home.0.join("moved-spine");
    fs::rename(home.0.join("spine"), &moved)?;
    let mut second = daemon(&home)?;
    let rejected = wait_until(Duration::from_secs(2), || {
        second.0.try_wait().ok().flatten().is_some()
    });
    if !rejected {
        second.0.kill()?;
    }
    let second_status = second.0.wait()?;
    first.0.kill()?;
    first.0.wait()?;
    if home.0.join("spine").exists() {
        fs::remove_dir_all(home.0.join("spine"))?;
    }
    fs::rename(moved, home.0.join("spine"))?;
    assert!(
        rejected && !second_status.success(),
        "renaming spine admitted a concurrent writer"
    );
    // The lock file deliberately remains; only the OS process lock is released.
    assert!(home.0.join("daemon.lock").is_file());
    let _restarted = daemon(&home)?;
    assert!(ready(&home));
    assert_eq!(fs::read(home.0.join("identity/keys.json"))?, keys);
    Ok(())
}

#[test]
fn offline_writers_use_the_same_home_process_lock() -> TestResult {
    use gleanit_daemon::{
        export_offline_or_via_ipc, import_v1_offline_or_via_ipc, restore_offline,
    };
    let home = Home::new()?;
    let file = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(home.0.join("daemon.lock"))?;
    file.try_lock()?;
    let zip = home.0.join("absent.zip");
    let errors = [
        export_offline_or_via_ipc(
            &home.0,
            &zip,
            gleanit_spine::ZipExportOptions {
                include_spine_packs: false,
            },
            None,
        )
        .err(),
        import_v1_offline_or_via_ipc(&home.0, &home.0.join("notes"), &[]).err(),
        restore_offline(&home.0, &zip, "fixture-passphrase").err(),
    ];
    for error in errors {
        assert!(
            error
                .ok_or("writer unexpectedly acquired the home")?
                .to_string()
                .contains("daemon.lock")
        );
    }
    assert!(!home.0.join("identity").exists());
    assert!(!home.0.join("spine").exists());
    Ok(())
}

#[test]
fn durable_adoption_commit_gates_existing_pin_on_real_daemon_restart_and_explicit_retry()
-> TestResult {
    use gleanit_crypto::{AccountRootKey, DeviceIdentity, EpochKey, hex_decode_fixed};
    use gleanit_daemon::{
        account_session::AccountSession,
        pair_adopt::{
            AdoptionGate, adoption_gate, prepare_adoption, recover_adoption_commit, resume_adoption,
        },
    };
    use gleanit_fabric::{
        metadata::EnrollmentRequest,
        registry_witness::{RegistryPinStore, RegistryWitness},
    };
    use std::sync::Arc;
    let service = Fixture::new()?;
    let source = Home::new()?;
    let recipient = Home::new()?;
    assert!(source.cli(&["up"])?.status.success());
    assert_eq!(
        successful(service.login(&source)?)?["state"],
        "registry_active"
    );
    let source_info = successful(source.cli(&["status", "--json"])?)?;
    assert!(recipient.cli(&["up"])?.status.success());
    assert_eq!(
        successful(service.login(&recipient)?)?["state"],
        "pairing_required"
    );
    let recipient_info = successful(recipient.cli(&["status", "--json"])?)?;
    assert!(source.cli(&["down"])?.status.success());
    assert!(recipient.cli(&["down"])?.status.success());
    let device = |home: &Home, id| -> Result<DeviceIdentity, Box<dyn std::error::Error>> {
        let keys: serde_json::Value =
            serde_json::from_slice(&fs::read(home.0.join("identity/keys.json"))?)?;
        Ok(DeviceIdentity::from_seeds(
            id,
            hex_decode_fixed::<32>("fixture ed", keys["ed25519_seed_hex"].as_str().ok_or("ed")?)?,
            hex_decode_fixed::<32>("fixture xw", keys["xwing_seed_hex"].as_str().ok_or("xw")?)?,
        )?)
    };
    let sender = device(
        &source,
        source_info["device_id"].as_str().ok_or("device")?.parse()?,
    )?;
    let receiver = device(
        &recipient,
        recipient_info["device_id"]
            .as_str()
            .ok_or("device")?
            .parse()?,
    )?;
    let source_agent = source_info["agent_id"].as_str().ok_or("agent")?.parse()?;
    let original_recipient = recipient_info["agent_id"]
        .as_str()
        .ok_or("agent")?
        .parse()?;
    let source_lock = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(source.0.join("daemon.lock"))?;
    source_lock.try_lock()?;
    let account =
        AccountSession::reopen(&source.0, source_agent, sender.clone())?.ok_or("source account")?;
    let profile = account.profile();
    let subject = account.status()?.subject_hash.ok_or("verified owner")?;
    let keys: serde_json::Value =
        serde_json::from_slice(&fs::read(source.0.join("identity/keys.json"))?)?;
    let root = AccountRootKey::from_bytes(hex_decode_fixed::<32>(
        "fixture root",
        keys["root_key_hex"].as_str().ok_or("root")?,
    )?);
    let root_public = root.verifying_key_bytes()?;
    let pair = adoption_fixture_for(
        &receiver,
        profile.config.authority_binding_digest(),
        subject,
        TargetOrigin {
            agent: source_agent,
            root,
            device: sender.clone(),
            epoch1: EpochKey::from_bytes(hex_decode_fixed::<32>(
                "fixture epoch1",
                keys["epoch1_key_hex"].as_str().ok_or("epoch1")?,
            )?),
        },
    )?;
    let enrolled: EnrollmentRequest =
        serde_json::from_slice(&fs::read(source.0.join("fabric/enrollment.json"))?)?;
    assert_eq!(pair.entries[0], enrolled.genesis);
    // Append actual root-signed changes through production HTTPS Registry using
    // the verified source session, never an injected token or locator.
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    tokio::task::LocalSet::new().block_on(&runtime, async {
        let access = account.access().await?;
        let registry = RegistryWitness::with_ca(
            &profile.config,
            subject,
            source_agent,
            sender,
            root_public,
            1,
            access.access_token().into(),
            Arc::new(account.pin_store()?),
            profile.custom_ca_der.as_deref(),
        )?;
        registry.update_access(access.metadata(), access.access_token())?;
        for entry in pair.entries.iter().skip(1) {
            registry.refresh_roster().await?;
            registry.append_exact(&serde_json::to_vec(entry)?).await?;
        }
        Ok::<(), Box<dyn std::error::Error>>(())
    })?;
    drop(runtime);
    drop(account);
    drop(source_lock);
    let lock = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(recipient.0.join("daemon.lock"))?;
    lock.try_lock()?;
    let account = AccountSession::reopen(&recipient.0, original_recipient, receiver)?
        .ok_or("recipient account")?;
    prepare_adoption(&recipient.0, &pair.confirmed, pair.pages)?;
    resume_adoption(&recipient.0)?;
    fs::write(
        recipient.0.join("fabric/peer_adoption.json.fail"),
        "fail durable Committed write after pin",
    )?;
    assert!(recover_adoption_commit(&recipient.0, &account).is_err());
    assert!(
        account.pin_store()?.load(&subject, source_agent).is_ok(),
        "fixture must reach the real durable pin-before-journal window"
    );
    assert!(matches!(
        adoption_gate(&recipient.0)?,
        AdoptionGate::Pending(_)
    ));
    drop(account);
    drop(lock);
    let leases = service.counts()?["leases"].as_u64().ok_or("leases")?;
    assert!(recipient.cli(&["up"])?.status.success());
    let blocked = successful(recipient.cli(&["login", "--refresh", "--json"])?)?;
    std::thread::sleep(Duration::from_millis(5500));
    assert_eq!(
        service.counts()?["leases"],
        leases,
        "a persisted pin bypassed the uncommitted adoption journal"
    );
    assert_eq!(blocked["state"], "adoption_awaiting_pin");
    assert!(matches!(
        adoption_gate(&recipient.0)?,
        AdoptionGate::Pending(_)
    ));
    let recovered = successful(recipient.cli(&["login", "--retry", "--json"])?)?;
    assert_eq!(recovered["state"], "registry_active");
    assert!(matches!(
        adoption_gate(&recipient.0)?,
        AdoptionGate::Committed(_)
    ));
    assert!(service.counts()?["leases"].as_u64().ok_or("leases")? > leases);
    assert_eq!(
        service.counts()?["enroll"],
        1,
        "recovery must not enroll/Add again"
    );
    Ok(())
}

struct AdoptionFixture {
    _source: Home,
    confirmed: gleanit_daemon::pair_adopt::ConfirmedPair,
    pages: gleanit_daemon::pair_adopt::PairMaterials,
    target: gleanit_types::AgentId,
    log: Vec<gleanit_crypto::SignedMembershipChange>,
    entries: Vec<gleanit_crypto::roster::RosterEntry>,
}
struct TargetOrigin {
    agent: gleanit_types::AgentId,
    root: gleanit_crypto::AccountRootKey,
    device: gleanit_crypto::DeviceIdentity,
    epoch1: gleanit_crypto::EpochKey,
}

/// Use the real signed roster, pairing DTOs and recipient-bound page builder.
/// No private journal/identity representation is recreated in this fixture.
fn adoption_fixture(
    recipient: &gleanit_crypto::DeviceIdentity,
    authority: [u8; 32],
) -> Result<AdoptionFixture, Box<dyn std::error::Error>> {
    adoption_fixture_for(
        recipient,
        authority,
        [0x45; 32],
        TargetOrigin {
            agent: gleanit_types::AgentId::new_v4(),
            root: gleanit_crypto::AccountRootKey::generate()?,
            device: gleanit_crypto::DeviceIdentity::generate(gleanit_types::DeviceId::new_v4())?,
            epoch1: gleanit_crypto::EpochKey::generate()?,
        },
    )
}
fn adoption_fixture_for(
    recipient: &gleanit_crypto::DeviceIdentity,
    authority: [u8; 32],
    subject: [u8; 32],
    origin: TargetOrigin,
) -> Result<AdoptionFixture, Box<dyn std::error::Error>> {
    use gleanit_crypto::{
        DeviceIdentity, EpochKeyRing,
        roster::{Checkpoint, RosterEntry, verify_prefix},
    };
    use gleanit_daemon::{
        fabric::peer_engine::BoundMaterial,
        pair_adopt::{ConfirmedPair, PairApproval, PairMaterials},
        peer_key_material::{ApprovedPair, PageBuilder, prepare_pair_root},
    };
    use gleanit_fabric::{
        metadata::{PairJoin, PairStart, PairingResponse, PairingScope},
        peer_keys::{KeyKind, KeyRequest, KeyScope},
    };
    use gleanit_spine::{RusqliteWalStore, SpineEngine};
    use gleanit_types::{DeviceId, Epoch, HlcTimestamp};
    use std::collections::BTreeMap;
    let source = Home::new()?;
    let TargetOrigin {
        agent: target,
        root,
        device: sender,
        epoch1,
    } = origin;
    let removed = DeviceIdentity::generate(DeviceId::new_v4())?;
    let mut ring =
        EpochKeyRing::new_genesis_with_key(target, &root, sender.public_record(), epoch1)?;
    let mut entries = Vec::new();
    let mut head = Checkpoint::default();
    let mut append = |ring: &EpochKeyRing, change| -> Result<(), Box<dyn std::error::Error>> {
        entries.push(RosterEntry::sign(
            &root,
            &sender,
            ring.current_epoch_key().ok_or("current key")?,
            &subject,
            &head,
            change,
        )?);
        head = verify_prefix(
            &subject,
            target,
            &root.verifying_key_bytes()?,
            &head,
            &entries,
        )?
        .checkpoint;
        Ok(())
    };
    append(&ring, ring.membership_log()[0].clone())?;
    let add = ring.add_device(&root, removed.public_record())?;
    append(&ring, add)?;
    let (_, revoke) = ring.revoke_device(&root, removed.device_id())?;
    append(&ring, revoke)?;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_millis() as u64;
    let scope = PairingScope::new(authority, subject, target, "ca".repeat(32))?;
    let invitation = PairStart::new(
        &scope,
        &sender,
        &root.verifying_key_bytes()?,
        &Checkpoint::default(),
        &entries,
        now,
        now + 60_000,
        vec![],
        now,
    )?;
    let join = PairJoin::new(&scope, recipient, &invitation, now, vec![], now)?;
    let response = PairingResponse {
        start: invitation.clone(),
        join: Some(join),
    };
    let fingerprint = response.confirmation_fingerprint(&scope, now)?;
    let add = ring.add_device(&root, recipient.public_record())?;
    entries.push(RosterEntry::sign(
        &root,
        &sender,
        ring.current_epoch_key().ok_or("current key")?,
        &subject,
        &head,
        add,
    )?);
    head = verify_prefix(
        &subject,
        target,
        &root.verifying_key_bytes()?,
        &head,
        &entries,
    )?
    .checkpoint;
    let log = ring.membership_log().to_vec();
    ring = EpochKeyRing::restore_verified(
        target,
        root.verifying_key_bytes()?,
        &ring.active_devices().values().cloned().collect::<Vec<_>>(),
        log.clone(),
        BTreeMap::from([(
            Epoch::new(2),
            ring.current_epoch_key().ok_or("current key")?.clone(),
        )]),
    )?;
    assert!(ring.epoch_key(Epoch::new(1)).is_none());
    let spine = SpineEngine::new(
        target,
        sender.clone(),
        ring,
        HlcTimestamp::from_parts(now, 0, sender.device_id().hlc_node_tag()),
        RusqliteWalStore::open(&source.0.join("source.sqlite"))?,
    )?;
    let keys = KeyScope {
        authority,
        subject,
        agent_id: target,
        checkpoint: head.clone(),
    };
    let bound = BoundMaterial::from_spine(&spine, keys.clone(), entries.clone())?;
    let prepared = prepare_pair_root(
        &spine,
        bound.material(),
        ApprovedPair {
            scope: keys.clone(),
            pairing_id: scope.pairing_id.clone(),
            sender: sender.device_id(),
            recipient: recipient.public_record(),
        },
        &root,
    )?;
    let mut builder = PageBuilder::default();
    let mut page = |kind| -> Result<_, Box<dyn std::error::Error>> {
        let request = KeyRequest {
            kind,
            pairing_id: Some(scope.pairing_id.clone()),
            agent_id: target,
            sender_device_id: recipient.device_id(),
            recipient_device_id: sender.device_id(),
            checkpoint: head.clone(),
            snapshot_id: None,
            page_index: 0,
            cursor: None,
            limit: 64,
        };
        let mut page = builder.build(&spine, bound.material(), &keys, &request, Some(&prepared))?;
        page.sign(&keys, &sender)?;
        Ok(page)
    };
    let pages = PairMaterials {
        root: page(KeyKind::PairRoot)?,
        members: vec![page(KeyKind::Members)?],
        epochs: vec![page(KeyKind::Epochs)?],
    };
    let confirmed = ConfirmedPair::verify(
        PairApproval {
            scope,
            invitation,
            response,
            fingerprint,
            checkpoint: head,
            entries: entries.clone(),
        },
        authority,
        subject,
        now,
    )?;
    Ok(AdoptionFixture {
        _source: source,
        confirmed,
        pages,
        target,
        log,
        entries,
    })
}

#[test]
fn adoption_resume_before_initialization_preserves_device_account_and_missing_epoch1() -> TestResult
{
    use gleanit_crypto::{DeviceIdentity, hex_decode_fixed};
    use gleanit_daemon::{
        IpcClient, IpcRequest, IpcResponse,
        account_session::AccountSession,
        pair_adopt::{AdoptionPhase, advance_adoption, prepare_adoption},
    };
    use std::io::Read;
    // The same test binary is the isolated lifecycle owner. It exits by SIGKILL
    // after the real journal moved both directories, before target installation.
    if let Some(path) = std::env::var_os("GLEANIT_ACCOUNT_SEAM_WORKER") {
        let home = PathBuf::from(path);
        assert!(home.starts_with("/tmp/opencode"));
        let lock = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(home.join("daemon.lock"))?;
        lock.try_lock()?;
        while advance_adoption(&home)?.ok_or("journal missing")?.phase != AdoptionPhase::SpineMoved
        {
        }
        fs::write(home.join("seam-worker-ready"), "spine moved")?;
        let mut stop = String::new();
        std::io::stdin().read_to_string(&mut stop)?;
        return Ok(());
    }
    let home = Home::new()?;
    assert!(home.cli(&["up"])?.status.success());
    let client = IpcClient::connect_from_home(&home.0)?.ok_or("daemon")?;
    let info = successful(home.cli(&["status", "--json"])?)?;
    let original_agent = info["agent_id"].as_str().ok_or("agent")?.parse()?;
    let original_device = info["device_id"].as_str().ok_or("device")?.parse()?;
    assert!(matches!(
        client.call(&IpcRequest::Export {
            zip_path: home.0.join("original.zip"),
            include_sealed_spine: false,
            passphrase: Some("seam-fixture-passphrase".into())
        })?,
        IpcResponse::Ack { .. }
    ));
    assert!(home.cli(&["down"])?.status.success());
    let original_keys = fs::read(home.0.join("identity/keys.json"))?;
    let keys: serde_json::Value = serde_json::from_slice(&original_keys)?;
    assert!(keys["root_key_sealed"].is_object());
    let device = DeviceIdentity::from_seeds(
        original_device,
        hex_decode_fixed::<32>("fixture ed", keys["ed25519_seed_hex"].as_str().ok_or("ed")?)?,
        hex_decode_fixed::<32>("fixture xw", keys["xwing_seed_hex"].as_str().ok_or("xw")?)?,
    )?;
    let config = gleanit_fabric::ControlPlaneConfig::custom(
        "https://127.0.0.1:65530",
        "https://127.0.0.1:65530",
        "gleanit-runtime",
        "https://127.0.0.1:65530",
        7842,
    )?;
    let lock = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(home.0.join("daemon.lock"))?;
    lock.try_lock()?;
    // Only an offline synthetic profile; no login or issuer access occurs here.
    let account = AccountSession::open(
        &home.0,
        original_agent,
        device.clone(),
        config.clone(),
        1,
        None,
    )?;
    drop(account);
    let account_bytes = fs::read(home.0.join("fabric/account.sqlite"))?;
    let fixture = adoption_fixture(&device, config.authority_binding_digest())?;
    prepare_adoption(&home.0, &fixture.confirmed, fixture.pages.clone())?;
    drop(lock);
    let mut worker = Process(Command::new(std::env::current_exe()?).args(["--exact", "seams::adoption_resume_before_initialization_preserves_device_account_and_missing_epoch1", "--nocapture"])
        .env("GLEANIT_ACCOUNT_SEAM_WORKER", &home.0).stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::piped()).spawn()?);
    assert!(wait_until(Duration::from_secs(5), || home
        .0
        .join("seam-worker-ready")
        .exists()));
    assert!(!home.0.join("identity").exists());
    assert!(!home.0.join("spine").exists());
    let journal = fs::read(home.0.join("fabric/peer_adoption.json"))?;
    let mut second = daemon(&home)?;
    assert!(wait_until(Duration::from_secs(2), || second
        .0
        .try_wait()
        .ok()
        .flatten()
        .is_some()));
    assert!(!second.0.wait()?.success());
    let mut denied = String::new();
    second
        .0
        .stderr
        .take()
        .ok_or("stderr")?
        .read_to_string(&mut denied)?;
    assert!(denied.contains("daemon.lock"));
    assert_eq!(fs::read(home.0.join("fabric/peer_adoption.json"))?, journal);
    assert_eq!(
        fs::read(home.0.join("fabric/account.sqlite"))?,
        account_bytes
    );
    worker.0.kill()?;
    worker.0.wait()?;
    assert!(home.0.join("daemon.lock").is_file());
    let up = home.cli(&["up"])?;
    assert!(
        up.status.success(),
        "{}",
        String::from_utf8_lossy(&up.stderr)
    );
    let status = successful(home.cli(&["status", "--json"])?)?;
    assert_eq!(status["agent_id"], fixture.target.to_string());
    assert_eq!(status["device_id"], original_device.to_string());
    assert_eq!(status["epoch"], 2);
    assert_eq!(
        status["spine_events_count"], 0,
        "startup must not manufacture a target baseline"
    );
    assert!(home.0.join("identity/adopting_from_pairing").is_file());
    let installed: serde_json::Value =
        serde_json::from_slice(&fs::read(home.0.join("identity/keys.json"))?)?;
    assert!(installed.get("epoch1_key_hex").is_none());
    assert_eq!(installed["ed25519_seed_hex"], keys["ed25519_seed_hex"]);
    assert_eq!(installed["xwing_seed_hex"], keys["xwing_seed_hex"]);
    let membership: serde_json::Value =
        serde_json::from_slice(&fs::read(home.0.join("fabric/membership_state.json"))?)?;
    assert_eq!(
        membership["membership_log"],
        serde_json::to_value(&fixture.log)?
    );
    assert_eq!(
        fs::read(home.0.join(format!(
            "before-pairing-{}/identity/keys.json",
            "ca".repeat(32)
        )))?,
        original_keys
    );
    assert!(home.cli(&["down"])?.status.success());
    let account = AccountSession::reopen(&home.0, fixture.target, device)?.ok_or("account lost")?;
    assert_eq!(account.status()?.seal_agent_id, original_agent);
    assert_eq!(account.profile().config, config);
    drop(account);
    let db = rusqlite::Connection::open(home.0.join("fabric/account.sqlite"))?;
    assert_eq!(
        db.query_row("SELECT count(*) FROM pins", [], |r| r.get::<_, i64>(0))?,
        0,
        "startup must not self-authorize a pin"
    );
    drop(db);
    assert!(home.cli(&["up"])?.status.success());
    assert_eq!(successful(home.cli(&["status", "--json"])?)?["epoch"], 2);
    Ok(())
}
