use super::*;
use gleanit_daemon::fabric::peer_engine::{PeerEngine, PeerSpine, install_pair_receiver};
use gleanit_daemon::peer_key_material::open_pair_root;
use gleanit_fabric::{
    FabricNode, FabricNodeConfig,
    peer_keys::{KeyKind, KeyRequest},
};
use gleanit_types::{GleanItError, Result as GResult};
use std::sync::{Arc, Mutex};

pub(super) struct Host(
    pub(super) Mutex<Spine>,
    Mutex<Option<gleanit_ewave::Conscience>>,
);
impl Host {
    pub(super) fn new(spine: Spine) -> Self {
        Self(Mutex::new(spine), Mutex::new(None))
    }
}
impl PeerSpine for Host {
    fn with_spine(&self, f: &mut dyn FnMut(&mut Spine) -> GResult<()>) -> GResult<()> {
        let mut guard = self.0.lock().map_err(|_| GleanItError::StorageError {
            detail: "test lock".into(),
        })?;
        f(&mut guard)
    }
    fn replay(&self) -> GResult<()> {
        self.with_spine(&mut |spine| {
            use gleanit_spine::MaterializedStore;
            // Same real tombstone processing as SharedDaemonCore::resync_sea_from_spine.
            for (layer, id) in gleanit_ewave::journal::erased_entries(spine)? {
                let name = gleanit_ewave::journal::entry_key_blob_name(layer, &id);
                spine.store_mut().delete_private_blob(&name)?;
                spine.store_mut().delete_memory(&id)?;
            }
            let rebuilt = gleanit_ewave::journal::replay(spine)?;
            *self.1.lock().map_err(|_| GleanItError::StorageError {
                detail: "test replay lock".into(),
            })? = rebuilt;
            Ok(())
        })
    }
    fn ingest(&self, packs: &[gleanit_crypto::SealedPackfile], now_ms: u64) -> GResult<()> {
        self.with_spine(&mut |spine| {
            use gleanit_spine::MaterializedStore;
            let mut groups = std::collections::BTreeMap::<(DeviceId, u64), Vec<_>>::new();
            for pack in packs {
                groups
                    .entry((pack.aad.device_id, pack.aad.epoch))
                    .or_default()
                    .push(pack.clone());
            }
            for ((sender, epoch), mut group) in groups {
                group.sort_by_key(|pack| (pack.aad.first_seq, pack.aad.last_seq));
                let key = spine
                    .epoch_ring()
                    .epoch_key(gleanit_types::Epoch::new(epoch))
                    .cloned()
                    .ok_or_else(|| GleanItError::IntegrityViolation {
                        detail: "test missing epoch".into(),
                    })?;
                let public = spine
                    .epoch_ring()
                    .active_device_pubkey(sender)
                    .copied()
                    .or(spine.store().get_device_pubkey(sender)?)
                    .ok_or_else(|| GleanItError::IntegrityViolation {
                        detail: "test missing device".into(),
                    })?;
                spine.ingest_remote_packfiles(&group, &key, &public, now_ms)?;
            }
            Ok(())
        })
    }
}

impl gleanit_fabric::FabricRpcHandler for Host {
    fn history_page(
        &self,
        sender: DeviceId,
        heads: Vec<(DeviceId, u64)>,
    ) -> GResult<(Vec<gleanit_crypto::SealedPackfile>, u64)> {
        use gleanit_spine::MaterializedStore;
        let spine = self.0.lock().map_err(|_| GleanItError::StorageError {
            detail: "test lock".into(),
        })?;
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
            detail: "only history".into(),
        }
    }
}

struct StalledHistory {
    started: std::sync::atomic::AtomicBool,
    released: Mutex<bool>,
    wake: std::sync::Condvar,
}
impl StalledHistory {
    fn release(&self) {
        if let Ok(mut value) = self.released.lock() {
            *value = true;
            self.wake.notify_all();
        }
    }
}
impl gleanit_fabric::FabricRpcHandler for StalledHistory {
    fn history_page(
        &self,
        _: DeviceId,
        _: Vec<(DeviceId, u64)>,
    ) -> GResult<(Vec<gleanit_crypto::SealedPackfile>, u64)> {
        self.started
            .store(true, std::sync::atomic::Ordering::SeqCst);
        let mut released = self
            .released
            .lock()
            .map_err(|_| GleanItError::StorageError {
                detail: "stall lock".into(),
            })?;
        while !*released {
            released = self
                .wake
                .wait(released)
                .map_err(|_| GleanItError::StorageError {
                    detail: "stall lock".into(),
                })?;
        }
        Ok((vec![], 0))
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

#[tokio::test]
async fn stalled_first_history_peer_cannot_starve_a_later_complementary_peer() -> TestResult {
    use gleanit_daemon::fabric::peer_engine::PeerSyncState;
    use gleanit_spine::MaterializedStore;
    use std::{collections::BTreeMap, time::Duration};
    let registry = super::registry::Registry::new()?;
    let homes = [Home::new()?, Home::new()?, Home::new()?];
    let mut ids = [DeviceId::new_v4(), DeviceId::new_v4(), DeviceId::new_v4()];
    ids.sort();
    let devices = ids
        .into_iter()
        .map(DeviceIdentity::generate)
        .collect::<GResult<Vec<_>>>()?;
    let (a, root, mut scope, mut entries) = source_device(&homes[0], devices[0].clone())?;
    let mut a = a;
    for device in &devices[1..] {
        let change = a
            .epoch_ring_mut()
            .add_device(&root, device.public_record())?;
        super::adoption::append_roster(&a, &root, &mut scope, &mut entries, change)?;
    }
    let mut spines = vec![a];
    for index in 1..3 {
        spines.push(SpineEngine::new(
            scope.agent_id,
            devices[index].clone(),
            spines[0].epoch_ring().clone(),
            HlcTimestamp::from_parts(1, 0, devices[index].device_id().hlc_node_tag()),
            RusqliteWalStore::open(&homes[index].0.join("spine.sqlite"))?,
        )?);
    }
    let key = put(&mut spines[2], "complement")?;
    let packs = spines[2].store().list_packfiles()?;
    let epoch = spines[2]
        .epoch_ring()
        .current_epoch_key()
        .ok_or("key")?
        .clone();
    for spine in &mut spines[..2] {
        spine.ingest_remote_packfiles(&packs, &epoch, devices[2].ed25519_public_key(), 300)?;
    }
    scope.authority = registry.config.authority_binding_digest();
    *registry.body.lock().map_err(|_| "body")? = serde_json::json!({"height":scope.checkpoint.height,"tip":scope.checkpoint.tip,"witness_epoch":0,"entries":entries,"freshness":"global_latest_unknown"});
    let hosts = spines
        .into_iter()
        .map(|s| Arc::new(Host::new(s)))
        .collect::<Vec<_>>();
    let stalled = Arc::new(StalledHistory {
        started: std::sync::atomic::AtomicBool::new(false),
        released: Mutex::new(false),
        wake: std::sync::Condvar::new(),
    });
    let mut engines = Vec::new();
    let mut nodes = Vec::new();
    let mut witnesses = Vec::new();
    for index in 0..3 {
        let witness =
            registry.witness(scope.agent_id, root.verifying_key_bytes()?, &devices[index])?;
        witness.refresh_roster().await?;
        let handler: Arc<dyn gleanit_fabric::FabricRpcHandler> = if index == 1 {
            stalled.clone()
        } else {
            hosts[index].clone()
        };
        let config = {
            let spine = hosts[index].0.lock().map_err(|_| "host")?;
            config(&spine)
        };
        let node =
            FabricNode::bind_with_membership(config, Some(handler), Some(witness.verified_peers()))
                .await?;
        let engine = Arc::new(
            PeerEngine::new(
                homes[index].0.clone(),
                hosts[index].clone(),
                scope.clone(),
                entries.clone(),
            )?
            .with_sync_limits(
                gleanit_daemon::fabric::peer_engine::PeerSyncLimits {
                    request_timeout: Duration::from_millis(400),
                    max_requests: 16,
                    page_items: 64,
                },
            )?,
        );
        engine.install(&node)?;
        engines.push(engine);
        nodes.push(node);
        witnesses.push(witness);
    }
    let addresses = nodes
        .iter()
        .map(|node| Ok((node.device_id(), node.endpoint_addr()?)))
        .collect::<GResult<BTreeMap<_, _>>>()?;
    let enabled = nodes[0].direct_objects_enabled();
    let outcome = tokio::time::timeout(
        Duration::from_secs(5),
        engines[0].sync_all(&nodes[0], &addresses, 300),
    )
    .await;
    stalled.release();
    for (engine, node) in engines.iter().zip(&nodes) {
        engine.stop(node).await?;
    }
    assert!(
        outcome.is_ok(),
        "a live silent history stream starved the next peer"
    );
    let round = outcome??;
    assert_eq!(round.peers.len(), 2);
    if enabled {
        assert!(
            stalled.started.load(std::sync::atomic::Ordering::SeqCst),
            "Members/Epochs must have completed before the stall"
        );
        assert!(matches!(
            round.peers[&devices[1].device_id()],
            Ok(PeerSyncState::WaitingDirect)
        ));
        assert!(matches!(
            round.peers[&devices[2].device_id()],
            Ok(PeerSyncState::Synced)
        ));
        assert_eq!(
            hosts[0]
                .0
                .lock()
                .map_err(|_| "host")?
                .store()
                .get_private_blob("sea.entry-key/memory/complement")?,
            Some(key)
        );
    } else {
        assert!(
            round
                .peers
                .values()
                .all(|s| matches!(s, Ok(PeerSyncState::WaitingDirect)))
        );
    }
    Ok(())
}

pub(super) fn put(spine: &mut Spine, id: &str) -> GResult<String> {
    use gleanit_crypto::{EntryKey, PackCompartment, seal_entry};
    use gleanit_ewave::{
        Authority, MemoryEntry, MemoryKind, Mutability, ProvenanceRecord,
        journal::{self, SeaChangeEvent, SeaDelta, SeaLayer},
    };
    use gleanit_spine::MaterializedStore;
    let key = EntryKey::generate();
    spine.store_mut().put_private_blob(
        &journal::entry_key_blob_name(SeaLayer::Memory, id),
        &key.to_hex(),
    )?;
    let memory = MemoryEntry {
        id: id.into(),
        kind: MemoryKind::Fact,
        topic: None,
        content: format!("synthetic {id}"),
        about: vec![],
        salience: 0.7,
        evidence_count: 1,
        constant: false,
        untrusted: false,
        muted: false,
        pressure_flags: vec![],
        authority: Authority::Memory,
        mutability: Mutability::memory_free(),
        valid_from_ms: 200,
        invalid_at_ms: None,
        triggers: vec![],
        provenance: ProvenanceRecord {
            written_by: "test".into(),
            at_ms: 200,
            source_event_ids: vec![],
            model: None,
            supersedes: None,
            dependencies: vec![],
        },
    };
    let event = SeaChangeEvent {
        kind: journal::SEA_CHANGE_KIND.into(),
        schema_version: "ewave-conscience/v1".into(),
        actor: "system".into(),
        epoch: spine.epoch_ring().current_epoch().get(),
        at_ms: 200,
        summary: "synthetic".into(),
        deltas: vec![SeaDelta::EntryPut {
            layer: SeaLayer::Memory,
            id: id.into(),
            sealed: seal_entry(
                &key,
                id,
                &serde_json::to_vec(&memory).map_err(|_| GleanItError::StorageError {
                    detail: "memory".into(),
                })?,
            )?,
        }],
    };
    spine.append_event(
        PackCompartment::Core,
        &serde_json::to_string(&event).map_err(|_| GleanItError::StorageError {
            detail: "event".into(),
        })?,
        200,
    )?;
    spine.seal_checkpoint(None, 200)?;
    Ok(key.to_hex())
}

#[tokio::test]
async fn registry_sync_delivers_epochs_before_history_and_replays_late_complementary_keys()
-> TestResult {
    registry_sync_scenario(false).await
}
#[tokio::test]
async fn large_key_collection_resumes_real_channel_cursor_across_small_work_budgets() -> TestResult
{
    registry_sync_scenario(true).await
}
async fn finish_key_round(
    engine: &PeerEngine,
    node: &FabricNode,
    peer: gleanit_fabric::EndpointAddr,
    remote: DeviceId,
    bounded: bool,
) -> GResult<gleanit_daemon::fabric::peer_engine::PeerSyncState> {
    for _ in 0..128 {
        let state = engine.sync_peer(node, peer.clone(), remote, 300).await?;
        if !bounded || state != gleanit_daemon::fabric::peer_engine::PeerSyncState::Syncing {
            return Ok(state);
        }
    }
    Err(GleanItError::StorageError {
        detail: "bounded collection made no progress".into(),
    })
}
async fn registry_sync_scenario(bounded: bool) -> TestResult {
    use gleanit_daemon::fabric::peer_engine::PeerSyncState;
    use gleanit_spine::MaterializedStore;
    use std::collections::BTreeMap;
    let registry = super::registry::Registry::new()?;
    let ah = Home::new()?;
    let bh = Home::new()?;
    let (mut a, root, mut scope, mut entries) = source(&ah)?;
    let bd = DeviceIdentity::generate(DeviceId::new_v4())?;
    let ad = a.local_device().clone();
    let change = a.epoch_ring_mut().add_device(&root, bd.public_record())?;
    entries.push(RosterEntry::sign(
        &root,
        &ad,
        a.epoch_ring().current_epoch_key().ok_or("key")?,
        &scope.subject,
        &scope.checkpoint,
        change,
    )?);
    scope.checkpoint = verify_prefix(
        &scope.subject,
        a.agent_id(),
        &root.verifying_key_bytes()?,
        &scope.checkpoint,
        &entries,
    )?
    .checkpoint;
    scope.authority = registry.config.authority_binding_digest();
    *registry.body.lock().map_err(|_| "body")? = serde_json::json!({"height":scope.checkpoint.height,"tip":scope.checkpoint.tip,"witness_epoch":0,"entries":entries,"freshness":"global_latest_unknown"});
    let wa = registry.witness(a.agent_id(), root.verifying_key_bytes()?, &ad)?;
    let wb = registry.witness(a.agent_id(), root.verifying_key_bytes()?, &bd)?;
    wa.refresh_roster().await?;
    wb.refresh_roster().await?;
    let empty = EpochKeyRing::restore_verified(
        a.agent_id(),
        root.verifying_key_bytes()?,
        &a.epoch_ring()
            .active_devices()
            .values()
            .cloned()
            .collect::<Vec<_>>(),
        a.epoch_ring().membership_log().to_vec(),
        BTreeMap::new(),
    )?;
    let b = SpineEngine::new(
        a.agent_id(),
        bd.clone(),
        empty,
        HlcTimestamp::from_parts(1, 0, bd.device_id().hlc_node_tag()),
        RusqliteWalStore::open(&bh.0.join("spine.sqlite"))?,
    )?;
    {
        use gleanit_ewave::journal::{SEA_CHANGE_KIND, SeaChangeEvent, SeaDelta};
        let manifest = gleanit_ewave::ConscienceManifest::sign_with_root(&root, &[], &[], 100)?;
        let baseline = SeaChangeEvent {
            kind: SEA_CHANGE_KIND.into(),
            schema_version: "ewave-conscience/v1".into(),
            actor: "system".into(),
            epoch: 1,
            at_ms: 100,
            summary: "synthetic baseline".into(),
            deltas: vec![SeaDelta::DirectivesSigned {
                root: vec![],
                operator: vec![],
                manifest,
            }],
        };
        a.append_event(
            gleanit_crypto::PackCompartment::Core,
            &serde_json::to_string(&baseline)?,
            100,
        )?;
    }
    put(&mut a, "a")?;
    for index in 0..65 {
        put(&mut a, &format!("page-{index}"))?;
    }
    let late = put(&mut a, "late")?;
    a.store_mut()
        .delete_private_blob("sea.entry-key/memory/late")?;
    let ca = config(&a);
    let cb = config(&b);
    let ha = Arc::new(Host::new(a));
    let hb = Arc::new(Host::new(b));
    let ea = Arc::new(PeerEngine::new(
        ah.0.clone(),
        ha.clone(),
        scope.clone(),
        entries.clone(),
    )?);
    let eb = PeerEngine::new(bh.0.clone(), hb.clone(), scope.clone(), entries)?;
    let eb = Arc::new(if bounded {
        eb.with_sync_limits(gleanit_daemon::fabric::peer_engine::PeerSyncLimits {
            max_requests: 2,
            page_items: 1,
            ..Default::default()
        })?
    } else {
        eb
    });
    let an =
        FabricNode::bind_with_membership(ca, Some(ha.clone()), Some(wa.verified_peers())).await?;
    let bn =
        FabricNode::bind_with_membership(cb, Some(hb.clone()), Some(wb.verified_peers())).await?;
    ea.install(&an)?;
    eb.install(&bn)?;
    if bounded {
        assert_eq!(
            eb.sync_peer(&bn, an.endpoint_addr()?, ad.device_id(), 300)
                .await?,
            PeerSyncState::Syncing
        );
        assert!(
            hb.0.lock()
                .map_err(|_| "b")?
                .epoch_ring()
                .current_epoch_key()
                .is_none(),
            "first bounded turn must not install an incomplete member set"
        );
    }
    fs::create_dir_all(bh.0.join("fabric"))?;
    fs::write(
        bh.0.join("fabric/membership_state.json.fail"),
        b"reject candidate persistence",
    )?;
    assert!(
        finish_key_round(&eb, &bn, an.endpoint_addr()?, ad.device_id(), bounded)
            .await
            .is_err()
    );
    assert!(
        hb.0.lock()
            .map_err(|_| "b")?
            .epoch_ring()
            .current_epoch_key()
            .is_none(),
        "failed candidate must not publish keys"
    );
    let state = finish_key_round(&eb, &bn, an.endpoint_addr()?, ad.device_id(), bounded).await?;
    assert!(
        hb.0.lock()
            .map_err(|_| "b")?
            .epoch_ring()
            .current_epoch_key()
            .is_some()
    );
    if !bn.direct_objects_enabled() {
        assert_eq!(state, PeerSyncState::WaitingDirect);
        assert_eq!(
            hb.0.lock()
                .map_err(|_| "b")?
                .store()
                .spine_event_count_and_heads(0)?
                .0,
            0
        );
        an.shutdown().await;
        bn.shutdown().await;
        return Ok(());
    }
    assert_eq!(
        state,
        PeerSyncState::KeysPending,
        "terminal source snapshot lacks late key"
    );
    let count =
        hb.0.lock()
            .map_err(|_| "b")?
            .store()
            .spine_event_count_and_heads(0)?
            .0;
    assert_eq!(count, 68);
    ha.0.lock()
        .map_err(|_| "a")?
        .store_mut()
        .put_private_blob("sea.entry-key/memory/late", &late)?;
    assert_eq!(
        finish_key_round(&eb, &bn, an.endpoint_addr()?, ad.device_id(), bounded).await?,
        PeerSyncState::Synced
    );
    assert_eq!(
        hb.0.lock()
            .map_err(|_| "b")?
            .store()
            .spine_event_count_and_heads(0)?
            .0,
        count
    );
    assert_eq!(
        hb.0.lock()
            .map_err(|_| "b")?
            .store()
            .get_private_blob("sea.entry-key/memory/late")?,
        Some(late)
    );
    assert!(
        hb.1.lock()
            .map_err(|_| "replay")?
            .as_ref()
            .ok_or("rebuilt conscience")?
            .memories
            .iter()
            .any(|m| m.id == "late" && m.content == "synthetic late")
    );
    if bounded {
        eb.stop(&bn).await?;
        ea.stop(&an).await?;
        return Ok(());
    }
    {
        let mut b = hb.0.lock().map_err(|_| "b")?;
        put(&mut b, "b")?;
    }
    ea.sync_peer(&an, bn.endpoint_addr()?, bd.device_id(), 300)
        .await?;
    for (host, id) in [(&ha, "b"), (&hb, "a")] {
        assert!(
            host.0
                .lock()
                .map_err(|_| "host")?
                .store()
                .get_private_blob(&format!("sea.entry-key/memory/{id}"))?
                .is_some()
        );
        assert!(
            host.1
                .lock()
                .map_err(|_| "replay")?
                .as_ref()
                .ok_or("rebuilt conscience")?
                .memories
                .iter()
                .any(|m| m.id == id && m.content == format!("synthetic {id}"))
        );
    }
    let count_a =
        ha.0.lock()
            .map_err(|_| "a")?
            .store()
            .spine_event_count_and_heads(0)?
            .0;
    let count_b =
        hb.0.lock()
            .map_err(|_| "b")?
            .store()
            .spine_event_count_and_heads(0)?
            .0;
    ha.0.lock()
        .map_err(|_| "a")?
        .store_mut()
        .delete_private_blob("sea.entry-key/memory/b")?;
    hb.0.lock()
        .map_err(|_| "b")?
        .store_mut()
        .delete_private_blob("sea.entry-key/memory/a")?;
    ea.sync_peer(&an, bn.endpoint_addr()?, bd.device_id(), 300)
        .await?;
    eb.sync_peer(&bn, an.endpoint_addr()?, ad.device_id(), 300)
        .await?;
    assert_eq!(
        ha.0.lock()
            .map_err(|_| "a")?
            .store()
            .spine_event_count_and_heads(0)?
            .0,
        count_a
    );
    assert_eq!(
        hb.0.lock()
            .map_err(|_| "b")?
            .store()
            .spine_event_count_and_heads(0)?
            .0,
        count_b
    );
    for (host, id) in [(&ha, "b"), (&hb, "a")] {
        assert!(
            host.0
                .lock()
                .map_err(|_| "host")?
                .store()
                .get_private_blob(&format!("sea.entry-key/memory/{id}"))?
                .is_some()
        );
    }
    // B observes erasure before A does. A still sends its otherwise valid old
    // envelope; B must process its tombstone before that late key arrives.
    {
        use gleanit_ewave::journal::{SEA_CHANGE_KIND, SeaChangeEvent, SeaDelta, SeaLayer};
        let event = SeaChangeEvent {
            kind: SEA_CHANGE_KIND.into(),
            schema_version: "ewave-conscience/v1".into(),
            actor: "system".into(),
            epoch: 1,
            at_ms: 201,
            summary: "erase synthetic late entry".into(),
            deltas: vec![SeaDelta::EntryRemove {
                layer: SeaLayer::Memory,
                id: "late".into(),
            }],
        };
        let mut b = hb.0.lock().map_err(|_| "b")?;
        b.append_event(
            gleanit_crypto::PackCompartment::Core,
            &serde_json::to_string(&event)?,
            201,
        )?;
    }
    assert!(
        ha.0.lock()
            .map_err(|_| "a")?
            .store()
            .get_private_blob("sea.entry-key/memory/late")?
            .is_some()
    );
    assert_ne!(
        eb.sync_peer(&bn, an.endpoint_addr()?, ad.device_id(), 300)
            .await?,
        PeerSyncState::Synced
    );
    assert!(
        hb.0.lock()
            .map_err(|_| "b")?
            .store()
            .get_private_blob("sea.entry-key/memory/late")?
            .is_none()
    );
    assert!(
        !hb.1
            .lock()
            .map_err(|_| "replay")?
            .as_ref()
            .ok_or("conscience")?
            .memories
            .iter()
            .any(|m| m.id == "late")
    );
    an.shutdown().await;
    bn.shutdown().await;
    Ok(())
}
pub(super) fn config(spine: &Spine) -> FabricNodeConfig {
    FabricNodeConfig {
        agent_id: spine.agent_id(),
        device: spine.local_device().clone(),
        epoch_ring: spine.epoch_ring().clone(),
        bind_ipv4: Some(([127, 0, 0, 1], 0).into()),
        enable_mdns: false,
        discover_overlay_interfaces: false,
        relay: None,
        local_capabilities: None,
    }
}

#[tokio::test]
async fn authorized_missing_historical_epoch_stays_keys_pending_until_a_peer_supplies_it()
-> TestResult {
    use gleanit_daemon::fabric::peer_engine::PeerSyncState;
    use gleanit_spine::MaterializedStore;
    use gleanit_types::Epoch;
    use std::collections::BTreeMap;
    let registry = super::registry::Registry::new()?;
    let ah = Home::new()?;
    let bh = Home::new()?;
    let (mut a, root, mut scope, mut entries) = source(&ah)?;
    let original_epoch1 = a.epoch_ring().current_epoch_key().ok_or("epoch1")?.clone();
    put(&mut a, "old-epoch-body")?;
    let ad = a.local_device().clone();
    let bd = DeviceIdentity::generate(DeviceId::new_v4())?;
    let removed = DeviceIdentity::generate(DeviceId::new_v4())?;
    for device in [&bd, &removed] {
        let change = a
            .epoch_ring_mut()
            .add_device(&root, device.public_record())?;
        super::adoption::append_roster(&a, &root, &mut scope, &mut entries, change)?;
    }
    let (_, change) = a
        .epoch_ring_mut()
        .revoke_device(&root, removed.device_id())?;
    super::adoption::append_roster(&a, &root, &mut scope, &mut entries, change)?;
    let records = a
        .epoch_ring()
        .active_devices()
        .values()
        .cloned()
        .collect::<Vec<_>>();
    let log = a.epoch_ring().membership_log().to_vec();
    let epoch2 = a.epoch_ring().current_epoch_key().ok_or("epoch2")?.clone();
    *a.epoch_ring_mut() = EpochKeyRing::restore_verified(
        a.agent_id(),
        root.verifying_key_bytes()?,
        &records,
        log.clone(),
        BTreeMap::from([(Epoch::new(2), epoch2)]),
    )?;
    let empty = EpochKeyRing::restore_verified(
        a.agent_id(),
        root.verifying_key_bytes()?,
        &records,
        log,
        BTreeMap::new(),
    )?;
    let b = SpineEngine::new(
        a.agent_id(),
        bd.clone(),
        empty,
        HlcTimestamp::from_parts(1, 0, bd.device_id().hlc_node_tag()),
        RusqliteWalStore::open(&bh.0.join("spine.sqlite"))?,
    )?;
    scope.authority = registry.config.authority_binding_digest();
    *registry.body.lock().map_err(|_| "body")? = serde_json::json!({"height":scope.checkpoint.height,"tip":scope.checkpoint.tip,"witness_epoch":0,"entries":entries,"freshness":"global_latest_unknown"});
    let wa = registry.witness(a.agent_id(), root.verifying_key_bytes()?, &ad)?;
    let wb = registry.witness(a.agent_id(), root.verifying_key_bytes()?, &bd)?;
    wa.refresh_roster().await?;
    wb.refresh_roster().await?;
    let ca = config(&a);
    let cb = config(&b);
    let ha = Arc::new(Host::new(a));
    let hb = Arc::new(Host::new(b));
    let ea = Arc::new(PeerEngine::new(
        ah.0.clone(),
        ha.clone(),
        scope.clone(),
        entries.clone(),
    )?);
    let eb = Arc::new(PeerEngine::new(bh.0.clone(), hb.clone(), scope, entries)?);
    let an =
        FabricNode::bind_with_membership(ca, Some(ha.clone()), Some(wa.verified_peers())).await?;
    let bn =
        FabricNode::bind_with_membership(cb, Some(hb.clone()), Some(wb.verified_peers())).await?;
    ea.install(&an)?;
    eb.install(&bn)?;
    let first = eb
        .sync_peer(&bn, an.endpoint_addr()?, ad.device_id(), 300)
        .await;
    let expected = if bn.direct_objects_enabled() {
        PeerSyncState::KeysPending
    } else {
        PeerSyncState::WaitingDirect
    };
    assert!(
        matches!(first, Ok(state) if state == expected),
        "authorized history key absent: {first:?}"
    );
    assert_eq!(
        hb.0.lock().map_err(|_| "b")?.epoch_ring().current_epoch(),
        Epoch::new(2)
    );
    assert!(
        hb.0.lock()
            .map_err(|_| "b")?
            .epoch_ring()
            .epoch_key(Epoch::new(1))
            .is_none()
    );
    assert_eq!(
        hb.0.lock()
            .map_err(|_| "b")?
            .store()
            .spine_event_count_and_heads(0)?
            .0,
        0
    );
    if bn.direct_objects_enabled() {
        ha.0.lock()
            .map_err(|_| "a")?
            .epoch_ring_mut()
            .insert_epoch_key(Epoch::new(1), original_epoch1.clone())?;
        assert_eq!(
            eb.sync_peer(&bn, an.endpoint_addr()?, ad.device_id(), 300)
                .await?,
            PeerSyncState::Synced
        );
        assert!(
            hb.0.lock()
                .map_err(|_| "b")?
                .epoch_ring()
                .epoch_key(Epoch::new(1))
                == Some(&original_epoch1)
        );
        assert!(
            hb.0.lock()
                .map_err(|_| "b")?
                .store()
                .get_private_blob("sea.entry-key/memory/old-epoch-body")?
                .is_some()
        );
    }
    an.shutdown().await;
    bn.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn all_active_peers_are_attempted_and_complementary_keys_do_not_deadlock() -> TestResult {
    for size in [3, 4] {
        mesh_case(size).await?;
    }
    Ok(())
}
async fn mesh_case(size: usize) -> TestResult {
    use gleanit_daemon::fabric::peer_engine::PeerSyncState;
    use gleanit_spine::MaterializedStore;
    use std::collections::BTreeMap;
    let registry = super::registry::Registry::new()?;
    let homes = (0..size)
        .map(|_| Home::new())
        .collect::<Result<Vec<_>, _>>()?;
    let (mut a, root, mut scope, mut entries) = source(&homes[0])?;
    let mut devices = vec![a.local_device().clone()];
    for _ in 1..size {
        devices.push(DeviceIdentity::generate(DeviceId::new_v4())?);
    }
    for device in &devices[1..] {
        let change = a
            .epoch_ring_mut()
            .add_device(&root, device.public_record())?;
        entries.push(RosterEntry::sign(
            &root,
            &devices[0],
            a.epoch_ring().current_epoch_key().ok_or("key")?,
            &scope.subject,
            &scope.checkpoint,
            change,
        )?);
        scope.checkpoint = verify_prefix(
            &scope.subject,
            a.agent_id(),
            &root.verifying_key_bytes()?,
            &scope.checkpoint,
            &entries,
        )?
        .checkpoint;
    }
    scope.authority = registry.config.authority_binding_digest();
    *registry.body.lock().map_err(|_| "body")? = serde_json::json!({"height":scope.checkpoint.height,"tip":scope.checkpoint.tip,"witness_epoch":0,"entries":entries,"freshness":"global_latest_unknown"});
    {
        use gleanit_ewave::journal::{SEA_CHANGE_KIND, SeaChangeEvent, SeaDelta};
        let manifest = gleanit_ewave::ConscienceManifest::sign_with_root(&root, &[], &[], 100)?;
        let baseline = SeaChangeEvent {
            kind: SEA_CHANGE_KIND.into(),
            schema_version: "ewave-conscience/v1".into(),
            actor: "system".into(),
            epoch: 1,
            at_ms: 100,
            summary: "synthetic baseline".into(),
            deltas: vec![SeaDelta::DirectivesSigned {
                root: vec![],
                operator: vec![],
                manifest,
            }],
        };
        a.append_event(
            gleanit_crypto::PackCompartment::Core,
            &serde_json::to_string(&baseline)?,
            100,
        )?;
    }
    let mut spines = vec![a];
    for index in 1..size {
        spines.push(SpineEngine::new(
            scope.agent_id,
            devices[index].clone(),
            spines[0].epoch_ring().clone(),
            HlcTimestamp::from_parts(1, 0, devices[index].device_id().hlc_node_tag()),
            RusqliteWalStore::open(&homes[index].0.join("spine.sqlite"))?,
        )?);
    }
    for (index, spine) in spines.iter_mut().enumerate() {
        put(spine, &format!("owner-{index}"))?;
    }
    // Peers own disjoint keys. B additionally lacks the other authors' history,
    // so its early entry-key pages must wait for the remaining direct peers.
    let packs = spines
        .iter()
        .map(|s| s.store().list_packfiles())
        .collect::<GResult<Vec<_>>>()?;
    let key = spines[0]
        .epoch_ring()
        .current_epoch_key()
        .ok_or("key")?
        .clone();
    for (index, spine) in spines.iter_mut().enumerate() {
        if index == 1 {
            continue;
        }
        for (source, batch) in packs.iter().enumerate() {
            if source != index {
                spine.ingest_remote_packfiles(
                    batch,
                    &key,
                    devices[source].ed25519_public_key(),
                    300,
                )?;
            }
        }
    }
    let hosts = spines
        .into_iter()
        .map(|s| Arc::new(Host::new(s)))
        .collect::<Vec<_>>();
    let mut nodes = Vec::new();
    let mut engines = Vec::new();
    let mut witnesses = Vec::new();
    for index in 0..size {
        let witness =
            registry.witness(scope.agent_id, root.verifying_key_bytes()?, &devices[index])?;
        witness.refresh_roster().await?;
        let node_config = {
            let spine = hosts[index].0.lock().map_err(|_| "host")?;
            config(&spine)
        };
        let node = FabricNode::bind_with_membership(
            node_config,
            Some(hosts[index].clone()),
            Some(witness.verified_peers()),
        )
        .await?;
        let engine = Arc::new(PeerEngine::new(
            homes[index].0.clone(),
            hosts[index].clone(),
            scope.clone(),
            entries.clone(),
        )?);
        engine.install(&node)?;
        nodes.push(node);
        engines.push(engine);
        witnesses.push(witness);
    }
    let addresses = nodes
        .iter()
        .map(|node| Ok((node.device_id(), node.endpoint_addr()?)))
        .collect::<GResult<BTreeMap<_, _>>>()?;
    let first = engines[0].sync_all(&nodes[0], &addresses, 300).await?;
    assert_eq!(first.peers.len(), size - 1);
    if nodes[0].direct_objects_enabled() {
        assert_eq!(first.missing_keys, 0);
        assert_eq!(
            first
                .peers
                .values()
                .filter(|r| matches!(r, Ok(PeerSyncState::KeysPending)))
                .count(),
            size - 2
        );
        assert_eq!(
            first
                .peers
                .values()
                .filter(|r| matches!(r, Ok(PeerSyncState::Synced | PeerSyncState::Syncing)))
                .count(),
            1
        );
        for index in 1..size {
            for witness in &witnesses {
                witness.refresh_roster().await?;
            }
            let round = engines[index]
                .sync_all(&nodes[index], &addresses, 300)
                .await?;
            assert_eq!(round.peers.len(), size - 1);
            // UUID ordering may put the peer holding complementary keys last.
            // Earlier terminal pages must honestly retain KeysPending at that
            // point. A subsequent full round must converge without new events.
            assert!(
                round.peers.values().all(|s| matches!(
                    s,
                    Ok(PeerSyncState::Synced | PeerSyncState::KeysPending | PeerSyncState::Syncing)
                )),
                "mesh {size}, device {index}: {:?}",
                round.peers
            );
            // An authorized replica may now fill B's missing original-author
            // history immediately; origin-only waiting is no longer required.
            let keys = engines[index]
                .sync_all(&nodes[index], &addresses, 300)
                .await?;
            assert_eq!(keys.missing_keys, 0);
            assert!(
                keys.peers
                    .values()
                    .all(|s| matches!(s, Ok(PeerSyncState::Synced | PeerSyncState::KeysPending)))
            );
            let settled = engines[index]
                .sync_all(&nodes[index], &addresses, 300)
                .await?;
            assert_eq!(settled.peers.len(), size - 1);
            assert!(
                settled
                    .peers
                    .values()
                    .all(|s| matches!(s, Ok(PeerSyncState::Synced))),
                "settled mesh {size}, device {index}: {:?}",
                settled.peers
            );
        }
        for host in &hosts {
            assert_eq!(
                host.1
                    .lock()
                    .map_err(|_| "replay")?
                    .as_ref()
                    .ok_or("conscience")?
                    .memories
                    .len(),
                size
            );
        }
    } else {
        assert!(
            first
                .peers
                .values()
                .all(|r| matches!(r, Ok(PeerSyncState::WaitingDirect)))
        );
        assert_eq!(first.missing_keys, size - 1);
    }
    let disconnected = nodes[1].device_id();
    let stale_address = nodes[1].endpoint_addr()?;
    nodes[1].shutdown().await;
    assert!(
        engines[0]
            .sync_peer(&nodes[0], stale_address, disconnected, 300)
            .await
            .is_err(),
        "a prior successful round must not hide disconnection"
    );
    for node in nodes {
        node.shutdown().await;
    }
    Ok(())
}

#[tokio::test]
async fn direct_ready_precedes_add_and_does_not_authorize_root_or_other_rpc() -> TestResult {
    use gleanit_daemon::fabric::peer_engine::prove_pair_direct;
    let ah = Home::new()?;
    let bh = Home::new()?;
    let (a, _, scope, entries) = source(&ah)?;
    let (b, _, _, _) = source(&bh)?;
    let ad = a.local_device().clone();
    let bd = b.local_device().clone();
    let an = FabricNode::bind(config(&a), None).await?;
    let bn = FabricNode::bind(config(&b), None).await?;
    let engine = Arc::new(PeerEngine::new(
        ah.0.clone(),
        Arc::new(Host::new(a)),
        scope.clone(),
        entries,
    )?);
    engine.install(&an)?;
    install_pair_receiver(&bn, scope.clone())?;
    let pairing = "ad".repeat(32);
    let expires = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_millis() as u64
        + 60_000;
    PeerEngine::permit(&an, &scope, &pairing, bd.public_record(), expires)?;
    PeerEngine::permit(&bn, &scope, &pairing, ad.public_record(), expires)?;
    let ready = prove_pair_direct(&an, bn.endpoint_addr()?, &bd.public_record()).await?;
    assert_eq!(ready.peer(), &bd.public_record());
    let mut channel = bn.open_peer_keys(an.endpoint_addr()?).await?;
    assert!(
        channel
            .request(KeyRequest {
                kind: KeyKind::PairRoot,
                pairing_id: Some(pairing),
                agent_id: scope.agent_id,
                sender_device_id: bd.device_id(),
                recipient_device_id: ad.device_id(),
                checkpoint: scope.checkpoint,
                snapshot_id: None,
                page_index: 0,
                cursor: None,
                limit: 1
            })
            .await
            .is_err()
    );
    assert!(
        an.send_rpc(
            bn.endpoint_addr()?,
            &gleanit_fabric::FabricRpcRequest::Ping {
                agent_id: an.agent_id(),
                sender_device_id: an.device_id()
            }
        )
        .await
        .is_err()
    );
    an.shutdown().await;
    bn.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn real_quic_delivers_root_members_epochs_without_exporting_original_agent() -> TestResult {
    let ah = Home::new()?;
    let bh = Home::new()?;
    let (mut a, root, mut scope, mut entries) = source(&ah)?;
    let (b, _, _, _) = source(&bh)?;
    let b_device = b.local_device().clone();
    let a_device = a.local_device().clone();
    let change = a
        .epoch_ring_mut()
        .add_device(&root, b_device.public_record())?;
    entries.push(RosterEntry::sign(
        &root,
        &a_device,
        a.epoch_ring().current_epoch_key().ok_or("key")?,
        &scope.subject,
        &scope.checkpoint,
        change,
    )?);
    scope.checkpoint = verify_prefix(
        &scope.subject,
        a.agent_id(),
        &root.verifying_key_bytes()?,
        &scope.checkpoint,
        &entries,
    )?
    .checkpoint;
    let an = FabricNode::bind(config(&a), None).await?;
    let bn = FabricNode::bind(config(&b), None).await?;
    let host = Arc::new(Host::new(a));
    let engine = Arc::new(PeerEngine::new(
        ah.0.clone(),
        host.clone(),
        scope.clone(),
        entries.clone(),
    )?);
    engine.install(&an)?;
    install_pair_receiver(&bn, scope.clone())?;
    let pairing = "ab".repeat(32);
    let expires = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_millis() as u64
        + 60_000;
    engine.prepare_root(&pairing, b_device.public_record(), expires, &root)?;
    PeerEngine::permit(&an, &scope, &pairing, b_device.public_record(), expires)?;
    PeerEngine::permit(&bn, &scope, &pairing, a_device.public_record(), expires)?;
    for node in [&an, &bn] {
        node.install_pairing_checkpoint(
            &pairing,
            root.verifying_key_bytes()?,
            &Checkpoint::default(),
            &entries,
        )?;
    }
    let mut original_root = None;
    for kind in [KeyKind::PairRoot, KeyKind::Members, KeyKind::Epochs] {
        let mut channel = bn.open_peer_keys(an.endpoint_addr()?).await?;
        let req = KeyRequest {
            kind,
            pairing_id: Some(pairing.clone()),
            agent_id: scope.agent_id,
            sender_device_id: b_device.device_id(),
            recipient_device_id: a_device.device_id(),
            checkpoint: scope.checkpoint.clone(),
            snapshot_id: None,
            page_index: 0,
            cursor: None,
            limit: 64,
        };
        let page = channel.request(req.clone()).await?;
        assert!(!page.items.is_empty());
        let retry = channel.request(req).await?;
        assert_eq!(serde_json::to_vec(&page)?, serde_json::to_vec(&retry)?);
        if kind == KeyKind::PairRoot {
            original_root = Some(page.items.clone());
            assert_eq!(
                open_pair_root(
                    &page,
                    &scope,
                    &root.verifying_key_bytes()?,
                    &pairing,
                    a_device.device_id(),
                    &b_device
                )?
                .verifying_key_bytes()?,
                root.verifying_key_bytes()?
            );
        }
    }
    // Reopen the on-disk prepared root with no unlocked root argument. It neither
    // re-seals the recipient payload nor grants/renews a pairing permit.
    let restored = Arc::new(PeerEngine::new(
        ah.0.clone(),
        host.clone(),
        scope.clone(),
        entries.clone(),
    )?);
    assert!(
        restored
            .restore_root(&pairing, b_device.public_record(), Checkpoint::default())
            .is_err()
    );
    restored.restore_root(&pairing, b_device.public_record(), scope.checkpoint.clone())?;
    restored.install(&an)?;
    PeerEngine::permit(&an, &scope, &pairing, b_device.public_record(), expires)?;
    an.install_pairing_checkpoint(
        &pairing,
        root.verifying_key_bytes()?,
        &Checkpoint::default(),
        &entries,
    )?;
    let mut root_retry = bn.open_peer_keys(an.endpoint_addr()?).await?;
    let page = root_retry
        .request(KeyRequest {
            kind: KeyKind::PairRoot,
            pairing_id: Some(pairing.clone()),
            agent_id: scope.agent_id,
            sender_device_id: b_device.device_id(),
            recipient_device_id: a_device.device_id(),
            checkpoint: scope.checkpoint.clone(),
            snapshot_id: None,
            page_index: 0,
            cursor: None,
            limit: 1,
        })
        .await?;
    assert_eq!(Some(page.items), original_root);
    drop(root_retry);
    assert!(
        bn.send_rpc(
            an.endpoint_addr()?,
            &gleanit_fabric::FabricRpcRequest::Ping {
                agent_id: scope.agent_id,
                sender_device_id: b_device.device_id()
            }
        )
        .await
        .is_err(),
        "pair permit must not authorize ordinary RPC"
    );
    {
        let mut a = host.0.lock().map_err(|_| "a")?;
        put(&mut a, "cache-test")?;
    }
    let entry_request = KeyRequest {
        kind: KeyKind::EntryKeys,
        pairing_id: Some(pairing.clone()),
        agent_id: scope.agent_id,
        sender_device_id: b_device.device_id(),
        recipient_device_id: a_device.device_id(),
        checkpoint: scope.checkpoint.clone(),
        snapshot_id: None,
        page_index: 0,
        cursor: None,
        limit: 64,
    };
    let mut entry_channel = bn.open_peer_keys(an.endpoint_addr()?).await?;
    let original = entry_channel.request(entry_request.clone()).await?;
    assert_eq!(original.items.len(), 1);
    {
        use gleanit_ewave::journal::{SEA_CHANGE_KIND, SeaChangeEvent, SeaDelta, SeaLayer};
        let event = SeaChangeEvent {
            kind: SEA_CHANGE_KIND.into(),
            schema_version: "ewave-conscience/v1".into(),
            actor: "system".into(),
            epoch: 1,
            at_ms: 201,
            summary: "erase synthetic".into(),
            deltas: vec![SeaDelta::EntryRemove {
                layer: SeaLayer::Memory,
                id: "cache-test".into(),
            }],
        };
        host.0.lock().map_err(|_| "a")?.append_event(
            gleanit_crypto::PackCompartment::Core,
            &serde_json::to_string(&event)?,
            201,
        )?;
    }
    let expired = entry_channel
        .request(entry_request.clone())
        .await
        .err()
        .ok_or("expected snapshot expiry")?;
    assert!(expired.to_string().contains("snapshot_expired"));
    drop(entry_channel);
    let mut fresh_channel = bn.open_peer_keys(an.endpoint_addr()?).await?;
    let fresh = fresh_channel.request(entry_request).await?;
    assert!(fresh.items.is_empty());
    assert_ne!(fresh.snapshot_id, original.snapshot_id);
    let mut reverse = an.open_peer_keys(bn.endpoint_addr()?).await?;
    assert!(
        reverse
            .request(KeyRequest {
                kind: KeyKind::Epochs,
                pairing_id: Some(pairing),
                agent_id: scope.agent_id,
                sender_device_id: a_device.device_id(),
                recipient_device_id: b_device.device_id(),
                checkpoint: scope.checkpoint.clone(),
                snapshot_id: None,
                page_index: 0,
                cursor: None,
                limit: 64
            })
            .await
            .is_err()
    );
    restored.revoke_pairing(&an, &"ab".repeat(32))?;
    let cancelled = PeerEngine::new(ah.0.clone(), host, scope, entries)?;
    assert!(
        cancelled
            .restore_root(
                &"ab".repeat(32),
                b_device.public_record(),
                Checkpoint::default()
            )
            .is_err()
    );
    restored.stop(&an).await?;
    bn.shutdown().await;
    Ok(())
}
