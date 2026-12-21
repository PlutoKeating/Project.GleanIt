use super::*;
use gleanit_daemon::{
    pair_adopt::{ConfirmedPair, PairApproval, PairMaterials, validate_pair_materials},
    peer_key_material::{ApprovedPair, PageBuilder, prepare_pair_root},
};
use gleanit_fabric::{
    metadata::{PairJoin, PairStart, PairingResponse, PairingScope},
    peer_keys::{KeyKind, KeyRequest},
};
use gleanit_types::Epoch;
use std::collections::BTreeMap;

fn offline_config(home: &std::path::Path) -> gleanit_daemon::DaemonConfig {
    let mut config = gleanit_daemon::DaemonConfig::new_with_witness_mode(
        home.to_path_buf(),
        gleanit_daemon::registry_lease::WitnessMode::Disabled,
    );
    config.discovery_search_paths = Some(Vec::new());
    config
}
fn lock_home(home: &std::path::Path) -> Result<fs::File, Box<dyn Error>> {
    let file = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(home.join("daemon.lock"))?;
    file.try_lock()?;
    Ok(file)
}

struct PairFixture {
    _a_home: Home,
    _b_home: Home,
    a: Spine,
    root: AccountRootKey,
    b: Spine,
    approval: PairApproval,
    pages: PairMaterials,
}
pub(super) fn append_roster(
    a: &Spine,
    root: &AccountRootKey,
    scope: &mut KeyScope,
    entries: &mut Vec<RosterEntry>,
    change: gleanit_crypto::SignedMembershipChange,
) -> TestResult {
    entries.push(RosterEntry::sign(
        root,
        a.local_device(),
        a.epoch_ring().current_epoch_key().ok_or("key")?,
        &scope.subject,
        &scope.checkpoint,
        change,
    )?);
    scope.checkpoint = verify_prefix(
        &scope.subject,
        a.agent_id(),
        &root.verifying_key_bytes()?,
        &scope.checkpoint,
        entries,
    )?
    .checkpoint;
    Ok(())
}
fn fixture() -> Result<PairFixture, Box<dyn Error>> {
    fixture_at(
        Home::new()?,
        DeviceIdentity::generate(DeviceId::new_v4())?,
        1_000,
    )
}
fn fixture_at(bh: Home, device: DeviceIdentity, now: u64) -> Result<PairFixture, Box<dyn Error>> {
    fixture_bound(bh, device, now, [1; 32], [2; 32])
}
fn fixture_bound(
    bh: Home,
    device: DeviceIdentity,
    now: u64,
    authority: [u8; 32],
    subject: [u8; 32],
) -> Result<PairFixture, Box<dyn Error>> {
    let ah = Home::new()?;
    let (mut a, root, mut scope, mut entries) =
        source_device_subject(&ah, DeviceIdentity::generate(DeviceId::new_v4())?, subject)?;
    scope.authority = authority;
    let (b, _, _, _) = source_device(&bh, device)?;
    let removed = DeviceIdentity::generate(DeviceId::new_v4())?;
    let change = a
        .epoch_ring_mut()
        .add_device(&root, removed.public_record())?;
    append_roster(&a, &root, &mut scope, &mut entries, change)?;
    let (_, change) = a
        .epoch_ring_mut()
        .revoke_device(&root, removed.device_id())?;
    append_roster(&a, &root, &mut scope, &mut entries, change)?;
    let pairing_scope = PairingScope::new(
        scope.authority,
        scope.subject,
        a.agent_id(),
        "ac".repeat(32),
    )?;
    let invitation = PairStart::new(
        &pairing_scope,
        a.local_device(),
        &root.verifying_key_bytes()?,
        &Checkpoint::default(),
        &entries,
        now,
        now + 60_000,
        vec![],
        now,
    )?;
    let join = PairJoin::new(
        &pairing_scope,
        b.local_device(),
        &invitation,
        now,
        vec![],
        now,
    )?;
    let response = PairingResponse {
        start: invitation.clone(),
        join: Some(join),
    };
    let fingerprint = response.confirmation_fingerprint(&pairing_scope, now)?;
    let change = a
        .epoch_ring_mut()
        .add_device(&root, b.local_device().public_record())?;
    append_roster(&a, &root, &mut scope, &mut entries, change)?;
    let current = a.epoch_ring().current_epoch();
    *a.epoch_ring_mut() = EpochKeyRing::restore_verified(
        a.agent_id(),
        root.verifying_key_bytes()?,
        &a.epoch_ring()
            .active_devices()
            .values()
            .cloned()
            .collect::<Vec<_>>(),
        a.epoch_ring().membership_log().to_vec(),
        BTreeMap::from([(
            current,
            a.epoch_ring().current_epoch_key().ok_or("key")?.clone(),
        )]),
    )?;
    let bound = BoundMaterial::from_spine(&a, scope.clone(), entries.clone())?;
    let prepared = prepare_pair_root(
        &a,
        bound.material(),
        ApprovedPair {
            scope: scope.clone(),
            pairing_id: pairing_scope.pairing_id.clone(),
            sender: a.local_device().device_id(),
            recipient: b.local_device().public_record(),
        },
        &root,
    )?;
    let mut builder = PageBuilder::default();
    let mut page = |kind| -> Result<_, Box<dyn Error>> {
        let request = KeyRequest {
            kind,
            pairing_id: Some(pairing_scope.pairing_id.clone()),
            agent_id: a.agent_id(),
            sender_device_id: b.local_device().device_id(),
            recipient_device_id: a.local_device().device_id(),
            checkpoint: scope.checkpoint.clone(),
            snapshot_id: None,
            page_index: 0,
            cursor: None,
            limit: 64,
        };
        let mut page = builder.build(&a, bound.material(), &scope, &request, Some(&prepared))?;
        page.sign(&scope, a.local_device())?;
        Ok(page)
    };
    let pages = PairMaterials {
        root: page(KeyKind::PairRoot)?,
        members: vec![page(KeyKind::Members)?],
        epochs: vec![page(KeyKind::Epochs)?],
    };
    let approval = PairApproval {
        scope: pairing_scope,
        invitation,
        response,
        fingerprint,
        checkpoint: scope.checkpoint,
        entries,
    };
    Ok(PairFixture {
        _a_home: ah,
        _b_home: bh,
        a,
        root,
        b,
        approval,
        pages,
    })
}

#[test]
fn adoption_rejects_wrong_root_commitment_missing_member_and_revocation() -> TestResult {
    use gleanit_crypto::seal_for_device;
    use gleanit_fabric::peer_keys::{KeyItem, SecretItem};
    let mut f = fixture()?;
    let pair = ConfirmedPair::verify(f.approval.clone(), [1; 32], [2; 32], 1_002)?;
    let scope = pair.scope();
    let mut pages = f.pages.clone();
    let name = format!("pair/{}/root", pair.pairing_id());
    pages.root.items = vec![KeyItem::Secret(SecretItem {
        name: name.clone(),
        sealed: seal_for_device(
            scope.agent_id,
            &f.b.local_device().public_record(),
            &name,
            &[91; 32],
        )?
        .into(),
    })];
    pages.root.sign(&scope, f.a.local_device())?;
    assert!(validate_pair_materials(&pair, f.b.local_device(), &pages).is_err());
    let mut pages = f.pages.clone();
    pages.epochs[0].items = vec![KeyItem::Epoch {
        epoch: 2,
        sealed: seal_for_device(
            scope.agent_id,
            &f.b.local_device().public_record(),
            "epoch-key/2",
            &[92; 32],
        )?
        .into(),
    }];
    pages.epochs[0].sign(&scope, f.a.local_device())?;
    assert!(validate_pair_materials(&pair, f.b.local_device(), &pages).is_err());
    let mut pages = f.pages.clone();
    pages.members[0].items.pop();
    pages.members[0].sign(&scope, f.a.local_device())?;
    assert!(validate_pair_materials(&pair, f.b.local_device(), &pages).is_err());
    let (_, change) =
        f.a.epoch_ring_mut()
            .revoke_device(&f.root, f.b.local_device().device_id())?;
    let mut scope = scope;
    append_roster(&f.a, &f.root, &mut scope, &mut f.approval.entries, change)?;
    f.approval.checkpoint = scope.checkpoint;
    assert!(ConfirmedPair::verify(f.approval, [1; 32], [2; 32], 1_002).is_err());
    Ok(())
}

#[test]
fn disk_adoption_reopens_every_boundary_and_preserves_original_device_and_account() -> TestResult {
    use gleanit_crypto::hex_decode_fixed;
    use gleanit_daemon::{
        GleanItDaemon,
        pair_adopt::{AdoptionPhase, advance_adoption, prepare_adoption, resume_adoption},
    };
    let bh = Home::new()?;
    let mut daemon = GleanItDaemon::start(offline_config(&bh.0))?;
    let original_agent = daemon.runtime_info().agent_id;
    let original_device = daemon.runtime_info().device_id;
    daemon.shutdown()?;
    let home_lock = lock_home(&bh.0)?;
    let keys_path = bh.0.join("identity/keys.json");
    let original_keys = fs::read(&keys_path)?;
    let keys: serde_json::Value = serde_json::from_slice(&original_keys)?;
    let device = DeviceIdentity::from_seeds(
        original_device,
        hex_decode_fixed::<32>("test ed", keys["ed25519_seed_hex"].as_str().ok_or("ed")?)?,
        hex_decode_fixed::<32>("test xw", keys["xwing_seed_hex"].as_str().ok_or("xw")?)?,
    )?;
    // A genuine independent account database, initialized by its production owner.
    let account = gleanit_daemon::account_session::AccountSession::open(
        &bh.0,
        original_agent,
        device.clone(),
        gleanit_fabric::ControlPlaneConfig::official(),
        1,
        None,
    )?;
    drop(account);
    let account_bytes = fs::read(bh.0.join("fabric/account-v2.sqlite"))?;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_millis() as u64;
    let f = fixture_at(bh, device.clone(), now)?;
    let confirmed = ConfirmedPair::verify(f.approval.clone(), [1; 32], [2; 32], now)?;
    let home = &f._b_home.0;
    fs::write(
        home.join("fabric/peer_adoption.json.fail"),
        b"reject initial durable intent",
    )?;
    assert!(prepare_adoption(home, &confirmed, f.pages.clone()).is_err());
    assert_eq!(fs::read(&keys_path)?, original_keys);
    assert!(
        !home
            .join(format!("before-pairing-{}", f.approval.scope.pairing_id))
            .exists()
    );
    let mut phase = prepare_adoption(home, &confirmed, f.pages.clone())?.phase;
    let backup = home.join(format!("before-pairing-{}", f.approval.scope.pairing_id));
    let mut stages = 0;
    loop {
        assert!(
            GleanItDaemon::start(offline_config(home)).is_err(),
            "second instance must fail before touching a partial adoption"
        );
        if phase == AdoptionPhase::MembershipWritten {
            fs::write(
                home.join("identity/keys.json.fail"),
                b"reject first identity file",
            )?;
            assert!(advance_adoption(home).is_err());
            fs::write(
                home.join("identity/sovereign_state.json.fail"),
                b"reject second identity file",
            )?;
            assert!(advance_adoption(home).is_err());
            assert!(home.join("identity/keys.json").is_file());
            assert!(!home.join("identity/sovereign_state.json").exists());
        }
        fs::write(
            home.join("fabric/peer_adoption.json.fail"),
            b"fail next durable stage",
        )?;
        assert!(advance_adoption(home).is_err());
        let status = advance_adoption(home)?.ok_or("journal")?;
        phase = status.phase;
        stages += 1;
        if status.phase == AdoptionPhase::AwaitingPin {
            break;
        }
        assert!(stages < 12);
    }
    assert!(stages >= 5);
    assert_eq!(fs::read(backup.join("identity/keys.json"))?, original_keys);
    assert_eq!(
        fs::read(home.join("fabric/account-v2.sqlite"))?,
        account_bytes
    );
    let installed: serde_json::Value = serde_json::from_slice(&fs::read(&keys_path)?)?;
    assert_eq!(installed["ed25519_seed_hex"], keys["ed25519_seed_hex"]);
    assert_eq!(installed["xwing_seed_hex"], keys["xwing_seed_hex"]);
    assert!(
        installed["epoch1_key_hex"].is_null(),
        "adoption must not manufacture epoch1"
    );
    let original_spine = fs::read(backup.join("spine/spine.sqlite"))?;
    for _ in 0..3 {
        assert_eq!(
            resume_adoption(home)?.ok_or("journal")?.phase,
            AdoptionPhase::AwaitingPin
        );
    }
    assert_eq!(fs::read(backup.join("spine/spine.sqlite"))?, original_spine);
    assert!(home.join("identity/adopting_from_pairing").is_file());
    drop(home_lock);
    let mut restarted = GleanItDaemon::start(offline_config(home))?;
    assert_eq!(restarted.runtime_info().agent_id, f.a.agent_id());
    assert_eq!(restarted.runtime_info().device_id, original_device);
    restarted.shutdown()?;
    let db = RusqliteWalStore::open(&home.join("spine/spine.sqlite"))?;
    use gleanit_spine::MaterializedStore;
    assert_eq!(
        db.spine_event_count_and_heads(0)?.0,
        0,
        "no synthetic target baseline"
    );
    drop(db);
    let mut writer = GleanItDaemon::start(offline_config(home))?;
    let client = gleanit_daemon::IpcClient::from_runtime_info(
        writer.runtime_info(),
        writer.ipc_token().into(),
    );
    assert!(matches!(
        client.call(&gleanit_daemon::IpcRequest::SeaFocusSet { self_weight: 0.43 })?,
        gleanit_daemon::IpcResponse::SeaFocusSet(_)
    ));
    writer.shutdown()?;
    let db = RusqliteWalStore::open(&home.join("spine/spine.sqlite"))?;
    assert_eq!(
        db.list_device_events(original_device)?
            .last()
            .ok_or("new target write")?
            .header
            .epoch,
        2
    );
    Ok(())
}

#[test]
fn quic_adoption_pin_failure_blocks_ack_and_lost_ack_commit_is_reentrant() -> TestResult {
    use gleanit_crypto::hex_decode_fixed;
    use gleanit_daemon::{
        GleanItDaemon,
        account_session::AccountSession,
        fabric::peer_engine::{PeerEngine, install_pair_receiver, receive_pair},
        pair_adopt::{
            AdoptionGate, AdoptionPhase, acknowledge_adoption, adoption_gate, commit_adoption,
            prepare_adoption, recover_adoption_commit, resume_adoption,
        },
    };
    use gleanit_fabric::FabricNode;
    use std::sync::Arc;
    let bh = Home::new()?;
    let mut daemon = GleanItDaemon::start(offline_config(&bh.0))?;
    let agent = daemon.runtime_info().agent_id;
    let device_id = daemon.runtime_info().device_id;
    daemon.shutdown()?;
    let _home_lock = lock_home(&bh.0)?;
    let keys: serde_json::Value =
        serde_json::from_slice(&fs::read(bh.0.join("identity/keys.json"))?)?;
    let device = DeviceIdentity::from_seeds(
        device_id,
        hex_decode_fixed::<32>("test ed", keys["ed25519_seed_hex"].as_str().ok_or("ed")?)?,
        hex_decode_fixed::<32>("test xw", keys["xwing_seed_hex"].as_str().ok_or("xw")?)?,
    )?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    runtime.block_on(async {
        let issuer = super::registry::Registry::new()?;
        let account = issuer.login(&bh.0, agent, &device).await?;
        let access = account.access().await?;
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)?.as_millis() as u64;
        let f = fixture_bound(bh, device.clone(), now, access.authority(), access.subject_hash())?;
        let confirmed = ConfirmedPair::verify(f.approval.clone(), access.authority(), access.subject_hash(), now)?;
        let scope = confirmed.scope();
        let pairing = confirmed.pairing_id().to_string();
        let expires = f.approval.invitation.expires_at;
        let ad = f.a.local_device().clone();
        let an = FabricNode::bind(super::transport::config(&f.a), None).await?;
        let bn = FabricNode::bind(super::transport::config(&f.b), None).await?;
        let home = f._b_home.0.clone();
        let source_home = f._a_home.0.clone();
        let host = Arc::new(super::transport::Host::new(f.a));
        let engine = Arc::new(PeerEngine::for_account(source_home.clone(), host, &access, scope.checkpoint.clone(), f.approval.entries.clone())?);
        engine.install(&an)?;
        engine.prepare_root(&pairing, device.public_record(), expires, &f.root)?;
        install_pair_receiver(&bn, scope.clone())?;
        PeerEngine::permit(&an, &scope, &pairing, device.public_record(), expires)?;
        PeerEngine::permit(&bn, &scope, &pairing, ad.public_record(), expires)?;
        for node in [&an, &bn] { node.install_pairing_checkpoint(&pairing, f.root.verifying_key_bytes()?, &Checkpoint::default(), &f.approval.entries)?; }
        let received = receive_pair(&bn, an.endpoint_addr()?, &confirmed).await?;
        prepare_adoption(&home, &confirmed, received.materials.clone())?;
        let candidate = validate_pair_materials(&confirmed, &device, &received.materials)?;
        bn.shutdown().await; drop(received); drop(f.b);
        assert_eq!(resume_adoption(&home)?.ok_or("journal")?.phase, AdoptionPhase::AwaitingPin);
        let target = SpineEngine::new(scope.agent_id, device.clone(), candidate.ring().clone(), HlcTimestamp::from_parts(now, 0, device_id.hlc_node_tag()), RusqliteWalStore::open(&home.join("spine/spine.sqlite"))?)?;
        let target_node = FabricNode::bind(super::transport::config(&target), None).await?;
        install_pair_receiver(&target_node, scope.clone())?;
        PeerEngine::permit(&target_node, &scope, &pairing, ad.public_record(), expires)?;
        target_node.install_pairing_checkpoint(&pairing, f.root.verifying_key_bytes()?, &Checkpoint::default(), &f.approval.entries)?;
        let mut retried = receive_pair(&target_node, an.endpoint_addr()?, &confirmed).await?;
        drop(account);
        let account = AccountSession::reopen(&home, scope.agent_id, device.clone())?.ok_or("account")?;
        assert_eq!(account.status()?.seal_agent_id, agent);
        let db = rusqlite::Connection::open(home.join("fabric/account-v2.sqlite"))?;
        db.execute_batch("CREATE TRIGGER fail_peer_pin BEFORE INSERT ON pins BEGIN SELECT RAISE(ABORT, 'synthetic pin failure'); END;")?;
        assert!(acknowledge_adoption(&home, &account, &mut retried.root_channel, &retried.materials.root).await.is_err());
        assert_eq!(resume_adoption(&home)?.ok_or("journal")?.phase, AdoptionPhase::AwaitingPin);
        let delivery = source_home.join("fabric/peer_deliveries").join(format!("{pairing}.json"));
        assert!(!delivery.exists());
        db.execute_batch("DROP TRIGGER fail_peer_pin;")?;
        fs::write(home.join("fabric/peer_adoption.json.fail"), b"pin succeeds but Committed fails")?;
        assert!(commit_adoption(&home, &account).is_err());
        use gleanit_fabric::registry_witness::RegistryPinStore;
        assert_eq!(account.pin_store()?.load(&scope.subject, scope.agent_id)?, (f.root.verifying_key_bytes()?, scope.checkpoint.clone()));
        assert!(matches!(adoption_gate(&home)?, AdoptionGate::Pending(status) if status.phase == AdoptionPhase::AwaitingPin));
        assert!(!adoption_gate(&home)?.permits_normal_network());
        assert_eq!(resume_adoption(&home)?.ok_or("journal")?.phase, AdoptionPhase::AwaitingPin);
        fs::write(home.join("fabric/peer_adoption.json.fail"), b"commit recovery still cannot persist")?;
        assert!(recover_adoption_commit(&home, &account).is_err());
        assert!(!adoption_gate(&home)?.permits_normal_network());
        assert!(recover_adoption_commit(&home, &account)?.permits_normal_network());
        assert!(matches!(adoption_gate(&home)?, AdoptionGate::Committed(status) if status.phase == AdoptionPhase::Committed));
        let membership = fs::read(home.join("fabric/membership_state.json"))?;
        fs::write(home.join("fabric/peer_adoption.json.fail"), b"lose local ACK completion")?;
        assert!(acknowledge_adoption(&home, &account, &mut retried.root_channel, &retried.materials.root).await.is_err());
        assert!(delivery.is_file(), "peer recorded ACK before local journal failure");
        assert_eq!(resume_adoption(&home)?.ok_or("journal")?.phase, AdoptionPhase::Committed);
        assert_eq!(acknowledge_adoption(&home, &account, &mut retried.root_channel, &retried.materials.root).await?.phase, AdoptionPhase::Acked);
        assert_eq!(fs::read(home.join("fabric/membership_state.json"))?, membership);
        target_node.shutdown().await; an.shutdown().await;
        Ok::<(), Box<dyn Error>>(())
    })
}

#[test]
fn adoption_accepts_current_epoch_without_epoch_one_and_rejects_incomplete_material() -> TestResult
{
    let mut f = fixture()?;
    let confirmed = ConfirmedPair::verify(f.approval.clone(), [1; 32], [2; 32], 1_002)?;
    let candidate = validate_pair_materials(&confirmed, f.b.local_device(), &f.pages)?;
    assert_eq!(candidate.ring().current_epoch(), Epoch::new(2));
    assert!(candidate.ring().epoch_key(Epoch::new(1)).is_none());
    assert!(candidate.ring().current_epoch_key().is_some());
    f.pages.epochs.clear();
    assert!(validate_pair_materials(&confirmed, f.b.local_device(), &f.pages).is_err());
    Ok(())
}

fn restart_account_daemon(
    home: std::path::PathBuf,
) -> Result<
    (
        gleanit_daemon::DaemonStatus,
        gleanit_daemon::network_account::Status,
    ),
    Box<dyn Error>,
> {
    std::thread::spawn(move || -> Result<_, String> {
        use gleanit_daemon::{
            GleanItDaemon, IpcClient, IpcRequest, IpcResponse,
            network_account::{Command, Reply},
        };
        let mut config = gleanit_daemon::DaemonConfig::new(home);
        config.discovery_search_paths = Some(Vec::new());
        let mut daemon = GleanItDaemon::start(config).map_err(|e| e.to_string())?;
        let client = IpcClient::from_runtime_info(daemon.runtime_info(), daemon.ipc_token().into());
        let _ = client
            .call(&IpcRequest::Account(Command::Refresh))
            .map_err(|e| e.to_string())?;
        let IpcResponse::Status(status) = client
            .call(&IpcRequest::Status)
            .map_err(|e| e.to_string())?
        else {
            return Err("status reply".into());
        };
        let IpcResponse::Account(Reply::Status(account)) = client
            .call(&IpcRequest::Account(Command::Status))
            .map_err(|e| e.to_string())?
        else {
            return Err("account reply".into());
        };
        daemon.shutdown().map_err(|e| e.to_string())?;
        Ok((*status, account))
    })
    .join()
    .map_err(|_| "daemon restart thread panicked")?
    .map_err(Into::into)
}

#[test]
fn actual_daemon_restart_keeps_pin_without_committed_journal_network_restricted() -> TestResult {
    use gleanit_crypto::hex_decode_fixed;
    use gleanit_daemon::{
        GleanItDaemon,
        account_session::AccountSession,
        pair_adopt::{
            adoption_gate, commit_adoption, prepare_adoption, recover_adoption_commit,
            resume_adoption,
        },
    };
    let home = Home::new()?;
    let mut daemon = GleanItDaemon::start(offline_config(&home.0))?;
    let original = daemon.runtime_info().agent_id;
    let id = daemon.runtime_info().device_id;
    daemon.shutdown()?;
    let lock = lock_home(&home.0)?;
    let keys: serde_json::Value =
        serde_json::from_slice(&fs::read(home.0.join("identity/keys.json"))?)?;
    let device = DeviceIdentity::from_seeds(
        id,
        hex_decode_fixed::<32>("ed", keys["ed25519_seed_hex"].as_str().ok_or("ed")?)?,
        hex_decode_fixed::<32>("xw", keys["xwing_seed_hex"].as_str().ok_or("xw")?)?,
    )?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    runtime.block_on(async {
        let issuer = super::registry::Registry::new()?;
        let account = issuer.login(&home.0, original, &device).await?;
        let access = account.access().await?;
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)?.as_millis() as u64;
        let f = fixture_bound(home, device.clone(), now, access.authority(), access.subject_hash())?;
        let confirmed = ConfirmedPair::verify(f.approval.clone(), access.authority(), access.subject_hash(), now)?;
        let home = &f._b_home.0;
        *issuer.default_agent.lock().map_err(|_| "default")? = Some(serde_json::json!({"state":"registered","agent_id":f.a.agent_id(),"root_key_hex":gleanit_crypto::hex_encode(&f.root.verifying_key_bytes()?),"checkpoint":f.approval.checkpoint}));
        *issuer.body.lock().map_err(|_| "body")? = serde_json::json!({"height":f.approval.checkpoint.height,"tip":f.approval.checkpoint.tip,"witness_epoch":0,"entries":f.approval.entries,"freshness":"global_latest_unknown"});
        prepare_adoption(home, &confirmed, f.pages.clone())?;
        drop(f.b);
        resume_adoption(home)?;
        fs::write(home.join("fabric/peer_adoption.json.fail"), b"after actual pin write")?;
        assert!(commit_adoption(home, &account).is_err());
        drop(account); drop(lock);
        issuer.requests.lock().map_err(|_| "requests")?.clear();
        let (status, account_status) = restart_account_daemon(home.clone())?;
        assert_eq!(account_status.state, "adoption_awaiting_pin");
        assert!(account_status.roster_height.is_none());
        assert!(account_status.membership.is_none());
        assert!(!status.fabric.enabled);
        assert!(status.fabric.endpoint_id_hex.is_none());
        assert!(status.fabric.witness_epoch.is_none());
        let requests = issuer.requests.lock().map_err(|_| "requests")?.clone();
        assert!(requests.iter().any(|path| path == "/api/agents/default"));
        assert!(!requests.iter().any(|path| path.contains("/roster") || path.contains("/lease")), "pending gate admitted Registry/lease: {requests:?}");
        let lock = lock_home(home)?;
        assert!(!adoption_gate(home)?.permits_normal_network());
        let account = AccountSession::reopen(home, f.a.agent_id(), device)?.ok_or("account")?;
        assert!(recover_adoption_commit(home, &account)?.permits_normal_network());
        drop(account); drop(lock);
        issuer.requests.lock().map_err(|_| "requests")?.clear();
        let (_, admitted) = restart_account_daemon(home.clone())?;
        assert_eq!(admitted.membership.as_deref(), Some("registry_active"));
        assert!(issuer.requests.lock().map_err(|_| "requests")?.iter().any(|path| path.contains("/roster")), "Committed did not release the Registry gate");
        Ok::<(), Box<dyn Error>>(())
    })
}

#[test]
fn adoption_rejects_wrong_owner_expiry_fingerprint_and_device_replacement() -> TestResult {
    let f = fixture()?;
    assert!(ConfirmedPair::verify(f.approval.clone(), [8; 32], [2; 32], 1_002).is_err());
    assert!(ConfirmedPair::verify(f.approval.clone(), [1; 32], [8; 32], 1_002).is_err());
    assert!(ConfirmedPair::verify(f.approval.clone(), [1; 32], [2; 32], 61_000).is_err());
    let mut wrong = f.approval.clone();
    wrong.fingerprint = "ff".repeat(32);
    assert!(ConfirmedPair::verify(wrong, [1; 32], [2; 32], 1_002).is_err());
    let mut fork = f.approval.clone();
    fork.checkpoint.tip = "ff".repeat(32);
    assert!(ConfirmedPair::verify(fork, [1; 32], [2; 32], 1_002).is_err());
    let confirmed = ConfirmedPair::verify(f.approval, [1; 32], [2; 32], 1_002)?;
    let replacement = DeviceIdentity::generate(f.b.local_device().device_id())?;
    assert!(validate_pair_materials(&confirmed, &replacement, &f.pages).is_err());
    assert!(validate_pair_materials(&confirmed, f.a.local_device(), &f.pages).is_err());
    Ok(())
}

#[test]
fn lost_ack_extends_verified_roster_without_readding_or_replacing_identity() -> TestResult {
    ack_extension_scenario(false)
}

#[test]
fn ack_extension_rejects_installed_log_below_original_add_before_any_mutation() -> TestResult {
    ack_extension_scenario(true)
}

fn ack_extension_scenario(truncated_installation: bool) -> TestResult {
    use gleanit_crypto::hex_decode_fixed;
    use gleanit_daemon::{
        GleanItDaemon,
        fabric::peer_engine::{PeerEngine, install_pair_receiver, prove_pair_direct, receive_pair},
        pair_adopt::{
            AdoptionPhase, acknowledge_adoption, acknowledge_adoption_with_history,
            commit_adoption, prepare_adoption, resume_adoption,
        },
    };
    use gleanit_fabric::{
        FabricNode,
        peer_keys::{KeyKind, KeyRequest},
        registry_witness::RegistryPinStore,
    };
    use std::sync::Arc;
    let bh = Home::new()?;
    let mut daemon = GleanItDaemon::start(offline_config(&bh.0))?;
    let original_agent = daemon.runtime_info().agent_id;
    let device_id = daemon.runtime_info().device_id;
    daemon.shutdown()?;
    let _lock = lock_home(&bh.0)?;
    let keys: serde_json::Value =
        serde_json::from_slice(&fs::read(bh.0.join("identity/keys.json"))?)?;
    let device = DeviceIdentity::from_seeds(
        device_id,
        hex_decode_fixed::<32>("ed", keys["ed25519_seed_hex"].as_str().ok_or("ed")?)?,
        hex_decode_fixed::<32>("xw", keys["xwing_seed_hex"].as_str().ok_or("xw")?)?,
    )?;
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    rt.block_on(async {
        let issuer = super::registry::Registry::new()?;
        let account = issuer.login(&bh.0, original_agent, &device).await?;
        let access = account.access().await?;
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)?.as_millis() as u64;
        let f = fixture_bound(bh, device.clone(), now, access.authority(), access.subject_hash())?;
        let pair = ConfirmedPair::verify(f.approval.clone(), access.authority(), access.subject_hash(), now)?;
        let home = f._b_home.0.clone();
        let mut scope = pair.scope(); let original_cp = scope.checkpoint.clone();
        let sender = f.a.local_device().clone();
        let mut entries = f.approval.entries.clone();
        let cfg = super::transport::config(&f.a);
        let original_node = FabricNode::bind(super::transport::config(&f.b), None).await?;
        let host = Arc::new(super::transport::Host::new(f.a));
        let engine = Arc::new(PeerEngine::for_account(f._a_home.0.clone(), host.clone(), &access, scope.checkpoint.clone(), entries.clone())?);
        let an = FabricNode::bind(cfg, None).await?;
        engine.install(&an)?;
        engine.prepare_root(pair.pairing_id(), device.public_record(), pair.expires_at_ms(), &f.root)?;
        install_pair_receiver(&original_node, scope.clone())?;
        PeerEngine::permit(&an, &scope, pair.pairing_id(), device.public_record(), pair.expires_at_ms())?;
        PeerEngine::permit(&original_node, &scope, pair.pairing_id(), sender.public_record(), pair.expires_at_ms())?;
        for node in [&an,&original_node] { node.install_pairing_checkpoint(pair.pairing_id(), f.root.verifying_key_bytes()?, &Checkpoint::default(), &entries)?; }
        let received = receive_pair(&original_node, an.endpoint_addr()?, &pair).await?;
        let target_ring = validate_pair_materials(&pair, &device, &received.materials)?.ring().clone();
        let original_ciphertext = received.materials.root.items.clone();
        prepare_adoption(&home, &pair, received.materials)?;
        drop(received.root_channel);
        original_node.shutdown().await;
        drop(f.b);
        resume_adoption(&home)?;
        commit_adoption(&home, &account)?;
        let installed = fs::read(home.join("identity/keys.json"))?;
        let identity = fs::read(home.join("identity/sovereign_state.json"))?;
        let membership = fs::read(home.join("fabric/membership_state.json"))?;
        let account_rows = || -> Result<(String,String),Box<dyn Error>> {
            let db = rusqlite::Connection::open_with_flags(home.join("fabric/account-v2.sqlite"), rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
            Ok((db.query_row("SELECT json_array(profile,seal_agent_id,device,sealed_profile) FROM config",[],|r|r.get(0))?,
                db.query_row("SELECT json_array(state,generation,hex(owner),current,pending,operation) FROM session",[],|r|r.get(0))?))
        };
        let original_account_rows = account_rows()?;
        let backup = home.join(format!("before-pairing-{}",pair.pairing_id()));
        let old_spine = fs::read(backup.join("spine/spine.sqlite"))?;
        let target = SpineEngine::new(scope.agent_id, device.clone(), target_ring, HlcTimestamp::from_parts(now,0,device_id.hlc_node_tag()), RusqliteWalStore::open(&home.join("spine/spine.sqlite"))?)?;
        let bn = FabricNode::bind(super::transport::config(&target), None).await?;
        install_pair_receiver(&bn, scope.clone())?;
        PeerEngine::permit(&bn, &scope, pair.pairing_id(), sender.public_record(), pair.expires_at_ms())?;
        for node in [&an,&bn] { node.install_pairing_checkpoint(pair.pairing_id(), f.root.verifying_key_bytes()?, &Checkpoint::default(), &entries)?; }
        let mut received = receive_pair(&bn, an.endpoint_addr()?, &pair).await?;
        assert_eq!(received.materials.root.items, original_ciphertext);
        fs::write(home.join("fabric/peer_adoption.json.fail"), b"lose first ACK completion")?;
        assert!(acknowledge_adoption(&home,&account,&mut received.root_channel,&received.materials.root).await.is_err());
        assert_eq!(resume_adoption(&home)?.ok_or("journal")?.phase, AdoptionPhase::Committed);
        drop(received);
        let third_home = Home::new()?;
        let (third_spine, _, _, _) = source(&third_home)?;
        let third = third_spine.local_device().clone();
        let cn = FabricNode::bind(super::transport::config(&third_spine), None).await?;
        install_pair_receiver(&cn, scope.clone())?;
        let third_pairing = "ce".repeat(32);
        PeerEngine::permit(&an, &scope, &third_pairing, third.public_record(), pair.expires_at_ms())?;
        PeerEngine::permit(&cn, &scope, &third_pairing, sender.public_record(), pair.expires_at_ms())?;
        prove_pair_direct(&an, cn.endpoint_addr()?, &third.public_record()).await?;
        {
            let mut a = host.0.lock().map_err(|_| "source")?;
            let change = a.epoch_ring_mut().add_device(&f.root, third.public_record())?;
            append_roster(&a, &f.root, &mut scope, &mut entries, change)?;
            an.sync_membership(a.epoch_ring())?;
        }
        let add_count = entries.iter().filter(|e| e.change.op == gleanit_crypto::MemberOperation::AddDevice).count();
        engine.refresh(scope.clone(), entries.clone())?;
        engine.restore_root(pair.pairing_id(), device.public_record(), original_cp.clone())?;
        engine.install(&an)?; install_pair_receiver(&bn, scope.clone())?;
        PeerEngine::permit(&an, &scope, pair.pairing_id(), device.public_record(), pair.expires_at_ms())?;
        PeerEngine::permit(&bn, &scope, pair.pairing_id(), sender.public_record(), pair.expires_at_ms())?;
        for node in [&an,&bn] { node.install_pairing_checkpoint(pair.pairing_id(), f.root.verifying_key_bytes()?, &original_cp, &entries)?; }
        let mut channel = bn.open_peer_keys(an.endpoint_addr()?).await?;
        let page = channel.request(KeyRequest {kind:KeyKind::PairRoot, pairing_id:Some(pair.pairing_id().into()), agent_id:scope.agent_id, sender_device_id:device_id, recipient_device_id:sender.device_id(), checkpoint:scope.checkpoint.clone(), snapshot_id:None, page_index:0, cursor:None, limit:1}).await?;
        assert_eq!(page.items, original_ciphertext);
        assert!(acknowledge_adoption(&home,&account,&mut channel,&page).await.is_err(), "old API lacks extension evidence");
        let journal_before = fs::read(home.join("fabric/peer_adoption.json"))?;
        let pin_before = account.pin_store()?.load(&scope.subject, scope.agent_id)?;
        if truncated_installation {
            let delivery_path = f._a_home.0.join("fabric/peer_deliveries").join(format!("{}.json",pair.pairing_id()));
            let ack_before = fs::read(&delivery_path)?;
            let mut shortened: serde_json::Value = serde_json::from_slice(&membership)?;
            let log = shortened["membership_log"].as_array_mut().ok_or("membership log")?;
            let removed = log.pop().ok_or("original AddB")?;
            assert_eq!(removed["device_id"],serde_json::to_value(device_id)?);
            assert_eq!(log.len(),3,"fixture must retain AddA/AddC/RevokeC with epoch2");
            assert_eq!(shortened["extra_epoch_keys"][0][0],serde_json::json!(2));
            fs::write(home.join("fabric/membership_state.json"),serde_json::to_vec(&shortened)?)?;
            let rejected = acknowledge_adoption_with_history(&home,&account,&mut channel,&page,&entries).await;
            fs::write(home.join("fabric/membership_state.json"),&membership)?;
            assert!(rejected.is_err(),"ACK accepted disk history missing the original local Add");
            assert_eq!(account.pin_store()?.load(&scope.subject,scope.agent_id)?,pin_before,"invalid installation advanced pin");
            assert_eq!(fs::read(home.join("fabric/peer_adoption.json"))?,journal_before,"invalid installation marked Acked");
            assert_eq!(fs::read(&delivery_path)?,ack_before,"invalid installation sent a network ACK");
            // The original complete installation is still a permitted prefix of
            // the newer AddC history; it must not need another installation.
            acknowledge_adoption_with_history(&home,&account,&mut channel,&page,&entries).await?;
            assert_eq!(resume_adoption(&home)?.ok_or("journal")?.phase,AdoptionPhase::Acked);
            assert_eq!(account.pin_store()?.load(&scope.subject,scope.agent_id)?.1,scope.checkpoint);
            assert_eq!(fs::read(home.join("identity/keys.json"))?,installed);
            assert_eq!(fs::read(home.join("identity/sovereign_state.json"))?,identity);
            assert_eq!(fs::read(home.join("fabric/membership_state.json"))?,membership);
            assert_eq!(fs::read(backup.join("spine/spine.sqlite"))?,old_spine);
            assert_eq!(account_rows()?,original_account_rows);
            engine.stop(&an).await?; bn.shutdown().await; cn.shutdown().await;
            return Ok::<(),Box<dyn Error>>(());
        }
        let mut bad = Vec::new();
        let mut wrong = page.clone();
        wrong.sign(&scope, &DeviceIdentity::generate(sender.device_id())?)?;
        bad.push(("replaced sender key", wrong, entries.clone()));
        for (label, wrong_scope) in [("wrong authority", KeyScope {authority:[91;32], ..scope.clone()}), ("wrong owner", KeyScope {subject:[92;32], ..scope.clone()})] {
            let mut wrong = page.clone(); wrong.sign(&wrong_scope,&sender)?;
            bad.push((label,wrong,entries.clone()));
        }
        let mut wrong = page.clone();
        wrong.recipient_device_id = third.device_id();
        let recipient_name = format!("pair/{}/root",pair.pairing_id());
        wrong.items = vec![gleanit_fabric::peer_keys::KeyItem::Secret(gleanit_fabric::peer_keys::SecretItem {name:recipient_name.clone(), sealed:gleanit_crypto::seal_for_device(scope.agent_id,&third.public_record(),&recipient_name,f.root.as_bytes())?.into()})];
        wrong.sign(&scope,&sender)?;
        bad.push(("wrong recipient",wrong,entries.clone()));
        let mut wrong = page.clone();
        let name = format!("pair/{}/root",pair.pairing_id());
        wrong.items = vec![gleanit_fabric::peer_keys::KeyItem::Secret(gleanit_fabric::peer_keys::SecretItem {name:name.clone(), sealed:gleanit_crypto::seal_for_device(scope.agent_id,&device.public_record(),&name,&[93;32])?.into()})];
        wrong.sign(&scope,&sender)?;
        bad.push(("wrong root reply",wrong,entries.clone()));
        let mut wrong_commitment = f.approval.entries.clone();
        wrong_commitment.push(RosterEntry::sign(&f.root,&sender,&EpochKey::from_bytes([94;32]),&scope.subject,&original_cp,entries.last().ok_or("last")?.change.clone())?);
        bad.push(("changed epoch commitment",page.clone(),wrong_commitment));
        for (label, party, writer) in [("revoked approver",sender.device_id(),device.clone()),("revoked recipient",device_id,sender.clone())] {
            let mut ring = host.0.lock().map_err(|_| "source")?.epoch_ring().clone();
            let (_,change) = ring.revoke_device(&f.root,party)?;
            let mut history = entries.clone();
            history.push(RosterEntry::sign(&f.root,&writer,ring.current_epoch_key().ok_or("rotated")?,&scope.subject,&scope.checkpoint,change)?);
            bad.push((label,page.clone(),history));
        }
        for (label, reply, history) in bad {
            assert!(acknowledge_adoption_with_history(&home,&account,&mut channel,&reply,&history).await.is_err(), "{label}");
            assert_eq!(account.pin_store()?.load(&scope.subject,scope.agent_id)?,pin_before,"{label} changed pin");
            assert_eq!(fs::read(home.join("fabric/peer_adoption.json"))?,journal_before,"{label} marked ACK state");
        }
        // Installed-device replacement and same-epoch key corruption are checked
        // independently of an otherwise valid signed network page.
        let mut replaced: serde_json::Value = serde_json::from_slice(&installed)?;
        replaced["xwing_seed_hex"] = serde_json::json!("95".repeat(32));
        fs::write(home.join("identity/keys.json"),serde_json::to_vec(&replaced)?)?;
        let rejection = acknowledge_adoption_with_history(&home,&account,&mut channel,&page,&entries).await;
        fs::write(home.join("identity/keys.json"),&installed)?;
        assert!(rejection.is_err());
        let mut corrupt: serde_json::Value = serde_json::from_slice(&membership)?;
        corrupt["extra_epoch_keys"][0][1] = serde_json::json!("96".repeat(32));
        fs::write(home.join("fabric/membership_state.json"),serde_json::to_vec(&corrupt)?)?;
        let rejection = acknowledge_adoption_with_history(&home,&account,&mut channel,&page,&entries).await;
        fs::write(home.join("fabric/membership_state.json"),&membership)?;
        assert!(rejection.is_err());
        assert_eq!(account.pin_store()?.load(&scope.subject,scope.agent_id)?,pin_before);
        assert_eq!(fs::read(home.join("fabric/peer_adoption.json"))?,journal_before);
        // Advance the real pin through the checked API, but lose the local ACK
        // commit again. A later retry must accept the already advanced pin.
        fs::write(home.join("fabric/peer_adoption.json.fail"),b"lose extended ACK completion")?;
        assert!(acknowledge_adoption_with_history(&home,&account,&mut channel,&page,&entries).await.is_err());
        assert_eq!(account.pin_store()?.load(&scope.subject,scope.agent_id)?.1,scope.checkpoint);
        assert_eq!(fs::read(home.join("fabric/peer_adoption.json"))?,journal_before);
        // A longer, correctly signed branch rooted BEFORE the retained pin is
        // still a fork. A height comparison alone must not advance this pin.
        let mut fork_ring = target.epoch_ring().clone();
        let mut fork_entries = f.approval.entries.clone();
        let mut fork_scope = KeyScope {checkpoint:original_cp.clone(),..scope.clone()};
        for _ in 0..2 {
            let extra = DeviceIdentity::generate(DeviceId::new_v4())?;
            let change = fork_ring.add_device(&f.root,extra.public_record())?;
            fork_entries.push(RosterEntry::sign(&f.root,&sender,fork_ring.current_epoch_key().ok_or("fork key")?,&scope.subject,&fork_scope.checkpoint,change)?);
            fork_scope.checkpoint = verify_prefix(&scope.subject,scope.agent_id,&f.root.verifying_key_bytes()?,&fork_scope.checkpoint,&fork_entries)?.checkpoint;
        }
        assert!(fork_scope.checkpoint.height > scope.checkpoint.height);
        let mut fork_page = page.clone(); fork_page.checkpoint = fork_scope.checkpoint.clone(); fork_page.sign(&fork_scope,&sender)?;
        assert!(acknowledge_adoption_with_history(&home,&account,&mut channel,&fork_page,&fork_entries).await.is_err());
        assert_eq!(account.pin_store()?.load(&scope.subject,scope.agent_id)?.1,scope.checkpoint);
        assert_eq!(fs::read(home.join("fabric/peer_adoption.json"))?,journal_before);
        acknowledge_adoption_with_history(&home,&account,&mut channel,&page,&entries).await?;
        assert_eq!(resume_adoption(&home)?.ok_or("journal")?.phase, AdoptionPhase::Acked);
        assert_eq!(account.pin_store()?.load(&scope.subject,scope.agent_id)?.1, scope.checkpoint);
        assert_eq!(fs::read(home.join("identity/keys.json"))?,installed);
        assert_eq!(fs::read(home.join("identity/sovereign_state.json"))?,identity);
        assert_eq!(fs::read(home.join("fabric/membership_state.json"))?,membership);
        assert_eq!(fs::read(backup.join("spine/spine.sqlite"))?,old_spine);
        assert_eq!(account.status()?.seal_agent_id,original_agent);
        assert_eq!(account_rows()?,original_account_rows,"ACK extension rewrote account credentials/sealing context");
        assert_eq!(host.0.lock().map_err(|_| "source")?.epoch_ring().membership_log().iter().filter(|c| c.op == gleanit_crypto::MemberOperation::AddDevice).count(), add_count);
        let decoded = |bytes: &[u8]| -> Result<serde_json::Value,Box<dyn Error>> {
            let envelope: serde_json::Value = serde_json::from_slice(bytes)?;
            let sealed: gleanit_fabric::peer_keys::SealedSecret = serde_json::from_value(envelope["sealed"].clone())?;
            let raw = gleanit_crypto::open_for_device(original_agent,&device,&format!("peer/adoption/{}",pair.pairing_id()),&sealed.into())?;
            let mut signed: serde_json::Value = serde_json::from_slice(&raw)?;
            Ok(signed["journal"].take())
        };
        let after_bytes = fs::read(home.join("fabric/peer_adoption.json"))?;
        let mut before = decoded(&journal_before)?;
        let mut after = decoded(&after_bytes)?;
        let ack = after.as_object_mut().ok_or("journal object")?.remove("ack").ok_or("ACK evidence")?;
        assert_eq!(ack["root_page"],serde_json::to_value(&page)?);
        assert_eq!(ack["entries"],serde_json::to_value(&entries)?);
        before.as_object_mut().ok_or("journal object")?.remove("phase");
        after.as_object_mut().ok_or("journal object")?.remove("phase");
        assert_eq!(before,after,"original signed intent/provenance changed");
        let pin = account.pin_store()?.load(&scope.subject,scope.agent_id)?;
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)?.as_millis() as u64;
        tokio::time::sleep(std::time::Duration::from_millis(pair.expires_at_ms().saturating_sub(now).saturating_add(1))).await;
        let expired = acknowledge_adoption_with_history(&home,&account,&mut channel,&page,&entries).await.err().ok_or("expired ACK accepted")?;
        assert!(expired.to_string().contains("pairing_expired"));
        assert_eq!(account.pin_store()?.load(&scope.subject,scope.agent_id)?,pin);
        assert_eq!(fs::read(home.join("fabric/peer_adoption.json"))?,after_bytes);
        engine.stop(&an).await?; bn.shutdown().await; cn.shutdown().await;
        Ok::<(),Box<dyn Error>>(())
    })
}
