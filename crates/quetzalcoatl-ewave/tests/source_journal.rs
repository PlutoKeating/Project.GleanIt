#![forbid(unsafe_code)]
use quetzalcoatl_crypto::{AccountRootKey, DeviceIdentity, EpochKeyRing, PackCompartment};
use quetzalcoatl_ewave::journal;
use quetzalcoatl_ewave::journal::source::{
    Disposition, IdDomain, SourceBatch, SourceEntryRef, SourceReceipt, opaque_id,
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
static SOURCE_MEMORY: std::sync::LazyLock<String> =
    std::sync::LazyLock::new(|| opaque_id(IdDomain::Entry, &["source-memory"]));
static SOURCE_EPISODE: std::sync::LazyLock<String> =
    std::sync::LazyLock::new(|| opaque_id(IdDomain::Entry, &["source-episode"]));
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
                    SourceEntryRef::from_parts(SeaLayer::Memory, &["source-memory"]),
                    SourceEntryRef::from_parts(SeaLayer::Episode, &["source-episode"]),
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
        .push(memory(SOURCE_MEMORY.as_str(), "SYNTHETIC-SOURCE-CANARY"));
    after.episodes.push(Episode {
        id: SOURCE_EPISODE.to_string(),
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
    let key_name = journal::entry_key_blob_name(SeaLayer::Memory, SOURCE_MEMORY.as_str());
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
        journal::entry_history(&mut spine, SeaLayer::Memory, SOURCE_MEMORY.as_str())?.len(),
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
    let name = journal::entry_key_blob_name(SeaLayer::Memory, SOURCE_MEMORY.as_str());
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
        (SeaLayer::Memory, SOURCE_MEMORY.as_str()),
        (SeaLayer::Episode, SOURCE_EPISODE.as_str()),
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
        assert!(
            journal::entry_history(target, SeaLayer::Memory, SOURCE_MEMORY.as_str())?.is_empty()
        );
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
    resurrection.memories[0].id = opaque_id(IdDomain::Entry, &["different-memory-id"]);
    resurrection.episodes[0].id = opaque_id(IdDomain::Entry, &["different-episode-id"]);
    let mut source = batch(2, Disposition::Applied);
    source.receipts[0].entries[0] =
        SourceEntryRef::from_parts(SeaLayer::Memory, &["different-memory-id"]);
    source.receipts[0].entries[1] =
        SourceEntryRef::from_parts(SeaLayer::Episode, &["different-episode-id"]);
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
        .replace("entry:", r"\u0065ntry:");
    target.append_event(PackCompartment::Core, &payload, 200)?;
    for (layer, id) in [
        (SeaLayer::Memory, SOURCE_MEMORY.as_str()),
        (SeaLayer::Episode, SOURCE_EPISODE.as_str()),
    ] {
        let name = journal::entry_key_blob_name(layer, id);
        target
            .store_mut()
            .put_private_blob(&name, &spine.store().get_private_blob(&name)?.ok_or("key")?)?;
    }
    assert_eq!(journal::replay(&mut target)?, Some(after));
    assert_eq!(
        journal::entry_history(&mut target, SeaLayer::Memory, SOURCE_MEMORY.as_str())?.len(),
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

fn assert_integrity<T>(result: StoreResult<T>) {
    assert!(
        matches!(
            result,
            Err(quetzalcoatl_types::QuetzalcoatlError::IntegrityViolation { .. })
        ),
        "expected semantic integrity rejection"
    );
}

fn signed_change(
    spine: &mut SpineEngine<RusqliteWalStore>,
    change: &journal::SeaChangeEvent,
) -> TestResult {
    let event = spine.append_event(PackCompartment::Core, &serde_json::to_string(change)?, 500)?;
    event.verify(spine.local_device().ed25519_public_key())?;
    Ok(())
}

fn body_id_attack(layer: SeaLayer, deleted: bool) -> TestResult {
    use quetzalcoatl_crypto::{EntryKey, open_entry, seal_entry};
    let (_db, mut spine, empty) = fixture()?;
    let mut independent = candidate(&empty);
    independent.memories[0].id = "independent-memory".into();
    independent.episodes[0].id = "independent-episode".into();
    journal::commit(
        &mut spine,
        Some(&empty),
        &independent,
        "owner",
        1,
        "independent",
        110,
    )?;
    if deleted {
        journal::commit(
            &mut spine,
            Some(&independent),
            &empty,
            "owner",
            1,
            "erase",
            120,
        )?;
    }
    let (outer, body) = if layer == SeaLayer::Memory {
        let mut forged = independent.memories[0].clone();
        forged.content = "BODY-ID-ATTACK".into();
        (SOURCE_MEMORY.as_str(), serde_json::to_vec(&forged)?)
    } else {
        let mut forged = independent.episodes[0].clone();
        forged.channel = "BODY-ID-ATTACK".into();
        (SOURCE_EPISODE.as_str(), serde_json::to_vec(&forged)?)
    };
    let key = EntryKey::generate();
    let sealed = seal_entry(&key, outer, &body)?;
    assert_eq!(open_entry(&key, outer, &sealed)?, body); // real AEAD with correct outer AAD
    spine
        .store_mut()
        .put_private_blob(&journal::entry_key_blob_name(layer, outer), &key.to_hex())?;
    let mut source = batch(1, Disposition::Applied);
    source.receipts[0]
        .entries
        .retain(|entry| entry.layer == layer);
    let change = journal::SeaChangeEvent {
        kind: journal::SEA_CHANGE_KIND.into(),
        schema_version: empty.schema_version,
        actor: "system".into(),
        epoch: 1,
        at_ms: 500,
        summary: "synthetic mismatch".into(),
        deltas: vec![
            journal::SeaDelta::EntryPut {
                layer,
                id: outer.into(),
                sealed,
            },
            journal::SeaDelta::SourceBatch { batch: source },
        ],
    };
    signed_change(&mut spine, &change)?;
    assert_integrity(journal::replay(&mut spine));
    assert_integrity(journal::entry_history(&mut spine, layer, outer));
    Ok(())
}
#[test]
fn fix1_memory_body_cannot_overwrite_independent_id() -> TestResult {
    body_id_attack(SeaLayer::Memory, false)
}
#[test]
fn fix1_memory_body_cannot_revive_deleted_id() -> TestResult {
    body_id_attack(SeaLayer::Memory, true)
}
#[test]
fn fix1_episode_body_cannot_overwrite_independent_id() -> TestResult {
    body_id_attack(SeaLayer::Episode, false)
}
#[test]
fn fix1_episode_body_cannot_revive_deleted_id() -> TestResult {
    body_id_attack(SeaLayer::Episode, true)
}

#[test]
fn fix1_duplicate_signed_batch_with_changed_body_is_rejected_by_all_readers() -> TestResult {
    use quetzalcoatl_crypto::{EntryKey, open_entry, seal_entry};
    for deleted in [false, true] {
        let (_db, mut spine, before) = fixture()?;
        let after = candidate(&before);
        committed(journal::commit_with_source(
            &mut spine,
            &before,
            &after,
            &batch(1, Disposition::Applied),
            &context(),
        )?)?;
        let event = spine.store().list_all_events()?.pop().ok_or("event")?.0;
        let mut change: journal::SeaChangeEvent = serde_json::from_str(&event.payload_utf8)?;
        let key = EntryKey::from_hex(
            &spine
                .store()
                .get_private_blob(&journal::entry_key_blob_name(
                    SeaLayer::Memory,
                    SOURCE_MEMORY.as_str(),
                ))?
                .ok_or("key")?,
        )?;
        let mut altered = after.memories[0].clone();
        altered.content = "different signed effect".into();
        let bytes = serde_json::to_vec(&altered)?;
        for delta in &mut change.deltas {
            if let journal::SeaDelta::EntryPut {
                layer: SeaLayer::Memory,
                id,
                sealed,
            } = delta
            {
                *sealed = seal_entry(&key, id, &bytes)?;
                assert_eq!(open_entry(&key, id, sealed)?, bytes);
            }
        }
        if deleted {
            committed(journal::commit_with_source(
                &mut spine,
                &after,
                &before,
                &batch(2, Disposition::SourceDeleted),
                &context(),
            )?)?;
        }
        signed_change(&mut spine, &change)?;
        assert_integrity(journal::replay_sources(&spine));
        assert_integrity(journal::erased_entries(&spine));
        assert_integrity(journal::replay(&mut spine));
        assert_integrity(journal::entry_history(
            &mut spine,
            SeaLayer::Memory,
            SOURCE_MEMORY.as_str(),
        ));
    }
    Ok(())
}

#[test]
fn fix1_exact_sealed_effect_is_applied_once_despite_json_encoding_changes() -> TestResult {
    let (_db, mut spine, before) = fixture()?;
    let after = candidate(&before);
    committed(journal::commit_with_source(
        &mut spine,
        &before,
        &after,
        &batch(1, Disposition::Applied),
        &context(),
    )?)?;
    let event = spine.store().list_all_events()?.pop().ok_or("event")?.0;
    let value: serde_json::Value = serde_json::from_str(&event.payload_utf8)?;
    let mut value = value;
    value["deltas"].as_array_mut().ok_or("deltas")?.reverse();
    for delta in value["deltas"].as_array_mut().ok_or("deltas")? {
        if delta["op"] == "entry_put" {
            for field in ["nonce_hex", "ciphertext_hex"] {
                delta["sealed"][field] = delta["sealed"][field]
                    .as_str()
                    .ok_or("hex")?
                    .to_uppercase()
                    .into();
            }
        }
    }
    value["schema_version"] = "audit metadata cannot change conscience schema".into();
    let equivalent = serde_json::to_string_pretty(&value)?
        .replace('\n', " ")
        .replace("sea.change", r"sea.\u0063hange");
    spine
        .append_event(PackCompartment::Core, &equivalent, 500)?
        .verify(spine.local_device().ed25519_public_key())?;
    for delta in value["deltas"].as_array_mut().ok_or("deltas")? {
        if delta["op"] == "source_batch" {
            delta["batch"]["batch_id"] =
                opaque_id(IdDomain::Batch, &["different envelope, same event"]).into();
        }
    }
    spine
        .append_event(PackCompartment::Core, &serde_json::to_string(&value)?, 600)?
        .verify(spine.local_device().ed25519_public_key())?;
    assert_eq!(journal::replay(&mut spine)?, Some(after));
    assert_eq!(
        journal::entry_history(&mut spine, SeaLayer::Memory, SOURCE_MEMORY.as_str())?.len(),
        1
    );
    assert_eq!(
        journal::entry_history(&mut spine, SeaLayer::Episode, SOURCE_EPISODE.as_str())?.len(),
        1
    );
    Ok(())
}

#[test]
fn fix1_raw_source_entry_metadata_is_rejected_without_debug_leak() -> TestResult {
    for canary in ["rawsub-CANARY", "short-token-CANARY", "entry-key-CANARY"] {
        let mut value = serde_json::to_value(batch(1, Disposition::Applied))?;
        value["receipts"][0]["entries"][0]["id"] = canary.into();
        let parsed = serde_json::from_value::<SourceBatch>(value);
        assert!(
            parsed.is_err(),
            "source entry ID must reject raw metadata at deserialization"
        );
        assert!(!format!("{parsed:?}").contains(canary));
        let (_db, mut spine, before) = fixture()?;
        let reference = SourceEntryRef::from_parts(SeaLayer::Memory, &[canary]);
        let mut source = batch(1, Disposition::Applied);
        source.receipts[0].entries = vec![reference.clone()];
        let mut after = before.clone();
        after
            .memories
            .push(memory(reference.id(), "synthetic body"));
        committed(journal::commit_with_source(
            &mut spine,
            &before,
            &after,
            &source,
            &context(),
        )?)?;
        let event = spine.store().list_all_events()?.pop().ok_or("event")?.0;
        let change: journal::SeaChangeEvent = serde_json::from_str(&event.payload_utf8)?;
        let key_hex = spine
            .store()
            .get_private_blob(&journal::entry_key_blob_name(
                SeaLayer::Memory,
                reference.id(),
            ))?
            .ok_or("key")?;
        for output in [
            event.payload_utf8,
            format!("{source:?}"),
            format!("{change:?}"),
            format!("{reference:?}"),
        ] {
            assert!(!output.contains(canary));
            assert!(!output.contains(&key_hex));
        }
    }
    Ok(())
}

#[test]
fn fix1_effect_decisions_survive_cache_loss_archive_and_remote_pack_import() -> TestResult {
    for conflict in [false, true] {
        let (db, mut spine, before) = fixture()?;
        let after = candidate(&before);
        let source = batch(1, Disposition::Applied);
        let receipt = committed(journal::commit_with_source(
            &mut spine,
            &before,
            &after,
            &source,
            &context(),
        )?)?;
        let mut original: journal::SeaChangeEvent = serde_json::from_str(
            &spine
                .store()
                .list_all_events()?
                .pop()
                .ok_or("event")?
                .0
                .payload_utf8,
        )?;
        if conflict {
            use quetzalcoatl_crypto::{EntryKey, seal_entry};
            let id = SOURCE_EPISODE.as_str();
            let key = EntryKey::from_hex(
                &spine
                    .store()
                    .get_private_blob(&journal::entry_key_blob_name(SeaLayer::Episode, id))?
                    .ok_or("key")?,
            )?;
            let mut body = after.episodes[0].clone();
            body.channel = "changed episode".into();
            for delta in &mut original.deltas {
                if let journal::SeaDelta::EntryPut {
                    layer: SeaLayer::Episode,
                    sealed,
                    ..
                } = delta
                {
                    *sealed = seal_entry(&key, id, &serde_json::to_vec(&body)?)?;
                }
            }
        }
        signed_change(&mut spine, &original)?;
        let (cache, cursor) = source.cache_keys(spine.local_device().device_id());
        spine.store_mut().delete_private_blob(&cache)?;
        spine.store_mut().delete_private_blob(&cursor)?;
        let mut expected = after.clone();
        if !conflict {
            expected.memories[0].content = "new revision remains effective".into();
            committed(journal::commit_with_source(
                &mut spine,
                &after,
                &expected,
                &batch(2, Disposition::Applied),
                &context(),
            )?)?;
        }
        let archive = db.0.join("fix1.zip");
        spine.export_zip(&archive, ZipExportOptions::default())?;
        let mut restored = peer(&spine, &db.0.join("fix1-archive.sqlite"))?;
        restored.import_zip(&archive, 1000)?;
        let mut remote = peer(&spine, &db.0.join("fix1-remote.sqlite"))?;
        let packs = spine.seal_checkpoint(None, 600)?;
        for pack in packs {
            remote.ingest_remote_packfile(
                &pack,
                spine.epoch_ring().current_epoch_key().ok_or("epoch")?,
                spine.local_device().ed25519_public_key(),
                1000,
            )?;
        }
        for target in [&mut restored, &mut remote] {
            // Conflict must be recognized even before keys are available.
            if conflict {
                assert_integrity(journal::replay_sources(target));
                assert_integrity(journal::erased_entries(target));
                assert_integrity(journal::replay(target));
                assert_integrity(journal::entry_history(
                    target,
                    SeaLayer::Episode,
                    SOURCE_EPISODE.as_str(),
                ));
            } else {
                assert_eq!(
                    journal::replay_sources(target)?.receipt(&source.namespace, &source.batch_id),
                    Some(&receipt)
                );
                for (layer, id) in [
                    (SeaLayer::Memory, SOURCE_MEMORY.as_str()),
                    (SeaLayer::Episode, SOURCE_EPISODE.as_str()),
                ] {
                    let name = journal::entry_key_blob_name(layer, id);
                    target.store_mut().put_private_blob(
                        &name,
                        &spine.store().get_private_blob(&name)?.ok_or("key")?,
                    )?;
                }
                assert_eq!(journal::replay(target)?, Some(expected.clone()));
                assert_eq!(
                    journal::entry_history(target, SeaLayer::Memory, SOURCE_MEMORY.as_str())?.len(),
                    2
                );
                assert_eq!(
                    journal::entry_history(target, SeaLayer::Episode, SOURCE_EPISODE.as_str())?
                        .len(),
                    1
                );
            }
        }
    }
    Ok(())
}

#[test]
fn fix1_local_commit_rejects_ambiguous_effects_before_writing() -> TestResult {
    for invalid in ["overlap", "duplicate", "schema"] {
        let (_db, mut spine, before) = fixture()?;
        let mut after = candidate(&before);
        let mut source = batch(1, Disposition::Applied);
        if invalid == "overlap" {
            source
                .receipts
                .push(batch(2, Disposition::Applied).receipts.remove(0));
        } else if invalid == "duplicate" {
            after.memories.push(after.memories[0].clone());
        } else {
            after.schema_version = "unrelated schema change".into();
        }
        assert!(
            journal::commit_with_source(&mut spine, &before, &after, &source, &context()).is_err()
        );
        assert_eq!(spine.store().list_all_events()?.len(), 1);
        assert!(
            spine
                .store()
                .get_private_blob(&journal::entry_key_blob_name(
                    SeaLayer::Memory,
                    SOURCE_MEMORY.as_str()
                ))?
                .is_none()
        );
    }
    Ok(())
}

#[test]
fn fix1_mixed_batch_applies_new_effects_without_reapplying_old_receipt() -> TestResult {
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
    let new_entry = SourceEntryRef::from_parts(SeaLayer::Memory, &["second source memory"]);
    let mut next = batch(2, Disposition::Applied);
    next.receipts[0].aggregate_key = opaque_id(IdDomain::Aggregate, &["second aggregate"]);
    next.receipts[0].source_object = opaque_id(IdDomain::Object, &["second object"]);
    next.receipts[0].entries = vec![new_entry.clone()];
    next.receipts.insert(0, first.receipts[0].clone());
    let mut candidate = after.clone();
    candidate
        .memories
        .push(memory(new_entry.id(), "new effect"));
    committed(journal::commit_with_source(
        &mut spine,
        &after,
        &candidate,
        &next,
        &context(),
    )?)?;
    assert_eq!(journal::replay(&mut spine)?, Some(candidate));
    assert_eq!(
        journal::entry_history(&mut spine, SeaLayer::Memory, SOURCE_MEMORY.as_str())?.len(),
        1
    );
    assert_eq!(
        journal::entry_history(&mut spine, SeaLayer::Memory, new_entry.id())?.len(),
        1
    );
    Ok(())
}

struct MixedBatch {
    db: Db,
    spine: SpineEngine<RusqliteWalStore>,
    expected: Conscience,
    batch: SourceBatch,
    receipt: CommittedAppend,
    change: journal::SeaChangeEvent,
    entries: Vec<SourceEntryRef>,
}

fn mixed_batch_fixture() -> Result<MixedBatch, Box<dyn Error>> {
    use quetzalcoatl_crypto::{EntryKey, open_entry};
    let (db, mut spine, before) = fixture()?;
    let after = candidate(&before);
    let first = batch(1, Disposition::Applied);
    committed(journal::commit_with_source(
        &mut spine,
        &before,
        &after,
        &first,
        &context(),
    )?)?;
    let new_memory = SourceEntryRef::from_parts(SeaLayer::Memory, &["mixed B memory"]);
    let new_episode = SourceEntryRef::from_parts(SeaLayer::Episode, &["mixed B episode"]);
    let mut next = batch(2, Disposition::Applied);
    next.receipts[0].aggregate_key = opaque_id(IdDomain::Aggregate, &["mixed B aggregate"]);
    next.receipts[0].source_object = opaque_id(IdDomain::Object, &["mixed B object"]);
    next.receipts[0].entries = vec![new_memory.clone(), new_episode.clone()];
    next.receipts.insert(0, first.receipts[0].clone());
    let mut expected = after.clone();
    expected
        .memories
        .push(memory(new_memory.id(), "mixed B body"));
    let mut episode = after.episodes[0].clone();
    episode.id = new_episode.id().into();
    episode.channel = "mixed B".into();
    expected.episodes.push(episode);
    let receipt = committed(journal::commit_with_source(
        &mut spine,
        &after,
        &expected,
        &next,
        &context(),
    )?)?;
    let event = spine.store().list_all_events()?.pop().ok_or("B2 event")?.0;
    event.verify(spine.local_device().ed25519_public_key())?;
    assert!(!event.payload_utf8.contains('\n'));
    let change: journal::SeaChangeEvent = serde_json::from_str(&event.payload_utf8)?;
    let mut puts = 0;
    for delta in &change.deltas {
        if let journal::SeaDelta::EntryPut { layer, id, sealed } = delta {
            assert!(
                id == new_memory.id() || id == new_episode.id(),
                "B2 must omit EA"
            );
            let key = EntryKey::from_hex(
                &spine
                    .store()
                    .get_private_blob(&journal::entry_key_blob_name(*layer, id))?
                    .ok_or("key")?,
            )?;
            let body: serde_json::Value = serde_json::from_slice(&open_entry(&key, id, sealed)?)?;
            assert_eq!(body["id"].as_str(), Some(id.as_str()));
            puts += 1;
        }
    }
    assert_eq!(puts, 2);
    let mut entries = first.receipts[0].entries.clone();
    entries.extend([new_memory, new_episode]);
    Ok(MixedBatch {
        db,
        spine,
        expected,
        batch: next,
        receipt,
        change,
        entries,
    })
}

fn assert_mixed_result(
    spine: &mut SpineEngine<RusqliteWalStore>,
    batch: &SourceBatch,
    receipt: &CommittedAppend,
    device: DeviceId,
    expected: &Conscience,
    entries: &[SourceEntryRef],
) -> TestResult {
    let sources = journal::replay_sources(spine)?;
    assert_eq!(
        sources.receipt(&batch.namespace, &batch.batch_id),
        Some(receipt)
    );
    assert_eq!(
        sources.cursor(&batch.namespace, &batch.cursor_lane, device),
        2
    );
    assert_eq!(journal::replay(spine)?.as_ref(), Some(expected));
    assert!(journal::erased_entries(spine)?.is_empty());
    for entry in entries {
        assert_eq!(
            journal::entry_history(spine, entry.layer, entry.id())?.len(),
            1
        );
    }
    Ok(())
}

#[test]
fn fix2_exact_mixed_batch_duplicate_uses_its_carried_effects() -> TestResult {
    let mut case = mixed_batch_fixture()?;
    let device = case.spine.local_device().device_id();
    assert_mixed_result(
        &mut case.spine,
        &case.batch,
        &case.receipt,
        device,
        &case.expected,
        &case.entries,
    )?;
    signed_change(&mut case.spine, &case.change)?;
    assert_eq!(
        case.spine.store().list_all_events()?.len(),
        4,
        "duplicate signature remains in read-only audit"
    );
    assert_mixed_result(
        &mut case.spine,
        &case.batch,
        &case.receipt,
        device,
        &case.expected,
        &case.entries,
    )?;
    assert!(case.db.0.exists());
    Ok(())
}

fn clear_mixed_cache(case: &mut MixedBatch) -> TestResult {
    let (cache, cursor) = case.batch.cache_keys(case.spine.local_device().device_id());
    for name in [cache, cursor] {
        case.spine.store_mut().delete_private_blob(&name)?;
        assert!(case.spine.store().get_private_blob(&name)?.is_none());
    }
    Ok(())
}

fn mixed_replicas(
    case: &mut MixedBatch,
) -> Result<Vec<SpineEngine<RusqliteWalStore>>, Box<dyn Error>> {
    let archive = case.db.0.join("fix2.zip");
    case.spine
        .export_zip(&archive, ZipExportOptions::default())?;
    let mut restored = peer(&case.spine, &case.db.0.join("fix2-archive.sqlite"))?;
    let count = case.spine.store().list_all_events()?.len();
    assert_eq!(restored.import_zip(&archive, 1000)?, count);
    let mut remote = peer(&case.spine, &case.db.0.join("fix2-remote.sqlite"))?;
    let packs = case.spine.seal_checkpoint(None, 700)?;
    assert!(!packs.is_empty());
    for pack in packs {
        remote.ingest_remote_packfile(
            &pack,
            case.spine.epoch_ring().current_epoch_key().ok_or("epoch")?,
            case.spine.local_device().ed25519_public_key(),
            1000,
        )?;
    }
    assert_eq!(remote.store().list_all_events()?.len(), count);
    Ok(vec![restored, remote])
}

#[test]
fn fix2_mixed_exact_and_encoding_equivalent_repeats_rebuild_after_cache_loss_and_import()
-> TestResult {
    let mut case = mixed_batch_fixture()?;
    let device = case.spine.local_device().device_id();
    signed_change(&mut case.spine, &case.change)?;
    let mut encoded = serde_json::to_value(&case.change)?;
    let deltas = encoded["deltas"].as_array_mut().ok_or("deltas")?;
    deltas.reverse();
    for delta in deltas {
        if delta["op"] == "entry_put" {
            for field in ["nonce_hex", "ciphertext_hex"] {
                delta["sealed"][field] = delta["sealed"][field]
                    .as_str()
                    .ok_or("hex")?
                    .to_uppercase()
                    .into();
            }
        }
    }
    let payload = serde_json::to_string_pretty(&encoded)?
        .replace('\n', " ")
        .replace("sea.change", r"sea.\u0063hange");
    case.spine
        .append_event(PackCompartment::Core, &payload, 600)?
        .verify(case.spine.local_device().ed25519_public_key())?;
    let audit = case.spine.store().list_all_events()?;
    assert_eq!(audit.len(), 5);
    assert!(audit[3].0.header.hlc > audit[2].0.header.hlc);
    assert!(audit[4].0.header.hlc > audit[3].0.header.hlc);
    clear_mixed_cache(&mut case)?;
    assert_mixed_result(
        &mut case.spine,
        &case.batch,
        &case.receipt,
        device,
        &case.expected,
        &case.entries,
    )?;
    for mut target in mixed_replicas(&mut case)? {
        assert_eq!(
            journal::replay_sources(&target)?.receipt(&case.batch.namespace, &case.batch.batch_id),
            Some(&case.receipt)
        );
        for entry in &case.entries {
            let key_name = journal::entry_key_blob_name(entry.layer, entry.id());
            assert!(target.store().get_private_blob(&key_name)?.is_none());
            target.store_mut().put_private_blob(
                &key_name,
                &case
                    .spine
                    .store()
                    .get_private_blob(&key_name)?
                    .ok_or("key")?,
            )?;
        }
        assert_mixed_result(
            &mut target,
            &case.batch,
            &case.receipt,
            device,
            &case.expected,
            &case.entries,
        )?;
    }
    Ok(())
}

fn change_sealed_effect(
    spine: &SpineEngine<RusqliteWalStore>,
    delta: &mut journal::SeaDelta,
) -> TestResult {
    use quetzalcoatl_crypto::{EntryKey, open_entry, seal_entry};
    let journal::SeaDelta::EntryPut { layer, id, sealed } = delta else {
        return Err("expected put".into());
    };
    let key = EntryKey::from_hex(
        &spine
            .store()
            .get_private_blob(&journal::entry_key_blob_name(*layer, id))?
            .ok_or("key")?,
    )?;
    let mut body: serde_json::Value = serde_json::from_slice(&open_entry(&key, id, sealed)?)?;
    body[if *layer == SeaLayer::Memory {
        "content"
    } else {
        "channel"
    }] = "FIX2-CHANGED-EFFECT".into();
    let bytes = serde_json::to_vec(&body)?;
    *sealed = seal_entry(&key, id, &bytes)?;
    assert_eq!(open_entry(&key, id, sealed)?, bytes);
    assert_eq!(body["id"].as_str(), Some(id.as_str()));
    Ok(())
}

fn reject_mixed_readers(spine: &mut SpineEngine<RusqliteWalStore>, entries: &[SourceEntryRef]) {
    assert_integrity(journal::replay_sources(spine));
    assert_integrity(journal::erased_entries(spine));
    assert_integrity(journal::replay(spine));
    for entry in entries {
        assert_integrity(journal::entry_history(spine, entry.layer, entry.id()));
    }
}

#[test]
fn fix2_changed_or_omitted_mixed_effects_fail_closed_locally_and_after_import() -> TestResult {
    for attack in [
        "change-memory-B",
        "change-episode-B",
        "omit-all-B",
        "omit-memory-B",
        "add-changed-A",
        "add-original-A",
    ] {
        let mut case = mixed_batch_fixture()?;
        let mut forged = case.change.clone();
        match attack {
            "change-memory-B" | "change-episode-B" => {
                let layer = if attack == "change-memory-B" {
                    SeaLayer::Memory
                } else {
                    SeaLayer::Episode
                };
                let delta = forged
                    .deltas
                    .iter_mut()
                    .find(|d| matches!(d,journal::SeaDelta::EntryPut { layer:l,.. } if *l == layer))
                    .ok_or("B put")?;
                change_sealed_effect(&case.spine, delta)?;
            }
            "omit-all-B" => forged
                .deltas
                .retain(|d| !matches!(d, journal::SeaDelta::EntryPut { .. })),
            "omit-memory-B" => forged.deltas.retain(|d| {
                !matches!(
                    d,
                    journal::SeaDelta::EntryPut {
                        layer: SeaLayer::Memory,
                        ..
                    }
                )
            }),
            _ => {
                let first: journal::SeaChangeEvent =
                    serde_json::from_str(&case.spine.store().list_all_events()?[1].0.payload_utf8)?;
                let mut old_effect = first
                    .deltas
                    .into_iter()
                    .find(|d| {
                        matches!(
                            d,
                            journal::SeaDelta::EntryPut {
                                layer: SeaLayer::Memory,
                                ..
                            }
                        )
                    })
                    .ok_or("EA")?;
                if attack == "add-changed-A" {
                    change_sealed_effect(&case.spine, &mut old_effect)?;
                }
                forged.deltas.push(old_effect);
            }
        }
        signed_change(&mut case.spine, &forged)?;
        clear_mixed_cache(&mut case)?;
        reject_mixed_readers(&mut case.spine, &case.entries);
        for mut target in mixed_replicas(&mut case)? {
            // Envelope conflict is decidable without importing any entry keys.
            reject_mixed_readers(&mut target, &case.entries);
        }
    }
    Ok(())
}
