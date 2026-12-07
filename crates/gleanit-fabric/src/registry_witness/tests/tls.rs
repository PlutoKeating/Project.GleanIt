use super::refresh_append::Fixture;
use super::*;
use std::io::{Read, Write};

type TestResult<T = ()> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;
type TlsServer = (
    ControlPlaneConfig,
    Vec<u8>,
    std::thread::JoinHandle<(usize, usize)>,
);

// A self-signed leaf explicitly trusted as an anchor must STILL pass SAN checks.
fn tls_server(san: &str, replies: Vec<Value>) -> TestResult<TlsServer> {
    let key = rcgen::KeyPair::generate()?;
    let leaf = rcgen::CertificateParams::new(vec![san.into()])?.self_signed(&key)?;
    let tls = rustls::ServerConfig::builder_with_provider(Arc::new(
        rustls::crypto::ring::default_provider(),
    ))
    .with_safe_default_protocol_versions()?
    .with_no_client_auth()
    .with_single_cert(
        vec![leaf.der().clone()],
        rustls_pki_types::PrivatePkcs8KeyDer::from(key.serialize_der()).into(),
    )?;
    let net = std::net::TcpListener::bind("127.0.0.1:0")?;
    let config = ControlPlaneConfig::custom(
        &format!("https://{}", net.local_addr()?),
        "https://synthetic-issuer.invalid/",
        "synthetic-client",
        "https://bootstrap.invalid",
        7842,
    )?;
    let worker = std::thread::spawn(move || {
        let mut requests = 0;
        let mut mutations = 0;
        for reply in replies {
            let Ok((socket, _)) = net.accept() else {
                break;
            };
            let _ = socket.set_read_timeout(Some(Duration::from_secs(2)));
            let _ = socket.set_write_timeout(Some(Duration::from_secs(2)));
            let Ok(connection) = rustls::ServerConnection::new(Arc::new(tls.clone())) else {
                break;
            };
            let mut stream = rustls::StreamOwned::new(connection, socket);
            let mut bytes = Vec::new();
            let mut buf = [0u8; 2048];
            while let Ok(n) = stream.read(&mut buf) {
                if n == 0 {
                    break;
                }
                bytes.extend_from_slice(&buf[..n]);
                if bytes.windows(4).any(|w| w == b"\r\n\r\n") {
                    requests += 1;
                    mutations += usize::from(bytes.starts_with(b"POST "));
                    let body = reply.to_string();
                    let _ = write!(
                        stream,
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = stream.flush();
                    break;
                }
            }
        }
        (requests, mutations)
    });
    Ok((config, leaf.der().to_vec(), worker))
}

#[tokio::test]
async fn explicit_leaf_anchor_never_bypasses_san_or_reaches_mutation() -> TestResult {
    for san in ["127.0.0.1", "wrong-host.invalid"] {
        let f = Fixture::new().await?;
        let bytes = serde_json::to_vec(&f.addition()?)?;
        let page = f.page(&f.entries)?;
        let verified = Arc::new(f.prefix(&f.entries)?);
        let mut full = f.entries.clone();
        full.push(f.addition()?);
        let cp = f.prefix(&full)?.checkpoint;
        let receipt = json!({"height":cp.height,"tip":cp.tip,"freshness":"global_latest_unknown"});
        let valid = san == "127.0.0.1";
        let (config, ca, worker) = tls_server(
            san,
            if valid {
                vec![page, receipt]
            } else {
                vec![receipt]
            },
        )?;
        let client = RegistryWitness::with_ca(
            &config,
            f.client.sub,
            f.client.agent,
            f.client.device,
            f.client.local_root,
            1,
            "synthetic-token".into(),
            f.client.pins,
            Some(&ca),
        )?;
        if valid {
            client.refresh_roster().await?;
            client.append_exact(&bytes).await?;
        } else {
            // Give the negative POST a real locally verified precondition so the
            // failure comes from TLS hostname validation, not a missing snapshot.
            client.pins.advance(
                &client.sub,
                client.agent,
                &client.local_root,
                &Checkpoint::default(),
                &verified.checkpoint,
            )?;
            *client.snapshot.write().map_err(|_| "poisoned")? = Some((
                Instant::now() + Duration::from_secs(20),
                RegistrySnapshot {
                    entries: f.entries.into(),
                    verified: Arc::clone(&verified),
                    witness_epoch: 0,
                    membership: LocalMembership::Active,
                },
            ));
            *client.peers.0.write().map_err(|_| "poisoned")? =
                Some((Instant::now() + Duration::from_secs(20), verified));
            assert!(client.append_exact(&bytes).await.is_err());
            assert!(client.verified_peers().current().is_none());
        }
        assert_eq!(
            worker.join().map_err(|_| "TLS server panicked")?,
            if valid { (2, 1) } else { (0, 0) }
        );
    }
    Ok(())
}
