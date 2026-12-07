//! Public pairing for the migrated integration tests; uses the one account fixture.
use super::account_fixture::Home;
use std::{
    fs,
    process::Output,
    time::{Duration, Instant},
};
pub type PairResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

pub fn json(output: Output) -> PairResult<serde_json::Value> {
    super::account_fixture::successful(output).map_err(|error| error.to_string().into())
}

pub fn complete(source: &Home, receiver: &Home) -> PairResult {
    let before: serde_json::Value =
        serde_json::from_slice(&fs::read(receiver.0.join("identity/keys.json"))?)?;
    let started = json(source.cli(&["pair", "start", "--json"])?)?;
    assert!(started["invitation"].is_object());
    assert!(started.get("short_code").is_none());
    let path = receiver.0.join("invitation.json");
    let mut tampered = started["invitation"].clone();
    tampered["deployment"]["client_id"] = "tampered-fixture-client".into();
    fs::write(&path, serde_json::to_vec(&tampered)?)?;
    assert!(
        !receiver
            .command(&["pair", "join", "--json"])
            .arg("--invitation")
            .arg(&path)
            .output()?
            .status
            .success()
    );
    fs::write(&path, serde_json::to_vec(&started["invitation"])?)?;
    let joined = json(
        receiver
            .command(&["pair", "join", "--json"])
            .arg("--invitation")
            .arg(&path)
            .output()?,
    )?;
    let fingerprint = joined["fingerprint"]
        .as_str()
        .ok_or("receiver fingerprint missing")?;
    assert!(
        !source
            .cli(&[
                "pair",
                "approve",
                "--fingerprint",
                &"0".repeat(64),
                "--json"
            ])?
            .status
            .success()
    );
    for (home, args, expected) in [
        (
            source,
            vec!["pair", "approve", "--fingerprint", fingerprint, "--json"],
            "approved",
        ),
        (receiver, vec!["pair", "resume", "--json"], "paired"),
    ] {
        let deadline = Instant::now() + Duration::from_secs(40);
        loop {
            let output = home.cli(&args)?;
            if output.status.success()
                && serde_json::from_slice::<serde_json::Value>(&output.stdout)?["state"] == expected
            {
                break;
            }
            if Instant::now() >= deadline {
                return Err(format!("public pairing did not reach {expected}").into());
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }
    let after: serde_json::Value =
        serde_json::from_slice(&fs::read(receiver.0.join("identity/keys.json"))?)?;
    for name in ["ed25519_seed_hex", "xwing_seed_hex"] {
        assert!(
            before[name] == after[name],
            "pairing changed the actual device seed"
        );
    }
    assert!(!receiver.0.join("fabric/pending_joiner.json").exists());
    assert_eq!(
        json(receiver.cli(&["pair", "resume", "--json"])?)?["state"],
        "paired"
    );
    Ok(())
}
