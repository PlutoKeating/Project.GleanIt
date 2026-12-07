mod schema;
use super::*;
use crate::inbox::{Event, EventKind};
use prost::Message as _;
use schema::{Frame, Header};
use serde_json::json;
use std::collections::BTreeMap;
use tokio::time::Instant;
use tokio_websockets::Message;

struct Parts {
    created: Instant,
    parts: Vec<Option<Vec<u8>>>,
    bytes: usize,
    kind: String,
}
pub(super) struct Protocol {
    service: i32,
    app_id: String,
    parts: BTreeMap<String, Parts>,
    pub interval: Duration,
}
pub(super) async fn open(
    source: &Source,
    transport: &transport::Transport,
) -> Result<(reqwest::Url, Protocol)> {
    let v = transport
        .post(
            "/callback/ws/endpoint",
            &json!({"AppID":source.identity,"AppSecret":source.secret}),
        )
        .await?;
    if v["code"] != 0 {
        return Err(Error::Identity);
    }
    let url = transport.websocket_url(string(&v, &["data", "URL"])?)?;
    let service = url
        .query_pairs()
        .find(|(k, _)| k == "service_id")
        .and_then(|(_, v)| v.parse().ok())
        .ok_or(Error::Protocol)?;
    let mut protocol = Protocol {
        service,
        app_id: source.identity.clone(),
        parts: BTreeMap::new(),
        interval: Duration::from_secs(120),
    };
    protocol.configure(&v["data"]["ClientConfig"])?;
    Ok((url, protocol))
}
fn header<'a>(frame: &'a Frame, key: &str) -> Result<&'a str> {
    let mut matches = frame.headers.iter().filter(|h| h.key == key);
    let v = matches.next().ok_or(Error::Protocol)?;
    if matches.next().is_some() {
        return Err(Error::Protocol);
    }
    Ok(&v.value)
}
impl Protocol {
    fn configure(&mut self, value: &serde_json::Value) -> Result<()> {
        if let Some(v) = value.get("PingInterval") {
            let seconds = v
                .as_u64()
                .filter(|n| *n > 0 && *n <= 3600)
                .ok_or(Error::Protocol)?;
            self.interval = Duration::from_secs(seconds);
        }
        Ok(())
    }
    pub fn ping(&self) -> Message {
        let frame = Frame {
            service: self.service,
            method: 0,
            headers: vec![Header {
                key: "type".into(),
                value: "ping".into(),
            }],
            ..Default::default()
        };
        Message::binary(frame.encode_to_vec())
    }
    pub fn receive(&mut self, message: Message) -> Result<Option<(String, Event, Message)>> {
        if !message.is_binary() {
            return Err(Error::Protocol);
        }
        let mut frame =
            Frame::decode(message.as_payload().as_ref()).map_err(|_| Error::Protocol)?;
        if frame.service != self.service || frame.headers.len() > 64 {
            return Err(Error::Protocol);
        }
        // The official SDK parses payload bytes as JSON; these optional metadata
        // strings are preserved in the response, not used as codec selectors.
        if frame.method == 0 {
            match header(&frame, "type")? {
                "pong" => {
                    if let Some(payload) = frame.payload.as_ref().filter(|p| !p.is_empty()) {
                        self.configure(&json(payload)?)?
                    }
                }
                "ping" => {}
                _ => return Err(Error::Protocol),
            }
            return Ok(None);
        }
        if frame.method != 1 {
            return Err(Error::Protocol);
        }
        let id = identifier(header(&frame, "message_id")?)?;
        let kind = header(&frame, "type")?.to_owned();
        let sum = header(&frame, "sum")?
            .parse::<usize>()
            .map_err(|_| Error::Protocol)?;
        let seq = header(&frame, "seq")?
            .parse::<usize>()
            .map_err(|_| Error::Protocol)?;
        if sum == 0 || sum > 32 || seq >= sum {
            return Err(Error::Limit);
        }
        let mut payload = frame.payload.take().ok_or(Error::Protocol)?;
        self.parts
            .retain(|_, p| p.created.elapsed() < Duration::from_secs(5));
        if sum > 1 {
            if !self.parts.contains_key(&id) && self.parts.len() >= 16 {
                return Err(Error::Limit);
            }
            let total: usize = self.parts.values().map(|p| p.bytes).sum();
            if total + payload.len() > MAX_WIRE {
                return Err(Error::Limit);
            }
            let parts = self.parts.entry(id.clone()).or_insert_with(|| Parts {
                created: Instant::now(),
                parts: vec![None; sum],
                bytes: 0,
                kind: kind.clone(),
            });
            if parts.parts.len() != sum || parts.kind != kind {
                return Err(Error::Protocol);
            }
            if let Some(old) = &parts.parts[seq] {
                if old != &payload {
                    return Err(Error::Protocol);
                }
            } else {
                parts.bytes += payload.len();
                parts.parts[seq] = Some(payload);
            }
            if parts.bytes > MAX_BODY {
                return Err(Error::Limit);
            }
            if parts.parts.iter().any(Option::is_none) {
                return Ok(None);
            }
            payload = parts.parts.iter().flatten().flatten().copied().collect();
            self.parts.remove(&id);
        }
        if payload.len() > MAX_BODY {
            return Err(Error::Limit);
        }
        let mut value = json(&payload)?;
        if string(&value, &["header", "app_id"])? != self.app_id {
            return Err(Error::Identity);
        }
        let event_id = identifier(string(&value, &["header", "event_id"])?)?;
        let supported = kind == "event"
            && string(&value, &["header", "event_type"])? == "im.message.receive_v1"
            && value["event"]["message"]["message_type"] == "text";
        if supported {
            let content = json(string(&value, &["event", "message", "content"])?.as_bytes())?;
            string(&content, &["text"])?;
        }
        // Official verification tokens are transport credentials, not business content.
        if let Some(object) = value.as_object_mut() {
            object.remove("token");
        }
        if let Some(object) = value["header"].as_object_mut() {
            object.remove("token");
        }
        // Official P2CardActionTriggerData / CallBackContext credentials. Even
        // ignored card events must not persist these; action/form values stay intact.
        if value["header"]["event_type"] == "card.action.trigger" {
            if let Some(object) = value
                .get_mut("event")
                .and_then(serde_json::Value::as_object_mut)
            {
                object.remove("token");
            }
            if let Some(object) = value
                .pointer_mut("/event/context")
                .and_then(serde_json::Value::as_object_mut)
            {
                object.remove("preview_token");
            }
        }
        let event = Event {
            event_id,
            body: body(&value)?,
            kind: if supported {
                EventKind::Message
            } else {
                EventKind::Ignored
            },
            telegram_update_id: None,
        };
        frame.payload = Some(br#"{"code":200}"#.to_vec());
        frame.headers.push(Header {
            key: "biz_rt".into(),
            value: "0".into(),
        });
        Ok(Some((id, event, Message::binary(frame.encode_to_vec()))))
    }
}
