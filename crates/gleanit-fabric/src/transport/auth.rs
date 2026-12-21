//! 连接内的设备身份确认。
//!
//! 连接层不比对证书指纹，握手完成时对端还只是“自称”某台设备。这里要求双方各用设备
//! Ed25519 密钥对同一份绑定内容签名：双方公钥加上握手两端实际使用的证书指纹。
//! 中间人与两端分别握手时，两端看到的指纹对不一致，谁的签名都通不过对方的验证。
//! 通过之前，连接上的其他流一律不得交给上层。

use super::conn::{Connection, RecvStream, SendStream};
use ed25519_dalek::{Signature, VerifyingKey};
use std::{io, time::Duration};

/// 身份确认使用的流标签。控制方打开，被控方接受。
pub const LABEL: &str = "/gleanit/transport/auth/1";
const DOMAIN: &[u8] = b"gleanit/dtls-binding/v1";

fn denied(reason: &str) -> io::Error {
    io::Error::new(io::ErrorKind::PermissionDenied, reason.to_owned())
}

/// `signer` 对这条连接的声明：我是 `signer`，在与 `verifier` 通话，
/// 我这一侧的证书指纹是 `signer_fp`，我看到的对端指纹是 `verifier_fp`。
fn binding(
    signer: &[u8; 32],
    verifier: &[u8; 32],
    signer_fp: &[u8; 32],
    verifier_fp: &[u8; 32],
) -> Vec<u8> {
    [DOMAIN, signer, verifier, signer_fp, verifier_fp].concat()
}

async fn exchange(
    send: &mut SendStream,
    recv: &mut RecvStream,
    mine: &[u8; 64],
    send_first: bool,
) -> io::Result<[u8; 64]> {
    let mut theirs = [0u8; 64];
    if send_first {
        send.write_all(mine).await?;
        recv.read_exact(&mut theirs).await?;
    } else {
        recv.read_exact(&mut theirs).await?;
        send.write_all(mine).await?;
    }
    // 双方的签名都已读到，交换即告完成；对端此时可能已经放手，结束标记送不到不算失败。
    let _ = send.finish().await;
    Ok(theirs)
}

/// 确认对端持有 `conn.peer()` 对应的私钥，并向对端证明本端持有 `local_key` 的私钥。
///
/// `sign` 用本设备密钥对给定字节签名。失败或超时时关闭连接并返回错误。
pub async fn authenticate(
    conn: &Connection,
    local_key: [u8; 32],
    sign: impl FnOnce(&[u8]) -> io::Result<[u8; 64]>,
    timeout: Duration,
) -> io::Result<()> {
    let peer = conn.peer();
    let (local_fp, remote_fp) = conn.fingerprints();
    let outcome = async {
        if peer == local_key {
            return Err(denied("self connection"));
        }
        let mine = sign(&binding(&local_key, &peer, &local_fp, &remote_fp))?;
        // 与连接层的角色一致：公钥较小的一端打开流并先发。
        let opener = local_key < peer;
        let (mut send, mut recv) = if opener {
            conn.open_bi(LABEL).await?
        } else {
            let (label, send, recv) = conn.accept_bi().await?;
            if label != LABEL {
                return Err(denied("stream before authentication"));
            }
            (send, recv)
        };
        let theirs = exchange(&mut send, &mut recv, &mine, opener).await?;
        let key = VerifyingKey::from_bytes(&peer).map_err(|_| denied("invalid peer key"))?;
        key.verify_strict(
            &binding(&peer, &local_key, &remote_fp, &local_fp),
            &Signature::from_bytes(&theirs),
        )
        .map_err(|_| denied("peer identity not proven"))
    };
    let result = match tokio::time::timeout(timeout, outcome).await {
        Ok(result) => result,
        Err(_) => Err(io::ErrorKind::TimedOut.into()),
    };
    if let Err(e) = &result {
        conn.close(&format!("authentication failed: {e}"));
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transport::{
        conn::{Link, Transport},
        meet,
    };
    use ed25519_dalek::{Signer, SigningKey};
    use std::net::SocketAddr;

    const WAIT: Duration = Duration::from_secs(20);

    fn key(seed: u8) -> SigningKey {
        SigningKey::from_bytes(&[seed; 32])
    }

    fn public(k: &SigningKey) -> [u8; 32] {
        k.verifying_key().to_bytes()
    }

    fn signer(k: &SigningKey) -> impl FnOnce(&[u8]) -> io::Result<[u8; 64]> + '_ {
        move |msg| Ok(k.sign(msg).to_bytes())
    }

    /// 以 `me` 的身份绑定，认可任何自称的公钥；身份是否属实由 `authenticate` 判定。
    async fn bind(me: [u8; 32]) -> io::Result<Transport> {
        let resolver: crate::transport::conn::Resolver =
            std::sync::Arc::new(move |local, remote| meet::resolve(&me, local, remote, |_| true));
        Transport::bind(SocketAddr::from(([127, 0, 0, 1], 0)), resolver).await
    }

    /// 两端在建连参数里各自自称的公钥是 `a_claims` 与 `b_claims`。
    async fn connect(
        a_claims: [u8; 32],
        b_claims: [u8; 32],
    ) -> io::Result<(Connection, Connection)> {
        let (a, b) = (bind(a_claims).await?, bind(b_claims).await?);
        let link = Link {
            pairing: meet::pairing(&a_claims, &b_claims),
            local_reflexive: Vec::new(),
            remote_candidates: vec![b.local_addr()],
        };
        let (ca, cb) = tokio::join!(a.connect(link, WAIT), b.accept());
        Ok((ca?, cb.ok_or_else(|| io::Error::other("no inbound"))?))
    }

    #[test]
    fn binding_is_directional_and_covers_both_certificates() {
        let (a, b, fa, fb) = ([1; 32], [2; 32], [3; 32], [4; 32]);
        let base = binding(&a, &b, &fa, &fb);
        assert_ne!(base, binding(&b, &a, &fb, &fa));
        assert_ne!(base, binding(&a, &b, &fb, &fa));
        assert_ne!(base, binding(&a, &b, &fa, &[5; 32]));
        assert_ne!(base, binding(&a, &[6; 32], &fa, &fb));
    }

    #[tokio::test]
    async fn both_sides_prove_their_device_keys() -> io::Result<()> {
        let (ka, kb) = (key(1), key(2));
        let (ca, cb) = connect(public(&ka), public(&kb)).await?;
        let (ra, rb) = tokio::join!(
            authenticate(&ca, public(&ka), signer(&ka), WAIT),
            authenticate(&cb, public(&kb), signer(&kb), WAIT)
        );
        ra?;
        rb?;
        // 确认之后连接照常可用。
        let (mut send, _recv) = ca.open_bi("after-auth").await?;
        send.write_all(b"x").await?;
        send.finish().await?;
        let (label, _send, mut recv) = cb.accept_bi().await?;
        assert_eq!(
            (label.as_str(), recv.read_to_end(4).await?),
            ("after-auth", b"x".to_vec())
        );
        Ok(())
    }

    /// 冒充者知道被冒充设备的公钥（因而算得出连接参数），但没有它的私钥。
    #[tokio::test]
    async fn an_impostor_without_the_private_key_is_rejected() -> io::Result<()> {
        let (ka, kb, intruder) = (key(1), key(2), key(9));
        let (ca, cb) = connect(public(&ka), public(&kb)).await?;
        let (ra, rb) = tokio::join!(
            authenticate(&ca, public(&ka), signer(&ka), WAIT),
            // b 这一端由冒充者操作：自称 kb，用自己的密钥签名。
            authenticate(&cb, public(&kb), signer(&intruder), WAIT)
        );
        assert_eq!(
            ra.err().map(|e| e.kind()),
            Some(io::ErrorKind::PermissionDenied)
        );
        // 被拒后连接已关闭，冒充的一端拿不到任何后续流。
        drop(rb);
        assert!(tokio::time::timeout(WAIT, ca.closed()).await.is_ok());
        assert!(tokio::time::timeout(WAIT, cb.closed()).await.is_ok());
        Ok(())
    }

    /// 对端在身份确认之前抢先打开别的流：被控方拒绝并断开。
    #[tokio::test]
    async fn a_stream_before_authentication_is_refused() -> io::Result<()> {
        let (ka, kb) = (key(1), key(2));
        // 让 kb 成为被控方（等待对方打开认证流）的那一端。
        let (low, high) = if public(&ka) < public(&kb) {
            (ka, kb)
        } else {
            (kb, ka)
        };
        let (c_low, c_high) = connect(public(&low), public(&high)).await?;
        let (mut send, _recv) = c_low.open_bi("/gleanit/early").await?;
        send.write_all(b"too soon").await?;
        let err = authenticate(&c_high, public(&high), signer(&high), WAIT)
            .await
            .err();
        assert_eq!(err.map(|e| e.kind()), Some(io::ErrorKind::PermissionDenied));
        assert!(tokio::time::timeout(WAIT, c_high.closed()).await.is_ok());
        Ok(())
    }

    #[tokio::test]
    async fn a_silent_peer_times_out_and_the_connection_closes() -> io::Result<()> {
        let (ka, kb) = (key(1), key(2));
        let (ca, _cb) = connect(public(&ka), public(&kb)).await?;
        let err = authenticate(&ca, public(&ka), signer(&ka), Duration::from_millis(600))
            .await
            .err();
        assert_eq!(err.map(|e| e.kind()), Some(io::ErrorKind::TimedOut));
        assert!(tokio::time::timeout(WAIT, ca.closed()).await.is_ok());
        Ok(())
    }
}
