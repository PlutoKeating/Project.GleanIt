//! 把双方公钥与一轮会合的结果变成建连输入：角色、ICE 凭据与打洞目标。
//!
//! ICE 凭据只用来把报文归到正确的连接上，由双方设备公钥固定派生，不承担保密作用。
//! 对端身份由上层在连接建立后用设备签名确认。

use super::{
    conn::{Link, Pairing},
    punch::{self, Plan, Side, Strategy, Unpunchable},
};
use base64::{Engine, engine::general_purpose::STANDARD_NO_PAD};
use uuid::Uuid;

/// 生日打洞探测帧的轮次标签：由会合随机数与双方公钥派生，两端算出同一个值。
pub fn punch_tag(handshake_nonce: &Uuid, a: &[u8; 32], b: &[u8; 32]) -> [u8; 16] {
    let (low, high) = if a < b { (a, b) } else { (b, a) };
    let hash = blake3::Hasher::new_derive_key("gleanit punch tag v1")
        .update(handshake_nonce.as_bytes())
        .update(low)
        .update(high)
        .finalize();
    let mut tag = [0u8; 16];
    tag.copy_from_slice(&hash.as_bytes()[..16]);
    tag
}

/// 一轮会合里与建连有关的全部事实。两端各自持有镜像的一份。
#[derive(Clone, Debug)]
pub struct Meeting {
    pub local_key: [u8; 32],
    pub peer_key: [u8; 32],
    pub handshake_nonce: Uuid,
    pub local: Side,
    pub remote: Side,
}

/// 公钥字典序较小的一端做 ICE 控制方与 DTLS 主动方。
pub fn controlling(local_key: &[u8; 32], peer_key: &[u8; 32]) -> bool {
    local_key < peer_key
}

/// `owner` 面向 `other` 使用的 ICE 用户名片段与口令。对每一对设备固定，方向不同则不同。
///
/// 用户名片段以 `owner` 公钥的 Base64（43 个字符，无填充）开头，被动一端据此得知来者自称是谁，
/// 再做授权判定；其后的八位由双方公钥派生，使本端面向不同对端的片段互不相同。
/// 两段片段加分隔符共 103 个字符，在 STUN 用户名属性的 128 字符上限之内。
pub fn ice_credentials(owner: &[u8; 32], other: &[u8; 32]) -> (String, String) {
    let mut input = [0u8; 64];
    input[..32].copy_from_slice(owner);
    input[32..].copy_from_slice(other);
    let hex = blake3::Hasher::new_derive_key("gleanit ice credentials v1")
        .update(&input)
        .finalize()
        .to_hex();
    (
        format!("{}{}", STANDARD_NO_PAD.encode(owner), &hex[..8]),
        hex[16..64].to_owned(),
    )
}

/// 从用户名片段里取出它声称的设备公钥。格式不符时返回 `None`。
pub fn claimed_key(ufrag: &str) -> Option<[u8; 32]> {
    if ufrag.len() != 51 || !ufrag.is_ascii() {
        return None;
    }
    STANDARD_NO_PAD.decode(&ufrag[..43]).ok()?.try_into().ok()
}

/// 被动建连的判定：来者自称的公钥经 `permit` 认可，且两段用户名片段都与派生结果一致。
pub fn resolve(
    local_key: &[u8; 32],
    local_ufrag: &str,
    remote_ufrag: &str,
    permit: impl Fn(&[u8; 32]) -> bool,
) -> Option<Pairing> {
    let peer = claimed_key(remote_ufrag)?;
    if peer == *local_key || !permit(&peer) {
        return None;
    }
    let pairing = pairing(local_key, &peer);
    (pairing.local_ice.0 == local_ufrag && pairing.remote_ice.0 == remote_ufrag).then_some(pairing)
}

/// 本端与某个对端之间的固定建连参数。登记被动接入与主动建连都用它。
pub fn pairing(local_key: &[u8; 32], peer_key: &[u8; 32]) -> Pairing {
    Pairing {
        peer: *peer_key,
        controlling: controlling(local_key, peer_key),
        local_ice: ice_credentials(local_key, peer_key),
        remote_ice: ice_credentials(peer_key, local_key),
    }
}

/// 建连方式。
#[derive(Clone, Debug)]
pub enum Dial {
    /// 把目标地址交给连接做连通检查。
    Ice(Link),
    /// 一端对称且端口随机：先用探测帧找到一对可达地址，再交给连接。
    Birthday(Plan),
}

/// 由会合结果推出本端的建连方式。双方公钥相同（自连）按无候选处理。
pub fn dial(meeting: &Meeting) -> Result<Dial, Unpunchable> {
    if meeting.local_key == meeting.peer_key {
        return Err(Unpunchable::NoCandidates);
    }
    let plan = punch::plan(
        &meeting.local,
        &meeting.remote,
        meeting.handshake_nonce.as_u128(),
    )?;
    if plan.strategy == Strategy::Birthday {
        return Ok(Dial::Birthday(plan));
    }
    Ok(Dial::Ice(Link {
        pairing: pairing(&meeting.local_key, &meeting.peer_key),
        local_reflexive: meeting.local.candidates.clone(),
        remote_candidates: plan.targets,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{registry_witness::discovery::Nat, transport::conn::Transport};
    use std::{io, net::SocketAddr, time::Duration};

    fn side(nat: Nat, at: SocketAddr) -> Side {
        Side {
            nat,
            candidates: vec![at],
            port_step: None,
        }
    }

    #[test]
    fn credentials_are_fixed_per_ordered_pair_and_well_formed() {
        let (ufrag, pass) = ice_credentials(&[1; 32], &[2; 32]);
        assert_eq!((ufrag.len(), pass.len()), (51, 48));
        assert_eq!(claimed_key(&ufrag), Some([1; 32]));
        assert_eq!(claimed_key(&ufrag[1..]), None);
        // ICE 允许的字符：字母、数字、加号与斜杠。
        assert!(
            ufrag
                .chars()
                .chain(pass.chars())
                .all(|c| c.is_ascii_alphanumeric() || c == '+' || c == '/')
        );
        assert!(ufrag.len() * 2 < 128);
        // 方向不同、对端不同，凭据都不同；同一对设备每次相同。
        assert_ne!(ice_credentials(&[2; 32], &[1; 32]).0, ufrag);
        assert_ne!(ice_credentials(&[1; 32], &[3; 32]).0, ufrag);
        assert_eq!(ice_credentials(&[1; 32], &[2; 32]), (ufrag, pass));
    }

    #[test]
    fn pairings_mirror_each_other_and_exactly_one_side_controls() {
        let (mine, theirs) = (pairing(&[1; 32], &[2; 32]), pairing(&[2; 32], &[1; 32]));
        assert_eq!(
            (&mine.local_ice, &mine.remote_ice),
            (&theirs.remote_ice, &theirs.local_ice)
        );
        assert!(mine.controlling && !theirs.controlling);
        assert_eq!((mine.peer, theirs.peer), ([2; 32], [1; 32]));
    }

    #[test]
    fn passive_resolution_needs_a_permitted_claim_and_matching_fragments() {
        let (me, peer) = ([1u8; 32], [2u8; 32]);
        let theirs = pairing(&peer, &me);
        let (local, remote) = (&theirs.remote_ice.0, &theirs.local_ice.0);
        assert_eq!(
            resolve(&me, local, remote, |_| true),
            Some(pairing(&me, &peer))
        );
        assert_eq!(resolve(&me, local, remote, |_| false), None);
        // 自称是本机、片段不是为本机派生的、片段被截断：都不认可。
        assert_eq!(resolve(&me, local, local, |_| true), None);
        let for_other = pairing(&peer, &[3; 32]).local_ice.0;
        assert_eq!(resolve(&me, local, &for_other, |_| true), None);
        assert_eq!(resolve(&me, local, &remote[..50], |_| true), None);
    }

    #[test]
    fn self_dial_is_refused() {
        let at = SocketAddr::from(([203, 0, 113, 7], 4000));
        let me = Meeting {
            local_key: [1; 32],
            peer_key: [1; 32],
            handshake_nonce: Uuid::from_u128(1),
            local: side(Nat::Cone, at),
            remote: side(Nat::Cone, at),
        };
        assert!(matches!(dial(&me), Err(Unpunchable::NoCandidates)));
    }

    #[test]
    fn a_random_symmetric_side_is_routed_to_the_birthday_phase_with_a_shared_tag() {
        let cone = side(Nat::Cone, SocketAddr::from(([198, 51, 100, 1], 4000)));
        let random = side(Nat::Symmetric, SocketAddr::from(([203, 0, 113, 7], 5000)));
        let meeting = |local_key, peer_key, local: &Side, remote: &Side| Meeting {
            local_key,
            peer_key,
            handshake_nonce: Uuid::from_u128(1),
            local: local.clone(),
            remote: remote.clone(),
        };
        let opener = dial(&meeting([1; 32], [2; 32], &random, &cone));
        let prober = dial(&meeting([2; 32], [1; 32], &cone, &random));
        assert!(matches!(opener, Ok(Dial::Birthday(p)) if p.extra_local_sockets > 0));
        assert!(matches!(prober, Ok(Dial::Birthday(p)) if p.extra_local_sockets == 0));
        let nonce = Uuid::from_u128(1);
        assert_eq!(
            punch_tag(&nonce, &[1; 32], &[2; 32]),
            punch_tag(&nonce, &[2; 32], &[1; 32])
        );
        assert_ne!(
            punch_tag(&nonce, &[1; 32], &[2; 32]),
            punch_tag(&Uuid::from_u128(2), &[1; 32], &[2; 32])
        );
        // 两端都对称且随机：没有计划，由调用方按“无法直连”处理。
        assert!(matches!(
            dial(&meeting([1; 32], [2; 32], &random, &random)),
            Err(Unpunchable::BothSymmetric)
        ));
    }

    /// 两端只共享公钥与会合给出的候选，各自独立推出镜像的建连输入并连通。
    #[tokio::test]
    async fn mirrored_meetings_connect_over_loopback() -> io::Result<()> {
        let none: crate::transport::conn::Resolver = std::sync::Arc::new(|_, _| None);
        let a = Transport::bind(SocketAddr::from(([127, 0, 0, 1], 0)), none.clone()).await?;
        let b = Transport::bind(SocketAddr::from(([127, 0, 0, 1], 0)), none).await?;
        let (ka, kb) = ([3u8; 32], [9u8; 32]);
        let meeting = |local_key, peer_key, me: &Transport, peer: &Transport| Meeting {
            local_key,
            peer_key,
            handshake_nonce: Uuid::from_u128(0x1234),
            local: side(Nat::Open, me.local_addr()),
            remote: side(Nat::Open, peer.local_addr()),
        };
        let link = |m: Meeting| match dial(&m) {
            Ok(Dial::Ice(link)) => Ok(link),
            _ => Err(io::Error::other("expected an ICE dial")),
        };
        let (la, lb) = (
            link(meeting(ka, kb, &a, &b))?,
            link(meeting(kb, ka, &b, &a))?,
        );
        let wait = Duration::from_secs(20);
        let (ca, cb) = tokio::join!(a.connect(la, wait), b.connect(lb, wait));
        let (ca, cb) = (ca?, cb?);
        assert_eq!((ca.peer(), cb.peer()), (kb, ka));
        let (mut send, _recv) = cb.open_bi("gleanit/meet").await?;
        send.write_all(b"hello").await?;
        send.finish().await?;
        let (label, _send, mut recv) = ca.accept_bi().await?;
        assert_eq!(
            (label.as_str(), recv.read_to_end(16).await?),
            ("gleanit/meet", b"hello".to_vec())
        );
        Ok(())
    }
}
