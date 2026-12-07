use super::*;
use std::time::Duration;
#[tokio::test]
async fn tls_ca_san_redirect_and_arbitrary_ws_discovery_reject_without_leaking_secrets()
-> TestResult {
    for mode in ["ca", "san", "redirect", "foreign-ws"] {
        let server = HttpServer::start(if mode == "san" {
            "wrong.invalid"
        } else {
            "localhost"
        })
        .await?;
        server.reply(if mode=="redirect" {302} else {200},json!({"endpoint":"wss://credential-canary.invalid/connect","ticket":"ticket-credential-canary"})).await;
        let config = TransportConfig::new(
            &server.origin,
            &["wss://permitted.invalid"],
            if mode == "ca" {
                vec![]
            } else {
                vec![server.ca.clone()]
            },
        )?;
        assert!(!format!("{config:?}").contains("localhost"));
        let source = Source::dingtalk("app-test", "secret-credential-canary");
        assert!(!format!("{source:?}").contains("credential-canary"));
        let mut session = Session::start(source, config, binding(), run())?;
        let error = tokio::time::timeout(Duration::from_secs(3), session.next_batch())
            .await?
            .err()
            .ok_or("expected failure")?;
        assert!(!format!("{error:?} {error}").contains("credential-canary"));
        if matches!(mode, "ca" | "san") {
            assert!(server.requests().await.is_empty());
        }
        if mode == "redirect" {
            assert_eq!(error, Error::Rejected(302));
        }
        if mode == "foreign-ws" {
            assert_eq!(error, Error::Configuration);
        }
        assert!(session.close().await?.closed_websocket.is_none());
        server.close().await;
    }
    Ok(())
}
#[tokio::test]
async fn telegram_webhook_identity_and_409_conflicts_are_explicit() -> TestResult {
    for mode in ["webhook", "identity", "409"] {
        let server = HttpServer::start("localhost").await?;
        server.reply(200,json!({"ok":true,"result":{"id":if mode=="identity" {999} else {123},"is_bot":true}})).await;
        server.reply(200,json!({"ok":true,"result":{"url":if mode=="webhook" {"https://secret-credential-canary.invalid"} else {""}}})).await;
        server
            .reply(409, json!({"description":"secret-credential-canary"}))
            .await;
        let mut session = Session::start(
            Source::telegram("123:secret-credential-canary", 123),
            server.transport()?,
            binding(),
            run(),
        )?;
        let error = tokio::time::timeout(Duration::from_secs(2), session.next_batch())
            .await?
            .err()
            .ok_or("expected failure")?;
        assert_eq!(
            error,
            match mode {
                "webhook" => Error::WebhookConflict,
                "identity" => Error::Identity,
                _ => Error::PollConflict,
            }
        );
        assert!(
            !server
                .requests()
                .await
                .iter()
                .any(|r| r.contains("deleteWebhook"))
        );
        assert!(!format!("{error}").contains("credential-canary"));
        session.close().await?;
        server.close().await;
    }
    Ok(())
}
#[tokio::test]
async fn cancelling_pending_https_request_joins_without_waiting_for_peer() -> TestResult {
    let server = HttpServer::start("localhost").await?;
    let session = Session::start(
        Source::telegram("123:secret", 123),
        server.transport()?,
        binding(),
        run(),
    )?;
    tokio::time::timeout(Duration::from_secs(2), async {
        while server.requests().await.is_empty() {
            tokio::task::yield_now().await;
        }
    })
    .await?;
    let report = tokio::time::timeout(Duration::from_secs(1), session.close()).await??;
    assert_eq!(report.outcome, Ok(()));
    assert!(report.closed_websocket.is_none());
    assert_eq!(server.requests().await.len(), 1);
    server.close().await;
    Ok(())
}

#[tokio::test]
async fn cancel_https_half_body_drops_the_actual_tls_socket() -> TestResult {
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpListener,
        sync::oneshot,
    };
    let (ca, tls) = tls("localhost")?;
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let origin = format!("https://localhost:{}", listener.local_addr()?.port());
    let (ready, wait) = oneshot::channel();
    let server = tokio::spawn(async move {
        let (socket, _) = listener.accept().await?;
        let mut socket = tls.accept(socket).await?;
        let mut request = vec![];
        while !request.ends_with(b"\r\n\r\n") {
            request.push(socket.read_u8().await?);
        }
        let mut request_body = [0; 2];
        socket.read_exact(&mut request_body).await?;
        socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 1024\r\nContent-Type: application/json\r\n\r\n{").await?;
        socket.flush().await?;
        let _ = ready.send(());
        let mut one = [0; 1];
        // EOF or TLS truncation both prove peer socket closure, not just local task cancellation.
        assert!(!matches!(socket.read(&mut one).await, Ok(1)));
        TestResult::Ok(())
    });
    let config = TransportConfig::new(&origin, &[], vec![ca])?;
    let session = Session::start(
        Source::telegram("123:secret", 123),
        config,
        binding(),
        run(),
    )?;
    tokio::time::timeout(Duration::from_secs(2), wait).await??;
    tokio::time::timeout(Duration::from_secs(1), session.close()).await??;
    tokio::time::timeout(Duration::from_secs(1), server).await???;
    Ok(())
}

#[tokio::test]
async fn websocket_tls_san_and_ca_failure_never_send_the_ticket() -> TestResult {
    for bad_ca in [false, true] {
        let http = HttpServer::start("localhost").await?;
        let mut ws = WsServer::start(if bad_ca { "localhost" } else { "wrong.invalid" }).await?;
        http.reply(
            200,
            json!({"endpoint":format!("{}/connect",ws.origin),"ticket":"wss-credential-canary"}),
        )
        .await;
        let roots = if bad_ca {
            vec![http.ca.clone()]
        } else {
            vec![http.ca.clone(), ws.ca.clone()]
        };
        let config = TransportConfig::new(&http.origin, &[&ws.origin], roots)?;
        let mut session =
            Session::start(Source::dingtalk("app", "secret"), config, binding(), run())?;
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(2), session.next_batch()).await?,
            Err(Error::Transport)
        );
        assert!((&mut ws.request).await.is_err());
        assert!(session.close().await?.closed_websocket.is_none());
        ws.close().await;
        http.close().await;
    }
    Ok(())
}

#[tokio::test]
async fn telegram_rejects_wrong_scope_run_zero_and_negative_encoded_offsets() -> TestResult {
    let server = HttpServer::start("localhost").await?;
    server
        .reply(200, json!({"ok":true,"result":{"id":123,"is_bot":true}}))
        .await;
    server
        .reply(200, json!({"ok":true,"result":{"url":""}}))
        .await;
    server.reply(200,json!({"ok":true,"result":[{"update_id":5,"message":{"caption":"caption"}},{"update_id":6,"message":{"photo":[]}}]})).await;
    let mut session = Session::start(
        Source::telegram("123:secret", 123),
        server.transport()?,
        binding(),
        run(),
    )?;
    let batch = next_batch(&mut session).await?;
    assert_eq!(batch.events[0].kind, EventKind::Message);
    assert_eq!(batch.events[1].kind, EventKind::Ignored);
    for mode in 0..7 {
        let mut ack = authorization(batch.target.clone());
        match mode {
            0 => ack.binding.owner = "66".repeat(32),
            1 => ack.binding.agent_id = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb".into(),
            2 => ack.id.run_id = 2,
            3 => ack.checkpoint.seq = 2,
            4 => ack.target = AckTarget::Telegram { offset: 0 },
            5 => ack.target = AckTarget::Telegram { offset: u64::MAX },
            _ => {
                ack.target = AckTarget::WebSocket {
                    connection_id: "c".into(),
                    message_id: "m".into(),
                }
            }
        }
        assert_eq!(session.acknowledge(ack).await, Err(Error::Authorization));
    }
    assert_eq!(server.requests().await.len(), 3);
    session.cancel();
    assert_eq!(
        session.acknowledge(authorization(batch.target)).await,
        Err(Error::Closed)
    );
    session.close().await?;
    server.close().await;
    Ok(())
}

#[tokio::test]
async fn websocket_upgrade_redirect_is_not_followed() -> TestResult {
    let http = HttpServer::start("localhost").await?;
    let redirect = HttpServer::start("localhost").await?;
    let ws_origin = redirect.origin.replacen("https:", "wss:", 1);
    http.reply(
        200,
        json!({"endpoint":format!("{ws_origin}/connect"),"ticket":"ticket-credential-canary"}),
    )
    .await;
    redirect
        .reply(302, json!({"diagnostic":"credential-canary"}))
        .await;
    let config = TransportConfig::new(
        &http.origin,
        &[&ws_origin],
        vec![http.ca.clone(), redirect.ca.clone()],
    )?;
    let mut session = Session::start(Source::dingtalk("app", "secret"), config, binding(), run())?;
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(2), session.next_batch()).await?,
        Err(Error::Transport)
    );
    assert!(session.close().await?.closed_websocket.is_none());
    assert_eq!(redirect.requests().await.len(), 1);
    redirect.close().await;
    http.close().await;
    Ok(())
}
