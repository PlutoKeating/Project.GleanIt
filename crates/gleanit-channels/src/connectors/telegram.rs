use super::*;
use crate::inbox::{Cursor, Event, EventKind};
use serde_json::{Value, json};

async fn request(
    source: &Source,
    transport: &transport::Transport,
    method: &str,
    value: Value,
) -> Result<Value> {
    let v = transport
        .post(&format!("/bot{}/{method}", source.secret), &value)
        .await?;
    if v["ok"] != true {
        return Err(if v["error_code"] == 409 {
            Error::PollConflict
        } else {
            Error::Protocol
        });
    }
    v.get("result").cloned().ok_or(Error::Protocol)
}
pub(super) async fn run(
    source: &Source,
    transport: &transport::Transport,
    context: &mut Context,
) -> Result<()> {
    let me = request(source, transport, "getMe", json!({})).await?;
    if me["id"].as_u64() != Some(source.bot_id) || me["is_bot"] != true {
        return Err(Error::Identity);
    }
    let webhook = request(source, transport, "getWebhookInfo", json!({})).await?;
    if !string(&webhook, &["url"])?.is_empty() {
        return Err(Error::WebhookConflict);
    }
    let mut offset = None;
    let mut command: Option<Command> = None;
    loop {
        let mut params =
            json!({"timeout":30,"limit":100,"allowed_updates":["message","edited_message"]});
        if let Some(n) = offset {
            params["offset"] = json!(n)
        }
        let response = tokio::select! { biased;
            cmd=context.commands.recv(), if command.is_none()=>{
                let Some(cmd)=cmd else {return Ok(())};
                match permitted(context,&cmd.ack) {
                    Ok(n)=>{offset=Some(n);command=Some(cmd);},
                    Err(e)=>{let _=cmd.reply.send(Err(e));},
                }
                continue;
            },
            result=request(source,transport,"getUpdates",params)=>result,
        };
        if let Some(cmd) = command.take() {
            let _ = cmd
                .reply
                .send(response.as_ref().map(|_| ()).map_err(|e| *e));
        }
        let result = response?;
        let updates = result.as_array().ok_or(Error::Protocol)?;
        if updates.len() > 100 {
            return Err(Error::Limit);
        }
        if updates.is_empty() {
            continue;
        }
        let mut events = Vec::new();
        let mut next = offset.unwrap_or(0);
        for update in updates {
            let id = update["update_id"]
                .as_u64()
                .filter(|n| *n < i64::MAX as u64)
                .ok_or(Error::Protocol)?;
            next = next.max(id + 1);
            let (message, edit) = if let Some(m) = update.get("edited_message") {
                (m, true)
            } else {
                (&update["message"], false)
            };
            let supported = message["text"].is_string() || message["caption"].is_string();
            events.push(Event {
                event_id: id.to_string(),
                body: body(update)?,
                kind: if !supported {
                    EventKind::Ignored
                } else if edit {
                    EventKind::Edit
                } else {
                    EventKind::Message
                },
                telegram_update_id: Some(id),
            });
        }
        context
            .emit(Batch {
                events,
                cursor: Cursor::Telegram { next_offset: next },
                target: AckTarget::Telegram { offset: next },
            })
            .await?;
        // A batch is never a grant. No subsequent positive offset without a caller's exact ACK.
        loop {
            let Some(cmd) = context.commands.recv().await else {
                return Ok(());
            };
            match permitted(context, &cmd.ack) {
                Ok(n) => {
                    offset = Some(n);
                    command = Some(cmd);
                    break;
                }
                Err(e) => {
                    let _ = cmd.reply.send(Err(e));
                }
            }
        }
    }
}
fn permitted(context: &Context, ack: &AuthorizedAck) -> Result<u64> {
    context.authorized(ack).and(match ack.target {
        AckTarget::Telegram { offset } if offset > 0 && offset <= i64::MAX as u64 => Ok(offset),
        _ => Err(Error::Authorization),
    })
}
