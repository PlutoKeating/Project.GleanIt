//! Composition tests; only synthetic homes and local protocol peers.
use gleanit_daemon::ingress_runtime::{SourceConfig, SourceIdentity};
#[path = "ingress_runtime/support.rs"]
mod support;
use gleanit_channels::inbox::{AckState, BusinessState};
use gleanit_daemon::ingress_runtime::{AckOutcome, Error, IngressRouter};
use std::{sync::Arc, time::Duration};
use support::*;
use tokio::sync::watch;

#[test]
fn stable_source_configuration_contains_identity_but_never_credentials()
-> Result<(), Box<dyn std::error::Error>> {
    let config = SourceConfig {
        source_id: "ab".repeat(32),
        identity: SourceIdentity::Telegram { bot_id: 42 },
    };
    let bytes = serde_json::to_vec(&config)?;
    let restored: SourceConfig = serde_json::from_slice(&bytes)?;
    assert_eq!(config, restored);
    assert!(!String::from_utf8(bytes)?.contains("secret"));
    Ok(())
}

#[tokio::test]
async fn real_receipt_lost_reply_renewal_ws_retirement_and_replica_takeover() -> TestResult {
    let f = Fixture::new()?;
    let peers = Peers::new(&f, 3).await?;
    let config = Peers::source(SourceIdentity::DingTalk {
        client_id: "client-test".into(),
    });
    let a = peers.runtime(&f, 0, config.clone()).await?;
    let b = peers.runtime(&f, 1, config.clone()).await?;
    let c = peers.runtime(&f, 2, config).await?;
    let na = peers.node(0).await?;
    let nb = peers.node(1).await?;
    let nc = peers.node(2).await?;
    for (node, runtime) in [(&na, &a), (&nb, &b), (&nc, &c)] {
        let mut router = IngressRouter::new(peers.scope.clone());
        router.add(runtime.clone())?;
        Arc::new(router).install(node)?;
    }
    let mut cfg = settings(&f, 0);
    cfg["duplicate"] = true.into();
    cfg["dropIngress"] = true.into();
    f.settings(cfg)?;
    let lease = peers.lease(0, &a, 3000).await?;
    let (tx, rx) = watch::channel(Some(lease));
    let transport = f.transport()?;
    let (ran, controlled) = tokio::join!(
        a.serve(
            &peers.accounts[0],
            &peers.client,
            rx,
            credentials(),
            transport
        ),
        async {
            let observed = f.wait(|v| v["acks"].as_u64().unwrap_or(0) >= 2).await?;
            assert_eq!(observed["posts"].as_array().ok_or("posts")?.len(), 2);
            assert_eq!(
                observed["reads"].as_array().ok_or("reads")?.len(),
                1,
                "unknown POST uses exact GET, not a new POST"
            );
            let original: serde_json::Value =
                serde_json::from_str(observed["posts"][0].as_str().ok_or("publication")?)?;
            assert!(
                observed["reads"][0]
                    .as_str()
                    .ok_or("exact GET")?
                    .ends_with(&format!(
                        "?run_id={}&seq={}",
                        original["run_id"], original["seq"]
                    ))
            );
            assert_eq!(observed["failures"], serde_json::json!([]));
            let jobs = a.jobs(None, 128)?;
            assert_eq!(
                jobs.len(),
                1,
                "new transport ACK does not create another business item"
            );
            a.begin_business(&jobs[0].business_id)?;
            assert!(a.begin_business(&jobs[0].business_id).is_err());
            assert_eq!(a.jobs(None, 128)?[0].state, BusinessState::Unknown);
            let before = a.status()?.run.ok_or("run")?;
            let renewal = peers.lease(0, &a, 3000).await?;
            tx.send(Some(renewal))?;
            let mut cfg = settings(&f, 0);
            cfg["holdIngress"] = true.into();
            cfg["sendPending"] = true.into();
            f.settings(cfg)?;
            f.wait(|v| v["held"] == true).await?;
            let after = a.status()?.run.ok_or("run")?;
            assert_eq!(before.run_id, after.run_id);
            assert!(after.witness_epoch > before.witness_epoch);
            assert!(matches!(
                a.progress()?.last_ack,
                Some(AckOutcome::Unknown(_))
            ));
            tx.send(None)?;
            TestResult::Ok(())
        }
    );
    controlled?;
    assert_eq!(ran, Err(Error::WaitingLease));
    let observed = f.wait(|v| v["closes"] == 1).await?;
    assert_eq!(observed["connections"], 1);
    let id = match a.progress()?.last_ack {
        Some(AckOutcome::Retired(id)) => id,
        _ => return Err("missing retired operation".into()),
    };
    assert!(matches!(a.ack_state(&id)?, AckState::Retired { .. }));
    let sql = rusqlite::Connection::open_with_flags(
        f.home.join("inbox-0.sqlite"),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )?;
    assert_eq!(
        sql.query_row(
            "SELECT sent FROM inbox_publications WHERE json_extract(data,'$.id.seq')=?1",
            [i64::try_from(id.seq)?],
            |r| r.get::<_, i64>(0)
        )?,
        0
    );
    drop(sql);
    // Actual lease expiry then real competing device acquisition, no trusted DTO fabricated.
    tokio::time::sleep(Duration::from_millis(3050)).await;
    let lease_b = peers.lease(1, &b, 10_000).await?;
    let (tx_b, rx_b) = watch::channel(Some(lease_b));
    assert_eq!(
        b.serve(
            &peers.accounts[1],
            &peers.client,
            rx_b.clone(),
            None,
            f.transport()?
        )
        .await,
        Err(Error::WaitingCredentials)
    );
    assert_eq!(
        b.serve(
            &peers.accounts[1],
            &peers.client,
            rx_b.clone(),
            credentials(),
            f.transport()?
        )
        .await,
        Err(Error::WaitingMaterial)
    );
    assert_eq!(
        f.observed()?["connections"],
        1,
        "no source I/O before installing floor"
    );
    let snapshot = peers.witnesses[2].refresh_roster().await?;
    c.recover_floor(
        &peers.accounts[2].access().await?,
        &peers.client,
        &snapshot,
        &nc,
        na.endpoint_addr()?,
    )
    .await?;
    na.shutdown().await; // original signer now offline; authenticated replica serves original bytes
    let snapshot = peers.witnesses[1].refresh_roster().await?;
    b.recover_floor(
        &peers.accounts[1].access().await?,
        &peers.client,
        &snapshot,
        &nb,
        nc.endpoint_addr()?,
    )
    .await?;
    assert_eq!(b.jobs(None, 128)?.len(), 1);
    assert_eq!(b.jobs(None, 128)?[0].state, BusinessState::Unknown);
    assert_eq!(
        b.jobs(None, 128)?[0].business_id,
        a.jobs(None, 128)?[0].business_id
    );
    f.settings(settings(&f, 1))?;
    let transport = f.transport()?;
    let (ran, controlled) = tokio::join!(
        b.serve(
            &peers.accounts[1],
            &peers.client,
            rx_b,
            credentials(),
            transport
        ),
        async {
            let observed = f.wait(|v| v["acks"] == 3).await?;
            assert_eq!(observed["connections"], 2);
            assert_eq!(observed["failures"], serde_json::json!([]));
            assert_eq!(b.jobs(None, 128)?.len(), 1);
            assert_eq!(b.jobs(None, 128)?[0].state, BusinessState::Unknown);
            let first: serde_json::Value = serde_json::from_str(
                observed["posts"]
                    .as_array()
                    .ok_or("posts")?
                    .last()
                    .and_then(|v| v.as_str())
                    .ok_or("publication")?,
            )?;
            assert!(first["inherits"].is_object());
            tx_b.send(Some(peers.lease(1, &b, 10_000).await?))?;
            let mut cfg = settings(&f, 1);
            cfg["sendPending"] = true.into();
            f.settings(cfg)?;
            let observed = f.wait(|v| v["acks"] == 4).await?;
            let renewed: serde_json::Value = serde_json::from_str(
                observed["posts"]
                    .as_array()
                    .ok_or("posts")?
                    .last()
                    .and_then(|v| v.as_str())
                    .ok_or("publication")?,
            )?;
            assert_eq!(renewed["run_id"], first["run_id"]);
            assert_eq!(
                renewed["inherits"], first["inherits"],
                "renewal retains installed floor"
            );
            assert!(renewed["witness_epoch"].as_u64() > first["witness_epoch"].as_u64());
            assert_eq!(b.jobs(None, 128)?.len(), 1);
            tx_b.send(None)?;
            TestResult::Ok(())
        }
    );
    controlled?;
    assert_eq!(ran, Err(Error::WaitingLease));
    nb.shutdown().await;
    nc.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn unaccepted_publication_restart_reads_exact_original_without_republishing_or_dispatching()
-> TestResult {
    let f = Fixture::new()?;
    let peers = Peers::new(&f, 1).await?;
    let config = Peers::source(SourceIdentity::Telegram { bot_id: 42 });
    let a = peers.runtime(&f, 0, config.clone()).await?;
    let mut cfg = settings(&f, 0);
    cfg["dropBeforeIngress"] = true.into();
    f.settings(cfg)?;
    let lease = peers.lease(0, &a, 8000).await?;
    let (_tx, rx) = watch::channel(Some(lease));
    assert_eq!(
        a.serve(
            &peers.accounts[0],
            &peers.client,
            rx.clone(),
            credentials(),
            f.transport()?
        )
        .await,
        Err(Error::Metadata(
            gleanit_fabric::metadata::MetadataError::NotFound
        ))
    );
    let pending = a.pending_acks(None, 128)?;
    assert_eq!(pending.len(), 1);
    let original = serde_json::to_vec(&pending[0].publication)?;
    let id = pending[0].id.clone();
    let job = a.jobs(None, 128)?.remove(0);
    a.begin_business(&job.business_id)?;
    assert!(matches!(
        a.progress()?.last_ack,
        Some(AckOutcome::Unknown(_))
    ));
    drop(a); // release the one SQLite writer, then reopen the same protected binding
    let mut other_root = peers.scope.clone();
    other_root.root_verifying_key = [99; 32];
    assert!(
        gleanit_daemon::ingress_runtime::IngressRuntime::open(
            &f.home.join("inbox-0.sqlite"),
            &peers.accounts[0].access().await?,
            other_root,
            peers.devices[0].clone(),
            config.clone(),
        )
        .is_err(),
        "same account/device must not relabel an Inbox under another root"
    );
    f.settings(settings(&f, 0))?;
    let a = peers.runtime(&f, 0, config).await?;
    assert_eq!(
        serde_json::to_vec(&a.pending_acks(None, 128)?[0].publication)?,
        original
    );
    assert_eq!(a.jobs(None, 128)?[0].business_id, job.business_id);
    assert_eq!(a.jobs(None, 128)?[0].state, BusinessState::Unknown);
    assert!(a.begin_business(&job.business_id).is_err());
    assert_eq!(
        a.serve(
            &peers.accounts[0],
            &peers.client,
            rx,
            credentials(),
            f.transport()?
        )
        .await,
        Err(Error::Metadata(
            gleanit_fabric::metadata::MetadataError::NotFound
        ))
    );
    assert_eq!(a.ack_state(&id)?, AckState::Pending);
    let observed = f.observed()?;
    assert_eq!(observed["posts"].as_array().ok_or("posts")?.len(), 1);
    assert_eq!(observed["reads"].as_array().ok_or("reads")?.len(), 2);
    assert_eq!(observed["reads"][0], observed["reads"][1]);
    assert_eq!(observed["positiveOffsets"], serde_json::json!([]));
    Ok(())
}

#[tokio::test]
async fn telegram_positive_poll_requires_persisted_real_receipt() -> TestResult {
    let f = Fixture::new()?;
    let peers = Peers::new(&f, 1).await?;
    let a = peers
        .runtime(
            &f,
            0,
            Peers::source(SourceIdentity::Telegram { bot_id: 42 }),
        )
        .await?;
    f.settings(settings(&f, 0))?;
    let (tx, rx) = watch::channel(Some(peers.lease(0, &a, 5000).await?));
    let (ran, controlled) = tokio::join!(
        a.serve(
            &peers.accounts[0],
            &peers.client,
            rx,
            credentials(),
            f.transport()?
        ),
        async {
            let observed = f
                .wait(|v| !v["positiveOffsets"].as_array().is_none_or(|a| a.is_empty()))
                .await?;
            assert_eq!(observed["positiveOffsets"][0], 11);
            assert_eq!(observed["failures"], serde_json::json!([]));
            assert_eq!(a.status()?.event_count, 1);
            tx.send(None)?;
            TestResult::Ok(())
        }
    );
    controlled?;
    assert_eq!(ran, Err(Error::WaitingLease));
    Ok(())
}

#[tokio::test]
async fn feishu_official_protocol_frame_is_acked_only_after_real_receipt_and_closes_on_expiry()
-> TestResult {
    let f = Fixture::new()?;
    let peers = Peers::new(&f, 1).await?;
    let a = peers
        .runtime(
            &f,
            0,
            Peers::source(SourceIdentity::Feishu {
                app_id: "app-test".into(),
            }),
        )
        .await?;
    f.settings(settings(&f, 0))?;
    let (_tx, rx) = watch::channel(Some(peers.lease(0, &a, 1200).await?));
    assert_eq!(
        a.serve(
            &peers.accounts[0],
            &peers.client,
            rx,
            credentials(),
            f.transport()?
        )
        .await,
        Err(Error::WaitingLease)
    );
    let observed = f.wait(|v| v["closes"] == 1).await?;
    assert_eq!(observed["acks"], 1);
    assert_eq!(observed["connections"], 1);
    assert_eq!(observed["failures"], serde_json::json!([]));
    assert!(matches!(a.progress()?.last_ack, Some(AckOutcome::Sent(_))));
    Ok(())
}
