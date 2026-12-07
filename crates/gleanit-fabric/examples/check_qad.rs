//! Operator probe for the public UDP QAD reflector.
//!
//! Binds a relay-disabled iroh endpoint, inserts a QAD relay (`/iroh-qad/0`)
//! exactly like the data plane does, and waits for the observed public IPv4.
//! Holds no account, device identity, GLEANIT_HOME or user payload.
use iroh::{Endpoint, RelayMode, RelayUrl, Watcher, endpoint::presets};
use iroh_relay::{RelayConfig, RelayQuicConfig};
use std::{error::Error, str::FromStr, time::Duration};

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn Error>> {
    let url = std::env::args()
        .nth(1)
        .ok_or("usage: check_qad https://qad-host [port]")?;
    let port: u16 = match std::env::args().nth(2) {
        Some(p) => p.parse()?,
        None => 7842,
    };
    let relay_url = RelayUrl::from_str(&url)?;
    let endpoint = Endpoint::builder(presets::Minimal)
        .relay_mode(RelayMode::Disabled)
        .net_report_config(iroh::NetReportConfig::minimal())
        .bind()
        .await?;
    endpoint
        .insert_relay(
            relay_url.clone(),
            std::sync::Arc::new(RelayConfig::new(
                relay_url,
                Some(RelayQuicConfig::new(port)),
            )),
        )
        .await;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(25);
    let mut watcher = endpoint.net_report();
    loop {
        if let Some(rep) = watcher.get()
            && rep.udp_v4
            && rep.global_v4.is_some()
        {
            println!(
                "QAD ok: global_v4={:?} preferred_relay={:?}",
                rep.global_v4, rep.preferred_relay
            );
            endpoint.close().await;
            return Ok(());
        }
        let now = tokio::time::Instant::now();
        if now >= deadline {
            let rep = watcher.get();
            println!(
                "QAD timeout: udp_v4={:?} global_v4={:?}",
                rep.as_ref().map(|r| r.udp_v4),
                rep.and_then(|r| r.global_v4)
            );
            endpoint.close().await;
            return Err("qad timeout".into());
        }
        let rem = deadline.saturating_duration_since(now);
        let _ = tokio::time::timeout(rem.min(Duration::from_millis(200)), watcher.updated()).await;
    }
}
