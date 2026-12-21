//! 局域网发现：用标准 mDNS / DNS-SD 公布本设备的数据端口，并把同网段里被认可设备的地址记进地址簿。
//!
//! 公布的内容只有设备公钥与数据端口。发现到的地址只是拨号线索：能否建连由端点的授权判定决定，
//! 对端是否真的持有那把公钥由连接内的身份确认决定。

use crate::net::{Endpoint, EndpointAddr, EndpointId};
use mdns_sd::{ServiceDaemon, ServiceEvent, ServiceInfo};
use std::{io, net::SocketAddr, str::FromStr, sync::Arc, time::Duration};

const SERVICE: &str = "_gleanit._udp.local.";
const KEY: &str = "pk";

fn failed(e: impl std::fmt::Display) -> io::Error {
    io::Error::other(e.to_string())
}

/// 判断某把设备公钥是否值得记下地址。
pub type Permit = Arc<dyn Fn(&[u8; 32]) -> bool + Send + Sync>;

/// 运行中的局域网发现。释放时停止公布与浏览。
pub struct LanDiscovery {
    daemon: ServiceDaemon,
    browsing: tokio::task::JoinHandle<()>,
}

impl LanDiscovery {
    /// `permit` 判断某把公钥是否值得记下地址；不被认可的设备即使在同一网段也不进地址簿。
    pub fn start(endpoint: Endpoint, permit: Permit) -> io::Result<Self> {
        let local = endpoint.local_addr();
        let id = endpoint.id();
        let key = id.to_string();
        // 实例名取公钥的前 16 字节：DNS 标签上限 63 字节，完整公钥放在 TXT 里。
        let instance = &key[..32];
        let daemon = ServiceDaemon::new().map_err(failed)?;
        let info = ServiceInfo::new(
            SERVICE,
            instance,
            &format!("{instance}.local."),
            (),
            local.port(),
            vec![mdns_sd::TxtProperty::from((KEY, key.as_str()))],
        )
        .map_err(failed)?
        // 由 mDNS 库按各网卡填入本机地址：数据端口在每个本机地址上都有套接字。
        .enable_addr_auto();
        daemon.register(info).map_err(failed)?;
        let events = daemon.browse(SERVICE).map_err(failed)?;
        let browsing = tokio::spawn(async move {
            while let Ok(event) = events.recv_async().await {
                let ServiceEvent::ServiceResolved(found) = event else {
                    continue;
                };
                let Some(peer) = found
                    .get_property_val_str(KEY)
                    .and_then(|raw| EndpointId::from_str(raw).ok())
                    .filter(|peer| *peer != id && permit(peer.as_bytes()))
                else {
                    continue;
                };
                let addr = found
                    .get_addresses_v4()
                    .into_iter()
                    .filter(|ip| !ip.is_unspecified())
                    .fold(EndpointAddr::new(peer), |addr, ip| {
                        addr.with_ip_addr(SocketAddr::new(ip.into(), found.get_port()))
                    });
                endpoint.add_peer_addr(&addr);
            }
        });
        Ok(Self { daemon, browsing })
    }
}

impl LanDiscovery {
    /// 停止公布与浏览，并等 mDNS 的套接字释放。
    pub async fn stop(&self) {
        self.browsing.abort();
        if let Ok(stopped) = self.daemon.shutdown() {
            let _ = tokio::time::timeout(Duration::from_secs(1), stopped.recv_async()).await;
        }
    }
}

impl Drop for LanDiscovery {
    fn drop(&mut self) {
        self.browsing.abort();
        let _ = self.daemon.shutdown();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::IpAddr;

    /// 本机默认出口的地址；没有非回环网卡时返回 `None`，测试随之跳过。
    fn lan_ip() -> Option<IpAddr> {
        let probe = std::net::UdpSocket::bind("0.0.0.0:0").ok()?;
        probe.connect("192.0.2.1:9").ok()?;
        probe
            .local_addr()
            .ok()
            .map(|a| a.ip())
            .filter(|ip| !ip.is_loopback() && !ip.is_unspecified())
    }

    async fn endpoint(seed: u8, _ip: IpAddr) -> io::Result<Endpoint> {
        let ip = IpAddr::from([0, 0, 0, 0]);
        use ed25519_dalek::Signer;
        let key = ed25519_dalek::SigningKey::from_bytes(&[seed; 32]);
        let id = EndpointId::from_bytes(&key.verifying_key().to_bytes()).map_err(failed)?;
        let sign: crate::net::Sign = Arc::new(move |m| Ok(key.sign(m).to_bytes()));
        Endpoint::bind(SocketAddr::new(ip, 0), id, sign, &[], Arc::new(|_, _| true)).await
    }

    async fn learns(of: &Endpoint, peer: &Endpoint, within: Duration) -> bool {
        let deadline = tokio::time::Instant::now() + within;
        while tokio::time::Instant::now() < deadline {
            // 学到对端任一本机地址即可：各网卡上公布的是同一台设备的不同地址。
            let known = of.known_addrs(&peer.id());
            if peer.bound_sockets().iter().any(|a| known.contains(a)) {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        false
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn permitted_devices_on_the_same_network_learn_each_other() -> io::Result<()> {
        let Some(ip) = lan_ip() else {
            return Ok(());
        };
        let (a, b, c) = (
            endpoint(1, ip).await?,
            endpoint(2, ip).await?,
            endpoint(3, ip).await?,
        );
        let (ka, kb) = (*a.id().as_bytes(), *b.id().as_bytes());
        // a 与 b 互相认可；c 在同一网段公布自己，但没人认可它，它也不认可别人。
        let _la = LanDiscovery::start(a.clone(), Arc::new(move |pk| *pk == kb))?;
        let _lb = LanDiscovery::start(b.clone(), Arc::new(move |pk| *pk == ka))?;
        let _lc = LanDiscovery::start(c.clone(), Arc::new(|_| false))?;
        let wait = Duration::from_secs(15);
        assert!(learns(&a, &b, wait).await, "a did not learn b");
        assert!(learns(&b, &a, wait).await, "b did not learn a");
        assert!(a.known_addrs(&c.id()).is_empty());
        assert!(c.known_addrs(&a.id()).is_empty() && c.known_addrs(&b.id()).is_empty());
        Ok(())
    }
}
