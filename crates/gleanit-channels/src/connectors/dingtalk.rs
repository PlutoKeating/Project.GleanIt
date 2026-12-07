use super::*;
use crate::inbox::{Event, EventKind};
use serde_json::{Value, json};
use tokio_websockets::Message;
pub(super) const TOPIC: &str = "/v1.0/im/bot/messages/get";
pub(super) async fn open(
    source: &Source,
    transport: &transport::Transport,
) -> Result<reqwest::Url> {
    let v=transport.post("/v1.0/gateway/connections/open",&json!({"clientId":source.identity,"clientSecret":source.secret,"subscriptions":[{"type":"CALLBACK","topic":TOPIC}],"ua":"gleanit-channels","localIp":""})).await?;
    let mut url = transport.websocket_url(string(&v, &["endpoint"])?)?;
    if url.query().is_some() {
        return Err(Error::Protocol);
    }
    let ticket = string(&v, &["ticket"])?;
    if ticket.is_empty() || ticket.len() > 4096 {
        return Err(Error::Protocol);
    }
    url.query_pairs_mut().append_pair("ticket", ticket);
    Ok(url)
}
pub(super) enum Incoming {
    Control {
        reply: Message,
        disconnect: bool,
    },
    Business {
        id: String,
        event: Event,
        reply: Message,
    },
}
fn ack(id: &str, data: Value, message: &str) -> Message {
    Message::text(json!({"code":200,"headers":{"messageId":id,"contentType":"application/json"},"message":message,"data":data.to_string()}).to_string())
}
pub(super) fn receive(message: Message) -> Result<Incoming> {
    let value = json(message.as_text().ok_or(Error::Protocol)?.as_bytes())?;
    if value["specVersion"] != "1.0" {
        return Err(Error::Protocol);
    }
    let id = identifier(string(&value, &["headers", "messageId"])?)?;
    let topic = string(&value, &["headers", "topic"])?;
    let mut data = json(string(&value, &["data"])?.as_bytes())?;
    match string(&value, &["type"])? {
        "SYSTEM" => {
            if !matches!(topic, "ping" | "disconnect") {
                return Err(Error::Protocol);
            }
            Ok(Incoming::Control {
                reply: ack(&id, data, "OK"),
                disconnect: topic == "disconnect",
            })
        }
        "CALLBACK" => {
            let event_id = identifier(string(&data, &["msgId"])?)?;
            let supported = topic == TOPIC && data["msgtype"] == "text";
            if supported {
                string(&data, &["text", "content"])?;
            }
            // Session reply URLs and download credentials are not ingress business material.
            if let Some(object) = data.as_object_mut() {
                object.remove("sessionWebhook");
                object.remove("sessionWebhookExpiredTime");
            }
            for path in ["/content", "/picture", "/file", "/audio", "/video"] {
                if let Some(object) = data.pointer_mut(path).and_then(Value::as_object_mut) {
                    object.remove("downloadCode");
                }
            }
            if let Some(items) = data
                .pointer_mut("/content/richText")
                .and_then(Value::as_array_mut)
            {
                for item in items {
                    if let Some(object) = item.as_object_mut() {
                        object.remove("downloadCode");
                    }
                }
            }
            let event = Event {
                event_id,
                body: body(&data)?,
                kind: if supported {
                    EventKind::Message
                } else {
                    EventKind::Ignored
                },
                telegram_update_id: None,
            };
            Ok(Incoming::Business {
                id: id.clone(),
                event,
                reply: ack(&id, json!({"response":"OK"}), ""),
            })
        }
        _ => Err(Error::Protocol),
    }
}
