use super::*;

fn receipt_for(publication: Publication) -> Receipt {
    let b = binding();
    Receipt {
        authority: b.authority,
        owner: b.owner,
        agent_id: b.agent_id,
        source_id: b.source_id,
        publication,
        accepted_at: 1234,
    }
}

#[test]
fn completed_ignored_history_is_not_source_lifetime_and_survives_restart() -> TestResult {
    let f = Fixture::new()?;
    let mut inbox = f.open("a.sqlite", 1)?;
    inbox.start_run(run(1), None)?;
    for id in 0..8 {
        let mut batch = batch(id);
        batch.events[0].kind = EventKind::Ignored;
        batch.events[0].body = vec![b'x'; if id == 7 { 261_911 } else { 262_144 }];
        let ack = inbox.receive(&run(1), batch)?;
        inbox.authorize(&receipt(&ack))?;
        inbox.mark_ack_sent(&ack.id)?;
        assert!(inbox.jobs(128)?.is_empty());
        assert!(inbox.pending_acks(128)?.is_empty());
    }
    inbox.close()?;
    let mut inbox = f.open("a.sqlite", 1)?;
    let mut next = batch(8);
    next.events[0].body = vec![1];
    inbox.receive(&run(1), next)?;
    assert_eq!(inbox.status()?.event_count, 9);
    Ok(())
}

#[test]
fn confirmed_checkpoint_count_is_not_source_lifetime() -> TestResult {
    let f = Fixture::new()?;
    let mut inbox = f.open("a.sqlite", 1)?;
    inbox.start_run(run(1), None)?;
    for _ in 0..4096 {
        let publication = inbox.prepare_checkpoint(&run(1))?;
        inbox.authorize(&receipt_for(publication))?;
    }
    inbox.close()?;
    let mut inbox = f.open("a.sqlite", 1)?;
    let mut next = batch(1);
    next.events[0].body = vec![1];
    inbox.receive(&run(1), next)?;
    Ok(())
}

#[test]
fn alternating_holders_pass_run_32_then_receive_one_byte() -> TestResult {
    let f = Fixture::new()?;
    let mut a = f.open("a.sqlite", 1)?;
    let mut b = f.open("b.sqlite", 2)?;
    let mut floor = None;
    for id in 1..=36 {
        let (holder, peer) = if id % 2 == 1 {
            (&mut a, &mut b)
        } else {
            (&mut b, &mut a)
        };
        holder.start_run(run(id), floor.clone())?;
        let publication = holder.prepare_checkpoint(&run(id))?;
        holder.authorize(&receipt_for(publication.clone()))?;
        let next = publication.checkpoint_ref();
        peer.install_checkpoint(&holder.export_checkpoint(&next)?, &next, &trusted(&[1, 2])?)?;
        floor = Some(next);
    }
    a.close()?;
    b.close()?;
    let mut a = f.open("a.sqlite", 1)?;
    a.start_run(run(37), floor)?;
    let mut next = batch(1);
    next.events[0].body = vec![1];
    a.receive(&run(37), next)?;
    Ok(())
}

fn large(id: u64, kind: EventKind) -> Batch {
    let mut b = batch(id);
    b.events[0].kind = kind;
    b.events[0].body = vec![b'x'; MAX_BODY_BYTES];
    b
}

#[test]
fn unknown_and_unacked_backlogs_still_backpressure_then_resume_without_loss() -> TestResult {
    for kind in [EventKind::Message, EventKind::Ignored] {
        let f = Fixture::new()?;
        let mut a = f.open("a.sqlite", 1)?;
        a.start_run(run(1), None)?;
        let mut first = None;
        for id in 1..=7 {
            let ack = a.receive(&run(1), large(id, kind))?;
            if id == 1 {
                first = Some(ack.clone());
            }
            if kind == EventKind::Message {
                a.authorize(&receipt(&ack))?;
                a.mark_ack_sent(&ack.id)?;
                let job = a
                    .jobs(128)?
                    .into_iter()
                    .find(|j| j.event_id == format!("update-{id}"))
                    .ok_or("job")?;
                a.set_business_state(
                    &job.business_id,
                    BusinessState::Pending,
                    BusinessState::Unknown,
                )?;
            }
        }
        let before = a.status()?;
        assert_eq!(
            a.receive(&run(1), large(8, kind)).err(),
            Some(InboxError::Limit)
        );
        assert_eq!(a.status()?, before);
        a.close()?;
        let mut a = f.open("a.sqlite", 1)?;
        assert_eq!(
            a.receive(&run(1), large(8, kind)).err(),
            Some(InboxError::Limit)
        );
        if kind == EventKind::Message {
            let job = a.jobs(128)?.remove(0);
            a.set_business_state(
                &job.business_id,
                BusinessState::Unknown,
                BusinessState::Complete,
            )?;
        } else {
            let first = first.ok_or("first")?;
            a.authorize(&receipt(&first))?;
            a.mark_ack_sent(&first.id)?;
        }
        a.receive(&run(1), large(8, kind))?;
        assert_eq!(a.status()?.event_count, 8);
        assert_eq!(a.event("update-1")?.body.len(), MAX_BODY_BYTES);
    }
    Ok(())
}

#[test]
fn unresolved_publications_are_bounded_but_exact_receipt_releases_backpressure() -> TestResult {
    let f = Fixture::new()?;
    let mut a = f.open("a.sqlite", 1)?;
    a.start_run(run(1), None)?;
    let first = a.prepare_checkpoint(&run(1))?;
    for _ in 1..MAX_CHECKPOINTS {
        a.prepare_checkpoint(&run(1))?;
    }
    assert_eq!(a.prepare_checkpoint(&run(1)).err(), Some(InboxError::Limit));
    a.close()?;
    let mut a = f.open("a.sqlite", 1)?;
    assert_eq!(a.publication(&first.checkpoint_ref())?, first);
    a.authorize(&receipt_for(first.clone()))?;
    a.prepare_checkpoint(&run(1))?;
    assert_eq!(a.publication(&first.checkpoint_ref())?, first);
    Ok(())
}

fn transfer(
    a: &Inbox,
    b: &mut Inbox,
    reference: &CheckpointRef,
    expected: &CheckpointRef,
    signers: &TrustedSigners,
) -> TestResult {
    b.begin_checkpoint_install(&a.export_checkpoint_manifest(reference)?, expected, signers)?;
    let mut after = None;
    loop {
        let page = a.export_checkpoint_page(reference, after.as_deref(), 3)?;
        assert!(page.bytes.len() <= MAX_PAGE_BYTES);
        b.install_checkpoint_page(&page.bytes)?;
        after = page.last_key;
        if page.done {
            break;
        }
    }
    b.finish_checkpoint_install()?;
    Ok(())
}

#[test]
fn trusted_current_anchor_does_not_grant_its_unverified_parent() -> TestResult {
    let f = Fixture::new()?;
    let mut a = f.open("a.sqlite", 1)?;
    a.start_run(run(1), None)?;
    let parent = a.receive(&run(1), batch(1))?.publication.checkpoint_ref();
    let mut b = f.open("b.sqlite", 2)?;
    transfer(&a, &mut b, &parent, &parent, &trusted(&[1])?)?;
    b.start_run(run(2), Some(parent.clone()))?;
    let child = b.prepare_checkpoint(&run(2))?.checkpoint_ref();
    let mut c = f.open("c.sqlite", 3)?;
    assert!(
        c.begin_checkpoint_install(
            &b.export_checkpoint_manifest(&child)?,
            &parent,
            &trusted(&[2])?
        )
        .is_err()
    );
    transfer(&b, &mut c, &child, &child, &trusted(&[2])?)?;
    assert!(c.start_run(run(3), Some(parent.clone())).is_err());
    assert!(c.export_checkpoint(&parent).is_err());
    c.start_run(run(3), Some(child.clone()))?;
    c.receive(&run(3), batch(2))?;
    // The small bundle also must not promote a prefix outside the caller's anchor.
    let mut d = f.open("d.sqlite", 4)?;
    d.install_checkpoint(&b.export_checkpoint(&child)?, &child, &trusted(&[1, 2])?)?;
    assert!(d.start_run(run(3), Some(parent)).is_err());
    Ok(())
}

#[test]
fn large_history_streams_bounded_pages_and_missing_page_never_partially_installs() -> TestResult {
    let f = Fixture::new()?;
    let mut a = f.open("a.sqlite", 1)?;
    a.start_run(run(1), None)?;
    let mut parent = None;
    for id in 1..=17 {
        let ack = a.receive(&run(1), large(id, EventKind::Ignored))?;
        a.authorize(&receipt(&ack))?;
        a.mark_ack_sent(&ack.id)?;
        parent = Some(ack.publication.checkpoint_ref());
    }
    let parent = parent.ok_or("parent")?;
    a.start_run(run(2), Some(parent.clone()))?;
    let child = a.prepare_checkpoint(&run(2))?.checkpoint_ref();
    // A complete two-snapshot bundle exceeds one transport operation; SQL still progresses.
    assert_eq!(a.export_checkpoint(&child).err(), Some(InboxError::Limit));
    let mut b = f.open("b.sqlite", 2)?;
    transfer(&a, &mut b, &parent, &parent, &trusted(&[1])?)?;
    let before = b.status()?;
    b.begin_checkpoint_install(
        &a.export_checkpoint_manifest(&child)?,
        &parent,
        &trusted(&[1])?,
    )?;
    let first = a.export_checkpoint_page(&child, None, 1)?;
    let mut after = first.last_key; // Deliberately omit the first required object.
    loop {
        let page = a.export_checkpoint_page(&child, after.as_deref(), 3)?;
        b.install_checkpoint_page(&page.bytes)?;
        after = page.last_key;
        if page.done {
            break;
        }
    }
    assert!(b.finish_checkpoint_install().is_err());
    assert_eq!(b.status()?, before);
    assert!(b.export_checkpoint_manifest(&child).is_err());
    assert_eq!(
        b.install_checkpoint_page(&vec![0; MAX_PAGE_BYTES + 1]),
        Err(InboxError::Limit)
    );
    b.close()?;
    let mut b = f.open("b.sqlite", 2)?;
    transfer(&a, &mut b, &child, &parent, &trusted(&[1])?)?;
    assert_eq!(b.status()?.event_count, 17);
    b.start_run(run(3), Some(child))?;
    let mut next = batch(18);
    next.events[0].body = vec![1];
    b.receive(&run(3), next)?;
    Ok(())
}
