//! 与产品往来的信封（`causally.vault.v1` 的小对象信封）与配对标记。
//!
//! 正文用一次性的 AES-256-GCM 钥匙封，钥匙再用 HPKE（P-256）封给每个收件人；位置写进附加数据，
//! 挪到别处就打不开。GleanIt 是产品的「读者」：自己生成一对 P-256 钥匙，与设备之间用的 X-Wing 分开。

use aes_gcm::aead::{Aead, KeyInit, Payload};
use aes_gcm::{Aes256Gcm, Nonce};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use hmac::{Hmac, Mac};
use hpke::aead::AesGcm256;
use hpke::kdf::HkdfSha256;
use hpke::kem::DhP256HkdfSha256;
use hpke::{Deserializable, Kem, OpModeR, OpModeS, Serializable};
use rand_core::{OsRng, RngCore};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

/// P-256 公钥未压缩时的长度。
pub const PRODUCT_PUBLIC_LEN: usize = 65;
type Dek = Zeroizing<[u8; 32]>;
type Private = <DhP256HkdfSha256 as Kem>::PrivateKey;
type Public = <DhP256HkdfSha256 as Kem>::PublicKey;
type Encapped = <DhP256HkdfSha256 as Kem>::EncappedKey;

/// 打不开的原因，名字与规格一致。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EnvelopeError {
    UnsupportedSuite,
    Tampered,
    Misplaced,
    WrongKey,
    BadRequest,
}

impl EnvelopeError {
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::UnsupportedSuite => "unsupported_suite",
            Self::Tampered => "tampered",
            Self::Misplaced => "misplaced",
            Self::WrongKey => "wrong_key",
            Self::BadRequest => "bad_request",
        }
    }
}

impl std::fmt::Display for EnvelopeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.name())
    }
}
impl std::error::Error for EnvelopeError {}

type Outcome<T> = std::result::Result<T, EnvelopeError>;

fn b64(bytes: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(bytes)
}

fn unb64<const N: usize>(text: &str) -> Option<[u8; N]> {
    URL_SAFE_NO_PAD.decode(text).ok()?.try_into().ok()
}

/// 公钥的 16 字节编号。
#[must_use]
pub fn product_key_id(public: &[u8; PRODUCT_PUBLIC_LEN]) -> String {
    b64(&Sha256::digest(public)[..16])
}

/// 读者自己的一对钥匙。
pub struct ReaderKey {
    private: Private,
    public: [u8; PRODUCT_PUBLIC_LEN],
}

impl ReaderKey {
    #[must_use]
    pub fn generate() -> Self {
        let mut seed = Zeroizing::new([0u8; 32]);
        OsRng.fill_bytes(&mut seed[..]);
        Self::derive(&seed[..])
    }

    /// RFC 9180 的 `DeriveKeyPair`。
    #[must_use]
    pub fn derive(seed: &[u8]) -> Self {
        let (private, public) = DhP256HkdfSha256::derive_keypair(seed);
        Self {
            private,
            public: public.to_bytes().into(),
        }
    }

    #[must_use]
    pub fn from_secret(secret: &[u8]) -> Option<Self> {
        let private = Private::from_bytes(secret).ok()?;
        let public = DhP256HkdfSha256::sk_to_pk(&private).to_bytes().into();
        Some(Self { private, public })
    }

    #[must_use]
    pub fn secret(&self) -> Zeroizing<Vec<u8>> {
        Zeroizing::new(self.private.to_bytes().to_vec())
    }

    #[must_use]
    pub const fn public(&self) -> &[u8; PRODUCT_PUBLIC_LEN] {
        &self.public
    }
}

#[derive(Serialize, Deserialize)]
struct Recipient {
    k: String,
    e: String,
    w: String,
}

#[derive(Serialize, Deserialize)]
struct Envelope {
    v: u64,
    s: u64,
    o: String,
    to: Vec<Recipient>,
    n: String,
    c: String,
}

fn info(place: &str) -> Vec<u8> {
    [b"causally-vault/1|dek|", place.as_bytes()].concat()
}

fn aad(place: &str) -> Vec<u8> {
    [b"causally-vault/1|obj|", place.as_bytes()].concat()
}

fn place_ok(place: &str) -> bool {
    !place.is_empty() && !place.contains('|')
}

/// 看起来是不是信封：有 `to` 与 `c`。只用来分辨对方给的是密文还是明文，真假由打开时核对。
#[must_use]
pub fn looks_sealed(value: &serde_json::Value) -> bool {
    value.get("to").is_some_and(serde_json::Value::is_array)
        && value.get("c").is_some_and(serde_json::Value::is_string)
}

/// 封给几把公钥。
pub fn seal_envelope(
    place: &str,
    plaintext: &[u8],
    to: &[[u8; PRODUCT_PUBLIC_LEN]],
) -> Outcome<String> {
    if !place_ok(place) || to.is_empty() {
        return Err(EnvelopeError::BadRequest);
    }
    let mut dek: Dek = Zeroizing::new([0; 32]);
    OsRng.fill_bytes(&mut dek[..]);
    let mut nonce = [0u8; 12];
    OsRng.fill_bytes(&mut nonce);
    let recipients = to
        .iter()
        .map(|public| {
            let key = Public::from_bytes(public).map_err(|_| EnvelopeError::BadRequest)?;
            let (encapped, wrapped) =
                hpke::single_shot_seal::<AesGcm256, HkdfSha256, DhP256HkdfSha256>(
                    &OpModeS::Base,
                    &key,
                    &info(place),
                    &dek[..],
                    &[],
                )
                .map_err(|_| EnvelopeError::BadRequest)?;
            Ok(Recipient {
                k: product_key_id(public),
                e: b64(&encapped.to_bytes()),
                w: b64(&wrapped),
            })
        })
        .collect::<Outcome<Vec<_>>>()?;
    let body = Aes256Gcm::new((&*dek).into())
        .encrypt(
            &Nonce::from(nonce),
            Payload {
                msg: plaintext,
                aad: &aad(place),
            },
        )
        .map_err(|_| EnvelopeError::BadRequest)?;
    serde_json::to_string(&Envelope {
        v: 1,
        s: 1,
        o: place.into(),
        to: recipients,
        n: b64(&nonce),
        c: b64(&body),
    })
    .map_err(|_| EnvelopeError::BadRequest)
}

struct Parsed {
    recipients: Vec<([u8; 16], [u8; PRODUCT_PUBLIC_LEN], [u8; 48])>,
    nonce: [u8; 12],
    body: Vec<u8>,
}

/// 检查次序：`v` → 其余结构 → 套件 → 位置。
fn parse(place: &str, bytes: &[u8]) -> Outcome<Parsed> {
    #[derive(Deserialize)]
    struct Version {
        v: serde_json::Number,
    }
    let Version { v } = serde_json::from_slice(bytes).map_err(|_| EnvelopeError::Tampered)?;
    if v.is_f64() {
        return Err(EnvelopeError::Tampered);
    }
    if v.as_u64() != Some(1) {
        return Err(EnvelopeError::UnsupportedSuite);
    }
    let envelope: Envelope = serde_json::from_slice(bytes).map_err(|_| EnvelopeError::Tampered)?;
    let parts = || {
        let recipients = envelope
            .to
            .iter()
            .map(|r| Some((unb64(&r.k)?, unb64(&r.e)?, unb64(&r.w)?)))
            .collect::<Option<Vec<_>>>()?;
        let nonce = unb64(&envelope.n)?;
        let body = URL_SAFE_NO_PAD.decode(&envelope.c).ok()?;
        (place_ok(&envelope.o) && body.len() >= 16).then_some(Parsed {
            recipients,
            nonce,
            body,
        })
    };
    let parsed = parts().ok_or(EnvelopeError::Tampered)?;
    if envelope.s != 1 {
        return Err(EnvelopeError::UnsupportedSuite);
    }
    if envelope.o != place {
        return Err(EnvelopeError::Misplaced);
    }
    Ok(parsed)
}

/// 用自己的钥匙打开。`place` 由调用方按信封所在的位置算出。
pub fn open_envelope(
    key: &ReaderKey,
    place: &str,
    envelope: &[u8],
) -> Outcome<Zeroizing<Vec<u8>>> {
    let parsed = parse(place, envelope)?;
    let own = &Sha256::digest(key.public)[..16];
    let (_, encapped, wrapped) = parsed
        .recipients
        .iter()
        .find(|(id, ..)| id == own)
        .ok_or(EnvelopeError::WrongKey)?;
    let encapped = Encapped::from_bytes(encapped).map_err(|_| EnvelopeError::WrongKey)?;
    let dek = Zeroizing::new(
        hpke::single_shot_open::<AesGcm256, HkdfSha256, DhP256HkdfSha256>(
            &OpModeR::Base,
            &key.private,
            &encapped,
            &info(place),
            wrapped,
            &[],
        )
        .map_err(|_| EnvelopeError::WrongKey)?,
    );
    Aes256Gcm::new_from_slice(&dek)
        .map_err(|_| EnvelopeError::WrongKey)?
        .decrypt(
            &Nonce::from(parsed.nonce),
            Payload {
                msg: &parsed.body,
                aad: &aad(place),
            },
        )
        .map(Zeroizing::new)
        .map_err(|_| EnvelopeError::Tampered)
}

/// 配对时交给用户自己那台产品设备的口信：读者公钥的摘要与一次性的秘密。只经浏览器网址的 # 片段传，云端看不到。
#[must_use]
pub fn pairing_note(public: &[u8; PRODUCT_PUBLIC_LEN], secret: &[u8; 16]) -> String {
    format!("{}.{}", b64(&Sha256::digest(public)), b64(secret))
}

fn pairing_mac(
    product: &str,
    secret: &[u8; 16],
    reader: &[u8; PRODUCT_PUBLIC_LEN],
    library: &[u8; PRODUCT_PUBLIC_LEN],
) -> Option<Hmac<Sha256>> {
    let mut mac = <Hmac<Sha256> as Mac>::new_from_slice(secret).ok()?;
    mac.update(format!("gleanit-reader/1|{product}|").as_bytes());
    mac.update(reader);
    mac.update(library);
    Some(mac)
}

/// 产品设备同意时算出的标记，证明这把库公钥出自看过口信的那台设备。
#[must_use]
pub fn pairing_tag(
    product: &str,
    secret: &[u8; 16],
    reader: &[u8; PRODUCT_PUBLIC_LEN],
    library: &[u8; PRODUCT_PUBLIC_LEN],
) -> String {
    pairing_mac(product, secret, reader, library)
        .map(|mac| b64(&mac.finalize().into_bytes()))
        .unwrap_or_default()
}

/// 核对标记；对不上就不认这把库公钥。
#[must_use]
pub fn pairing_tag_ok(
    product: &str,
    secret: &[u8; 16],
    reader: &[u8; PRODUCT_PUBLIC_LEN],
    library: &[u8; PRODUCT_PUBLIC_LEN],
    tag: &str,
) -> bool {
    let Some(tag) = unb64::<32>(tag) else {
        return false;
    };
    Public::from_bytes(library).is_ok()
        && pairing_mac(product, secret, reader, library)
            .is_some_and(|mac| mac.verify_slice(&tag).is_ok())
}

/// 收产品送来的公钥（base64url，65 字节）。
#[must_use]
pub fn product_public(text: &str) -> Option<[u8; PRODUCT_PUBLIC_LEN]> {
    let bytes = unb64(text)?;
    Public::from_bytes(&bytes).ok()?;
    Some(bytes)
}

/// 送出去的公钥写法。
#[must_use]
pub fn product_public_text(public: &[u8; PRODUCT_PUBLIC_LEN]) -> String {
    b64(public)
}
