#![forbid(unsafe_code)]
use quetzalcoatl_crypto::{AccountRootKey, DeviceIdentity, EpochKeyRing, PackCompartment};
use quetzalcoatl_ewave::journal;
use quetzalcoatl_ewave::journal::source::{
    Disposition, EntryRef, IdDomain, SourceBatch, SourceReceipt, opaque_id,
};
use quetzalcoatl_ewave::journal::{CommitContext, SeaLayer, SourceCommit};
use quetzalcoatl_ewave::{
    Authority, Episode, MemoryEntry, MemoryKind, Mutability, ProvenanceRecord,
};
use quetzalcoatl_ewave::{Conscience, ConscienceManifest, FocusConfig};
use quetzalcoatl_spine::{
    CommittedAppend, MaterializedStore, RusqliteWalStore, SpineEngine, ZipExportOptions,
};
use quetzalcoatl_types::{AgentId, DeviceId, HlcTimestamp};
use std::{collections::BTreeMap, error::Error, fs, path::PathBuf};

type TestResult = Result<(), Box<dyn Error>>;
struct Db(PathBuf);
impl Drop for Db {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
fn fixture() -> Result<(Db, SpineEngine<RusqliteWalStore>, Conscience), Box<dyn Error>> {
    let db = Db(std::env::temp_dir().join(format!("source-journal-{}", AgentId::new_v4())));
    let agent = AgentId::new_v4();
    let root = AccountRootKey::from_bytes([3; 32]);
    let device = DeviceIdentity::from_seeds(DeviceId::new_v4(), [1; 32], [2; 32])?;
    let ring = EpochKeyRing::new_genesis(agent, &root, device.public_record())?;
    let store = RusqliteWalStore::open(&db.0.join("spine.sqlite"))?;
    let mut spine = SpineEngine::new(
        agent,
        device,
        ring,
        HlcTimestamp::from_parts(100, 0, 1),
        store,
    )?;
    let conscience = Conscience {
        schema_version: "ewave-conscience/v1".into(),
        root_directives: vec![],
        operator_directives: vec![],
        manifest: ConscienceManifest::sign_with_root(&root, &[], &[], 100)?,
        identity: vec![],
        values: vec![],
        relationships: vec![],
        memories: vec![],
        episodes: vec![],
        focus: FocusConfig::default(),
        grants_given: vec![],
        grants_received: vec![],
        peer_links: BTreeMap::new(),
        pending_disclosures: vec![],
    };
    journal::commit(&mut spine, None, &conscience, "system", 1, "baseline", 100)?;
    Ok((db, spine, conscience))
}

#[test]
fn malformed_signed_source_record_fails_closed() -> TestResult {
    let (_db, mut spine, _) = fixture()?;
    spine.append_event(
        PackCompartment::Core,
        r#"{"kind":"sea.change","deltas":[{"op":"source_batch","batch":{"version":999}}]}"#,
        200,
    )?;
    assert!(
        journal::replay(&mut spine).is_err(),
        "signed source corruption cannot be silently skipped"
    );
    assert!(journal::erased_entries(&spine).is_err());
    Ok(())
}

fn context() -> CommitContext<'static> {
    CommitContext {
        actor: "system",
        epoch: 1,
        summary: "source batch",
        wall_ms: 200,
    }
}
fn memory(id: &str, content: &str) -> MemoryEntry {
    MemoryEntry {
        id: id.into(),
        content: content.into(),
        kind: MemoryKind::Fact,
        topic: None,
        about: vec![],
        salience: 0.7,
        evidence_count: 1,
        constant: false,
        untrusted: true,
        muted: false,
        pressure_flags: vec![],
        authority: Authority::Memory,
        mutability: Mutability::memory_free(),
        valid_from_ms: 100,
        invalid_at_ms: None,
        triggers: vec![],
        provenance: ProvenanceRecord {
            written_by: "system".into(),
            at_ms: 100,
            source_event_ids: vec![],
            model: None,
            supersedes: None,
            dependencies: vec![],
        },
    }
}
fn batch(revision: u64, disposition: Disposition) -> SourceBatch {
    let revision_id = revision.to_string();
    SourceBatch {
        version: 1,
        namespace: opaque_id(IdDomain::Namespace, &["synthetic-account"]),
        batch_id: opaque_id(IdDomain::Batch, &[&revision_id]),
        cursor_lane: opaque_id(IdDomain::Lane, &["behavior"]),
        from: revision - 1,
        to: revision,
        receipts: vec![SourceReceipt {
            event_key: opaque_id(IdDomain::Event, &[&revision_id]),
            aggregate_key: opaque_id(IdDomain::Aggregate, &["aggregate"]),
            revision,
            digest: blake3::hash(revision_id.as_bytes()).to_hex().to_string(),
            source_object: opaque_id(IdDomain::Object, &["source"]),
            entries: if disposition == Disposition::Applied {
                vec![
                    EntryRef {
                        layer: SeaLayer::Memory,
                        id: "source-memory".into(),
                    },
                    EntryRef {
                        layer: SeaLayer::Episode,
                        id: "source-episode".into(),
                    },
                ]
            } else {
                vec![]
            },
            disposition,
        }],
    }
}
fn candidate(before: &Conscience) -> Conscience {
    let mut after = before.clone();
    after
        .memories
        .push(memory("source-memory", "SYNTHETIC-SOURCE-CANARY"));
    after.episodes.push(Episode {
        id: "source-episode".into(),
        thread_id: quetzalcoatl_types::ThreadId::new_v4(),
        peer_ids: vec![],
        channel: "synthetic".into(),
        session_id: None,
        started_at_ms: 100,
        ended_at_ms: None,
        pressure_flags: vec![],
        s4_command_source_id: None,
        pending_cloud_consolidation: false,
    });
    after
}
fn committed(result: SourceCommit) -> Result<CommittedAppend, Box<dyn Error>> {
    match result {
        SourceCommit::Committed(receipt) => Ok(receipt),
        _ => Err("expected new commit".into()),
    }
}

#[test]
fn receipts_cursors_and_keys_survive_cache_loss_and_legal_revision() -> TestResult {
    let (_db, mut spine, before) = fixture()?;
    let after = candidate(&before);
    let source = batch(1, Disposition::Applied);
    let receipt = committed(journal::commit_with_source(
        &mut spine,
        &before,
        &after,
        &source,
        &context(),
    )?)?;
    assert_eq!(journal::replay(&mut spine)?, Some(after.clone()));
    let state = journal::replay_sources(&spine)?;
    let device = spine.local_device().device_id();
    assert_eq!(
        state.cursor(&source.namespace, &source.cursor_lane, device),
        1
    );
    let key_name = journal::entry_key_blob_name(SeaLayer::Memory, "source-memory");
    let key = spine.store().get_private_blob(&key_name)?;
    assert!(key.is_some());
    let (cache, cursor) = source.cache_keys(device);
    assert!(spine.store().get_private_blob(&cache)?.is_some());
    assert_eq!(
        spine.store().get_private_blob(&cursor)?.as_deref(),
        Some("1")
    );
    spine.store_mut().delete_private_blob(&cache)?;
    spine.store_mut().delete_private_blob(&cursor)?;
    assert_eq!(journal::replay_sources(&spine)?, state);
    let events = spine.store().list_all_events()?.len();
    assert_eq!(
        journal::commit_with_source(&mut spine, &before, &after, &source, &context())?,
        SourceCommit::AlreadyApplied(receipt.clone())
    );
    assert_eq!(spine.store().list_all_events()?.len(), events);
    // Event identity also deduplicates a different batch, without moving its cursor.
    let mut event_retry = source.clone();
    event_retry.batch_id = opaque_id(IdDomain::Batch, &["retry"]);
    assert_eq!(
        journal::commit_with_source(&mut spine, &after, &after, &event_retry, &context())?,
        SourceCommit::AlreadyApplied(receipt)
    );
    // Stale cache must not decide truth, but replacement still uses exact CAS.
    spine.store_mut().put_private_blob(&cache, "stale-cache")?;
    spine.store_mut().put_private_blob(&cursor, "999")?;
    let mut revised = after.clone();
    revised.memories[0].content = "legal revision".into();
    committed(journal::commit_with_source(
        &mut spine,
        &after,
        &revised,
        &batch(2, Disposition::Applied),
        &context(),
    )?)?;
    assert_eq!(spine.store().get_private_blob(&key_name)?, key);
    assert_eq!(
        journal::entry_history(&mut spine, SeaLayer::Memory, "source-memory")?.len(),
        2
    );
    assert_eq!(journal::replay(&mut spine)?, Some(revised));
    for (event, _) in spine.store().list_all_events()? {
        event.verify(spine.local_device().ed25519_public_key())?;
        assert!(!event.payload_utf8.contains("SYNTHETIC-SOURCE-CANARY"));
    }
    Ok(())
}

#[test]
fn all_identity_cursor_and_candidate_conflicts_leave_zero_changes() -> TestResult {
    let (_db, mut spine, before) = fixture()?;
    let after = candidate(&before);
    let first = batch(1, Disposition::Applied);
    committed(journal::commit_with_source(
        &mut spine,
        &before,
        &after,
        &first,
        &context(),
    )?)?;
    let baseline = spine.store().list_all_events()?;
    let hlc = spine.local_hlc();
    let mut conflicts = vec![];
    let mut conflict = first.clone();
    conflict.to = 5;
    conflicts.push(conflict);
    let mut conflict = first.clone();
    conflict.receipts[0].digest = "0".repeat(64);
    conflicts.push(conflict);
    let mut conflict = first.clone();
    conflict.batch_id = opaque_id(IdDomain::Batch, &["conflict"]);
    conflict.receipts[0].event_key = opaque_id(IdDomain::Event, &["conflict"]);
    conflicts.push(conflict);
    let mut conflict = batch(2, Disposition::Applied);
    conflict.from = 0;
    conflicts.push(conflict);
    let mut conflict = batch(2, Disposition::Applied);
    conflict.version = 2;
    conflicts.push(conflict);
    let mut conflict = batch(2, Disposition::Applied);
    conflict.namespace = "raw-account".into();
    conflicts.push(conflict);
    let mut conflict = batch(2, Disposition::Applied);
    conflict.receipts[0].digest = "bad".into();
    conflicts.push(conflict);
    let mut conflict = batch(2, Disposition::Applied);
    conflict.receipts.push(conflict.receipts[0].clone());
    conflicts.push(conflict);
    for source in conflicts {
        assert!(
            journal::commit_with_source(&mut spine, &after, &after, &source, &context()).is_err()
        );
        assert_eq!(spine.store().list_all_events()?, baseline);
        assert_eq!(spine.local_hlc(), hlc);
    }
    let mut wrong = after.clone();
    wrong.focus.floor_self = 0.9;
    assert!(
        journal::commit_with_source(
            &mut spine,
            &after,
            &wrong,
            &batch(2, Disposition::Applied),
            &context()
        )
        .is_err()
    );
    let mut wrong = after.clone();
    wrong.memories.push(memory("independent", "must not write"));
    assert!(
        journal::commit_with_source(
            &mut spine,
            &after,
            &wrong,
            &batch(2, Disposition::Applied),
            &context()
        )
        .is_err()
    );
    let mut wrong = after.clone();
    wrong.memories.clear();
    assert!(
        journal::commit_with_source(
            &mut spine,
            &after,
            &wrong,
            &batch(2, Disposition::Applied),
            &context()
        )
        .is_err()
    );
    assert_eq!(spine.store().list_all_events()?, baseline);
    Ok(())
}

#[test]
fn missing_undeleted_key_is_not_regenerated_and_independent_entry_is_not_claimed() -> TestResult {
    let (_db, mut spine, before) = fixture()?;
    let after = candidate(&before);
    committed(journal::commit_with_source(
        &mut spine,
        &before,
        &after,
        &batch(1, Disposition::Applied),
        &context(),
    )?)?;
    let name = journal::entry_key_blob_name(SeaLayer::Memory, "source-memory");
    spine.store_mut().delete_private_blob(&name)?;
    let loaded = journal::replay(&mut spine)?.ok_or("baseline missing")?;
    assert!(
        journal::commit_with_source(
            &mut spine,
            &loaded,
            &after,
            &batch(2, Disposition::Applied),
            &context()
        )
        .is_err()
    );
    assert!(spine.store().get_private_blob(&name)?.is_none());
    assert_eq!(spine.store().list_all_events()?.len(), 2);

    let (_db2, mut spine2, before2) = fixture()?;
    journal::commit(
        &mut spine2,
        Some(&before2),
        &after,
        "owner",
        1,
        "independent",
        150,
    )?;
    assert!(
        journal::commit_with_source(
            &mut spine2,
            &after,
            &after,
            &batch(1, Disposition::Applied),
            &context()
        )
        .is_err()
    );
    Ok(())
}

fn peer(
    spine: &SpineEngine<RusqliteWalStore>,
    path: &std::path::Path,
) -> Result<SpineEngine<RusqliteWalStore>, Box<dyn Error>> {
    let device = DeviceIdentity::from_seeds(DeviceId::new_v4(), [7; 32], [8; 32])?;
    let mut ring = spine.epoch_ring().clone();
    ring.add_device(&AccountRootKey::from_bytes([3; 32]), device.public_record())?;
    Ok(SpineEngine::new(
        spine.agent_id(),
        device,
        ring,
        HlcTimestamp::from_parts(100, 0, 2),
        RusqliteWalStore::open(path)?,
    )?)
}

#[test]
fn archive_and_remote_packs_keep_source_tombstones_even_with_old_keys_and_high_hlc() -> TestResult {
    let (db, mut spine, empty) = fixture()?;
    let mut before = empty.clone();
    before.memories.push(memory("independent", "keep me"));
    journal::commit(
        &mut spine,
        Some(&empty),
        &before,
        "owner",
        1,
        "independent",
        110,
    )?;
    let after = candidate(&before);
    let source = batch(1, Disposition::Applied);
    committed(journal::commit_with_source(
        &mut spine,
        &before,
        &after,
        &source,
        &context(),
    )?)?;
    let old_events = spine.store().list_all_events()?;
    let mut keys = vec![];
    for (layer, id) in [
        (SeaLayer::Memory, "independent"),
        (SeaLayer::Memory, "source-memory"),
        (SeaLayer::Episode, "source-episode"),
    ] {
        let name = journal::entry_key_blob_name(layer, id);
        keys.push((
            name.clone(),
            spine
                .store()
                .get_private_blob(&name)?
                .ok_or("missing key")?,
        ));
    }
    let old_packs = spine.seal_checkpoint(None, 210)?;
    let deletion = batch(2, Disposition::SourceDeleted);
    committed(journal::commit_with_source(
        &mut spine,
        &after,
        &before,
        &deletion,
        &context(),
    )?)?;
    let tombstones = journal::replay_sources(&spine)?;
    assert_eq!(tombstones.erased_entries().len(), 2);
    assert!(tombstones.source_deleted(&source.namespace, &source.receipts[0].source_object));
    for name in [&keys[1].0, &keys[2].0] {
        assert!(spine.store().get_private_blob(name)?.is_none());
    }
    let (cache, cursor) = source.cache_keys(spine.local_device().device_id());
    spine.store_mut().delete_private_blob(&cache)?;
    spine.store_mut().delete_private_blob(&cursor)?;
    assert_eq!(journal::replay_sources(&spine)?, tombstones);
    let archive = db.0.join("source.zip");
    spine.export_zip(&archive, ZipExportOptions::default())?; // packed old records + unpacked deletion
    let mut restored = peer(&spine, &db.0.join("archive.sqlite"))?;
    assert_eq!(restored.import_zip(&archive, 500)?, 4);
    let packs = spine.seal_checkpoint(None, 220)?;
    let mut remote = peer(&spine, &db.0.join("remote.sqlite"))?;
    let epoch_key = spine.epoch_ring().current_epoch_key().ok_or("epoch key")?;
    for pack in old_packs.iter().chain(&packs) {
        remote.ingest_remote_packfile(
            pack,
            epoch_key,
            spine.local_device().ed25519_public_key(),
            500,
        )?;
    }
    for target in [&mut restored, &mut remote] {
        assert_eq!(journal::replay_sources(target)?, tombstones);
        for (name, key) in &keys {
            target.store_mut().put_private_blob(name, key)?;
        }
        for (event, comp) in &old_events {
            target.ingest_remote_event(
                event.clone(),
                *comp,
                spine.local_device().ed25519_public_key(),
                500,
            )?;
        }
        // An old sealed body re-signed later must be suppressed before attempting
        // decryption, even if both its key and a larger HLC have returned.
        let old_payload = &old_events.last().ok_or("source event")?.0.payload_utf8;
        let mut change: journal::SeaChangeEvent = serde_json::from_str(old_payload)?;
        change
            .deltas
            .retain(|d| matches!(d, journal::SeaDelta::EntryPut { .. }));
        target.append_event(PackCompartment::Core, &serde_json::to_string(&change)?, 400)?;
        assert_eq!(journal::replay(target)?, Some(before.clone()));
        assert!(journal::entry_history(target, SeaLayer::Memory, "source-memory")?.is_empty());
        assert_eq!(journal::erased_entries(target)?.len(), 2);
        assert!(
            journal::commit_with_source(
                target,
                &before,
                &after,
                &batch(3, Disposition::Applied),
                &context()
            )
            .is_err()
        );
    }
    Ok(())
}

#[test]
fn permanent_entry_remove_prevents_source_identity_reuse_with_new_entry_ids() -> TestResult {
    let (_db, mut spine, empty) = fixture()?;
    let after = candidate(&empty);
    committed(journal::commit_with_source(
        &mut spine,
        &empty,
        &after,
        &batch(1, Disposition::Applied),
        &context(),
    )?)?;
    let mut erased = after.clone();
    erased.memories.clear();
    erased.episodes.clear();
    journal::commit(
        &mut spine,
        Some(&after),
        &erased,
        "owner",
        1,
        "permanent erase",
        250,
    )?;
    let mut resurrection = candidate(&erased);
    resurrection.memories[0].id = "different-memory-id".into();
    resurrection.episodes[0].id = "different-episode-id".into();
    let mut source = batch(2, Disposition::Applied);
    source.receipts[0].entries[0].id = "different-memory-id".into();
    source.receipts[0].entries[1].id = "different-episode-id".into();
    assert!(
        journal::commit_with_source(&mut spine, &erased, &resurrection, &source, &context())
            .is_err(),
        "a permanently erased source cannot be reused via fresh entry IDs"
    );
    assert_eq!(spine.store().list_all_events()?.len(), 3);
    Ok(())
}

#[test]
fn source_commit_child() -> TestResult {
    let Some(directory) = std::env::var_os("SOURCE_RECEIPT_CHILD") else {
        return Ok(());
    };
    let path = PathBuf::from(directory);
    let agent: AgentId = fs::read_to_string(path.join("agent"))?.parse()?;
    let device_id: DeviceId = fs::read_to_string(path.join("device"))?.parse()?;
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
        RusqliteWalStore::open(&path.join("spine.sqlite"))?,
    )?;
    let before = journal::replay(&mut spine)?.ok_or("baseline")?;
    let after = candidate(&before);
    let receipt = committed(journal::commit_with_source(
        &mut spine,
        &before,
        &after,
        &batch(1, Disposition::Applied),
        &context(),
    )?)?;
    fs::write(path.join("receipt.tmp"), serde_json::to_vec(&receipt)?)?;
    fs::rename(path.join("receipt.tmp"), path.join("receipt"))?;
    std::thread::sleep(std::time::Duration::from_secs(20));
    Err("parent failed to reap source child".into())
}

struct ChildGuard(std::process::Child);
impl Drop for ChildGuard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
#[test]
fn committed_source_process_kill_retries_original_receipt_without_new_event() -> TestResult {
    let (db, spine, before) = fixture()?;
    let agent = spine.agent_id();
    let device = spine.local_device().clone();
    let ring = spine.epoch_ring().clone();
    fs::write(db.0.join("agent"), agent.to_string())?;
    fs::write(db.0.join("device"), device.device_id().to_string())?;
    drop(spine);
    let mut child = ChildGuard(
        std::process::Command::new(std::env::current_exe()?)
            .args(["--exact", "source_commit_child", "--nocapture"])
            .env("SOURCE_RECEIPT_CHILD", &db.0)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()?,
    );
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while !db.0.join("receipt").exists() && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert!(
        db.0.join("receipt").exists(),
        "source child commit deadline"
    );
    child.0.kill()?;
    assert!(!child.0.wait()?.success());
    let original: CommittedAppend = serde_json::from_slice(&fs::read(db.0.join("receipt"))?)?;
    let mut spine = SpineEngine::new(
        agent,
        device,
        ring,
        HlcTimestamp::from_parts(100, 0, 1),
        RusqliteWalStore::open(&db.0.join("spine.sqlite"))?,
    )?;
    let after = journal::replay(&mut spine)?.ok_or("committed conscience")?;
    assert_eq!(after.memories.len(), 1);
    assert_eq!(after.episodes.len(), 1);
    assert_eq!(
        journal::commit_with_source(
            &mut spine,
            &before,
            &after,
            &batch(1, Disposition::Applied),
            &context()
        )?,
        SourceCommit::AlreadyApplied(original.clone())
    );
    assert_eq!(spine.store().list_all_events()?.len(), 2);
    let mut revised = after.clone();
    revised.memories[0].content = "after restart".into();
    let next = committed(journal::commit_with_source(
        &mut spine,
        &after,
        &revised,
        &batch(2, Disposition::Applied),
        &context(),
    )?)?;
    assert_eq!(next.seq, original.seq + 1);
    assert!(next.hlc > original.hlc);
    Ok(())
}

#[test]
fn cursor_lanes_and_devices_are_not_max_merged() -> TestResult {
    let (db, mut spine, before) = fixture()?;
    let source = batch(1, Disposition::Observed);
    committed(journal::commit_with_source(
        &mut spine,
        &before,
        &before,
        &source,
        &context(),
    )?)?;
    let mut lane = batch(2, Disposition::Observed);
    lane.from = 0;
    lane.to = 20;
    lane.cursor_lane = opaque_id(IdDomain::Lane, &["feedback"]);
    committed(journal::commit_with_source(
        &mut spine,
        &before,
        &before,
        &lane,
        &context(),
    )?)?;
    let archive = db.0.join("lanes.zip");
    spine.export_zip(&archive, ZipExportOptions::default())?;
    let mut other = peer(&spine, &db.0.join("other.sqlite"))?;
    other.import_zip(&archive, 500)?;
    let mut local = batch(3, Disposition::Observed);
    local.from = 0;
    local.to = 7;
    committed(journal::commit_with_source(
        &mut other,
        &before,
        &before,
        &local,
        &context(),
    )?)?;
    let state = journal::replay_sources(&other)?;
    assert_eq!(
        state.cursor(
            &source.namespace,
            &source.cursor_lane,
            spine.local_device().device_id()
        ),
        1
    );
    assert_eq!(
        state.cursor(
            &source.namespace,
            &lane.cursor_lane,
            spine.local_device().device_id()
        ),
        20
    );
    assert_eq!(
        state.cursor(
            &source.namespace,
            &source.cursor_lane,
            other.local_device().device_id()
        ),
        7
    );
    assert_eq!(
        state.cursor(
            &source.namespace,
            &lane.cursor_lane,
            other.local_device().device_id()
        ),
        0
    );
    Ok(())
}

#[test]
fn signed_source_cannot_claim_applied_entries_without_their_initial_put() -> TestResult {
    let (_db, mut spine, before) = fixture()?;
    let event = journal::SeaChangeEvent {
        kind: journal::SEA_CHANGE_KIND.into(),
        schema_version: before.schema_version,
        actor: "system".into(),
        epoch: 1,
        at_ms: 200,
        summary: "invalid association".into(),
        deltas: vec![journal::SeaDelta::SourceBatch {
            batch: batch(1, Disposition::Applied),
        }],
    };
    spine.append_event(PackCompartment::Core, &serde_json::to_string(&event)?, 200)?;
    assert!(journal::replay_sources(&spine).is_err());
    assert!(journal::replay(&mut spine).is_err());
    Ok(())
}

#[test]
fn escaped_signed_json_replays_the_same_body_and_history() -> TestResult {
    let (db, mut spine, before) = fixture()?;
    let after = candidate(&before);
    committed(journal::commit_with_source(
        &mut spine,
        &before,
        &after,
        &batch(1, Disposition::Applied),
        &context(),
    )?)?;
    let events = spine.store().list_all_events()?;
    let mut target = peer(&spine, &db.0.join("escaped.sqlite"))?;
    target.ingest_remote_event(
        events[0].0.clone(),
        PackCompartment::Core,
        spine.local_device().ed25519_public_key(),
        500,
    )?;
    let payload = events[1]
        .0
        .payload_utf8
        .replace("sea.change", r"sea.\u0063hange")
        .replace("source-memory", r"source-\u006demory");
    target.append_event(PackCompartment::Core, &payload, 200)?;
    for (layer, id) in [
        (SeaLayer::Memory, "source-memory"),
        (SeaLayer::Episode, "source-episode"),
    ] {
        let name = journal::entry_key_blob_name(layer, id);
        target
            .store_mut()
            .put_private_blob(&name, &spine.store().get_private_blob(&name)?.ok_or("key")?)?;
    }
    assert_eq!(journal::replay(&mut target)?, Some(after));
    assert_eq!(
        journal::entry_history(&mut target, SeaLayer::Memory, "source-memory")?.len(),
        1
    );
    Ok(())
}

#[test]
fn retry_reports_pending_packing_until_checkpoint() -> TestResult {
    let (_db, mut spine, before) = fixture()?;
    spine.set_auto_pack_threshold(1);
    let after = candidate(&before);
    let source = batch(1, Disposition::Applied);
    let first = committed(journal::commit_with_source(
        &mut spine,
        &before,
        &after,
        &source,
        &context(),
    )?)?;
    assert!(first.maintenance_pending);
    let SourceCommit::AlreadyApplied(retry) =
        journal::commit_with_source(&mut spine, &before, &after, &source, &context())?
    else {
        return Err("duplicate appended".into());
    };
    assert!(retry.maintenance_pending);
    spine.seal_checkpoint(None, 300)?;
    let SourceCommit::AlreadyApplied(retry) =
        journal::commit_with_source(&mut spine, &before, &after, &source, &context())?
    else {
        return Err("duplicate appended".into());
    };
    assert!(!retry.maintenance_pending);
    assert_eq!(retry.event_hash, first.event_hash);
    Ok(())
}

// Acknowledgement-loss adapter around the real SQLite transaction. Delegation
// is test-only; no production failure switch and no fake in-memory atomic store.
struct LostAckStore {
    inner: RusqliteWalStore,
    commits: usize,
}
macro_rules! delegate_mut {
    ($($name:ident($($arg:ident: $ty:ty),*) -> $ret:ty;)*) => { $(
        fn $name(&mut self, $($arg:$ty),*) -> $ret { self.inner.$name($($arg),*) }
    )* };
}
macro_rules! delegate_ref {
    ($($name:ident($($arg:ident: $ty:ty),*) -> $ret:ty;)*) => { $(
        fn $name(&self, $($arg:$ty),*) -> $ret { self.inner.$name($($arg),*) }
    )* };
}
use quetzalcoatl_crypto::SealedPackfile;
use quetzalcoatl_spine::{
    AtomicLocalAppendStore, LocalAppendCommit, LocalAppendError, MaterializedMemory,
    MaterializedMessage, MaterializedRun, MaterializedThread, PreparedLocalAppend, SpineCheckpoint,
    SpineEvent, SpineEventHead,
};
use quetzalcoatl_types::{ArtifactId, Result as StoreResult};
impl MaterializedStore for LostAckStore {
    delegate_mut! {
        register_device_pubkey(device: DeviceId, key: &[u8;32]) -> StoreResult<()>;
        append_spine_event(event: &SpineEvent, comp: PackCompartment) -> StoreResult<()>;
        mark_events_packed(device: DeviceId, comp: PackCompartment, first: u64, last: u64, pack: ArtifactId) -> StoreResult<()>;
        commit_verified_event_batch(keys: &[(DeviceId,[u8;32])], events: &[(SpineEvent,PackCompartment,Option<ArtifactId>)], packs: &[SealedPackfile]) -> StoreResult<()>;
        put_packfile(pack: &SealedPackfile) -> StoreResult<()>;
        put_checkpoint(checkpoint: &SpineCheckpoint) -> StoreResult<()>;
        upsert_memory(memory: &MaterializedMemory) -> StoreResult<()>;
        delete_memory(id: &str) -> StoreResult<()>;
        upsert_thread(thread: &MaterializedThread) -> StoreResult<()>;
        upsert_message(message: &MaterializedMessage) -> StoreResult<()>;
        upsert_run(run: &MaterializedRun) -> StoreResult<()>;
        upsert_markdown_doc(path: &str, content: &str, hlc: HlcTimestamp) -> StoreResult<()>;
        put_private_blob(key: &str, value: &str) -> StoreResult<()>;
        delete_private_blob(key: &str) -> StoreResult<()>;
        record_v1_import_digest(digest: &ArtifactId, kind: &str, key: &str) -> StoreResult<()>;
    }
    delegate_ref! {
        get_device_pubkey(device: DeviceId) -> StoreResult<Option<[u8;32]>>;
        list_device_pubkeys() -> StoreResult<Vec<(DeviceId,[u8;32])>>;
        device_chain_head(device: DeviceId) -> StoreResult<Option<(u64,ArtifactId)>>;
        list_device_events(device: DeviceId) -> StoreResult<Vec<SpineEvent>>;
        list_all_events() -> StoreResult<Vec<(SpineEvent,PackCompartment)>>;
        spine_event_count_and_heads(limit: usize) -> StoreResult<(u64,Vec<SpineEventHead>)>;
        list_all_unpacked_events() -> StoreResult<Vec<(SpineEvent,PackCompartment)>>;
        list_unpacked_events(device: DeviceId, comp: PackCompartment) -> StoreResult<Vec<SpineEvent>>;
        list_packfiles() -> StoreResult<Vec<SealedPackfile>>;
        latest_checkpoint() -> StoreResult<Option<SpineCheckpoint>>;
        list_checkpoints() -> StoreResult<Vec<SpineCheckpoint>>;
        list_memories() -> StoreResult<Vec<MaterializedMemory>>;
        search_memories_fts(query: &str, limit: usize) -> StoreResult<Vec<MaterializedMemory>>;
        list_threads() -> StoreResult<Vec<MaterializedThread>>;
        list_messages(thread: Option<&str>) -> StoreResult<Vec<MaterializedMessage>>;
        search_messages_fts(query: &str, limit: usize) -> StoreResult<Vec<MaterializedMessage>>;
        list_runs() -> StoreResult<Vec<MaterializedRun>>;
        list_markdown_docs() -> StoreResult<Vec<(String,String)>>;
        get_private_blob(key: &str) -> StoreResult<Option<String>>;
        has_v1_import_digest(digest: &ArtifactId) -> StoreResult<bool>;
    }
}
impl AtomicLocalAppendStore for LostAckStore {
    fn commit_local_append(
        &mut self,
        append: &PreparedLocalAppend,
    ) -> Result<LocalAppendCommit, LocalAppendError> {
        self.commits += 1;
        self.inner.commit_local_append(append)?;
        Err(LocalAppendError::RecoveryRequired)
    }
}

#[test]
fn unknown_result_cannot_be_bypassed_by_same_instance_deduplication() -> TestResult {
    let (db, original, before) = fixture()?;
    let agent = original.agent_id();
    let device = original.local_device().clone();
    let ring = original.epoch_ring().clone();
    drop(original);
    let inner = RusqliteWalStore::open(&db.0.join("spine.sqlite"))?;
    let mut spine = SpineEngine::new(
        agent,
        device.clone(),
        ring.clone(),
        HlcTimestamp::from_parts(100, 0, 1),
        LostAckStore { inner, commits: 0 },
    )?;
    let after = candidate(&before);
    let source = batch(1, Disposition::Applied);
    assert!(matches!(
        journal::commit_with_source(&mut spine, &before, &after, &source, &context()),
        Err(LocalAppendError::RecoveryRequired)
    ));
    assert!(
        matches!(
            journal::commit_with_source(&mut spine, &before, &after, &source, &context()),
            Err(LocalAppendError::RecoveryRequired)
        ),
        "must reopen, not treat possibly uncommitted same-instance reads as AlreadyApplied"
    );
    assert_eq!(spine.store().commits, 1);
    assert_eq!(spine.store().list_all_events()?.len(), 2);
    drop(spine);
    let mut reopened = SpineEngine::new(
        agent,
        device,
        ring,
        HlcTimestamp::from_parts(100, 0, 1),
        RusqliteWalStore::open(&db.0.join("spine.sqlite"))?,
    )?;
    assert!(matches!(
        journal::commit_with_source(&mut reopened, &before, &after, &source, &context())?,
        SourceCommit::AlreadyApplied(_)
    ));
    assert_eq!(journal::replay(&mut reopened)?, Some(after));
    assert_eq!(reopened.store().list_all_events()?.len(), 2);
    Ok(())
}
