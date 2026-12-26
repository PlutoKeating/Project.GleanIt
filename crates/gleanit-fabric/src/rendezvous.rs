//! 经 `gleanit-api` 的会合：登记本端的候选地址与 NAT 判定，取得对端的同类信息与约定的打洞时刻，
//! 按打洞计划在数据端口上建立直连。这里没有包、RPC 处理或上传接口；
//! 一条经过验证的提示能触发的唯一操作是在数据 UDP 端口上发起握手。
use super::*;
use crate::pace::{Ask, DirectPace};
use crate::registry_witness::{
    RegistryWitness, VerifiedPeers,
    discovery::{DirectWait, DiscoveryClient, Network, PunchHint, candidate},
    now,
};
use crate::transport::{meet, punch};
use tokio::task::JoinSet;

/// 两次 STUN 探测之间的间隔。映射在此期间靠心跳与连接流量保持。
const PROBE_EVERY: Duration = Duration::from_secs(30);
const PROBE_WAIT: Duration = Duration::from_secs(3);

/// 把 `主机:端口` 解析成地址，每个名字取第一个 IPv4 结果。解析失败的条目跳过。
async fn resolve(servers: &[String]) -> Vec<SocketAddr> {
    let mut out = Vec::new();
    for server in servers {
        if let Ok(mut found) = tokio::net::lookup_host(server.as_str()).await
            && let Some(addr) = found.find(SocketAddr::is_ipv4)
            && !out.contains(&addr)
        {
            out.push(addr);
        }
    }
    out
}

fn first_candidates(public: Vec<SocketAddr>, local: BTreeSet<SocketAddr>) -> Vec<SocketAddr> {
    let mut out = Vec::new();
    for addr in public.into_iter().chain(local) {
        if out.len() < 8 && candidate(&addr) && !out.contains(&addr) {
            out.push(addr);
        }
    }
    out
}

impl FabricNode {
    /// 解析公共 STUN 清单并探测一次外侧地址。清单为空或都解析不了时不探测。
    pub async fn probe_public(&self, servers: &[String]) {
        let servers = resolve(servers).await;
        if !servers.is_empty() {
            self.probe_reflexive(&servers, PROBE_WAIT).await;
        }
    }

    /// 从数据端口向这台设备登记的地址各发一个小包，让本端的 NAT 与防火墙放行它的来包。
    pub fn open_path(&self, peer: &EndpointAddr) {
        self.endpoint
            .open(&peer.ip_addrs().copied().collect::<Vec<_>>());
    }

    /// 本端可公布的候选地址，最多 8 个。探测到的公网地址排在最前，网卡再多也不会被挤掉。
    pub fn candidates(&self) -> Vec<SocketAddr> {
        let local = self
            .endpoint
            .addr()
            .ip_addrs()
            .copied()
            .collect::<BTreeSet<_>>();
        first_candidates(self.endpoint.reflexive_addrs(), local)
    }

    /// 本端当前可公布的网络状况：数据端口的候选地址，加上最近一次探测得到的 NAT 判定。
    fn network(&self) -> Network {
        let candidates = self.candidates();
        let reflexive = self.reflexive();
        Network {
            candidates,
            nat: reflexive
                .as_ref()
                .map_or(crate::registry_witness::discovery::Nat::Unknown, |r| r.nat),
            port_step: reflexive.and_then(|r| r.port_step),
        }
    }

    async fn attempt_round(
        &self,
        peer: DeviceId,
        hint: PunchHint,
        local: Network,
        roster: &VerifiedPeers,
        tip: &str,
    ) -> Result<()> {
        let delay = hint.punch_at_ms.saturating_sub(now()?);
        if delay > 10_000 || hint.candidates.is_empty() {
            return Err(waiting_direct());
        }
        tokio::time::sleep(Duration::from_millis(delay)).await;
        let at = now()?;
        if at < hint.punch_at_ms
            || at - hint.punch_at_ms > 500
            || self.network() != local
            || !roster.current().is_some_and(|r| r.checkpoint.tip == tip)
            || self
                .peers
                .read()
                .ok()
                .and_then(|dir| dir.authorized(&hint.peer_key))
                != Some(peer)
        {
            return Err(waiting_direct());
        }
        let id = EndpointId::from_bytes(&hint.peer_key).map_err(|_| waiting_direct())?;
        let meeting = meet::Meeting {
            local_key: *self.endpoint.id().as_bytes(),
            peer_key: hint.peer_key,
            handshake_nonce: hint.handshake_nonce,
            local: punch::Side {
                nat: local.nat,
                candidates: local.candidates,
                port_step: local.port_step,
            },
            remote: punch::Side {
                nat: hint.nat,
                candidates: hint.candidates,
                port_step: hint.port_step,
            },
        };
        let conn = match meet::dial(&meeting).map_err(|_| waiting_direct())? {
            meet::Dial::Ice(link) => {
                // 候选提示随这一轮过期，不写进地址簿；只有真实建立的连接才进入连接池。
                let addr = link
                    .remote_candidates
                    .into_iter()
                    .fold(EndpointAddr::new(id), |addr, ip| addr.with_ip_addr(ip));
                self.data_connection(addr).await?
            }
            meet::Dial::Birthday(plan) => {
                let tag =
                    meet::punch_tag(&hint.handshake_nonce, &meeting.local_key, &meeting.peer_key);
                let addr = self
                    .endpoint
                    .birthday(id, &plan, tag)
                    .await
                    .map_err(|_| waiting_direct())?;
                self.data_connection(EndpointAddr::new(id).with_ip_addr(addr))
                    .await?
            }
        };
        require_direct(&conn)?;
        if self
            .peers
            .read()
            .ok()
            .and_then(|dir| dir.authorized(conn.remote_id().as_bytes()))
            != Some(peer)
        {
            return Err(waiting_direct());
        }
        Ok(())
    }

    /// 持续协调直连。公共 STUN 清单每次探测前向注册表客户端现取：
    /// `gleanit-api` 下发的优先，登录配置里的兜底。
    pub async fn coordinate_direct(self, registry: Arc<RegistryWitness>) {
        let mut discovery = DiscoveryClient::new(&registry);
        let verified = registry.verified_peers();
        let mut ticks = tokio::time::interval(Duration::from_secs(2));
        ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut probed: Option<Instant> = None;
        let mut previous = None;
        let mut waits = BTreeMap::<DeviceId, DirectWait>::new();
        let mut lan_waits = BTreeMap::<DeviceId, DirectWait>::new();
        let mut lan_jobs = JoinSet::<(DeviceId, bool)>::new();
        let mut dialing = BTreeSet::new();
        let mut scheduled = BTreeSet::new();
        let mut rounds = BTreeMap::new();
        let mut jobs = JoinSet::<(DeviceId, bool)>::new();
        let mut pace = DirectPace::new(discovery.phase());
        let mut seen = registry.events();
        loop {
            tokio::select! {
                _ = ticks.tick()=>(),
                result=jobs.join_next(), if !jobs.is_empty()=>{
                    if let Some(Ok((peer,success)))=result {
                        scheduled.remove(&peer);
                        if success {waits.remove(&peer);} else {waits.entry(peer).or_default().failed(Instant::now());}
                    }
                    continue;
                }
                result=lan_jobs.join_next(), if !lan_jobs.is_empty()=>{
                    if let Some(Ok((peer,success)))=result {
                        dialing.remove(&peer);
                        if success {lan_waits.remove(&peer);} else {lan_waits.entry(peer).or_default().failed(Instant::now());}
                    }
                    continue;
                }
            }
            if self.endpoint.is_closed() {
                break;
            }
            // 地址簿里已有地址的设备（同一网段里发现的）直接拨，不需要任何会合服务。
            for peer in self.peer_statuses() {
                let Ok(id) = peer.endpoint_id_hex.parse::<EndpointId>() else {
                    continue;
                };
                if matches!(peer.path, PeerPathKind::DirectIp { .. })
                    || self.endpoint.known_addrs(&id).is_empty()
                    || lan_waits
                        .get(&peer.device_id)
                        .is_some_and(|w| !w.ready(Instant::now()))
                    || !dialing.insert(peer.device_id)
                {
                    continue;
                }
                let node = self.clone();
                lan_jobs.spawn(async move {
                    let connected = node.connect_peer(EndpointAddr::new(id)).await.is_ok();
                    (peer.device_id, connected)
                });
            }
            if probed.is_none_or(|at| at.elapsed() >= PROBE_EVERY) {
                self.probe_public(&registry.stun_servers().await).await;
                probed = Some(Instant::now());
            }
            let local = self.network();
            let roster = verified.current();
            let generation = (local.clone(), roster.as_ref().map(|r| r.checkpoint.clone()));
            if previous.as_ref() != Some(&generation) {
                jobs.shutdown().await;
                scheduled.clear();
                rounds.clear();
                waits.clear();
                previous = Some(generation);
                pace.event(now().unwrap_or_default());
                registry.nudge();
            }
            let events = registry.events();
            if seen != events {
                seen = events;
                waits.clear();
                pace.event(now().unwrap_or_default());
            }
            let Some(roster) = roster else { continue };
            let Ok(at) = now() else { continue };
            if local.candidates.is_empty() || jobs.len() >= 8 {
                continue;
            }
            let pending = self
                .peer_statuses()
                .into_iter()
                .filter(|p| {
                    !matches!(p.path, PeerPathKind::DirectIp { .. })
                        && !scheduled.contains(&p.device_id)
                })
                .map(|p| p.device_id)
                .collect::<Vec<_>>();
            let ready = pending
                .iter()
                .copied()
                .filter(|peer| waits.get(peer).is_none_or(|w| w.ready(Instant::now())))
                .collect::<Vec<_>>();
            let members = roster.active.keys().copied().collect::<BTreeSet<_>>();
            let mut ask = pace.next(at, discovery.device(), &members, &pending, &ready);
            if ask == Ask::Announce {
                if discovery.heartbeat(&roster, &local).await.is_err() {
                    pace.not_announced(at);
                    continue;
                }
                ask = pace.next(at, discovery.device(), &members, &pending, &ready);
            }
            let Ask::Meet(peer) = ask else { continue };
            let Ok(hint) = discovery.rendezvous(&roster, peer).await else {
                waits.entry(peer).or_default().failed(Instant::now());
                continue;
            };
            if rounds.insert(peer, hint.handshake_nonce) == Some(hint.handshake_nonce) {
                continue;
            }
            scheduled.insert(peer);
            let node = self.clone();
            let verified = verified.clone();
            jobs.spawn(async move {
                let result = node
                    .attempt_round(peer, hint, local, &verified, &roster.checkpoint.tip)
                    .await;
                (peer, result.is_ok())
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn many_local_addresses_never_push_out_the_public_one() {
        let public = SocketAddr::from(([203, 0, 113, 7], 4000));
        let mut local = (1..=9)
            .map(|i| SocketAddr::from(([10, 0, 0, i], 5000)))
            .collect::<BTreeSet<_>>();
        local.insert(public);
        let found = first_candidates(vec![public], local);
        assert_eq!(found.len(), 8);
        assert_eq!(found[0], public);
        assert_eq!(found.iter().filter(|a| **a == public).count(), 1);
    }
}
