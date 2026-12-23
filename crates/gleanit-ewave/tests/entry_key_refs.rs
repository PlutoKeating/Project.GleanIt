#![forbid(unsafe_code)]

use std::{error::Error, fs, path::PathBuf};

use gleanit_crypto::{
    AccountRootKey, DeviceIdentity, EntryKey, EpochKeyRing, PackCompartment, seal_entry,
};
use gleanit_ewave::journal::source::{
    Disposition, IdDomain, SourceBatch, SourceEntryRef, SourceReceipt, opaque_id,
};
use gleanit_ewave::journal::{self, SEA_CHANGE_KIND, SeaChangeEvent, SeaDelta, SeaLayer};
use gleanit_spine::{MaterializedStore, RusqliteWalStore, SpineEngine};
use gleanit_types::{AgentId, DeviceId, HlcTimestamp};

type TestResult = Result<(), Box<dyn Error>>;
struct Db(PathBuf);
impl Drop for Db {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn fixture() -> Result<(Db, SpineEngine<RusqliteWalStore>), Box<dyn Error>> {
    let db = Db(std::env::temp_dir().join(format!("entry-key-refs-{}", AgentId::new_v4())));
    let agent = AgentId::new_v4();
    let root = AccountRootKey::from_bytes([1; 32]);
    let device = DeviceIdentity::from_seeds(DeviceId::new_v4(), [2; 32], [3; 32])?;
    let ring = EpochKeyRing::new_genesis(agent, &root, device.public_record())?;
    let store = RusqliteWalStore::open(&db.0.join("spine.sqlite"))?;
    let spine = SpineEngine::new(
        agent,
        device,
        ring,
        HlcTimestamp::from_parts(100, 0, 1),
        store,
    )?;
    Ok((db, spine))
}

fn put(layer: SeaLayer, id: &str) -> Result<SeaDelta, Box<dyn Error>> {
    // Deliberately never persist the body key: references must be decidable without it.
    Ok(SeaDelta::EntryPut {
        layer,
        id: id.into(),
        sealed: seal_entry(&EntryKey::generate(), id, br#"{"synthetic":"sealed body"}"#)?,
    })
}

fn append(spine: &mut SpineEngine<RusqliteWalStore>, deltas: Vec<SeaDelta>) -> TestResult {
    let change = SeaChangeEvent {
        core_from: None,
        kind: SEA_CHANGE_KIND.into(),
        schema_version: "ewave-conscience/v1".into(),
        actor: "system".into(),
        at_ms: 200,
        summary: "synthetic".into(),
        deltas,
    };
    spine.append_event(PackCompartment::Core, &serde_json::to_string(&change)?, 200)?;
    Ok(())
}

fn source_batch(revision: u64, disposition: Disposition) -> SourceBatch {
    let revision_id = revision.to_string();
    SourceBatch {
        version: 1,
        namespace: opaque_id(IdDomain::Namespace, &["synthetic"]),
        batch_id: opaque_id(IdDomain::Batch, &[&revision_id]),
        cursor_lane: opaque_id(IdDomain::Lane, &["synthetic"]),
        from: revision - 1,
        to: revision,
        receipts: vec![SourceReceipt {
            event_key: opaque_id(IdDomain::Event, &[&revision_id]),
            aggregate_key: opaque_id(IdDomain::Aggregate, &["synthetic"]),
            revision,
            digest: blake3::hash(revision_id.as_bytes()).to_hex().to_string(),
            source_object: opaque_id(IdDomain::Object, &["synthetic"]),
            entries: if disposition == Disposition::Applied {
                vec![SourceEntryRef::from_parts(SeaLayer::Memory, &["source"])]
            } else {
                vec![]
            },
            disposition,
        }],
    }
}

fn source_put() -> Result<Vec<SeaDelta>, Box<dyn Error>> {
    let entry = SourceEntryRef::from_parts(SeaLayer::Memory, &["source"]);
    Ok(vec![
        put(entry.layer, entry.id())?,
        SeaDelta::SourceBatch {
            batch: source_batch(1, Disposition::Applied),
        },
    ])
}

#[test]
fn references_are_sorted_unique_without_body_keys_or_private_blob_discovery() -> TestResult {
    let (_db, mut spine) = fixture()?;
    assert!(journal::entry_key_references(&spine)?.is_empty());
    append(
        &mut spine,
        vec![
            put(SeaLayer::Memory, "z")?,
            put(SeaLayer::Identity, "a")?,
            put(SeaLayer::Memory, "a")?,
        ],
    )?;
    append(&mut spine, vec![put(SeaLayer::Memory, "z")?])?;
    let expected = vec![
        (SeaLayer::Identity, "a".into()),
        (SeaLayer::Memory, "a".into()),
        (SeaLayer::Memory, "z".into()),
    ];
    assert_eq!(journal::entry_key_references(&spine)?, expected);
    for name in [
        "product/token",
        "account/session",
        "sea.entry-key/memory/unreferenced",
        "sea.entry-key/memory/z",
    ] {
        spine
            .store_mut()
            .put_private_blob(name, "not-an-entry-key")?;
    }
    assert_eq!(journal::entry_key_references(&spine)?, expected);
    Ok(())
}

#[test]
fn permanent_erase_excludes_earlier_and_late_puts() -> TestResult {
    let (_db, mut spine) = fixture()?;
    append(
        &mut spine,
        vec![
            put(SeaLayer::Memory, "erased")?,
            put(SeaLayer::Episode, "kept")?,
        ],
    )?;
    append(
        &mut spine,
        vec![SeaDelta::EntryRemove {
            layer: SeaLayer::Memory,
            id: "erased".into(),
        }],
    )?;
    append(&mut spine, vec![put(SeaLayer::Memory, "erased")?])?;
    assert_eq!(
        journal::entry_key_references(&spine)?,
        vec![(SeaLayer::Episode, "kept".into())]
    );
    Ok(())
}

#[test]
fn duplicate_source_batch_keeps_one_reference_and_delete_blocks_late_retry() -> TestResult {
    let (_db, mut spine) = fixture()?;
    let deltas = source_put()?;
    append(&mut spine, deltas.clone())?;
    append(&mut spine, deltas.clone())?;
    let entry = SourceEntryRef::from_parts(SeaLayer::Memory, &["source"]);
    assert_eq!(
        journal::entry_key_references(&spine)?,
        vec![(entry.layer, entry.id().into())]
    );
    // Source deletion alone extends permanent tombstones to owned entries.
    append(
        &mut spine,
        vec![SeaDelta::SourceBatch {
            batch: source_batch(2, Disposition::SourceDeleted),
        }],
    )?;
    append(&mut spine, deltas)?;
    assert!(journal::entry_key_references(&spine)?.is_empty());
    Ok(())
}

#[test]
fn invalid_source_effect_fails_instead_of_leaking_unrelated_reference() -> TestResult {
    let (_db, mut spine) = fixture()?;
    let mut deltas = source_put()?;
    deltas.push(put(SeaLayer::Memory, "unrelated")?);
    append(&mut spine, deltas)?;
    assert!(journal::entry_key_references(&spine).is_err());
    Ok(())
}

#[test]
fn conflicting_duplicate_source_effect_fails_closed() -> TestResult {
    let (_db, mut spine) = fixture()?;
    append(&mut spine, source_put()?)?;
    // Same receipt, newly sealed bytes: existing source rules reject this conflict.
    append(&mut spine, source_put()?)?;
    assert!(journal::entry_key_references(&spine).is_err());
    Ok(())
}

#[test]
fn malformed_journal_is_an_error_not_an_empty_reference_set() -> TestResult {
    for payload in [
        r#"{"kind":"sea.change","deltas":[]}"#,
        r#"{"kind":"sea.change","deltas":[{"op":"source_batch","batch":{"version":999}}]}"#,
    ] {
        let (_db, mut spine) = fixture()?;
        spine.append_event(PackCompartment::Core, payload, 200)?;
        assert!(journal::entry_key_references(&spine).is_err());
    }
    Ok(())
}
