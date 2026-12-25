//! Public pairing for the migrated integration tests; uses the one account fixture.
use super::account_fixture::{Fixture, Home};
use std::{
    fs,
    process::Output,
    time::{Duration, Instant},
};
pub type PairResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

pub fn json(output: Output) -> PairResult<serde_json::Value> {
    super::account_fixture::successful(output).map_err(|error| error.to_string().into())
}

/// 加入端登记的地址所用的数据端口，必须先向 STUN 清单探测过；它此时还没有入册。
fn assert_probed_before_join(fixture: &Fixture, receiver: &Home) -> PairResult {
    let saved: serde_json::Value =
        serde_json::from_slice(&fs::read(receiver.0.join("fabric/pairing-operation.json"))?)?;
    let ports = |list: &serde_json::Value| -> Vec<u16> {
        list.as_array()
            .into_iter()
            .flatten()
            .filter_map(|a| a.as_str()?.parse::<std::net::SocketAddr>().ok())
            .map(|a| a.port())
            .collect()
    };
    let published = ports(&saved["intent"]["response"]["join"]["candidates"]);
    let probed = ports(&serde_json::from_slice(&fs::read(
        fixture.home.0.join("stun-sources.json"),
    )?)?);
    assert!(!published.is_empty());
    assert!(
        published.iter().all(|port| probed.contains(port)),
        "joiner published {published:?} without probing (probed: {probed:?})"
    );
    Ok(())
}

pub fn complete(fixture: &Fixture, source: &Home, receiver: &Home) -> PairResult {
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
    assert_probed_before_join(fixture, receiver)?;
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
