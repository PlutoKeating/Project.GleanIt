use gleanit_crypto::roster::Checkpoint;
use gleanit_crypto::{AccountRootKey, DeviceIdentity, EpochKeyRing, seal_for_device};
use gleanit_fabric::peer_keys::{
    KeyItem, KeyKind, KeyPage, KeyRequest, KeyScope, PairAck, PairingPermit, PeerKeyContext,
    PeerKeyHandler, SecretItem,
};
use gleanit_fabric::{FabricNode, FabricNodeConfig};
use gleanit_types::{AgentId, DeviceId, Result};
use std::{
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

type TestResult = std::result::Result<(), Box<dyn std::error::Error + Send + Sync>>;

fn fixture_cached_binding(
    context: &PeerKeyContext,
    request: &KeyRequest,
    cached: &KeyPage,
    peer: &gleanit_crypto::DevicePublicRecord,
) -> Result<()> {
    cached.verify(context.scope(), context.local_public_key())?;
    if context.peer_device_id() != peer.device_id
        || context.peer_public_key() != &peer.ed25519_pubkey
        || cached.kind != request.kind
        || cached.pairing_id != request.pairing_id
        || cached.page_index != request.page_index
        || cached.request_cursor != request.cursor
        || cached.recipient_device_id != peer.device_id
        || cached.sender_device_id != context.local_device_id()
    {
        return Err(gleanit_fabric::peer_keys::snapshot_expired());
    }
    Ok(())
}

struct PairMaterialHandler {
    scope: KeyScope,
    root: AccountRootKey,
    peer: gleanit_crypto::DevicePublicRecord,
    members: Vec<gleanit_crypto::DevicePublicRecord>,
    epoch: gleanit_crypto::EpochKey,
    epoch_number: u64,
    corrupt_epoch: std::sync::atomic::AtomicBool,
    empty_members: std::sync::atomic::AtomicBool,
    calls: AtomicUsize,
    acks: AtomicUsize,
}
impl PeerKeyHandler for PairMaterialHandler {
    fn revalidate_cached_page(
        &self,
        context: &PeerKeyContext,
        request: &KeyRequest,
        cached: &KeyPage,
    ) -> Result<()> {
        fixture_cached_binding(context, request, cached, &self.peer)?;
        if context.scope() != &self.scope || cached.snapshot_id != "adoption-snapshot" {
            return Err(gleanit_fabric::peer_keys::snapshot_expired());
        }
        match request.kind {
            KeyKind::Members => {
                let expected = if self.empty_members.load(Ordering::SeqCst) {
                    vec![]
                } else {
                    self.members.iter().cloned().map(KeyItem::from).collect()
                };
                if cached.items != expected {
                    return Err(gleanit_fabric::peer_keys::snapshot_expired());
                }
            }
            KeyKind::Epochs if self.corrupt_epoch.load(Ordering::SeqCst) => {
                return Err(gleanit_fabric::peer_keys::snapshot_expired());
            }
            KeyKind::EntryKeys => return Err(gleanit_fabric::peer_keys::snapshot_expired()),
            _ => {} // The root and non-corrupted epoch key are immutable fixture material.
        }
        Ok(())
    }
    fn page(&self, context: &PeerKeyContext, request: &KeyRequest) -> Result<KeyPage> {
        // A daemon handler must do this BEFORE reading source material. A keys
        // installation targeting another Agent is not a source-data binding.
        if context.scope() != &self.scope {
            return Err(test_error());
        }
        self.calls.fetch_add(1, Ordering::SeqCst);
        let items = match request.kind {
            KeyKind::PairRoot => {
                let name = format!(
                    "pair/{}/root",
                    request.pairing_id.as_deref().ok_or_else(test_error)?
                );
                vec![KeyItem::Secret(SecretItem {
                    sealed: seal_for_device(
                        request.agent_id,
                        &self.peer,
                        &name,
                        self.root.as_bytes(),
                    )?
                    .into(),
                    name,
                })]
            }
            KeyKind::Members => {
                if self.empty_members.load(Ordering::SeqCst) {
                    vec![]
                } else {
                    self.members.iter().cloned().map(KeyItem::from).collect()
                }
            }
            KeyKind::Epochs => {
                let mut bytes = *self.epoch.as_bytes();
                if self.corrupt_epoch.load(Ordering::SeqCst) {
                    bytes[0] ^= 1;
                }
                vec![KeyItem::Epoch {
                    epoch: self.epoch_number,
                    sealed: seal_for_device(
                        request.agent_id,
                        &self.peer,
                        &format!("epoch-key/{}", self.epoch_number),
                        &bytes,
                    )?
                    .into(),
                }]
            }
            KeyKind::EntryKeys => return Err(test_error()),
        };
        Ok(KeyPage::reply(
            request,
            "adoption-snapshot".into(),
            vec![],
            items,
            None,
        ))
    }
    fn pair_ack(&self, _: &PeerKeyContext, _: &PairAck) -> Result<()> {
        self.acks.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
}

async fn node_with_ring(
    agent_id: AgentId,
    device: &DeviceIdentity,
    epoch_ring: EpochKeyRing,
) -> Result<FabricNode> {
    FabricNode::bind(
        FabricNodeConfig {
            agent_id,
            device: device.clone(),
            epoch_ring,
            bind_ipv4: Some(([127, 0, 0, 1], 0).into()),
            enable_mdns: false,
            discover_overlay_interfaces: false,
            relay: None,
            local_capabilities: None,
        },
        None,
    )
    .await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn independent_agents_can_exchange_only_target_root_without_fake_genesis() -> TestResult {
    let agent_a = AgentId::new_v4();
    let agent_b = AgentId::new_v4();
    let a = DeviceIdentity::generate(DeviceId::new_v4())?;
    let b = DeviceIdentity::generate(DeviceId::new_v4())?;
    let root_a = AccountRootKey::generate()?;
    let root_b = AccountRootKey::generate()?;
    let ring_a = EpochKeyRing::new_genesis(agent_a, &root_a, a.public_record())?;
    let ring_b = EpochKeyRing::new_genesis(agent_b, &root_b, b.public_record())?;
    assert_ne!(agent_a, agent_b);
    assert_ne!(ring_a.root_verifying_key(), ring_b.root_verifying_key());
    let na = node_with_ring(agent_a, &a, ring_a.clone()).await?;
    let nb = node_with_ring(agent_b, &b, ring_b).await?;
    let scope = KeyScope {
        authority: [1; 32],
        subject: [2; 32],
        agent_id: agent_a,
        checkpoint: Checkpoint::default(),
    };
    let pinned_root = root_a.verifying_key_bytes()?;
    let handler = Arc::new(PairMaterialHandler {
        scope: scope.clone(),
        root: root_a,
        peer: b.public_record(),
        members: vec![],
        epoch: ring_a.current_epoch_key().ok_or("epoch")?.clone(),
        epoch_number: 1,
        corrupt_epoch: std::sync::atomic::AtomicBool::new(false),
        empty_members: std::sync::atomic::AtomicBool::new(false),
        calls: AtomicUsize::new(0),
        acks: AtomicUsize::new(0),
    });
    na.install_peer_key_handler(scope.clone(), handler.clone())?;
    // B keeps its REAL original Agent/root/epoch ring. It receives no target
    // private root, target genesis, or epoch merely to get past node binding.
    nb.install_peer_key_handler(scope.clone(), Arc::new(ExpiredSnapshot))?;
    let pairing = "ab".repeat(32);
    for (node, peer) in [(&na, b.public_record()), (&nb, a.public_record())] {
        node.install_pairing_permit(PairingPermit::new(
            pairing.clone(),
            agent_a,
            peer,
            Instant::now() + Duration::from_secs(30),
        )?)?;
    }
    assert!(na.connect_peer(nb.endpoint_addr()?).await.is_err());
    assert!(nb.connect_peer(na.endpoint_addr()?).await.is_err());
    let mut channel = nb.open_peer_keys(na.endpoint_addr()?).await?;
    let request = KeyRequest {
        kind: KeyKind::PairRoot,
        pairing_id: Some(pairing),
        agent_id: agent_a,
        sender_device_id: b.device_id(),
        recipient_device_id: a.device_id(),
        checkpoint: scope.checkpoint,
        snapshot_id: None,
        page_index: 0,
        cursor: None,
        limit: 64,
    };
    let page = channel.request(request).await?;
    let KeyItem::Secret(item) = &page.items[0] else {
        return Err("root item".into());
    };
    let root_bytes =
        gleanit_crypto::open_for_device(agent_a, &b, &item.name, &item.sealed.clone().into())?;
    let received_root =
        AccountRootKey::from_bytes(root_bytes.try_into().map_err(|_| "root length")?);
    assert_eq!(received_root.verifying_key_bytes()?, pinned_root);
    assert_eq!(handler.calls.load(Ordering::SeqCst), 1);
    assert_eq!(handler.acks.load(Ordering::SeqCst), 0);
    assert_eq!(nb.agent_id(), agent_b);
    assert!(na.connect_peer(nb.endpoint_addr()?).await.is_err());
    assert!(nb.connect_peer(na.endpoint_addr()?).await.is_err());
    na.shutdown().await;
    nb.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn membership_hot_switch_cannot_change_agent_root_or_existing_authorization() -> TestResult {
    let agent = AgentId::new_v4();
    let foreign_agent = AgentId::new_v4();
    let b = DeviceIdentity::generate(DeviceId::new_v4())?;
    let d = DeviceIdentity::generate(DeviceId::new_v4())?;
    let root = AccountRootKey::generate()?;
    let foreign_root = AccountRootKey::generate()?;
    let mut original = EpochKeyRing::new_genesis(agent, &root, b.public_record())?;
    original.add_device(&root, d.public_record())?;
    let nb = node_with_ring(agent, &b, original.clone()).await?;
    let nd = node_with_ring(agent, &d, original.clone()).await?;
    let ping = gleanit_fabric::FabricRpcRequest::Ping {
        agent_id: agent,
        sender_device_id: b.device_id(),
    };
    assert!(matches!(
        nb.send_rpc(nd.endpoint_addr()?, &ping).await?,
        gleanit_fabric::FabricRpcResponse::Pong { .. }
    ));
    let foreign = EpochKeyRing::new_genesis(foreign_agent, &foreign_root, b.public_record())?;
    assert!(nb.sync_membership(&foreign).is_err());
    assert!(
        matches!(
            nb.send_rpc(nd.endpoint_addr()?, &ping).await?,
            gleanit_fabric::FabricRpcResponse::Pong { .. }
        ),
        "foreign Agent must not change original authorization"
    );
    let wrong_root = EpochKeyRing::new_genesis(agent, &foreign_root, b.public_record())?;
    assert!(nb.sync_membership(&wrong_root).is_err());
    assert!(
        matches!(
            nb.send_rpc(nd.endpoint_addr()?, &ping).await?,
            gleanit_fabric::FabricRpcResponse::Pong { .. }
        ),
        "foreign root must not change original authorization"
    );
    assert_eq!(nb.agent_id(), agent);
    nb.shutdown().await;
    nd.shutdown().await;
    Ok(())
}

struct IndependentPair {
    na: FabricNode,
    nb: FabricNode,
    a: DeviceIdentity,
    b: DeviceIdentity,
    c: DeviceIdentity,
    scope: KeyScope,
    floor: Checkpoint,
    entries: Vec<gleanit_crypto::roster::RosterEntry>,
    pinned_root: [u8; 32],
    pairing: String,
    handler: Arc<PairMaterialHandler>,
}
impl IndependentPair {
    async fn new(
        lifetime: Duration,
    ) -> std::result::Result<Self, Box<dyn std::error::Error + Send + Sync>> {
        use gleanit_crypto::roster::{RosterEntry, verify_prefix};
        let agent_a = AgentId::new_v4();
        let agent_b = AgentId::new_v4();
        let a = DeviceIdentity::generate(DeviceId::new_v4())?;
        let b = DeviceIdentity::generate(DeviceId::new_v4())?;
        let c = DeviceIdentity::generate(DeviceId::new_v4())?;
        let root_a = AccountRootKey::generate()?;
        let root_b = AccountRootKey::generate()?;
        let mut source_ring = EpochKeyRing::new_genesis(agent_a, &root_a, a.public_record())?;
        source_ring.add_device(&root_a, c.public_record())?;
        let original_b = EpochKeyRing::new_genesis(agent_b, &root_b, b.public_record())?;
        let na = node_with_ring(agent_a, &a, source_ring.clone()).await?;
        let nb = node_with_ring(agent_b, &b, original_b).await?;
        let mut target_ring = source_ring.clone();
        target_ring.add_device(&root_a, b.public_record())?;
        let sub = [2; 32];
        let pinned_root = root_a.verifying_key_bytes()?;
        let mut entries = Vec::new();
        let mut head = Checkpoint::default();
        let mut floor = head.clone();
        for change in target_ring.membership_log() {
            entries.push(RosterEntry::sign(
                &root_a,
                &a,
                target_ring.epoch_key(change.epoch).ok_or("epoch")?,
                &sub,
                &head,
                change.clone(),
            )?);
            head = verify_prefix(&sub, agent_a, &pinned_root, &head, &entries)?.checkpoint;
            if head.height == 2 {
                floor = head.clone();
            }
        }
        let scope = KeyScope {
            authority: [1; 32],
            subject: sub,
            agent_id: agent_a,
            checkpoint: head,
        };
        let handler = Arc::new(PairMaterialHandler {
            scope: scope.clone(),
            root: root_a,
            peer: b.public_record(),
            members: vec![a.public_record(), c.public_record(), b.public_record()],
            epoch: target_ring.current_epoch_key().ok_or("epoch")?.clone(),
            epoch_number: target_ring.current_epoch().get(),
            corrupt_epoch: std::sync::atomic::AtomicBool::new(false),
            empty_members: std::sync::atomic::AtomicBool::new(false),
            calls: AtomicUsize::new(0),
            acks: AtomicUsize::new(0),
        });
        na.install_peer_key_handler(scope.clone(), handler.clone())?;
        nb.install_peer_key_handler(scope.clone(), Arc::new(ExpiredSnapshot))?;
        let pairing = "ab".repeat(32);
        for (node, peer) in [(&na, b.public_record()), (&nb, a.public_record())] {
            node.install_pairing_permit(PairingPermit::new(
                pairing.clone(),
                agent_a,
                peer,
                Instant::now() + lifetime,
            )?)?;
        }
        Ok(Self {
            na,
            nb,
            a,
            b,
            c,
            scope,
            floor,
            entries,
            pinned_root,
            pairing,
            handler,
        })
    }
    fn request(&self, kind: KeyKind) -> KeyRequest {
        KeyRequest {
            kind,
            pairing_id: Some(self.pairing.clone()),
            agent_id: self.scope.agent_id,
            sender_device_id: self.b.device_id(),
            recipient_device_id: self.a.device_id(),
            checkpoint: self.scope.checkpoint.clone(),
            snapshot_id: None,
            page_index: 0,
            cursor: None,
            limit: 64,
        }
    }
    fn evidence(&self, node: &FabricNode) -> Result<()> {
        node.install_pairing_checkpoint(&self.pairing, self.pinned_root, &self.floor, &self.entries)
    }
    async fn close(&self) {
        self.na.shutdown().await;
        self.nb.shutdown().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn independent_agent_needs_verified_pairing_evidence_for_members_and_epoch() -> TestResult {
    let f = IndependentPair::new(Duration::from_secs(30)).await?;
    // An evidence-free source cannot export members. Installing evidence on A
    // still must NOT permit B to publish received members without its own proof.
    {
        let mut channel = f.nb.open_peer_keys(f.na.endpoint_addr()?).await?;
        assert!(channel.request(f.request(KeyKind::Members)).await.is_err());
    }
    f.evidence(&f.na)?;
    f.handler.empty_members.store(true, Ordering::SeqCst);
    {
        let mut channel = f.nb.open_peer_keys(f.na.endpoint_addr()?).await?;
        assert!(
            channel.request(f.request(KeyKind::Members)).await.is_err(),
            "even an empty signed terminal Members page requires local evidence"
        );
    }
    f.handler.empty_members.store(false, Ordering::SeqCst);
    f.evidence(&f.nb)?;
    let mut channel = f.nb.open_peer_keys(f.na.endpoint_addr()?).await?;
    let page = channel.request(f.request(KeyKind::Members)).await?;
    assert_eq!(page.items.len(), 3);
    assert!(
        page.items
            .iter()
            .any(|i| matches!(i,KeyItem::Member{device_id,..}if *device_id==f.c.device_id())),
        "complete active roster includes the third member"
    );
    drop(channel);
    let mut channel = f.nb.open_peer_keys(f.na.endpoint_addr()?).await?;
    assert_eq!(
        channel
            .request(f.request(KeyKind::Epochs))
            .await?
            .items
            .len(),
        1
    );
    let mut ordinary = f.request(KeyKind::Members);
    ordinary.pairing_id = None;
    drop(channel);
    let mut channel = f.nb.open_peer_keys(f.na.endpoint_addr()?).await?;
    assert!(
        channel.request(ordinary).await.is_err(),
        "pairing evidence is not normal membership authority"
    );
    assert!(f.na.connect_peer(f.nb.endpoint_addr()?).await.is_err());
    assert!(f.nb.connect_peer(f.na.endpoint_addr()?).await.is_err());
    for (from, to) in [(&f.na, &f.nb), (&f.nb, &f.na)] {
        for request in [
            gleanit_fabric::FabricRpcRequest::Ping {
                agent_id: from.agent_id(),
                sender_device_id: from.device_id(),
            },
            gleanit_fabric::FabricRpcRequest::PullPackfiles {
                agent_id: from.agent_id(),
                sender_device_id: from.device_id(),
                known_heads: vec![],
            },
            gleanit_fabric::FabricRpcRequest::ExecuteRemoteWorkerTask {
                agent_id: from.agent_id(),
                requester_device_id: from.device_id(),
                witness_epoch: 1,
                task: gleanit_fabric::RemoteWorkerTaskSpec {
                    run_id: gleanit_types::RunId::new_v4(),
                    title: "synthetic denied task".into(),
                    required_tags: vec![],
                    worker_shell_script: ":".into(),
                    workspace_files: std::collections::BTreeMap::new(),
                    verifier_suite_files: std::collections::BTreeMap::new(),
                    verifier_shell_cmd: None,
                },
            },
        ] {
            assert!(
                from.send_rpc(to.endpoint_addr()?, &request).await.is_err(),
                "pairing evidence must not authorize payload or worker RPC"
            );
        }
    }
    f.handler.corrupt_epoch.store(true, Ordering::SeqCst);
    {
        let mut channel = f.nb.open_peer_keys(f.na.endpoint_addr()?).await?;
        assert!(
            channel.request(f.request(KeyKind::Epochs)).await.is_err(),
            "sealed 32-byte key must match the verified epoch commitment"
        );
    }
    f.handler.corrupt_epoch.store(false, Ordering::SeqCst);
    assert_eq!(f.handler.calls.load(Ordering::SeqCst), 5);
    assert_eq!(f.handler.acks.load(Ordering::SeqCst), 0);
    f.close().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pairing_checkpoint_rejects_forgery_rollback_missing_local_and_mismatched_public_keys()
-> TestResult {
    use gleanit_crypto::roster::{RosterEntry, verify_prefix};
    let f = IndependentPair::new(Duration::from_secs(30)).await?;
    assert!(
        f.nb.install_pairing_checkpoint(
            &f.pairing,
            AccountRootKey::generate()?.verifying_key_bytes()?,
            &f.floor,
            &f.entries
        )
        .is_err()
    );
    let mut forged = f.entries.clone();
    forged[2].writer_signature = "00".repeat(64);
    assert!(
        f.nb.install_pairing_checkpoint(&f.pairing, f.pinned_root, &f.floor, &forged)
            .is_err()
    );
    assert!(
        f.nb.install_pairing_checkpoint(
            &f.pairing,
            f.pinned_root,
            &f.scope.checkpoint,
            &f.entries[..2]
        )
        .is_err(),
        "history cannot fall below retained floor"
    );
    let mut wrong_floor = f.floor.clone();
    wrong_floor.tip = "ff".repeat(32);
    assert!(
        f.nb.install_pairing_checkpoint(&f.pairing, f.pinned_root, &wrong_floor, &f.entries)
            .is_err()
    );
    let mut wrong_b_xwing = f.b.public_record();
    wrong_b_xwing.xwing_pubkey = f.c.public_record().xwing_pubkey;
    let mut wrong_a_xwing = f.a.public_record();
    wrong_a_xwing.xwing_pubkey = f.c.public_record().xwing_pubkey;
    let mut wrong_b_ed = f.b.public_record();
    wrong_b_ed.ed25519_pubkey = *DeviceIdentity::generate(DeviceId::new_v4())?.ed25519_public_key();
    for records in [
        vec![f.a.public_record(), f.c.public_record()],
        vec![f.a.public_record(), f.c.public_record(), wrong_b_xwing],
        vec![wrong_a_xwing, f.c.public_record(), f.b.public_record()],
        vec![f.a.public_record(), f.c.public_record(), wrong_b_ed],
    ] {
        // These histories are correctly signed with the actual source root and
        // their own exact head: rejection must check real TLS device key material.
        let mut entries = Vec::new();
        let mut head = Checkpoint::default();
        for record in records {
            let change = f.handler.root.sign_membership_change(
                f.scope.agent_id,
                gleanit_types::Epoch::new(1),
                gleanit_crypto::MemberOperation::AddDevice,
                &record,
            )?;
            entries.push(RosterEntry::sign(
                &f.handler.root,
                &f.a,
                &f.handler.epoch,
                &f.scope.subject,
                &head,
                change,
            )?);
            head = verify_prefix(
                &f.scope.subject,
                f.scope.agent_id,
                &f.pinned_root,
                &head,
                &entries,
            )?
            .checkpoint;
        }
        let scope = KeyScope {
            checkpoint: head,
            ..f.scope.clone()
        };
        f.nb.install_peer_key_handler(scope, Arc::new(ExpiredSnapshot))?;
        f.nb.install_pairing_permit(PairingPermit::new(
            f.pairing.clone(),
            f.scope.agent_id,
            f.a.public_record(),
            Instant::now() + Duration::from_secs(30),
        )?)?;
        assert!(
            f.nb.install_pairing_checkpoint(
                &f.pairing,
                f.pinned_root,
                &Checkpoint::default(),
                &entries
            )
            .is_err()
        );
    }
    f.close().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pairing_evidence_does_not_survive_expiry_revocation_or_handler_replacement() -> TestResult
{
    for transition in ["expiry", "revoke", "replace"] {
        let f = IndependentPair::new(if transition == "expiry" {
            Duration::from_secs(2)
        } else {
            Duration::from_secs(30)
        })
        .await?;
        f.evidence(&f.na)?;
        f.evidence(&f.nb)?;
        f.nb.shutdown().await;
        let raw = raw_endpoint(&f.b).await?;
        let conn = ready_raw_keys(&raw, f.na.endpoint_addr()?).await?;
        match transition {
            "revoke" => f.na.revoke_pairing_permit(&f.pairing)?,
            "replace" => {
                f.na.install_peer_key_handler(f.scope.clone(), f.handler.clone())?
            }
            _ => {}
        }
        assert_remote_authorization_close(&conn, Duration::from_secs(4)).await?;
        f.na.install_pairing_permit(PairingPermit::new(
            f.pairing.clone(),
            f.scope.agent_id,
            f.b.public_record(),
            Instant::now() + Duration::from_secs(30),
        )?)?;
        let conn = ready_raw_keys(&raw, f.na.endpoint_addr()?).await?;
        let (mut send, mut recv) = conn.open_bi().await?;
        send.write_all(&serde_json::to_vec(&f.request(KeyKind::Members))?)
            .await?;
        send.finish()?;
        assert!(
            recv.read_to_end(gleanit_fabric::peer_keys::MAX_PAGE_BYTES)
                .await
                .is_err(),
            "{transition}: old evidence survived renewed permit"
        );
        f.evidence(&f.na)?;
        let conn = ready_raw_keys(&raw, f.na.endpoint_addr()?).await?;
        let (mut send, mut recv) = conn.open_bi().await?;
        send.write_all(&serde_json::to_vec(&f.request(KeyKind::Members))?)
            .await?;
        send.finish()?;
        let page: KeyPage = serde_json::from_slice(
            &recv
                .read_to_end(gleanit_fabric::peer_keys::MAX_PAGE_BYTES)
                .await?,
        )?;
        page.verify(&f.scope, f.a.ed25519_public_key())?;
        assert_eq!(page.items.len(), 3);
        assert_eq!(f.handler.calls.load(Ordering::SeqCst), 2);
        raw.close().await;
        f.close().await;
    }
    Ok(())
}

struct RootHandler {
    peer: gleanit_crypto::DevicePublicRecord,
    calls: AtomicUsize,
    acks: AtomicUsize,
}
impl PeerKeyHandler for RootHandler {
    fn revalidate_cached_page(
        &self,
        context: &PeerKeyContext,
        request: &KeyRequest,
        cached: &KeyPage,
    ) -> Result<()> {
        fixture_cached_binding(context, request, cached, &self.peer)?;
        // This fixture's root bytes are immutable; it never serves other kinds.
        if request.kind != KeyKind::PairRoot || cached.snapshot_id != "snapshot-1" {
            return Err(gleanit_fabric::peer_keys::snapshot_expired());
        }
        Ok(())
    }
    fn page(&self, context: &PeerKeyContext, request: &KeyRequest) -> Result<KeyPage> {
        assert_eq!(context.peer_device_id(), self.peer.device_id);
        assert_eq!(context.peer_public_key(), &self.peer.ed25519_pubkey);
        self.calls.fetch_add(1, Ordering::SeqCst);
        let name = format!(
            "pair/{}/root",
            request.pairing_id.as_deref().unwrap_or_default()
        );
        let sealed = seal_for_device(request.agent_id, &self.peer, &name, &[9; 32])?;
        Ok(KeyPage::reply(
            request,
            "snapshot-1".into(),
            vec![],
            vec![KeyItem::Secret(SecretItem {
                name,
                sealed: sealed.into(),
            })],
            None,
        ))
    }
    fn pair_ack(&self, _context: &PeerKeyContext, _ack: &PairAck) -> Result<()> {
        self.acks.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
}

async fn node(agent_id: AgentId, device: &DeviceIdentity) -> Result<FabricNode> {
    let root = AccountRootKey::generate()?;
    FabricNode::bind(
        FabricNodeConfig {
            agent_id,
            device: device.clone(),
            epoch_ring: EpochKeyRing::new_genesis(agent_id, &root, device.public_record())?,
            bind_ipv4: Some("127.0.0.1:0".parse().map_err(|_| {
                gleanit_types::GleanItError::PermissionDenied {
                    detail: "test address".into(),
                }
            })?),
            enable_mdns: false,
            discover_overlay_interfaces: false,
            relay: None,
            local_capabilities: None,
        },
        None,
    )
    .await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn permit_opens_only_keys_and_signed_root_ack_reaches_handler() -> TestResult {
    let agent = AgentId::new_v4();
    let a = DeviceIdentity::generate(DeviceId::new_v4())?;
    let b = DeviceIdentity::generate(DeviceId::new_v4())?;
    let na = node(agent, &a).await?;
    let nb = node(agent, &b).await?;
    assert!(nb.connect_peer(na.endpoint_addr()?).await.is_err());
    assert!(nb.open_peer_keys(na.endpoint_addr()?).await.is_err());
    let scope = KeyScope {
        authority: [1; 32],
        subject: [2; 32],
        agent_id: agent,
        checkpoint: Checkpoint::default(),
    };
    let ha = Arc::new(RootHandler {
        peer: b.public_record(),
        calls: AtomicUsize::new(0),
        acks: AtomicUsize::new(0),
    });
    let hb = Arc::new(RootHandler {
        peer: a.public_record(),
        calls: AtomicUsize::new(0),
        acks: AtomicUsize::new(0),
    });
    na.install_peer_key_handler(scope.clone(), ha.clone())?;
    nb.install_peer_key_handler(scope.clone(), hb)?;
    assert!(nb.open_peer_keys(na.endpoint_addr()?).await.is_err());
    let pairing = "ab".repeat(32);
    for (node, peer) in [(&na, b.public_record()), (&nb, a.public_record())] {
        node.install_pairing_permit(PairingPermit::new(
            pairing.clone(),
            agent,
            peer,
            Instant::now() + Duration::from_secs(30),
        )?)?;
    }
    assert!(nb.connect_peer(na.endpoint_addr()?).await.is_err());
    let mut channel = nb.open_peer_keys(na.endpoint_addr()?).await?;
    let request = KeyRequest {
        kind: KeyKind::PairRoot,
        pairing_id: Some(pairing.clone()),
        agent_id: agent,
        sender_device_id: b.device_id(),
        recipient_device_id: a.device_id(),
        checkpoint: scope.checkpoint.clone(),
        snapshot_id: None,
        page_index: 0,
        cursor: None,
        limit: 64,
    };
    let page = channel.request(request.clone()).await?;
    assert_eq!(page.sender_device_id, a.device_id());
    assert_eq!(page.recipient_device_id, b.device_id());
    assert!(page.next_cursor.is_none());
    assert_eq!(ha.calls.load(Ordering::SeqCst), 1);
    assert_eq!(
        channel.request(request).await?,
        page,
        "exact retries are idempotent"
    );
    assert_eq!(ha.calls.load(Ordering::SeqCst), 1);
    assert_eq!(
        ha.acks.load(Ordering::SeqCst),
        0,
        "receiving a root must not acknowledge adoption"
    );
    channel.acknowledge_root(&page).await?;
    assert_eq!(ha.acks.load(Ordering::SeqCst), 1);
    channel.acknowledge_root(&page).await?;
    assert_eq!(
        ha.acks.load(Ordering::SeqCst),
        1,
        "identical ACK must not invoke the handler twice"
    );
    na.revoke_pairing_permit(&pairing)?;
    assert!(channel.acknowledge_root(&page).await.is_err());
    assert!(nb.open_peer_keys(na.endpoint_addr()?).await.is_err());
    na.shutdown().await;
    nb.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn expired_unconnected_permits_are_pruned_before_capacity_and_duplicate_checks() -> TestResult
{
    let agent = AgentId::new_v4();
    let a = DeviceIdentity::generate(DeviceId::new_v4())?;
    let b = DeviceIdentity::generate(DeviceId::new_v4())?;
    let na = node(agent, &a).await?;
    na.install_peer_key_handler(
        KeyScope {
            authority: [1; 32],
            subject: [2; 32],
            agent_id: agent,
            checkpoint: Checkpoint::default(),
        },
        Arc::new(ExpiredSnapshot),
    )?;
    let deadline = Instant::now() + Duration::from_secs(1);
    for index in 0..64 {
        na.install_pairing_permit(PairingPermit::new(
            format!("{index:064x}"),
            agent,
            b.public_record(),
            deadline,
        )?)?;
    }
    assert!(
        na.install_pairing_permit(PairingPermit::new(
            format!("{:064x}", 64),
            agent,
            b.public_record(),
            Instant::now() + Duration::from_secs(30)
        )?)
        .is_err(),
        "live permits still enforce capacity"
    );
    tokio::time::sleep_until(tokio::time::Instant::from_std(
        deadline + Duration::from_millis(20),
    ))
    .await;
    // No dial, allowed(), monitor or manual revocation can prune this table.
    na.install_pairing_permit(PairingPermit::new(
        format!("{:064x}", 64),
        agent,
        b.public_record(),
        Instant::now() + Duration::from_secs(30),
    )?)?;
    na.install_pairing_permit(PairingPermit::new(
        format!("{:064x}", 0),
        agent,
        b.public_record(),
        Instant::now() + Duration::from_secs(30),
    )?)?;
    assert!(
        na.install_pairing_permit(PairingPermit::new(
            format!("{:064x}", 0),
            agent,
            b.public_record(),
            Instant::now() + Duration::from_secs(30)
        )?)
        .is_err(),
        "live duplicate remains rejected"
    );
    // Check duplicate-ID cleanup independently, with spare capacity and no
    // intervening installation that could have already removed the expired ID.
    let reused_id = "ff".repeat(32);
    let deadline = Instant::now() + Duration::from_millis(80);
    na.install_pairing_permit(PairingPermit::new(
        reused_id.clone(),
        agent,
        b.public_record(),
        deadline,
    )?)?;
    tokio::time::sleep_until(tokio::time::Instant::from_std(
        deadline + Duration::from_millis(20),
    ))
    .await;
    na.install_pairing_permit(PairingPermit::new(
        reused_id,
        agent,
        b.public_record(),
        Instant::now() + Duration::from_secs(30),
    )?)?;
    na.shutdown().await;
    Ok(())
}

#[test]
fn exact_array_projection_and_signature_bind_every_scope_and_page_field() -> TestResult {
    let a = DeviceIdentity::generate(DeviceId::new_v4())?;
    let b = DeviceIdentity::generate(DeviceId::new_v4())?;
    let scope = KeyScope {
        authority: [1; 32],
        subject: [2; 32],
        agent_id: AgentId::new_v4(),
        checkpoint: Checkpoint::default(),
    };
    let req = KeyRequest {
        kind: KeyKind::PairRoot,
        pairing_id: Some("ab".repeat(32)),
        agent_id: scope.agent_id,
        sender_device_id: b.device_id(),
        recipient_device_id: a.device_id(),
        checkpoint: scope.checkpoint.clone(),
        snapshot_id: None,
        page_index: 0,
        cursor: None,
        limit: 64,
    };
    let name = format!("pair/{}/root", "ab".repeat(32));
    let sealed = seal_for_device(scope.agent_id, &b.public_record(), &name, &[9; 32])?;
    let mut page = KeyPage::reply(
        &req,
        "snapshot-1".into(),
        vec![],
        vec![KeyItem::Secret(SecretItem {
            name: name.clone(),
            sealed: sealed.clone().into(),
        })],
        None,
    );
    let expected = serde_json::json!([
        "gleanit/keys-page/v1",
        "01".repeat(32),
        "02".repeat(32),
        "pair_root",
        "ab".repeat(32),
        scope.agent_id,
        a.device_id(),
        b.device_id(),
        0,
        "00".repeat(32),
        "snapshot-1",
        0,
        null,
        [],
        [[
            name,
            [sealed.aad_utf8, sealed.ciphertext_hex, sealed.hpke_enc_hex]
        ]],
        null
    ]);
    assert_eq!(page.signing_bytes(&scope)?, serde_json::to_vec(&expected)?);
    page.sign(&scope, &a)?;
    page.verify(&scope, a.ed25519_public_key())?;
    let mut wrong = scope.clone();
    wrong.authority[0] ^= 1;
    assert!(page.verify(&wrong, a.ed25519_public_key()).is_err());
    wrong = scope.clone();
    wrong.subject[0] ^= 1;
    assert!(page.verify(&wrong, a.ed25519_public_key()).is_err());
    wrong = scope.clone();
    wrong.checkpoint.height += 1;
    assert!(page.verify(&wrong, a.ed25519_public_key()).is_err());
    assert!(page.verify(&scope, b.ed25519_public_key()).is_err());
    for field in [
        "pairing_id",
        "agent_id",
        "sender_device_id",
        "recipient_device_id",
        "snapshot_id",
        "page_index",
        "request_cursor",
        "heads",
        "next_cursor",
        "signature",
        "checkpoint",
    ] {
        let mut value = serde_json::to_value(&page)?;
        value[field] = match field {
            "agent_id" | "sender_device_id" | "recipient_device_id" => {
                serde_json::json!(AgentId::new_v4())
            }
            "page_index" => serde_json::json!(1),
            "heads" => serde_json::json!([[a.device_id(), 1]]),
            "signature" => serde_json::json!("00".repeat(64)),
            "checkpoint" => serde_json::json!({"height":1,"tip":"00".repeat(32)}),
            "pairing_id" => serde_json::json!("cd".repeat(32)),
            _ => serde_json::json!("changed"),
        };
        let bad: KeyPage = serde_json::from_value(value)?;
        assert!(
            bad.verify(&scope, a.ed25519_public_key()).is_err(),
            "{field}"
        );
    }
    let mut ack = PairAck::for_root(&page, &scope)?;
    ack.sign(&scope, &b)?;
    ack.verify(&scope, b.ed25519_public_key())?;
    ack.root_reply_digest = "ff".repeat(32);
    assert!(ack.verify(&scope, b.ed25519_public_key()).is_err());
    assert!(
        PairingPermit::confirm_fingerprint(&"aa".repeat(64), &"bb".repeat(64), &"00".repeat(32))
            .is_err()
    );
    Ok(())
}

async fn raw_endpoint(
    device: &DeviceIdentity,
) -> std::result::Result<iroh::Endpoint, Box<dyn std::error::Error + Send + Sync>> {
    Ok(iroh::Endpoint::builder(iroh::endpoint::presets::Minimal)
        .secret_key(iroh::SecretKey::from_bytes(device.ed25519_seed()))
        .relay_mode(iroh::RelayMode::Disabled)
        .alpns(vec![gleanit_fabric::peer_keys::KEYS_ALPN.to_vec()])
        .clear_ip_transports()
        .bind_addr("127.0.0.1:0".parse::<std::net::SocketAddr>()?)?
        .bind()
        .await?)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn readiness_diagnostics_classify_fixed_quic_errors_without_remote_text() -> TestResult {
    enum Action {
        Close(u32, &'static [u8]),
        Reply(&'static [u8]),
        Reset,
    }
    const CANARY: &str = "READINESS_REMOTE_CANARY";
    let cases = [
        (
            Action::Close(403, b"PATH_WAIT_TIMEOUT"),
            Some("keys readiness PATH_WAIT_TIMEOUT"),
        ),
        (
            Action::Close(403, b"AUTH_DENIED"),
            Some("keys readiness AUTH_DENIED"),
        ),
        (
            Action::Close(403, b"DIRECT_NO_SELECTED"),
            Some("keys readiness DIRECT_NO_SELECTED"),
        ),
        (
            Action::Close(403, b"DIRECT_CLOSED"),
            Some("keys readiness DIRECT_CLOSED"),
        ),
        (
            Action::Close(403, b"DIRECT_NOT_IP"),
            Some("keys readiness DIRECT_NOT_IP"),
        ),
        (
            Action::Close(403, b"DIRECT_STATE_CHANGED"),
            Some("keys readiness DIRECT_STATE_CHANGED"),
        ),
        (
            Action::Close(403, b"READ_TIMEOUT"),
            Some("keys readiness READ_TIMEOUT"),
        ),
        (
            Action::Close(403, b"READ_ERROR"),
            Some("keys readiness READ_ERROR"),
        ),
        (
            Action::Close(403, b"READY_WRITE_ERROR"),
            Some("keys readiness READY_WRITE_ERROR"),
        ),
        (
            Action::Close(403, b"AUTH_DENIED READINESS_REMOTE_CANARY"),
            Some("keys rejected"),
        ),
        (
            Action::Close(403, b"key authorization unavailable"),
            Some("keys readiness authorization unavailable"),
        ),
        (
            Action::Close(403, b"key authorization changed"),
            Some("keys readiness authorization changed"),
        ),
        (
            Action::Close(403, b"key authorization expired"),
            Some("keys readiness authorization expired"),
        ),
        (
            Action::Close(403, b"key direct path unavailable"),
            Some("keys readiness direct path unavailable"),
        ),
        (
            Action::Close(403, b"key readiness stream unavailable"),
            Some("keys readiness stream unavailable"),
        ),
        (
            Action::Close(403, b"invalid or expired key exchange"),
            Some("keys rejected"),
        ),
        (
            Action::Close(403, b"READINESS_REMOTE_CANARY"),
            Some("keys rejected"),
        ),
        (
            Action::Close(403, b"key authorization expired READINESS_REMOTE_CANARY"),
            Some("keys rejected"),
        ),
        (
            Action::Close(499, b"key authorization expired"),
            Some("keys rejected"),
        ),
        (
            Action::Reply(b"READINESS_REMOTE_CANARY"),
            Some("keys readiness stream unavailable"),
        ),
        (Action::Reply(&[0]), Some("keys readiness rejected")),
        (Action::Reset, Some("keys readiness stream unavailable")),
        (Action::Reply(&[1]), None),
    ];
    let agent = AgentId::new_v4();
    let a = DeviceIdentity::generate(DeviceId::new_v4())?;
    let b = DeviceIdentity::generate(DeviceId::new_v4())?;
    let raw = raw_endpoint(&a).await?;
    let nb = node(agent, &b).await?;
    nb.install_peer_key_handler(
        KeyScope {
            authority: [1; 32],
            subject: [2; 32],
            agent_id: agent,
            checkpoint: Checkpoint::default(),
        },
        Arc::new(ExpiredSnapshot),
    )?;
    nb.install_pairing_permit(PairingPermit::new(
        "ab".repeat(32),
        agent,
        a.public_record(),
        Instant::now() + Duration::from_secs(30),
    )?)?;
    let server = async {
        let mut received = 0;
        for (action, _) in &cases {
            let conn = raw
                .accept()
                .await
                .ok_or("readiness fixture accept ended")?
                .await?;
            let (mut send, mut recv) = conn.accept_bi().await?;
            assert!(recv.read_to_end(1).await?.is_empty());
            received += 1;
            match action {
                Action::Close(code, reason) => conn.close((*code).into(), reason),
                Action::Reply(bytes) => {
                    send.write_all(bytes).await?;
                    let _ = send.finish();
                }
                Action::Reset => {
                    send.reset(987u32.into())?;
                }
            }
            // Keep the fixture connection alive so a stream error is not hidden
            // by dropping the last handle. No retry or timer changes in transport.
            conn.closed().await;
        }
        Ok::<_, Box<dyn std::error::Error + Send + Sync>>(received)
    };
    let client = async {
        for (_, expected) in &cases {
            match nb.open_peer_keys(raw.addr()).await {
                Ok(channel) => {
                    assert!(
                        expected.is_none(),
                        "readiness rejection unexpectedly succeeded"
                    );
                    drop(channel);
                }
                Err(error) => {
                    let exposed = format!("{error} {error:?}");
                    assert!(
                        !exposed.contains(CANARY),
                        "remote reason or response leaked into public error"
                    );
                    let gleanit_types::GleanItError::PermissionDenied { detail } = error else {
                        return Err("unexpected readiness error type".into());
                    };
                    assert_eq!(Some(detail.as_str()), *expected);
                }
            }
        }
        Ok::<_, Box<dyn std::error::Error + Send + Sync>>(())
    };
    let (received, ()) = tokio::time::timeout(Duration::from_secs(10), async {
        tokio::try_join!(server, client)
    })
    .await??;
    assert_eq!(
        received, 23,
        "every diagnostic must exercise a real authenticated QUIC readiness stream"
    );
    raw.close().await;
    nb.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn readiness_open_timeout_identifies_stream_credit_or_reply_without_new_deadlines()
-> TestResult {
    for (streams, expected) in [
        (0u32, "keys readiness OPEN_BI_TIMEOUT"),
        (1, "keys readiness OPEN_REPLY_TIMEOUT"),
    ] {
        let agent = AgentId::new_v4();
        let a = DeviceIdentity::generate(DeviceId::new_v4())?;
        let b = DeviceIdentity::generate(DeviceId::new_v4())?;
        let raw = iroh::Endpoint::builder(iroh::endpoint::presets::Minimal)
            .secret_key(iroh::SecretKey::from_bytes(a.ed25519_seed()))
            .relay_mode(iroh::RelayMode::Disabled)
            .alpns(vec![gleanit_fabric::peer_keys::KEYS_ALPN.to_vec()])
            .transport_config(
                iroh::endpoint::QuicTransportConfig::builder()
                    .max_concurrent_bidi_streams(streams.into())
                    .build(),
            )
            .clear_ip_transports()
            .bind_addr(std::net::SocketAddr::from(([127, 0, 0, 1], 0)))?
            .bind()
            .await?;
        let nb = node(agent, &b).await?;
        nb.install_peer_key_handler(
            KeyScope {
                authority: [1; 32],
                subject: [2; 32],
                agent_id: agent,
                checkpoint: Checkpoint::default(),
            },
            Arc::new(ExpiredSnapshot),
        )?;
        nb.install_pairing_permit(PairingPermit::new(
            "ab".repeat(32),
            agent,
            a.public_record(),
            Instant::now() + Duration::from_secs(20),
        )?)?;
        let server = async {
            let conn = raw.accept().await.ok_or("synthetic accept ended")?.await?;
            if streams == 1 {
                let (_send, mut recv) = conn.accept_bi().await?;
                assert!(recv.read_to_end(1).await?.is_empty());
                // Keep the reply stream open without writing. Only the existing
                // absolute OPEN deadline terminates this readiness attempt.
                conn.closed().await;
            } else {
                conn.closed().await;
            }
            Ok::<_, Box<dyn std::error::Error + Send + Sync>>(())
        };
        let client = async {
            let started = Instant::now();
            let error = nb
                .open_peer_keys(raw.addr())
                .await
                .err()
                .ok_or("unexpected readiness success")?;
            assert!(started.elapsed() >= Duration::from_secs(3));
            let gleanit_types::GleanItError::PermissionDenied { detail } = error else {
                return Err("unexpected readiness error class".into());
            };
            assert_eq!(detail, expected);
            Ok::<_, Box<dyn std::error::Error + Send + Sync>>(())
        };
        tokio::time::timeout(Duration::from_secs(6), async {
            tokio::try_join!(server, client)
        })
        .await??;
        raw.close().await;
        nb.shutdown().await;
    }
    Ok(())
}

struct ReadinessLookalikeMaterial(AtomicUsize);
impl PeerKeyHandler for ReadinessLookalikeMaterial {
    fn page(&self, _: &PeerKeyContext, _: &KeyRequest) -> Result<KeyPage> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Err(gleanit_types::GleanItError::PermissionDenied {
            detail: "key authorization expired".into(),
        })
    }
    fn revalidate_cached_page(
        &self,
        _: &PeerKeyContext,
        _: &KeyRequest,
        _: &KeyPage,
    ) -> Result<()> {
        Err(gleanit_fabric::peer_keys::snapshot_expired())
    }
    fn pair_ack(&self, _: &PeerKeyContext, _: &PairAck) -> Result<()> {
        Err(test_error())
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn readiness_server_labels_read_failures_but_never_material_errors() -> TestResult {
    let agent = AgentId::new_v4();
    let a = DeviceIdentity::generate(DeviceId::new_v4())?;
    let b = DeviceIdentity::generate(DeviceId::new_v4())?;
    let na = node(agent, &a).await?;
    let raw = raw_endpoint(&b).await?;
    let handler = Arc::new(ReadinessLookalikeMaterial(AtomicUsize::new(0)));
    na.install_peer_key_handler(
        KeyScope {
            authority: [1; 32],
            subject: [2; 32],
            agent_id: agent,
            checkpoint: Checkpoint::default(),
        },
        handler.clone(),
    )?;
    let pair = "ab".repeat(32);
    na.install_pairing_permit(PairingPermit::new(
        pair.clone(),
        agent,
        b.public_record(),
        Instant::now() + Duration::from_secs(30),
    )?)?;
    let request = KeyRequest {
        kind: KeyKind::PairRoot,
        pairing_id: Some(pair),
        agent_id: agent,
        sender_device_id: b.device_id(),
        recipient_device_id: a.device_id(),
        checkpoint: Checkpoint::default(),
        snapshot_id: None,
        page_index: 0,
        cursor: None,
        limit: 64,
    };
    for expected in [
        b"invalid or expired key exchange".as_slice(),
        b"READ_ERROR".as_slice(),
        b"READ_TIMEOUT".as_slice(),
    ] {
        let conn = ready_raw_keys(&raw, na.endpoint_addr()?).await?;
        let (mut send, _recv) = conn.open_bi().await?;
        if expected == b"invalid or expired key exchange" {
            send.write_all(&serde_json::to_vec(&request)?).await?;
            send.finish()?;
        } else {
            send.write_all(b"{").await?;
            if expected == b"READ_ERROR" {
                send.reset(987u32.into())?;
            }
            // READ_TIMEOUT intentionally leaves FIN pending. Await the existing
            // server deadline without adding a sleep/retry or changing its timer.
        }
        let close = tokio::time::timeout(Duration::from_secs(7), conn.closed()).await?;
        assert!(
            matches!(close,iroh::endpoint::ConnectionError::ApplicationClosed(ref c) if c.error_code==403u32.into() && c.reason.as_ref()==expected),
            "server diagnostic was not the expected fixed stage"
        );
    }
    assert_eq!(
        handler.0.load(Ordering::SeqCst),
        1,
        "only the material request may reach the handler"
    );
    raw.close().await;
    na.shutdown().await;
    Ok(())
}

async fn ready_raw_keys(
    raw: &iroh::Endpoint,
    addr: iroh::EndpointAddr,
) -> std::result::Result<iroh::endpoint::Connection, Box<dyn std::error::Error + Send + Sync>> {
    let conn = raw
        .connect(addr, gleanit_fabric::peer_keys::KEYS_ALPN)
        .await?;
    let (mut send, mut recv) = conn.open_bi().await?;
    send.finish()?;
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(2), recv.read_to_end(1)).await??,
        [1]
    );
    assert!(
        conn.close_reason().is_none(),
        "connection must be open before lifecycle transition"
    );
    Ok(conn)
}

async fn assert_remote_authorization_close(
    conn: &iroh::endpoint::Connection,
    timeout: Duration,
) -> TestResult {
    let reason = tokio::time::timeout(timeout, conn.closed()).await?;
    assert!(
        matches!(&reason, iroh::endpoint::ConnectionError::ApplicationClosed(close) if close.error_code == 403u32.into()),
        "expected explicit remote authorization close, got {reason:?}"
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn permit_expiry_closes_idle_existing_key_connection() -> TestResult {
    let agent = AgentId::new_v4();
    let a = DeviceIdentity::generate(DeviceId::new_v4())?;
    let b = DeviceIdentity::generate(DeviceId::new_v4())?;
    let na = node(agent, &a).await?;
    let raw = raw_endpoint(&b).await?;
    na.install_peer_key_handler(
        KeyScope {
            authority: [1; 32],
            subject: [2; 32],
            agent_id: agent,
            checkpoint: Checkpoint::default(),
        },
        Arc::new(ExpiredSnapshot),
    )?;
    na.install_pairing_permit(PairingPermit::new(
        "ab".repeat(32),
        agent,
        b.public_record(),
        Instant::now() + Duration::from_secs(1),
    )?)?;
    let conn = ready_raw_keys(&raw, na.endpoint_addr()?).await?;
    // No subsequent dial/request/allowed() call: only the server's monitor can
    // close this already-established idle QUIC connection on expiry.
    assert_remote_authorization_close(&conn, Duration::from_secs(3)).await?;
    raw.close().await;
    na.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn handler_replacement_closes_existing_connection_and_clears_old_permits() -> TestResult {
    let agent = AgentId::new_v4();
    let a = DeviceIdentity::generate(DeviceId::new_v4())?;
    let b = DeviceIdentity::generate(DeviceId::new_v4())?;
    let na = node(agent, &a).await?;
    let raw = raw_endpoint(&b).await?;
    let mut scope = KeyScope {
        authority: [1; 32],
        subject: [2; 32],
        agent_id: agent,
        checkpoint: Checkpoint::default(),
    };
    na.install_peer_key_handler(scope.clone(), Arc::new(ExpiredSnapshot))?;
    let pair = "ab".repeat(32);
    na.install_pairing_permit(PairingPermit::new(
        pair.clone(),
        agent,
        b.public_record(),
        Instant::now() + Duration::from_secs(30),
    )?)?;
    let conn = ready_raw_keys(&raw, na.endpoint_addr()?).await?;
    scope.subject = [3; 32];
    na.install_peer_key_handler(scope, Arc::new(ExpiredSnapshot))?;
    assert_remote_authorization_close(&conn, Duration::from_secs(2)).await?;
    assert!(
        ready_raw_keys(&raw, na.endpoint_addr()?).await.is_err(),
        "old permit must not survive handler replacement"
    );
    na.install_pairing_permit(PairingPermit::new(
        pair,
        agent,
        b.public_record(),
        Instant::now() + Duration::from_secs(30),
    )?)?;
    let replacement_conn = ready_raw_keys(&raw, na.endpoint_addr()?).await?;
    assert!(replacement_conn.close_reason().is_none());
    raw.close().await;
    na.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn malicious_tls_requests_never_reach_handler_and_permit_never_opens_payload() -> TestResult {
    let agent = AgentId::new_v4();
    let a = DeviceIdentity::generate(DeviceId::new_v4())?;
    let b = DeviceIdentity::generate(DeviceId::new_v4())?;
    let impostor = DeviceIdentity::generate(DeviceId::new_v4())?;
    let na = node(agent, &a).await?;
    let raw = raw_endpoint(&b).await?;
    let bad_raw = raw_endpoint(&impostor).await?;
    let scope = KeyScope {
        authority: [1; 32],
        subject: [2; 32],
        agent_id: agent,
        checkpoint: Checkpoint::default(),
    };
    let handler = Arc::new(RootHandler {
        peer: b.public_record(),
        calls: AtomicUsize::new(0),
        acks: AtomicUsize::new(0),
    });
    na.install_peer_key_handler(scope.clone(), handler.clone())?;
    let pair = "ab".repeat(32);
    na.install_pairing_permit(PairingPermit::new(
        pair.clone(),
        agent,
        b.public_record(),
        Instant::now() + Duration::from_secs(30),
    )?)?;
    // A completed local TLS handshake is insufficient: require the server to
    // accept an application stream before calling a connection authorized.
    for (endpoint, alpn) in [
        (&bad_raw, gleanit_fabric::peer_keys::KEYS_ALPN),
        (&raw, gleanit_fabric::FABRIC_ALPN),
        (&raw, b"/gleanit/scoped-pack/2".as_slice()),
    ] {
        let result = tokio::time::timeout(Duration::from_secs(2), async {
            let conn = endpoint
                .connect(na.endpoint_addr()?, alpn)
                .await
                .map_err(|_| "TLS denied")?;
            let (mut send, mut recv) = conn.open_bi().await.map_err(|_| "stream denied")?;
            send.finish().map_err(|_| "finish denied")?;
            recv.read_to_end(1).await.map_err(|_| "read denied")?;
            Ok::<_, Box<dyn std::error::Error + Send + Sync>>(())
        })
        .await;
        assert!(!matches!(result, Ok(Ok(()))), "unauthorized ALPN admitted");
    }
    let req = KeyRequest {
        kind: KeyKind::PairRoot,
        pairing_id: Some(pair),
        agent_id: agent,
        sender_device_id: b.device_id(),
        recipient_device_id: a.device_id(),
        checkpoint: scope.checkpoint,
        snapshot_id: None,
        page_index: 0,
        cursor: None,
        limit: 64,
    };
    let baseline = serde_json::to_value(&req)?;
    let mut bad = Vec::new();
    for (field, replacement) in [
        ("agent_id", serde_json::json!(AgentId::new_v4())),
        ("sender_device_id", serde_json::json!(a.device_id())),
        ("recipient_device_id", serde_json::json!(b.device_id())),
        ("pairing_id", serde_json::json!("ff".repeat(32))),
        ("pairing_id", serde_json::Value::Null),
        ("page_index", serde_json::json!(1)),
        ("cursor", serde_json::json!("unbound")),
        ("limit", serde_json::json!(65)),
        ("limit", serde_json::json!(0)),
        (
            "checkpoint",
            serde_json::json!({"height":1,"tip":"00".repeat(32)}),
        ),
        ("extra", serde_json::json!("no")),
    ] {
        let mut v = baseline.clone();
        v[field] = replacement;
        bad.push(serde_json::to_vec(&v)?);
    }
    let mut missing = baseline.clone();
    missing.as_object_mut().ok_or("object")?.remove("cursor");
    bad.push(serde_json::to_vec(&missing)?);
    bad.push(vec![b'x'; gleanit_fabric::peer_keys::MAX_PAGE_BYTES + 1]);
    for body in bad {
        let conn = raw
            .connect(na.endpoint_addr()?, gleanit_fabric::peer_keys::KEYS_ALPN)
            .await?;
        let (mut send, mut recv) = conn.open_bi().await?;
        let _ = send.write_all(&body).await;
        let _ = send.finish();
        let result = tokio::time::timeout(
            Duration::from_secs(2),
            recv.read_to_end(gleanit_fabric::peer_keys::MAX_PAGE_BYTES),
        )
        .await;
        assert!(
            matches!(result, Ok(Err(_))),
            "malformed request was not explicitly closed"
        );
    }
    assert_eq!(handler.calls.load(Ordering::SeqCst), 0);
    assert_eq!(handler.acks.load(Ordering::SeqCst), 0);
    raw.close().await;
    bad_raw.close().await;
    na.shutdown().await;
    Ok(())
}

#[test]
fn strict_dtos_reject_missing_nulls_unknown_nested_fields_and_secret_names() -> TestResult {
    let a = DeviceIdentity::generate(DeviceId::new_v4())?;
    let b = DeviceIdentity::generate(DeviceId::new_v4())?;
    let req = KeyRequest {
        kind: KeyKind::EntryKeys,
        pairing_id: None,
        agent_id: AgentId::new_v4(),
        sender_device_id: b.device_id(),
        recipient_device_id: a.device_id(),
        checkpoint: Checkpoint::default(),
        snapshot_id: None,
        page_index: 0,
        cursor: None,
        limit: 64,
    };
    for field in ["pairing_id", "snapshot_id", "cursor"] {
        let mut value = serde_json::to_value(&req)?;
        value.as_object_mut().ok_or("object")?.remove(field);
        assert!(
            serde_json::from_value::<KeyRequest>(value).is_err(),
            "missing {field}"
        );
    }
    let mut noncanonical = serde_json::to_value(&req)?;
    noncanonical["agent_id"] = serde_json::json!("AAAAAAAA-AAAA-4AAA-8AAA-AAAAAAAAAAAA");
    assert!(serde_json::from_value::<KeyRequest>(noncanonical).is_err());
    let sealed = seal_for_device(
        req.agent_id,
        &b.public_record(),
        "sea.entry-key/memory/test",
        &[8; 32],
    )?;
    let item = KeyItem::Secret(SecretItem {
        name: "sea.entry-key/memory/test".into(),
        sealed: sealed.into(),
    });
    let mut page = KeyPage::reply(
        &req,
        "snapshot".into(),
        vec![],
        vec![item.clone(); 64],
        None,
    );
    page.validate()?;
    page.items.push(item.clone());
    assert!(page.validate().is_err());
    page.items = vec![item];
    for name in [
        "oauth/access-token",
        "device/seed",
        "sea.entry-key/",
        "sea.entry-key/../root",
    ] {
        let mut bad = page.clone();
        if let KeyItem::Secret(item) = &mut bad.items[0] {
            item.name = name.into();
        }
        assert!(bad.validate().is_err(), "{name}");
    }
    let mut over = page.clone();
    if let KeyItem::Secret(item) = &mut over.items[0] {
        item.sealed.ciphertext_hex = "00".repeat(gleanit_fabric::peer_keys::MAX_PAGE_BYTES);
    }
    assert!(over.validate().is_err());
    let mut bad = serde_json::to_value(&page)?;
    bad["items"][0]["sealed"]["unexpected"] = serde_json::json!(true);
    assert!(serde_json::from_value::<KeyPage>(bad).is_err());
    let mut bad = serde_json::to_value(&page)?;
    bad["checkpoint"]["unexpected"] = serde_json::json!(true);
    assert!(serde_json::from_value::<KeyPage>(bad).is_err());
    let mut bad = serde_json::to_value(&page)?;
    bad["items"] = serde_json::json!([{"device_id":a.device_id(),"ed25519_pubkey":a.ed25519_public_key(),"xwing_pubkey":a.xwing_public_key().as_slice(),"extra":true}]);
    assert!(serde_json::from_value::<KeyPage>(bad).is_err());
    Ok(())
}

struct EntryHandler {
    peer: gleanit_crypto::DevicePublicRecord,
    calls: AtomicUsize,
}

struct ErasableEntryHandler {
    peer: gleanit_crypto::DevicePublicRecord,
    live: std::sync::atomic::AtomicBool,
    page_calls: AtomicUsize,
    revalidation_calls: AtomicUsize,
}
impl PeerKeyHandler for ErasableEntryHandler {
    fn revalidate_cached_page(
        &self,
        context: &PeerKeyContext,
        request: &KeyRequest,
        cached: &KeyPage,
    ) -> Result<()> {
        self.revalidation_calls.fetch_add(1, Ordering::SeqCst);
        fixture_cached_binding(context, request, cached, &self.peer)?;
        if !self.live.load(Ordering::SeqCst)
            || request.kind != KeyKind::EntryKeys
            || cached.snapshot_id != format!("live-{}", self.page_calls.load(Ordering::SeqCst))
        {
            return Err(gleanit_fabric::peer_keys::snapshot_expired());
        }
        Ok(())
    }
    fn page(&self, _: &PeerKeyContext, req: &KeyRequest) -> Result<KeyPage> {
        let sequence = self.page_calls.fetch_add(1, Ordering::SeqCst) + 1;
        if !self.live.load(Ordering::SeqCst) || req.kind != KeyKind::EntryKeys {
            return Err(gleanit_fabric::peer_keys::snapshot_expired());
        }
        let name = "sea.entry-key/memory/erasable".to_string();
        let sealed = seal_for_device(req.agent_id, &self.peer, &name, &[8; 32])?;
        Ok(KeyPage::reply(
            req,
            format!("live-{sequence}"),
            vec![],
            vec![KeyItem::Secret(SecretItem {
                name,
                sealed: sealed.into(),
            })],
            Some("next-page".into()),
        ))
    }
    fn pair_ack(&self, _: &PeerKeyContext, _: &PairAck) -> Result<()> {
        Err(test_error())
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn erased_entry_key_exact_retry_revalidates_without_rebuilding_or_advancing() -> TestResult {
    let agent = AgentId::new_v4();
    let a = DeviceIdentity::generate(DeviceId::new_v4())?;
    let b = DeviceIdentity::generate(DeviceId::new_v4())?;
    let na = node(agent, &a).await?;
    let nb = node(agent, &b).await?;
    let scope = KeyScope {
        authority: [1; 32],
        subject: [2; 32],
        agent_id: agent,
        checkpoint: Checkpoint::default(),
    };
    let handler = Arc::new(ErasableEntryHandler {
        peer: b.public_record(),
        live: std::sync::atomic::AtomicBool::new(true),
        page_calls: AtomicUsize::new(0),
        revalidation_calls: AtomicUsize::new(0),
    });
    na.install_peer_key_handler(scope.clone(), handler.clone())?;
    nb.install_peer_key_handler(scope.clone(), Arc::new(ExpiredSnapshot))?;
    let pair = "ab".repeat(32);
    for (node, peer) in [(&na, b.public_record()), (&nb, a.public_record())] {
        node.install_pairing_permit(PairingPermit::new(
            pair.clone(),
            agent,
            peer,
            Instant::now() + Duration::from_secs(30),
        )?)?;
    }
    let mut channel = nb.open_peer_keys(na.endpoint_addr()?).await?;
    let request = KeyRequest {
        kind: KeyKind::EntryKeys,
        pairing_id: Some(pair),
        agent_id: agent,
        sender_device_id: b.device_id(),
        recipient_device_id: a.device_id(),
        checkpoint: scope.checkpoint,
        snapshot_id: None,
        page_index: 0,
        cursor: None,
        limit: 64,
    };
    let original = channel.request(request.clone()).await?;
    let retry = channel.request(request.clone()).await?;
    assert_eq!(
        serde_json::to_vec(&retry)?,
        serde_json::to_vec(&original)?,
        "available material returns the original sealed bytes and signature"
    );
    assert_eq!(handler.page_calls.load(Ordering::SeqCst), 1);
    handler.live.store(false, Ordering::SeqCst);
    let failure = channel
        .request(request.clone())
        .await
        .err()
        .ok_or("erased cached key was sent again")?;
    assert!(
        matches!(failure,gleanit_types::GleanItError::StorageError{detail}if detail=="snapshot_expired")
    );
    assert_eq!(handler.page_calls.load(Ordering::SeqCst), 1);
    assert_eq!(
        handler.revalidation_calls.load(Ordering::SeqCst),
        2,
        "one guard invocation for each exact retry"
    );
    let mut next = request.clone();
    next.page_index = 1;
    next.snapshot_id = Some(original.snapshot_id.clone());
    next.cursor = original.next_cursor.clone();
    assert!(
        channel.request(next).await.is_err(),
        "expiry cannot commit or advance a cursor"
    );
    handler.live.store(true, Ordering::SeqCst);
    assert!(
        channel.request(request.clone()).await.is_err(),
        "an expired channel cannot begin another sync round"
    );
    assert_eq!(handler.page_calls.load(Ordering::SeqCst), 1);
    assert_eq!(handler.revalidation_calls.load(Ordering::SeqCst), 2);
    drop(channel);
    let mut fresh = nb.open_peer_keys(na.endpoint_addr()?).await?;
    let new_round = fresh.request(request.clone()).await?;
    assert_ne!(new_round.snapshot_id, original.snapshot_id);
    let mut other_kind = request;
    other_kind.kind = KeyKind::PairRoot;
    assert!(
        fresh.request(other_kind).await.is_err(),
        "one channel cannot change kind"
    );
    assert_eq!(handler.page_calls.load(Ordering::SeqCst), 2);
    assert_eq!(handler.revalidation_calls.load(Ordering::SeqCst), 2);
    na.shutdown().await;
    nb.shutdown().await;
    Ok(())
}
impl PeerKeyHandler for EntryHandler {
    fn revalidate_cached_page(
        &self,
        context: &PeerKeyContext,
        request: &KeyRequest,
        cached: &KeyPage,
    ) -> Result<()> {
        fixture_cached_binding(context, request, cached, &self.peer)?;
        // Immutable synthetic keys/heads; unlike ErasableEntryHandler there is no
        // mutable backing store whose tombstones could invalidate this snapshot.
        if request.kind != KeyKind::EntryKeys
            || cached.snapshot_id != "fixed-snapshot"
            || cached.heads != vec![(self.peer.device_id, 3)]
        {
            return Err(gleanit_fabric::peer_keys::snapshot_expired());
        }
        Ok(())
    }
    fn page(&self, _: &PeerKeyContext, req: &KeyRequest) -> Result<KeyPage> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let name = format!("sea.entry-key/memory/item{}", req.page_index);
        let sealed = seal_for_device(req.agent_id, &self.peer, &name, &[8; 32])?;
        Ok(KeyPage::reply(
            req,
            "fixed-snapshot".into(),
            vec![(self.peer.device_id, 3)],
            vec![KeyItem::Secret(SecretItem {
                name,
                sealed: sealed.into(),
            })],
            (req.page_index == 0).then(|| "opaque-next".into()),
        ))
    }
    fn pair_ack(&self, _: &PeerKeyContext, _: &PairAck) -> Result<()> {
        Err(gleanit_types::GleanItError::PermissionDenied {
            detail: "no root".into(),
        })
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pagination_requires_pending_cursor_and_signed_terminal_and_expiry_closes_session()
-> TestResult {
    let agent = AgentId::new_v4();
    let a = DeviceIdentity::generate(DeviceId::new_v4())?;
    let b = DeviceIdentity::generate(DeviceId::new_v4())?;
    let na = node(agent, &a).await?;
    let nb = node(agent, &b).await?;
    let scope = KeyScope {
        authority: [1; 32],
        subject: [2; 32],
        agent_id: agent,
        checkpoint: Checkpoint::default(),
    };
    let ha = Arc::new(EntryHandler {
        peer: b.public_record(),
        calls: AtomicUsize::new(0),
    });
    na.install_peer_key_handler(scope.clone(), ha.clone())?;
    nb.install_peer_key_handler(
        scope.clone(),
        Arc::new(EntryHandler {
            peer: a.public_record(),
            calls: AtomicUsize::new(0),
        }),
    )?;
    let pair = "ab".repeat(32);
    let deadline = Instant::now() + Duration::from_millis(700);
    for (n, p) in [(&na, b.public_record()), (&nb, a.public_record())] {
        n.install_pairing_permit(PairingPermit::new(pair.clone(), agent, p, deadline)?)?;
    }
    let mut channel = nb.open_peer_keys(na.endpoint_addr()?).await?;
    let mut req = KeyRequest {
        kind: KeyKind::EntryKeys,
        pairing_id: Some(pair),
        agent_id: agent,
        sender_device_id: b.device_id(),
        recipient_device_id: a.device_id(),
        checkpoint: scope.checkpoint,
        snapshot_id: None,
        page_index: 0,
        cursor: None,
        limit: 64,
    };
    let first = channel.request(req.clone()).await?;
    assert_eq!(first.next_cursor.as_deref(), Some("opaque-next"));
    req.page_index = 2;
    req.snapshot_id = Some(first.snapshot_id.clone());
    req.cursor = first.next_cursor.clone();
    assert!(channel.request(req.clone()).await.is_err());
    req.page_index = 1;
    req.cursor = Some("wrong-cursor".into());
    assert!(channel.request(req.clone()).await.is_err());
    req.cursor = first.next_cursor;
    let last = channel.request(req.clone()).await?;
    assert!(last.next_cursor.is_none());
    assert_eq!(ha.calls.load(Ordering::SeqCst), 2);
    assert_eq!(channel.request(req.clone()).await?, last);
    req.page_index = 2;
    req.cursor = Some("invented".into());
    assert!(channel.request(req).await.is_err());
    tokio::time::sleep_until(tokio::time::Instant::from_std(
        deadline + Duration::from_millis(50),
    ))
    .await;
    assert!(nb.open_peer_keys(na.endpoint_addr()?).await.is_err());
    assert_eq!(ha.calls.load(Ordering::SeqCst), 2);
    na.shutdown().await;
    nb.shutdown().await;
    Ok(())
}

struct Pins {
    root: [u8; 32],
    checkpoint: std::sync::Mutex<Checkpoint>,
}
impl gleanit_fabric::registry_witness::RegistryPinStore for Pins {
    fn load(&self, _: &[u8; 32], _: AgentId) -> Result<([u8; 32], Checkpoint)> {
        Ok((
            self.root,
            self.checkpoint.lock().map_err(|_| test_error())?.clone(),
        ))
    }
    fn advance(
        &self,
        _: &[u8; 32],
        _: AgentId,
        root: &[u8; 32],
        old: &Checkpoint,
        new: &Checkpoint,
    ) -> Result<()> {
        let mut cp = self.checkpoint.lock().map_err(|_| test_error())?;
        if root != &self.root || *cp != *old {
            return Err(test_error());
        }
        *cp = new.clone();
        Ok(())
    }
}
fn test_error() -> gleanit_types::GleanItError {
    gleanit_types::GleanItError::PermissionDenied {
        detail: "synthetic fixture".into(),
    }
}

struct RosterHandler {
    peer: gleanit_crypto::DevicePublicRecord,
    members: Vec<gleanit_crypto::DevicePublicRecord>,
    key: gleanit_crypto::EpochKey,
    calls: AtomicUsize,
}
impl PeerKeyHandler for RosterHandler {
    fn revalidate_cached_page(
        &self,
        context: &PeerKeyContext,
        request: &KeyRequest,
        cached: &KeyPage,
    ) -> Result<()> {
        fixture_cached_binding(context, request, cached, &self.peer)?;
        if cached.snapshot_id != "roster-snapshot" {
            return Err(gleanit_fabric::peer_keys::snapshot_expired());
        }
        match request.kind {
            KeyKind::Members
                if cached.items
                    == self
                        .members
                        .iter()
                        .cloned()
                        .map(KeyItem::from)
                        .collect::<Vec<_>>() =>
            {
                Ok(())
            }
            KeyKind::Epochs => Ok(()), // This fixture's epoch key is immutable; live Registry is checked by transport.
            _ => Err(gleanit_fabric::peer_keys::snapshot_expired()),
        }
    }
    fn page(&self, _: &PeerKeyContext, r: &KeyRequest) -> Result<KeyPage> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let items = match r.kind {
            KeyKind::Members => self.members.iter().cloned().map(KeyItem::from).collect(),
            KeyKind::Epochs => vec![KeyItem::Epoch {
                epoch: 2,
                sealed: seal_for_device(
                    r.agent_id,
                    &self.peer,
                    "epoch-key/2",
                    self.key.as_bytes(),
                )?
                .into(),
            }],
            _ => return Err(test_error()),
        };
        Ok(KeyPage::reply(
            r,
            "roster-snapshot".into(),
            vec![],
            items,
            None,
        ))
    }
    fn pair_ack(&self, _: &PeerKeyContext, _: &PairAck) -> Result<()> {
        Err(test_error())
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn fresh_registry_allows_epoch_catchup_but_revocation_overrides_pair_permit() -> TestResult {
    registry_lifecycle(false).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn registry_freshness_expiry_closes_idle_existing_key_connection() -> TestResult {
    registry_lifecycle(true).await
}

async fn registry_lifecycle(expire_freshness: bool) -> TestResult {
    use gleanit_crypto::roster::{RosterEntry, verify_prefix};
    use gleanit_fabric::ControlPlaneConfig;
    use gleanit_fabric::registry_witness::RegistryWitness;
    use std::io::{Read, Write};
    const CHILD: &str = "GLEANIT_PEER_KEYS_REGISTRY_FIXTURE";
    let directory = if let Some(path) = std::env::var_os(CHILD) {
        std::path::PathBuf::from(path)
    } else {
        let dir = std::path::PathBuf::from("/tmp/opencode")
            .join(format!("gleanit-keys-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir)?;
        let cert = rcgen::generate_simple_self_signed(vec!["localhost".into()])?;
        std::fs::write(dir.join("ca.pem"), cert.cert.pem())?;
        std::fs::write(dir.join("server.der"), cert.cert.der())?;
        std::fs::write(dir.join("key.der"), cert.signing_key.serialize_der())?;
        let output = std::process::Command::new(std::env::current_exe()?)
            .args([
                "--exact",
                if expire_freshness {
                    "registry_freshness_expiry_closes_idle_existing_key_connection"
                } else {
                    "fresh_registry_allows_epoch_catchup_but_revocation_overrides_pair_permit"
                },
                "--nocapture",
            ])
            .env(CHILD, &dir)
            .env("SSL_CERT_FILE", dir.join("ca.pem"))
            .env("SSL_CERT_DIR", "/dev/null")
            .output()?;
        std::fs::remove_dir_all(dir)?;
        assert!(
            output.status.success(),
            "registry child failed:\n{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(String::from_utf8_lossy(&output.stdout).contains("1 passed; 0 failed"));
        return Ok(());
    };
    let agent = AgentId::new_v4();
    let a = DeviceIdentity::generate(DeviceId::new_v4())?;
    let b = DeviceIdentity::generate(DeviceId::new_v4())?;
    let c = DeviceIdentity::generate(DeviceId::new_v4())?;
    let root = AccountRootKey::generate()?;
    let sub = [2; 32];
    let mut ring = EpochKeyRing::new_genesis(agent, &root, a.public_record())?;
    ring.add_device(&root, b.public_record())?;
    ring.add_device(&root, c.public_record())?;
    let oldring = ring.clone();
    ring.revoke_device(&root, c.device_id())?;
    let mut entries = Vec::new();
    let mut cp = Checkpoint::default();
    for change in ring.membership_log() {
        let key = ring.epoch_key(change.epoch).ok_or("epoch")?;
        entries.push(RosterEntry::sign(
            &root,
            &a,
            key,
            &sub,
            &cp,
            change.clone(),
        )?);
        cp = verify_prefix(&sub, agent, &root.verifying_key_bytes()?, &cp, &entries)?.checkpoint;
    }
    let body = Arc::new(std::sync::Mutex::new(
        serde_json::json!({"height":cp.height,"tip":cp.tip,"witness_epoch":0,"entries":entries,"freshness":"global_latest_unknown"}),
    ));
    let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
    let port = listener.local_addr()?.port();
    listener.set_nonblocking(true)?;
    let config = rustls::ServerConfig::builder()
        .with_no_client_auth()
        .with_single_cert(
            vec![rustls_pki_types::CertificateDer::from(std::fs::read(
                directory.join("server.der"),
            )?)],
            rustls_pki_types::PrivateKeyDer::Pkcs8(
                std::fs::read(directory.join("key.der"))?.into(),
            ),
        )?;
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let stop_server = stop.clone();
    let served = Arc::new(AtomicUsize::new(0));
    let served_server = served.clone();
    let server_body = body.clone();
    let thread = std::thread::spawn(
        move || -> std::result::Result<(), Box<dyn std::error::Error + Send + Sync>> {
            let config = Arc::new(config);
            while !stop_server.load(Ordering::SeqCst) {
                let (socket, _) = match listener.accept() {
                    Ok(s) => s,
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(5));
                        continue;
                    }
                    Err(e) => return Err(e.into()),
                };
                socket.set_read_timeout(Some(Duration::from_secs(3)))?;
                let mut tls = rustls::StreamOwned::new(
                    rustls::ServerConnection::new(config.clone())?,
                    socket,
                );
                let mut header = Vec::new();
                let mut buffer = [0; 4096];
                while !header.windows(4).any(|w| w == b"\r\n\r\n") {
                    let n = tls.read(&mut buffer)?;
                    if n == 0 {
                        return Err("early HTTP close".into());
                    }
                    header.extend_from_slice(&buffer[..n]);
                }
                let (status, data) = if header.starts_with(b"GET ") {
                    served_server.fetch_add(1, Ordering::SeqCst);
                    (
                        "200 OK",
                        server_body.lock().map_err(|_| "body lock")?.to_string(),
                    )
                } else {
                    ("403 Forbidden", "{}".into())
                };
                write!(
                    tls,
                    "HTTP/1.1 {status}\r\nContent-Length: {}\r\nContent-Type: application/json\r\nConnection: close\r\n\r\n{data}",
                    data.len()
                )?;
                tls.flush()?;
            }
            Ok(())
        },
    );
    let origin = format!("https://localhost:{port}");
    let control =
        ControlPlaneConfig::custom(&origin, &format!("{origin}/"), "synthetic", &origin, 7842)?;
    let scope = KeyScope {
        authority: control.authority_binding_digest(),
        subject: sub,
        agent_id: agent,
        checkpoint: cp.clone(),
    };
    let make_witness = |device: &DeviceIdentity| {
        RegistryWitness::new(
            &control,
            sub,
            agent,
            device.clone(),
            root.verifying_key_bytes()?,
            1,
            "synthetic-local-only".into(),
            Arc::new(Pins {
                root: root.verifying_key_bytes()?,
                checkpoint: std::sync::Mutex::new(Checkpoint::default()),
            }),
        )
    };
    let wa = make_witness(&a)?;
    let wb = make_witness(&b)?;
    // Refresh the actual pinned roster without requesting or holding a lease.
    wa.refresh_roster().await?;
    wb.refresh_roster().await?;
    assert_eq!(served.load(Ordering::SeqCst), 2);
    let config = |device: &DeviceIdentity, ring: EpochKeyRing| FabricNodeConfig {
        agent_id: agent,
        device: device.clone(),
        epoch_ring: ring,
        bind_ipv4: Some(([127, 0, 0, 1], 0).into()),
        enable_mdns: false,
        discover_overlay_interfaces: false,
        relay: None,
        local_capabilities: None,
    };
    let na =
        FabricNode::bind_with_membership(config(&a, ring.clone()), None, Some(wa.verified_peers()))
            .await?;
    let nb = FabricNode::bind_with_membership(config(&b, oldring), None, Some(wb.verified_peers()))
        .await?;
    let ha = Arc::new(RosterHandler {
        peer: b.public_record(),
        members: vec![a.public_record(), b.public_record()],
        key: ring.current_epoch_key().ok_or("key")?.clone(),
        calls: AtomicUsize::new(0),
    });
    assert!(
        na.install_peer_key_handler(
            KeyScope {
                agent_id: AgentId::new_v4(),
                ..scope.clone()
            },
            ha.clone()
        )
        .is_err(),
        "a Registry-backed node cannot install a foreign Agent scope"
    );
    na.install_peer_key_handler(scope.clone(), ha.clone())?;
    nb.install_peer_key_handler(
        scope.clone(),
        Arc::new(RosterHandler {
            peer: a.public_record(),
            members: vec![],
            key: ring.current_epoch_key().ok_or("key")?.clone(),
            calls: AtomicUsize::new(0),
        }),
    )?;
    assert!(nb.connect_peer(na.endpoint_addr()?).await.is_err());
    let mut channel = nb.open_peer_keys(na.endpoint_addr()?).await?;
    let mut req = KeyRequest {
        kind: KeyKind::Members,
        pairing_id: None,
        agent_id: agent,
        sender_device_id: b.device_id(),
        recipient_device_id: a.device_id(),
        checkpoint: cp.clone(),
        snapshot_id: None,
        page_index: 0,
        cursor: None,
        limit: 64,
    };
    assert_eq!(channel.request(req.clone()).await?.items.len(), 2);
    drop(channel);
    let mut channel = nb.open_peer_keys(na.endpoint_addr()?).await?;
    req.kind = KeyKind::Epochs;
    let page = channel.request(req.clone()).await?;
    assert_eq!(page.items.len(), 1);
    assert_eq!(ha.calls.load(Ordering::SeqCst), 2);
    // Only after the caller verifies/installs the authorized epoch can RPC work.
    nb.sync_membership(&ring)?;
    assert!(matches!(
        nb.send_rpc(
            na.endpoint_addr()?,
            &gleanit_fabric::FabricRpcRequest::Ping {
                agent_id: agent,
                sender_device_id: b.device_id()
            }
        )
        .await?,
        gleanit_fabric::FabricRpcResponse::Pong { .. }
    ));
    // Release the Fabric endpoint before observing the same synthetic identity
    // through a raw peer without its own authorization/closure monitor.
    drop(channel);
    nb.shutdown().await;
    if expire_freshness {
        let pairing = "cd".repeat(32);
        na.install_pairing_permit(PairingPermit::new(
            pairing.clone(),
            agent,
            b.public_record(),
            Instant::now() + Duration::from_secs(30),
        )?)?;
        na.install_pairing_checkpoint(
            &pairing,
            root.verifying_key_bytes()?,
            &Checkpoint::default(),
            &entries,
        )?;
    }
    let raw = raw_endpoint(&b).await?;
    let idle_conn = ready_raw_keys(&raw, na.endpoint_addr()?).await?;
    if expire_freshness {
        // Real RegistryWitness freshness is 20 seconds. The raw peer has no
        // local auth hook, so a remote 403 proves server-side expiration closure.
        assert_remote_authorization_close(&idle_conn, Duration::from_secs(23)).await?;
        assert!(
            na.install_peer_key_handler(
                KeyScope {
                    agent_id: AgentId::new_v4(),
                    ..scope.clone()
                },
                ha.clone()
            )
            .is_err(),
            "expired Registry remains Some, never unregistered"
        );
        assert!(
            ready_raw_keys(&raw, na.endpoint_addr()?).await.is_err(),
            "live pairing permit and evidence cannot bypass expired Registry"
        );
        assert_eq!(
            served.load(Ordering::SeqCst),
            2,
            "no refresh or request may cause the close"
        );
    } else {
        let pair = "ab".repeat(32);
        na.install_pairing_permit(PairingPermit::new(
            pair,
            agent,
            b.public_record(),
            Instant::now() + Duration::from_secs(30),
        )?)?;
        ring.revoke_device(&root, b.device_id())?;
        entries.push(RosterEntry::sign(
            &root,
            &a,
            ring.current_epoch_key().ok_or("key")?,
            &sub,
            &cp,
            ring.membership_log().last().ok_or("change")?.clone(),
        )?);
        cp = verify_prefix(&sub, agent, &root.verifying_key_bytes()?, &cp, &entries)?.checkpoint;
        *body.lock().map_err(|_| "body lock")? = serde_json::json!({"height":cp.height,"tip":cp.tip,"witness_epoch":0,"entries":entries,"freshness":"global_latest_unknown"});
        wa.refresh_roster().await?;
        // Observe closure before attempting any new connection or key request.
        assert_remote_authorization_close(&idle_conn, Duration::from_secs(2)).await?;
        assert!(
            ready_raw_keys(&raw, na.endpoint_addr()?).await.is_err(),
            "revoked registry member must not regain keys through old permit"
        );
    }
    assert_eq!(ha.calls.load(Ordering::SeqCst), 2);
    raw.close().await;
    na.shutdown().await;
    nb.shutdown().await;
    stop.store(true, Ordering::SeqCst);
    thread.join().map_err(|_| "server thread")??;
    Ok(())
}

struct RevokingHandler {
    node: std::sync::Mutex<Option<FabricNode>>,
    inner: RootHandler,
}
impl PeerKeyHandler for RevokingHandler {
    fn revalidate_cached_page(
        &self,
        _: &PeerKeyContext,
        _: &KeyRequest,
        _: &KeyPage,
    ) -> Result<()> {
        // page() revokes authorization, so none of its material can be retried.
        Err(gleanit_fabric::peer_keys::snapshot_expired())
    }
    fn page(&self, c: &PeerKeyContext, r: &KeyRequest) -> Result<KeyPage> {
        let page = self.inner.page(c, r)?;
        self.node
            .lock()
            .map_err(|_| test_error())?
            .as_ref()
            .ok_or_else(test_error)?
            .revoke_pairing_permit(r.pairing_id.as_deref().ok_or_else(test_error)?)?;
        Ok(page)
    }
    fn pair_ack(&self, _: &PeerKeyContext, _: &PairAck) -> Result<()> {
        Err(test_error())
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn authorization_is_rechecked_after_handler_before_any_page_is_sent() -> TestResult {
    let agent = AgentId::new_v4();
    let a = DeviceIdentity::generate(DeviceId::new_v4())?;
    let b = DeviceIdentity::generate(DeviceId::new_v4())?;
    let na = node(agent, &a).await?;
    let nb = node(agent, &b).await?;
    let scope = KeyScope {
        authority: [1; 32],
        subject: [2; 32],
        agent_id: agent,
        checkpoint: Checkpoint::default(),
    };
    let handler = Arc::new(RevokingHandler {
        node: std::sync::Mutex::new(Some(na.clone())),
        inner: RootHandler {
            peer: b.public_record(),
            calls: AtomicUsize::new(0),
            acks: AtomicUsize::new(0),
        },
    });
    na.install_peer_key_handler(scope.clone(), handler.clone())?;
    nb.install_peer_key_handler(
        scope.clone(),
        Arc::new(RootHandler {
            peer: a.public_record(),
            calls: AtomicUsize::new(0),
            acks: AtomicUsize::new(0),
        }),
    )?;
    let pair = "ab".repeat(32);
    for (n, p) in [(&na, b.public_record()), (&nb, a.public_record())] {
        n.install_pairing_permit(PairingPermit::new(
            pair.clone(),
            agent,
            p,
            Instant::now() + Duration::from_secs(30),
        )?)?;
    }
    let mut channel = nb.open_peer_keys(na.endpoint_addr()?).await?;
    let req = KeyRequest {
        kind: KeyKind::PairRoot,
        pairing_id: Some(pair),
        agent_id: agent,
        sender_device_id: b.device_id(),
        recipient_device_id: a.device_id(),
        checkpoint: scope.checkpoint,
        snapshot_id: None,
        page_index: 0,
        cursor: None,
        limit: 64,
    };
    assert!(channel.request(req).await.is_err());
    assert_eq!(handler.inner.calls.load(Ordering::SeqCst), 1);
    assert_eq!(handler.inner.acks.load(Ordering::SeqCst), 0);
    handler.node.lock().map_err(|_| "node lock")?.take();
    na.shutdown().await;
    nb.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn real_tls_rejects_signed_wrong_ack_digest_without_calling_ack_handler() -> TestResult {
    let agent = AgentId::new_v4();
    let a = DeviceIdentity::generate(DeviceId::new_v4())?;
    let b = DeviceIdentity::generate(DeviceId::new_v4())?;
    let na = node(agent, &a).await?;
    let raw = raw_endpoint(&b).await?;
    let scope = KeyScope {
        authority: [1; 32],
        subject: [2; 32],
        agent_id: agent,
        checkpoint: Checkpoint::default(),
    };
    let handler = Arc::new(RootHandler {
        peer: b.public_record(),
        calls: AtomicUsize::new(0),
        acks: AtomicUsize::new(0),
    });
    na.install_peer_key_handler(scope.clone(), handler.clone())?;
    let pair = "ab".repeat(32);
    na.install_pairing_permit(PairingPermit::new(
        pair.clone(),
        agent,
        b.public_record(),
        Instant::now() + Duration::from_secs(30),
    )?)?;
    let conn = raw
        .connect(na.endpoint_addr()?, gleanit_fabric::peer_keys::KEYS_ALPN)
        .await?;
    let (mut send, mut recv) = conn.open_bi().await?;
    let req = KeyRequest {
        kind: KeyKind::PairRoot,
        pairing_id: Some(pair),
        agent_id: agent,
        sender_device_id: b.device_id(),
        recipient_device_id: a.device_id(),
        checkpoint: scope.checkpoint.clone(),
        snapshot_id: None,
        page_index: 0,
        cursor: None,
        limit: 64,
    };
    send.write_all(&serde_json::to_vec(&req)?).await?;
    send.finish()?;
    let page: KeyPage = serde_json::from_slice(
        &recv
            .read_to_end(gleanit_fabric::peer_keys::MAX_PAGE_BYTES)
            .await?,
    )?;
    page.verify(&scope, a.ed25519_public_key())?;
    let mut ack = PairAck::for_root(&page, &scope)?;
    ack.root_reply_digest = "ff".repeat(32);
    ack.sign(&scope, &b)?;
    let (mut send, mut recv) = conn.open_bi().await?;
    send.write_all(&serde_json::to_vec(&ack)?).await?;
    send.finish()?;
    assert!(recv.read_to_end(1).await.is_err());
    assert_eq!(handler.calls.load(Ordering::SeqCst), 1);
    assert_eq!(handler.acks.load(Ordering::SeqCst), 0);
    raw.close().await;
    na.shutdown().await;
    Ok(())
}

struct ExpiredSnapshot;
impl PeerKeyHandler for ExpiredSnapshot {
    fn revalidate_cached_page(
        &self,
        _: &PeerKeyContext,
        _: &KeyRequest,
        _: &KeyPage,
    ) -> Result<()> {
        Err(gleanit_fabric::peer_keys::snapshot_expired())
    }
    fn page(&self, _: &PeerKeyContext, _: &KeyRequest) -> Result<KeyPage> {
        Err(gleanit_types::GleanItError::StorageError {
            detail: "snapshot_expired".into(),
        })
    }
    fn pair_ack(&self, _: &PeerKeyContext, _: &PairAck) -> Result<()> {
        Err(test_error())
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn snapshot_expiry_is_an_explicit_error_never_an_empty_terminal_page() -> TestResult {
    let agent = AgentId::new_v4();
    let a = DeviceIdentity::generate(DeviceId::new_v4())?;
    let b = DeviceIdentity::generate(DeviceId::new_v4())?;
    let na = node(agent, &a).await?;
    let nb = node(agent, &b).await?;
    let scope = KeyScope {
        authority: [1; 32],
        subject: [2; 32],
        agent_id: agent,
        checkpoint: Checkpoint::default(),
    };
    na.install_peer_key_handler(scope.clone(), Arc::new(ExpiredSnapshot))?;
    nb.install_peer_key_handler(scope.clone(), Arc::new(ExpiredSnapshot))?;
    let pair = "ab".repeat(32);
    for (n, p) in [(&na, b.public_record()), (&nb, a.public_record())] {
        n.install_pairing_permit(PairingPermit::new(
            pair.clone(),
            agent,
            p,
            Instant::now() + Duration::from_secs(30),
        )?)?;
    }
    let mut channel = nb.open_peer_keys(na.endpoint_addr()?).await?;
    let req = KeyRequest {
        kind: KeyKind::Members,
        pairing_id: Some(pair),
        agent_id: agent,
        sender_device_id: b.device_id(),
        recipient_device_id: a.device_id(),
        checkpoint: scope.checkpoint,
        snapshot_id: None,
        page_index: 0,
        cursor: None,
        limit: 64,
    };
    let error = channel.request(req).await.err().ok_or("missing error")?;
    assert!(error.to_string().contains("snapshot_expired"), "{error}");
    na.shutdown().await;
    nb.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn real_tls_receiver_verifies_signatures_scope_and_terminal_before_publishing() -> TestResult
{
    let agent = AgentId::new_v4();
    let a = DeviceIdentity::generate(DeviceId::new_v4())?;
    let b = DeviceIdentity::generate(DeviceId::new_v4())?;
    let raw = raw_endpoint(&a).await?;
    let nb = node(agent, &b).await?;
    let scope = KeyScope {
        authority: [1; 32],
        subject: [2; 32],
        agent_id: agent,
        checkpoint: Checkpoint::default(),
    };
    nb.install_peer_key_handler(scope.clone(), Arc::new(ExpiredSnapshot))?;
    let pair = "ab".repeat(32);
    nb.install_pairing_permit(PairingPermit::new(
        pair.clone(),
        agent,
        a.public_record(),
        Instant::now() + Duration::from_secs(30),
    )?)?;
    let request = KeyRequest {
        kind: KeyKind::PairRoot,
        pairing_id: Some(pair),
        agent_id: agent,
        sender_device_id: b.device_id(),
        recipient_device_id: a.device_id(),
        checkpoint: scope.checkpoint.clone(),
        snapshot_id: None,
        page_index: 0,
        cursor: None,
        limit: 64,
    };
    let name = format!("pair/{}/root", "ab".repeat(32));
    let sealed = seal_for_device(agent, &b.public_record(), &name, &[9; 32])?;
    let mut page = KeyPage::reply(
        &request,
        "snapshot-1".into(),
        vec![],
        vec![KeyItem::Secret(SecretItem {
            name,
            sealed: sealed.into(),
        })],
        None,
    );
    page.sign(&scope, &a)?;
    let mut replies = vec![serde_json::to_vec(&page)?];
    for field in [
        "signature",
        "page_index",
        "request_cursor",
        "next_cursor",
        "checkpoint",
        "recipient_device_id",
    ] {
        let mut bad = serde_json::to_value(&page)?;
        bad[field] = match field {
            "signature" => serde_json::json!("00".repeat(64)),
            "page_index" => serde_json::json!(1),
            "checkpoint" => serde_json::json!({"height":1,"tip":"00".repeat(32)}),
            "recipient_device_id" => serde_json::json!(DeviceId::new_v4()),
            _ => serde_json::json!("unbound"),
        };
        replies.push(serde_json::to_vec(&bad)?);
    }
    for wrong in [
        KeyScope {
            authority: [7; 32],
            ..scope.clone()
        },
        KeyScope {
            subject: [7; 32],
            ..scope.clone()
        },
    ] {
        let mut bad = page.clone();
        bad.sign(&wrong, &a)?;
        replies.push(serde_json::to_vec(&bad)?);
    }
    let count = replies.len();
    let served = Arc::new(AtomicUsize::new(0));
    let server_count = served.clone();
    let server_endpoint = raw.clone();
    let server = tokio::spawn(async move {
        for reply in replies {
            let conn = server_endpoint
                .accept()
                .await
                .ok_or("accept ended")?
                .await?;
            let (mut send, mut recv) = conn.accept_bi().await?;
            assert!(recv.read_to_end(1).await?.is_empty());
            send.write_all(&[1]).await?;
            send.finish()?;
            let (mut send, mut recv) = conn.accept_bi().await?;
            let incoming: KeyRequest = serde_json::from_slice(
                &recv
                    .read_to_end(gleanit_fabric::peer_keys::MAX_PAGE_BYTES)
                    .await?,
            )?;
            assert_eq!(incoming.kind, KeyKind::PairRoot);
            server_count.fetch_add(1, Ordering::SeqCst);
            send.write_all(&reply).await?;
            send.finish()?;
            let _ = send.stopped().await;
            // Retain the peer's connection while it validates and commits the
            // response; dropping the last server handle closes real QUIC.
            tokio::time::timeout(Duration::from_secs(5), conn.closed()).await?;
        }
        Ok::<_, Box<dyn std::error::Error + Send + Sync>>(())
    });
    for index in 0..count {
        let mut channel = nb.open_peer_keys(raw.addr()).await?;
        let result = channel.request(request.clone()).await;
        assert_eq!(
            result.is_ok(),
            index == 0,
            "tamper case {index}: {result:?}"
        );
    }
    tokio::time::timeout(Duration::from_secs(5), server).await???;
    assert_eq!(served.load(Ordering::SeqCst), count);
    raw.close().await;
    nb.shutdown().await;
    Ok(())
}
