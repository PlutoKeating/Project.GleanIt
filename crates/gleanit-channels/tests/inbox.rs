#![forbid(unsafe_code)]

#[path = "inbox/wire.rs"]
mod wire;

#[path = "inbox/progress.rs"]
mod progress;

#[path = "inbox/retirement.rs"]
mod retirement;

use gleanit_channels::inbox::*;
use gleanit_crypto::DeviceIdentity;
use std::{error::Error, path::PathBuf};

type TestResult = Result<(), Box<dyn Error>>;

struct Fixture(PathBuf);
impl Fixture {
    fn new() -> Result<Self, Box<dyn Error>> {
        let path = std::env::temp_dir().join(format!("gleanit-inbox-{}", new_source_id()?));
        std::fs::create_dir(&path)?;
        Ok(Self(path))
    }
    fn path(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
    fn open(&self, name: &str, seed: u8) -> Result<Inbox, Box<dyn Error>> {
        Ok(Inbox::open(
            &self.path(name),
            binding(),
            "synthetic-bot",
            device(seed)?,
        )?)
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
fn device(seed: u8) -> Result<DeviceIdentity, Box<dyn Error>> {
    Ok(DeviceIdentity::from_seeds(
        format!("{seed:02x}").repeat(16).parse()?,
        [seed; 32],
        [seed + 1; 32],
    )?)
}
fn binding() -> Binding {
    Binding {
        authority: "aa".repeat(32),
        owner: "bb".repeat(32),
        agent_id: "2a2a2a2a-2a2a-2a2a-2a2a-2a2a2a2a2a2a".into(),
        source_id: "cc".repeat(32),
    }
}
fn run(id: u64) -> Run {
    Run {
        run_id: id,
        witness_epoch: id,
        tip: "dd".repeat(32),
    }
}
fn event(id: u64) -> Event {
    Event {
        event_id: format!("update-{id}"),
        body: format!("synthetic-{id}").into_bytes(),
        kind: EventKind::Message,
        telegram_update_id: Some(id),
    }
}
fn batch(id: u64) -> Batch {
    Batch {
        events: vec![event(id)],
        cursor: Cursor::Telegram {
            next_offset: id + 1,
        },
        target: AckTarget::Telegram { offset: id + 1 },
    }
}
fn receipt(ack: &PreparedAck) -> Receipt {
    let b = binding();
    Receipt {
        authority: b.authority,
        owner: b.owner,
        agent_id: b.agent_id,
        source_id: b.source_id,
        publication: ack.publication.clone(),
        accepted_at: 1234,
    }
}
fn trusted(seeds: &[u8]) -> Result<TrustedSigners, Box<dyn Error>> {
    seeds
        .iter()
        .map(|seed| {
            let d = device(*seed)?;
            Ok((d.device_id().to_string(), *d.ed25519_public_key()))
        })
        .collect()
}

#[test]
fn restart_keeps_exact_publication_and_ack_does_not_follow_new_cursor() -> TestResult {
    let f = Fixture::new()?;
    let mut inbox = f.open("a.sqlite", 1)?;
    inbox.start_run(run(1), None)?;
    let first = inbox.receive(&run(1), batch(10))?;
    assert!(inbox.authorized_ack(&first.id).is_err());
    let original = inbox.export_checkpoint(&first.publication.checkpoint_ref())?;
    let second = inbox.receive(&run(1), batch(20))?;
    assert!(inbox.authorize(&receipt(&second)).is_ok());
    assert!(inbox.authorized_ack(&first.id).is_err());
    inbox.close()?;
    let mut inbox = f.open("a.sqlite", 1)?;
    assert_eq!(inbox.prepared_ack(&first.id)?, first);
    assert_eq!(
        inbox.export_checkpoint(&first.publication.checkpoint_ref())?,
        original
    );
    inbox.authorize(&receipt(&first))?;
    assert_eq!(
        inbox.authorized_ack(&first.id)?.target,
        AckTarget::Telegram { offset: 11 }
    );
    assert_eq!(
        inbox.status()?.cursor,
        Some(Cursor::Telegram { next_offset: 21 })
    );
    Ok(())
}

#[test]
fn transaction_failure_rolls_back_raw_cursor_queue_and_ack() -> TestResult {
    let f = Fixture::new()?;
    let mut inbox = f.open("a.sqlite", 1)?;
    inbox.start_run(run(1), None)?;
    let sql = rusqlite::Connection::open(f.path("a.sqlite"))?;
    sql.execute_batch("CREATE TRIGGER fail_checkpoint BEFORE INSERT ON inbox_checkpoints BEGIN SELECT RAISE(ABORT,'synthetic private failure'); END;")?;
    let before = inbox.status()?;
    let error = inbox.receive(&run(1), batch(10)).err().ok_or("must fail")?;
    assert!(!format!("{error:?} {error}").contains("synthetic private"));
    assert_eq!(inbox.status()?, before);
    assert!(inbox.jobs(128)?.is_empty());
    assert!(inbox.pending_acks(128)?.is_empty());
    sql.execute_batch("DROP TRIGGER fail_checkpoint;")?;
    let ack = inbox.receive(&run(1), batch(10))?;
    inbox.authorize(&receipt(&ack))?;
    assert_eq!(inbox.jobs(128)?.len(), 1);
    Ok(())
}

#[test]
fn duplicate_edit_ignored_and_unknown_business_are_distinct() -> TestResult {
    let f = Fixture::new()?;
    let mut inbox = f.open("a.sqlite", 1)?;
    inbox.start_run(run(1), None)?;
    let ack = inbox.receive(&run(1), batch(10))?;
    inbox.authorize(&receipt(&ack))?;
    inbox.mark_ack_sent(&ack.id)?;
    let job = inbox.jobs(1)?.remove(0);
    inbox.set_business_state(
        &job.business_id,
        BusinessState::Pending,
        BusinessState::Unknown,
    )?;
    inbox.close()?;
    let mut inbox = f.open("a.sqlite", 1)?;
    inbox.receive(&run(1), batch(10))?;
    assert_eq!(inbox.jobs(128)?.len(), 1);
    assert_eq!(inbox.jobs(1)?[0].state, BusinessState::Unknown);
    let mut edit = batch(11);
    edit.events[0].kind = EventKind::Edit;
    inbox.receive(&run(1), edit)?;
    let mut ignored = batch(12);
    ignored.events[0].kind = EventKind::Ignored;
    inbox.receive(&run(1), ignored)?;
    assert_eq!(inbox.status()?.event_count, 3);
    assert_eq!(inbox.jobs(128)?.len(), 2);
    assert_eq!(inbox.event("update-12")?.kind, EventKind::Ignored);
    inbox.set_business_state(
        &job.business_id,
        BusinessState::Unknown,
        BusinessState::Complete,
    )?;
    assert!(
        inbox
            .set_business_state(
                &job.business_id,
                BusinessState::Complete,
                BusinessState::Pending
            )
            .is_err()
    );
    Ok(())
}

#[test]
fn receipt_matching_is_exact_and_source_binding_cannot_be_relabelled() -> TestResult {
    let f = Fixture::new()?;
    let mut inbox = f.open("a.sqlite", 1)?;
    inbox.start_run(run(1), None)?;
    let ack = inbox.receive(&run(1), batch(10))?;
    for field in 0..8 {
        let mut wrong = receipt(&ack);
        match field {
            0 => wrong.source_id = "ef".repeat(32),
            1 => wrong.publication.run_id = 2,
            2 => wrong.publication.seq += 1,
            3 => wrong.publication.witness_epoch += 1,
            4 => wrong.authority = "ef".repeat(32),
            5 => wrong.owner = "ef".repeat(32),
            6 => wrong.publication.commitment = "ef".repeat(32),
            _ => wrong.publication.signature = "00".repeat(64),
        }
        assert!(inbox.authorize(&wrong).is_err());
        assert!(inbox.authorized_ack(&ack.id).is_err());
    }
    inbox.close()?;
    let mut wrong = binding();
    wrong.agent_id = "3b3b3b3b-3b3b-3b3b-3b3b-3b3b3b3b3b3b".into();
    assert!(Inbox::open(&f.path("a.sqlite"), wrong, "synthetic-bot", device(1)?).is_err());
    assert!(Inbox::open(&f.path("a.sqlite"), binding(), "other-bot", device(1)?).is_err());
    Ok(())
}

#[test]
fn three_replicas_require_full_material_and_explicit_cross_run_proof() -> TestResult {
    let f = Fixture::new()?;
    let mut a = f.open("a.sqlite", 1)?;
    a.start_run(run(1), None)?;
    let first = a.receive(&run(1), batch(10))?;
    let floor = first.publication.checkpoint_ref();
    let export = a.export_checkpoint(&floor)?;
    let mut b = f.open("b.sqlite", 2)?;
    assert!(b.start_run(run(2), Some(floor.clone())).is_err());
    b.install_checkpoint(&export, &floor, &trusted(&[1])?)?;
    b.start_run(run(2), Some(floor.clone()))?;
    assert_eq!(b.jobs(1)?[0].state, BusinessState::Unknown);
    let next = b.receive(&run(2), batch(20))?;
    assert_eq!(next.publication.inherits, Some(floor.clone()));
    let inherited = b.export_checkpoint(&next.publication.checkpoint_ref())?;
    let mut c = f.open("c.sqlite", 3)?;
    c.install_checkpoint(&inherited, &floor, &trusted(&[1, 2])?)?;
    c.start_run(run(3), Some(next.publication.checkpoint_ref()))?;
    assert_eq!(c.status()?.event_count, 2);
    assert!(c.authorized_ack(&first.id).is_err());
    let mut incomplete: serde_json::Value = serde_json::from_slice(&inherited)?;
    incomplete["checkpoints"][1]["objects"]
        .as_array_mut()
        .ok_or("objects")?
        .remove(0);
    let before = c.status()?;
    assert!(
        c.install_checkpoint(
            &serde_json::to_vec(&incomplete)?,
            &floor,
            &trusted(&[1, 2])?
        )
        .is_err()
    );
    assert_eq!(c.status()?, before);
    Ok(())
}

#[test]
fn signed_checkpoint_tampering_is_rejected_without_partial_install() -> TestResult {
    let f = Fixture::new()?;
    let mut a = f.open("a.sqlite", 1)?;
    a.start_run(run(1), None)?;
    let ack = a.receive(&run(1), batch(10))?;
    let reference = ack.publication.checkpoint_ref();
    let export = a.export_checkpoint(&reference)?;
    let mut b = f.open("b.sqlite", 2)?;
    for field in ["nonce", "root", "device_id"] {
        let mut tampered: serde_json::Value = serde_json::from_slice(&export)?;
        tampered["checkpoints"][0]["manifest"][field] = "ee".repeat(32).into();
        assert!(
            b.install_checkpoint(&serde_json::to_vec(&tampered)?, &reference, &trusted(&[1])?)
                .is_err()
        );
        assert_eq!(b.status()?.event_count, 0);
    }
    assert!(
        b.install_checkpoint(&export, &reference, &trusted(&[2])?)
            .is_err()
    );
    b.install_checkpoint(&export, &reference, &trusted(&[1])?)?;
    assert_eq!(b.event("update-10")?.body, b"synthetic-10");
    Ok(())
}

#[test]
fn websocket_ack_keeps_connection_and_message_ids_and_export_is_scoped() -> TestResult {
    let f = Fixture::new()?;
    let mut inbox = f.open("a.sqlite", 1)?;
    inbox.start_run(run(1), None)?;
    let sql = rusqlite::Connection::open(f.path("a.sqlite"))?;
    sql.execute_batch("CREATE TABLE private_blobs(value TEXT); INSERT INTO private_blobs VALUES('platform-secret-do-not-export');")?;
    let mut e = event(1);
    e.telegram_update_id = None;
    let ack = inbox.receive(
        &run(1),
        Batch {
            events: vec![e],
            cursor: Cursor::WebSocket { cursor: None },
            target: AckTarget::WebSocket {
                connection_id: "conn-one".into(),
                message_id: "wire-one".into(),
            },
        },
    )?;
    inbox.authorize(&receipt(&ack))?;
    assert_eq!(inbox.authorized_ack(&ack.id)?.target, ack.target);
    let bytes = inbox.export_checkpoint(&ack.publication.checkpoint_ref())?;
    assert!(!String::from_utf8_lossy(&bytes).contains("platform-secret"));
    assert!(!format!("{ack:?}").contains("conn-one"));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(f.path("a.sqlite"))?.permissions().mode() & 0o777,
            0o600
        );
    }
    Ok(())
}

#[test]
fn publication_projection_matches_task1_fixed_signature_vector() -> TestResult {
    let b = Binding {
        authority: "cd".repeat(32),
        owner: "1533c47b92280ff93511a544bb31e9a639697664d40f79d316d0dc4f29a92507".into(),
        agent_id: binding().agent_id,
        source_id: "a1".repeat(32),
    };
    let p=Publication {device_id:"01010101-0101-0101-0101-010101010101".into(),tip:"12".repeat(32),run_id:7,witness_epoch:9,seq:11,
        commitment:"ab".repeat(32),inherits:Some(CheckpointRef {run_id:3,seq:5,commitment:"bc".repeat(32)}),
        signature:"1c402e293fe2a610a0e8e0a4295ca6ee959fb93337a29c4e4dbc0ef61f820218f54e94e71cd6dba9928f6e4526d40bb07e82dc2b3ed62d8bd0134d4ac3b62107".into()};
    gleanit_crypto::verify_ed25519_signature(
        &gleanit_crypto::hex_decode_fixed(
            "vector",
            "2cca28d29b8b059e2b7d6e26d7a31ed5169a5394c9791c57cc6c252ebe32cb31",
        )?,
        &p.signing_bytes(&b)?,
        &gleanit_crypto::hex_decode_fixed("vector", &p.signature)?,
    )?;
    Ok(())
}

#[test]
fn install_sql_failure_rolls_back_all_material_and_proof_records() -> TestResult {
    let f = Fixture::new()?;
    let mut a = f.open("a.sqlite", 1)?;
    a.start_run(run(1), None)?;
    let ack = a.receive(&run(1), batch(10))?;
    let floor = ack.publication.checkpoint_ref();
    let export = a.export_checkpoint(&floor)?;
    let mut b = f.open("b.sqlite", 2)?;
    let sql = rusqlite::Connection::open(f.path("b.sqlite"))?;
    sql.execute_batch("CREATE TRIGGER fail_install BEFORE INSERT ON inbox_checkpoints BEGIN SELECT RAISE(ABORT,'fail'); END;")?;
    let before = b.status()?;
    assert!(
        b.install_checkpoint(&export, &floor, &trusted(&[1])?)
            .is_err()
    );
    assert_eq!(b.status()?, before);
    assert!(b.start_run(run(2), Some(floor.clone())).is_err());
    assert!(b.export_checkpoint(&floor).is_err());
    sql.execute_batch("DROP TRIGGER fail_install;")?;
    b.install_checkpoint(&export, &floor, &trusted(&[1])?)?;
    b.close()?;
    let mut b = f.open("b.sqlite", 2)?;
    b.start_run(run(2), Some(floor))?;
    assert_eq!(b.jobs(128)?.len(), 1);
    Ok(())
}

#[test]
fn newer_cursor_and_sequence_without_ancestry_cannot_cover_floor() -> TestResult {
    let f = Fixture::new()?;
    let mut a = f.open("a.sqlite", 1)?;
    a.start_run(run(1), None)?;
    let ack = a.receive(&run(1), batch(10))?;
    let floor = ack.publication.checkpoint_ref();
    let mut b = f.open("b.sqlite", 2)?;
    b.start_run(run(2), None)?;
    b.receive(&run(2), batch(100))?;
    let later = b.receive(&run(2), batch(200))?;
    let bytes = b.export_checkpoint(&later.publication.checkpoint_ref())?;
    let mut c = f.open("c.sqlite", 3)?;
    assert!(
        c.install_checkpoint(&bytes, &floor, &trusted(&[2])?)
            .is_err()
    );
    assert!(c.start_run(run(3), Some(floor)).is_err());
    assert_eq!(c.status()?.event_count, 0);
    Ok(())
}

#[test]
fn renewals_keep_originals_and_reject_stale_fence_writes() -> TestResult {
    let f = Fixture::new()?;
    let mut a = f.open("a.sqlite", 1)?;
    a.start_run(run(1), None)?;
    let ack = a.receive(&run(1), batch(10))?;
    let renewed = Run {
        run_id: 1,
        witness_epoch: 3,
        tip: run(1).tip,
    };
    a.start_run(renewed.clone(), None)?;
    assert!(a.receive(&run(1), batch(20)).is_err());
    assert_eq!(a.prepared_ack(&ack.id)?, ack);
    a.authorize(&receipt(&ack))?;
    assert_eq!(
        a.authorized_ack(&ack.id)?.target,
        AckTarget::Telegram { offset: 11 }
    );
    let fresh = a.receive(&renewed, batch(20))?;
    assert_eq!(fresh.publication.witness_epoch, 3);
    assert!(a.start_run(run(1), None).is_err());
    Ok(())
}

#[test]
fn batch_bounds_conflicting_dedup_and_ack_overreach_fail_closed() -> TestResult {
    let f = Fixture::new()?;
    let mut a = f.open("a.sqlite", 1)?;
    a.start_run(run(1), None)?;
    a.receive(&run(1), batch(10))?;
    let before = a.status()?;
    let mut overreach = batch(20);
    overreach.target = AckTarget::Telegram { offset: 999 };
    overreach.cursor = Cursor::Telegram { next_offset: 999 };
    assert!(a.receive(&run(1), overreach).is_err());
    let mut conflict = batch(10);
    conflict.events[0].body = b"changed".to_vec();
    assert!(a.receive(&run(1), conflict).is_err());
    let mut oversized = batch(20);
    oversized.events[0].body = vec![1; MAX_BODY_BYTES + 1];
    assert!(a.receive(&run(1), oversized).is_err());
    let mut duplicate = batch(20);
    duplicate.events.push(event(20));
    assert!(a.receive(&run(1), duplicate).is_err());
    assert_eq!(a.status()?, before);
    assert!(a.jobs(MAX_BATCH_EVENTS + 1).is_err());
    assert!(a.pending_acks(0).is_err());
    Ok(())
}

#[test]
fn bounded_job_paging_does_not_starve_items_behind_completed_jobs() -> TestResult {
    let f = Fixture::new()?;
    let mut a = f.open("a.sqlite", 1)?;
    a.start_run(run(1), None)?;
    let mut b = batch(3);
    b.events = vec![event(1), event(2), event(3)];
    a.receive(&run(1), b)?;
    let first = a.jobs(1)?.remove(0);
    a.set_business_state(
        &first.business_id,
        BusinessState::Pending,
        BusinessState::Unknown,
    )?;
    a.set_business_state(
        &first.business_id,
        BusinessState::Unknown,
        BusinessState::Complete,
    )?;
    let next = a.jobs_after(Some(&first.business_id), 1)?.remove(0);
    assert_ne!(first.business_id, next.business_id);
    let last = a.jobs_after(Some(&next.business_id), 1)?.remove(0);
    assert!(a.jobs_after(Some(&last.business_id), 1)?.is_empty());
    Ok(())
}

#[test]
fn authorized_operation_carries_exact_source_binding() -> TestResult {
    let f = Fixture::new()?;
    let mut a = f.open("a.sqlite", 1)?;
    a.start_run(run(1), None)?;
    let ack = a.receive(&run(1), batch(10))?;
    assert_eq!(ack.binding, binding());
    a.authorize(&receipt(&ack))?;
    assert_eq!(a.authorized_ack(&ack.id)?.binding, binding());
    Ok(())
}

#[test]
fn canonical_signature_and_object_tampering_reaches_crypto_and_inventory_checks() -> TestResult {
    let f = Fixture::new()?;
    let mut a = f.open("a.sqlite", 1)?;
    a.start_run(run(1), None)?;
    let ack = a.receive(&run(1), batch(10))?;
    let floor = ack.publication.checkpoint_ref();
    let bytes = a.export_checkpoint(&floor)?;
    let wire: wire::Bundle = serde_json::from_slice(&bytes)?;
    assert_eq!(serde_json::to_vec(&wire)?, bytes);
    let mut b = f.open("b.sqlite", 2)?;
    for object in 0..4 {
        let mut wire: wire::Bundle = serde_json::from_slice(&bytes)?;
        wire.checkpoints[0].objects.remove(object);
        assert!(
            b.install_checkpoint(&serde_json::to_vec(&wire)?, &floor, &trusted(&[1])?)
                .is_err()
        );
    }
    for (old, new) in [
        ("aa".repeat(32), "ee".repeat(32)),
        ("bb".repeat(32), "ee".repeat(32)),
        (
            binding().agent_id,
            "3b3b3b3b-3b3b-3b3b-3b3b-3b3b3b3b3b3b".into(),
        ),
        ("cc".repeat(32), "ee".repeat(32)),
        (
            device(1)?.device_id().to_string(),
            device(2)?.device_id().to_string(),
        ),
    ] {
        let mut wire: wire::Bundle = serde_json::from_slice(&bytes)?;
        wire.checkpoints[0].replace(&old, &new)?;
        assert!(
            b.install_checkpoint(&serde_json::to_vec(&wire)?, &floor, &trusted(&[1, 2])?)
                .is_err()
        );
    }
    let mut wire: wire::Bundle = serde_json::from_slice(&bytes)?;
    let manifest: serde_json::Value = serde_json::from_str(wire.checkpoints[0].manifest.get())?;
    wire.checkpoints[0].replace(manifest["nonce"].as_str().ok_or("nonce")?, &"ef".repeat(32))?;
    assert!(
        b.install_checkpoint(&serde_json::to_vec(&wire)?, &floor, &trusted(&[1])?)
            .is_err()
    );
    let different = wire.checkpoints[0].sign(&device(1)?)?;
    assert_ne!(different, floor);
    assert!(
        b.install_checkpoint(&serde_json::to_vec(&wire)?, &floor, &trusted(&[1])?)
            .is_err()
    );
    // Even a valid signature and matching newly requested commitment still need all objects.
    wire.checkpoints[0].objects.remove(2);
    assert!(
        b.install_checkpoint(&serde_json::to_vec(&wire)?, &different, &trusted(&[1])?)
            .is_err()
    );
    assert_eq!(b.status()?.event_count, 0);
    Ok(())
}

#[test]
fn valid_device_signature_cannot_claim_inheritance_without_parent_records() -> TestResult {
    let f = Fixture::new()?;
    let mut a = f.open("a.sqlite", 1)?;
    a.start_run(run(1), None)?;
    let ack = a.receive(&run(1), batch(10))?;
    let floor = ack.publication.checkpoint_ref();
    let mut ancestors: wire::Bundle = serde_json::from_slice(&a.export_checkpoint(&floor)?)?;
    let mut b = f.open("b.sqlite", 2)?;
    b.start_run(run(2), None)?;
    let later = b.receive(&run(2), batch(200))?;
    let mut forged: wire::Bundle =
        serde_json::from_slice(&b.export_checkpoint(&later.publication.checkpoint_ref())?)?;
    forged.checkpoints[0].replace(
        "\"inherits\":null",
        &format!("\"inherits\":{}", serde_json::to_string(&floor)?),
    )?;
    let forged_ref = forged.checkpoints[0].sign(&device(2)?)?;
    ancestors.checkpoints.extend(forged.checkpoints);
    let mut c = f.open("c.sqlite", 3)?;
    assert_eq!(
        c.install_checkpoint(
            &serde_json::to_vec(&ancestors)?,
            &forged_ref,
            &trusted(&[1, 2])?
        ),
        Err(InboxError::Integrity)
    );
    assert_eq!(c.status()?.event_count, 0);
    Ok(())
}

#[test]
fn sqlite_is_full_wal_private_and_exclusive_and_device_is_pinned() -> TestResult {
    let f = Fixture::new()?;
    let a = f.open("a.sqlite", 1)?;
    assert!(f.open("a.sqlite", 1).is_err());
    let sql = rusqlite::Connection::open(f.path("a.sqlite"))?;
    assert_eq!(
        sql.query_row("PRAGMA journal_mode", [], |r| r.get::<_, String>(0))?,
        "wal"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        for name in ["a.sqlite", "a.sqlite-wal", "a.sqlite-shm", "a.sqlite.lock"] {
            assert_eq!(
                std::fs::metadata(f.path(name))?.permissions().mode() & 0o777,
                0o600
            );
        }
    }
    a.close()?;
    assert!(f.open("a.sqlite", 2).is_err());
    Ok(())
}

#[test]
fn checkpoint_without_new_delivery_exports_business_progress_and_floor_adoption() -> TestResult {
    let f = Fixture::new()?;
    let mut a = f.open("a.sqlite", 1)?;
    a.start_run(run(1), None)?;
    let ack = a.receive(&run(1), batch(10))?;
    let job = a.jobs(1)?.remove(0);
    a.set_business_state(
        &job.business_id,
        BusinessState::Pending,
        BusinessState::Unknown,
    )?;
    a.set_business_state(
        &job.business_id,
        BusinessState::Unknown,
        BusinessState::Complete,
    )?;
    let publication = a.prepare_checkpoint(&run(1))?;
    let floor = publication.checkpoint_ref();
    let bytes = a.export_checkpoint(&floor)?;
    a.close()?;
    let a = f.open("a.sqlite", 1)?;
    assert_eq!(a.publication(&floor)?, publication);
    assert_eq!(a.pending_acks(128)?.len(), 1);
    assert!(a.authorized_ack(&ack.id).is_err());
    let mut b = f.open("b.sqlite", 2)?;
    b.install_checkpoint(&bytes, &floor, &trusted(&[1])?)?;
    assert_eq!(b.jobs(1)?[0].state, BusinessState::Complete);
    b.start_run(run(2), Some(floor.clone()))?;
    let inherited = b.prepare_checkpoint(&run(2))?;
    assert_eq!(inherited.inherits, Some(floor));
    let mut exact = receipt(&ack);
    exact.publication = inherited.clone();
    b.authorize(&exact)?;
    assert!(b.pending_acks(128)?.is_empty());
    assert!(
        b.authorized_ack(&AckId {
            run_id: inherited.run_id,
            seq: inherited.seq
        })
        .is_err()
    );
    Ok(())
}

#[test]
fn pending_ack_paging_preserves_transaction_order_without_forging_sent_status() -> TestResult {
    let f = Fixture::new()?;
    let mut a = f.open("a.sqlite", 1)?;
    a.start_run(run(1), None)?;
    let first = a.receive(&run(1), batch(10))?;
    let second = a.receive(&run(1), batch(20))?;
    assert_eq!(a.pending_acks(1)?, vec![first.clone()]);
    assert_eq!(
        a.pending_acks_after(Some(&first.id), 1)?,
        vec![second.clone()]
    );
    assert!(a.pending_acks_after(Some(&second.id), 1)?.is_empty());
    assert_eq!(a.pending_acks(128)?.len(), 2);
    assert!(a.authorized_ack(&first.id).is_err());
    Ok(())
}

#[test]
#[ignore = "subprocess-only crash fixture"]
fn crash_child() -> TestResult {
    use std::io::{Read, Write};
    let path = PathBuf::from(std::env::var_os("GLEANIT_INBOX_TEST_PATH").ok_or("test path")?);
    let mut inbox = Inbox::open(&path, binding(), "synthetic-bot", device(1)?)?;
    inbox.start_run(run(1), None)?;
    let ack = inbox.receive(&run(1), batch(10))?;
    let job = inbox.jobs(1)?.remove(0);
    inbox.set_business_state(
        &job.business_id,
        BusinessState::Pending,
        BusinessState::Unknown,
    )?;
    let bytes = inbox.export_checkpoint(&ack.publication.checkpoint_ref())?;
    use sha2::Digest;
    println!(
        "inbox-ready:{}",
        serde_json::to_string(&(
            ack,
            gleanit_crypto::hex_encode(&sha2::Sha256::digest(bytes))
        ))?
    );
    std::io::stdout().flush()?;
    // The parent keeps stdin open until killing this process; no polling or timing race.
    std::io::stdin().read_to_end(&mut Vec::new())?;
    Err("child was not killed".into())
}

#[test]
fn process_death_after_durable_enqueue_keeps_original_and_requires_reconciliation() -> TestResult {
    use std::{
        io::{BufRead, BufReader},
        process::{Command, Stdio},
    };
    let f = Fixture::new()?;
    let mut child = Command::new(std::env::current_exe()?)
        .args(["--exact", "crash_child", "--ignored", "--nocapture"])
        .env("GLEANIT_INBOX_TEST_PATH", f.path("a.sqlite"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    let output = child.stdout.take().ok_or("stdout")?;
    let mut ready = None;
    for line in BufReader::new(output).lines() {
        let line = line?;
        if let Some(value) = line.strip_prefix("inbox-ready:") {
            ready = Some(serde_json::from_str::<(PreparedAck, String)>(value)?);
            break;
        }
    }
    child.kill()?;
    let status = child.wait()?;
    assert!(!status.success());
    let (ack, digest) = ready.ok_or("child never committed")?;
    let mut inbox = f.open("a.sqlite", 1)?;
    assert_eq!(inbox.prepared_ack(&ack.id)?, ack);
    use sha2::Digest;
    assert_eq!(
        gleanit_crypto::hex_encode(&sha2::Sha256::digest(
            inbox.export_checkpoint(&ack.publication.checkpoint_ref())?
        )),
        digest
    );
    assert!(inbox.authorized_ack(&ack.id).is_err());
    inbox.receive(&run(1), batch(10))?;
    assert_eq!(inbox.jobs(128)?.len(), 1);
    assert_eq!(inbox.jobs(1)?[0].state, BusinessState::Unknown);
    inbox.authorize(&receipt(&ack))?;
    assert_eq!(
        inbox.authorized_ack(&ack.id)?.target,
        AckTarget::Telegram { offset: 11 }
    );
    Ok(())
}

#[test]
fn adopted_telegram_cursor_gets_a_new_exact_ack_before_resuming_positive_poll() -> TestResult {
    let f = Fixture::new()?;
    let mut a = f.open("a.sqlite", 1)?;
    a.start_run(run(1), None)?;
    let ack = a.receive(&run(1), batch(10))?;
    let floor = ack.publication.checkpoint_ref();
    let mut b = f.open("b.sqlite", 2)?;
    b.install_checkpoint(&a.export_checkpoint(&floor)?, &floor, &trusted(&[1])?)?;
    b.start_run(run(2), Some(floor.clone()))?;
    let resumed = b.prepare_telegram_ack(&run(2))?;
    assert_eq!(resumed.target, AckTarget::Telegram { offset: 11 });
    assert_eq!(resumed.publication.inherits, Some(floor));
    assert!(b.authorized_ack(&resumed.id).is_err());
    b.authorize(&receipt(&resumed))?;
    assert_eq!(b.authorized_ack(&resumed.id)?.target, resumed.target);
    assert_eq!(b.status()?.event_count, 1);
    assert_eq!(b.jobs(128)?.len(), 1);
    assert_eq!(b.jobs(1)?[0].state, BusinessState::Unknown);
    Ok(())
}
