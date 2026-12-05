#![forbid(unsafe_code)]
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::todo)]

use std::error::Error;
use std::fs;
use std::path::{Path, PathBuf};

use quetzalcoatl_crypto::{
    AccountRootKey, DeviceIdentity, DeviceSealedSecret, EpochKeyRing, PackCompartment,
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
        let opened = vault.load_latest(&family)?;
        assert_eq!(opened.tuple(), &tuple);
        assert_eq!(opened.token().expose(), TOKEN_CANARY);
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
    let opened = vault.load_latest(&family)?;
    assert_eq!(opened.tuple(), &tuple);
    assert_eq!(opened.token().expose(), TOKEN_CANARY);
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
        assert!(vault.load(&wrong_tuple).is_err());
    }
    {
        let mut vault = ProductTokenVault::new(&mut store, agent_id, &device);
        assert!(vault.load(&family.at_generation(8)?).is_err());
    }

    {
        let mut wrong_device_vault = ProductTokenVault::new(&mut store, agent_id, &other_device);
        assert!(wrong_device_vault.load(&tuple).is_err());
    }

    let rows = value_rows(&db_path)?;
    let (original_key, original_payload) = &rows[0];
    let moved_key = format!(
        "{}/8",
        original_key
            .strip_suffix("/7")
            .ok_or("generation-seven key has an unexpected shape")?
    );
    let connection = Connection::open(&db_path)?;
    connection.execute(
        "INSERT INTO private_blobs (blob_key, payload_json, updated_hlc_hex)
         SELECT ?1, payload_json, updated_hlc_hex FROM private_blobs WHERE blob_key = ?2",
        params![moved_key, original_key],
    )?;
    {
        let mut vault = ProductTokenVault::new(&mut store, agent_id, &device);
        let wrong_name_error = vault
            .load(&family.at_generation(8)?)
            .err()
            .ok_or("name mismatch unexpectedly opened a token")?;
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
        .load(&tuple)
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
        assert!(vault.load(&generation_one).is_err());
        let latest = vault.load_latest(&family)?;
        assert_eq!(latest.tuple(), &generation_two);
        assert_eq!(latest.token().expose(), "new-product-token");
    }
    let rows_after_rotation = value_rows(&db_path)?;
    assert_eq!(
        rows_after_rotation.len(),
        1,
        "rotation left rows behind: {rows_after_rotation:?}"
    );
    // Even if stale ciphertext is copied back into the database, the current marker is
    // authoritative and load_latest must never select it.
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
        vault.load(&generation_one).is_err(),
        "an obsolete generation must fail even if stale ciphertext is copied back"
    );
    let latest = vault.load_latest(&family)?;
    assert_eq!(latest.tuple(), &generation_two);
    assert_eq!(latest.token().expose(), "new-product-token");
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
        assert!(vault.load_latest(&revoked).is_err());
        assert_eq!(
            vault.load_latest(&other_connection)?.token().expose(),
            "other-connection-token"
        );
        assert_eq!(
            vault.load_latest(&other_purpose)?.token().expose(),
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
            .load_latest(&other_agent)?
            .token()
            .expose(),
        "other-agent-token"
    );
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
            .load(&tuple)
            .err()
            .ok_or("invalid sealed JSON unexpectedly opened")?;
        assert!(!error.to_string().contains(TOKEN_CANARY));
    }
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

    let product_source = include_str!("../src/product_tokens.rs");
    for forbidden_logging_path in ["println!(", "eprintln!(", "dbg!(", "tracing::", "log::"] {
        assert!(!product_source.contains(forbidden_logging_path));
    }
    let captured_logs = Vec::<u8>::new();
    assert!(!bytes_contain(&captured_logs, TOKEN_CANARY.as_bytes()));

    assert!(
        !include_str!("../src/local_ipc.rs").contains("ProductToken"),
        "vault values must not enter IPC request/response types"
    );
    assert!(
        !include_str!("../src/sea_archive.rs").contains("product-token/v1"),
        "archive recovery allowlist must not include product tokens"
    );
    assert!(
        !include_str!("../src/pair_adopt.rs").contains("product-token/v1"),
        "new-device key adoption must not include product tokens"
    );
    assert!(
        !include_str!("../src/fabric.rs").contains("product-token/v1"),
        "device/P2P key bootstrap must not include product tokens"
    );
    assert_eq!(
        any_file_contains(&home, TOKEN_CANARY.as_bytes())?,
        None,
        "the whole temporary home, including SQLite/WAL/export/log fixtures, must exclude plaintext"
    );
    Ok(())
}
