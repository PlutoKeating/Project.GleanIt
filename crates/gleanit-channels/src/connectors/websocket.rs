use super::*;
use crate::inbox::{Cursor, Event};
use futures_util::{SinkExt, StreamExt};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use tokio_websockets::Message;
struct Pending {
    reply: Message,
    digest: [u8; 32],
}
async fn send(socket: &mut transport::Socket, message: Message) -> Result<()> {
    tokio::time::timeout(IO_TIMEOUT, socket.send(message))
        .await
        .map_err(|_| Error::Transport)?
        .map_err(|_| Error::Transport)
}
pub(super) async fn run(
    source: &Source,
    transport: &transport::Transport,
    context: &mut Context,
) -> Result<()> {
    let (url, mut feishu) = match source.kind {
        Kind::Feishu => {
            let (url, protocol) = feishu::open(source, transport).await?;
            (url, Some(protocol))
        }
        Kind::DingTalk => (dingtalk::open(source, transport).await?, None),
        Kind::Telegram => return Err(Error::Configuration),
    };
    let mut socket = transport.connect(&url).await?;
    let connection_id = crate::inbox::new_source_id().map_err(|_| Error::Transport)?;
    // Stored internally now; exposed only after this future and its socket are dropped.
    context.closed = Some(ClosedWebSocket {
        binding: context.binding.clone(),
        run_id: context.run.run_id,
        connection_id: connection_id.clone(),
    });
    let mut pending: BTreeMap<String, Pending> = BTreeMap::new();
    let mut next_ping = tokio::time::Instant::now();
    loop {
        tokio::select! { biased;
            cmd=context.commands.recv()=>{
                let Some(cmd)=cmd else {return Ok(())};
                let permitted=context.authorized(&cmd.ack).and_then(|()|match &cmd.ack.target {
                    AckTarget::WebSocket {connection_id:id,message_id} if id==&connection_id=>pending.get(message_id).map(|p|(message_id.clone(),p.reply.clone())).ok_or(Error::Authorization),
                    _=>Err(Error::Authorization),
                });
                match permitted {
                    Ok((id,reply))=>{let result=send(&mut socket,reply).await;let _=cmd.reply.send(result);result?;pending.remove(&id);},
                    Err(e)=>{let _=cmd.reply.send(Err(e));},
                }
            },
            _=tokio::time::sleep_until(next_ping)=>{
                let message=feishu.as_ref().map_or_else(||Message::ping(Vec::new()),|p|p.ping());
                send(&mut socket,message).await?;
                next_ping=tokio::time::Instant::now()+feishu.as_ref().map_or(Duration::from_secs(60),|p|p.interval);
            },
            message=socket.next()=>{
                let Some(message)=message else {return Ok(())};
                let message=message.map_err(|_|Error::Protocol)?;
                if message.is_close() {return Ok(())}
                if message.is_ping() || message.is_pong() {continue}
                let incoming=if let Some(protocol)=feishu.as_mut() {
                    let incoming=protocol.receive(message)?;
                    next_ping=next_ping.min(tokio::time::Instant::now()+protocol.interval);
                    incoming
                } else {
                    match dingtalk::receive(message)? {
                        dingtalk::Incoming::Control {reply,disconnect}=>{send(&mut socket,reply).await?;if disconnect {return Ok(())};None},
                        dingtalk::Incoming::Business {id,event,reply}=>Some((id,event,reply)),
                    }
                };
                if let Some((id,event,reply))=incoming {deliver(context,&connection_id,&mut pending,id,event,reply)?;}
            }
        }
    }
}
fn deliver(
    context: &Context,
    connection_id: &str,
    pending: &mut BTreeMap<String, Pending>,
    id: String,
    event: Event,
    reply: Message,
) -> Result<()> {
    let digest = Sha256::digest(serde_json::to_vec(&event).map_err(|_| Error::Protocol)?).into();
    if let Some(old) = pending.get(&id) {
        if old.digest != digest {
            return Err(Error::Protocol);
        }
        return Ok(());
    }
    if pending.len() >= 128 {
        return Err(Error::Limit);
    }
    let batch = Batch {
        events: vec![event],
        cursor: Cursor::WebSocket { cursor: None },
        target: AckTarget::WebSocket {
            connection_id: connection_id.into(),
            message_id: id.clone(),
        },
    };
    context
        .events
        .try_send(Ok(batch))
        .map_err(|_| Error::Limit)?;
    pending.insert(id, Pending { reply, digest });
    Ok(())
}
