use super::transport::{Host, config, put};
use super::*;
use gleanit_crypto::{PackCompartment, SealedPackfile, seal_packfile};
use gleanit_daemon::fabric::peer_engine::{PeerEngine, PeerSyncState};
use gleanit_fabric::{FabricNode, FabricRpcHandler, FabricRpcRequest, FabricRpcResponse};
use gleanit_spine::{MaterializedStore, SpineEvent};
use gleanit_types::{ArtifactId, Epoch, GleanItError, Result as GResult};
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
};

struct ReplicaRpc {
    host: Arc<Host>,
    override_packs: Arc<Mutex<Option<Vec<SealedPackfile>>>>,
}
impl FabricRpcHandler for ReplicaRpc {
    fn history_page(
        &self,
        sender: DeviceId,
        heads: Vec<(DeviceId, u64)>,
    ) -> GResult<(Vec<SealedPackfile>, u64)> {
        if let Some(packs) = self
            .override_packs
            .lock()
            .map_err(|_| GleanItError::StorageError {
                detail: "fixture lock".into(),
            })?
            .as_ref()
        {
            return Ok((packs.clone(), 0));
        }
        self.host.history_page(sender, heads)
    }
    fn handle_rpc(&self, _: DeviceId, _: FabricRpcRequest) -> FabricRpcResponse {
        FabricRpcResponse::Error {
            code: "PERMISSION_DENIED".into(),
            detail: "history only".into(),
        }
    }
}
fn seal(event: &SpineEvent, key: &EpochKey) -> GResult<SealedPackfile> {
    let bytes = event.to_pack_jsonl_line()?;
    seal_packfile(
        event.header.agent_id,
        event.header.device_id,
        PackCompartment::Core,
        Epoch::new(event.header.epoch),
        key,
        event.header.seq,
        event.header.seq,
        event.header.hlc,
        event.header.hlc,
        bytes.as_bytes(),
    )
}

#[tokio::test]
async fn verified_replica_serves_offline_author_without_reauthoring_or_relaxing_content_authorization()
-> TestResult {
    let registry = super::registry::Registry::new()?;
    let homes = [Home::new()?, Home::new()?, Home::new()?];
    let (mut author, root, mut scope, mut entries) = source(&homes[0])?;
    let original = author.local_device().clone();
    let replica = DeviceIdentity::generate(DeviceId::new_v4())?;
    let receiver = DeviceIdentity::generate(DeviceId::new_v4())?;
    let revoked = DeviceIdentity::generate(DeviceId::new_v4())?;
    let body_key = put(&mut author, "replica-body")?;
    let original_event = author
        .store()
        .list_device_events(original.device_id())?
        .remove(0);
    let epoch1 = author
        .epoch_ring()
        .current_epoch_key()
        .ok_or("epoch1")?
        .clone();
    for device in [&replica, &receiver, &revoked] {
        let change = author
            .epoch_ring_mut()
            .add_device(&root, device.public_record())?;
        super::adoption::append_roster(&author, &root, &mut scope, &mut entries, change)?;
    }
    let (_, change) = author
        .epoch_ring_mut()
        .revoke_device(&root, revoked.device_id())?;
    super::adoption::append_roster(&author, &root, &mut scope, &mut entries, change)?;
    let epoch2 = author
        .epoch_ring()
        .current_epoch_key()
        .ok_or("epoch2")?
        .clone();
    let mut copy = SpineEngine::new(
        scope.agent_id,
        replica.clone(),
        author.epoch_ring().clone(),
        HlcTimestamp::from_parts(1, 0, replica.device_id().hlc_node_tag()),
        RusqliteWalStore::open(&homes[1].0.join("spine.sqlite"))?,
    )?;
    copy.ingest_remote_packfiles(
        &author.store().list_packfiles()?,
        &epoch1,
        original.ed25519_public_key(),
        300,
    )?;
    copy.store_mut()
        .put_private_blob("sea.entry-key/memory/replica-body", &body_key)?;
    let records = author
        .epoch_ring()
        .active_devices()
        .values()
        .cloned()
        .collect::<Vec<_>>();
    let empty = EpochKeyRing::restore_verified(
        scope.agent_id,
        root.verifying_key_bytes()?,
        &records,
        author.epoch_ring().membership_log().to_vec(),
        BTreeMap::new(),
    )?;
    let mut target = SpineEngine::new(
        scope.agent_id,
        receiver.clone(),
        empty,
        HlcTimestamp::from_parts(1, 0, receiver.device_id().hlc_node_tag()),
        RusqliteWalStore::open(&homes[2].0.join("spine.sqlite"))?,
    )?;
    target
        .store_mut()
        .register_device_pubkey(revoked.device_id(), revoked.ed25519_public_key())?;
    drop(author); // Original author has no node or reachable endpoint.
    scope.authority = registry.config.authority_binding_digest();
    *registry.body.lock().map_err(|_| "body")? = serde_json::json!({"height":scope.checkpoint.height,"tip":scope.checkpoint.tip,"witness_epoch":0,"entries":entries,"freshness":"global_latest_unknown"});
    let wc = registry.witness(scope.agent_id, root.verifying_key_bytes()?, &replica)?;
    let wt = registry.witness(scope.agent_id, root.verifying_key_bytes()?, &receiver)?;
    wc.refresh_roster().await?;
    wt.refresh_roster().await?;
    let cc = config(&copy);
    let ct = config(&target);
    let hc = Arc::new(Host::new(copy));
    let ht = Arc::new(Host::new(target));
    let override_packs = Arc::new(Mutex::new(None));
    let cn = FabricNode::bind_with_membership(
        cc,
        Some(Arc::new(ReplicaRpc {
            host: hc.clone(),
            override_packs: override_packs.clone(),
        })),
        Some(wc.verified_peers()),
    )
    .await?;
    let tn =
        FabricNode::bind_with_membership(ct, Some(ht.clone()), Some(wt.verified_peers())).await?;
    let ec = Arc::new(PeerEngine::new(
        homes[1].0.clone(),
        hc.clone(),
        scope.clone(),
        entries.clone(),
    )?);
    let et = Arc::new(PeerEngine::new(
        homes[2].0.clone(),
        ht.clone(),
        scope.clone(),
        entries.clone(),
    )?);
    ec.install(&cn)?;
    et.install(&tn)?;
    if !tn.direct_objects_enabled() {
        assert_eq!(
            et.sync_peer(&tn, cn.endpoint_addr()?, replica.device_id(), 300)
                .await?,
            PeerSyncState::WaitingDirect
        );
        ec.stop(&cn).await?;
        et.stop(&tn).await?;
        return Ok(());
    }
    // The holder is authorized; malicious content still cannot borrow its TLS identity.
    let forged = DeviceIdentity::from_seeds(
        original.device_id(),
        *replica.ed25519_seed(),
        *replica.xwing_seed(),
    )?;
    let make = |agent, signer: &DeviceIdentity, epoch| {
        SpineEvent::sign_new(
            agent,
            signer,
            epoch,
            1,
            ArtifactId::ZERO,
            HlcTimestamp::from_parts(200, 0, signer.device_id().hlc_node_tag()),
            r#"{"kind":"synthetic"}"#,
        )
    };
    let foreign = make(AgentId::new_v4(), &original, Epoch::new(1))?;
    let unauthorized = make(scope.agent_id, &revoked, Epoch::new(2))?;
    let forged = make(scope.agent_id, &forged, Epoch::new(1))?;
    let mut bad_signature = original_event.clone();
    bad_signature.sig_hex = "00".repeat(64);
    for (label, pack) in [
        ("foreign Agent", seal(&foreign, &epoch1)?),
        ("unauthorized epoch author", seal(&unauthorized, &epoch2)?),
        ("forged author", seal(&forged, &epoch1)?),
        ("changed signature", seal(&bad_signature, &epoch1)?),
    ] {
        *override_packs.lock().map_err(|_| "override")? = Some(vec![pack]);
        assert!(
            et.sync_peer(&tn, cn.endpoint_addr()?, replica.device_id(), 300)
                .await
                .is_err(),
            "{label}"
        );
        assert_eq!(
            ht.0.lock()
                .map_err(|_| "target")?
                .store()
                .spine_event_count_and_heads(0)?
                .0,
            0,
            "{label} partially installed"
        );
    }
    *override_packs.lock().map_err(|_| "override")? = None;
    assert_eq!(
        et.sync_peer(&tn, cn.endpoint_addr()?, replica.device_id(), 300)
            .await?,
        PeerSyncState::Synced
    );
    {
        let target = ht.0.lock().map_err(|_| "target")?;
        assert_eq!(
            target.store().list_device_events(original.device_id())?,
            vec![original_event]
        );
        assert!(
            target
                .store()
                .list_device_events(replica.device_id())?
                .is_empty()
        );
        assert_eq!(
            target
                .store()
                .get_private_blob("sea.entry-key/memory/replica-body")?,
            Some(body_key)
        );
    }
    // Possessing a valid persisted copy does not authorize a now-revoked holder.
    let mut changed = hc.0.lock().map_err(|_| "replica")?.epoch_ring().clone();
    let (_, revoke_holder) = changed.revoke_device(&root, replica.device_id())?;
    entries.push(RosterEntry::sign(
        &root,
        &original,
        changed.current_epoch_key().ok_or("rotated key")?,
        &scope.subject,
        &scope.checkpoint,
        revoke_holder,
    )?);
    scope.checkpoint = verify_prefix(
        &scope.subject,
        scope.agent_id,
        &root.verifying_key_bytes()?,
        &scope.checkpoint,
        &entries,
    )?
    .checkpoint;
    *registry.body.lock().map_err(|_| "body")? = serde_json::json!({"height":scope.checkpoint.height,"tip":scope.checkpoint.tip,"witness_epoch":0,"entries":entries,"freshness":"global_latest_unknown"});
    wt.refresh_roster().await?;
    wc.refresh_roster().await?;
    et.refresh(scope, entries)?;
    et.install(&tn)?;
    assert!(
        et.sync_peer(&tn, cn.endpoint_addr()?, replica.device_id(), 300)
            .await
            .is_err(),
        "revoked replica holder retained read/serve authorization"
    );
    ec.stop(&cn).await?;
    et.stop(&tn).await?;
    Ok(())
}
