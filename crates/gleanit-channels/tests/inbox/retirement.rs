use super::*;

fn websocket(id: u64, connection: &str, kind: EventKind, size: usize) -> Batch {
    let mut e = event(id);
    e.telegram_update_id = None;
    e.kind = kind;
    e.body = vec![b'x'; size];
    Batch {
        events: vec![e],
        cursor: Cursor::WebSocket { cursor: None },
        target: AckTarget::WebSocket {
            connection_id: connection.into(),
            message_id: format!("wire-{id}"),
        },
    }
}

fn closed(connection: &str) -> ClosedWebSocket {
    ClosedWebSocket {
        binding: binding(),
        run_id: 1,
        connection_id: connection.into(),
    }
}

#[test]
fn seven_closed_ws_targets_do_not_block_eighth_event_after_restart() -> TestResult {
    let f = Fixture::new()?;
    let mut a = f.open("a.sqlite", 1)?;
    a.start_run(run(1), None)?;
    let mut retired = Vec::new();
    for id in 1..=7 {
        let old = a.receive(
            &run(1),
            websocket(id, &format!("old-{id}"), EventKind::Ignored, MAX_BODY_BYTES),
        )?;
        a.authorize(&receipt(&old))?;
        // The old physical connection closes before its ACK can be sent.
        let replay = a.receive(
            &run(1),
            websocket(id, &format!("new-{id}"), EventKind::Ignored, MAX_BODY_BYTES),
        )?;
        a.authorize(&receipt(&replay))?;
        a.mark_ack_sent(&replay.id)?;
        let original = a.export_checkpoint(&old.publication.checkpoint_ref())?;
        let fact = closed(&format!("old-{id}"));
        a.retire_closed_websocket_ack(&old.id, &fact)?;
        a.retire_closed_websocket_ack(&old.id, &fact)?; // Exact replay is idempotent.
        assert_eq!(
            a.ack_state(&old.id)?,
            AckState::Retired {
                closed: fact.clone()
            }
        );
        assert_eq!(a.prepared_ack(&old.id)?, old);
        assert_eq!(
            a.export_checkpoint(&old.publication.checkpoint_ref())?,
            original
        );
        assert_eq!(a.ack_state(&replay.id)?, AckState::Sent);
        retired.push((old, fact));
    }
    assert!(a.jobs(128)?.is_empty());
    assert!(a.pending_acks(128)?.is_empty());
    a.close()?;
    let mut a = f.open("a.sqlite", 1)?;
    let sql = rusqlite::Connection::open(f.path("a.sqlite"))?;
    for (old, fact) in retired {
        assert_eq!(a.ack_state(&old.id)?, AckState::Retired { closed: fact });
        assert_eq!(a.prepared_ack(&old.id)?, old);
        assert_eq!(a.authorized_ack(&old.id).err(), Some(InboxError::Retired));
        assert_eq!(a.mark_ack_sent(&old.id), Err(InboxError::Retired));
        assert_eq!(
            sql.query_row(
                "SELECT sent FROM inbox_publications WHERE id=?1",
                [format!("{}:{}", old.id.run_id, old.id.seq)],
                |r| r.get::<_, i64>(0)
            )?,
            0
        );
    }
    a.receive(
        &run(1),
        websocket(8, "new-8", EventKind::Ignored, MAX_BODY_BYTES),
    )?;
    Ok(())
}

#[test]
fn without_closed_connection_fact_real_ws_backlog_stays_limited() -> TestResult {
    let f = Fixture::new()?;
    let mut a = f.open("a.sqlite", 1)?;
    a.start_run(run(1), None)?;
    for id in 1..=7 {
        let old = a.receive(
            &run(1),
            websocket(id, &format!("old-{id}"), EventKind::Ignored, MAX_BODY_BYTES),
        )?;
        a.authorize(&receipt(&old))?;
        let replay = a.receive(
            &run(1),
            websocket(id, &format!("new-{id}"), EventKind::Ignored, MAX_BODY_BYTES),
        )?;
        a.authorize(&receipt(&replay))?;
        a.mark_ack_sent(&replay.id)?;
        assert_eq!(a.ack_state(&old.id)?, AckState::Pending);
    }
    a.close()?;
    let mut a = f.open("a.sqlite", 1)?;
    assert_eq!(a.pending_acks(128)?.len(), 7);
    assert_eq!(
        a.receive(
            &run(1),
            websocket(8, "new-8", EventKind::Ignored, MAX_BODY_BYTES)
        )
        .err(),
        Some(InboxError::Limit)
    );
    Ok(())
}

#[test]
fn retirement_checks_source_run_and_original_ws_target_and_refuses_telegram() -> TestResult {
    let f = Fixture::new()?;
    let mut a = f.open("a.sqlite", 1)?;
    a.start_run(run(1), None)?;
    let ack = a.receive(&run(1), websocket(1, "original", EventKind::Ignored, 1))?;
    a.authorize(&receipt(&ack))?;
    for field in 0..6 {
        let mut fact = closed("original");
        match field {
            0 => fact.binding.source_id = "ee".repeat(32),
            1 => fact.binding.authority = "ee".repeat(32),
            2 => fact.binding.owner = "ee".repeat(32),
            3 => fact.binding.agent_id = "3b3b3b3b-3b3b-3b3b-3b3b-3b3b3b3b3b3b".into(),
            4 => fact.run_id = 2,
            _ => fact.connection_id = "different".into(),
        }
        assert!(a.retire_closed_websocket_ack(&ack.id, &fact).is_err());
        assert_eq!(a.ack_state(&ack.id)?, AckState::Pending);
        assert_eq!(a.authorized_ack(&ack.id)?.target, ack.target);
    }
    a.mark_ack_sent(&ack.id)?;
    assert!(
        a.retire_closed_websocket_ack(&ack.id, &closed("original"))
            .is_err()
    );
    assert_eq!(a.ack_state(&ack.id)?, AckState::Sent);
    let mut tg = f.open("tg.sqlite", 1)?;
    tg.start_run(run(1), None)?;
    let tg_ack = tg.receive(&run(1), batch(10))?;
    tg.authorize(&receipt(&tg_ack))?;
    assert!(
        tg.retire_closed_websocket_ack(&tg_ack.id, &closed("tcp-closed"))
            .is_err()
    );
    assert_eq!(
        tg.authorized_ack(&tg_ack.id)?.target,
        AckTarget::Telegram { offset: 11 }
    );
    Ok(())
}

#[test]
fn retirement_does_not_complete_unknown_jobs_or_discard_floor_or_revive_on_late_receipt()
-> TestResult {
    let f = Fixture::new()?;
    let mut a = f.open("a.sqlite", 1)?;
    a.start_run(run(1), None)?;
    let old = a.receive(&run(1), websocket(1, "original", EventKind::Message, 16))?;
    let floor = old.publication.checkpoint_ref();
    let bytes = a.export_checkpoint(&floor)?;
    let job = a.jobs(1)?.remove(0);
    a.set_business_state(
        &job.business_id,
        BusinessState::Pending,
        BusinessState::Unknown,
    )?;
    a.retire_closed_websocket_ack(&old.id, &closed("original"))?;
    assert_eq!(a.jobs(1)?[0].state, BusinessState::Unknown);
    assert_eq!(a.export_checkpoint(&floor)?, bytes);
    a.start_run(run(2), Some(floor.clone()))?;
    let replay = a.receive(&run(2), websocket(1, "replacement", EventKind::Message, 16))?;
    assert_eq!(replay.publication.inherits, Some(floor));
    a.authorize(&receipt(&old))?;
    assert_eq!(a.authorized_ack(&old.id).err(), Some(InboxError::Retired));
    assert_eq!(a.jobs(128)?.len(), 1);
    assert_eq!(a.jobs(1)?[0].state, BusinessState::Unknown);
    assert_eq!(a.pending_acks(128)?, vec![replay]);
    Ok(())
}

#[test]
fn retired_ws_publication_releases_count_even_when_receipt_was_lost() -> TestResult {
    let f = Fixture::new()?;
    let mut a = f.open("a.sqlite", 1)?;
    a.start_run(run(1), None)?;
    let old = a.receive(&run(1), websocket(1, "closed", EventKind::Ignored, 1))?;
    for _ in 1..MAX_CHECKPOINTS {
        a.prepare_checkpoint(&run(1))?;
    }
    assert_eq!(a.prepare_checkpoint(&run(1)).err(), Some(InboxError::Limit));
    a.retire_closed_websocket_ack(&old.id, &closed("closed"))?;
    a.close()?;
    let mut a = f.open("a.sqlite", 1)?;
    a.prepare_checkpoint(&run(1))?;
    assert_eq!(a.prepared_ack(&old.id)?, old);
    assert!(a.pending_acks(128)?.is_empty());
    assert_eq!(a.authorized_ack(&old.id).err(), Some(InboxError::Retired));
    Ok(())
}
