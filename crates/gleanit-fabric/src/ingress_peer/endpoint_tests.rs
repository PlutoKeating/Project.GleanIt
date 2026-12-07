use super::*;

#[tokio::test]
async fn ingress_alpn_is_not_registered_on_bootstrap()
-> std::result::Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let device = DeviceIdentity::generate(DeviceId::new_v4())?;
    let root = AccountRootKey::generate()?;
    let agent_id = AgentId::new_v4();
    let node = FabricNode::bind(
        FabricNodeConfig {
            agent_id,
            device: device.clone(),
            epoch_ring: EpochKeyRing::new_genesis(agent_id, &root, device.public_record())?,
            bind_ipv4: Some(([127, 0, 0, 1], 0).into()),
            enable_mdns: false,
            discover_overlay_interfaces: false,
            relay: None,
            local_capabilities: None,
        },
        None,
    )
    .await?;
    let raw = Endpoint::builder(presets::Minimal)
        .relay_mode(RelayMode::Disabled)
        .bind()
        .await?;
    assert!(
        raw.connect(node.bootstrap.addr(), crate::ingress_peer::INGRESS_ALPN)
            .await
            .is_err()
    );
    assert!(
        node.bootstrap
            .connect(raw.addr(), crate::ingress_peer::INGRESS_ALPN)
            .await
            .is_err()
    );
    raw.close().await;
    node.shutdown().await;
    Ok(())
}
