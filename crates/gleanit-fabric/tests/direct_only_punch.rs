//! Two-process fixture driven by direct_only_netns.sh. No account, DNS, Hub or actual user identity.
use gleanit_crypto::{
    AccountRootKey, DeviceIdentity, EpochKey, EpochKeyRing, PackCompartment, SealedPackfile,
    open_packfile, seal_packfile, verify_ed25519_signature,
};
use gleanit_fabric::{
    EndpointAddr, EndpointId, FabricNode, FabricNodeConfig, FabricRpcHandler, FabricRpcRequest,
    FabricRpcResponse, PeerPathKind,
};
use gleanit_types::{AgentId, DeviceId, Epoch, HlcTimestamp};
use std::{
    env,
    error::Error,
    fs,
    net::SocketAddr,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

/// 每一侧都供出自己签过名的一包历史，由对端按分页拉走。
struct Serve {
    pack: SealedPackfile,
    served: AtomicUsize,
}
impl FabricRpcHandler for Serve {
    fn history_page(
        &self,
        _: DeviceId,
        _: Vec<(DeviceId, u64)>,
    ) -> gleanit_types::Result<(Vec<SealedPackfile>, u64)> {
        self.served.fetch_add(1, Ordering::SeqCst);
        Ok((vec![self.pack.clone()], 0))
    }
    fn handle_rpc(&self, _: DeviceId, _: FabricRpcRequest) -> FabricRpcResponse {
        FabricRpcResponse::Error {
            code: "rejected".into(),
            detail: "history only".into(),
        }
    }
}

async fn barrier(dir: &Path, phase: &str, side: &str, other: &str) -> Result<(), Box<dyn Error>> {
    fs::write(dir.join(format!("{phase}-{side}")), b"")?;
    tokio::time::timeout(Duration::from_secs(12), async {
        while !dir.join(format!("{phase}-{other}")).exists() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires the two isolated roles created by direct_only_netns.sh"]
async fn namespace_device() -> Result<(), Box<dyn Error>> {
    let dir = PathBuf::from(env::var("FABRIC_ROUND_DIR")?);
    let seed = fs::read(dir.join("seed"))?;
    let key = |purpose: &str| blake3::derive_key(purpose, &seed);
    let side = env::var("FABRIC_SIDE")?;
    let (local, remote, other) = match side.as_str() {
        "a" => (1, 2, "b"),
        "b" => (2, 1, "a"),
        _ => return Err("invalid side".into()),
    };
    let dev = |i| {
        DeviceIdentity::from_seeds(
            DeviceId::from_bytes([i; 16]),
            key(&format!("fixture/ed/{i}")),
            key(&format!("fixture/xw/{i}")),
        )
    };
    let local = dev(local)?;
    let remote = dev(remote)?;
    let agent = AgentId::from_bytes([3; 16]);
    let root = AccountRootKey::from_bytes(key("fixture/root"));
    let epoch = Epoch::new(1);
    let epoch_key = EpochKey::from_bytes(key("fixture/epoch"));
    let mut ring = EpochKeyRing::new_genesis_with_key(
        agent,
        &root,
        dev(1)?.public_record(),
        epoch_key.clone(),
    )?;
    ring.add_device(&root, dev(2)?.public_record())?;
    let hlc = HlcTimestamp::from_parts(1, 0, local.device_id().hlc_node_tag());
    let body = b"direct-only-punch";
    let signed = [local.sign_bytes(body)?.as_slice(), body].concat();
    let pack = seal_packfile(
        agent,
        local.device_id(),
        PackCompartment::Core,
        epoch,
        &epoch_key,
        1,
        1,
        hlc,
        hlc,
        &signed,
    )?;
    let seen = Arc::new(Serve {
        pack,
        served: AtomicUsize::new(0),
    });
    let node = FabricNode::bind(
        FabricNodeConfig {
            agent_id: agent,
            device: local.clone(),
            epoch_ring: ring,
            bind_ipv4: Some(env::var("FABRIC_BIND")?.parse()?),
            enable_mdns: false,
            discover_overlay_interfaces: false,
        },
        Some(seen.clone()),
    )
    .await?;
    assert!(node.direct_objects_enabled());
    let remote_id = EndpointId::from_bytes(remote.ed25519_public_key())?;
    let candidate: SocketAddr = env::var("FABRIC_PEER")?.parse()?;
    let addr = EndpointAddr::new(remote_id).with_ip_addr(candidate);
    barrier(&dir, "ready", &side, other).await?;
    // Both roles get the same round time, independent of process start latency.
    if side == "a" {
        let at = SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis() + 250;
        fs::write(dir.join("time.tmp"), at.to_string())?;
        fs::rename(dir.join("time.tmp"), dir.join("time"))?;
    }
    barrier(&dir, "timed", &side, other).await?;
    let at: u128 = fs::read_to_string(dir.join("time"))?.parse()?;
    tokio::time::sleep(Duration::from_millis(
        at.saturating_sub(SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis())
            .try_into()?,
    ))
    .await;
    let begin = Instant::now();
    let reply = tokio::time::timeout(
        Duration::from_secs(12),
        node.pull_history_page(addr, Vec::new(), &Default::default()),
    )
    .await?;
    let elapsed = begin.elapsed().as_millis();
    barrier(&dir, "done", &side, other).await?;
    if env::var("FABRIC_BLOCKED")? == "1" {
        assert!(reply.is_err());
        assert_eq!(seen.served.load(Ordering::SeqCst), 0);
        println!("side={side} selected=none result=waiting_direct elapsed_ms={elapsed}");
    } else {
        let (packs, _) = reply?;
        let [pack] = &packs[..] else {
            return Err("expected exactly one pack".into());
        };
        assert_eq!(pack.aad.device_id, remote.device_id());
        let data = open_packfile(pack, &epoch_key)?;
        let (sig, received) = data.split_first_chunk::<64>().ok_or("short pack")?;
        assert_eq!(received, body);
        verify_ed25519_signature(remote.ed25519_public_key(), received, sig)?;
        let path = node
            .peer_statuses()
            .into_iter()
            .find(|peer| peer.device_id == remote.device_id())
            .ok_or("peer missing")?
            .path;
        assert!(matches!(path, PeerPathKind::DirectIp { addr, .. } if addr == candidate));
        assert_eq!(seen.served.load(Ordering::SeqCst), 1);
        println!("side={side} selected=DirectIp result=verified_pack elapsed_ms={elapsed}");
    }
    barrier(&dir, "observed", &side, other).await?;
    node.shutdown().await;
    Ok(())
}
