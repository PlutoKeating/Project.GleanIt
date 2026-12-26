//! Public CLI acceptance; all homes, issuers and browser processes are synthetic.
#[path = "account_controller/common.rs"]
mod common;
#[cfg(target_os = "linux")]
#[path = "account_controller/leftovers.rs"]
mod leftovers;
#[path = "account_controller/seams.rs"]
mod seams;
#[path = "account_controller/shutdown.rs"]
mod shutdown;
use common::*;
use std::{
    fs,
    path::PathBuf,
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[test]
fn default_node_shutdown_without_pending_account_http_remains_bounded() -> TestResult {
    let fixture = Fixture::new()?;
    let home = Home::new()?;
    assert!(home.cli(&["up"])?.status.success());
    assert_eq!(
        successful(fixture.login(&home)?)?["state"],
        "registry_active"
    );
    shutdown::assert_drained(&fixture, &home, false)?;
    Ok(())
}

#[test]
fn public_pair_start_uses_the_logged_in_controller_without_a_legacy_hub() -> TestResult {
    let fixture = Fixture::new()?;
    let home = Home::new()?;
    assert!(home.cli(&["up"])?.status.success());
    assert_eq!(
        successful(fixture.login(&home)?)?["state"],
        "registry_active"
    );
    let start = home.cli(&["pair", "start", "--json"])?;
    assert!(
        start.status.success(),
        "default public pair is disconnected: {}",
        String::from_utf8_lossy(&start.stderr)
    );
    let response: serde_json::Value = serde_json::from_slice(&start.stdout)?;
    assert!(response["invitation"].is_object());
    assert!(response.get("short_code").is_none());
    Ok(())
}

#[test]
fn public_pair_transfers_material_restarts_adopts_and_acknowledges_without_identity_copy()
-> TestResult {
    let fixture = Fixture::new()?;
    let a = Home::new()?;
    let b = Home::new()?;
    assert!(a.cli(&["up"])?.status.success());
    assert!(b.cli(&["up"])?.status.success());
    assert_eq!(successful(fixture.login(&a)?)?["state"], "registry_active");
    assert_eq!(successful(fixture.login(&b)?)?["state"], "pairing_required");
    let original: serde_json::Value =
        serde_json::from_slice(&fs::read(b.0.join("identity/keys.json"))?)?;
    let original_info = successful(b.cli(&["status", "--json"])?)?;
    let offered = successful(a.cli(&["pair", "start", "--json"])?)?;
    let path = b.0.join("invitation.json");
    fs::write(&path, serde_json::to_vec(&offered["invitation"])?)?;
    let joined = successful(
        b.command(&["pair", "join", "--json"])
            .arg("--invitation")
            .arg(&path)
            .output()?,
    )?;
    let fingerprint = joined["fingerprint"].as_str().ok_or("fingerprint")?;
    assert!(
        !a.cli(&[
            "pair",
            "approve",
            "--fingerprint",
            &"0".repeat(64),
            "--json"
        ])?
        .status
        .success()
    );
    let mut approved = None;
    let deadline = Instant::now() + Duration::from_secs(30);
    while Instant::now() < deadline {
        let output = a.cli(&["pair", "approve", "--fingerprint", fingerprint, "--json"])?;
        if output.status.success() {
            let result: serde_json::Value = serde_json::from_slice(&output.stdout)?;
            if result["state"] == "approved" {
                approved = Some(result);
                break;
            }
        } else {
            eprintln!("approve: {}", String::from_utf8_lossy(&output.stderr));
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(
        approved.is_some(),
        "could not prove direct possession and approve"
    );
    let deadline = Instant::now() + Duration::from_secs(30);
    let mut paired = false;
    while Instant::now() < deadline {
        let output = b.cli(&["pair", "resume", "--json"])?;
        if output.status.success() {
            let result: serde_json::Value = serde_json::from_slice(&output.stdout)?;
            if result["state"] == "paired" {
                paired = true;
                break;
            }
        } else {
            eprintln!("resume: {}", String::from_utf8_lossy(&output.stderr));
            if !b.0.join("run/daemon.json").exists() {
                break;
            }
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    if !paired {
        for (name, home) in [("offer", &a), ("join", &b)] {
            eprintln!(
                "{name} daemon diagnostic: {}",
                fs::read_to_string(home.0.join("run/daemon.log")).unwrap_or_default()
            );
        }
    }
    assert!(paired, "receiver did not commit and ACK original pairing");
    let installed: serde_json::Value =
        serde_json::from_slice(&fs::read(b.0.join("identity/keys.json"))?)?;
    assert_eq!(installed["ed25519_seed_hex"], original["ed25519_seed_hex"]);
    assert_eq!(installed["xwing_seed_hex"], original["xwing_seed_hex"]);
    let after = successful(b.cli(&["status", "--json"])?)?;
    assert_eq!(after["device_id"], original_info["device_id"]);
    assert_eq!(after["agent_id"], offered["agent_id"]);
    assert!(
        b.0.join(format!(
            "before-pairing-{}/identity/keys.json",
            offered["pairing_id"].as_str().ok_or("pair")?
        ))
        .exists()
    );
    assert_eq!(fixture.counts()?["enroll"], 1);
    let deadline = Instant::now() + Duration::from_secs(30);
    let mut synced = false;
    while Instant::now() < deadline {
        let sa = successful(a.cli(&["login", "--status", "--json"])?)?;
        let sb = successful(b.cli(&["login", "--status", "--json"])?)?;
        if sa["network"]["state"] == "synced" && sb["network"]["state"] == "synced" {
            assert_eq!(sa["network"]["peers"].as_array().map(Vec::len), Some(1));
            assert_eq!(sb["network"]["peers"].as_array().map(Vec::len), Some(1));
            synced = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    if !synced {
        eprintln!(
            "peer A status: {}",
            String::from_utf8_lossy(&a.cli(&["login", "--status", "--json"])?.stdout)
        );
        eprintln!(
            "peer B status: {}",
            String::from_utf8_lossy(&b.cli(&["login", "--status", "--json"])?.stdout)
        );
    }
    assert!(
        synced,
        "actual direct edges and initial body/key convergence missing"
    );
    let marker = format!("paired-body-{}", uuid::Uuid::new_v4());
    let notes = a.0.join("notes");
    fs::create_dir(&notes)?;
    fs::write(notes.join("note.md"), &marker)?;
    assert!(
        a.command(&["bring"])
            .arg("--watch")
            .arg(&notes)
            .output()?
            .status
            .success()
    );
    let client = gleanit_daemon::IpcClient::connect_from_home(&b.0)?.ok_or("peer daemon")?;
    let readable = wait_until(
        Duration::from_secs(30),
        || matches!(client.call(&gleanit_daemon::IpcRequest::SeaMemories { query: Some(marker.clone()), state: None, cursor: None, limit: Some(100) }), Ok(gleanit_daemon::IpcResponse::SeaMemories(page)) if page.items.iter().any(|m| m.text.contains(&marker))),
    );
    assert!(
        readable,
        "new peer body was not readable through the actual governance API"
    );
    let revoked = successful(a.cli(&[
        "pair",
        "revoke",
        "--device",
        after["device_id"].as_str().ok_or("device")?,
        "--json",
    ])?)?;
    assert_eq!(revoked["state"], "revoked");
    assert!(wait_until(Duration::from_secs(15), || b
        .cli(&["login", "--status", "--json"])
        .ok()
        .and_then(|output| serde_json::from_slice::<serde_json::Value>(&output.stdout).ok())
        .is_some_and(|value| value["state"] == "revoked")));
    assert!(!b.cli(&["pair", "start", "--json"])?.status.success());
    Ok(())
}

#[test]
fn losing_the_account_store_only_asks_for_a_new_login() -> TestResult {
    let fixture = Fixture::new()?;
    let home = Home::new()?;
    assert!(home.cli(&["up"])?.status.success());
    assert_eq!(
        successful(fixture.login(&home)?)?["state"],
        "registry_active"
    );
    assert!(home.cli(&["down"])?.status.success());
    let keys = fs::read(home.0.join("identity/keys.json"))?;
    fs::remove_file(home.0.join("fabric/account-v2.sqlite"))?;
    assert!(home.cli(&["up"])?.status.success());
    let status = successful(home.cli(&["login", "--status", "--json"])?)?;
    assert_eq!(status["state"], "auth_required");
    assert_eq!(
        successful(fixture.login(&home)?)?["state"],
        "registry_active"
    );
    assert_eq!(fs::read(home.0.join("identity/keys.json"))?, keys);
    Ok(())
}

#[test]
fn cli_https_registration_restart_pairing_and_exact_retry() -> TestResult {
    let fixture = Fixture::new()?;
    let first = Home::new()?;
    assert!(first.cli(&["up"])?.status.success());
    let keys = fs::read(first.0.join("identity/keys.json"))?;
    let result = successful(fixture.login(&first)?)?;
    assert_eq!(result["state"], "registry_active");
    assert_eq!(result["roster_height"], 1);
    assert_eq!(fs::read(first.0.join("identity/keys.json"))?, keys);
    assert_eq!(fixture.counts()?["enroll"], 1);
    let original = fs::read(first.0.join("fabric/enrollment.json"))?;
    let opener = fs::read_to_string(fixture.home.0.join("opener.json"))?;
    assert!(opener.contains("/start"));
    assert!(!opener.contains('?'));
    let db = rusqlite::Connection::open(first.0.join("fabric/account-v2.sqlite"))?;
    assert_eq!(
        db.query_row("SELECT count(*) FROM pins", [], |r| r.get::<_, i64>(0))?,
        1
    );
    drop(db);
    assert!(first.cli(&["down"])?.status.success());
    assert!(first.cli(&["up"])?.status.success());
    let restarted = successful(first.cli(&["login", "--refresh", "--json"])?)?;
    assert_eq!(restarted["state"], "registry_active");
    assert_eq!(restarted["origin"], fixture.origin);
    assert_eq!(fixture.counts()?["token"], 1);
    assert_eq!(fixture.counts()?["enroll"], 1);
    assert_eq!(fs::read(first.0.join("fabric/enrollment.json"))?, original);

    fixture.settings(serde_json::json!({"rejectOnce": true, "slow": true}))?;
    let mut slow = first
        .command(&["login", "--refresh", "--json"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    std::thread::sleep(Duration::from_millis(250));
    let start = Instant::now();
    assert!(
        first
            .cli(&["login", "--status", "--json"])?
            .status
            .success()
    );
    assert!(start.elapsed() < Duration::from_secs(1));
    assert!(slow.wait()?.success());
    fixture.settings(serde_json::json!({}))?;
    assert_eq!(fixture.counts()?["refresh"], 1);

    let second = Home::new()?;
    assert!(second.cli(&["up"])?.status.success());
    let before_keys = fs::read(second.0.join("identity/keys.json"))?;
    let before_identity = fs::read(second.0.join("identity/sovereign_state.json"))?;
    let before_status = successful(second.cli(&["status", "--json"])?)?;
    let result = successful(fixture.login(&second)?)?;
    assert_eq!(result["state"], "pairing_required");
    assert_eq!(fs::read(second.0.join("identity/keys.json"))?, before_keys);
    assert_eq!(
        fs::read(second.0.join("identity/sovereign_state.json"))?,
        before_identity
    );
    let after_status = successful(second.cli(&["status", "--json"])?)?;
    assert_eq!(
        before_status["spine_events_count"],
        after_status["spine_events_count"]
    );
    let db = rusqlite::Connection::open(second.0.join("fabric/account-v2.sqlite"))?;
    assert_eq!(
        db.query_row("SELECT count(*) FROM pins", [], |r| r.get::<_, i64>(0))?,
        0
    );
    assert_eq!(fixture.counts()?["enroll"], 1);
    Ok(())
}

#[test]
fn sealed_root_and_lost_response_reuse_the_original_genesis() -> TestResult {
    use gleanit_daemon::{IpcClient, IpcRequest, IpcResponse};
    let fixture = Fixture::new()?;
    let home = Home::new()?;
    assert!(home.cli(&["up"])?.status.success());
    let client = IpcClient::connect_from_home(&home.0)?.ok_or("daemon")?;
    // Use the existing real root-sealing action, not a synthetic alternate signer.
    let exported = client.call(&IpcRequest::Export {
        zip_path: home.0.join("backup.zip"),
        include_sealed_spine: false,
        passphrase: Some("CANARY-root-passphrase".into()),
    })?;
    assert!(matches!(exported, IpcResponse::Ack { .. }));
    let keys = fs::read(home.0.join("identity/keys.json"))?;
    let key_json: serde_json::Value = serde_json::from_slice(&keys)?;
    assert!(key_json["root_key_hex"].is_null());
    assert!(key_json["root_key_sealed"].is_object());
    let result = successful(fixture.login(&home)?)?;
    assert_eq!(result["state"], "root_unlock_required");
    assert_eq!(fixture.counts()?["enroll"], 0);
    fixture.settings(serde_json::json!({"loseEnroll": true}))?;
    let mut child = home
        .command(&["login", "--retry", "--json", "--passphrase-stdin"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    {
        use std::io::Write;
        child
            .stdin
            .take()
            .ok_or("stdin")?
            .write_all(b"CANARY-root-passphrase\n")?;
    }
    let failed = child.wait_with_output()?;
    assert!(!failed.status.success());
    assert!(!String::from_utf8_lossy(&failed.stderr).contains("CANARY"));
    let exact = fs::read(home.0.join("fabric/enrollment.json"))?;
    assert_eq!(fixture.counts()?["enroll"], 1);
    assert_eq!(fs::read(home.0.join("identity/keys.json"))?, keys);
    assert!(home.cli(&["down"])?.status.success());
    fixture.settings(serde_json::json!({}))?;
    assert!(home.cli(&["up"])?.status.success());
    let recovered = successful(home.cli(&["login", "--retry", "--json"])?)?;
    assert_eq!(recovered["state"], "registry_active");
    assert_eq!(fs::read(home.0.join("fabric/enrollment.json"))?, exact);
    assert_eq!(fs::read(home.0.join("identity/keys.json"))?, keys);
    assert_eq!(fixture.counts()?["enroll"], 1);
    assert_eq!(fixture.counts()?["token"], 1);
    Ok(())
}

#[test]
fn unknown_uncommitted_enrollment_retries_exact_bytes_without_unlocking_again() -> TestResult {
    let fixture = Fixture::new()?;
    let home = Home::new()?;
    assert!(home.cli(&["up"])?.status.success());
    fixture.settings(serde_json::json!({"dropBeforeEnroll": true}))?;
    let failed = fixture.login(&home)?;
    assert!(!failed.status.success());
    let exact = fs::read(home.0.join("fabric/enrollment.json"))?;
    let keys = fs::read(home.0.join("identity/keys.json"))?;
    assert_eq!(fixture.counts()?["enroll"], 1);
    assert!(home.cli(&["down"])?.status.success());
    fixture.settings(serde_json::json!({}))?;
    assert!(home.cli(&["up"])?.status.success());
    assert_eq!(
        successful(home.cli(&["login", "--retry", "--json"])?)?["state"],
        "registry_active"
    );
    assert_eq!(fs::read(home.0.join("fabric/enrollment.json"))?, exact);
    assert_eq!(fs::read(home.0.join("identity/keys.json"))?, keys);
    assert_eq!(fixture.counts()?["enroll"], 2);
    Ok(())
}

#[test]
fn invalid_issuer_ca_callback_cancel_and_debug_never_enroll() -> TestResult {
    use gleanit_daemon::{
        IpcClient,
        network_account::{Command as AccountCommand, Deployment, Reply, login},
    };
    let fixture = Fixture::new()?;
    let wrong_issuer = Home::new()?;
    assert!(wrong_issuer.cli(&["up"])?.status.success());
    fixture.settings(serde_json::json!({"wrongIssuer": true}))?;
    assert!(!fixture.login(&wrong_issuer)?.status.success());
    assert_eq!(fixture.counts()?["enroll"], 0);
    fixture.settings(serde_json::json!({"wrongState": true}))?;
    let wrong_state = Home::new()?;
    assert!(wrong_state.cli(&["up"])?.status.success());
    let failed = fixture.login(&wrong_state)?;
    assert!(!failed.status.success());
    assert!(!String::from_utf8_lossy(&failed.stderr).contains("CANARY"));
    assert_eq!(fixture.counts()?["token"], 0);
    fixture.settings(serde_json::json!({}))?;
    let home = Home::new()?;
    assert!(home.cli(&["up"])?.status.success());
    let client = IpcClient::connect_from_home(&home.0)?.ok_or("daemon")?;
    let deployment = Deployment {
        origin: fixture.origin.clone(),
        issuer: fixture.origin.clone(),
        client_id: "gleanit-runtime".into(),
        stun_servers: Vec::new(),
        ca_der: Some(fs::read(fixture.home.0.join("ca.der"))?),
    };
    let reply = login::call(
        &client,
        AccountCommand::Begin {
            deployment: Some(deployment.clone()),
            port: 23451,
        },
    )?;
    assert!(!format!("{reply:?}").contains("http"));
    let Reply::Authorization {
        operation,
        callback_path,
        ..
    } = reply
    else {
        return Err("authorization expected".into());
    };
    assert!(matches!(
        login::call(
            &client,
            AccountCommand::Cancel {
                operation: Some(operation.clone())
            }
        )?,
        Reply::Cancelled
    ));
    let finish = AccountCommand::Finish {
        operation,
        callback: format!(
            "http://127.0.0.1:23451{callback_path}?code=CANARY-code&state=CANARY-state"
        ),
    };
    assert!(!format!("{finish:?}").contains("CANARY"));
    assert!(login::call(&client, finish.clone()).is_err());
    assert!(login::call(&client, finish).is_err());
    assert_eq!(fixture.counts()?["token"], 0);
    assert_eq!(fixture.counts()?["enroll"], 0);
    let wrong_ca = Home::new()?;
    assert!(wrong_ca.cli(&["up"])?.status.success());
    let wrong_client = IpcClient::connect_from_home(&wrong_ca.0)?.ok_or("daemon")?;
    let mut no_ca = deployment;
    no_ca.ca_der = None;
    assert!(
        login::call(
            &wrong_client,
            AccountCommand::Begin {
                deployment: Some(no_ca),
                port: 23451
            }
        )
        .is_err()
    );
    assert_eq!(fixture.counts()?["enroll"], 0);
    Ok(())
}

#[test]
fn concurrent_rejections_refresh_once_and_forbidden_does_not_refresh() -> TestResult {
    let fixture = Fixture::new()?;
    let home = Home::new()?;
    assert!(home.cli(&["up"])?.status.success());
    assert_eq!(
        successful(fixture.login(&home)?)?["state"],
        "registry_active"
    );
    fixture.settings(serde_json::json!({"rejectFirstToken": true}))?;
    let one = home
        .command(&["login", "--refresh", "--json"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let two = home
        .command(&["login", "--refresh", "--json"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    assert_eq!(
        successful(one.wait_with_output()?)?["state"],
        "registry_active"
    );
    assert_eq!(
        successful(two.wait_with_output()?)?["state"],
        "registry_active"
    );
    assert_eq!(fixture.counts()?["refresh"], 1);
    fixture.settings(serde_json::json!({"forbidden": true}))?;
    assert!(!home.cli(&["login", "--refresh"])?.status.success());
    assert_eq!(fixture.counts()?["refresh"], 1);
    assert_eq!(
        successful(home.cli(&["login", "--status", "--json"])?)?["state"],
        "unavailable"
    );
    fixture.settings(serde_json::json!({"holdDefault": true}))?;
    let mut slow = home
        .command(&["login", "--refresh"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    assert!(wait_until(Duration::from_secs(5), || fixture
        .home
        .0
        .join("default-held")
        .exists()));
    shutdown::assert_drained(&fixture, &home, true)?;
    assert!(!slow.wait()?.success());
    Ok(())
}

#[test]
fn account_is_master_only_and_offline_host_memory_is_available() -> TestResult {
    use gleanit_daemon::{
        DaemonRuntimeInfo, IpcClient, IpcRequest, IpcResponse,
        network_account::Command as AccountCommand,
    };
    use std::{
        io::{Read, Write},
        net::TcpStream,
    };
    let home = Home::new()?;
    let web = home.0.join("web");
    fs::create_dir(&web)?;
    fs::write(web.join("index.html"), "fixture")?;
    assert!(
        home.command(&["up"])
            .env("GLEANIT_WEB_DIR", &web)
            .output()?
            .status
            .success()
    );
    let info: DaemonRuntimeInfo =
        serde_json::from_slice(&fs::read(home.0.join("run/daemon.json"))?)?;
    let wrong = IpcClient::from_runtime_info(&info, "0".repeat(64));
    assert!(matches!(
        wrong.call(&IpcRequest::Account(AccountCommand::Status))?,
        IpcResponse::Error { .. }
    ));
    let master = IpcClient::connect_from_home(&home.0)?.ok_or("daemon")?;
    assert!(matches!(
        master.call(&IpcRequest::HostSessionStart {
            host: "claude-code".into(),
            session_id: "fixture-host".into(),
            cwd: Some(home.0.clone()),
            source: "startup".into()
        })?,
        IpcResponse::HostContext { .. }
    ));
    let tool = master.call(&IpcRequest::HostToolCall {
        host: Some(String::from("claude-code")),
        tool: "account".into(),
        arguments: serde_json::json!({"action":"status"}),
    })?;
    assert!(!matches!(tool, IpcResponse::Account(_)));
    let http = |target: &str,
                body: &str,
                token: &str|
     -> Result<String, Box<dyn std::error::Error>> {
        let mut stream = TcpStream::connect(info.ipc_http_addr)?;
        stream.set_read_timeout(Some(Duration::from_secs(3)))?;
        write!(
            stream,
            "POST {target} HTTP/1.1\r\nHost: {}\r\nOrigin: http://{}\r\nAuthorization: Bearer {token}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            info.ipc_http_addr,
            info.ipc_http_addr,
            body.len()
        )?;
        let mut response = String::new();
        stream.read_to_string(&mut response)?;
        Ok(response)
    };
    let auth = http("/auth/local", "", "")?;
    let body = auth.split_once("\r\n\r\n").ok_or("HTTP body")?.1;
    let session: serde_json::Value = serde_json::from_str(body)?;
    let denied = http(
        "/rpc",
        r#"{"method":"account","params":{"action":"status"}}"#,
        session["token"].as_str().ok_or("web token")?,
    )?;
    assert!(denied.starts_with("HTTP/1.1 403"));
    let web_status = http(
        "/rpc",
        r#"{"method":"status"}"#,
        session["token"].as_str().ok_or("web token")?,
    )?;
    assert!(
        !web_status.contains("auth_required"),
        "master-only account status must not leak via Web status"
    );
    assert!(!home.0.join("fabric/account-v2.sqlite").exists());
    Ok(())
}

#[test]
fn enrollment_receipt_is_not_membership_and_signed_revocation_is_distinct() -> TestResult {
    use gleanit_crypto::{
        AccountRootKey, DeviceIdentity, EpochKey, MemberOperation, hex_decode_fixed,
        roster::{Checkpoint, RosterEntry, verify_prefix},
    };
    use gleanit_fabric::metadata::EnrollmentRequest;
    use gleanit_types::{DeviceId, Epoch};
    use sha2::{Digest, Sha256};
    let fixture = Fixture::new()?;
    let home = Home::new()?;
    assert!(home.cli(&["up"])?.status.success());
    fixture.settings(serde_json::json!({"emptyRoster": true}))?;
    assert!(!fixture.login(&home)?.status.success());
    assert_ne!(
        successful(home.cli(&["login", "--status", "--json"])?)?["state"],
        "registry_active"
    );
    assert_eq!(fixture.counts()?["enroll"], 1);
    fixture.settings(serde_json::json!({}))?;
    assert_eq!(
        successful(home.cli(&["login", "--retry", "--json"])?)?["state"],
        "registry_active"
    );
    assert_eq!(fixture.counts()?["enroll"], 1);

    // The fault proxy returns an independently root-signed v2 history, exercising
    // replay and revocation without granting any fixture bypass to production code.
    let request: EnrollmentRequest =
        serde_json::from_slice(&fs::read(home.0.join("fabric/enrollment.json"))?)?;
    let keys: serde_json::Value =
        serde_json::from_slice(&fs::read(home.0.join("identity/keys.json"))?)?;
    let bytes =
        |name: &str| hex_decode_fixed::<32>("fixture key", keys[name].as_str().unwrap_or_default());
    let root = AccountRootKey::from_bytes(bytes("root_key_hex")?);
    let device = DeviceIdentity::from_seeds(
        request.device.device_id,
        bytes("ed25519_seed_hex")?,
        bytes("xwing_seed_hex")?,
    )?;
    let peer = DeviceIdentity::generate(DeviceId::new_v4())?;
    let subject: [u8; 32] = Sha256::digest(b"fixture-account-only").into();
    let mut chain = vec![request.genesis];
    for (member, op, epoch, writer, key) in [
        (
            &peer,
            MemberOperation::AddDevice,
            1,
            &device,
            EpochKey::from_bytes(bytes("epoch1_key_hex")?),
        ),
        (
            &device,
            MemberOperation::RevokeDevice,
            2,
            &peer,
            EpochKey::generate()?,
        ),
    ] {
        let head = verify_prefix(
            &subject,
            request.agent_id,
            &root.verifying_key_bytes()?,
            &Checkpoint::default(),
            &chain,
        )?
        .checkpoint;
        let change = root.sign_membership_change(
            request.agent_id,
            Epoch::new(epoch),
            op,
            &member.public_record(),
        )?;
        chain.push(RosterEntry::sign(
            &root, writer, &key, &subject, &head, change,
        )?);
    }
    let head = verify_prefix(
        &subject,
        request.agent_id,
        &root.verifying_key_bytes()?,
        &Checkpoint::default(),
        &chain,
    )?
    .checkpoint;
    fs::write(
        fixture.home.0.join("signed-roster.json"),
        serde_json::to_vec(
            &serde_json::json!({"height":head.height,"tip":head.tip,"freshness":"global_latest_unknown","entries":chain}),
        )?,
    )?;
    fixture.settings(serde_json::json!({"signedRoster": true}))?;
    let revoked = successful(home.cli(&["login", "--refresh", "--json"])?)?;
    assert_eq!(revoked["state"], "revoked");
    assert_eq!(revoked["roster_height"], 3);
    assert_eq!(fixture.counts()?["refresh"], 0);
    Ok(())
}

#[test]
fn fresh_membership_is_durable_and_missing_existing_history_is_not_genesis() -> TestResult {
    let home = Home::new()?;
    assert!(home.cli(&["up"])?.status.success());
    let history = home.0.join("fabric/membership_state.json");
    assert!(
        history.is_file(),
        "first initialization must persist its signed membership"
    );
    assert!(home.cli(&["down"])?.status.success());
    assert!(home.cli(&["up"])?.status.success());
    assert!(home.cli(&["down"])?.status.success());
    let keys = fs::read(home.0.join("identity/keys.json"))?;
    let identity = fs::read(home.0.join("identity/sovereign_state.json"))?;
    fs::remove_file(&history)?;
    let rejected = home.cli(&["up"])?;
    assert!(
        !rejected.status.success(),
        "existing identity must never recreate missing membership as epoch 1"
    );
    assert!(!history.exists());
    assert_eq!(fs::read(home.0.join("identity/keys.json"))?, keys);
    assert_eq!(
        fs::read(home.0.join("identity/sovereign_state.json"))?,
        identity
    );
    fs::remove_file(home.0.join("identity/sovereign_state.json"))?;
    assert!(
        !home.cli(&["up"])?.status.success(),
        "partial identity must not be treated as a new home"
    );
    assert_eq!(fs::read(home.0.join("identity/keys.json"))?, keys);
    Ok(())
}

#[test]
fn synthetic_issuer_accepts_only_its_registered_literal_loopback_path() -> TestResult {
    use sha2::{Digest, Sha256};
    use std::{
        io::{Read, Write},
        net::TcpStream,
        sync::Arc,
    };
    let fixture = Fixture::new()?;
    let mut roots = rustls::RootCertStore::empty();
    roots.add(rustls::pki_types::CertificateDer::from(fs::read(
        fixture.home.0.join("ca.der"),
    )?))?;
    let config = Arc::new(
        rustls::ClientConfig::builder_with_provider(Arc::new(
            rustls::crypto::ring::default_provider(),
        ))
        .with_safe_default_protocol_versions()?
        .with_root_certificates(roots)
        .with_no_client_auth(),
    );
    let path = format!(
        "/oauth/callback/{:x}",
        Sha256::digest(format!("{}/", fixture.origin).as_bytes())
    );
    for (redirect, accepted) in [
        (format!("http://127.0.0.1:32123{path}"), true),
        (format!("http://127.0.0.1:32124{path}"), true),
        (
            "http://127.0.0.1:32123/oauth/callback/wrong-issuer".into(),
            false,
        ),
        (format!("http://localhost:32123{path}"), false),
        (format!("http://127.0.0.1:32123{path}%3Fextra=1"), false),
    ] {
        let tcp = TcpStream::connect(fixture.origin.trim_start_matches("https://"))?;
        tcp.set_read_timeout(Some(Duration::from_secs(3)))?;
        let connection = rustls::ClientConnection::new(
            config.clone(),
            rustls::pki_types::ServerName::try_from("127.0.0.1")?,
        )?;
        let mut tls = rustls::StreamOwned::new(connection, tcp);
        write!(
            tls,
            "GET /authorize?redirect_uri={redirect}&client_id=gleanit-runtime&response_type=code&code_challenge_method=S256&code_challenge={}&state=fixture-state HTTP/1.1\r\nHost: {}\r\nConnection: close\r\n\r\n",
            "a".repeat(43),
            fixture.origin.trim_start_matches("https://")
        )?;
        let mut response = String::new();
        tls.read_to_string(&mut response)?;
        assert_eq!(response.starts_with("HTTP/1.1 302"), accepted);
        if !accepted {
            assert!(response.starts_with("HTTP/1.1 400"));
        }
    }
    assert_eq!(fixture.counts()?["token"], 0);
    assert_eq!(fixture.counts()?["enroll"], 0);
    Ok(())
}

#[test]
fn cli_cancel_releases_the_attempt_and_the_waiting_cli() -> TestResult {
    let fixture = Fixture::new()?;
    let home = Home::new()?;
    assert!(home.cli(&["up"])?.status.success());
    fixture.settings(serde_json::json!({"holdBrowser":true}))?;
    let mut child = fixture
        .login_command(&home)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let deadline = Instant::now() + Duration::from_secs(5);
    while !fixture.home.0.join("browser-held").exists() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(fixture.home.0.join("browser-held").exists());
    assert!(home.cli(&["login", "--cancel"])?.status.success());
    let deadline = Instant::now() + Duration::from_secs(2);
    while child.try_wait()?.is_none() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    let exited = child.try_wait()?.is_some();
    if !exited {
        child.kill()?;
    }
    let output = child.wait_with_output()?;
    assert!(
        exited,
        "cancel must release the waiting CLI, not leave it listening for five minutes"
    );
    assert!(!output.status.success());
    assert!(!String::from_utf8_lossy(&output.stderr).contains("CANARY"));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("登录被打断") && !stderr.contains("登录超时"));
    assert_eq!(fixture.counts()?["token"], 0);
    assert_eq!(fixture.counts()?["enroll"], 0);
    fixture.settings(serde_json::json!({}))?;
    assert_eq!(
        successful(fixture.login(&home)?)?["state"],
        "registry_active"
    );
    Ok(())
}

fn wait_until(timeout: Duration, mut condition: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if condition() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    condition()
}

#[test]
fn cancel_preempts_verified_login_before_enroll_and_stays_cancelled_after_tick_and_restart()
-> TestResult {
    let fixture = Fixture::new()?;
    let home = Home::new()?;
    assert!(home.cli(&["up"])?.status.success());
    fixture.settings(serde_json::json!({"holdDefault":true}))?;
    let mut login = fixture
        .login_command(&home)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    assert!(wait_until(Duration::from_secs(10), || fixture
        .home
        .0
        .join("default-held")
        .exists()));
    assert_eq!(fixture.counts()?["token"], 1);
    assert_eq!(fixture.counts()?["enroll"], 0);
    let mut cancel = home
        .command(&["login", "--cancel"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let timely = wait_until(Duration::from_secs(2), || {
        cancel.try_wait().ok().flatten().is_some()
    });
    // Always release the synthetic gate, including the RED run, so failures do
    // not strand the CLI/daemon and no teardown has to abandon a process.
    fs::write(fixture.home.0.join("release-default"), "release")?;
    fixture.settings(serde_json::json!({}))?;
    let cancel_output = cancel.wait_with_output()?;
    assert!(wait_until(Duration::from_secs(5), || login
        .try_wait()
        .ok()
        .flatten()
        .is_some()));
    let login_output = login.wait_with_output()?;
    assert!(timely, "cancel waited behind the blocked default GET");
    assert!(cancel_output.status.success());
    assert!(
        !login_output.status.success(),
        "cancelled login must not report registry_active"
    );
    assert_eq!(fixture.counts()?["enroll"], 0);
    assert!(!home.0.join("fabric/enrollment.json").exists());
    std::thread::sleep(Duration::from_millis(5500));
    assert_eq!(
        fixture.counts()?["enroll"],
        0,
        "background tick must not resurrect enrollment"
    );
    assert_eq!(
        successful(home.cli(&["login", "--status", "--json"])?)?["state"],
        "cancelled"
    );
    assert!(home.cli(&["down"])?.status.success());
    assert!(home.cli(&["up"])?.status.success());
    std::thread::sleep(Duration::from_millis(5500));
    assert_eq!(
        fixture.counts()?["enroll"],
        0,
        "restart must not resurrect enrollment"
    );
    assert_eq!(
        successful(home.cli(&["login", "--refresh", "--json"])?)?["state"],
        "cancelled"
    );
    assert_eq!(
        successful(home.cli(&["login", "--retry", "--json"])?)?["state"],
        "registry_active"
    );
    assert_eq!(fixture.counts()?["enroll"], 1);
    assert_eq!(fixture.counts()?["token"], 1);
    Ok(())
}

#[test]
fn cancel_closes_a_dripping_callback_connection_and_listener_within_a_bound() -> TestResult {
    use std::{io::Write, net::TcpStream};
    let fixture = Fixture::new()?;
    let home = Home::new()?;
    assert!(home.cli(&["up"])?.status.success());
    fixture.settings(serde_json::json!({"holdBrowser":true}))?;
    let mut login = fixture
        .login_command(&home)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    assert!(wait_until(Duration::from_secs(5), || fixture
        .home
        .0
        .join("browser-held")
        .exists()));
    let argv: Vec<String> = serde_json::from_slice(&fs::read(fixture.home.0.join("opener.json"))?)?;
    let addr = argv[0]
        .strip_prefix("http://")
        .and_then(|s| s.strip_suffix("/start"))
        .ok_or("start URL")?;
    let mut socket = TcpStream::connect(addr)?;
    socket.set_write_timeout(Some(Duration::from_millis(100)))?;
    socket.write_all(b"G")?;
    std::thread::sleep(Duration::from_millis(150));
    assert!(home.cli(&["login", "--cancel"])?.status.success());
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline && login.try_wait()?.is_none() {
        let _ = socket.write_all(b"E");
        std::thread::sleep(Duration::from_millis(200));
    }
    let exited_while_open = login.try_wait()?.is_some();
    let listener_closed = TcpStream::connect(addr).is_err();
    // The decisive assertions use the result captured BEFORE closing this socket.
    drop(socket);
    if !wait_until(Duration::from_secs(3), || {
        login.try_wait().ok().flatten().is_some()
    }) {
        login.kill()?;
    }
    let output = login.wait_with_output()?;
    assert!(
        exited_while_open,
        "dripping bytes held the cancelled CLI alive"
    );
    assert!(listener_closed, "cancelled callback listener remained open");
    assert!(!output.status.success());
    assert_eq!(fixture.counts()?["enroll"], 0);
    Ok(())
}

#[test]
fn callback_request_has_an_absolute_deadline_even_without_cancellation() -> TestResult {
    use std::{
        io::{Read, Write},
        net::TcpStream,
    };
    let fixture = Fixture::new()?;
    let home = Home::new()?;
    assert!(home.cli(&["up"])?.status.success());
    fixture.settings(serde_json::json!({"holdBrowser":true}))?;
    let mut login = fixture
        .login_command(&home)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    assert!(wait_until(Duration::from_secs(5), || fixture
        .home
        .0
        .join("browser-held")
        .exists()));
    let argv: Vec<String> = serde_json::from_slice(&fs::read(fixture.home.0.join("opener.json"))?)?;
    let addr = argv[0]
        .strip_prefix("http://")
        .and_then(|s| s.strip_suffix("/start"))
        .ok_or("start URL")?;
    let mut socket = TcpStream::connect(addr)?;
    socket.set_read_timeout(Some(Duration::from_millis(20)))?;
    socket.set_write_timeout(Some(Duration::from_millis(100)))?;
    let deadline = Instant::now() + Duration::from_secs(3);
    let mut closed = false;
    let mut response = Vec::new();
    while Instant::now() < deadline {
        let _ = socket.write_all(b"G");
        let mut buf = [0; 1024];
        match socket.read(&mut buf) {
            Ok(0) => {
                closed = true;
                break;
            }
            Ok(n) => response.extend_from_slice(&buf[..n]),
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
                ) => {}
            Err(_) => {
                closed = true;
                break;
            }
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    drop(socket);
    assert!(home.cli(&["login", "--cancel"])?.status.success());
    if !wait_until(Duration::from_secs(3), || {
        login.try_wait().ok().flatten().is_some()
    }) {
        login.kill()?;
    }
    let _ = login.wait_with_output()?;
    assert!(closed, "each byte extended the whole request deadline");
    let response = String::from_utf8_lossy(&response);
    assert!(response.contains("Cache-Control: no-store"));
    assert!(response.contains("Referrer-Policy: no-referrer"));
    Ok(())
}

#[test]
fn cancellation_after_post_retains_unknown_outcome_and_exact_intent_until_explicit_retry()
-> TestResult {
    let fixture = Fixture::new()?;
    let home = Home::new()?;
    assert!(home.cli(&["up"])?.status.success());
    fixture.settings(serde_json::json!({"holdEnrollResponse":true}))?;
    let mut login = fixture
        .login_command(&home)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    assert!(wait_until(Duration::from_secs(10), || fixture
        .home
        .0
        .join("enroll-committed")
        .exists()));
    assert_eq!(
        fs::read_to_string(fixture.home.0.join("enroll-committed"))?,
        "200"
    );
    let exact = fs::read(home.0.join("fabric/enrollment.json"))?;
    let mut cancel = home
        .command(&["login", "--cancel", "--json"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let timely = wait_until(Duration::from_secs(2), || {
        cancel.try_wait().ok().flatten().is_some()
    });
    fs::write(fixture.home.0.join("release-enroll"), "release")?;
    fixture.settings(serde_json::json!({}))?;
    let cancelled = successful(cancel.wait_with_output()?)?;
    assert!(timely);
    assert_eq!(
        cancelled["state"], "cancelled_outcome_unknown",
        "a sent POST cannot be claimed rolled back"
    );
    assert!(wait_until(Duration::from_secs(3), || login
        .try_wait()
        .ok()
        .flatten()
        .is_some()));
    assert!(!login.wait_with_output()?.status.success());
    std::thread::sleep(Duration::from_millis(5500));
    assert_eq!(fixture.counts()?["enroll"], 1);
    assert_eq!(
        fixture.counts()?["roster"],
        0,
        "cancelled work must not activate Registry on a tick"
    );
    assert_eq!(fs::read(home.0.join("fabric/enrollment.json"))?, exact);
    assert!(home.cli(&["down"])?.status.success());
    assert!(home.cli(&["up"])?.status.success());
    assert_eq!(
        successful(home.cli(&["login", "--status", "--json"])?)?["state"],
        "cancelled_outcome_unknown"
    );

    // Starting a retry grants a new intent; it cannot erase the unresolved old
    // POST if the user cancels again before the default read has completed.
    fixture.settings(serde_json::json!({"holdDefault":true}))?;
    let mut retry = home
        .command(&["login", "--retry", "--json"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    assert!(wait_until(Duration::from_secs(5), || fixture
        .home
        .0
        .join("default-held")
        .exists()));
    assert_eq!(
        successful(home.cli(&["login", "--cancel", "--json"])?)?["state"],
        "cancelled_outcome_unknown"
    );
    fs::write(fixture.home.0.join("release-default"), "release")?;
    fixture.settings(serde_json::json!({}))?;
    assert!(wait_until(Duration::from_secs(3), || retry
        .try_wait()
        .ok()
        .flatten()
        .is_some()));
    assert!(!retry.wait_with_output()?.status.success());
    assert_eq!(
        successful(home.cli(&["login", "--retry", "--json"])?)?["state"],
        "registry_active"
    );
    assert_eq!(fixture.counts()?["enroll"], 1);
    assert_eq!(fs::read(home.0.join("fabric/enrollment.json"))?, exact);
    Ok(())
}

#[test]
fn empty_home_is_offline_unconfigured_and_login_has_no_legacy_secrets() -> TestResult {
    let home = Home::new()?;
    let up = home.cli(&["up"])?;
    assert!(
        up.status.success(),
        "{}",
        String::from_utf8_lossy(&up.stderr)
    );
    let status = home.cli(&["login", "--status", "--json"])?;
    assert!(
        status.status.success(),
        "{}",
        String::from_utf8_lossy(&status.stderr)
    );
    let value: serde_json::Value = serde_json::from_slice(&status.stdout)?;
    assert_eq!(value["state"], "auth_required");
    assert_eq!(value["configured"], false);
    assert!(!home.0.join("fabric/account-v2.sqlite").exists());
    let rejected = home.cli(&["login", "--token", "CANARY-secret-token"])?;
    assert!(!rejected.status.success());
    assert!(!String::from_utf8_lossy(&rejected.stderr).contains("CANARY"));
    let help = home.cli(&["login", "--help"])?;
    assert!(help.status.success());
    assert!(String::from_utf8_lossy(&help.stdout).contains("--issuer"));
    assert!(!String::from_utf8_lossy(&help.stdout).contains("--token"));
    Ok(())
}

/// One raw HTTP GET to the CLI's loopback listener, as a browser would send it.
/// Returns the status line's code and the `Location` header, if any.
fn loopback_get(
    addr: &str,
    target: &str,
) -> Result<(u16, Option<String>), Box<dyn std::error::Error>> {
    use std::io::{Read, Write};
    let mut socket = std::net::TcpStream::connect(addr)?;
    socket.set_read_timeout(Some(Duration::from_secs(5)))?;
    write!(socket, "GET {target} HTTP/1.1\r\nHost: {addr}\r\n\r\n")?;
    let mut text = String::new();
    socket.read_to_string(&mut text)?;
    let status = text.split(' ').nth(1).ok_or("status")?.parse()?;
    let location = text
        .lines()
        .find_map(|line| line.strip_prefix("Location: "))
        .map(str::to_string);
    Ok((status, location))
}

/// Starts a held login and returns the CLI, its loopback address and the first
/// authorization URL the browser was sent to.
fn held_login(
    fixture: &Fixture,
    home: &Home,
) -> Result<(Child, String, String), Box<dyn std::error::Error>> {
    fixture.settings(serde_json::json!({"holdBrowser":true}))?;
    let child = fixture
        .login_command(home)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    assert!(wait_until(Duration::from_secs(5), || fixture
        .home
        .0
        .join("browser-held")
        .exists()));
    let argv: Vec<String> = serde_json::from_slice(&fs::read(fixture.home.0.join("opener.json"))?)?;
    let addr = argv[0]
        .strip_prefix("http://")
        .and_then(|s| s.strip_suffix("/start"))
        .ok_or("start URL")?
        .to_string();
    let first = fs::read_to_string(fixture.home.0.join("browser-location"))?;
    Ok((child, addr, first))
}

/// Percent-decoded value of one query parameter of an absolute URL.
fn query(url: &str, key: &str) -> Result<String, Box<dyn std::error::Error>> {
    let raw = url
        .split_once('?')
        .ok_or("query")?
        .1
        .split('&')
        .find_map(|pair| pair.strip_prefix(&format!("{key}=")))
        .ok_or("query key")?;
    let bytes = raw.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            out.push(u8::from_str_radix(&raw[i + 1..i + 3], 16)?);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    Ok(String::from_utf8(out)?)
}

fn finish_cli(mut child: Child) -> Result<std::process::Output, Box<dyn std::error::Error>> {
    if !wait_until(Duration::from_secs(5), || {
        child.try_wait().ok().flatten().is_some()
    }) {
        child.kill()?;
    }
    Ok(child.wait_with_output()?)
}

#[test]
fn interrupted_login_retries_once_on_the_same_listener_then_completes() -> TestResult {
    let fixture = Fixture::new()?;
    let home = Home::new()?;
    assert!(home.cli(&["up"])?.status.success());
    let (child, addr, first) = held_login(&fixture, &home)?;
    let (redirect, state1) = (query(&first, "redirect_uri")?, query(&first, "state")?);
    let path = redirect
        .strip_prefix(&format!("http://{addr}"))
        .ok_or("redirect")?;
    // D scenario: the account center sends the user back with login_required.
    let (status, location) = loopback_get(
        &addr,
        &format!(
            "{path}?error=login_required&error_description=Sign+in+again+to+continue&state={state1}"
        ),
    )?;
    assert_eq!(
        status, 302,
        "first interruption must start a new authorization"
    );
    let second = location.ok_or("Location")?;
    assert_ne!(
        query(&second, "state")?,
        state1,
        "retry needs a fresh state"
    );
    assert_ne!(
        query(&second, "code_challenge")?,
        query(&first, "code_challenge")?,
        "retry needs a fresh PKCE challenge"
    );
    assert_eq!(query(&second, "redirect_uri")?, redirect);
    // Browser back/replay of the first interruption must not kill the live retry.
    assert_eq!(
        loopback_get(
            &addr,
            &format!("{path}?error=login_required&state={state1}")
        )?,
        (400, None)
    );
    // The browser has a session, so the retried authorization returns a code.
    let hop = Command::new("curl")
        .args(["-s", "-o", "/dev/null", "-D", "-", "--cacert"])
        .arg(fixture.home.0.join("ca.pem"))
        .arg(&second)
        .output()?;
    let hop = String::from_utf8(hop.stdout)?;
    let callback = hop
        .lines()
        .find_map(|line| {
            line.strip_prefix("location: ")
                .or(line.strip_prefix("Location: "))
        })
        .ok_or("callback location")?
        .trim()
        .strip_prefix(&format!("http://{addr}"))
        .ok_or("callback host")?
        .to_string();
    assert_eq!(loopback_get(&addr, &callback)?.0, 200);
    let output = finish_cli(child)?;
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(fixture.counts()?["token"], 1);
    Ok(())
}

#[test]
fn second_interruption_fails_with_a_clear_message() -> TestResult {
    let fixture = Fixture::new()?;
    let home = Home::new()?;
    assert!(home.cli(&["up"])?.status.success());
    let (child, addr, first) = held_login(&fixture, &home)?;
    let redirect = query(&first, "redirect_uri")?;
    let path = redirect
        .strip_prefix(&format!("http://{addr}"))
        .ok_or("redirect")?;
    let (status, location) = loopback_get(
        &addr,
        &format!(
            "{path}?error=login_required&state={}",
            query(&first, "state")?
        ),
    )?;
    assert_eq!(status, 302);
    let state2 = query(&location.ok_or("Location")?, "state")?;
    let (status, location) = loopback_get(
        &addr,
        &format!("{path}?error=interaction_required&state={state2}"),
    )?;
    eprintln!("D#2 interaction_required -> HTTP {status}, Location {location:?}");
    assert_eq!((status, location), (400, None), "only one automatic retry");
    let output = finish_cli(child)?;
    assert!(!output.status.success());
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("登录被打断，请重新运行 `glit login`")
    );
    assert_eq!(fixture.counts()?["token"], 0);
    assert!(!addr.is_empty() && std::net::TcpStream::connect(&addr).is_err());
    Ok(())
}

#[test]
fn foreign_state_is_rejected_and_a_genuine_refusal_ends_the_login() -> TestResult {
    let fixture = Fixture::new()?;
    let home = Home::new()?;
    assert!(home.cli(&["up"])?.status.success());
    let (mut child, addr, first) = held_login(&fixture, &home)?;
    let redirect = query(&first, "redirect_uri")?;
    let path = redirect
        .strip_prefix(&format!("http://{addr}"))
        .ok_or("redirect")?;
    // A foreign or replayed state is rejected and leaves the attempt untouched.
    for target in [
        format!("{path}?error=login_required&state=forged"),
        format!("{path}?error=access_denied&state=forged"),
    ] {
        assert_eq!(loopback_get(&addr, &target)?, (400, None), "{target}");
        assert!(child.try_wait()?.is_none(), "login must stay pending");
    }
    // The genuine state with another error is the user's own refusal: it ends the login.
    let target = format!(
        "{path}?error=access_denied&state={}",
        query(&first, "state")?
    );
    assert_eq!(loopback_get(&addr, &target)?, (400, None));
    let output = finish_cli(child)?;
    assert!(!output.status.success());
    assert_eq!(fixture.counts()?["token"], 0);
    Ok(())
}

#[test]
fn a_lost_machine_comes_back_from_an_export_and_signs_in_again() -> TestResult {
    use gleanit_daemon::{export_offline_or_via_ipc, restore_offline};
    let fixture = Fixture::new()?;
    let old = Home::new()?;
    assert!(old.cli(&["up"])?.status.success());
    assert_eq!(
        successful(fixture.login(&old)?)?["state"],
        "registry_active"
    );
    assert!(old.cli(&["down"])?.status.success());
    let zip = old.0.join("sea.zip");
    let (_, recoverable) = export_offline_or_via_ipc(
        &old.0,
        &zip,
        gleanit_spine::ZipExportOptions {
            include_spine_packs: true,
        },
        Some("fixture-passphrase"),
    )?;
    assert!(recoverable);
    let keys: serde_json::Value =
        serde_json::from_slice(&fs::read(old.0.join("identity/keys.json"))?)?;
    assert!(
        keys["root_key_hex"].is_null(),
        "后台程序没开时设的口令也要锁上根密钥"
    );
    assert!(keys["root_key_sealed"].is_object());

    let new = Home::new()?;
    restore_offline(&new.0, &zip, Some("fixture-passphrase"))?;
    assert!(new.cli(&["up"])?.status.success());
    assert_eq!(
        successful(fixture.login(&new)?)?["state"],
        "registry_active"
    );
    assert_eq!(fixture.counts()?["enroll"], 1, "恢复之后不重新登记");
    Ok(())
}

/// 评分走真的服务：先领盲化的票，再不带账号地投；满一周才领得到。
#[test]
fn a_rating_is_anonymous_waits_a_while_and_can_be_changed() -> TestResult {
    let fixture = Fixture::new()?;
    let home = Home::new()?;
    assert!(home.cli(&["up"])?.status.success());
    let rate = |args: &[&str]| -> Result<(bool, String), Box<dyn std::error::Error>> {
        let mut all = vec!["rate"];
        all.extend_from_slice(args);
        let out = home.cli(&all)?;
        Ok((
            out.status.success(),
            String::from_utf8(out.stdout)? + &String::from_utf8(out.stderr)?,
        ))
    };
    assert!(rate(&[])?.1.contains("由我们担保"));
    // 没接上、没用满三天，打不了。
    let (ok, said) = rate(&["codex", "4"])?;
    assert!(!ok && said.contains("把它接上"), "{said}");
    let host = home.0.join("hosts/codex");
    fs::create_dir_all(&host)?;
    fs::write(host.join("connect.json"), "{}")?;
    let client = gleanit_daemon::IpcClient::connect_from_home(&home.0)?.ok_or("client")?;
    for day in 0..3 {
        let (ok, said) = rate(&["codex", "4"])?;
        assert!(!ok && said.contains(&format!("现在是 {day} 天")), "{said}");
        fs::write(home.0.join("test-days"), day.to_string())?;
        client.call(&gleanit_daemon::IpcRequest::HostTurnEnd {
            host: String::from("codex"),
            session_id: format!("s-{day}"),
            transcript_path: None,
        })?;
    }
    fs::write(home.0.join("test-days"), "0")?;
    let (ok, said) = rate(&["codex", "4"])?;
    assert!(!ok && said.contains("打分要先登录"), "{said}");
    successful(fixture.login(&home)?)?;
    let (ok, said) = rate(&["codex", "4", "--why", "listens"])?;
    assert!(!ok && said.contains("满七天"), "{said}");

    let db = rusqlite::Connection::open(fixture.home.0.join("metadata/metadata.sqlite"))?;
    db.busy_timeout(Duration::from_secs(5))?;
    let aged = db.execute(
        r#"UPDATE node_kv SET value=json_set(value,'$.registered_at',0) WHERE key='default'"#,
        [],
    )?;
    assert_eq!(aged, 1);
    let (ok, said) = rate(&["codex", "4", "--why", "listens"])?;
    assert!(ok, "{said}");
    let path = home.0.join("standing/ratings.json");
    let saved = || -> Result<serde_json::Value, Box<dyn std::error::Error>> {
        Ok(serde_json::from_slice(&fs::read(&path)?)?)
    };
    let mine = saved()?["mine"]["codex"].clone();
    assert!(mine.get("blind").is_none(), "拆盲之后不留盲化值");
    let count = |wanted: i64| -> Result<bool, Box<dyn std::error::Error>> {
        let until = Instant::now() + Duration::from_secs(30);
        while Instant::now() < until {
            let n: i64 = db.query_row(
                "SELECT count(*) FROM agent_ratings WHERE score=?",
                [wanted],
                |row| row.get(0),
            )?;
            if n == 1 {
                return Ok(true);
            }
            std::thread::sleep(Duration::from_millis(200));
        }
        Ok(false)
    };
    let nothing: i64 = db.query_row("SELECT count(*) FROM agent_ratings", [], |r| r.get(0))?;
    assert_eq!(nothing, 0, "还没到时候，不送");
    let due = || -> TestResult {
        let mut state = saved()?;
        state["mine"]["codex"]["send_at_ms"] = 1.into();
        fs::write(&path, state.to_string())?;
        Ok(())
    };
    due()?;
    assert!(count(4)?, "到时候送出");
    // 改主意用的还是同一张票：仍然只有一份。
    assert!(rate(&["codex", "2", "--why", "pushy"])?.0);
    due()?;
    assert!(count(2)?);
    let all: i64 = db.query_row("SELECT count(*) FROM agent_ratings", [], |r| r.get(0))?;
    assert_eq!(all, 1);

    // 票面被改过：服务不认，不再重试，原因写给用户。
    let mut state = saved()?;
    state["mine"]["codex"]["output"] = "0".repeat(128).into();
    state["mine"]["codex"]["send_at_ms"] = 1.into();
    fs::write(&path, state.to_string())?;
    let until = Instant::now() + Duration::from_secs(30);
    while !saved()?["mine"]["codex"]["send_at_ms"].is_null() && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(200));
    }
    let refused = saved()?["mine"]["codex"].clone();
    assert!(refused["send_at_ms"].is_null(), "再试也一样，不该排队重试");
    assert!(
        refused["problem"]
            .as_str()
            .is_some_and(|why| why.contains("不认这张票")),
        "{refused}"
    );

    // 云端存的两边对不上：评分里没有账号，领票的记号里没有票面。
    let row: String = db.query_row("SELECT spent||agent||season FROM agent_ratings", [], |r| {
        r.get(0)
    })?;
    let owner: String = db.query_row("SELECT owner FROM node_kv LIMIT 1", [], |r| r.get(0))?;
    assert!(!row.contains(&owner));
    let input = mine["input"].as_str().ok_or("票面")?.to_owned();
    let leaked: i64 = db.query_row(
        "SELECT count(*) FROM node_kv WHERE instr(value,?)>0 OR instr(key,?)>0",
        [&input, &input],
        |r| r.get(0),
    )?;
    assert_eq!(leaked, 0);
    assert!(rate(&["codex", "3"])?.0);
    assert!(rate(&["codex", "--withhold"])?.0);
    assert!(saved()?["mine"]["codex"]["send_at_ms"].is_null());
    assert!(rate(&[])?.1.contains("你打的：3 分，没有送出"));
    Ok(())
}
