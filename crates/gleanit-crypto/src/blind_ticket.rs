//! 盲化票据：RFC 9497 VOPRF（ristretto255-SHA512，模式 0x01）的客户端一半。
//!
//! 设备把随机数盲化后请云端盖章，拆掉盲化得到票面。云端以后验得出章是真的，
//! 认不出它是给谁盖的；盖章时附的证明保证用的是公开的那一把钥匙，不能单独换一把来认人。

use curve25519_dalek::ristretto::{CompressedRistretto, RistrettoPoint};
use curve25519_dalek::scalar::Scalar;
use curve25519_dalek::traits::IsIdentity;
use gleanit_types::{GleanItError, Result};
use rand_core::{OsRng, RngCore};
use sha2::{Digest, Sha512};

const CONTEXT: &[u8] = b"OPRFV1-\x01-ristretto255-SHA512";

/// 一张还没拆盲的票。`blind` 与 `input` 只留在本机。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BlindTicket {
    pub input: [u8; 32],
    pub blind: [u8; 32],
    pub blinded: [u8; 32],
}

fn invalid() -> GleanItError {
    GleanItError::IntegrityViolation {
        detail: String::from("评分票据的章不对：不是公开的那把钥匙盖的。"),
    }
}

/// RFC 9380 的 `expand_message_xmd`，SHA-512，取 64 字节。
fn expand(message: &[&[u8]], label: &[u8]) -> [u8; 64] {
    let dst_len = [u8::try_from(label.len() + CONTEXT.len()).unwrap_or(u8::MAX)];
    let mut hash = Sha512::new();
    hash.update([0_u8; 128]);
    for part in message {
        hash.update(part);
    }
    hash.update([0, 64, 0]);
    let first = hash
        .chain_update(label)
        .chain_update(CONTEXT)
        .chain_update(dst_len)
        .finalize();
    Sha512::new()
        .chain_update(first)
        .chain_update([1])
        .chain_update(label)
        .chain_update(CONTEXT)
        .chain_update(dst_len)
        .finalize()
        .into()
}

fn size(part: &[u8]) -> [u8; 2] {
    u16::try_from(part.len()).unwrap_or(u16::MAX).to_be_bytes()
}

fn to_scalar(parts: &[&[u8]], suffix: &[u8]) -> Scalar {
    let mut message = Vec::new();
    for part in parts {
        message.extend_from_slice(&size(part));
        message.extend_from_slice(part);
    }
    message.extend_from_slice(suffix);
    Scalar::from_bytes_mod_order_wide(&expand(&[&message], b"HashToScalar-"))
}

fn point(raw: &[u8; 32]) -> Result<RistrettoPoint> {
    CompressedRistretto(*raw)
        .decompress()
        .filter(|point| !point.is_identity())
        .ok_or_else(invalid)
}

fn blind_with(input: [u8; 32], blind: Scalar) -> BlindTicket {
    let hashed = RistrettoPoint::from_uniform_bytes(&expand(&[&input], b"HashToGroup-"));
    BlindTicket {
        input,
        blind: blind.to_bytes(),
        blinded: (hashed * blind).compress().to_bytes(),
    }
}

/// 新开一张。
#[must_use]
pub fn new_ticket() -> BlindTicket {
    let mut input = [0_u8; 32];
    OsRng.fill_bytes(&mut input);
    let mut wide = [0_u8; 64];
    OsRng.fill_bytes(&mut wide);
    blind_with(input, Scalar::from_bytes_mod_order_wide(&wide))
}

/// 核对盖章用的钥匙，拆盲，得到票面。
pub fn unblind(
    ticket: &BlindTicket,
    evaluated: &[u8; 32],
    proof: &[u8; 64],
    public_key: &[u8; 32],
) -> Result<[u8; 64]> {
    let (stamped, key, blinded) = (
        point(evaluated)?,
        point(public_key)?,
        point(&ticket.blinded)?,
    );
    let scalar = |raw: &[u8]| -> Result<Scalar> {
        let raw: [u8; 32] = raw.try_into().map_err(|_| invalid())?;
        Option::from(Scalar::from_canonical_bytes(raw)).ok_or_else(invalid)
    };
    let (c, s) = (scalar(&proof[..32])?, scalar(&proof[32..])?);

    let seed = Sha512::new()
        .chain_update(size(public_key))
        .chain_update(public_key)
        .chain_update(
            u16::try_from(5 + CONTEXT.len())
                .unwrap_or(u16::MAX)
                .to_be_bytes(),
        )
        .chain_update(b"Seed-")
        .chain_update(CONTEXT)
        .finalize();
    let mut composite = Vec::new();
    composite.extend_from_slice(&size(&seed));
    composite.extend_from_slice(&seed);
    composite.extend_from_slice(&[0, 0]);
    for part in [&ticket.blinded, evaluated] {
        composite.extend_from_slice(&size(part));
        composite.extend_from_slice(part);
    }
    composite.extend_from_slice(b"Composite");
    let d = Scalar::from_bytes_mod_order_wide(&expand(&[&composite], b"HashToScalar-"));
    let (m, z) = (blinded * d, stamped * d);
    let t2 = RistrettoPoint::mul_base(&s) + key * c;
    let t3 = m * s + z * c;
    let bytes = |point: RistrettoPoint| point.compress().to_bytes();
    let again = to_scalar(
        &[public_key, &bytes(m), &bytes(z), &bytes(t2), &bytes(t3)],
        b"Challenge",
    );
    if again != c {
        return Err(invalid());
    }
    let blind = scalar(&ticket.blind)?;
    let clear = bytes(stamped * blind.invert());
    Ok(Sha512::new()
        .chain_update(size(&ticket.input))
        .chain_update(ticket.input)
        .chain_update(size(&clear))
        .chain_update(clear)
        .chain_update(b"Finalize")
        .finalize()
        .into())
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::*;
    use crate::{hex_decode, hex_encode};

    fn bytes(value: &serde_json::Value) -> Vec<u8> {
        hex_decode("vector", value.as_str().unwrap()).unwrap()
    }

    /// RFC 的输入长短不一，这里只核对盲化、证明与拆盲；票面的哈希按同一算法另算。
    #[test]
    fn matches_the_published_vectors() {
        let vectors: serde_json::Value = serde_json::from_str(include_str!(
            "../../../spec/vectors/voprf_ristretto255.json"
        ))
        .unwrap();
        let public: [u8; 32] = bytes(&vectors["public_key"]).try_into().unwrap();
        for case in vectors["cases"].as_array().unwrap() {
            let input = bytes(&case["input"]);
            let blind =
                Scalar::from_canonical_bytes(bytes(&case["blind"]).try_into().unwrap()).unwrap();
            let hashed = RistrettoPoint::from_uniform_bytes(&expand(&[&input], b"HashToGroup-"));
            let blinded = (hashed * blind).compress().to_bytes();
            assert_eq!(hex_encode(&blinded), case["blinded"].as_str().unwrap());
            let ticket = BlindTicket {
                input: [0; 32],
                blind: blind.to_bytes(),
                blinded,
            };
            let evaluated: [u8; 32] = bytes(&case["evaluated"]).try_into().unwrap();
            let proof: [u8; 64] = bytes(&case["proof"]).try_into().unwrap();
            unblind(&ticket, &evaluated, &proof, &public).unwrap();

            let clear = (point(&evaluated).unwrap() * blind.invert()).compress();
            let output = Sha512::new()
                .chain_update(size(&input))
                .chain_update(&input)
                .chain_update(size(clear.as_bytes()))
                .chain_update(clear.as_bytes())
                .chain_update(b"Finalize")
                .finalize();
            assert_eq!(hex_encode(&output), case["output"].as_str().unwrap());

            let mut forged = proof;
            forged[0] ^= 1;
            assert!(unblind(&ticket, &evaluated, &forged, &public).is_err());
            let other = RistrettoPoint::mul_base(&Scalar::from(7_u8)).compress();
            assert!(unblind(&ticket, &evaluated, &proof, other.as_bytes()).is_err());
        }
    }

    #[test]
    fn two_tickets_never_look_alike() {
        assert_ne!(new_ticket().blinded, new_ticket().blinded);
    }
}
