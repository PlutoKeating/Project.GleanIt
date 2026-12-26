//! 与产品往来的信封（`causally.vault.v1` 的小对象信封），以及读者怎样认准库公钥（同一规格 4.3）。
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
            let (encapped, wrapped) = hpke::single_shot_seal::<
                AesGcm256,
                HkdfSha256,
                DhP256HkdfSha256,
            >(
                &OpModeS::Base, &key, &info(place), &dek[..], &[]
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
pub fn open_envelope(key: &ReaderKey, place: &str, envelope: &[u8]) -> Outcome<Zeroizing<Vec<u8>>> {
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

type Tag = Hmac<Sha256>;

/// 读者认准的那把库公钥：用户核对过一次，以后只封给它。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LibraryPin {
    /// 用户在账号服务里的编号，用读者自己登录得到的那一个。
    pub sub: String,
    pub product: String,
    #[serde(rename = "gen")]
    pub generation: u64,
    #[serde(rename = "pub", with = "public_text")]
    pub library: [u8; PRODUCT_PUBLIC_LEN],
}

mod public_text {
    use super::{PRODUCT_PUBLIC_LEN, product_public, product_public_text};
    use serde::{Deserialize, Deserializer, Serializer, de::Error as _};

    pub(super) fn serialize<S: Serializer>(
        key: &[u8; PRODUCT_PUBLIC_LEN],
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&product_public_text(key))
    }

    pub(super) fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<[u8; PRODUCT_PUBLIC_LEN], D::Error> {
        product_public(&String::deserialize(deserializer)?)
            .ok_or_else(|| D::Error::custom("not a P-256 public key"))
    }
}

/// 换代时做换代的设备留给读者的一条：第 `gen` 代的库私钥作证，下一代是哪一把。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NextLibrary {
    #[serde(rename = "gen")]
    pub generation: u64,
    pub e: String,
    pub w: String,
}

/// 跟不上去的原因。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FollowError {
    /// 停写，并把「已停」存在本机，请用户重新接。
    Tampered,
    /// 对方给的比手里的旧：这次不写，下次再取。
    RolledBack,
}

impl FollowError {
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Tampered => "directory_tampered",
            Self::RolledBack => "directory_rolled_back",
        }
    }
}

impl std::fmt::Display for FollowError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.name())
    }
}
impl std::error::Error for FollowError {}

impl LibraryPin {
    fn mac(&self, key: &[u8], prefix: &str, reader: &[u8; PRODUCT_PUBLIC_LEN]) -> Option<Tag> {
        let mut mac = <Tag as Mac>::new_from_slice(key).ok()?;
        let Self {
            sub,
            product,
            generation,
            library,
        } = self;
        mac.update(format!("{prefix}|{sub}|{product}|{generation}|").as_bytes());
        mac.update(reader);
        mac.update(library);
        Some(mac)
    }

    /// 两边屏幕上的六位数。一样，才说明两边看到的是同一把读者公钥与同一把库公钥。
    #[must_use]
    pub fn short_code(
        &self,
        reader: &[u8; PRODUCT_PUBLIC_LEN],
        a: &[u8; 32],
        b: &[u8; 32],
    ) -> Option<String> {
        let digest = self
            .mac(&[&a[..], &b[..]].concat(), "sas/reader/1", reader)?
            .finalize()
            .into_bytes();
        let head = u32::from_be_bytes(digest[..4].try_into().ok()?);
        Some(format!("{:06}", head % 1_000_000))
    }

    /// 扫码放行时设备给出的标记。
    #[must_use]
    pub fn scan_tag(&self, secret: &[u8; 32], reader: &[u8; PRODUCT_PUBLIC_LEN]) -> Option<String> {
        self.mac(secret, "reader/1", reader)
            .map(|mac| b64(&mac.finalize().into_bytes()))
    }

    #[must_use]
    pub fn scan_tag_ok(
        &self,
        secret: &[u8; 32],
        reader: &[u8; PRODUCT_PUBLIC_LEN],
        tag: &str,
    ) -> bool {
        unb64::<32>(tag)
            .zip(self.mac(secret, "reader/1", reader))
            .is_some_and(|(tag, mac)| mac.verify_slice(&tag).is_ok())
    }

    fn next_info(&self) -> Vec<u8> {
        let Self {
            sub,
            product,
            generation,
            ..
        } = self;
        format!("causally-vault/1|next|{sub}|{product}|{generation}").into_bytes()
    }

    fn step(&self, reader: &ReaderKey, next: &[NextLibrary]) -> Option<[u8; PRODUCT_PUBLIC_LEN]> {
        let entry = next.iter().find(|n| n.generation == self.generation)?;
        let library = hpke::single_shot_open::<AesGcm256, HkdfSha256, DhP256HkdfSha256>(
            &OpModeR::Auth(Public::from_bytes(&self.library).ok()?),
            &reader.private,
            &Encapped::from_bytes(&unb64::<PRODUCT_PUBLIC_LEN>(&entry.e)?).ok()?,
            &self.next_info(),
            &URL_SAFE_NO_PAD.decode(&entry.w).ok()?,
            &[],
        )
        .ok()?;
        let library: [u8; PRODUCT_PUBLIC_LEN] = library.try_into().ok()?;
        Public::from_bytes(&library).ok()?;
        Some(library)
    }

    /// 与产品答的「现在第几代、哪一把」比；代数更高就从手里这把起逐条验过去，全过才换。
    pub fn follow(
        &self,
        reader: &ReaderKey,
        product: &str,
        generation: u64,
        library: &str,
        next: &[NextLibrary],
    ) -> std::result::Result<Self, FollowError> {
        if product != self.product {
            return Err(FollowError::Tampered);
        }
        if generation < self.generation {
            return Err(FollowError::RolledBack);
        }
        let mut now = self.clone();
        while now.generation < generation {
            now.library = now.step(reader, next).ok_or(FollowError::Tampered)?;
            now.generation += 1;
        }
        if product_public(library) == Some(now.library) {
            Ok(now)
        } else {
            Err(FollowError::Tampered)
        }
    }
}

/// 做换代的设备一侧：用第 `old` 代的库私钥，把下一代的库公钥封给读者。
#[must_use]
pub fn seal_next_library(
    old: &LibraryPin,
    old_key: &ReaderKey,
    reader: &[u8; PRODUCT_PUBLIC_LEN],
    library: &[u8; PRODUCT_PUBLIC_LEN],
) -> Option<NextLibrary> {
    let (e, w) = hpke::single_shot_seal::<AesGcm256, HkdfSha256, DhP256HkdfSha256>(
        &OpModeS::Auth((
            old_key.private.clone(),
            Public::from_bytes(&old_key.public).ok()?,
        )),
        &Public::from_bytes(reader).ok()?,
        &old.next_info(),
        library,
        &[],
    )
    .ok()?;
    Some(NextLibrary {
        generation: old.generation,
        e: b64(&e.to_bytes()),
        w: b64(&w),
    })
}

/// 点同意时读者先亮出的承诺；收到对方的随机数之后才亮出公钥与 `a`。
#[must_use]
pub fn link_commitment(reader: &[u8; PRODUCT_PUBLIC_LEN], a: &[u8; 32]) -> String {
    let mut hash = Sha256::new();
    hash.update(reader);
    hash.update(a);
    b64(&hash.finalize())
}

/// 二维码里的口信。只有用摄像头从屏幕上读到的才可信。
#[must_use]
pub fn link_note(reader: &[u8; PRODUCT_PUBLIC_LEN], secret: &[u8; 32]) -> String {
    format!("r={}.{}", b64(&Sha256::digest(reader)), b64(secret))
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
