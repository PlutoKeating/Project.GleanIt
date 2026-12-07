//! Explicit operator probe: two disposable relay-only endpoints exchange only
//! an empty candidate list. No GLEANIT_HOME, account, user payload or device files.
use iroh::{Endpoint, EndpointAddr, RelayMode, RelayUrl, endpoint::presets};
use iroh_relay::{RelayConfig, RelayMap};
use std::{error::Error, time::Duration};

type ProbeResult<T> = Result<T, Box<dyn Error + Send + Sync>>;
const CANDIDATES: &[u8] = b"/gleanit/fabric/candidates/1";

async fn endpoint(url: RelayUrl) -> ProbeResult<Endpoint> {
    Ok(Endpoint::builder(presets::Minimal)
        .clear_ip_transports()
        .relay_mode(RelayMode::Custom(RelayMap::from(RelayConfig::new(
            url, None,
        ))))
        .alpns(vec![CANDIDATES.to_vec()])
        .bind()
        .await?)
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> ProbeResult<()> {
    let url: RelayUrl = std::env::args()
        .nth(1)
        .ok_or("usage: check_bootstrap https://bootstrap-host")?
        .parse()?;
    let a = endpoint(url.clone()).await?;
    let b = endpoint(url.clone()).await?;
    let result = tokio::time::timeout(Duration::from_secs(25), async {
        eprintln!("bootstrap probe: waiting for first relay connection");
        a.online().await;
        eprintln!("bootstrap probe: waiting for second relay connection");
        b.online().await;
        eprintln!("bootstrap probe: opening candidate-only connection");
        let accept = b.clone();
        let response = tokio::spawn(async move {
            let connection = accept
                .accept()
                .await
                .ok_or("bootstrap accept closed")?
                .await?;
            let mut stream = connection.open_uni().await?;
            stream.write_all(&[0, 0, 0, 2, b'[', b']']).await?;
            stream.finish()?;
            stream.stopped().await?;
            Ok::<_, Box<dyn Error + Send + Sync>>(connection)
        });
        let address = EndpointAddr::new(b.id()).with_relay_url(url);
        let connection = a.connect(address.clone(), CANDIDATES).await?;
        eprintln!("bootstrap probe: reading bounded candidate frame");
        let mut stream = connection.accept_uni().await?;
        if stream.read_to_end(64).await? != [0, 0, 0, 2, b'[', b']'] {
            return Err("unexpected candidate frame".into());
        }
        let peer_connection = response.await??;
        eprintln!("bootstrap probe: checking data ALPN rejection");
        let reject_endpoint = b.clone();
        let reject = tokio::spawn(async move {
            if let Some(incoming) = reject_endpoint.accept().await {
                let _ = incoming.await;
            }
        });
        let unsupported = a.connect(address, gleanit_fabric::FABRIC_ALPN).await;
        reject.abort();
        if unsupported.is_ok() {
            return Err("bootstrap accepted data ALPN".into());
        }
        connection.close(0u32.into(), b"probe complete");
        peer_connection.close(0u32.into(), b"probe complete");
        println!("bootstrap authenticated; candidate frame verified; data ALPN rejected");
        Ok(())
    })
    .await;
    a.close().await;
    b.close().await;
    result?
}
