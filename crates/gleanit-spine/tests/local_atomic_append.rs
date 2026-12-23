#![forbid(unsafe_code)]

use gleanit_crypto::{AccountRootKey, DeviceIdentity, EpochKeyRing, PackCompartment};
use gleanit_spine::{
    LocalAppendError, MaterializedStore, PrivateBlobCas, RusqliteWalStore, SpineEngine,
};
use gleanit_types::{AgentId, DeviceId, HlcTimestamp};
use rusqlite::Connection;
use std::{error::Error, fs, path::PathBuf};

type TestResult = Result<(), Box<dyn Error>>;

struct Db(PathBuf);
impl Drop for Db {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
fn fixture() -> Result<(Db, SpineEngine<RusqliteWalStore>, Connection), Box<dyn Error>> {
    let db = Db(std::env::temp_dir().join(format!("source-atomic-{}", AgentId::new_v4())));
    fs::create_dir_all(&db.0)?;
    let path = db.0.join("spine.sqlite");
    let store = RusqliteWalStore::open(&path)?;
    let agent = AgentId::new_v4();
    let device = DeviceIdentity::from_seeds(DeviceId::new_v4(), [1; 32], [2; 32])?;
    let ring = EpochKeyRing::new_genesis(
        agent,
        &AccountRootKey::from_bytes([3; 32]),
        device.public_record(),
    )?;
    let spine = SpineEngine::new(
        agent,
        device,
        ring,
        HlcTimestamp::from_parts(100, 0, 1),
        store,
    )?;
    Ok((db, spine, Connection::open(path)?))
}

fn append(spine: &mut SpineEngine<RusqliteWalStore>) -> Result<(), Box<dyn Error>> {
    spine.append_event_atomic(
        PackCompartment::Core,
        r#"{"kind":"source-fixture"}"#,
        vec![
            PrivateBlobCas::new(
                "sea.entry-key/memory/new".into(),
                None,
                Some("new-key".into()),
            ),
            PrivateBlobCas::new(
                "sea.entry-key/memory/old".into(),
                Some("old-key".into()),
                None,
            ),
            PrivateBlobCas::new("sea.source/cache".into(), None, Some("receipt".into())),
            PrivateBlobCas::new("sea.source/cursor".into(), None, Some("1".into())),
        ],
        200,
    )?;
    Ok(())
}

#[test]
fn bundled_sqlite_runtime_matches_security_baseline() -> TestResult {
    let (_db, _spine, sql) = fixture()?;
    let (version, source_id): (String, String) =
        sql.query_row("SELECT sqlite_version(), sqlite_source_id()", [], |row| {
            Ok((row.get(0)?, row.get(1)?))
        })?;
    println!("SQLite runtime={version}; source_id={source_id}");
    assert_eq!(version, "3.54.1");
    assert_eq!(version, rusqlite::version());
    assert_eq!(source_id, rusqlite::ffi::SQLITE_SOURCE_ID.to_str()?);
    Ok(())
}

fn failure_at(point: &str) -> TestResult {
    let (db, mut spine, sql) = fixture()?;
    println!("SQLite runtime={}", rusqlite::version());
    spine
        .store_mut()
        .put_private_blob("sea.entry-key/memory/old", "old-key")?;
    let (table, operation, condition) = match point {
        "put" => (
            "private_blobs",
            "INSERT",
            "NEW.blob_key='sea.entry-key/memory/new'",
        ),
        "delete" => (
            "private_blobs",
            "DELETE",
            "OLD.blob_key='sea.entry-key/memory/old'",
        ),
        "cache" => ("private_blobs", "INSERT", "NEW.blob_key='sea.source/cache'"),
        "cursor" => (
            "private_blobs",
            "INSERT",
            "NEW.blob_key='sea.source/cursor'",
        ),
        _ => ("spine_events", "INSERT", "1"),
    };
    sql.execute_batch(&format!("CREATE TRIGGER fail BEFORE {operation} ON {table} WHEN {condition} BEGIN SELECT RAISE(ABORT, 'synthetic-write-failure'); END;"))?;
    let hlc = spine.local_hlc();
    let error = append(&mut spine)
        .err()
        .ok_or("expected SQLite write fault")?;
    assert!(
        error.to_string().contains("synthetic-write-failure"),
        "must reach SQLite trigger: {error}"
    );
    assert_eq!(spine.local_hlc(), hlc);
    drop(spine);
    drop(sql);
    let store = RusqliteWalStore::open(&db.0.join("spine.sqlite"))?;
    assert!(store.list_all_events()?.is_empty());
    assert_eq!(
        store
            .get_private_blob("sea.entry-key/memory/old")?
            .as_deref(),
        Some("old-key")
    );
    for name in [
        "sea.entry-key/memory/new",
        "sea.source/cache",
        "sea.source/cursor",
    ] {
        assert!(
            store.get_private_blob(name)?.is_none(),
            "rollback must remove {name}"
        );
    }
    Ok(())
}

#[test]
fn rollback_at_key_put() -> TestResult {
    failure_at("put")
}
#[test]
fn rollback_at_key_delete() -> TestResult {
    failure_at("delete")
}
#[test]
fn rollback_at_source_cache() -> TestResult {
    failure_at("cache")
}
#[test]
fn rollback_at_cursor() -> TestResult {
    failure_at("cursor")
}
#[test]
fn rollback_at_event_insert() -> TestResult {
    failure_at("event")
}

#[test]
fn cas_duplicate_keys_and_commit_failure_preserve_hlc_and_sequence() -> TestResult {
    let (_db, mut spine, sql) = fixture()?;
    let hlc = spine.local_hlc();
    spine.store_mut().put_private_blob("key", "actual")?;
    let result = spine.append_event_atomic(
        PackCompartment::Core,
        "{}",
        vec![PrivateBlobCas::new(
            "key".into(),
            None,
            Some("other".into()),
        )],
        200,
    );
    assert!(matches!(result, Err(LocalAppendError::NotCommitted(_))));
    let result = spine.append_event_atomic(
        PackCompartment::Core,
        "{}",
        vec![
            PrivateBlobCas::new("duplicate".into(), None, Some("first".into())),
            PrivateBlobCas::new("duplicate".into(), None, Some("last".into())),
        ],
        200,
    );
    assert!(matches!(result, Err(LocalAppendError::NotCommitted(_))));
    // A deferred FK really fails at COMMIT (not at INSERT); rollback must be
    // explicit and confirmed before reporting NotCommitted.
    sql.execute_batch("CREATE TABLE parent(id INTEGER PRIMARY KEY);
        CREATE TABLE deferred_child(id INTEGER REFERENCES parent(id) DEFERRABLE INITIALLY DEFERRED);
        CREATE TRIGGER fail_commit AFTER INSERT ON spine_events BEGIN INSERT INTO deferred_child VALUES(123); END;")?;
    let result = spine.append_event_atomic(
        PackCompartment::Core,
        "{}",
        vec![PrivateBlobCas::new(
            "key".into(),
            Some("actual".into()),
            Some("other".into()),
        )],
        200,
    );
    let Err(LocalAppendError::NotCommitted(gleanit_types::GleanItError::StorageError { detail })) =
        result
    else {
        return Err("expected the deferred SQLite FK error at COMMIT".into());
    };
    assert_eq!(detail, "SQLite 物化存储错误: FOREIGN KEY constraint failed");
    assert_eq!(spine.local_hlc(), hlc);
    assert!(spine.store().list_all_events()?.is_empty());
    assert_eq!(
        spine.store().get_private_blob("key")?.as_deref(),
        Some("actual")
    );
    sql.execute_batch("DROP TRIGGER fail_commit")?;
    let first =
        spine.append_event_atomic(PackCompartment::Core, r#"{"kind":"first"}"#, vec![], 200)?;
    let second =
        spine.append_event_atomic(PackCompartment::Core, r#"{"kind":"second"}"#, vec![], 100)?;
    assert_eq!((first.seq, second.seq), (1, 2));
    assert!(second.hlc > first.hlc);
    let events = spine.store().list_all_events()?;
    assert_eq!(events[1].0.header.prev_blake3, events[0].0.event_blake3);
    for (event, _) in &events {
        event.verify(spine.local_device().ed25519_public_key())?;
    }
    Ok(())
}

#[test]
fn committed_survives_pack_failure_and_busy_reader_without_claiming_physical_erasure() -> TestResult
{
    let (db, mut spine, sql) = fixture()?;
    spine.set_auto_pack_threshold(1);
    spine.store_mut().put_private_blob("old", "secret-canary")?;
    sql.execute_batch("CREATE TRIGGER fail_pack BEFORE INSERT ON packfiles BEGIN SELECT RAISE(ABORT, 'pack-fault'); END;
        BEGIN;")?;
    let old: String = sql.query_row(
        "SELECT payload_json FROM private_blobs WHERE blob_key='old'",
        [],
        |r| r.get(0),
    )?;
    assert_eq!(old, "secret-canary");
    let receipt = spine.append_event_atomic(
        PackCompartment::Core,
        r#"{"kind":"deleted"}"#,
        vec![PrivateBlobCas::new("old".into(), Some(old), None)],
        200,
    )?;
    assert!(receipt.maintenance_pending);
    assert_eq!(spine.store().list_all_events()?.len(), 1);
    assert!(spine.store().get_private_blob("old")?.is_none());
    // The old snapshot and WAL still contain the key: logical deletion is not
    // physical erasure while this reader is holding the checkpoint back.
    assert_eq!(
        sql.query_row(
            "SELECT payload_json FROM private_blobs WHERE blob_key='old'",
            [],
            |r| r.get::<_, String>(0)
        )?,
        "secret-canary"
    );
    assert!(fs::metadata(db.0.join("spine.sqlite-wal"))?.len() > 0);
    assert!(spine.seal_checkpoint(None, 201).is_err());
    assert_eq!(spine.store().list_all_events()?.len(), 1);
    sql.execute_batch("ROLLBACK; DROP TRIGGER fail_pack;")?;
    spine.store_mut().delete_private_blob("old")?; // retry checkpoint, no new journal event
    assert_eq!(fs::metadata(db.0.join("spine.sqlite-wal"))?.len(), 0);
    assert_eq!(spine.seal_checkpoint(None, 202)?.len(), 1);
    Ok(())
}

#[test]
fn an_idle_device_does_not_pile_up_checkpoints() -> TestResult {
    let (_db, mut spine, _sql) = fixture()?;
    append_plain(&mut spine, 10)?;
    for now in 201..206 {
        spine.seal_checkpoint(None, now)?;
    }
    assert_eq!(spine.store().list_checkpoints()?.len(), 1);
    append_plain(&mut spine, 10)?;
    spine.seal_checkpoint(None, 300)?;
    assert_eq!(spine.store().list_checkpoints()?.len(), 2);
    Ok(())
}

#[test]
fn packs_stay_openable_however_much_is_written_at_once() -> TestResult {
    let (_db, mut spine, _sql) = fixture()?;
    spine.set_auto_pack_threshold(usize::MAX);
    for _ in 0..5 {
        append_plain(&mut spine, 5 * 1024 * 1024)?;
    }
    spine.seal_checkpoint(None, 300)?;
    let packs = spine.store().list_packfiles()?;
    assert_eq!(packs.len(), 5, "每包不超过 8 MiB，两条 5 MiB 的事件不同包");
    for pack in &packs {
        let key = spine.epoch_ring().current_epoch_key().ok_or("epoch key")?;
        gleanit_crypto::open_packfile(pack, key)?;
    }
    // 一条大到对端解不开的事件，写之前就拒绝，链头不动。
    let head = spine.store().list_all_events()?.len();
    assert!(append_plain(&mut spine, gleanit_spine::MAX_EVENT_PAYLOAD_BYTES).is_err());
    assert_eq!(spine.store().list_all_events()?.len(), head);
    append_plain(&mut spine, 10)
}

fn append_plain(spine: &mut SpineEngine<RusqliteWalStore>, bytes: usize) -> TestResult {
    let payload = format!(r#"{{"kind":"plain","body":"{}"}}"#, "x".repeat(bytes));
    spine.append_event_atomic(PackCompartment::Core, &payload, Vec::new(), 200)?;
    Ok(())
}

#[test]
fn fix1_busy_checkpoint_alone_marks_committed_pending_with_high_pack_threshold() -> TestResult {
    let (db, mut spine, sql) = fixture()?;
    spine.set_auto_pack_threshold(usize::MAX);
    spine
        .store_mut()
        .put_private_blob("old", "busy-key-canary")?;
    sql.execute_batch("BEGIN")?;
    let old: String = sql.query_row(
        "SELECT payload_json FROM private_blobs WHERE blob_key='old'",
        [],
        |r| r.get(0),
    )?;
    let receipt = spine.append_event_atomic(
        PackCompartment::Core,
        r#"{"kind":"delete-only"}"#,
        vec![PrivateBlobCas::new("old".into(), Some(old), None)],
        200,
    )?;
    assert!(!spine.local_packing_pending(PackCompartment::Core)?);
    assert!(
        receipt.maintenance_pending,
        "busy checkpoint, not packing, must set pending"
    );
    assert!(spine.store().get_private_blob("old")?.is_none());
    assert_eq!(
        sql.query_row(
            "SELECT payload_json FROM private_blobs WHERE blob_key='old'",
            [],
            |r| r.get::<_, String>(0)
        )?,
        "busy-key-canary"
    );
    assert!(fs::metadata(db.0.join("spine.sqlite-wal"))?.len() > 0);
    let before = spine.store().list_all_events()?;
    sql.execute_batch("ROLLBACK")?;
    spine.store_mut().delete_private_blob("old")?;
    assert_eq!(fs::metadata(db.0.join("spine.sqlite-wal"))?.len(), 0);
    assert_eq!(spine.store().list_all_events()?, before);
    Ok(())
}

// Test process protocol only. No production hook, sleep switch or environment
// bypass is added to the engine. BEFORE INSERT is held inside real SQLite SQL.
#[test]
fn kill_child() -> TestResult {
    let Some(directory) = std::env::var_os("SOURCE_JOURNAL_KILL_CHILD") else {
        return Ok(());
    };
    let dir = PathBuf::from(directory);
    let store = RusqliteWalStore::open(&dir.join("spine.sqlite"))?;
    let agent: AgentId = fs::read_to_string(dir.join("agent"))?.parse()?;
    let device_id: DeviceId = fs::read_to_string(dir.join("device"))?.parse()?;
    let device = DeviceIdentity::from_seeds(device_id, [1; 32], [2; 32])?;
    let ring = EpochKeyRing::new_genesis(
        agent,
        &AccountRootKey::from_bytes([3; 32]),
        device.public_record(),
    )?;
    let mut spine = SpineEngine::new(
        agent,
        device,
        ring,
        HlcTimestamp::from_parts(100, 0, 1),
        store,
    )?;
    let mode = fs::read_to_string(dir.join("mode"))?;
    if mode == "before" {
        Connection::open(dir.join("spine.sqlite"))?.execute_batch("CREATE TRIGGER hold_insert BEFORE INSERT ON spine_events BEGIN
            SELECT sum(x) FROM (WITH RECURSIVE n(x) AS (VALUES(1) UNION ALL SELECT x+1 FROM n WHERE x<1000000000) SELECT x FROM n);
            END;")?;
    }
    fs::write(dir.join("ready"), b"ready")?;
    append(&mut spine)?;
    fs::write(dir.join("committed"), b"committed")?;
    std::thread::sleep(std::time::Duration::from_secs(20));
    Err("parent did not reap child".into())
}

struct ChildGuard(std::process::Child);
impl Drop for ChildGuard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
fn wait_until(mut predicate: impl FnMut() -> bool) -> TestResult {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while std::time::Instant::now() < deadline {
        if predicate() {
            return Ok(());
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    Err("child protocol deadline".into())
}
#[test]
fn killed_process_before_and_after_commit_is_all_or_nothing() -> TestResult {
    for mode in ["before", "after"] {
        let (db, mut spine, sql) = fixture()?;
        spine
            .store_mut()
            .put_private_blob("sea.entry-key/memory/old", "old-key")?;
        fs::write(db.0.join("agent"), spine.agent_id().to_string())?;
        fs::write(
            db.0.join("device"),
            spine.local_device().device_id().to_string(),
        )?;
        fs::write(db.0.join("mode"), mode)?;
        drop(spine);
        sql.busy_timeout(std::time::Duration::ZERO)?;
        let mut child = ChildGuard(
            std::process::Command::new(std::env::current_exe()?)
                .args(["--exact", "kill_child", "--nocapture"])
                .env("SOURCE_JOURNAL_KILL_CHILD", &db.0)
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn()?,
        );
        wait_until(|| db.0.join("ready").exists())?;
        if mode == "before" {
            wait_until(|| match sql.execute_batch("BEGIN IMMEDIATE") {
                Ok(()) => {
                    let _ = sql.execute_batch("ROLLBACK");
                    false
                }
                Err(rusqlite::Error::SqliteFailure(code, _)) => {
                    code.code == rusqlite::ErrorCode::DatabaseBusy
                }
                Err(_) => false,
            })?;
            assert!(!db.0.join("committed").exists());
        } else {
            wait_until(|| db.0.join("committed").exists())?;
        }
        child.0.kill()?;
        assert!(!child.0.wait()?.success());
        drop(sql);
        let store = RusqliteWalStore::open(&db.0.join("spine.sqlite"))?;
        assert_eq!(store.list_all_events()?.len(), usize::from(mode == "after"));
        assert_eq!(
            store
                .get_private_blob("sea.entry-key/memory/old")?
                .is_some(),
            mode == "before"
        );
        for name in [
            "sea.entry-key/memory/new",
            "sea.source/cache",
            "sea.source/cursor",
        ] {
            assert_eq!(
                store.get_private_blob(name)?.is_some(),
                mode == "after",
                "{mode}/{name}"
            );
        }
    }
    Ok(())
}
