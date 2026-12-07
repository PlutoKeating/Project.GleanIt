mod security;
mod support;
mod websocket;
use gleanit_channels::{connectors::*, inbox::*};
use serde_json::json;
use support::*;

#[tokio::test]
async fn telegram_real_https_never_acknowledges_a_new_batch_with_old_authority() -> TestResult {
    let server = HttpServer::start("localhost").await?;
    let config = Source::telegram("123:credential-canary", 123);
    server
        .reply(200, json!({"ok":true,"result":{"id":123,"is_bot":true}}))
        .await;
    server
        .reply(200, json!({"ok":true,"result":{"url":""}}))
        .await;
    server.reply(200, json!({"ok":true,"result":[{"update_id":7,"message":{"text":"  unchanged credential-canary text  "}}]})).await;
    let mut session = Session::start(config, server.transport()?, binding(), run())?;
    let batch = next_batch(&mut session).await?;
    assert_eq!(batch.events[0].event_id, "7");
    assert_eq!(batch.target, AckTarget::Telegram { offset: 8 });
    assert_eq!(server.requests().await.len(), 3);
    let requests = server.requests().await;
    assert!(requests[0].starts_with("POST /bot123:credential-canary/getMe "));
    assert!(requests[1].starts_with("POST /bot123:credential-canary/getWebhookInfo "));
    assert!(requests[2].contains("\"allowed_updates\":[\"message\",\"edited_message\"]"));
    assert!(!requests[2].contains("\"offset\""));
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&batch.events[0].body)?["message"]["text"],
        "  unchanged credential-canary text  "
    );
    server
        .reply(
            200,
            json!({"ok":true,"result":[{"update_id":9,"edited_message":{"text":"edited"}}]}),
        )
        .await;
    session
        .acknowledge(authorization(batch.target.clone()))
        .await?;
    let second = next_batch(&mut session).await?;
    assert_eq!(second.events[0].kind, EventKind::Edit);
    assert_eq!(second.events[0].event_id, "9");
    server
        .reply(
            200,
            json!({"ok":true,"result":[{"update_id":9,"edited_message":{"text":"edited"}}]}),
        )
        .await;
    session.acknowledge(authorization(batch.target)).await?;
    let _ = next_batch(&mut session).await?;
    let requests = server.requests().await;
    assert!(requests[3].contains("\"offset\":8"));
    assert!(requests[4].contains("\"offset\":8"));
    assert!(!requests[4].contains("\"offset\":10"));
    assert!(session.close().await?.closed_websocket.is_none());
    server.close().await;
    Ok(())
}

#[tokio::test]
async fn telegram_restored_authority_is_accepted_even_after_empty_initial_poll() -> TestResult {
    let server = HttpServer::start("localhost").await?;
    server
        .reply(200, json!({"ok":true,"result":{"id":123,"is_bot":true}}))
        .await;
    server
        .reply(200, json!({"ok":true,"result":{"url":""}}))
        .await;
    server.reply(200, json!({"ok":true,"result":[]})).await;
    server.reply(200, json!({"ok":true,"result":[]})).await;
    let session = Session::start(
        Source::telegram("123:secret", 123),
        server.transport()?,
        binding(),
        run(),
    )?;
    tokio::time::timeout(
        std::time::Duration::from_secs(2),
        session.acknowledge(authorization(AckTarget::Telegram { offset: 42 })),
    )
    .await??;
    assert!(
        server
            .requests()
            .await
            .iter()
            .any(|r| r.contains("\"offset\":42"))
    );
    session.close().await?;
    server.close().await;
    Ok(())
}
