#[path = "ingress_peer/fixture.rs"]
mod fixture;
use fixture::*;
use gleanit_fabric::ingress_peer::*;
use std::{
    sync::{Arc, atomic::Ordering},
    time::Duration,
};

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn original_replica_bytes_exact_retries_and_pagination() -> TestResult {
    let f = Fixture::new().await?;
    assert_ne!(f.a.device_id(), f.author.device_id());
    let mut channel = f.nb.open_ingress(f.na.endpoint_addr()?).await?;
    let manifest = f.request(IngressPart::Manifest);
    assert_eq!(
        channel.request(manifest.clone()).await?.bytes,
        f.handler.original_manifest
    );
    assert_eq!(
        channel.request(manifest).await?.bytes,
        f.handler.original_manifest
    );
    let first = f.request(IngressPart::Page {
        after: None,
        limit: 1,
    });
    let page = channel.request(first.clone()).await?;
    assert_eq!(page.bytes, vec![7; 19]);
    assert!(!page.done);
    assert_eq!(channel.request(first).await?.bytes, page.bytes);
    let page = channel
        .request(f.request(IngressPart::Page {
            after: page.last_key,
            limit: 1,
        }))
        .await?;
    assert_eq!(page.bytes, b"original-second-page");
    assert!(page.done);
    assert_eq!(
        f.handler.calls.load(Ordering::SeqCst),
        5,
        "retries reread, never stale cache"
    );
    assert!(f.handler.checks.load(Ordering::SeqCst) > 5);
    drop(channel);
    f.close().await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn scope_source_ref_cursor_and_missing_fail_closed() -> TestResult {
    let f = Fixture::new().await?;
    for field in 0..7 {
        let mut req = f.request(IngressPart::Manifest);
        match field {
            0 => req.scope.authority[0] ^= 1,
            1 => req.scope.owner[0] ^= 1,
            2 => req.scope.agent_id = gleanit_types::AgentId::new_v4(),
            3 => req.scope.root_verifying_key[0] ^= 1,
            4 => req.source_id = "ee".repeat(32),
            5 => req.checkpoint.seq += 1,
            _ => req.checkpoint.commitment = "ff".repeat(32),
        }
        // Raw authorized peer exercises SERVER scope checks, not client validation.
        let raw = raw(&f.b).await?;
        let conn = dial(&raw, f.na.endpoint_addr()?).await?;
        let (mut send, mut recv) = conn.open_bi().await?;
        frame(&mut send, &serde_json::to_vec(&req)?).await?;
        let response =
            tokio::time::timeout(Duration::from_secs(2), recv.read_to_end(MAX_REQUEST_BYTES))
                .await?;
        if let Ok(bytes) = response {
            assert_eq!(&bytes[4..], b"{\"missing\":true}");
        }
        raw.close().await;
    }
    assert_eq!(f.handler.calls.load(Ordering::SeqCst), 0);
    let mut channel = f.nb.open_ingress(f.na.endpoint_addr()?).await?;
    channel.request(f.request(IngressPart::Manifest)).await?;
    assert!(
        channel
            .request(f.request(IngressPart::Page {
                after: Some("forged".into()),
                limit: 1
            }))
            .await
            .is_err()
    );
    f.handler.missing.store(true, Ordering::SeqCst);
    let mut channel = f.nb.open_ingress(f.na.endpoint_addr()?).await?;
    assert!(matches!(
        channel.request(f.request(IngressPart::Manifest)).await,
        Err(IngressError::SnapshotUnavailable)
    ));
    drop(channel);
    f.close().await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn handler_replacement_removal_and_account_repin_reject_old_channels() -> TestResult {
    let f = Fixture::new().await?;
    let mut channel = f.nb.open_ingress(f.na.endpoint_addr()?).await?;
    let req = f.request(IngressPart::Manifest);
    channel.request(req.clone()).await?;
    f.na.remove_ingress_handler()?;
    assert!(channel.request(req.clone()).await.is_err());
    let mut changed = f.scope.clone();
    changed.owner[0] ^= 1;
    assert!(
        f.na.install_ingress_handler(changed, f.handler.clone())
            .is_err()
    );
    f.na.install_ingress_handler(f.scope.clone(), f.handler.clone())?;
    let mut channel = f.nb.open_ingress(f.na.endpoint_addr()?).await?;
    channel.request(req.clone()).await?;
    f.na.install_ingress_handler(
        f.scope.clone(),
        Arc::new(Material::new(f.scope.clone(), f.author.device_id())),
    )?;
    assert!(channel.request(req).await.is_err());
    for mismatch in 0..2 {
        let mut wrong = f.scope.clone();
        if mismatch == 0 {
            wrong.agent_id = gleanit_types::AgentId::new_v4();
        } else {
            wrong.root_verifying_key[0] ^= 1;
        }
        assert!(
            f.na.install_ingress_handler(wrong, f.handler.clone())
                .is_err()
        );
    }
    drop(channel);
    f.close().await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn registry_revocation_overrides_permits_and_existing_exchange() -> TestResult {
    let mut f = Fixture::new().await?;
    f.na.install_peer_key_handler(
        gleanit_fabric::peer_keys::KeyScope {
            authority: f.scope.authority,
            subject: f.scope.owner,
            agent_id: f.scope.agent_id,
            checkpoint: gleanit_crypto::roster::Checkpoint::default(),
        },
        Arc::new(NoKeys),
    )?;
    f.na.install_pairing_permit(gleanit_fabric::peer_keys::PairingPermit::new(
        "12".repeat(32),
        f.scope.agent_id,
        f.b.public_record(),
        std::time::Instant::now() + Duration::from_secs(60),
    )?)?;
    let mut channel = f.nb.open_ingress(f.na.endpoint_addr()?).await?;
    channel.request(f.request(IngressPart::Manifest)).await?;
    f.revoke_b().await?;
    assert!(
        channel
            .request(f.request(IngressPart::Page {
                after: None,
                limit: 1
            }))
            .await
            .is_err()
    );
    // Remote refusal is only definitive at first application request.
    if let Ok(mut channel) = f.nb.open_ingress(f.na.endpoint_addr()?).await {
        assert!(
            channel
                .request(f.request(IngressPart::Manifest))
                .await
                .is_err()
        );
    }
    drop(channel);
    f.close().await
}
struct NoKeys;
impl gleanit_fabric::peer_keys::PeerKeyHandler for NoKeys {
    fn page(
        &self,
        _: &gleanit_fabric::peer_keys::PeerKeyContext,
        _: &gleanit_fabric::peer_keys::KeyRequest,
    ) -> gleanit_types::Result<gleanit_fabric::peer_keys::KeyPage> {
        Err(gleanit_fabric::peer_keys::snapshot_expired())
    }
    fn revalidate_cached_page(
        &self,
        _: &gleanit_fabric::peer_keys::PeerKeyContext,
        _: &gleanit_fabric::peer_keys::KeyRequest,
        _: &gleanit_fabric::peer_keys::KeyPage,
    ) -> gleanit_types::Result<()> {
        Err(gleanit_fabric::peer_keys::snapshot_expired())
    }
    fn pair_ack(
        &self,
        _: &gleanit_fabric::peer_keys::PeerKeyContext,
        _: &gleanit_fabric::peer_keys::PairAck,
    ) -> gleanit_types::Result<()> {
        Err(gleanit_fabric::peer_keys::snapshot_expired())
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stranger_no_registry_and_addressless_are_denied() -> TestResult {
    let f = Fixture::new().await?;
    let stranger = gleanit_crypto::DeviceIdentity::generate(gleanit_types::DeviceId::new_v4())?;
    let raw = raw(&stranger).await?;
    // Authorization is checked per dial: a stranger normally gets no answer. If a
    // session is ever handed out, a well-formed request on it must stay unserved.
    if let Ok(conn) = dial(&raw, f.na.endpoint_addr()?).await {
        let (mut send, mut recv) = conn.open_bi().await?;
        frame(
            &mut send,
            &serde_json::to_vec(&f.request(IngressPart::Manifest))?,
        )
        .await?;
        let served =
            tokio::time::timeout(Duration::from_secs(2), recv.read_to_end(MAX_REQUEST_BYTES)).await;
        assert!(!matches!(served, Ok(Ok(bytes)) if !bytes.is_empty()));
    }
    assert_eq!(f.handler.calls.load(Ordering::SeqCst), 0);
    let node = gleanit_fabric::FabricNode::bind(config(&f.b, &f.ring), None).await?;
    assert!(
        node.install_ingress_handler(f.scope.clone(), f.handler.clone())
            .is_err()
    );
    node.install_peer_key_handler(
        gleanit_fabric::peer_keys::KeyScope {
            authority: f.scope.authority,
            subject: f.scope.owner,
            agent_id: f.scope.agent_id,
            checkpoint: gleanit_crypto::roster::Checkpoint::default(),
        },
        Arc::new(NoKeys),
    )?;
    node.install_pairing_permit(gleanit_fabric::peer_keys::PairingPermit::new(
        "34".repeat(32),
        f.scope.agent_id,
        f.a.public_record(),
        std::time::Instant::now() + Duration::from_secs(60),
    )?)?;
    assert!(node.open_ingress(f.na.endpoint_addr()?).await.is_err());
    // An address that names the device but carries no direct address is refused.
    let addressless = gleanit_fabric::EndpointAddr::new(f.na.endpoint_id()?);
    assert!(matches!(
        f.nb.open_ingress(addressless).await,
        Err(IngressError::Unauthorized)
    ));
    raw.close().await;
    node.shutdown().await;
    f.close().await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn oversized_and_partial_requests_and_idle_connection_are_bounded() -> TestResult {
    let f = Fixture::new().await?;
    let raw = raw(&f.b).await?;
    // The last entry is the idle case: the serving side only learns of a session
    // from its first stream, so idle means a stream that never carries a byte.
    for prefix in [
        vec![255; 4],
        vec![0, 0],
        (MAX_REQUEST_BYTES as u32).to_be_bytes().to_vec(),
        Vec::new(),
    ] {
        let conn = dial(&raw, f.na.endpoint_addr()?).await?;
        let (mut send, _recv) = conn.open_bi().await?;
        send.write_all(&prefix).await?;
        tokio::time::timeout(Duration::from_secs(7), conn.closed()).await?;
    }
    assert_eq!(f.handler.calls.load(Ordering::SeqCst), 0);
    raw.close().await;
    f.close().await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn max_page_oversize_changed_retry_and_mid_chunk_removal() -> TestResult {
    let f = Fixture::new().await?;
    f.handler.large.store(true, Ordering::SeqCst);
    let mut channel = f.nb.open_ingress(f.na.endpoint_addr()?).await?;
    channel.request(f.request(IngressPart::Manifest)).await?;
    let page = f.request(IngressPart::Page {
        after: None,
        limit: MAX_PAGE_ITEMS,
    });
    assert_eq!(
        channel.request(page.clone()).await?.bytes,
        vec![7; MAX_PAGE_BYTES]
    );
    assert!(f.handler.checks.load(Ordering::SeqCst) > MAX_PAGE_BYTES / (16 * 1024));
    f.handler.changed.store(true, Ordering::SeqCst);
    assert!(channel.request(page.clone()).await.is_err());
    f.handler.oversize.store(true, Ordering::SeqCst);
    let mut channel = f.nb.open_ingress(f.na.endpoint_addr()?).await?;
    channel.request(f.request(IngressPart::Manifest)).await?;
    assert!(channel.request(page.clone()).await.is_err());
    f.handler.oversize.store(false, Ordering::SeqCst);
    let mut channel = f.nb.open_ingress(f.na.endpoint_addr()?).await?;
    channel.request(f.request(IngressPart::Manifest)).await?;
    let node = f.na.clone();
    let checks = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    *f.handler.on_check.lock().map_err(|_| "hook")? = Some(Box::new(move || {
        if checks.fetch_add(1, Ordering::SeqCst) == 12 {
            let _ = node.remove_ingress_handler();
        }
    }));
    assert!(channel.request(page).await.is_err());
    drop(channel);
    f.close().await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn client_hung_peer_timeout_and_cancellation_close_even_retained_channel() -> TestResult {
    let f = Fixture::new().await?;
    // The endpoint presents a real authorized identity but deliberately never replies.
    let raw = raw(&f.a).await?;
    let addr = raw.addr();
    for cancel in [true, false] {
        let accept = async {
            let conn = raw.accept().await.ok_or("incoming")?;
            let (_send, _recv) = conn.accept_bi().await?;
            tokio::time::timeout(Duration::from_secs(7), conn.closed()).await?;
            TestResult::Ok(())
        };
        let client = async {
            let mut channel = f.nb.open_ingress(addr.clone()).await?;
            let req = f.request(IngressPart::Manifest);
            if cancel {
                assert!(
                    tokio::time::timeout(Duration::from_millis(100), channel.request(req.clone()))
                        .await
                        .is_err()
                );
            } else {
                assert!(matches!(
                    channel.request(req.clone()).await,
                    Err(IngressError::Timeout)
                ));
            }
            assert!(channel.request(req).await.is_err());
            TestResult::Ok(())
        };
        let (server, client) = tokio::join!(accept, client);
        server?;
        client?;
    }
    raw.close().await;
    f.close().await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn expired_registry_never_falls_back_to_installed_handler() -> TestResult {
    let f = Fixture::new().await?;
    // Actual Registry freshness is 20 seconds; do not forge a public proof or clock.
    tokio::time::sleep(Duration::from_secs(21)).await;
    assert!(f.nb.open_ingress(f.na.endpoint_addr()?).await.is_err());
    f.wb.refresh_roster().await?;
    // Only the dialer is fresh again. The serving node checks its own expired
    // Registry on every dial, so it either never answers or never serves.
    if let Ok(mut channel) = f.nb.open_ingress(f.na.endpoint_addr()?).await {
        assert!(
            channel
                .request(f.request(IngressPart::Manifest))
                .await
                .is_err()
        );
    }
    assert_eq!(f.handler.calls.load(Ordering::SeqCst), 0);
    f.close().await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn raw_peer_cannot_skip_pages_or_rebind_a_cursor_to_another_ref() -> TestResult {
    let f = Fixture::new().await?;
    let raw = raw(&f.b).await?;
    for change_ref in [false, true] {
        let conn = dial(&raw, f.na.endpoint_addr()?).await?;
        let (mut send, mut recv) = conn.open_bi().await?;
        frame(
            &mut send,
            &serde_json::to_vec(&f.request(IngressPart::Manifest))?,
        )
        .await?;
        assert!(!recv.read_to_end(32768).await?.is_empty());
        let mut req = f.request(IngressPart::Page {
            after: Some("events/forged".into()),
            limit: 1,
        });
        if change_ref {
            req.checkpoint.seq += 1;
        }
        let (mut send, mut recv) = conn.open_bi().await?;
        frame(&mut send, &serde_json::to_vec(&req)?).await?;
        assert!(
            tokio::time::timeout(Duration::from_secs(2), recv.read_to_end(32768))
                .await?
                .is_err()
        );
    }
    assert_eq!(
        f.handler.calls.load(Ordering::SeqCst),
        2,
        "only manifests reach the handler"
    );
    raw.close().await;
    f.close().await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn registry_revocation_during_backpressured_page_stops_payload() -> TestResult {
    let mut f = Fixture::new().await?;
    f.handler.large.store(true, Ordering::SeqCst);
    let raw = raw(&f.b).await?;
    let conn = dial(&raw, f.na.endpoint_addr()?).await?;
    let (mut send, mut recv) = conn.open_bi().await?;
    frame(
        &mut send,
        &serde_json::to_vec(&f.request(IngressPart::Manifest))?,
    )
    .await?;
    recv.read_to_end(32768).await?;
    let notification = Arc::new(tokio::sync::Notify::new());
    let notified = notification.clone();
    let checks = std::sync::atomic::AtomicUsize::new(0);
    *f.handler.on_check.lock().map_err(|_| "hook")? = Some(Box::new(move || {
        if checks.fetch_add(1, Ordering::SeqCst) == 12 {
            notified.notify_one();
        }
    }));
    let (mut send, mut recv) = conn.open_bi().await?;
    frame(
        &mut send,
        &serde_json::to_vec(&f.request(IngressPart::Page {
            after: None,
            limit: MAX_PAGE_ITEMS,
        }))?,
    )
    .await?;
    // Do not consume the page; transport flow control holds the writer in I/O.
    tokio::time::timeout(Duration::from_secs(2), notification.notified()).await?;
    f.revoke_b().await?;
    tokio::time::timeout(Duration::from_secs(2), conn.closed()).await?;
    assert!(
        recv.read_to_end(MAX_PAGE_BYTES + MAX_REQUEST_BYTES)
            .await
            .is_err()
    );
    raw.close().await;
    f.close().await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn client_rejects_oversized_response_prefix_without_reading_a_body() -> TestResult {
    let f = Fixture::new().await?;
    let raw = raw(&f.a).await?;
    let server = async {
        let conn = raw.accept().await.ok_or("incoming")?;
        let (mut send, mut recv) = conn.accept_bi().await?;
        recv.read_to_end(MAX_REQUEST_BYTES + 4).await?;
        let header = b"{\"missing\":false,\"last_key\":null,\"done\":true}";
        send.write_all(&(header.len() as u32).to_be_bytes()).await?;
        send.write_all(header).await?;
        send.write_all(&u32::MAX.to_be_bytes()).await?;
        tokio::time::timeout(Duration::from_secs(2), conn.closed()).await?;
        TestResult::Ok(())
    };
    let client = async {
        let mut channel = f.nb.open_ingress(raw.addr()).await?;
        assert!(matches!(
            channel.request(f.request(IngressPart::Manifest)).await,
            Err(IngressError::Limit)
        ));
        TestResult::Ok(())
    };
    let (server, client) = tokio::join!(server, client);
    server?;
    client?;
    raw.close().await;
    f.close().await
}
