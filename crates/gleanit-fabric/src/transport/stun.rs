//! STUN 绑定请求（RFC 8489）的最小编解码、同端口探测与 NAT 映射判定。
//!
//! 请求从数据端口发出，应答里的映射地址就是该端口在 NAT 外侧的出口地址。
//! 请求不带任何属性：没有账号、设备标识或用户数据。

use crate::registry_witness::discovery::Nat;
use rand_core::{OsRng, RngCore};
use std::{
    collections::BTreeMap,
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    time::Duration,
};
use tokio::net::UdpSocket;

const MAGIC: [u8; 4] = [0x21, 0x12, 0xA4, 0x42];
const BINDING_REQUEST: u16 = 0x0001;
const BINDING_SUCCESS: u16 = 0x0101;
const MAPPED_ADDRESS: u16 = 0x0001;
const XOR_MAPPED_ADDRESS: u16 = 0x0020;
const HEADER: usize = 20;

/// 事务号：应答按它归属到某一次探测。
pub type TransactionId = [u8; 12];

pub fn transaction_id() -> TransactionId {
    let mut id = [0u8; 12];
    OsRng.fill_bytes(&mut id);
    id
}

pub fn binding_request(id: &TransactionId) -> [u8; HEADER] {
    let mut out = [0u8; HEADER];
    out[..2].copy_from_slice(&BINDING_REQUEST.to_be_bytes());
    out[4..8].copy_from_slice(&MAGIC);
    out[8..].copy_from_slice(id);
    out
}

/// 报文是否为 STUN：前两位为 0、长度字段与实际一致、魔数匹配。
pub fn is_stun(buf: &[u8]) -> bool {
    buf.len() >= HEADER
        && buf[0] & 0xC0 == 0
        && buf[4..8] == MAGIC
        && usize::from(u16::from_be_bytes([buf[2], buf[3]])) == buf.len() - HEADER
}

/// 报文的事务号；不是 STUN 时为 `None`。
pub fn transaction_of(buf: &[u8]) -> Option<TransactionId> {
    if !is_stun(buf) {
        return None;
    }
    let mut id = [0u8; 12];
    id.copy_from_slice(&buf[8..HEADER]);
    Some(id)
}

/// 解析绑定成功应答里的映射地址。事务号不符、类型不符或属性越界时返回 `None`。
pub fn mapped_address(buf: &[u8], id: &TransactionId) -> Option<SocketAddr> {
    if transaction_of(buf)? != *id || u16::from_be_bytes([buf[0], buf[1]]) != BINDING_SUCCESS {
        return None;
    }
    let mut plain = None;
    let mut rest = &buf[HEADER..];
    while rest.len() >= 4 {
        let kind = u16::from_be_bytes([rest[0], rest[1]]);
        let len = usize::from(u16::from_be_bytes([rest[2], rest[3]]));
        let value = rest.get(4..4 + len)?;
        match kind {
            XOR_MAPPED_ADDRESS => return address(value, Some(id)),
            MAPPED_ADDRESS => plain = address(value, None),
            _ => {}
        }
        rest = rest.get(4 + len.div_ceil(4) * 4..).unwrap_or(&[]);
    }
    plain
}

fn address(value: &[u8], xor: Option<&TransactionId>) -> Option<SocketAddr> {
    let mut mask = [0u8; 16];
    if let Some(id) = xor {
        mask[..4].copy_from_slice(&MAGIC);
        mask[4..].copy_from_slice(id);
    }
    let port = u16::from_be_bytes([*value.get(2)?, *value.get(3)?])
        ^ u16::from_be_bytes([mask[0], mask[1]]);
    let ip = match (*value.get(1)?, value.len()) {
        (1, 8) => {
            let mut raw = [0u8; 4];
            raw.iter_mut()
                .zip(&value[4..])
                .zip(&mask)
                .for_each(|((o, v), m)| *o = v ^ m);
            IpAddr::V4(Ipv4Addr::from(raw))
        }
        (2, 20) => {
            let mut raw = [0u8; 16];
            raw.iter_mut()
                .zip(&value[4..])
                .zip(&mask)
                .for_each(|((o, v), m)| *o = v ^ m);
            IpAddr::V6(Ipv6Addr::from(raw))
        }
        _ => return None,
    };
    (port != 0).then(|| SocketAddr::new(ip, port))
}

/// 一台服务器对本端口的一次观测。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Observation {
    pub server: SocketAddr,
    pub mapped: SocketAddr,
}

/// 一轮探测的结论。
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Reflexive {
    pub nat: Nat,
    /// 去重后的映射地址，按探测顺序排列。
    pub mapped: Vec<SocketAddr>,
    /// 对称型 NAT 上相邻两次映射的端口差；用于端口预测。
    pub port_step: Option<i32>,
}

/// 根据同一本地端口对不同服务器的观测判定映射行为。
///
/// 少于两台不同服务器应答时无法区分，返回 `Unknown`。`is_local` 判断地址是否绑在本机网卡上。
pub fn classify(observations: &[Observation], is_local: impl Fn(IpAddr) -> bool) -> Reflexive {
    let mut mapped = Vec::new();
    for o in observations {
        if !mapped.contains(&o.mapped) {
            mapped.push(o.mapped);
        }
    }
    let servers = observations
        .iter()
        .map(|o| o.server)
        .collect::<std::collections::BTreeSet<_>>()
        .len();
    let nat = match (servers, mapped.as_slice()) {
        (0 | 1, _) => Nat::Unknown,
        (_, [one]) if is_local(one.ip()) => Nat::Open,
        (_, [_]) => Nat::Cone,
        _ => Nat::Symmetric,
    };
    let port_step = (nat == Nat::Symmetric)
        .then(|| {
            let steps = mapped
                .windows(2)
                .filter(|w| w[0].ip() == w[1].ip())
                .map(|w| i32::from(w[1].port()) - i32::from(w[0].port()))
                .collect::<Vec<_>>();
            // 只有每一步都相同才算可预测；随机分配的端口不给步长。
            steps
                .first()
                .copied()
                .filter(|first| *first != 0 && steps.iter().all(|s| s == first))
        })
        .flatten();
    Reflexive {
        nat,
        mapped,
        port_step,
    }
}

/// 在独占的套接字上向每台服务器各发一次绑定请求并收集应答。
///
/// 仅用于套接字尚未交给连接驱动时（启动探测、诊断）。连接驱动运行后由它按事务号分流应答。
pub async fn probe(
    socket: &UdpSocket,
    servers: &[SocketAddr],
    timeout: Duration,
) -> Vec<Observation> {
    let mut pending = BTreeMap::new();
    for server in servers {
        let id = transaction_id();
        if socket.send_to(&binding_request(&id), server).await.is_ok() {
            pending.insert(id, *server);
        }
    }
    let mut seen = Vec::new();
    let mut buf = [0u8; 576];
    let deadline = tokio::time::Instant::now() + timeout;
    while !pending.is_empty() {
        let Ok(Ok((len, from))) =
            tokio::time::timeout_at(deadline, socket.recv_from(&mut buf)).await
        else {
            break;
        };
        let Some(id) = transaction_of(&buf[..len]) else {
            continue;
        };
        // 应答必须来自被询问的那台服务器。
        if pending.get(&id) != Some(&from) {
            continue;
        }
        if let Some(mapped) = mapped_address(&buf[..len], &id) {
            pending.remove(&id);
            seen.push(Observation {
                server: from,
                mapped,
            });
        }
    }
    // 按请求顺序返回，端口步长才有意义。
    seen.sort_by_key(|o| servers.iter().position(|s| *s == o.server));
    seen
}

#[cfg(test)]
mod tests {
    use super::*;

    fn success(id: &TransactionId, attrs: &[u8]) -> Vec<u8> {
        let mut out = Vec::from(BINDING_SUCCESS.to_be_bytes());
        out.extend(u16::try_from(attrs.len()).unwrap_or(0).to_be_bytes());
        out.extend(MAGIC);
        out.extend(id);
        out.extend(attrs);
        out
    }

    fn xor_v4(ip: [u8; 4], port: u16) -> Vec<u8> {
        let mut a = vec![0, 0x20, 0, 8, 0, 1];
        a.extend((port ^ 0x2112).to_be_bytes());
        a.extend(ip.iter().zip(MAGIC).map(|(b, m)| b ^ m));
        a
    }

    fn obs(server: &str, mapped: &str) -> Observation {
        Observation {
            server: server
                .parse()
                .unwrap_or_else(|_| SocketAddr::from(([0; 4], 1))),
            mapped: mapped
                .parse()
                .unwrap_or_else(|_| SocketAddr::from(([0; 4], 1))),
        }
    }

    #[test]
    fn request_is_a_bare_binding_request() {
        let id = [7u8; 12];
        let req = binding_request(&id);
        assert!(is_stun(&req));
        assert_eq!(transaction_of(&req), Some(id));
        assert_eq!(&req[..4], &[0, 1, 0, 0]);
    }

    #[test]
    fn xor_mapped_v4_and_v6_decode() {
        let id = [9u8; 12];
        let v4 = success(&id, &xor_v4([203, 0, 113, 7], 54321));
        assert_eq!(
            mapped_address(&v4, &id),
            Some(SocketAddr::from(([203, 0, 113, 7], 54321)))
        );
        let ip = Ipv6Addr::new(0x2001, 0xdb8, 0, 0, 0, 0, 0, 1);
        let mut mask = [0u8; 16];
        mask[..4].copy_from_slice(&MAGIC);
        mask[4..].copy_from_slice(&id);
        let mut attr = vec![0, 0x20, 0, 20, 0, 2];
        attr.extend((4242u16 ^ 0x2112).to_be_bytes());
        attr.extend(ip.octets().iter().zip(mask).map(|(b, m)| b ^ m));
        assert_eq!(
            mapped_address(&success(&id, &attr), &id),
            Some(SocketAddr::new(IpAddr::V6(ip), 4242))
        );
    }

    #[test]
    fn plain_mapped_is_a_fallback_and_xor_wins() {
        let id = [1u8; 12];
        let mut plain = vec![0, 1, 0, 8, 0, 1];
        plain.extend(1000u16.to_be_bytes());
        plain.extend([198, 51, 100, 1]);
        assert_eq!(
            mapped_address(&success(&id, &plain), &id),
            Some(SocketAddr::from(([198, 51, 100, 1], 1000)))
        );
        let mut both = plain;
        both.extend(xor_v4([203, 0, 113, 9], 2000));
        assert_eq!(
            mapped_address(&success(&id, &both), &id),
            Some(SocketAddr::from(([203, 0, 113, 9], 2000)))
        );
    }

    #[test]
    fn rejects_foreign_transaction_wrong_type_and_truncation() {
        let id = [3u8; 12];
        let ok = success(&id, &xor_v4([203, 0, 113, 7], 5));
        assert_eq!(mapped_address(&ok, &[4u8; 12]), None);
        let mut error = ok.clone();
        error[..2].copy_from_slice(&0x0111u16.to_be_bytes());
        assert_eq!(mapped_address(&error, &id), None);
        assert!(!is_stun(&ok[..ok.len() - 1]));
        // 属性声明的长度超过报文：不得越界读取。
        let mut lying = success(&id, &[0, 0x20, 0, 40, 0, 1]);
        lying[2..4].copy_from_slice(&6u16.to_be_bytes());
        assert_eq!(mapped_address(&lying, &id), None);
        // QUIC 短包头与 DTLS 记录的首字节都不在 STUN 范围内。
        assert!(!is_stun(&[0x40; 32]));
        assert!(!is_stun(&[22; 32]));
    }

    #[test]
    fn classification_follows_mapping_behaviour() {
        let local = |ip: IpAddr| ip == IpAddr::from([203, 0, 113, 7]);
        let none = |_| false;
        let one = [obs("1.1.1.1:3478", "203.0.113.7:4000")];
        assert_eq!(classify(&one, none).nat, Nat::Unknown);
        let same = [
            obs("1.1.1.1:3478", "203.0.113.7:4000"),
            obs("8.8.8.8:3478", "203.0.113.7:4000"),
        ];
        assert_eq!(classify(&same, none).nat, Nat::Cone);
        assert_eq!(classify(&same, local).nat, Nat::Open);
        // 同一台服务器答两次不算两台。
        let repeat = [same[0], same[0]];
        assert_eq!(classify(&repeat, none).nat, Nat::Unknown);
    }

    #[test]
    fn symmetric_step_only_when_every_step_agrees() {
        let none = |_| false;
        let stepped = [
            obs("1.1.1.1:3478", "203.0.113.7:4000"),
            obs("8.8.8.8:3478", "203.0.113.7:4002"),
            obs("9.9.9.9:3478", "203.0.113.7:4004"),
        ];
        let r = classify(&stepped, none);
        assert_eq!((r.nat, r.port_step), (Nat::Symmetric, Some(2)));
        let random = [
            obs("1.1.1.1:3478", "203.0.113.7:4000"),
            obs("8.8.8.8:3478", "203.0.113.7:51000"),
            obs("9.9.9.9:3478", "203.0.113.7:12000"),
        ];
        let r = classify(&random, none);
        assert_eq!((r.nat, r.port_step), (Nat::Symmetric, None));
    }

    #[tokio::test]
    async fn probe_collects_answers_from_the_asked_server_only() -> std::io::Result<()> {
        let server = UdpSocket::bind("127.0.0.1:0").await?;
        let intruder = UdpSocket::bind("127.0.0.1:0").await?;
        let client = UdpSocket::bind("127.0.0.1:0").await?;
        let (server_addr, client_addr) = (server.local_addr()?, client.local_addr()?);
        let answer = tokio::spawn(async move {
            let mut buf = [0u8; 64];
            let (len, from) = server.recv_from(&mut buf).await?;
            let id = transaction_of(&buf[..len]).unwrap_or_default();
            // 先由另一地址抢答同一事务号，再由真服务器应答。
            intruder
                .send_to(&success(&id, &xor_v4([198, 51, 100, 66], 6)), from)
                .await?;
            server
                .send_to(&success(&id, &xor_v4([203, 0, 113, 7], 4000)), from)
                .await
        });
        let seen = probe(&client, &[server_addr], Duration::from_secs(2)).await;
        answer.await??;
        assert_eq!(
            seen,
            vec![Observation {
                server: server_addr,
                mapped: SocketAddr::from(([203, 0, 113, 7], 4000)),
            }]
        );
        assert_ne!(client_addr.port(), 0);
        Ok(())
    }
}
