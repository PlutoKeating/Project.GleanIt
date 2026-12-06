#![forbid(unsafe_code)]
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::todo)]

//! Additive-capability regression: downstream stores that implement the pre-vault
//! `MaterializedStore` contract must not implement atomic private-blob operations.

use std::collections::BTreeMap;

use quetzalcoatl_crypto::{PackCompartment, SealedPackfile};
use quetzalcoatl_spine::{
    AtomicLocalAppendStore, AtomicPrivateBlobStore, MaterializedMemory, MaterializedMessage,
    MaterializedRun, MaterializedStore, MaterializedThread, RusqliteWalStore, SpineCheckpoint,
    SpineEvent, SpineEventHead,
};
use quetzalcoatl_types::{ArtifactId, DeviceId, HlcTimestamp, Result};

#[derive(Default)]
struct LegacyOnlyStore {
    private_blobs: BTreeMap<String, String>,
}

impl MaterializedStore for LegacyOnlyStore {
    fn register_device_pubkey(&mut self, _: DeviceId, _: &[u8; 32]) -> Result<()> {
        Ok(())
    }

    fn get_device_pubkey(&self, _: DeviceId) -> Result<Option<[u8; 32]>> {
        Ok(None)
    }

    fn list_device_pubkeys(&self) -> Result<Vec<(DeviceId, [u8; 32])>> {
        Ok(Vec::new())
    }

    fn append_spine_event(&mut self, _: &SpineEvent, _: PackCompartment) -> Result<()> {
        Ok(())
    }

    fn device_chain_head(&self, _: DeviceId) -> Result<Option<(u64, ArtifactId)>> {
        Ok(None)
    }

    fn list_device_events(&self, _: DeviceId) -> Result<Vec<SpineEvent>> {
        Ok(Vec::new())
    }

    fn list_all_events(&self) -> Result<Vec<(SpineEvent, PackCompartment)>> {
        Ok(Vec::new())
    }

    fn spine_event_count_and_heads(&self, _: usize) -> Result<(u64, Vec<SpineEventHead>)> {
        Ok((0, Vec::new()))
    }

    fn list_all_unpacked_events(&self) -> Result<Vec<(SpineEvent, PackCompartment)>> {
        Ok(Vec::new())
    }

    fn list_unpacked_events(&self, _: DeviceId, _: PackCompartment) -> Result<Vec<SpineEvent>> {
        Ok(Vec::new())
    }

    fn mark_events_packed(
        &mut self,
        _: DeviceId,
        _: PackCompartment,
        _: u64,
        _: u64,
        _: ArtifactId,
    ) -> Result<()> {
        Ok(())
    }

    fn commit_verified_event_batch(
        &mut self,
        _: &[(DeviceId, [u8; 32])],
        _: &[(SpineEvent, PackCompartment, Option<ArtifactId>)],
        _: &[SealedPackfile],
    ) -> Result<()> {
        Ok(())
    }

    fn put_packfile(&mut self, _: &SealedPackfile) -> Result<()> {
        Ok(())
    }

    fn list_packfiles(&self) -> Result<Vec<SealedPackfile>> {
        Ok(Vec::new())
    }

    fn put_checkpoint(&mut self, _: &SpineCheckpoint) -> Result<()> {
        Ok(())
    }

    fn latest_checkpoint(&self) -> Result<Option<SpineCheckpoint>> {
        Ok(None)
    }

    fn list_checkpoints(&self) -> Result<Vec<SpineCheckpoint>> {
        Ok(Vec::new())
    }

    fn upsert_memory(&mut self, _: &MaterializedMemory) -> Result<()> {
        Ok(())
    }

    fn delete_memory(&mut self, _: &str) -> Result<()> {
        Ok(())
    }

    fn list_memories(&self) -> Result<Vec<MaterializedMemory>> {
        Ok(Vec::new())
    }

    fn search_memories_fts(&self, _: &str, _: usize) -> Result<Vec<MaterializedMemory>> {
        Ok(Vec::new())
    }

    fn upsert_thread(&mut self, _: &MaterializedThread) -> Result<()> {
        Ok(())
    }

    fn list_threads(&self) -> Result<Vec<MaterializedThread>> {
        Ok(Vec::new())
    }

    fn upsert_message(&mut self, _: &MaterializedMessage) -> Result<()> {
        Ok(())
    }

    fn list_messages(&self, _: Option<&str>) -> Result<Vec<MaterializedMessage>> {
        Ok(Vec::new())
    }

    fn search_messages_fts(&self, _: &str, _: usize) -> Result<Vec<MaterializedMessage>> {
        Ok(Vec::new())
    }

    fn upsert_run(&mut self, _: &MaterializedRun) -> Result<()> {
        Ok(())
    }

    fn list_runs(&self) -> Result<Vec<MaterializedRun>> {
        Ok(Vec::new())
    }

    fn upsert_markdown_doc(&mut self, _: &str, _: &str, _: HlcTimestamp) -> Result<()> {
        Ok(())
    }

    fn list_markdown_docs(&self) -> Result<Vec<(String, String)>> {
        Ok(Vec::new())
    }

    fn put_private_blob(&mut self, blob_key: &str, payload_json: &str) -> Result<()> {
        self.private_blobs
            .insert(String::from(blob_key), String::from(payload_json));
        Ok(())
    }

    fn get_private_blob(&self, blob_key: &str) -> Result<Option<String>> {
        Ok(self.private_blobs.get(blob_key).cloned())
    }

    fn delete_private_blob(&mut self, blob_key: &str) -> Result<()> {
        self.private_blobs.remove(blob_key);
        Ok(())
    }

    fn has_v1_import_digest(&self, _: &ArtifactId) -> Result<bool> {
        Ok(false)
    }

    fn record_v1_import_digest(&mut self, _: &ArtifactId, _: &str, _: &str) -> Result<()> {
        Ok(())
    }
}

#[test]
fn pre_atomic_materialized_store_implementation_remains_source_compatible() -> Result<()> {
    let mut store = LegacyOnlyStore::default();
    store.put_private_blob("legacy/private", "value")?;
    assert_eq!(
        store.get_private_blob("legacy/private")?,
        Some(String::from("value"))
    );
    store.delete_private_blob("legacy/private")?;
    assert_eq!(store.get_private_blob("legacy/private")?, None);
    Ok(())
}

#[test]
fn rusqlite_store_exposes_atomic_private_blob_capability_additively() {
    fn require_atomic<T: AtomicPrivateBlobStore>() {}
    require_atomic::<RusqliteWalStore>();
    fn require_local_atomic<T: AtomicLocalAppendStore>() {}
    require_local_atomic::<RusqliteWalStore>();
}
