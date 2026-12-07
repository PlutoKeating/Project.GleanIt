use super::{storage, types::*};
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct AckRecord {
    pub id: AckId,
    pub target: AckTarget,
    pub event_ids: Vec<String>,
}

pub(super) fn business_id(binding: &Binding, event: &Event) -> InboxResult<String> {
    Ok(digest(&encode(&(
        "gleanit/inbox/business/v1",
        binding,
        &event.event_id,
        event.kind,
    ))?))
}
pub(super) fn state_advances(old: BusinessState, new: BusinessState) -> bool {
    old == new
        || matches!(
            (old, new),
            (
                BusinessState::Pending,
                BusinessState::Unknown | BusinessState::Complete | BusinessState::DeadLetter
            ) | (
                BusinessState::Unknown,
                BusinessState::Complete | BusinessState::DeadLetter
            )
        )
}
pub(super) fn cursor(db: &Connection, scope: &str) -> InboxResult<Option<Cursor>> {
    storage::get(db, scope, "cursor")?.ok_or(InboxError::Integrity)
}
fn cursor_covers(new: &Option<Cursor>, old: &Option<Cursor>) -> bool {
    match (new, old) {
        (_, None) => true,
        (Some(Cursor::Telegram { next_offset: a }), Some(Cursor::Telegram { next_offset: b })) => {
            a >= b
        }
        (Some(Cursor::WebSocket { .. }), Some(Cursor::WebSocket { .. })) => true,
        _ => false,
    }
}
fn validate_event(event: &Event, cursor: &Option<Cursor>) -> InboxResult<()> {
    if !valid_id(&event.event_id) || event.body.len() > MAX_BODY_BYTES {
        return Err(InboxError::Limit);
    }
    match cursor {
        Some(Cursor::Telegram { next_offset })
            if positive(*next_offset)
                && event.telegram_update_id.is_some_and(|id| id < *next_offset) =>
        {
            Ok(())
        }
        Some(Cursor::WebSocket { cursor })
            if event.telegram_update_id.is_none()
                && cursor.as_ref().is_none_or(|c| c.len() <= 4096) =>
        {
            Ok(())
        }
        _ => Err(InboxError::Integrity),
    }
}
fn validate_ack(record: &AckRecord, cursor: &Option<Cursor>) -> InboxResult<()> {
    if !positive(record.id.run_id)
        || !positive(record.id.seq)
        || record.event_ids.is_empty()
        || record.event_ids.len() > MAX_BATCH_EVENTS
    {
        return Err(InboxError::Integrity);
    }
    let unique: BTreeSet<_> = record.event_ids.iter().collect();
    if unique.len() != record.event_ids.len() {
        return Err(InboxError::Integrity);
    }
    match (&record.target, cursor) {
        (AckTarget::Telegram { offset }, Some(Cursor::Telegram { next_offset }))
            if positive(*offset) && offset <= next_offset =>
        {
            Ok(())
        }
        (
            AckTarget::WebSocket {
                connection_id,
                message_id,
            },
            Some(Cursor::WebSocket { .. }),
        ) if valid_id(connection_id) && valid_id(message_id) => Ok(()),
        _ => Err(InboxError::Integrity),
    }
}

/// Validate a complete SQL object set with bounded row reads, including reverse references.
pub(super) fn validate(db: &Connection, scope: &str, binding: &Binding) -> InboxResult<()> {
    let cursor = cursor(db, scope)?;
    storage::visit(db, scope, |object| {
        let key = object.name.split_once('/').map(|(_, key)| key);
        match object.kind()? {
            0 => {
                let ack: AckRecord = object.decode()?;
                if key != Some(ack.id.key().as_str()) {
                    return Err(InboxError::Integrity);
                }
                validate_ack(&ack, &cursor)?;
                for id in ack.event_ids {
                    let e: Event = storage::get(db, scope, &format!("events/{id}"))?
                        .ok_or(InboxError::Integrity)?;
                    if let AckTarget::Telegram { offset } = ack.target
                        && !e.telegram_update_id.is_some_and(|id| id < offset)
                    {
                        return Err(InboxError::Integrity);
                    }
                }
            }
            1 => {
                let _: Option<Cursor> = object.decode()?;
            }
            2 => {
                let e: Event = object.decode()?;
                if key != Some(e.event_id.as_str()) {
                    return Err(InboxError::Integrity);
                }
                validate_event(&e, &cursor)?;
                if e.kind != EventKind::Ignored {
                    let id = business_id(binding, &e)?;
                    let q: BusinessItem = storage::get(db, scope, &format!("queue/{id}"))?
                        .ok_or(InboxError::Integrity)?;
                    if q.event_id != e.event_id || q.business_id != id || q.kind != e.kind {
                        return Err(InboxError::Integrity);
                    }
                }
                let referred:bool=db.query_row("SELECT EXISTS(SELECT 1 FROM inbox_objects o, json_each(o.data,'$.event_ids') j WHERE o.scope=?1 AND o.name GLOB 'acks/*' AND j.value=?2)",rusqlite::params![scope,e.event_id],|r|r.get(0))?;
                if !referred {
                    return Err(InboxError::Integrity);
                }
            }
            3 => {
                let q: BusinessItem = object.decode()?;
                let e: Event = storage::get(db, scope, &format!("events/{}", q.event_id))?
                    .ok_or(InboxError::Integrity)?;
                if e.kind == EventKind::Ignored
                    || q.kind != e.kind
                    || key != Some(q.business_id.as_str())
                    || q.business_id != business_id(binding, &e)?
                {
                    return Err(InboxError::Integrity);
                }
            }
            _ => return Err(InboxError::Integrity),
        }
        Ok(())
    })?;
    let duplicated:bool=db.query_row("SELECT EXISTS(SELECT 1 FROM inbox_objects WHERE scope=?1 AND name GLOB 'events/*' AND json_extract(data,'$.telegram_update_id') IS NOT NULL GROUP BY json_extract(data,'$.telegram_update_id') HAVING count(*)>1)",[scope],|r|r.get(0))?;
    if duplicated {
        return Err(InboxError::Integrity);
    }
    Ok(())
}

/// Exact immutable records and monotonic business state, not sequence-number comparison.
pub(super) fn covers(
    db: &Connection,
    later: &str,
    earlier: &str,
    business: bool,
) -> InboxResult<()> {
    if !cursor_covers(&cursor(db, later)?, &cursor(db, earlier)?) {
        return Err(InboxError::Conflict);
    }
    storage::visit(db, earlier, |old| {
        let new = storage::object(db, later, &old.name)?.ok_or(InboxError::Integrity)?;
        match old.kind()? {
            1 => (),
            3 => {
                let old: BusinessItem = old.decode()?;
                let new: BusinessItem = new.decode()?;
                if old.business_id != new.business_id
                    || old.event_id != new.event_id
                    || old.kind != new.kind
                    || (business && !state_advances(old.state, new.state))
                {
                    return Err(InboxError::Integrity);
                }
            }
            _ if old != new => return Err(InboxError::Integrity),
            _ => (),
        }
        Ok(())
    })
}

pub(super) fn receive(
    db: &Connection,
    binding: &Binding,
    id: AckId,
    batch: Batch,
) -> InboxResult<()> {
    if batch.events.is_empty() || batch.events.len() > MAX_BATCH_EVENTS {
        return Err(InboxError::Limit);
    }
    let prior = cursor(db, storage::LIVE)?;
    match (&batch.target, &batch.cursor, &prior) {
        (AckTarget::Telegram { offset }, Cursor::Telegram { next_offset }, previous) => {
            let old = match previous {
                None => 0,
                Some(Cursor::Telegram { next_offset }) => *next_offset,
                _ => return Err(InboxError::Conflict),
            };
            let max = batch
                .events
                .iter()
                .filter_map(|e| e.telegram_update_id)
                .max()
                .ok_or(InboxError::Invalid)?;
            if max >= SAFE_INTEGER || *offset != old.max(max + 1) || offset != next_offset {
                return Err(InboxError::Invalid);
            }
        }
        (
            AckTarget::WebSocket { .. },
            Cursor::WebSocket { .. },
            None | Some(Cursor::WebSocket { .. }),
        ) => (),
        _ => return Err(InboxError::Invalid),
    }
    let ack = AckRecord {
        id,
        target: batch.target,
        event_ids: batch.events.iter().map(|e| e.event_id.clone()).collect(),
    };
    let cursor = Some(batch.cursor);
    validate_ack(&ack, &cursor)?;
    for event in batch.events {
        validate_event(&event, &cursor)?;
        let key = format!("events/{}", event.event_id);
        if let Some(old) = storage::get::<Event>(db, storage::LIVE, &key)? {
            if old != event {
                return Err(InboxError::Conflict);
            }
        } else {
            if event.kind != EventKind::Ignored {
                let business_id = business_id(binding, &event)?;
                storage::put(
                    db,
                    storage::LIVE,
                    &format!("queue/{business_id}"),
                    &BusinessItem {
                        business_id,
                        event_id: event.event_id.clone(),
                        kind: event.kind,
                        state: BusinessState::Pending,
                    },
                )?;
            }
            storage::put(db, storage::LIVE, &key, &event)?;
        }
    }
    storage::put(db, storage::LIVE, "cursor", &cursor)?;
    storage::put(db, storage::LIVE, &format!("acks/{}", ack.id.key()), &ack)?;
    validate(db, storage::LIVE, binding)
}

/// Only unresolved local work is backpressure. Completed history remains in SQL and in
/// signed snapshots; it does not consume the active 8 MiB allowance.
pub(super) fn backlog_limit(db: &Connection) -> InboxResult<()> {
    let bytes:i64=db.query_row("SELECT coalesce(sum(length(e.data)),0) FROM inbox_objects e WHERE e.scope='' AND e.name GLOB 'events/*' AND (
        EXISTS(SELECT 1 FROM inbox_objects q WHERE q.scope='' AND q.name GLOB 'queue/*' AND json_extract(q.data,'$.event_id')=json_extract(e.data,'$.event_id') AND json_extract(q.data,'$.state') IN ('pending','unknown'))
        OR EXISTS(SELECT 1 FROM inbox_objects a, json_each(a.data,'$.event_ids') j JOIN inbox_publications p ON p.id=substr(a.name,6) WHERE a.scope='' AND a.name GLOB 'acks/*' AND p.sent=0 AND NOT EXISTS(SELECT 1 FROM inbox_retired_acks r WHERE r.id=p.id) AND j.value=json_extract(e.data,'$.event_id')))",[],|r|r.get(0))?;
    if bytes > MAX_STATE_BYTES as i64 {
        return Err(InboxError::Limit);
    }
    Ok(())
}
