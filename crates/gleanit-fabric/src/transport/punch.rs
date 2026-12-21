//! 打洞计划：由两端的 NAT 判定与候选地址推出“本端向哪些地址发包、要不要多开本地端口”。
//!
//! 这里只做纯计算。发包、计时与连通确认由连接驱动执行；计划本身不能打开数据流。
//! 策略参考 punch-hole、EasyTier 的公开实现与 Tailscale 的公开说明：
//! - 两端映射都稳定：直接互发。
//! - 一端对称且端口按固定步长递增：稳定的一端向预测出的端口发包。
//! - 一端对称且端口随机：生日打洞。对称的一端同时打开多个本地端口，各向对端的稳定地址发包；
//!   稳定的一端向对称端的出口 IP 散射一批端口，命中其中任何一个映射即连通。
//! - 两端都对称：只有双方端口都可预测时才尝试，否则判定无法直连。

use crate::registry_witness::discovery::Nat;
use std::net::{IpAddr, SocketAddr};

/// 预测端口时向步长方向展开的个数。
const PREDICTED: i32 = 16;
/// 生日打洞：对称的一端同时打开的本地端口数。
pub const BIRTHDAY_SOCKETS: usize = 256;
/// 生日打洞：另一端探测的远端端口数。256 个本地端口对 1024 个探测，
/// 在 64511 个可用端口里至少命中一对的概率约为 98%。
pub const BIRTHDAY_PROBES: usize = 1024;
/// 单轮计划里目标地址的上限，避免对任何地址形成放大。
const MAX_TARGETS: usize = 1100;

/// 一端在会合提示里公布的网络状况。
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Side {
    pub nat: Nat,
    /// 已观测到的候选：STUN 映射地址、全局 IPv6、端口映射得到的地址。
    pub candidates: Vec<SocketAddr>,
    /// 对称型 NAT 上相邻映射的端口差；未知时为 `None`。
    pub port_step: Option<i32>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Strategy {
    /// 两端映射都稳定：向对端候选直接发包。
    Direct,
    /// 对端对称且可预测：向预测出的端口发包，等对端的包打开回程。
    PredictRemote,
    /// 本端对称且可预测：只需向对端的稳定地址发包。
    PredictLocal,
    /// 一端对称且端口随机。`extra_local_sockets > 0` 的一方多开本地端口，另一方散射远端端口。
    Birthday,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Plan {
    pub strategy: Strategy,
    /// 本端在约定时刻要发包的目标，已去重并按优先级排序。
    pub targets: Vec<SocketAddr>,
    /// 除数据端口外还要临时打开的本地端口数。
    pub extra_local_sockets: usize,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Unpunchable {
    /// 对端没有任何可用候选。
    NoCandidates,
    /// 两端都对称且至少一端端口随机：没有哪一端有稳定地址可供另一端瞄准。
    BothSymmetric,
}

fn stable(nat: Nat) -> bool {
    // `Unknown` 按稳定处理：只探到一台服务器时仍值得直接试一次。
    !matches!(nat, Nat::Symmetric)
}

fn global_v6(a: &SocketAddr) -> bool {
    matches!(a.ip(), IpAddr::V6(_))
}

fn push(out: &mut Vec<SocketAddr>, a: SocketAddr) {
    if a.port() != 0 && out.len() < MAX_TARGETS && !out.contains(&a) {
        out.push(a);
    }
}

/// 沿对称端的端口步长，从已观测的出口端口向前预测。
fn predicted(remote: &Side, out: &mut Vec<SocketAddr>) {
    let Some(step) = remote.port_step else {
        return;
    };
    for seen in remote.candidates.iter().filter(|a| !global_v6(a)) {
        let base = i32::from(seen.port());
        (1..=PREDICTED)
            .filter_map(|k| u16::try_from(base + k * step).ok())
            .for_each(|p| push(out, SocketAddr::new(seen.ip(), p)));
    }
}

/// 生日打洞的探测端口：从会合随机数派生，两端无需额外协商就得到同一序列。
fn scattered(ip: IpAddr, seed: u128, out: &mut Vec<SocketAddr>) {
    // xorshift 的状态不能为 0；种子折叠后恰为 0 时换成固定常数。
    let folded = (seed as u64) ^ ((seed >> 64) as u64);
    let mut state = if folded == 0 {
        0x9E37_79B9_7F4A_7C15
    } else {
        folded
    };
    while out.len() < MAX_TARGETS.min(BIRTHDAY_PROBES) {
        // xorshift64*：只求均匀散布，不承担任何保密作用。
        state ^= state >> 12;
        state ^= state << 25;
        state ^= state >> 27;
        let port = 1025 + (state.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 48) % 64511;
        push(
            out,
            SocketAddr::new(ip, u16::try_from(port).unwrap_or(1025)),
        );
    }
}

/// 计算本端的计划。`handshake_nonce` 只用来给散射端口取种，使每一轮的序列不同。
pub fn plan(local: &Side, remote: &Side, handshake_nonce: u128) -> Result<Plan, Unpunchable> {
    if remote.candidates.is_empty() {
        return Err(Unpunchable::NoCandidates);
    }
    let mut targets = Vec::new();
    // 两端都有全局 IPv6 时先走 IPv6：没有地址转换，不受映射行为影响。
    let v6 = local.candidates.iter().any(global_v6) && remote.candidates.iter().any(global_v6);
    if v6 {
        remote
            .candidates
            .iter()
            .filter(|a| global_v6(a))
            .for_each(|a| push(&mut targets, *a));
    }
    let v4 = |targets: &mut Vec<SocketAddr>| {
        remote
            .candidates
            .iter()
            .filter(|a| !global_v6(a))
            .for_each(|a| push(targets, *a));
    };
    let seed = remote.candidates.iter().find(|a| !global_v6(a));
    let (strategy, extra_local_sockets) = match (stable(local.nat), stable(remote.nat)) {
        (true, true) => {
            v4(&mut targets);
            (Strategy::Direct, 0)
        }
        (true, false) if remote.port_step.is_some() => {
            predicted(remote, &mut targets);
            v4(&mut targets);
            (Strategy::PredictRemote, 0)
        }
        // 对端对称且随机：本端散射。IPv6 可用时散射只是补充。
        (true, false) => match seed {
            Some(seen) => {
                scattered(seen.ip(), handshake_nonce, &mut targets);
                (Strategy::Birthday, 0)
            }
            None if v6 => (Strategy::Direct, 0),
            None => return Err(Unpunchable::NoCandidates),
        },
        (false, true) if local.port_step.is_some() => {
            v4(&mut targets);
            (Strategy::PredictLocal, 0)
        }
        // 本端对称且随机：多开本地端口，各向对端的稳定地址发包。
        (false, true) => {
            v4(&mut targets);
            match seed {
                Some(_) => (Strategy::Birthday, BIRTHDAY_SOCKETS),
                None if v6 => (Strategy::Direct, 0),
                None => return Err(Unpunchable::NoCandidates),
            }
        }
        (false, false) if local.port_step.is_some() && remote.port_step.is_some() => {
            predicted(remote, &mut targets);
            (Strategy::PredictRemote, 0)
        }
        (false, false) if v6 => (Strategy::Direct, 0),
        (false, false) => return Err(Unpunchable::BothSymmetric),
    };
    if targets.is_empty() {
        return Err(Unpunchable::NoCandidates);
    }
    Ok(Plan {
        strategy,
        targets,
        extra_local_sockets,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn addr(s: &str) -> SocketAddr {
        s.parse().unwrap_or_else(|_| SocketAddr::from(([0; 4], 0)))
    }

    fn side(nat: Nat, candidates: &[&str], port_step: Option<i32>) -> Side {
        Side {
            nat,
            candidates: candidates.iter().map(|c| addr(c)).collect(),
            port_step,
        }
    }

    /// 测试里把不该出现的错误转成一个不可能匹配的计划，由随后的断言报告。
    fn impossible(_: Unpunchable) -> Plan {
        Plan {
            strategy: Strategy::Direct,
            targets: Vec::new(),
            extra_local_sockets: usize::MAX,
        }
    }

    fn planned(local: &Side, remote: &Side, nonce: u128) -> Plan {
        plan(local, remote, nonce).unwrap_or_else(impossible)
    }

    #[test]
    fn stable_pairs_exchange_candidates_and_prefer_ipv6() {
        let local = side(
            Nat::Cone,
            &["198.51.100.1:4000", "[2001:db8::1]:4000"],
            None,
        );
        let remote = side(Nat::Cone, &["203.0.113.7:5000", "[2001:db8::2]:5000"], None);
        let p = planned(&local, &remote, 1);
        assert_eq!(p.strategy, Strategy::Direct);
        assert_eq!(
            p.targets,
            vec![addr("[2001:db8::2]:5000"), addr("203.0.113.7:5000")]
        );
        assert_eq!(p.extra_local_sockets, 0);
        // 本端没有 IPv6 时不向对端的 IPv6 发包。
        let v4_only = side(Nat::Unknown, &["198.51.100.1:4000"], None);
        assert_eq!(
            planned(&v4_only, &remote, 1).targets,
            vec![addr("203.0.113.7:5000")]
        );
    }

    #[test]
    fn predictable_symmetric_remote_is_aimed_along_its_step() {
        let local = side(Nat::Cone, &["198.51.100.1:4000"], None);
        let remote = side(Nat::Symmetric, &["203.0.113.7:5000"], Some(2));
        let p = planned(&local, &remote, 1);
        assert_eq!(
            (&p.strategy, p.extra_local_sockets),
            (&Strategy::PredictRemote, 0)
        );
        assert_eq!(p.targets[0], addr("203.0.113.7:5002"));
        assert_eq!(p.targets[15], addr("203.0.113.7:5032"));
        assert_eq!(p.targets.last(), Some(&addr("203.0.113.7:5000")));
        // 镜像的一端只需瞄准稳定地址。
        let p = planned(&remote, &local, 1);
        assert_eq!(
            (p.strategy, p.targets, p.extra_local_sockets),
            (Strategy::PredictLocal, vec![addr("198.51.100.1:4000")], 0)
        );
    }

    #[test]
    fn random_symmetric_side_opens_ports_and_the_stable_side_scatters() {
        let cone = side(Nat::Cone, &["198.51.100.1:4000"], None);
        let random = side(Nat::Symmetric, &["203.0.113.7:5000"], None);
        let opener = planned(&random, &cone, 42);
        assert_eq!(opener.strategy, Strategy::Birthday);
        assert_eq!(opener.extra_local_sockets, BIRTHDAY_SOCKETS);
        assert_eq!(opener.targets, vec![addr("198.51.100.1:4000")]);
        let prober = planned(&cone, &random, 42);
        assert_eq!(
            (&prober.strategy, prober.extra_local_sockets),
            (&Strategy::Birthday, 0)
        );
        assert_eq!(prober.targets.len(), BIRTHDAY_PROBES);
        assert!(
            prober
                .targets
                .iter()
                .all(|t| t.ip() == addr("203.0.113.7:1").ip())
        );
        assert!(prober.targets.iter().all(|t| t.port() > 1024));
        // 同一随机数给出同一序列，换一个随机数序列不同。
        assert_eq!(prober, planned(&cone, &random, 42));
        assert_ne!(prober, planned(&cone, &random, 43));
    }

    #[test]
    fn two_symmetric_sides_need_both_steps_or_ipv6() {
        let a = side(Nat::Symmetric, &["198.51.100.1:4000"], Some(1));
        let b = side(Nat::Symmetric, &["203.0.113.7:5000"], Some(3));
        let p = planned(&a, &b, 1);
        assert_eq!(p.strategy, Strategy::PredictRemote);
        assert_eq!(p.targets[0], addr("203.0.113.7:5003"));
        let random = side(Nat::Symmetric, &["203.0.113.7:5000"], None);
        assert_eq!(plan(&a, &random, 1), Err(Unpunchable::BothSymmetric));
        assert_eq!(plan(&random, &a, 1), Err(Unpunchable::BothSymmetric));
        // 双方都有全局 IPv6 时，NAT 类型不再是障碍。
        let a6 = side(
            Nat::Symmetric,
            &["198.51.100.1:4000", "[2001:db8::1]:4000"],
            None,
        );
        let b6 = side(
            Nat::Symmetric,
            &["203.0.113.7:5000", "[2001:db8::2]:5000"],
            None,
        );
        let p = planned(&a6, &b6, 1);
        assert_eq!(
            (p.strategy, p.targets),
            (Strategy::Direct, vec![addr("[2001:db8::2]:5000")])
        );
    }

    #[test]
    fn no_candidates_is_reported_not_retried() {
        let a = side(Nat::Cone, &["198.51.100.1:4000"], None);
        assert_eq!(
            plan(&a, &side(Nat::Cone, &[], None), 1),
            Err(Unpunchable::NoCandidates)
        );
        // 对端只有 IPv6、本端没有 IPv6：没有可发的目标。
        let v6_only = side(Nat::Cone, &["[2001:db8::2]:5000"], None);
        assert_eq!(plan(&a, &v6_only, 1), Err(Unpunchable::NoCandidates));
    }

    #[test]
    fn target_count_is_bounded_and_port_zero_never_emitted() {
        let local = side(Nat::Cone, &["198.51.100.1:4000"], None);
        let many = (1..=200)
            .map(|i| format!("203.0.113.{}:65530", i % 250 + 1))
            .collect::<Vec<_>>();
        let refs = many.iter().map(String::as_str).collect::<Vec<_>>();
        for step in [Some(3), None] {
            let p = planned(&local, &side(Nat::Symmetric, &refs, step), 1);
            assert!(p.targets.len() <= MAX_TARGETS);
            assert!(p.targets.iter().all(|t| t.port() != 0));
        }
    }
}
