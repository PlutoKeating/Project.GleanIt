//! Restricted cross-Agent group material exchange over the DirectIp data endpoint.
use gleanit_crypto::{AccountRootKey, DeviceIdentity, EpochKeyRing};
use gleanit_fabric::{
    FabricNode, FabricNodeConfig,
    group_peer::{
        GROUP_ALPN, GroupPeerContext, GroupPeerError, GroupPeerHandler, GroupPeerPart,
        GroupPeerReply, GroupPeerRequest, GroupPeerResult, GroupPeerScope,
    },
    net,
};
use gleanit_types::{AgentId, DeviceId};
use std::{
    collections::BTreeSet,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

type TestResult<T = ()> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

struct Material {
    allowed: BTreeSet<[u8; 32]>,
    scope: GroupPeerScope,
    calls: AtomicUsize,
    checks: AtomicUsize,
    missing: Mutex<bool>,
}

impl Material {
    fn new(scope: GroupPeerScope, keys: &[&DeviceIdentity]) -> Self {
        Self {
            allowed: keys
                .iter()
                .map(|d| d.public_record().ed25519_pubkey)
                .collect(),
            scope,
            calls: AtomicUsize::new(0),
            checks: AtomicUsize::new(0),
            missing: Mutex::new(false),
        }
    }
}

impl GroupPeerHandler for Material {
    fn known_device(&self, peer_public_key: &[u8; 32]) -> bool {
        self.allowed.contains(peer_public_key)
    }
    fn read(
        &self,
        _context: &GroupPeerContext,
        request: &GroupPeerRequest,
    ) -> GroupPeerResult<GroupPeerReply> {
        self.revalidate(_context, request)?;
        if *self
            .missing
            .lock()
            .map_err(|_| GroupPeerError::Unauthorized)?
        {
            return Err(GroupPeerError::MaterialUnavailable);
        }
        self.calls.fetch_add(1, Ordering::SeqCst);
        match &request.part {
            GroupPeerPart::KeyPackage { .. } => Ok(GroupPeerReply::KeyPackage {
                bytes: b"synthetic-keypackage".to_vec(),
                keypackage_digest: "ab".repeat(32),
            }),
            GroupPeerPart::Original { .. } => Ok(GroupPeerReply::Original {
                bytes: b"synthetic-original".to_vec(),
            }),
            GroupPeerPart::Archive { .. } => Ok(GroupPeerReply::Archive {
                bytes: b"synthetic-archive".to_vec(),
                next: 1,
                done: true,
            }),
            GroupPeerPart::Join { .. } => Ok(GroupPeerReply::Join {
                proof: b"synthetic-proof".to_vec(),
                welcome: b"synthetic-welcome".to_vec(),
                ratchet_tree: b"synthetic-tree".to_vec(),
            }),
        }
    }
    fn revalidate(
        &self,
        context: &GroupPeerContext,
        request: &GroupPeerRequest,
    ) -> GroupPeerResult<()> {
        self.checks.fetch_add(1, Ordering::SeqCst);
        if request.scope != self.scope || !self.allowed.contains(context.peer_public_key()) {
            return Err(GroupPeerError::Unauthorized);
        }
        Ok(())
    }
}

struct Fixture {
    na: FabricNode,
    nb: FabricNode,
    handler: Arc<Material>,
    scope: GroupPeerScope,
}

impl Fixture {
    async fn new() -> TestResult<Self> {
        let a = DeviceIdentity::generate(DeviceId::new_v4())?;
        let b = DeviceIdentity::generate(DeviceId::new_v4())?;
        let root_a = AccountRootKey::generate()?;
        let root_b = AccountRootKey::generate()?;
        let agent_a = AgentId::new_v4();
        let agent_b = AgentId::new_v4();
        let ring_a = EpochKeyRing::new_genesis(agent_a, &root_a, a.public_record())?;
        let ring_b = EpochKeyRing::new_genesis(agent_b, &root_b, b.public_record())?;
        let scope = GroupPeerScope {
            authority: [7; 32],
            room: "11111111-1111-4111-8111-111111111111".into(),
            requester_agent: agent_a,
            requester_device: a.device_id(),
        };
        let handler = Arc::new(Material::new(scope.clone(), &[&a, &b]));
        let na = node(agent_a, a, ring_a).await?;
        let nb = node(agent_b, b, ring_b).await?;
        na.install_group_handler(handler.clone())?;
        nb.install_group_handler(handler.clone())?;
        Ok(Self {
            na,
            nb,
            handler,
            scope,
        })
    }
    fn request(&self, part: GroupPeerPart) -> GroupPeerRequest {
        GroupPeerRequest {
            scope: self.scope.clone(),
            part,
        }
    }
    async fn close(self) {
        self.na.shutdown().await;
        self.nb.shutdown().await;
    }
}

async fn node(
    agent: AgentId,
    device: DeviceIdentity,
    ring: EpochKeyRing,
) -> TestResult<FabricNode> {
    Ok(FabricNode::bind(
        FabricNodeConfig {
            agent_id: agent,
            device,
            epoch_ring: ring,
            bind_ipv4: Some(([127, 0, 0, 1], 0).into()),
            enable_mdns: false,
            discover_overlay_interfaces: false,
            local_capabilities: None,
        },
        None,
    )
    .await?)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn keypackage_original_archive_and_join_round_trip() -> TestResult {
    let f = Fixture::new().await?;
    let mut channel = f.nb.open_group(f.na.endpoint_addr()?).await?;
    let keypackage = f.request(GroupPeerPart::KeyPackage {
        operation_id: "22222222-2222-4222-8222-222222222222".into(),
    });
    match channel.request(keypackage.clone()).await? {
        GroupPeerReply::KeyPackage { bytes, .. } => assert_eq!(bytes, b"synthetic-keypackage"),
        _ => return Err("unexpected group reply".into()),
    }
    // Repeating an exact request rereads the durable record instead of caching.
    channel.request(keypackage).await?;
    let original = f.request(GroupPeerPart::Original {
        operation_id: "22222222-2222-4222-8222-222222222222".into(),
        original_digest: "cd".repeat(32),
    });
    match channel.request(original).await? {
        GroupPeerReply::Original { bytes } => assert_eq!(bytes, b"synthetic-original"),
        _ => return Err("unexpected group reply".into()),
    }
    let archive = f.request(GroupPeerPart::Archive { after: 0, limit: 4 });
    match channel.request(archive).await? {
        GroupPeerReply::Archive { bytes, done, .. } => {
            assert_eq!(bytes, b"synthetic-archive");
            assert!(done);
        }
        _ => return Err("unexpected group reply".into()),
    }
    let join = f.request(GroupPeerPart::Join {
        invite_id: "33333333-3333-4333-8333-333333333333".into(),
        candidate_digest: "cd".repeat(32),
        keypackage_digest: "ab".repeat(32),
    });
    match channel.request(join).await? {
        GroupPeerReply::Join { welcome, .. } => assert_eq!(welcome, b"synthetic-welcome"),
        _ => return Err("unexpected group reply".into()),
    }
    assert_eq!(f.handler.calls.load(Ordering::SeqCst), 5);
    assert!(f.handler.checks.load(Ordering::SeqCst) > 4);
    drop(channel);
    f.close().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn join_permit_is_one_shot_and_bound_to_the_inviter_key() -> TestResult {
    let a = DeviceIdentity::generate(DeviceId::new_v4())?;
    let b = DeviceIdentity::generate(DeviceId::new_v4())?;
    let root_a = AccountRootKey::generate()?;
    let root_b = AccountRootKey::generate()?;
    let agent_a = AgentId::new_v4();
    let agent_b = AgentId::new_v4();
    let ring_a = EpochKeyRing::new_genesis(agent_a, &root_a, a.public_record())?;
    let ring_b = EpochKeyRing::new_genesis(agent_b, &root_b, b.public_record())?;
    let inviter_key = a.public_record().ed25519_pubkey;
    let scope = GroupPeerScope {
        authority: [7; 32],
        room: "11111111-1111-4111-8111-111111111111".into(),
        requester_agent: agent_b,
        requester_device: b.device_id(),
    };
    // The invited device is a known group device (the inviter may serve it), while
    // the joiner has no handler-derived permission to dial the inviter.
    let handler = Arc::new(Material::new(scope.clone(), &[&b]));
    let na = node(agent_a, a, ring_a).await?;
    let nb = node(agent_b, b, ring_b).await?;
    na.install_group_handler(handler.clone())?;
    nb.install_group_handler(handler.clone())?;
    let addr = na.endpoint_addr()?;
    assert!(
        nb.open_group(addr.clone()).await.is_err(),
        "ordinary open must not accept a permit-only peer"
    );
    nb.permit_group_peer([9; 32])?;
    assert!(
        nb.open_group_permitted(addr.clone()).await.is_err(),
        "a permit for another key must not dial the inviter"
    );
    nb.revoke_group_peer_permit(&[9; 32])?;

    nb.permit_group_peer(inviter_key)?;
    let mut channel = nb.open_group_permitted(addr.clone()).await?;
    let join = GroupPeerRequest {
        scope,
        part: GroupPeerPart::Join {
            invite_id: "33333333-3333-4333-8333-333333333333".into(),
            candidate_digest: "cd".repeat(32),
            keypackage_digest: "ab".repeat(32),
        },
    };
    match channel.request(join.clone()).await? {
        GroupPeerReply::Join {
            welcome,
            ratchet_tree,
            ..
        } => {
            assert_eq!(welcome, b"synthetic-welcome");
            assert_eq!(ratchet_tree, b"synthetic-tree");
        }
        _ => return Err("unexpected group reply".into()),
    }
    // The permit is consumed by the first successful reply, so neither the channel
    // nor a fresh dial can reuse it.
    assert!(channel.request(join).await.is_err());
    assert!(nb.open_group_permitted(addr).await.is_err());
    drop(channel);
    na.shutdown().await;
    nb.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn unauthorized_scope_and_revoked_handler_fail_closed() -> TestResult {
    let f = Fixture::new().await?;
    let mut channel = f.nb.open_group(f.na.endpoint_addr()?).await?;
    let ok = f.request(GroupPeerPart::KeyPackage {
        operation_id: "22222222-2222-4222-8222-222222222222".into(),
    });
    channel.request(ok.clone()).await?;

    // Server-side scope mismatch: raw channel is authorized but request is not.
    let mut forged = ok.clone();
    forged.scope.room = "44444444-4444-4444-8444-444444444444".into();
    assert!(channel.request(forged).await.is_err());

    *f.handler.missing.lock().map_err(|_| "lock")? = true;
    let mut channel = f.nb.open_group(f.na.endpoint_addr()?).await?;
    assert!(channel.request(ok.clone()).await.is_err());
    *f.handler.missing.lock().map_err(|_| "lock")? = false;

    // Replacing the handler closes the authorized channel immediately.
    let mut channel = f.nb.open_group(f.na.endpoint_addr()?).await?;
    channel.request(ok.clone()).await?;
    f.na.remove_group_handler()?;
    assert!(channel.request(ok.clone()).await.is_err());

    // Reinstalling is not an automatic trust restore for a closed channel.
    f.na.install_group_handler(f.handler.clone())?;
    let mut channel = f.nb.open_group(f.na.endpoint_addr()?).await?;
    channel.request(ok).await?;
    drop(channel);
    f.close().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn group_alpn_refuses_an_unlisted_device_key() -> TestResult {
    let f = Fixture::new().await?;
    let stranger = DeviceIdentity::generate(DeviceId::new_v4())?;
    let raw = net::Endpoint::bind_local(stranger.ed25519_seed(), &[GROUP_ALPN]).await?;
    // Authorization is checked per dial: an unlisted key normally gets no answer.
    // If a session is ever handed out, a well-formed request must stay unserved.
    let dialed = tokio::time::timeout(
        Duration::from_secs(5),
        raw.connect(f.na.endpoint_addr()?, GROUP_ALPN),
    )
    .await;
    if let Ok(Ok(conn)) = dialed {
        let request = serde_json::to_vec(&f.request(GroupPeerPart::KeyPackage {
            operation_id: "22222222-2222-4222-8222-222222222222".into(),
        }))?;
        let (mut send, mut recv) = conn.open_bi().await?;
        send.write_all(&(request.len() as u32).to_be_bytes())
            .await?;
        send.write_all(&request).await?;
        send.finish()?;
        let served = tokio::time::timeout(Duration::from_secs(2), recv.read_to_end(65536)).await;
        assert!(
            !matches!(served, Ok(Ok(bytes)) if !bytes.is_empty()),
            "unlisted device key was served"
        );
    }
    assert_eq!(f.handler.calls.load(Ordering::SeqCst), 0);
    raw.close().await;
    f.close().await;
    Ok(())
}
