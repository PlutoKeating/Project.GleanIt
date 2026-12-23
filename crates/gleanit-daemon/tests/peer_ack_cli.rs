//! ACK-only recovery via public CLI; real synthetic HTTPS/DirectIp, no copied identity.
#[path = "account_controller/common.rs"]
mod common;
use common::*;
use gleanit_daemon::pair_adopt::{AdoptionGate, AdoptionPhase, adoption_gate};
use serde_json::Value;
use std::{
    collections::BTreeMap,
    fs,
    path::Path,
    process::Stdio,
    time::{Duration, Instant},
};
type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

fn until(stage: &str, mut condition: impl FnMut() -> TestResult<bool>) -> TestResult {
    let deadline = Instant::now() + Duration::from_secs(30);
    while Instant::now() < deadline {
        if condition()? {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    Err(format!("ACK integration did not reach stage={stage}").into())
}

fn approve(source: &Home, recipient: &Home) -> TestResult<String> {
    let started = successful(source.cli(&["pair", "start", "--json"])?)?;
    let id = started["pairing_id"]
        .as_str()
        .ok_or("pairing id")?
        .to_owned();
    let path = recipient.0.join("invitation.json");
    fs::write(&path, serde_json::to_vec(&started["invitation"])?)?;
    let joined = successful(
        recipient
            .command(&["pair", "join", "--json"])
            .arg("--invitation")
            .arg(path)
            .output()?,
    )?;
    let fingerprint = joined["fingerprint"]
        .as_str()
        .ok_or("independent receiver fingerprint")?;
    until("public_approve_direct_add", || {
        let output = source.cli(&["pair", "approve", "--fingerprint", fingerprint, "--json"])?;
        if !output.status.success() {
            eprintln!(
                "stage=public_approve_direct_add error={}",
                String::from_utf8_lossy(&output.stderr)
            );
            return Ok(false);
        }
        Ok(serde_json::from_slice::<Value>(&output.stdout)?["state"] == "approved")
    })?;
    Ok(id)
}

fn credentials(home: &Home) -> TestResult<(String, String)> {
    let db = rusqlite::Connection::open_with_flags(
        home.0.join("fabric/account-v2.sqlite"),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )?;
    Ok((
        db.query_row(
            "SELECT json_array(profile,seal_agent_id,device,sealed_profile) FROM config",
            [],
            |r| r.get(0),
        )?,
        db.query_row(
            "SELECT json_array(state,generation,hex(owner),current,pending,operation) FROM session",
            [],
            |r| r.get(0),
        )?,
    ))
}

fn tree(path: &Path) -> TestResult<BTreeMap<String, Vec<u8>>> {
    let mut files = BTreeMap::new();
    for entry in fs::read_dir(path)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if entry.file_type()?.is_dir() {
            for (child, bytes) in tree(&entry.path())? {
                files.insert(format!("{name}/{child}"), bytes);
            }
        } else {
            files.insert(name, fs::read(entry.path())?);
        }
    }
    Ok(files)
}

fn committed(home: &Home) -> TestResult<bool> {
    Ok(
        matches!(adoption_gate(&home.0)?, AdoptionGate::Committed(status) if status.phase == AdoptionPhase::Committed),
    )
}

#[test]
fn public_cli_lost_ack_then_third_peer_add_resumes_without_readding_or_replacing_local_material()
-> TestResult {
    let fixture = Fixture::new()?;
    let a = Home::new()?;
    let b = Home::new()?;
    let c = Home::new()?;
    for (index, home) in [&a, &b, &c].iter().enumerate() {
        assert!(home.cli(&["up"])?.status.success());
        assert_eq!(
            successful(fixture.login(home)?)?["state"],
            if index == 0 {
                "registry_active"
            } else {
                "pairing_required"
            }
        );
    }
    let original_keys: Value = serde_json::from_slice(&fs::read(b.0.join("identity/keys.json"))?)?;
    let original_credentials = credentials(&b)?;
    let pair_id = approve(&a, &b)?;
    assert_eq!(fixture.counts()?["appendPosts"], 1);
    // Public resume restarts and commits adoption before it reads the roster again.
    // Pause that real HTTP request, then inject the existing atomic-write failure
    // at ACK completion. No private journal encoding or controller test hook.
    fixture.settings(serde_json::json!({"stepRoster": true}))?;
    let resume = b
        .command(&["pair", "resume", "--json"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let held = until("committed_before_first_ack", || {
        let Ok(turn) = fs::read_to_string(fixture.home.0.join("roster-held")) else {
            return Ok(false);
        };
        if committed(&b)? {
            fs::write(
                b.0.join("fabric/peer_adoption.json.fail"),
                b"lose local ACK completion",
            )?;
            return Ok(true);
        }
        fs::write(fixture.home.0.join("roster-released"), turn)?;
        Ok(false)
    });
    // Release on RED as well, so the fixture and CLI can finish cleanly.
    fs::write(fixture.home.0.join("roster-released"), u32::MAX.to_string())?;
    let first = resume.wait_with_output()?;
    held?;
    assert!(
        !first.status.success(),
        "injected ACK journal failure must reach the public CLI"
    );
    assert!(
        a.0.join(format!("fabric/peer_deliveries/{pair_id}.json"))
            .is_file(),
        "stage=first_ack_delivery: sender must have recorded the actual ACK; error={}",
        String::from_utf8_lossy(&first.stderr)
    );
    assert!(
        committed(&b)?,
        "lost local ACK result must remain Committed"
    );
    assert!(
        !b.0.join("fabric/peer_adoption.json.fail").exists(),
        "fault must be consumed at the ACK write"
    );
    fixture.settings(serde_json::json!({}))?;
    let installed_keys = fs::read(b.0.join("identity/keys.json"))?;
    let installed: Value = serde_json::from_slice(&installed_keys)?;
    for seed in ["ed25519_seed_hex", "xwing_seed_hex"] {
        assert!(
            installed[seed] == original_keys[seed],
            "device seed changed"
        );
    }
    let identity = fs::read(b.0.join("identity/sovereign_state.json"))?;
    let backup_path = b.0.join(format!("before-pairing-{pair_id}"));
    let backup = tree(&backup_path)?;
    assert!(!backup.is_empty());
    assert!(
        credentials(&b)? == original_credentials,
        "account credentials changed"
    );
    let operation: Value =
        serde_json::from_slice(&fs::read(b.0.join("fabric/pairing-operation.json"))?)?;
    let journal = fs::read(b.0.join("fabric/peer_adoption.json"))?;
    let prepared_root = fs::read(a.0.join(format!("fabric/prepared_peer_roots/{pair_id}.json")))?;
    // C supplies its actual independent device and DirectIp proof; only the
    // public approval writes its Add. ACK recovery below must not append at all.
    let third_pair = approve(&a, &c)?;
    assert!(pair_id != third_pair, "third peer needs a distinct pairing");
    assert_eq!(fixture.counts()?["appendPosts"], 2);
    for home in [&a, &b] {
        successful(home.cli(&["login", "--refresh", "--json"])?)?;
        assert_eq!(
            successful(home.cli(&["login", "--status", "--json"])?)?["roster_height"],
            3
        );
    }
    assert!(
        fs::read(b.0.join("fabric/peer_adoption.json"))? == journal,
        "original journal changed before ACK retry"
    );
    until("ack_resume_after_legal_add", || {
        let output = b.cli(&["pair", "resume", "--json"])?;
        assert_eq!(
            fixture.counts()?["appendPosts"],
            2,
            "ACK retry re-Added a device"
        );
        if !output.status.success() {
            assert!(committed(&b)?);
            assert!(
                fs::read(b.0.join("fabric/peer_adoption.json"))? == journal,
                "failed ACK retry changed original journal"
            );
            eprintln!(
                "stage=ack_resume_after_legal_add error={}",
                String::from_utf8_lossy(&output.stderr)
            );
            return Ok(false);
        }
        Ok(serde_json::from_slice::<Value>(&output.stdout)?["state"] == "paired")
    })?;
    assert!(
        matches!(adoption_gate(&b.0)?, AdoptionGate::Committed(status) if status.phase == AdoptionPhase::Acked)
    );
    assert_eq!(
        successful(b.cli(&["pair", "resume", "--json"])?)?["state"],
        "paired"
    );
    assert_eq!(fixture.counts()?["appendPosts"], 2);
    assert_eq!(fixture.counts()?["enroll"], 1);
    assert!(
        fs::read(b.0.join("identity/keys.json"))? == installed_keys,
        "ACK replaced installed keys"
    );
    assert!(
        fs::read(b.0.join("identity/sovereign_state.json"))? == identity,
        "ACK replaced installed identity"
    );
    assert!(tree(&backup_path)? == backup, "ACK changed original backup");
    assert!(
        fs::read(a.0.join(format!("fabric/prepared_peer_roots/{pair_id}.json")))? == prepared_root,
        "ACK replaced original protected Root"
    );
    assert!(
        credentials(&b)? == original_credentials,
        "ACK changed credentials"
    );
    let after: Value =
        serde_json::from_slice(&fs::read(b.0.join("fabric/pairing-operation.json"))?)?;
    for field in [
        "invitation",
        "start_body",
        "join_body",
        "response",
        "independent_fingerprint",
        "approved_checkpoint",
        "approved_entries",
        "local_agent",
        "device",
    ] {
        assert!(
            after["intent"][field] == operation["intent"][field],
            "original approval changed: {field}"
        );
    }
    assert_eq!(
        successful(b.cli(&["login", "--status", "--json"])?)?["roster_height"],
        3
    );
    Ok(())
}
