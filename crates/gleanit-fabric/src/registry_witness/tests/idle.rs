use super::*;

/// 对面正要关掉歇着的连接时，下一次请求不能撞上去：撞上去的那次没有回答。
#[tokio::test]
async fn a_rested_connection_is_not_reused() -> Result<()> {
    let agent = AgentId::new_v4();
    let root = AccountRootKey::generate()?.verifying_key_bytes()?;
    let mut client = RegistryWitness::new(
        &ControlPlaneConfig::official(),
        [3; 32],
        agent,
        DeviceIdentity::generate(DeviceId::new_v4())?,
        root,
        1,
        "synthetic-token".into(),
        Arc::new(Pins(root, Mutex::new(Checkpoint::default()))),
    )?;
    let net = TcpListener::bind("127.0.0.1:0")
        .await
        .map_err(|_| unavailable())?;
    client.base = format!("http://{}", net.local_addr().map_err(|_| unavailable())?);
    let server = async {
        let mut kept = Vec::new();
        for _ in 0..2 {
            let (mut socket, _, _) = receive(&net).await?;
            socket
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{}")
                .await
                .map_err(|_| unavailable())?;
            kept.push(socket);
        }
        Ok::<_, GleanItError>(kept.len())
    };
    let requests = async {
        let _ = client.refresh_roster().await;
        tokio::time::sleep(IDLE_KEPT + Duration::from_millis(300)).await;
        let _ = client.refresh_roster().await;
    };
    // 复用旧连接的话，服务端等不到第二条，这里会超时。
    let (connections, ()) = tokio::time::timeout(Duration::from_secs(8), async {
        tokio::join!(server, requests)
    })
    .await
    .map_err(|_| unavailable())?;
    assert_eq!(connections?, 2);
    Ok(())
}
