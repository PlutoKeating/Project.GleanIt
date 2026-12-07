use super::*;
use crate::ControlPlaneConfig;

#[tokio::test]
async fn registry_constructor_uses_the_selected_deployment() -> Result<()> {
    let config = ControlPlaneConfig::custom(
        "https://registry.example.test:8443",
        "https://identity.example.test/tenant",
        "synthetic-runtime",
        "https://bootstrap.example.test",
        7842,
    )?;
    let agent = AgentId::new_v4();
    let root = [42; 32];
    let witness = RegistryWitness::new(
        &config,
        [7; 32],
        agent,
        DeviceIdentity::generate(DeviceId::new_v4())?,
        root,
        1,
        "synthetic-token".into(),
        Arc::new(Pins(root, Mutex::new(Checkpoint::default()))),
    )?;
    assert_eq!(witness.base, config.registry_agent_url(agent));
    Ok(())
}

#[tokio::test]
async fn registry_constructor_still_requires_token_and_confirmed_root() -> Result<()> {
    for (token, pin) in [
        ("", [42; 32]),
        (" \n", [42; 32]),
        ("synthetic-token", [43; 32]),
    ] {
        assert!(
            RegistryWitness::new(
                &ControlPlaneConfig::official(),
                [7; 32],
                AgentId::new_v4(),
                DeviceIdentity::generate(DeviceId::new_v4())?,
                [42; 32],
                1,
                token.into(),
                Arc::new(Pins(pin, Mutex::new(Checkpoint::default()))),
            )
            .is_err()
        );
    }
    Ok(())
}

#[tokio::test]
async fn registry_http_errors_are_redacted_and_redirects_are_not_followed() -> Result<()> {
    let mut witness = RegistryWitness::new(
        &ControlPlaneConfig::official(),
        [7; 32],
        AgentId::new_v4(),
        DeviceIdentity::generate(DeviceId::new_v4())?,
        [42; 32],
        1,
        "synthetic-token".into(),
        Arc::new(Pins([42; 32], Mutex::new(Checkpoint::default()))),
    )?;
    // This internal cfg(test) seam does not expose HTTP in the production config.
    let net = TcpListener::bind("127.0.0.1:0")
        .await
        .map_err(|_| unavailable())?;
    let trap = TcpListener::bind("127.0.0.1:0")
        .await
        .map_err(|_| unavailable())?;
    witness.base = format!("http://{}", net.local_addr().map_err(|_| unavailable())?);
    let server = async {
        for status in ["302 Found", "401 Unauthorized", "500 Internal Server Error"] {
            let (mut socket, _, _) = receive(&net).await?;
            let body = "synthetic-response-secret";
            let response = format!(
                "HTTP/1.1 {status}\r\nLocation: http://{}/synthetic-location-secret\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                trap.local_addr().map_err(|_| unavailable())?,
                body.len(),
            );
            socket
                .write_all(response.as_bytes())
                .await
                .map_err(|_| unavailable())?;
        }
        Ok::<_, GleanItError>(())
    };
    let client = async {
        for i in 0..3 {
            let result = metadata::<Value>(
                witness
                    .http
                    .get(&witness.base)
                    .bearer_auth(witness.access()?.as_str()),
                4096,
            )
            .await;
            let Err(error) = result else {
                return Err(unavailable());
            };
            if i == 1 {
                assert!(matches!(error, GleanItError::CredentialRejected { .. }));
            } else {
                assert_eq!(
                    error.to_string(),
                    denied("registry did not authorize request").to_string()
                );
            }
        }
        assert!(
            tokio::time::timeout(Duration::from_millis(100), trap.accept())
                .await
                .is_err()
        );
        Ok::<_, GleanItError>(())
    };
    tokio::time::timeout(Duration::from_secs(10), async {
        tokio::try_join!(server, client)
    })
    .await
    .map_err(|_| unavailable())??;
    Ok(())
}
