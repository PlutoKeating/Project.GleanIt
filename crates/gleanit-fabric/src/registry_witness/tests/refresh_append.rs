use super::*;

pub(super) struct Fixture {
    pub client: RegistryWitness,
    pub root: AccountRootKey,
    pub key: EpochKey,
    pub peer: DeviceIdentity,
    pub entries: Vec<RosterEntry>,
    pub net: TcpListener,
}
impl Fixture {
    pub async fn new() -> Result<Self> {
        let agent = AgentId::new_v4();
        let device = DeviceIdentity::generate(DeviceId::new_v4())?;
        let peer = DeviceIdentity::generate(DeviceId::new_v4())?;
        let root = AccountRootKey::generate()?;
        let key = EpochKey::generate()?;
        let vk = root.verifying_key_bytes()?;
        let sub = [77; 32];
        let change = root.sign_membership_change(
            agent,
            Epoch::new(1),
            MemberOperation::AddDevice,
            &device.public_record(),
        )?;
        let entries = vec![RosterEntry::sign(
            &root,
            &device,
            &key,
            &sub,
            &Checkpoint::default(),
            change,
        )?];
        let mut client = RegistryWitness::new(
            &ControlPlaneConfig::official(),
            sub,
            agent,
            device,
            vk,
            1,
            "synthetic-first".into(),
            Arc::new(Pins(vk, Mutex::new(Checkpoint::default()))),
        )?;
        let net = TcpListener::bind("127.0.0.1:0")
            .await
            .map_err(|_| unavailable())?;
        client.base = format!("http://{}", net.local_addr().map_err(|_| unavailable())?);
        Ok(Self {
            client,
            root,
            key,
            peer,
            entries,
            net,
        })
    }

    pub fn metadata(&self) -> AccountMetadata {
        AccountMetadata {
            authority: self.client.config.authority_binding_digest(),
            issuer: self.client.config.issuer().into(),
            client_id: self.client.config.client_id().into(),
            subject_hash: self.client.sub,
            expires_at: Some(SystemTime::now() + Duration::from_secs(300)),
            granted_scopes: vec![
                "gleanit.devices.read".into(),
                "gleanit.devices.write".into(),
            ],
        }
    }

    pub fn prefix(&self, entries: &[RosterEntry]) -> Result<VerifiedRosterPrefix> {
        verify_prefix(
            &self.client.sub,
            self.client.agent,
            &self.client.local_root,
            &Checkpoint::default(),
            entries,
        )
    }

    pub fn addition(&self) -> Result<RosterEntry> {
        let change = self.root.sign_membership_change(
            self.client.agent,
            Epoch::new(1),
            MemberOperation::AddDevice,
            &self.peer.public_record(),
        )?;
        RosterEntry::sign(
            &self.root,
            &self.client.device,
            &self.key,
            &self.client.sub,
            &self.prefix(&self.entries)?.checkpoint,
            change,
        )
    }

    pub fn page(&self, entries: &[RosterEntry]) -> Result<Value> {
        let cp = self.prefix(entries)?.checkpoint;
        Ok(
            json!({"height":cp.height,"tip":cp.tip,"entries":entries,"witness_epoch":7,"freshness":"global_latest_unknown"}),
        )
    }

    pub async fn serve_refresh(&self, entries: &[RosterEntry]) -> Result<()> {
        let (socket, line, _) = receive(&self.net).await?;
        assert!(line.starts_with("GET /roster?after=0 "));
        send(socket, self.page(entries)?).await
    }

    pub async fn refresh(&self, entries: &[RosterEntry]) -> Result<RegistrySnapshot> {
        let (_, snapshot) =
            tokio::try_join!(self.serve_refresh(entries), self.client.refresh_roster())?;
        Ok(snapshot)
    }
}

#[tokio::test]
async fn refresh_without_lease_and_joiner_read_then_revocation_and_rollback() -> Result<()> {
    let mut f = Fixture::new().await?;
    let snapshot = f.refresh(&f.entries).await?;
    assert_eq!(snapshot.membership, LocalMembership::Active);
    assert_eq!(&*snapshot.entries, f.entries);
    assert_eq!(snapshot.witness_epoch, 7);
    assert!(f.client.verified_peers().current().is_some());
    assert!(f.client.verified_peers().permits(
        1,
        f.client.device.device_id(),
        f.client.device.ed25519_public_key(),
        blake3::hash(f.client.device.xwing_public_key()).as_bytes()
    ));

    // A lease CAS loss is not a loss of roster-authorized connectivity.
    let request = async {
        assert!(
            f.client
                .claim(f.client.agent, f.client.device.device_id(), Some(6), 20000)
                .await
                .is_err()
        );
        assert!(f.client.verified_peers().current().is_some());
        Ok::<_, GleanItError>(())
    };
    tokio::try_join!(f.serve_refresh(&f.entries), request)?;

    // Before Add, the invited device can replay but receives no ordinary permit.
    let mut joiner = RegistryWitness::new(
        &f.client.config,
        f.client.sub,
        f.client.agent,
        DeviceIdentity::generate(DeviceId::new_v4())?,
        f.client.local_root,
        1,
        "joiner".into(),
        Arc::new(Pins(f.client.local_root, Mutex::new(Checkpoint::default()))),
    )?;
    joiner.base = f.client.base.clone();
    let (_, joined) = tokio::try_join!(f.serve_refresh(&f.entries), joiner.refresh_roster())?;
    assert_eq!(joined.membership, LocalMembership::NotMember);
    assert_eq!(&*joined.entries, f.entries);
    assert!(joiner.verified_peers().current().is_none());

    f.entries.push(f.addition()?);
    let change = f.root.sign_membership_change(
        f.client.agent,
        Epoch::new(2),
        MemberOperation::RevokeDevice,
        &f.client.device.public_record(),
    )?;
    f.entries.push(RosterEntry::sign(
        &f.root,
        &f.peer,
        &EpochKey::generate()?,
        &f.client.sub,
        &f.prefix(&f.entries)?.checkpoint,
        change,
    )?);
    let removed = f.refresh(&f.entries).await?;
    assert_eq!(removed.membership, LocalMembership::Revoked);
    assert_eq!(
        f.client.pins.load(&f.client.sub, f.client.agent)?.1,
        removed.verified.checkpoint
    );
    assert!(f.client.verified_peers().current().is_none());
    assert!(f.refresh(&f.entries[..2]).await.is_err());
    assert_eq!(
        f.client.pins.load(&f.client.sub, f.client.agent)?.1,
        removed.verified.checkpoint
    );
    Ok(())
}

#[tokio::test]
async fn token_rotation_changes_real_headers_and_rejects_binding_changes_without_io() -> Result<()>
{
    let f = Fixture::new().await?;
    for expected in ["synthetic-first", "synthetic-second"] {
        if expected == "synthetic-second" {
            f.client.update_access(&f.metadata(), expected)?;
        }
        let server = async {
            let (socket, headers, _) = receive(&f.net).await?;
            assert!(
                headers
                    .to_ascii_lowercase()
                    .contains(&format!("authorization: bearer {expected}\r\n"))
            );
            send(socket, f.page(&f.entries)?).await
        };
        tokio::try_join!(server, f.client.refresh_roster())?;
    }
    for field in 0..8 {
        let mut m = f.metadata();
        let mut token = "bad-replacement";
        match field {
            0 => m.authority = [8; 32],
            1 => m.subject_hash = [8; 32],
            2 => m.issuer.push_str("wrong"),
            3 => m.client_id.push_str("wrong"),
            4 => {
                m.granted_scopes.remove(0);
            }
            5 => m.expires_at = Some(UNIX_EPOCH),
            6 => token = "",
            _ => token = "invalid\nheader",
        };
        assert!(f.client.update_access(&m, token).is_err());
    }
    assert!(
        tokio::time::timeout(Duration::from_millis(50), f.net.accept())
            .await
            .is_err()
    );
    Ok(())
}

#[tokio::test]
async fn expiry_fork_and_key_mismatch_never_publish() -> Result<()> {
    let mut f = Fixture::new().await?;
    f.refresh(&f.entries).await?;
    if let Some((until, _)) = f
        .client
        .peers
        .0
        .write()
        .map_err(|_| unavailable())?
        .as_mut()
    {
        *until = Instant::now();
    }
    assert!(f.client.verified_peers().current().is_none());
    assert!(!f.client.verified_peers().permits(
        1,
        f.client.device.device_id(),
        f.client.device.ed25519_public_key(),
        blake3::hash(f.client.device.xwing_public_key()).as_bytes()
    ));
    let mut fork = f.entries.clone();
    fork[0] = RosterEntry::sign(
        &f.root,
        &f.client.device,
        &EpochKey::generate()?,
        &f.client.sub,
        &Checkpoint::default(),
        fork[0].change.clone(),
    )?;
    assert!(f.refresh(&fork).await.is_err());
    assert!(f.client.verified_peers().current().is_none());
    f.client.device = DeviceIdentity::generate(f.client.device.device_id())?;
    assert!(f.refresh(&f.entries).await.is_err());
    assert!(f.client.verified_peers().current().is_none());
    Ok(())
}

#[tokio::test]
async fn append_validates_raw_v2_and_sends_exact_bytes_without_installing() -> Result<()> {
    let f = Fixture::new().await?;
    let snapshot = f.refresh(&f.entries).await?;
    let entry = f.addition()?;
    let bytes = format!(
        " \n{}\n",
        serde_json::to_string_pretty(&entry).map_err(|_| unavailable())?
    )
    .into_bytes();
    assert!(bytes.len() <= 4096);
    let mut full = f.entries.clone();
    full.push(entry.clone());
    let cp = f.prefix(&full)?.checkpoint;
    let server = async {
        let (socket, line, body) = receive(&f.net).await?;
        assert!(line.starts_with("POST /roster "));
        assert_eq!(body, bytes);
        send(
            socket,
            json!({"height":cp.height,"tip":cp.tip,"freshness":"global_latest_unknown"}),
        )
        .await
    };
    let (_, receipt) = tokio::try_join!(server, f.client.append_exact(&bytes))?;
    assert_eq!(receipt.height, cp.height);
    assert_eq!(
        f.client.pins.load(&f.client.sub, f.client.agent)?.1,
        snapshot.verified.checkpoint
    );
    assert_eq!(
        f.client
            .verified_peers()
            .current()
            .ok_or_else(unavailable)?
            .checkpoint,
        snapshot.verified.checkpoint
    );
    Ok(())
}

#[tokio::test]
async fn invalid_appends_are_rejected_before_post() -> Result<()> {
    let f = Fixture::new().await?;
    let entry = f.addition()?;
    let raw = serde_json::to_string(&entry).map_err(|_| unavailable())?;
    let mut wrong_writer = entry.clone();
    wrong_writer.writer_device_id = f.peer.device_id();
    let mut tamper = entry.clone();
    tamper.writer_signature = "00".repeat(64);
    let mut parent = entry.clone();
    parent.parent = "00".repeat(32);
    let mut unknown = json!(entry);
    unknown["change"]["private_seed"] = json!("synthetic");
    let mut upper = json!(entry);
    upper["writer_device_id"] = json!(entry.writer_device_id.to_string().to_uppercase());
    let cases = vec![
        serde_json::to_vec(&wrong_writer).map_err(|_| unavailable())?,
        serde_json::to_vec(&tamper).map_err(|_| unavailable())?,
        serde_json::to_vec(&parent).map_err(|_| unavailable())?,
        serde_json::to_vec(&unknown).map_err(|_| unavailable())?,
        serde_json::to_vec(&upper).map_err(|_| unavailable())?,
        raw.replacen("\"height\":", "\"height\":2,\"height\":", 1)
            .into_bytes(),
        raw.replacen("\"epoch\":", "\"epoch\":1,\"\\u0065poch\":", 1)
            .into_bytes(),
        vec![b' '; 4097],
    ];
    for bytes in cases {
        f.refresh(&f.entries).await?;
        assert!(f.client.append_exact(&bytes).await.is_err());
        assert!(f.client.verified_peers().current().is_none());
        assert!(
            tokio::time::timeout(Duration::from_millis(20), f.net.accept())
                .await
                .is_err()
        );
    }
    Ok(())
}

#[tokio::test]
async fn append_receipts_status_and_unknown_outcome_never_retry() -> Result<()> {
    let f = Fixture::new().await?;
    let bytes = serde_json::to_vec(&f.addition()?).map_err(|_| unavailable())?;
    for status in [200, 401, 403, 409, 0] {
        f.refresh(&f.entries).await?;
        let server = async {
            let (mut socket, _, body) = receive(&f.net).await?;
            assert_eq!(body, bytes);
            if status != 0 {
                let body = if status == 200 {
                    json!({"height":99,"tip":"00".repeat(32),"freshness":"global_latest_unknown"})
                        .to_string()
                } else {
                    "upstream-secret".into()
                };
                socket.write_all(format!("HTTP/1.1 {status} Test\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).as_bytes()).await.map_err(|_| unavailable())?;
            }
            Ok::<_, GleanItError>(())
        };
        let client = async {
            let error = f
                .client
                .append_exact(&bytes)
                .await
                .err()
                .ok_or_else(unavailable)?;
            assert_eq!(
                matches!(error, GleanItError::CredentialRejected { .. }),
                status == 401
            );
            assert!(!error.to_string().contains("upstream-secret"));
            assert_eq!(f.client.verified_peers().current().is_some(), status == 409);
            Ok::<_, GleanItError>(())
        };
        tokio::try_join!(server, client)?;
        assert!(
            tokio::time::timeout(Duration::from_millis(50), f.net.accept())
                .await
                .is_err()
        );
    }
    Ok(())
}

#[tokio::test]
async fn caller_can_retry_identical_append_after_unknown_outcome() -> Result<()> {
    let f = Fixture::new().await?;
    f.refresh(&f.entries).await?;
    let addition = f.addition()?;
    let bytes = serde_json::to_vec(&addition).map_err(|_| unavailable())?;
    let mut full = f.entries.clone();
    full.push(addition);
    let cp = f.prefix(&full)?.checkpoint;
    let server = async {
        let (socket, _, first) = receive(&f.net).await?;
        assert_eq!(first, bytes);
        drop(socket);
        let (socket, _, second) = receive(&f.net).await?;
        assert_eq!(second, first);
        send(
            socket,
            json!({"height":cp.height,"tip":cp.tip,"freshness":"global_latest_unknown"}),
        )
        .await
    };
    let client = async {
        assert!(f.client.append_exact(&bytes).await.is_err());
        assert!(f.client.verified_peers().current().is_none());
        assert_eq!(f.client.append_exact(&bytes).await?.height, cp.height);
        // A receipt cannot resurrect peer authority withdrawn on a transport error.
        assert!(f.client.verified_peers().current().is_none());
        Ok::<_, GleanItError>(())
    };
    tokio::try_join!(server, client)?;
    Ok(())
}

#[tokio::test]
async fn lease_http_conflict_preserves_active_view_and_roster_errors_withdraw_it() -> Result<()> {
    let f = Fixture::new().await?;
    let server = async {
        f.serve_refresh(&f.entries).await?;
        let (mut socket, line, _) = receive(&f.net).await?;
        assert!(line.starts_with("POST /lease "));
        socket
            .write_all(b"HTTP/1.1 409 Conflict\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
            .await
            .map_err(|_| unavailable())?;
        Ok::<_, GleanItError>(())
    };
    let client = async {
        assert!(
            f.client
                .claim(f.client.agent, f.client.device.device_id(), Some(7), 20000)
                .await
                .is_err()
        );
        assert!(f.client.verified_peers().current().is_some());
        Ok::<_, GleanItError>(())
    };
    tokio::try_join!(server, client)?;
    for status in [401, 403, 500] {
        f.refresh(&f.entries).await?;
        let server = async {
            let (mut socket, _, _) = receive(&f.net).await?;
            socket
                .write_all(
                    format!(
                        "HTTP/1.1 {status} Test\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    )
                    .as_bytes(),
                )
                .await
                .map_err(|_| unavailable())?;
            Ok::<_, GleanItError>(())
        };
        let client = async {
            let error = f
                .client
                .refresh_roster()
                .await
                .err()
                .ok_or_else(unavailable)?;
            assert_eq!(
                matches!(error, GleanItError::CredentialRejected { .. }),
                status == 401
            );
            assert!(f.client.verified_peers().current().is_none());
            Ok::<_, GleanItError>(())
        };
        tokio::try_join!(server, client)?;
    }
    Ok(())
}

#[tokio::test]
async fn complete_pagination_and_stream_limits_fail_closed() -> Result<()> {
    let mut f = Fixture::new().await?;
    f.entries.push(f.addition()?);
    let page = f.page(&f.entries)?;
    let server = async {
        for index in 0..2 {
            let (socket, line, _) = receive(&f.net).await?;
            assert!(line.starts_with(&format!("GET /roster?after={index} ")));
            let mut split = page.clone();
            split["entries"] = json!([f.entries[index]]);
            send(socket, split).await?;
        }
        Ok::<_, GleanItError>(())
    };
    let (_, snapshot) = tokio::try_join!(server, f.client.refresh_roster())?;
    assert_eq!(&*snapshot.entries, f.entries);
    assert_eq!(snapshot.verified.active.len(), 2);

    // No Content-Length to trust: enforce the cap while reading streamed chunks.
    let server = async {
        let (mut socket, _, _) = receive(&f.net).await?;
        let body = " ".repeat(256 * 1024 + 1);
        socket.write_all(format!("HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n{:x}\r\n{body}\r\n0\r\n\r\n", body.len()).as_bytes()).await.map_err(|_| unavailable())?;
        Ok::<_, GleanItError>(())
    };
    let client = async {
        assert!(f.client.refresh_roster().await.is_err());
        assert!(f.client.verified_peers().current().is_none());
        Ok::<_, GleanItError>(())
    };
    tokio::try_join!(server, client)?;
    assert_eq!(
        f.client.pins.load(&f.client.sub, f.client.agent)?.1,
        snapshot.verified.checkpoint
    );
    Ok(())
}

#[tokio::test]
async fn expired_rotated_access_fails_before_network_and_withdraws_view() -> Result<()> {
    let f = Fixture::new().await?;
    f.client.update_access(&f.metadata(), "fresh-token")?;
    f.refresh(&f.entries).await?;
    f.client
        .token
        .write()
        .map_err(|_| unavailable())?
        .expires_at = Some(UNIX_EPOCH);
    assert!(matches!(
        f.client.refresh_roster().await,
        Err(GleanItError::CredentialRejected { .. })
    ));
    assert!(f.client.verified_peers().current().is_none());
    assert!(
        tokio::time::timeout(Duration::from_millis(50), f.net.accept())
            .await
            .is_err()
    );
    Ok(())
}
