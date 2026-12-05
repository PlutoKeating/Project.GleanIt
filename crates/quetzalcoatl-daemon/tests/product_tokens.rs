#![forbid(unsafe_code)]
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::todo)]

use std::error::Error;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use quetzalcoatl_crypto::{
    AccountRootKey, DeviceIdentity, DeviceSealedSecret, EpochKeyRing, PackCompartment,
    seal_for_device,
};
use quetzalcoatl_daemon::product_tokens::{
    ProductConnectionId, ProductTarget, ProductToken, ProductTokenFamily, ProductTokenPurpose,
    ProductTokenVault,
};
use quetzalcoatl_spine::{RusqliteWalStore, SpineEngine, ZipExportOptions};
use quetzalcoatl_types::{AgentId, DeviceId, HlcTimestamp};
use rusqlite::{Connection, params};
use zeroize::Zeroizing;

type TestResult = Result<(), Box<dyn Error>>;

const TOKEN_CANARY: &str = "qz-product-token-canary-2b1-7d6f1c";

struct TempDirGuard(PathBuf);

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn temp_home(test_name: &str) -> Result<(PathBuf, TempDirGuard), Box<dyn Error>> {
    let path = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!(
        "qz_product_tokens_{test_name}_{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&path);
    fs::create_dir_all(&path)?;
    Ok((path.clone(), TempDirGuard(path)))
}

fn any_file_contains(root: &Path, needle: &[u8]) -> Result<Option<PathBuf>, Box<dyn Error>> {
    for entry in fs::read_dir(root)? {
        let path = entry?.path();
        if path.is_dir() {
            if let Some(found) = any_file_contains(&path, needle)? {
                return Ok(Some(found));
            }
            continue;
        }
        let bytes = fs::read(&path)?;
        if bytes.windows(needle.len()).any(|window| window == needle) {
            return Ok(Some(path));
        }
    }
    Ok(None)
}

fn bytes_contain(haystack: &[u8], needle: &[u8]) -> bool {
    !needle.is_empty()
        && haystack
            .windows(needle.len())
            .any(|window| window == needle)
}

fn readable_zip_bytes(path: &Path) -> Result<Vec<u8>, Box<dyn Error>> {
    let file = fs::File::open(path)?;
    let mut archive = zip::ZipArchive::new(file)?;
    let mut out = Vec::new();
    for index in 0..archive.len() {
        let mut entry = archive.by_index(index)?;
        if entry.is_dir() {
            continue;
        }
        std::io::copy(&mut entry, &mut out)?;
    }
    Ok(out)
}

fn sayit_family(agent_id: AgentId) -> Result<ProductTokenFamily, Box<dyn Error>> {
    make_family(
        ProductTarget::SayIt,
        agent_id,
        "sayit-connection-01",
        ProductTokenPurpose::GleanItStructure,
    )
}

fn make_family(
    target: ProductTarget,
    agent_id: AgentId,
    connection_id: &str,
    purpose: ProductTokenPurpose,
) -> Result<ProductTokenFamily, Box<dyn Error>> {
    Ok(ProductTokenFamily::new(
        target,
        agent_id,
        ProductConnectionId::parse(connection_id)?,
        purpose,
    )?)
}

fn value_rows(db_path: &Path) -> Result<Vec<(String, String)>, Box<dyn Error>> {
    let connection = Connection::open(db_path)?;
    let mut statement = connection.prepare(
        "SELECT blob_key, payload_json FROM private_blobs
         WHERE blob_key LIKE 'product-token/v1/value/%' ORDER BY blob_key",
    )?;
    let rows = statement.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
    Ok(rows.collect::<Result<Vec<_>, _>>()?)
}

fn product_rows(db_path: &Path) -> Result<Vec<(String, String)>, Box<dyn Error>> {
    let connection = Connection::open(db_path)?;
    let mut statement = connection.prepare(
        "SELECT blob_key, payload_json FROM private_blobs
         WHERE blob_key LIKE 'product-token/v1/%' ORDER BY blob_key",
    )?;
    let rows = statement.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
    Ok(rows.collect::<Result<Vec<_>, _>>()?)
}

#[test]
fn product_names_reject_path_injection_and_unsupported_purpose_pairs() {
    for invalid in ["", ".", "..", "../escape", "with/slash", "nul\0byte"] {
        assert!(ProductConnectionId::parse(invalid).is_err());
    }
    let agent_id = AgentId::new_v4();
    let connection = ProductConnectionId::parse("connection-01");
    assert!(connection.is_ok());
    let Some(connection) = connection.ok() else {
        return;
    };
    assert!(
        ProductTokenFamily::new(
            ProductTarget::SayIt,
            agent_id,
            connection,
            ProductTokenPurpose::Behavior,
        )
        .is_err()
    );
    let family = sayit_family(agent_id);
    assert!(family.is_ok());
    if let Ok(family) = family {
        assert!(family.at_generation(0).is_err());
    }
}

#[test]
fn token_is_device_sealed_in_sqlite_and_opens_after_restart() -> TestResult {
    let (home, _guard) = temp_home("restart")?;
    let db_path = home.join("spine.sqlite");
    let agent_id = AgentId::new_v4();
    let device = DeviceIdentity::generate(DeviceId::new_v4())?;
    let family = sayit_family(agent_id)?;
    let tuple = family.at_generation(1)?;

    {
        let mut store = RusqliteWalStore::open(&db_path)?;
        let mut vault = ProductTokenVault::new(&mut store, agent_id, &device);
        vault.store(
            &tuple,
            ProductToken::new(Zeroizing::new(String::from(TOKEN_CANARY))),
        )?;
        let opened = vault.load_expected(&tuple)?;
        assert_eq!(opened.expose(), TOKEN_CANARY);
    }

    assert_eq!(
        any_file_contains(&home, TOKEN_CANARY.as_bytes())?,
        None,
        "token plaintext must not enter SQLite, WAL or SHM"
    );
    let persisted = product_rows(&db_path)?;
    assert_eq!(persisted.len(), 2, "one value and one current marker");
    for (_, payload_json) in persisted {
        let _: DeviceSealedSecret = serde_json::from_str(&payload_json)?;
        assert!(!payload_json.contains(TOKEN_CANARY));
    }

    let mut reopened = RusqliteWalStore::open(&db_path)?;
    let mut vault = ProductTokenVault::new(&mut reopened, agent_id, &device);
    let opened = vault.load_expected(&tuple)?;
    assert_eq!(opened.expose(), TOKEN_CANARY);
    Ok(())
}

#[test]
fn storing_the_same_token_twice_uses_fresh_hpke_ciphertext() -> TestResult {
    let (home, _guard) = temp_home("fresh_ciphertext")?;
    let db_path = home.join("spine.sqlite");
    let agent_id = AgentId::new_v4();
    let device = DeviceIdentity::generate(DeviceId::new_v4())?;
    let family = sayit_family(agent_id)?;
    let tuple = family.at_generation(1)?;
    let mut store = RusqliteWalStore::open(&db_path)?;

    {
        let mut vault = ProductTokenVault::new(&mut store, agent_id, &device);
        vault.store(
            &tuple,
            ProductToken::new(Zeroizing::new(String::from(TOKEN_CANARY))),
        )?;
    }
    let first = value_rows(&db_path)?;
    assert_eq!(first.len(), 1);

    {
        let mut vault = ProductTokenVault::new(&mut store, agent_id, &device);
        vault.store(
            &tuple,
            ProductToken::new(Zeroizing::new(String::from(TOKEN_CANARY))),
        )?;
    }
    let second = value_rows(&db_path)?;
    assert_eq!(second.len(), 1);
    assert_eq!(first[0].0, second[0].0);
    assert_ne!(first[0].1, second[0].1, "HPKE must use fresh randomness");
    Ok(())
}

#[test]
fn wrong_tuple_device_name_or_aad_fails_closed() -> TestResult {
    let (home, _guard) = temp_home("tuple_isolation")?;
    let db_path = home.join("spine.sqlite");
    let agent_id = AgentId::new_v4();
    let other_agent = AgentId::new_v4();
    let device = DeviceIdentity::generate(DeviceId::new_v4())?;
    let other_device = DeviceIdentity::generate(DeviceId::new_v4())?;
    let family = make_family(
        ProductTarget::JellIt,
        agent_id,
        "jellit-connection-01",
        ProductTokenPurpose::Behavior,
    )?;
    let tuple = family.at_generation(7)?;
    let mut store = RusqliteWalStore::open(&db_path)?;
    {
        let mut vault = ProductTokenVault::new(&mut store, agent_id, &device);
        vault.store(
            &tuple,
            ProductToken::new(Zeroizing::new(String::from(TOKEN_CANARY))),
        )?;
    }

    let wrong_families = [
        make_family(
            ProductTarget::SayIt,
            agent_id,
            "jellit-connection-01",
            ProductTokenPurpose::GleanItStructure,
        )?,
        make_family(
            ProductTarget::JellIt,
            other_agent,
            "jellit-connection-01",
            ProductTokenPurpose::Behavior,
        )?,
        make_family(
            ProductTarget::JellIt,
            agent_id,
            "jellit-connection-02",
            ProductTokenPurpose::Behavior,
        )?,
        make_family(
            ProductTarget::JellIt,
            agent_id,
            "jellit-connection-01",
            ProductTokenPurpose::Feedback,
        )?,
    ];
    for wrong_family in &wrong_families {
        let wrong_tuple = wrong_family.at_generation(7)?;
        let mut vault = ProductTokenVault::new(&mut store, agent_id, &device);
        assert!(vault.load_expected(&wrong_tuple).is_err());
    }
    {
        let mut vault = ProductTokenVault::new(&mut store, agent_id, &device);
        assert!(vault.load_expected(&family.at_generation(8)?).is_err());
    }

    {
        let mut wrong_device_vault = ProductTokenVault::new(&mut store, agent_id, &other_device);
        assert!(wrong_device_vault.load_expected(&tuple).is_err());
    }

    let rows = value_rows(&db_path)?;
    let (original_key, original_payload) = &rows[0];
    let connection = Connection::open(&db_path)?;
    let wrong_name = original_key.replace("jellit-connection-01", "jellit-connection-02");
    let wrong_name_sealed = seal_for_device(
        agent_id,
        &device.public_record(),
        &wrong_name,
        TOKEN_CANARY.as_bytes(),
    )?;
    connection.execute(
        "UPDATE private_blobs SET payload_json = ?1 WHERE blob_key = ?2",
        params![serde_json::to_string(&wrong_name_sealed)?, original_key],
    )?;
    {
        let mut vault = ProductTokenVault::new(&mut store, agent_id, &device);
        let wrong_name_error = vault
            .load_expected(&tuple)
            .err()
            .ok_or("name mismatch unexpectedly opened a token")?;
        assert!(wrong_name_error.to_string().contains("AAD"));
        assert!(!wrong_name_error.to_string().contains(TOKEN_CANARY));
    }

    let mut sealed: serde_json::Value = serde_json::from_str(original_payload)?;
    sealed["aad_utf8"] = serde_json::Value::String(String::from("wrong-aad"));
    connection.execute(
        "UPDATE private_blobs SET payload_json = ?1 WHERE blob_key = ?2",
        params![serde_json::to_string(&sealed)?, original_key],
    )?;
    let mut vault = ProductTokenVault::new(&mut store, agent_id, &device);
    let wrong_aad_error = vault
        .load_expected(&tuple)
        .err()
        .ok_or("AAD mismatch unexpectedly opened a token")?;
    assert!(!wrong_aad_error.to_string().contains(TOKEN_CANARY));
    Ok(())
}

#[test]
fn rotation_publishes_only_the_new_generation_and_removes_the_old_blob_row() -> TestResult {
    let (home, _guard) = temp_home("rotation")?;
    let db_path = home.join("spine.sqlite");
    let agent_id = AgentId::new_v4();
    let device = DeviceIdentity::generate(DeviceId::new_v4())?;
    let family = sayit_family(agent_id)?;
    let generation_one = family.at_generation(1)?;
    let mut store = RusqliteWalStore::open(&db_path)?;
    {
        let mut vault = ProductTokenVault::new(&mut store, agent_id, &device);
        vault.store(
            &generation_one,
            ProductToken::new(Zeroizing::new(String::from("old-product-token"))),
        )?;
    }
    let old_rows = value_rows(&db_path)?;
    assert_eq!(old_rows.len(), 1);
    let (old_blob_key, old_ciphertext) = old_rows[0].clone();

    let generation_two = {
        let mut vault = ProductTokenVault::new(&mut store, agent_id, &device);
        vault.rotate(
            &family,
            2,
            ProductToken::new(Zeroizing::new(String::from("new-product-token"))),
        )?
    };
    assert_eq!(generation_two, family.at_generation(2)?);
    {
        let mut vault = ProductTokenVault::new(&mut store, agent_id, &device);
        assert!(vault.load_expected(&generation_one).is_err());
        assert_eq!(
            vault.load_expected(&generation_two)?.expose(),
            "new-product-token"
        );
    }
    let rows_after_rotation = value_rows(&db_path)?;
    assert_eq!(
        rows_after_rotation.len(),
        1,
        "rotation left rows behind: {rows_after_rotation:?}"
    );
    // Even if stale ciphertext is copied back into the database, caller-supplied expected
    // generation remains authoritative.
    let connection = Connection::open(&db_path)?;
    connection.execute(
        "INSERT INTO private_blobs (blob_key, payload_json, updated_hlc_hex)
         VALUES (?1, ?2, ?3)",
        params![
            old_blob_key,
            old_ciphertext,
            "00000000000000000000000000000000"
        ],
    )?;
    let mut vault = ProductTokenVault::new(&mut store, agent_id, &device);
    assert!(
        vault.load_expected(&generation_one).is_err(),
        "an obsolete generation must fail even if stale ciphertext is copied back"
    );
    assert_eq!(
        vault.load_expected(&generation_two)?.expose(),
        "new-product-token"
    );
    Ok(())
}

#[test]
fn authoritative_expected_generation_rejects_historical_manifest_and_value_replay() -> TestResult {
    let (home, _guard) = temp_home("manifest_rollback")?;
    let db_path = home.join("spine.sqlite");
    let agent_id = AgentId::new_v4();
    let device = DeviceIdentity::generate(DeviceId::new_v4())?;
    let family = sayit_family(agent_id)?;
    let generation_one = family.at_generation(1)?;
    let generation_two = family.at_generation(2)?;
    let mut store = RusqliteWalStore::open(&db_path)?;
    {
        let mut vault = ProductTokenVault::new(&mut store, agent_id, &device);
        vault.store(
            &generation_one,
            ProductToken::new(Zeroizing::new(String::from("historical-token"))),
        )?;
    }
    let historical_rows = product_rows(&db_path)?;
    assert_eq!(historical_rows.len(), 2);

    {
        let mut vault = ProductTokenVault::new(&mut store, agent_id, &device);
        vault.rotate(
            &family,
            2,
            ProductToken::new(Zeroizing::new(String::from("authoritative-token"))),
        )?;
    }
    let current_rows = product_rows(&db_path)?;
    let current_manifest = current_rows
        .iter()
        .find(|(key, _)| key.contains("/current/"))
        .cloned()
        .ok_or("current manifest missing after rotation")?;

    let connection = Connection::open(&db_path)?;
    for (key, payload) in &historical_rows {
        connection.execute(
            "INSERT INTO private_blobs (blob_key, payload_json, updated_hlc_hex)
             VALUES (?1, ?2, ?3)
             ON CONFLICT(blob_key) DO UPDATE SET payload_json = excluded.payload_json",
            params![key, payload, "00000000000000000000000000000000"],
        )?;
    }
    {
        let mut vault = ProductTokenVault::new(&mut store, agent_id, &device);
        assert!(
            vault.load_expected(&generation_two).is_err(),
            "historical manifest must not choose the old value for expected generation two"
        );
    }

    connection.execute(
        "UPDATE private_blobs SET payload_json = ?1 WHERE blob_key = ?2",
        params![current_manifest.1, current_manifest.0],
    )?;
    {
        let mut vault = ProductTokenVault::new(&mut store, agent_id, &device);
        assert_eq!(
            vault.load_expected(&generation_two)?.expose(),
            "authoritative-token"
        );
        vault.revoke(&family)?;
    }

    for (key, payload) in &historical_rows {
        connection.execute(
            "INSERT INTO private_blobs (blob_key, payload_json, updated_hlc_hex)
             VALUES (?1, ?2, ?3)",
            params![key, payload, "00000000000000000000000000000000"],
        )?;
    }
    let mut vault = ProductTokenVault::new(&mut store, agent_id, &device);
    assert!(
        vault.load_expected(&generation_two).is_err(),
        "reinserted revoked history must not satisfy authoritative generation two"
    );
    Ok(())
}

#[test]
fn revoke_deletes_only_the_exact_tuple_family() -> TestResult {
    let (home, _guard) = temp_home("revoke")?;
    let db_path = home.join("spine.sqlite");
    let agent_id = AgentId::new_v4();
    let other_agent_id = AgentId::new_v4();
    let device = DeviceIdentity::generate(DeviceId::new_v4())?;
    let revoked = make_family(
        ProductTarget::JellIt,
        agent_id,
        "connection-a",
        ProductTokenPurpose::Behavior,
    )?;
    let other_connection = make_family(
        ProductTarget::JellIt,
        agent_id,
        "connection-b",
        ProductTokenPurpose::Behavior,
    )?;
    let other_purpose = make_family(
        ProductTarget::JellIt,
        agent_id,
        "connection-a",
        ProductTokenPurpose::Feedback,
    )?;
    let other_agent = make_family(
        ProductTarget::JellIt,
        other_agent_id,
        "connection-a",
        ProductTokenPurpose::Behavior,
    )?;
    let mut store = RusqliteWalStore::open(&db_path)?;
    for (owner, family, token) in [
        (agent_id, &revoked, "revoked-token"),
        (agent_id, &other_connection, "other-connection-token"),
        (agent_id, &other_purpose, "other-purpose-token"),
        (other_agent_id, &other_agent, "other-agent-token"),
    ] {
        let mut vault = ProductTokenVault::new(&mut store, owner, &device);
        vault.store(
            &family.at_generation(1)?,
            ProductToken::new(Zeroizing::new(String::from(token))),
        )?;
    }

    let (stale_key, stale_ciphertext) = value_rows(&db_path)?
        .into_iter()
        .find(|(key, _)| key.contains(&format!("/jellit/{agent_id}/connection-a/behavior/1")))
        .ok_or("revoked generation-one row missing")?;
    {
        let mut vault = ProductTokenVault::new(&mut store, agent_id, &device);
        vault.rotate(
            &revoked,
            2,
            ProductToken::new(Zeroizing::new(String::from("rotated-revoked-token"))),
        )?;
    }
    Connection::open(&db_path)?.execute(
        "INSERT INTO private_blobs (blob_key, payload_json, updated_hlc_hex)
         VALUES (?1, ?2, ?3)",
        params![
            stale_key,
            stale_ciphertext,
            "00000000000000000000000000000000"
        ],
    )?;

    {
        let mut vault = ProductTokenVault::new(&mut store, agent_id, &device);
        assert_eq!(vault.revoke(&revoked)?, 2);
        assert!(vault.load_expected(&revoked.at_generation(2)?).is_err());
        assert_eq!(
            vault
                .load_expected(&other_connection.at_generation(1)?)?
                .expose(),
            "other-connection-token"
        );
        assert_eq!(
            vault
                .load_expected(&other_purpose.at_generation(1)?)?
                .expose(),
            "other-purpose-token"
        );
    }
    assert!(
        value_rows(&db_path)?.iter().all(|(key, _)| {
            !key.contains(&format!("/jellit/{agent_id}/connection-a/behavior/"))
        })
    );
    let mut other_agent_vault = ProductTokenVault::new(&mut store, other_agent_id, &device);
    assert_eq!(
        other_agent_vault
            .load_expected(&other_agent.at_generation(1)?)?
            .expose(),
        "other-agent-token"
    );
    Ok(())
}

#[test]
fn revoke_enumerates_exact_family_rows_when_manifest_is_missing_or_incomplete() -> TestResult {
    let (home, _guard) = temp_home("orphan_revoke")?;
    let db_path = home.join("spine.sqlite");
    let agent_id = AgentId::new_v4();
    let device = DeviceIdentity::generate(DeviceId::new_v4())?;
    let family = make_family(
        ProductTarget::JellIt,
        agent_id,
        "connection-a",
        ProductTokenPurpose::Feedback,
    )?;
    let missing_manifest = make_family(
        ProductTarget::JellIt,
        agent_id,
        "connection-b",
        ProductTokenPurpose::Feedback,
    )?;
    let unrelated = make_family(
        ProductTarget::JellIt,
        agent_id,
        "connection-a-extra",
        ProductTokenPurpose::Feedback,
    )?;
    let mut store = RusqliteWalStore::open(&db_path)?;
    for (token_family, token) in [
        (&family, "family-token"),
        (&missing_manifest, "missing-manifest-token"),
        (&unrelated, "unrelated-token"),
    ] {
        let mut vault = ProductTokenVault::new(&mut store, agent_id, &device);
        vault.store(
            &token_family.at_generation(1)?,
            ProductToken::new(Zeroizing::new(String::from(token))),
        )?;
    }

    let rows = product_rows(&db_path)?;
    let missing_manifest_key = rows
        .iter()
        .find(|(key, _)| key.contains(&format!("/current/jellit/{agent_id}/connection-b/feedback")))
        .map(|(key, _)| key.clone())
        .ok_or("missing-family manifest row missing")?;
    let (value_key, value_payload) = rows
        .iter()
        .find(|(key, _)| key.contains(&format!("/value/jellit/{agent_id}/connection-a/feedback/1")))
        .cloned()
        .ok_or("family value row missing")?;
    let (missing_value_key, missing_value_payload) = rows
        .iter()
        .find(|(key, _)| key.contains(&format!("/value/jellit/{agent_id}/connection-b/feedback/1")))
        .cloned()
        .ok_or("missing-family value row missing")?;
    let orphan_key = format!(
        "{}/99",
        value_key
            .strip_suffix("/1")
            .ok_or("generation-one row shape")?
    );
    let missing_orphan_key = format!(
        "{}/99",
        missing_value_key
            .strip_suffix("/1")
            .ok_or("missing-family generation-one row shape")?
    );
    let connection = Connection::open(&db_path)?;
    connection.execute(
        "DELETE FROM private_blobs WHERE blob_key = ?1",
        params![missing_manifest_key],
    )?;
    connection.execute(
        "INSERT INTO private_blobs (blob_key, payload_json, updated_hlc_hex)
         VALUES (?1, ?2, ?3)",
        params![
            orphan_key,
            value_payload,
            "00000000000000000000000000000000"
        ],
    )?;
    connection.execute(
        "INSERT INTO private_blobs (blob_key, payload_json, updated_hlc_hex)
         VALUES (?1, ?2, ?3)",
        params![
            missing_orphan_key,
            missing_value_payload,
            "00000000000000000000000000000000"
        ],
    )?;

    let mut vault = ProductTokenVault::new(&mut store, agent_id, &device);
    assert_eq!(vault.revoke(&family)?, 2);
    assert_eq!(vault.revoke(&missing_manifest)?, 2);
    assert_eq!(
        vault.load_expected(&unrelated.at_generation(1)?)?.expose(),
        "unrelated-token"
    );
    for connection_id in ["connection-a", "connection-b"] {
        let exact_fragment = format!("/jellit/{agent_id}/{connection_id}/feedback/");
        assert!(
            value_rows(&db_path)?
                .iter()
                .all(|(key, _)| !key.contains(&exact_fragment))
        );
    }
    Ok(())
}

#[test]
fn malformed_truncated_and_oversized_sealed_json_fail_without_leaking_plaintext() -> TestResult {
    let (home, _guard) = temp_home("malformed")?;
    let db_path = home.join("spine.sqlite");
    let agent_id = AgentId::new_v4();
    let device = DeviceIdentity::generate(DeviceId::new_v4())?;
    let family = sayit_family(agent_id)?;
    let tuple = family.at_generation(1)?;
    let mut store = RusqliteWalStore::open(&db_path)?;
    {
        let mut vault = ProductTokenVault::new(&mut store, agent_id, &device);
        vault.store(
            &tuple,
            ProductToken::new(Zeroizing::new(String::from(TOKEN_CANARY))),
        )?;
    }
    let (blob_key, original) = value_rows(&db_path)?
        .into_iter()
        .next()
        .ok_or("stored token row missing")?;
    let connection = Connection::open(&db_path)?;

    let mut corrupted: serde_json::Value = serde_json::from_str(&original)?;
    corrupted["ciphertext_hex"] = serde_json::Value::String(String::from("00"));
    for invalid in [
        String::from("{"),
        serde_json::to_string(&corrupted)?,
        "x".repeat(1_048_577),
    ] {
        connection.execute(
            "UPDATE private_blobs SET payload_json = ?1 WHERE blob_key = ?2",
            params![invalid, blob_key],
        )?;
        let mut vault = ProductTokenVault::new(&mut store, agent_id, &device);
        let error = vault
            .load_expected(&tuple)
            .err()
            .ok_or("invalid sealed JSON unexpectedly opened")?;
        assert!(!error.to_string().contains(TOKEN_CANARY));
    }
    Ok(())
}

#[test]
fn real_process_log_capture_excludes_token_from_operations_and_errors() -> TestResult {
    const CHILD_ENV: &str = "QZ_PRODUCT_TOKEN_LOG_CAPTURE_CHILD";
    if std::env::var_os(CHILD_ENV).is_some() {
        let (home, _guard) = temp_home("log_capture_child")?;
        let agent_id = AgentId::new_v4();
        let device = DeviceIdentity::generate(DeviceId::new_v4())?;
        let family = sayit_family(agent_id)?;
        let tuple = family.at_generation(1)?;
        let mut store = RusqliteWalStore::open(&home.join("spine.sqlite"))?;
        let mut vault = ProductTokenVault::new(&mut store, agent_id, &device);
        vault.store(
            &tuple,
            ProductToken::new(Zeroizing::new(String::from(TOKEN_CANARY))),
        )?;
        let error = vault
            .load_expected(&family.at_generation(2)?)
            .err()
            .ok_or("wrong generation unexpectedly opened")?;
        eprintln!("captured vault error: {error}");
        return Ok(());
    }

    let output = Command::new(std::env::current_exe()?)
        .args([
            "--exact",
            "real_process_log_capture_excludes_token_from_operations_and_errors",
            "--nocapture",
        ])
        .env(CHILD_ENV, "1")
        .output()?;
    assert!(
        output.status.success(),
        "log-capture child failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let mut captured = output.stdout;
    captured.extend_from_slice(&output.stderr);
    assert!(bytes_contain(&captured, b"captured vault error:"));
    assert!(!bytes_contain(&captured, TOKEN_CANARY.as_bytes()));
    Ok(())
}

#[test]
fn archives_pack_sync_status_debug_ipc_and_logs_exclude_product_tokens() -> TestResult {
    let (home, _guard) = temp_home("boundaries")?;
    let db_path = home.join("spine.sqlite");
    let zip_path = home.join("sea.zip");
    let agent_id = AgentId::new_v4();
    let device = DeviceIdentity::generate(DeviceId::new_v4())?;
    let family = sayit_family(agent_id)?;
    let tuple = family.at_generation(4)?;
    let mut store = RusqliteWalStore::open(&db_path)?;
    {
        let mut vault = ProductTokenVault::new(&mut store, agent_id, &device);
        vault.store(
            &tuple,
            ProductToken::new(Zeroizing::new(String::from(TOKEN_CANARY))),
        )?;
    }
    let rows = value_rows(&db_path)?;
    assert_eq!(rows.len(), 1);
    let (product_blob_key, product_ciphertext_json) = &rows[0];
    assert!(!product_ciphertext_json.contains(TOKEN_CANARY));

    let root = AccountRootKey::generate()?;
    let ring = EpochKeyRing::new_genesis(agent_id, &root, device.public_record())?;
    let mut spine = SpineEngine::new(
        agent_id,
        device.clone(),
        ring,
        HlcTimestamp::from_parts(1_795_400_000_000, 0, 1),
        store,
    )?;
    spine.append_event(
        PackCompartment::Core,
        r#"{"kind":"unrelated.fixture","value":"safe"}"#,
        1_795_400_000_001,
    )?;
    let packs = spine.seal_checkpoint(None, 1_795_400_000_002)?;
    assert_eq!(packs.len(), 1);
    let sync_payload = serde_json::to_vec(&packs)?;
    for forbidden in [
        TOKEN_CANARY.as_bytes(),
        product_blob_key.as_bytes(),
        product_ciphertext_json.as_bytes(),
    ] {
        assert!(!bytes_contain(&sync_payload, forbidden));
    }

    spine.export_zip(&zip_path, ZipExportOptions::default())?;
    let zip_raw = fs::read(&zip_path)?;
    let zip_readable = readable_zip_bytes(&zip_path)?;
    for forbidden in [
        TOKEN_CANARY.as_bytes(),
        product_blob_key.as_bytes(),
        product_ciphertext_json.as_bytes(),
    ] {
        assert!(!bytes_contain(&zip_raw, forbidden));
        assert!(!bytes_contain(&zip_readable, forbidden));
    }

    let status_debug = format!("status target={family:?} tuple={tuple:?}");
    assert!(!status_debug.contains(TOKEN_CANARY));
    let metadata_json =
        serde_json::to_string(&(ProductTarget::SayIt, ProductTokenPurpose::GleanItStructure))?;
    assert!(!metadata_json.contains(TOKEN_CANARY));

    assert_eq!(
        any_file_contains(&home, TOKEN_CANARY.as_bytes())?,
        None,
        "the whole temporary home, including SQLite/WAL/export/log fixtures, must exclude plaintext"
    );
    Ok(())
}
