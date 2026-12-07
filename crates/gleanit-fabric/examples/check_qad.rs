//! Operator probe for a UDP QAD reflector.
//!
//! Mirrors the data plane: `presets::Minimal`, `RelayMode::Disabled`, minimal
//! net-report, portmapper disabled, then `insert_relay` with a QUIC port, exactly
//! like `FabricNode::configure_data_qad`. Holds no account, device identity,
//! GLEANIT_HOME or user payload.
//!
//! ```text
//! check_qad https://qad-host [port] [--ca ca.pem|ca.der] [--timeout 25]
//! ```
use iroh::{
    Endpoint, NetReportConfig, RelayMode, RelayUrl, Watcher, endpoint::PortmapperConfig,
    endpoint::presets, tls::CaTlsConfig,
};
use iroh_relay::{RelayConfig, RelayQuicConfig};
use rustls_pki_types::CertificateDer;
use std::{error::Error, str::FromStr, time::Duration};

const USAGE: &str =
    "usage: check_qad https://qad-host [port] [--ca ca.pem|ca.der] [--timeout secs]";

struct Args {
    url: String,
    port: u16,
    ca: Option<Vec<CertificateDer<'static>>>,
    timeout: u64,
}

fn parse_args() -> Result<Args, Box<dyn Error>> {
    let mut raw = std::env::args().skip(1);
    let url = raw.next().ok_or(USAGE)?;
    let mut port = 7842u16;
    let mut ca = None;
    let mut timeout = 25u64;
    let mut rest = raw.peekable();
    if let Some(first) = rest.peek()
        && first.parse::<u16>().is_ok()
    {
        port = first.parse()?;
        rest.next();
    }
    while let Some(flag) = rest.next() {
        match flag.as_str() {
            "--ca" => {
                let path = rest.next().ok_or(USAGE)?;
                ca = Some(read_ca(&path)?);
            }
            "--timeout" => timeout = rest.next().ok_or(USAGE)?.parse()?,
            other => return Err(format!("unknown argument {other}. {USAGE}").into()),
        }
    }
    Ok(Args {
        url,
        port,
        ca,
        timeout,
    })
}

/// Accepts a PEM bundle or a single DER certificate.
fn read_ca(path: &str) -> Result<Vec<CertificateDer<'static>>, Box<dyn Error>> {
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    let bytes = std::fs::read(path)?;
    if !bytes.starts_with(b"-----BEGIN") {
        return Ok(vec![CertificateDer::from(bytes)]);
    }
    let text = String::from_utf8(bytes)?;
    let mut out = Vec::new();
    for block in text.split("-----BEGIN CERTIFICATE-----").skip(1) {
        let body = block
            .split("-----END CERTIFICATE-----")
            .next()
            .ok_or("malformed PEM certificate block")?;
        let der = STANDARD.decode(body.split_whitespace().collect::<String>())?;
        out.push(CertificateDer::from(der));
    }
    if out.is_empty() {
        return Err("no certificate found in PEM file".into());
    }
    Ok(out)
}

#[tokio::main(flavor = "multi_thread", worker_threads = 2)]
async fn main() -> Result<(), Box<dyn Error>> {
    let args = parse_args()?;
    let relay_url = RelayUrl::from_str(&args.url)?;
    let mut builder = Endpoint::builder(presets::Minimal)
        .portmapper_config(PortmapperConfig::Disabled)
        .net_report_config(NetReportConfig::minimal())
        .relay_mode(RelayMode::Disabled);
    if let Some(roots) = args.ca {
        builder = builder.ca_tls_config(CaTlsConfig::custom_roots(roots));
    }
    let endpoint = builder.bind().await?;
    endpoint
        .insert_relay(
            relay_url.clone(),
            std::sync::Arc::new(RelayConfig::new(
                relay_url,
                Some(RelayQuicConfig::new(args.port)),
            )),
        )
        .await;

    let deadline = tokio::time::Instant::now() + Duration::from_secs(args.timeout);
    let mut watcher = endpoint.net_report();
    loop {
        if let Some(rep) = watcher.get()
            && rep.udp_v4
            && rep.global_v4.is_some()
        {
            println!(
                "global_v4={:?} preferred_relay={:?}",
                rep.global_v4, rep.preferred_relay
            );
            endpoint.close().await;
            return Ok(());
        }
        let now = tokio::time::Instant::now();
        if now >= deadline {
            let rep = watcher.get();
            println!(
                "global_v4=None udp_v4={:?} preferred_relay={:?}",
                rep.as_ref().map(|r| r.udp_v4),
                rep.and_then(|r| r.preferred_relay).map(|u| u.to_string())
            );
            endpoint.close().await;
            return Err("qad timeout".into());
        }
        let rem = deadline.saturating_duration_since(now);
        let _ = tokio::time::timeout(rem.min(Duration::from_millis(200)), watcher.updated()).await;
    }
}
