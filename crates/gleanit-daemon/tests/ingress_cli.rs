//! Default public ingress composition, with synthetic identities/services only.
#[path = "account_controller/common.rs"]
mod common;
#[path = "ingress_cli/host.rs"]
mod host;
use common::*;
use std::{
    fs,
    io::Write,
    process::Stdio,
    time::{Duration, Instant},
};
type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

fn wait_business(stage: &str, mut ready: impl FnMut() -> TestResult<bool>) -> TestResult {
    let deadline = Instant::now() + Duration::from_secs(25);
    while Instant::now() < deadline {
        if ready()? {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(40));
    }
    Err(format!("actual ingress business stage missing: {stage}").into())
}

fn daemon_tail(home: &Home) -> String {
    let log = fs::read_to_string(home.0.join("run/daemon.log")).unwrap_or_default();
    let lines: Vec<_> = log.lines().collect();
    lines[lines.len().saturating_sub(12)..].join(" | ")
}

#[test]
fn public_source_dispatch_is_durable_once_across_duplicate_restart_and_edit() -> TestResult {
    let script =
        std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/ingress_cli/source.mjs");
    let fixture = Fixture::with_server(&script)?;
    let home = Home::new()?;
    let host = host::Host::new()?;
    host.up(&home, &fixture.origin)?;
    successful(fixture.login(&home)?)?;
    let mut input = serde_json::json!({"name":"bot","identity":{"kind":"telegram","bot_id":42},
        "workspace_dir":host.repo,"verifier_dag":host.verifier,
        "transport":{"api_origin":fixture.origin,"websocket_origins":[],"ca_der":[fs::read(fixture.home.0.join("ca.der"))?]}});
    let config = successful(configure(&home, &input)?)?;
    let source_id = config["source_id"].as_str().ok_or("source")?;
    let inbox = home
        .0
        .join(format!("fabric/ingress/{source_id}/inbox.sqlite"));
    fs::write(
        fixture.home.0.join("ingress-settings.json"),
        serde_json::json!({"db":inbox}).to_string(),
    )?;
    input["credential"] = "synthetic-secret".into();
    successful(configure(&home, &input)?)?;
    observe_source(&fixture, "source_ack", |v| {
        v["positiveOffsets"]
            .as_array()
            .is_some_and(|a| a.contains(&serde_json::json!(11)))
    })?;
    let spine = || {
        rusqlite::Connection::open_with_flags(
            home.0.join("spine/spine.sqlite"),
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
    };
    wait_business("signed_message_admission", || {
        Ok(spine()?.query_row("SELECT count(*) FROM spine_events WHERE json_extract(payload_utf8,'$.kind')='channel.message'", [], |r| r.get::<_, i64>(0))? == 1)
    })?;
    wait_business("actual_managed_host", || {
        Ok(host.repo.join("ingress-executions").exists())
    })
    .map_err(|e| format!("{e}; daemon tail: {}", daemon_tail(&home)))?;
    assert_eq!(
        fs::read_to_string(host.repo.join("ingress-executions"))?.trim(),
        "1"
    );
    let original_run: String = spine()?.query_row("SELECT run_id FROM runs", [], |r| r.get(0))?;
    assert!(home.cli(&["down"])?.status.success());
    fs::write(
        fixture.home.0.join("ingress-settings.json"),
        serde_json::json!({"db":inbox,"replay":true}).to_string(),
    )?;
    host.up(&home, &fixture.origin)?;
    // Positive offsets from before the restart prove nothing here: wait until the
    // restarted source has received the duplicate and moved past it.
    observe_telegram(&fixture, "restarted_duplicate_confirmed", "replay")?;
    fs::write(
        fixture.home.0.join("ingress-settings.json"),
        serde_json::json!({"db":inbox,"edit":true,"ignored":true}).to_string(),
    )?;
    observe_source(&fixture, "edit_and_ignored_ack", |v| {
        v["positiveOffsets"]
            .as_array()
            .is_some_and(|a| a.contains(&serde_json::json!(13)))
    })?;
    wait_business("edit_updates_original_message", || {
        Ok(spine()?.query_row(
            "SELECT count(*) FROM messages WHERE content='synthetic edited ingress'",
            [],
            |r| r.get::<_, i64>(0),
        )? == 1)
    })?;
    // The admitted edit must also be resolved in the inbox: an item left Pending is
    // re-admitted on every 5 s drain tick and keeps occupying the backlog allowance.
    let unresolved = || -> TestResult<i64> {
        let db = rusqlite::Connection::open_with_flags(
            &inbox,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )?;
        Ok(db.query_row("SELECT count(*) FROM inbox_objects WHERE scope='' AND name GLOB 'queue/*' AND json_extract(data,'$.state') IN ('pending','unknown')", [], |r| r.get(0))?)
    };
    wait_business("edit_resolved_in_inbox", || Ok(unresolved()? == 0))
        .map_err(|e| format!("{e}; daemon tail: {}", daemon_tail(&home)))?;
    let edit_admissions = || -> TestResult<i64> {
        Ok(spine()?.query_row("SELECT count(*) FROM spine_events WHERE json_extract(payload_utf8,'$.kind')='channel.message_edit'", [], |r| r.get(0))?)
    };
    assert_eq!(edit_admissions()?, 1);
    // Outlive one full drain tick: the resolved edit stays resolved and is not admitted again.
    std::thread::sleep(Duration::from_millis(5_500));
    assert_eq!(unresolved()?, 0);
    assert_eq!(edit_admissions()?, 1);
    assert_eq!(
        spine()?.query_row("SELECT count(*) FROM runs", [], |r| r.get::<_, i64>(0))?,
        1
    );
    assert_eq!(
        spine()?.query_row("SELECT run_id FROM runs", [], |r| r.get::<_, String>(0))?,
        original_run
    );
    assert_eq!(spine()?.query_row("SELECT count(*) FROM spine_events WHERE json_extract(payload_utf8,'$.kind')='channel.message'", [], |r| r.get::<_, i64>(0))?, 1);
    assert_eq!(
        fs::read_to_string(host.repo.join("ingress-executions"))?.trim(),
        "1"
    );
    assert!(home.cli(&["down"])?.status.success());
    assert_eq!(fixture.counts()?["enroll"], 1);
    let _ = &host.resources; // keep the synthetic worker/repository owner alive
    Ok(())
}

fn observe_telegram(fixture: &Fixture, stage: &str, update: &str) -> TestResult {
    observe(fixture, "ingress-telegram.json", stage, |v| {
        v["confirmed"]
            .as_array()
            .is_some_and(|a| a.contains(&serde_json::json!(update)))
    })
    .map(drop)
}

fn observe_source(
    fixture: &Fixture,
    stage: &str,
    predicate: impl Fn(&serde_json::Value) -> bool,
) -> TestResult<serde_json::Value> {
    observe(fixture, "ingress-observed.json", stage, predicate)
}

fn observe(
    fixture: &Fixture,
    file: &str,
    stage: &str,
    predicate: impl Fn(&serde_json::Value) -> bool,
) -> TestResult<serde_json::Value> {
    let deadline = Instant::now() + Duration::from_secs(12);
    while Instant::now() < deadline {
        match fs::read(fixture.home.0.join(file)) {
            Ok(bytes) => {
                let value: serde_json::Value = serde_json::from_slice(&bytes)?;
                if predicate(&value) {
                    return Ok(value);
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => (),
            Err(error) => return Err(error.into()),
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    Err(format!("source fixture stage not reached: {stage}").into())
}

#[test]
fn public_configured_wss_ingress_acks_durably_and_closes_on_account_loss_before_down() -> TestResult
{
    let script = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/ingress_runtime/fixture.mjs");
    let fixture = Fixture::with_server(&script)?;
    let home = Home::new()?;
    assert!(home.cli(&["up"])?.status.success());
    successful(fixture.login(&home)?)?;
    let mut input = serde_json::json!({
        "name":"stream", "identity":{"kind":"ding_talk","client_id":"client-test"},
        "workspace_dir":home.0,
        "transport":{"api_origin":fixture.origin,"websocket_origins":[fixture.origin.replacen("https:","wss:",1)],"ca_der":[fs::read(fixture.home.0.join("ca.der"))?]}
    });
    let configured = successful(configure(&home, &input)?)?;
    assert_eq!(configured["state"], "waiting_credentials");
    let id = configured["source_id"].as_str().ok_or("source id")?;
    let db = home.0.join(format!("fabric/ingress/{id}/inbox.sqlite"));
    fs::write(
        fixture.home.0.join("ingress-settings.json"),
        serde_json::json!({"db":db,"duplicate":true}).to_string(),
    )?;
    input["credential"] = "synthetic-secret".into();
    successful(configure(&home, &input)?)?;
    let accepted = observe_source(&fixture, "actual_durable_ack", |v| {
        v["acks"].as_u64().is_some_and(|n| n >= 2)
    })?;
    assert_eq!(accepted["connections"], 1);
    assert_eq!(accepted["failures"].as_array().map(Vec::len), Some(0));
    // The existing fixture checks actual Inbox rows and the authenticated Receipt
    // at each real ACK. This lifecycle test does not stand in for business dispatch.
    let connection =
        rusqlite::Connection::open_with_flags(&db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    assert_eq!(
        connection.query_row(
            "SELECT count(*) FROM inbox_objects WHERE scope='' AND name GLOB 'events/*'",
            [],
            |r| r.get::<_, i64>(0)
        )?,
        1
    );
    drop(connection);
    fixture.settings(serde_json::json!({"forbidden":true}))?;
    let stopped = observe_source(&fixture, "account_loss_closes_source", |v| {
        v["closes"].as_u64().is_some_and(|n| n >= 1)
    })?;
    assert_eq!(stopped["connections"], 1);
    assert!(home.cli(&["down"])?.status.success());
    let lock = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(home.0.join("daemon.lock"))?;
    lock.try_lock()?;
    assert!(!home.0.join("run/daemon.json").exists());
    let daemon_log = fs::read_to_string(home.0.join("run/daemon.log"))?;
    assert!(!daemon_log.contains("synthetic-secret"));
    for path in [
        home.0.join("spine/spine.sqlite"),
        home.0.join("spine/spine.sqlite-wal"),
    ] {
        if path.exists() {
            assert!(
                !fs::read(path)?
                    .windows(b"synthetic-secret".len())
                    .any(|window| window == b"synthetic-secret"),
                "ingress credential was stored unsealed"
            );
        }
    }
    Ok(())
}

fn configure(home: &Home, value: &serde_json::Value) -> TestResult<std::process::Output> {
    let mut child = home
        .command(&[
            "channel",
            "ingress",
            "configure",
            "--config-stdin",
            "--json",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    child
        .stdin
        .take()
        .ok_or("configuration stdin")?
        .write_all(&serde_json::to_vec(value)?)?;
    Ok(child.wait_with_output()?)
}

#[test]
fn public_ingress_configuration_is_stable_and_does_not_inherit_outbound_credentials() -> TestResult
{
    let fixture = Fixture::new()?;
    fixture.settings(serde_json::json!({}))?;
    let home = Home::new()?;
    fs::create_dir(home.0.join("secrets"))?;
    fs::write(
        home.0.join("secrets/telegram.json"),
        r#"{"token":"OUTBOUND_CANARY_NOT_INGRESS"}"#,
    )?;
    assert!(home.cli(&["up"])?.status.success());
    assert_eq!(
        successful(fixture.login(&home)?)?["state"],
        "registry_active"
    );
    let input = serde_json::json!({"name":"telegram","identity":{"kind":"telegram","bot_id":42},"workspace_dir":home.0});
    let first = successful(configure(&home, &input)?)?;
    let id = first["source_id"]
        .as_str()
        .ok_or("stable source id")?
        .to_owned();
    assert!(!id.is_empty());
    assert_eq!(first["state"], "waiting_credentials");
    let second = successful(configure(&home, &input)?)?;
    assert_eq!(second["source_id"], id);
    assert_eq!(second["state"], "waiting_credentials");
    assert!(home.cli(&["down"])?.status.success());
    assert!(home.cli(&["up"])?.status.success());
    let status = successful(home.cli(&[
        "channel", "ingress", "status", "--name", "telegram", "--json",
    ])?)?;
    assert_eq!(status["source_id"], id);
    assert_eq!(status["state"], "waiting_credentials");
    for kind in ["wecom", "webhook", "imap"] {
        let unsupported =
            serde_json::json!({"name":kind,"identity":{"kind":kind},"workspace_dir":home.0});
        assert!(!configure(&home, &unsupported)?.status.success());
    }
    assert!(
        home.cli(&["channel", "status", "--json"])?.status.success(),
        "outbound/local channel surface remains available"
    );
    assert_eq!(fixture.counts()?["enroll"], 1);
    Ok(())
}
