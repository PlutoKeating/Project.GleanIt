use super::*;
use base64::Engine as _;
use prost::Message as _;
use std::time::Duration;
use tokio_websockets::Message;
#[path = "../../src/connectors/feishu/schema.rs"]
mod schema;
use schema::{Frame, Header};
fn header(key: &str, value: impl ToString) -> Header {
    Header {
        key: key.into(),
        value: value.to_string(),
    }
}
fn frame(id: &str, payload: &[u8], sum: usize, seq: usize) -> Message {
    Message::binary(
        Frame {
            seq_id: 17,
            log_id: 18,
            service: 9,
            method: 1,
            headers: vec![
                header("type", "event"),
                header("message_id", id),
                header("trace_id", "trace"),
                header("sum", sum),
                header("seq", seq),
            ],
            payload: Some(payload.to_vec()),
            ..Default::default()
        }
        .encode_to_vec(),
    )
}
async fn feishu_setup() -> TestResult<(HttpServer, WsServer, Session)> {
    let http = HttpServer::start("localhost").await?;
    let mut ws = WsServer::start("localhost").await?;
    http.reply(200,json!({"code":0,"data":{"URL":format!("{}/ws/v2?service_id=9&device_id=server-connection&ticket=url-credential-canary",ws.origin),"ClientConfig":{"PingInterval":1}}})).await;
    let session = Session::start(
        Source::feishu("app-test", "app-credential-canary"),
        ws.transport(&http)?,
        binding(),
        run(),
    )?;
    let uri = (&mut ws.request).await?;
    assert!(uri.contains("ticket=url-credential-canary"));
    let ping = Frame::decode(ws.data().await?.as_payload().as_ref())?;
    assert_eq!(ping.method, 0);
    assert_eq!(ping.service, 9);
    assert!(
        ping.headers
            .iter()
            .any(|h| h.key == "type" && h.value == "ping")
    );
    Ok((http, ws, session))
}
fn event(event_id: &str, kind: &str) -> Vec<u8> {
    json!({"schema":"2.0","header":{"event_id":event_id,"event_type":"im.message.receive_v1","app_id":"app-test","tenant_key":"tenant-test","token":"header-credential-canary"},"event":{"message":{"message_id":"business-message","message_type":kind,"content":"{\"text\":\"  literal token=do-not-edit  \"}"}}}).to_string().into_bytes()
}

#[tokio::test]
async fn feishu_protobuf_fragments_ids_heartbeat_and_authorized_ack() -> TestResult {
    let (http, mut ws, mut session) = feishu_setup().await?;
    assert!(http.requests().await[0].contains("\"AppSecret\":\"app-credential-canary\""));
    let payload = event("source-event", "text");
    ws.send(frame(
        "transport-message",
        &payload[payload.len() / 2..],
        2,
        1,
    ))
    .await?;
    assert!(
        tokio::time::timeout(Duration::from_millis(50), session.next_batch())
            .await
            .is_err()
    );
    ws.send(frame(
        "transport-message",
        &payload[..payload.len() / 2],
        2,
        0,
    ))
    .await?;
    let batch = next_batch(&mut session).await?;
    assert_eq!(batch.events[0].event_id, "source-event");
    assert_eq!(batch.events[0].kind, EventKind::Message);
    let body = String::from_utf8(batch.events[0].body.clone())?;
    assert!(!body.contains("credential-canary"));
    assert!(body.contains("literal token=do-not-edit"));
    let AckTarget::WebSocket {
        ref connection_id,
        ref message_id,
    } = batch.target
    else {
        return Err("wrong target".into());
    };
    assert_eq!(message_id, "transport-message");
    assert_ne!(connection_id, "server-connection");
    assert!(!format!("{session:?} {batch:?}").contains("credential-canary"));
    // Heartbeat continues while business authorization is absent.
    let ping = Frame::decode(ws.data().await?.as_payload().as_ref())?;
    assert_eq!(ping.method, 0);
    let mut wrong = authorization(batch.target.clone());
    wrong.binding.source_id = "77".repeat(32);
    assert_eq!(session.acknowledge(wrong).await, Err(Error::Authorization));
    session
        .acknowledge(authorization(batch.target.clone()))
        .await?;
    let response = Frame::decode(ws.data().await?.as_payload().as_ref())?;
    assert_eq!(response.method, 1);
    assert_eq!(response.seq_id, 17);
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&response.payload.ok_or("payload")?)?["code"],
        200
    );
    // Unsupported business is material first, never silently acknowledged.
    ws.send(frame(
        "ignored-transport",
        &event("ignored-event", "image"),
        1,
        0,
    ))
    .await?;
    let ignored = next_batch(&mut session).await?;
    assert_eq!(ignored.events[0].kind, EventKind::Ignored);
    let report = session.close().await?;
    assert_eq!(
        report.closed_websocket.ok_or("closure")?.connection_id,
        *connection_id
    );
    tokio::time::timeout(Duration::from_secs(2), &mut ws.disconnected).await??;
    ws.close().await;
    http.close().await;
    Ok(())
}

fn callback(id: &str, msg_id: &str) -> Message {
    Message::text(json!({"specVersion":"1.0","type":"CALLBACK","headers":{"messageId":id,"topic":"/v1.0/im/bot/messages/get","connectionId":"remote-connection","token":"header-credential-canary"},"data":json!({"msgId":msg_id,"msgtype":"text","text":{"content":" original text token=keep "},"sessionWebhook":"https://reply.invalid?access_token=reply-credential-canary","sessionWebhookExpiredTime":1800000000000_u64}).to_string()}).to_string())
}
async fn ding_setup() -> TestResult<(HttpServer, WsServer, Session)> {
    let http = HttpServer::start("localhost").await?;
    let mut ws = WsServer::start("localhost").await?;
    http.reply(
        200,
        json!({"endpoint":format!("{}/connect",ws.origin),"ticket":"ticket-credential-canary"}),
    )
    .await;
    let session = Session::start(
        Source::dingtalk("client-test", "secret-credential-canary"),
        ws.transport(&http)?,
        binding(),
        run(),
    )?;
    assert!(
        (&mut ws.request)
            .await?
            .contains("ticket=ticket-credential-canary")
    );
    Ok((http, ws, session))
}
#[tokio::test]
async fn dingtalk_real_stream_control_business_and_no_cross_connection_ack() -> TestResult {
    let (http, mut ws, mut session) = ding_setup().await?;
    let request = &http.requests().await[0];
    assert!(request.starts_with("POST /v1.0/gateway/connections/open "));
    assert!(request.contains("\"clientId\":\"client-test\""));
    assert!(request.contains("\"clientSecret\":\"secret-credential-canary\""));
    assert!(request.contains("\"type\":\"CALLBACK\""));
    assert!(!request.contains("\"EVENT\""));
    ws.send(Message::text(json!({"specVersion":"1.0","type":"SYSTEM","headers":{"messageId":"ping-id","topic":"ping"},"data":"{\"opaque\":\"ping-value\"}"}).to_string())).await?;
    let control: serde_json::Value = serde_json::from_slice(ws.data().await?.as_payload())?;
    assert_eq!(control["headers"]["messageId"], "ping-id");
    assert_eq!(control["data"], "{\"opaque\":\"ping-value\"}");
    ws.send(callback("transport-a", "business-a")).await?;
    let batch = next_batch(&mut session).await?;
    assert_eq!(batch.events[0].event_id, "business-a");
    assert!(!String::from_utf8(batch.events[0].body.clone())?.contains("credential-canary"));
    assert!(
        tokio::time::timeout(Duration::from_millis(50), ws.data())
            .await
            .is_err()
    );
    let old_ack = authorization(batch.target.clone());
    let old = session.close().await?.closed_websocket.ok_or("closed")?;
    tokio::time::timeout(Duration::from_secs(2), &mut ws.disconnected).await??;
    ws.close().await;
    http.close().await;
    let (http, mut ws, mut session) = ding_setup().await?;
    ws.send(callback("transport-a", "business-a")).await?;
    let second = next_batch(&mut session).await?;
    assert_ne!(second.target, batch.target);
    assert_eq!(second.events, batch.events);
    assert_eq!(
        session.acknowledge(old_ack).await,
        Err(Error::Authorization)
    );
    assert!(
        tokio::time::timeout(Duration::from_millis(50), ws.data())
            .await
            .is_err()
    );
    session.acknowledge(authorization(second.target)).await?;
    let ack: serde_json::Value = serde_json::from_slice(ws.data().await?.as_payload())?;
    assert_eq!(ack["headers"]["messageId"], "transport-a");
    assert_eq!(ack["code"], 200);
    ws.send(Message::text(json!({"specVersion":"1.0","type":"SYSTEM","headers":{"messageId":"bye-id","topic":"disconnect"},"data":"{}"}).to_string())).await?;
    let ack: serde_json::Value = serde_json::from_slice(ws.data().await?.as_payload())?;
    assert_eq!(ack["headers"]["messageId"], "bye-id");
    assert!(
        tokio::time::timeout(Duration::from_secs(2), session.next_batch())
            .await??
            .is_none()
    );
    assert_ne!(
        session
            .close()
            .await?
            .closed_websocket
            .ok_or("closed")?
            .connection_id,
        old.connection_id
    );
    ws.close().await;
    http.close().await;
    Ok(())
}

#[tokio::test]
async fn cancel_joins_real_socket_when_peer_keeps_a_partial_frame_open() -> TestResult {
    for feishu in [false, true] {
        let (http, mut ws, session) = if feishu {
            feishu_setup().await?
        } else {
            ding_setup().await?
        };
        // FIN binary, advertised 100 bytes; peer sends one and deliberately holds TCP open.
        ws.raw(vec![0x82, 100, 0]).await?;
        tokio::time::sleep(Duration::from_millis(30)).await;
        let report = tokio::time::timeout(Duration::from_secs(1), session.close()).await??;
        assert!(report.closed_websocket.is_some());
        tokio::time::timeout(Duration::from_secs(1), &mut ws.disconnected).await??;
        assert_eq!(http.requests().await.len(), 1);
        ws.close().await;
        http.close().await;
    }
    Ok(())
}

#[tokio::test]
async fn malformed_and_oversized_frames_close_without_business_ack() -> TestResult {
    for oversized in [false, true] {
        let (http, mut ws, mut session) = feishu_setup().await?;
        if oversized {
            ws.raw(vec![0x82, 127, 0, 0, 0, 0, 0, 0x20, 0, 0]).await?;
        } else {
            ws.send(Message::binary(vec![0xff, 0xff])).await?;
        }
        let error = tokio::time::timeout(Duration::from_secs(2), session.next_batch())
            .await?
            .err()
            .ok_or("error")?;
        assert_eq!(error, Error::Protocol);
        let report = session.close().await?;
        assert!(report.closed_websocket.is_some());
        assert!(ws.data().await.is_err());
        ws.close().await;
        http.close().await;
    }
    Ok(())
}

#[tokio::test]
async fn dingtalk_ignored_rich_text_strips_only_protocol_download_credentials() -> TestResult {
    let (http, mut ws, mut session) = ding_setup().await?;
    let msg = json!({"specVersion":"1.0","type":"CALLBACK","headers":{"messageId":"rich-transport","topic":"/v1.0/im/bot/messages/get"},"data":json!({"msgId":"rich-event","msgtype":"richText","content":{"richText":[{"text":"literal downloadCode=keep"},{"downloadCode":"download-credential-canary"}]}}).to_string()});
    ws.send(Message::text(msg.to_string())).await?;
    let batch = next_batch(&mut session).await?;
    assert_eq!(batch.events[0].kind, EventKind::Ignored);
    let body = String::from_utf8(batch.events[0].body.clone())?;
    assert!(body.contains("literal downloadCode=keep"));
    assert!(!body.contains("download-credential-canary"));
    assert!(
        tokio::time::timeout(Duration::from_millis(50), ws.data())
            .await
            .is_err()
    );
    session.acknowledge(authorization(batch.target)).await?;
    assert!(ws.data().await?.is_text());
    session.close().await?;
    ws.close().await;
    http.close().await;
    Ok(())
}

#[tokio::test]
async fn feishu_official_descriptor_protoc_fixture_over_real_wss() -> TestResult {
    let (http, mut ws, mut session) = feishu_setup().await?;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(include_str!("feishu-official.base64").trim())?;
    ws.send(Message::binary(bytes)).await?;
    let batch = next_batch(&mut session).await?;
    assert_eq!(batch.events[0].event_id, "official-event");
    assert!(!String::from_utf8(batch.events[0].body.clone())?.contains("credential-canary"));
    session.acknowledge(authorization(batch.target)).await?;
    let response = Frame::decode(ws.data().await?.as_payload().as_ref())?;
    assert_eq!(response.log_id_new.as_deref(), Some("new-log"));
    assert_eq!(response.payload_type.as_deref(), Some("application/json"));
    assert_eq!(response.payload_encoding.as_deref(), Some("json"));
    assert_eq!(response.seq_id, 17);
    assert_eq!(response.log_id, 18);
    session.close().await?;
    ws.close().await;
    http.close().await;
    Ok(())
}

#[tokio::test]
async fn feishu_bad_fragment_counts_and_duplicate_transport_content_fail_closed() -> TestResult {
    for mode in ["sum", "seq", "duplicate"] {
        let (http, ws, mut session) = feishu_setup().await?;
        match mode {
            "sum" => ws.send(frame("transport", b"{", usize::MAX, 0)).await?,
            "seq" => ws.send(frame("transport", b"{", 2, 2)).await?,
            _ => {
                ws.send(frame("transport", &event("first-event", "text"), 1, 0))
                    .await?;
                next_batch(&mut session).await?;
                ws.send(frame("transport", &event("changed-event", "text"), 1, 0))
                    .await?;
            }
        }
        assert!(
            tokio::time::timeout(Duration::from_secs(2), session.next_batch())
                .await?
                .is_err()
        );
        assert!(session.close().await?.closed_websocket.is_some());
        ws.close().await;
        http.close().await;
    }
    Ok(())
}

#[tokio::test]
async fn real_socket_closure_fact_retires_only_its_actual_inbox_ack() -> TestResult {
    struct Directory(std::path::PathBuf);
    impl Drop for Directory {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let dir =
        Directory(std::env::temp_dir().join(format!("gleanit-connectors-{}", new_source_id()?)));
    std::fs::create_dir(&dir.0)?;
    let device = gleanit_crypto::DeviceIdentity::from_seeds(
        "11111111-1111-4111-8111-111111111111".parse()?,
        [1; 32],
        [2; 32],
    )?;
    let mut inbox = Inbox::open(
        &dir.0.join("inbox.sqlite"),
        binding(),
        "synthetic-stream-app",
        device,
    )?;
    inbox.start_run(run(), None)?;
    let (http, mut ws, mut session) = ding_setup().await?;
    ws.send(callback("transport", "business")).await?;
    let batch = next_batch(&mut session).await?;
    let prepared = inbox.receive(&run(), batch)?;
    assert!(inbox.authorized_ack(&prepared.id).is_err());
    assert!(
        tokio::time::timeout(Duration::from_millis(50), ws.data())
            .await
            .is_err()
    );
    let closed = session
        .close()
        .await?
        .closed_websocket
        .ok_or("closed fact")?;
    tokio::time::timeout(Duration::from_secs(1), &mut ws.disconnected).await??;
    inbox.retire_closed_websocket_ack(&prepared.id, &closed)?;
    assert!(matches!(
        inbox.ack_state(&prepared.id)?,
        AckState::Retired { .. }
    ));
    let b = binding();
    // Synthetic trusted receipt tests lateness; this is not a cloud authorization claim.
    inbox.authorize(&Receipt {
        authority: b.authority,
        owner: b.owner,
        agent_id: b.agent_id,
        source_id: b.source_id,
        publication: prepared.publication,
        accepted_at: 1234,
    })?;
    assert!(inbox.authorized_ack(&prepared.id).is_err());
    assert_eq!(inbox.jobs(1)?.len(), 1);
    inbox.close()?;
    ws.close().await;
    http.close().await;
    Ok(())
}

#[tokio::test]
async fn feishu_ignored_card_strips_callback_credentials_not_user_form_fields() -> TestResult {
    let (http, mut ws, mut session) = feishu_setup().await?;
    let payload = json!({"header":{"app_id":"app-test","event_id":"card-event","event_type":"card.action.trigger"},"event":{"token":"card-credential-canary","context":{"preview_token":"preview-credential-canary"},"action":{"form_value":{"token":"user-entered-value"},"input_value":"token=keep"}}});
    ws.send(frame(
        "card-transport",
        payload.to_string().as_bytes(),
        1,
        0,
    ))
    .await?;
    let batch = next_batch(&mut session).await?;
    assert_eq!(batch.events[0].kind, EventKind::Ignored);
    let body = String::from_utf8(batch.events[0].body.clone())?;
    assert!(!body.contains("credential-canary"));
    assert!(body.contains("user-entered-value"));
    assert!(body.contains("token=keep"));
    assert!(
        tokio::time::timeout(Duration::from_millis(50), ws.data())
            .await
            .is_err()
    );
    session.acknowledge(authorization(batch.target)).await?;
    assert_eq!(
        Frame::decode(ws.data().await?.as_payload().as_ref())?.method,
        1
    );
    session.close().await?;
    ws.close().await;
    http.close().await;
    Ok(())
}
