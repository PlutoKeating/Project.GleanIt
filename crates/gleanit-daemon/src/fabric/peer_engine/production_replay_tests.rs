use crate as gleanit_daemon;
use crate::{DaemonConfig, GleanItDaemon, registry_lease::WitnessMode};
use gleanit_crypto::{DeviceIdentity, roster::Checkpoint};
use gleanit_crypto::{EntryKey, PackCompartment};
use gleanit_ewave::journal::{self, SeaChangeEvent, SeaDelta, SeaLayer};
use gleanit_spine::{MaterializedMemory, MaterializedStore};
use gleanit_types::{AgentId, DeviceId};
use std::{error::Error, fs, path::PathBuf};

// Shared HTTPS/Registry fixture; its OAuth helpers are used by integration tests.
#[allow(dead_code)]
#[path = "../../../tests/peer_onboarding/registry.rs"]
mod registry_fixture;

struct Home(PathBuf);
impl Drop for Home {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn actual_core_retries_memory_and_fts_erasure_after_key_was_already_deleted()
-> Result<(), Box<dyn Error>> {
    let home =
        Home(std::env::temp_dir().join(format!("peer-replay-retry-{}", uuid::Uuid::new_v4())));
    let mut config = DaemonConfig::new_with_witness_mode(home.0.clone(), WitnessMode::Disabled);
    config.fabric = None;
    config.discovery_search_paths = Some(Vec::new());
    let mut daemon = GleanItDaemon::start(config)?;
    let core = daemon.test_core().ok_or("actual daemon core")?;
    let id = "peer-erasure-retry";
    let name = journal::entry_key_blob_name(SeaLayer::Memory, id);
    {
        let mut state = core.state.lock().map_err(|_| "core lock")?;
        let spine = state.kernel.spine_mut();
        let hlc = spine.local_hlc();
        spine
            .store_mut()
            .put_private_blob(&name, &EntryKey::generate().to_hex())?;
        spine.store_mut().upsert_memory(&MaterializedMemory {
            memory_id: id.into(),
            category: "memory".into(),
            authority: 30,
            content: "synthetic forbidden residue".into(),
            updated_hlc: hlc,
        })?;
        let now = crate::daemon::now_unix_ms();
        let event = SeaChangeEvent {
            kind: journal::SEA_CHANGE_KIND.into(),
            schema_version: "ewave-conscience/v1".into(),
            actor: "system".into(),
            epoch: spine.epoch_ring().current_epoch().get(),
            at_ms: now,
            summary: "synthetic erasure".into(),
            deltas: vec![SeaDelta::EntryRemove {
                layer: SeaLayer::Memory,
                id: id.into(),
            }],
        };
        spine.append_event(PackCompartment::Core, &serde_json::to_string(&event)?, now)?;
    }
    let db = rusqlite::Connection::open(home.0.join("spine/spine.sqlite"))?;
    db.execute_batch("CREATE TRIGGER fail_peer_memory_delete BEFORE DELETE ON memories WHEN OLD.memory_id='peer-erasure-retry' BEGIN SELECT RAISE(ABORT,'synthetic memory delete failure'); END;")?;
    assert!(core.resync_sea_from_spine().is_err());
    assert!(
        core.state
            .lock()
            .map_err(|_| "core lock")?
            .kernel
            .spine()
            .store()
            .get_private_blob(&name)?
            .is_none()
    );
    let count = |table: &str| -> Result<i64, rusqlite::Error> {
        db.query_row(
            &format!("SELECT count(*) FROM {table} WHERE memory_id=?1"),
            [id],
            |r| r.get(0),
        )
    };
    assert_eq!(count("memories")?, 1);
    assert_eq!(
        count("memories_fts")?,
        1,
        "failed deletion transaction retains FTS too"
    );
    db.execute_batch("DROP TRIGGER fail_peer_memory_delete;")?;
    core.resync_sea_from_spine()?;
    core.resync_sea_from_spine()?;
    assert_eq!(count("memories")?, 0);
    assert_eq!(count("memories_fts")?, 0);
    assert!(
        core.state
            .lock()
            .map_err(|_| "core lock")?
            .kernel
            .spine()
            .store()
            .get_private_blob(&name)?
            .is_none()
    );
    drop(core);
    daemon.shutdown()?;
    Ok(())
}

struct Provider(std::sync::Mutex<gleanit_kernel::BlindKernel<gleanit_spine::RusqliteWalStore>>);
impl super::PeerSpine for Provider {
    fn with_spine(
        &self,
        f: &mut dyn FnMut(
            &mut gleanit_spine::SpineEngine<gleanit_spine::RusqliteWalStore>,
        ) -> gleanit_types::Result<()>,
    ) -> gleanit_types::Result<()> {
        f(self
            .0
            .lock()
            .map_err(|_| super::invalid("provider lock"))?
            .spine_mut())
    }
    fn replay(&self) -> gleanit_types::Result<()> {
        self.with_spine(&mut |spine| {
            journal::replay(spine)?;
            Ok(())
        })
    }
    fn ingest(
        &self,
        packs: &[gleanit_crypto::SealedPackfile],
        now: u64,
    ) -> gleanit_types::Result<()> {
        let mut kernel = self.0.lock().map_err(|_| super::invalid("provider lock"))?;
        gleanit_fabric::SpineSyncActor::ingest_packfiles_and_rehydrate(&mut kernel, packs, now)?;
        Ok(())
    }
}
impl gleanit_fabric::FabricRpcHandler for Provider {
    fn history_page(
        &self,
        sender: DeviceId,
        heads: Vec<(DeviceId, u64)>,
    ) -> gleanit_types::Result<(Vec<gleanit_crypto::SealedPackfile>, u64)> {
        let kernel = self.0.lock().map_err(|_| super::invalid("provider lock"))?;
        let spine = kernel.spine();
        let heads = heads
            .into_iter()
            .collect::<std::collections::BTreeMap<_, _>>();
        let packs = spine
            .store()
            .list_packfiles()?
            .into_iter()
            .filter(|p| p.aad.last_seq > heads.get(&p.aad.device_id).copied().unwrap_or(0))
            .collect();
        Ok((
            packs,
            spine.store().device_chain_head(sender)?.map_or(0, |h| h.0),
        ))
    }
    fn handle_rpc(
        &self,
        _: DeviceId,
        _: gleanit_fabric::FabricRpcRequest,
    ) -> gleanit_fabric::FabricRpcResponse {
        gleanit_fabric::FabricRpcResponse::Error {
            code: "PERMISSION_DENIED".into(),
            detail: "history only".into(),
        }
    }
}

fn object_child(test: &str) -> Result<bool, Box<dyn Error>> {
    if gleanit_fabric::FabricNode::direct_objects_configured() {
        return Ok(false);
    }
    if std::env::var_os("GLEANIT_TOMBSTONE_TEST_CHILD").is_some() {
        return Err("test requires compiled direct-objects".into());
    }
    let output = std::process::Command::new(std::env::current_exe()?)
        .args([
            "--exact",
            &format!("fabric::peer_engine::production_replay_tests::{test}"),
            "--nocapture",
        ])
        .env("GLEANIT_DIRECT_OBJECTS", "local-acceptance")
        .env("GLEANIT_TOMBSTONE_TEST_CHILD", "1")
        .output()?;
    assert!(
        output.status.success(),
        "real-core child failed:\n{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(String::from_utf8_lossy(&output.stdout).contains("1 passed; 0 failed"));
    Ok(true)
}

#[test]
fn last_budgeted_history_page_replays_tombstone_before_provider_goes_offline()
-> Result<(), Box<dyn Error>> {
    if object_child("last_budgeted_history_page_replays_tombstone_before_provider_goes_offline")? {
        return Ok(());
    }
    budgeted_tombstone(false)
}

#[test]
fn failed_local_cleanup_retries_before_network_with_provider_offline() -> Result<(), Box<dyn Error>>
{
    if object_child("failed_local_cleanup_retries_before_network_with_provider_offline")? {
        return Ok(());
    }
    budgeted_tombstone(true)
}

fn budgeted_tombstone(fail_cleanup: bool) -> Result<(), Box<dyn Error>> {
    use super::{PeerEngine, PeerSyncLimits, PeerSyncState};
    use gleanit_crypto::{
        EpochKeyRing,
        roster::{RosterEntry, verify_prefix},
    };
    use gleanit_ewave::{Authority, MemoryEntry, MemoryKind, Mutability, ProvenanceRecord};
    use gleanit_fabric::{FabricNode, FabricNodeConfig, peer_keys::KeyScope};
    use gleanit_spine::{RusqliteWalStore, SpineEngine};
    use gleanit_types::HlcTimestamp;
    use std::{
        sync::{Arc, Mutex},
        time::Duration,
    };
    let home = Home(
        std::env::temp_dir().join(format!("peer-budgeted-tombstone-{}", uuid::Uuid::new_v4())),
    );
    let mut config = DaemonConfig::new_with_witness_mode(home.0.clone(), WitnessMode::Disabled);
    config.fabric = None;
    config.discovery_search_paths = Some(Vec::new());
    let mut daemon = GleanItDaemon::start(config)?;
    let core = daemon.test_core().ok_or("real core")?;
    let id = "budgeted-erasure";
    let blob = journal::entry_key_blob_name(SeaLayer::Memory, id);
    let now = crate::daemon::now_unix_ms();
    let remote = DeviceIdentity::generate(DeviceId::new_v4())?;
    let (root, local, ring, baseline_packs, entries, checkpoint) = {
        let mut state = core.state.lock().map_err(|_| "core lock")?;
        let root = state.persisted.root_key(None)?;
        let local = state.kernel.spine().local_device().clone();
        let before = state.conscience.clone();
        let mut after = before.clone();
        after.memories.push(MemoryEntry {
            id: id.into(),
            kind: MemoryKind::Fact,
            topic: None,
            content: "synthetic bounded tombstone".into(),
            about: vec![],
            salience: 0.7,
            evidence_count: 1,
            constant: false,
            untrusted: false,
            muted: false,
            pressure_flags: vec![],
            authority: Authority::Memory,
            mutability: Mutability::memory_free(),
            valid_from_ms: now,
            invalid_at_ms: None,
            triggers: vec![],
            provenance: ProvenanceRecord {
                written_by: "owner".into(),
                at_ms: now,
                source_event_ids: vec![],
                model: None,
                supersedes: None,
                dependencies: vec![],
            },
        });
        let epoch = state.kernel.spine().epoch_ring().current_epoch();
        journal::commit(
            state.kernel.spine_mut(),
            Some(&before),
            &after,
            "owner",
            epoch.get(),
            "synthetic memory",
            now,
        )?;
        state.conscience = after;
        let spine = state.kernel.spine_mut();
        let hlc = spine.local_hlc();
        spine.store_mut().upsert_memory(&MaterializedMemory {
            memory_id: id.into(),
            category: "memory".into(),
            authority: 30,
            content: "synthetic bounded tombstone".into(),
            updated_hlc: hlc,
        })?;
        spine
            .epoch_ring_mut()
            .add_device(&root, remote.public_record())?;
        let ring = spine.epoch_ring().clone();
        let mut entries = Vec::new();
        let mut checkpoint = Checkpoint::default();
        for change in ring.membership_log() {
            entries.push(RosterEntry::sign(
                &root,
                &local,
                ring.epoch_key(change.epoch).ok_or("key")?,
                &[2; 32],
                &checkpoint,
                change.clone(),
            )?);
            checkpoint = verify_prefix(
                &[2; 32],
                ring.agent_id(),
                &root.verifying_key_bytes()?,
                &checkpoint,
                &entries,
            )?
            .checkpoint;
        }
        crate::fabric::persist_membership(&home.0, &ring, local.device_id())?;
        spine.seal_checkpoint(None, now)?;
        (
            root,
            local,
            ring,
            spine.store().list_packfiles()?,
            entries,
            checkpoint,
        )
    };
    let mut provider = SpineEngine::new(
        ring.agent_id(),
        remote.clone(),
        ring.clone(),
        HlcTimestamp::from_parts(now, 0, remote.device_id().hlc_node_tag()),
        RusqliteWalStore::open(&home.0.join("provider.sqlite"))?,
    )?;
    provider.ingest_remote_packfiles(
        &baseline_packs,
        ring.current_epoch_key().ok_or("key")?,
        local.ed25519_public_key(),
        now,
    )?;
    let removal = SeaChangeEvent {
        kind: journal::SEA_CHANGE_KIND.into(),
        schema_version: "ewave-conscience/v1".into(),
        actor: "system".into(),
        epoch: ring.current_epoch().get(),
        at_ms: now,
        summary: "synthetic erasure".into(),
        deltas: vec![SeaDelta::EntryRemove {
            layer: SeaLayer::Memory,
            id: id.into(),
        }],
    };
    provider.append_event(
        PackCompartment::Core,
        &serde_json::to_string(&removal)?,
        now,
    )?;
    provider.seal_checkpoint(None, now)?;
    let provider = Arc::new(Provider(Mutex::new(gleanit_kernel::BlindKernel::new(
        provider,
        gleanit_sandbox::SandboxManager::new(gleanit_sandbox::SandboxConfig::new(&home.0)),
        gleanit_kernel::HeartScheduler::new(1, 0.15, gleanit_kernel::SleepPhase::Awake),
        gleanit_kernel::LeasePosture::PartitionLocal,
    ))));
    let db = rusqlite::Connection::open(home.0.join("spine/spine.sqlite"))?;
    if fail_cleanup {
        db.execute_batch("CREATE TRIGGER fail_budgeted_memory_delete BEFORE DELETE ON memories WHEN OLD.memory_id='budgeted-erasure' BEGIN SELECT RAISE(ABORT,'synthetic cleanup failure'); END;")?;
    }
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    runtime.block_on(async {
        let registry = registry_fixture::Registry::new()?;
        *registry.body.lock().map_err(|_| "body")? = serde_json::json!({"height":checkpoint.height,"tip":checkpoint.tip,"witness_epoch":0,"entries":entries,"freshness":"global_latest_unknown"});
        let wl = registry.witness(ring.agent_id(), root.verifying_key_bytes()?, &local)?;
        let wr = registry.witness(ring.agent_id(), root.verifying_key_bytes()?, &remote)?;
        wl.refresh_roster().await?; wr.refresh_roster().await?;
        let scope = KeyScope {authority:registry.config.authority_binding_digest(),subject:[2;32],agent_id:ring.agent_id(),checkpoint};
        let cfg = |device: DeviceIdentity, ring: EpochKeyRing| FabricNodeConfig {agent_id:ring.agent_id(), device, epoch_ring:ring, bind_ipv4:Some(([127,0,0,1],0).into()), enable_mdns:false, discover_overlay_interfaces:false, relay:None, local_capabilities:None};
        let pn = FabricNode::bind_with_membership(cfg(remote.clone(), ring.clone()), Some(provider.clone()), Some(wr.verified_peers())).await?;
        let ln = FabricNode::bind_with_membership(cfg(local.clone(), ring), None, Some(wl.verified_peers())).await?;
        let sender = Arc::new(PeerEngine::new(home.0.clone(), provider.clone(), scope.clone(), entries.clone())?);
        let receiver = Arc::new(PeerEngine::new(home.0.clone(), core.clone(), scope.clone(), entries.clone())?.with_sync_limits(PeerSyncLimits {max_requests:5, request_timeout:Duration::from_millis(500), ..Default::default()})?);
        sender.install(&pn)?; receiver.install(&ln)?;
        let address = pn.endpoint_addr()?;
        let result = receiver.sync_peer(&ln, address.clone(), remote.device_id(), now).await;
        sender.stop(&pn).await?; // No empty page or later provider reply is available.
        assert_eq!(core.state.lock().map_err(|_| "core")?.kernel.spine().store().list_device_events(remote.device_id())?.len(), 1, "last budgeted page was not ingested");
        if fail_cleanup {
            assert!(result.is_err(), "SQL cleanup failure must be surfaced, not hidden as Syncing");
            assert!(core.state.lock().map_err(|_| "core")?.kernel.spine().store().get_private_blob(&blob)?.is_none());
            assert_eq!(db.query_row("SELECT count(*) FROM memories WHERE memory_id=?1", [id], |r| r.get::<_,i64>(0))?, 1);
            db.execute_batch("DROP TRIGGER fail_budgeted_memory_delete;")?;
            // A new engine has no in-memory retry flag/cursor. The signed SQLite
            // history itself must drive local retry before any network work.
            receiver.stop(&ln).await?;
            let retry = PeerEngine::new(home.0.clone(), core.clone(), scope, entries)?.with_sync_limits(PeerSyncLimits {request_timeout:Duration::from_millis(100), ..Default::default()})?;
            assert!(retry.sync_peer(&ln, address, remote.device_id(), now).await.is_err());
        } else {
            assert_eq!(result?, PeerSyncState::Syncing);
        }
        assert!(core.state.lock().map_err(|_| "core")?.kernel.spine().store().get_private_blob(&blob)?.is_none(), "ingested tombstone still has its key");
        for table in ["memories", "memories_fts"] { assert_eq!(db.query_row(&format!("SELECT count(*) FROM {table} WHERE memory_id=?1"), [id], |r| r.get::<_,i64>(0))?, 0, "{table} still holds the erased body"); }
        assert!(!core.state.lock().map_err(|_| "core")?.conscience.memories.iter().any(|m| m.id == id), "live conscience was not replayed");
        receiver.stop(&ln).await?;
        Ok::<(),Box<dyn Error>>(())
    })?;
    drop(provider);
    drop(core);
    daemon.shutdown()?;
    Ok(())
}
