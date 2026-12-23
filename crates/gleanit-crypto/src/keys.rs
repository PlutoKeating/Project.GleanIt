use std::collections::{BTreeMap, BTreeSet};

use chacha20poly1305::{
    ChaCha20Poly1305, KeyInit,
    aead::{Aead, Payload},
};
use ed25519_dalek::{Signature, Signer, SigningKey, Verifier, VerifyingKey};
use gleanit_types::{AgentId, ArtifactId, DeviceId, Epoch, GleanItError, Result};
use hkdf::Hkdf;
use hmac::{Hmac, Mac};
use ml_kem::{
    B32, EncapsulateDeterministic, Encoded, EncodedSizeUser, KemCore, MlKem768, MlKem768Params,
    kem::{Decapsulate, DecapsulationKey, EncapsulationKey},
};
use rand_core::{OsRng, RngCore};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sha3::Sha3_256;
use x25519_dalek::{PublicKey as X25519PublicKey, StaticSecret as X25519StaticSecret};
use zeroize::{Zeroize, ZeroizeOnDrop};

/// X-Wing 混合抗量子公钥字节长度（ML-KEM-768 1184B + X25519 32B）。
pub const XWING_PK_LEN: usize = 1216;
/// X-Wing 封装密文字节长度（ML-KEM-768 1088B + X25519 32B）。
pub const XWING_ENC_LEN: usize = 1120;
/// X-Wing 组合器标签 `\.//^\`。
pub const XWING_COMBINER_LABEL: &[u8; 6] = b"\\.//^\\";

/// 纪元密钥 HPKE 封装 `info` 域分离标签。
pub const EPOCH_KEY_WRAP_INFO: &[u8] = b"quetzalcoatl/v2/epoch-key-wrap";

const HPKE_SUITE_ID_XWING: &[u8; 10] = b"HPKE\x64\x7a\x00\x01\x00\x03";
const MEMBERSHIP_DOMAIN_CONTEXT: &str = "quetzalcoatl/v2/root-membership-v1";

type HmacSha256 = Hmac<Sha256>;

fn fill_random(buf: &mut [u8]) {
    OsRng.fill_bytes(buf);
}

fn integrity_err(detail: impl Into<String>) -> GleanItError {
    GleanItError::IntegrityViolation {
        detail: detail.into(),
    }
}

fn shake256_expand_96(seed: &[u8; 32]) -> [u8; 96] {
    use sha3::digest::{ExtendableOutput, Update, XofReader};
    let mut hasher = sha3::Shake256::default();
    hasher.update(seed);
    let mut reader = hasher.finalize_xof();
    let mut out = [0u8; 96];
    reader.read(&mut out);
    out
}

fn xwing_combine(ss_m: &[u8; 32], ss_x: &[u8; 32], ct_x: &[u8; 32], pk_x: &[u8; 32]) -> [u8; 32] {
    let mut hasher = Sha3_256::new();
    hasher.update(ss_m);
    hasher.update(ss_x);
    hasher.update(ct_x);
    hasher.update(pk_x);
    hasher.update(XWING_COMBINER_LABEL);
    let digest = hasher.finalize();
    let mut out = [0u8; 32];
    out.copy_from_slice(&digest);
    out
}

/// X-Wing 密钥派生与封装调试分解产物（对齐 `spec/vectors/hpke_xwing.json`）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct XWingEncapDebug {
    pub enc: [u8; XWING_ENC_LEN],
    pub shared_secret: [u8; 32],
    pub mlkem768_ss: [u8; 32],
    pub x25519_ct: [u8; 32],
    pub x25519_ss: [u8; 32],
}

/// X-Wing (`MLKEM768X25519`, HPKE KEM `0x647a`) 密钥对。
#[derive(Clone, Zeroize, ZeroizeOnDrop)]
pub struct XWingKeyPair {
    sk_seed: [u8; 32],
    expanded_96: [u8; 96],
    #[zeroize(skip)]
    pk_bytes: [u8; XWING_PK_LEN],
}

impl XWingKeyPair {
    pub fn generate() -> Result<Self> {
        let mut seed = [0u8; 32];
        fill_random(&mut seed);
        let res = Self::from_seed(seed);
        seed.zeroize();
        res
    }

    pub fn from_seed(sk_seed: [u8; 32]) -> Result<Self> {
        let expanded_96 = shake256_expand_96(&sk_seed);
        let mut d_arr = [0u8; 32];
        let mut z_arr = [0u8; 32];
        let mut sk_x_arr = [0u8; 32];
        d_arr.copy_from_slice(&expanded_96[0..32]);
        z_arr.copy_from_slice(&expanded_96[32..64]);
        sk_x_arr.copy_from_slice(&expanded_96[64..96]);

        let d: B32 = d_arr.into();
        let z: B32 = z_arr.into();
        let (_dk_m, ek_m) = MlKem768::generate_deterministic(&d, &z);
        let ek_m_bytes = ek_m.as_bytes();

        let sk_x = X25519StaticSecret::from(sk_x_arr);
        let pk_x = X25519PublicKey::from(&sk_x);

        let mut pk_bytes = [0u8; XWING_PK_LEN];
        pk_bytes[0..1184].copy_from_slice(ek_m_bytes.as_slice());
        pk_bytes[1184..1216].copy_from_slice(pk_x.as_bytes());

        d_arr.zeroize();
        z_arr.zeroize();
        sk_x_arr.zeroize();

        Ok(Self {
            sk_seed,
            expanded_96,
            pk_bytes,
        })
    }

    #[must_use]
    pub const fn seed(&self) -> &[u8; 32] {
        &self.sk_seed
    }

    #[must_use]
    pub const fn expanded_shake256_96(&self) -> &[u8; 96] {
        &self.expanded_96
    }

    #[must_use]
    pub const fn public_key_bytes(&self) -> &[u8; XWING_PK_LEN] {
        &self.pk_bytes
    }

    #[must_use]
    pub fn x25519_public_key_bytes(&self) -> [u8; 32] {
        let mut out = [0u8; 32];
        out.copy_from_slice(&self.pk_bytes[1184..1216]);
        out
    }

    pub fn encapsulate_deterministic(
        pk_bytes: &[u8; XWING_PK_LEN],
        encap_seed_64: &[u8; 64],
    ) -> Result<XWingEncapDebug> {
        let mut ek_m_raw = Encoded::<EncapsulationKey<MlKem768Params>>::default();
        ek_m_raw.as_mut_slice().copy_from_slice(&pk_bytes[0..1184]);
        let ek_m = EncapsulationKey::<MlKem768Params>::from_bytes(&ek_m_raw);

        let mut pk_x_arr = [0u8; 32];
        pk_x_arr.copy_from_slice(&pk_bytes[1184..1216]);
        let pk_x = X25519PublicKey::from(pk_x_arr);

        let mut m_arr = [0u8; 32];
        let mut ek_x_arr = [0u8; 32];
        m_arr.copy_from_slice(&encap_seed_64[0..32]);
        ek_x_arr.copy_from_slice(&encap_seed_64[32..64]);

        let m_b32: B32 = m_arr.into();
        let (ct_m, ss_m_b32) = ek_m
            .encapsulate_deterministic(&m_b32)
            .map_err(|()| integrity_err("ML-KEM-768 确定性封装失败"))?;

        let ek_x = X25519StaticSecret::from(ek_x_arr);
        let ct_x_pub = X25519PublicKey::from(&ek_x);
        let ss_x_secret = ek_x.diffie_hellman(&pk_x);

        let mut mlkem768_ss = [0u8; 32];
        mlkem768_ss.copy_from_slice(ss_m_b32.as_slice());
        let x25519_ct = *ct_x_pub.as_bytes();
        let x25519_ss = *ss_x_secret.as_bytes();

        let shared_secret = xwing_combine(&mlkem768_ss, &x25519_ss, &x25519_ct, &pk_x_arr);

        let mut enc = [0u8; XWING_ENC_LEN];
        enc[0..1088].copy_from_slice(ct_m.as_slice());
        enc[1088..1120].copy_from_slice(&x25519_ct);

        m_arr.zeroize();
        ek_x_arr.zeroize();

        Ok(XWingEncapDebug {
            enc,
            shared_secret,
            mlkem768_ss,
            x25519_ct,
            x25519_ss,
        })
    }

    pub fn encapsulate(pk_bytes: &[u8; XWING_PK_LEN]) -> Result<([u8; XWING_ENC_LEN], [u8; 32])> {
        let mut seed64 = [0u8; 64];
        fill_random(&mut seed64);
        let res = Self::encapsulate_deterministic(pk_bytes, &seed64);
        seed64.zeroize();
        let debug = res?;
        Ok((debug.enc, debug.shared_secret))
    }

    pub fn decapsulate(&self, enc: &[u8; XWING_ENC_LEN]) -> Result<[u8; 32]> {
        let mut d_arr = [0u8; 32];
        let mut z_arr = [0u8; 32];
        let mut sk_x_arr = [0u8; 32];
        d_arr.copy_from_slice(&self.expanded_96[0..32]);
        z_arr.copy_from_slice(&self.expanded_96[32..64]);
        sk_x_arr.copy_from_slice(&self.expanded_96[64..96]);

        let d: B32 = d_arr.into();
        let z: B32 = z_arr.into();
        let (dk_m, _ek_m): (DecapsulationKey<MlKem768Params>, _) =
            MlKem768::generate_deterministic(&d, &z);

        let mut ct_m = ml_kem::Ciphertext::<MlKem768>::default();
        ct_m.as_mut_slice().copy_from_slice(&enc[0..1088]);
        let ss_m_b32 = dk_m
            .decapsulate(&ct_m)
            .map_err(|()| integrity_err("ML-KEM-768 解封装失败"))?;

        let mut ct_x_arr = [0u8; 32];
        ct_x_arr.copy_from_slice(&enc[1088..1120]);
        let ct_x_pub = X25519PublicKey::from(ct_x_arr);

        let sk_x = X25519StaticSecret::from(sk_x_arr);
        let ss_x_secret = sk_x.diffie_hellman(&ct_x_pub);

        let mut ss_m = [0u8; 32];
        ss_m.copy_from_slice(ss_m_b32.as_slice());
        let ss_x = *ss_x_secret.as_bytes();
        let pk_x = self.x25519_public_key_bytes();

        d_arr.zeroize();
        z_arr.zeroize();
        sk_x_arr.zeroize();

        Ok(xwing_combine(&ss_m, &ss_x, &ct_x_arr, &pk_x))
    }
}

/// RFC 9180 HPKE Base 模式密钥派生结果（`KEM=0x647a, KDF=0x0001, AEAD=0x0003`）。
#[derive(Clone, Debug, PartialEq, Eq, Zeroize, ZeroizeOnDrop)]
pub struct HpkeBaseSchedule {
    pub aead_key: [u8; 32],
    pub base_nonce: [u8; 12],
    pub exporter_secret: [u8; 32],
}

/// RFC 9180 HPKE 密封信封。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HpkeSealedBox {
    pub enc: Vec<u8>,
    pub ciphertext: Vec<u8>,
}

fn hpke_labeled_extract(salt: &[u8], label: &[u8], ikm: &[u8]) -> Result<[u8; 32]> {
    let effective_salt = if salt.is_empty() {
        &[0u8; 32][..]
    } else {
        salt
    };
    let mut mac = <HmacSha256 as Mac>::new_from_slice(effective_salt)
        .map_err(|e| integrity_err(format!("HMAC-SHA256 初始化失败: {e}")))?;
    mac.update(b"HPKE-v1");
    mac.update(HPKE_SUITE_ID_XWING);
    mac.update(label);
    mac.update(ikm);
    let result = mac.finalize().into_bytes();
    let mut out = [0u8; 32];
    out.copy_from_slice(&result);
    Ok(out)
}

fn hpke_labeled_expand<const L: usize>(
    prk: &[u8; 32],
    label: &[u8],
    info: &[u8],
) -> Result<[u8; L]> {
    let len_u16 =
        u16::try_from(L).map_err(|_| integrity_err("HPKE LabeledExpand 输出长度超出 u16"))?;
    let hk = Hkdf::<Sha256>::from_prk(prk)
        .map_err(|e| integrity_err(format!("HKDF-SHA256 PRK 无效: {e}")))?;
    let mut labeled_info =
        Vec::with_capacity(2 + 7 + HPKE_SUITE_ID_XWING.len() + label.len() + info.len());
    labeled_info.extend_from_slice(&len_u16.to_be_bytes());
    labeled_info.extend_from_slice(b"HPKE-v1");
    labeled_info.extend_from_slice(HPKE_SUITE_ID_XWING);
    labeled_info.extend_from_slice(label);
    labeled_info.extend_from_slice(info);

    let mut out = [0u8; L];
    hk.expand(&labeled_info, &mut out)
        .map_err(|e| integrity_err(format!("HKDF-SHA256 Expand 失败: {e}")))?;
    Ok(out)
}

pub fn hpke_key_schedule_base(shared_secret: &[u8; 32], info: &[u8]) -> Result<HpkeBaseSchedule> {
    let psk_id_hash = hpke_labeled_extract(b"", b"psk_id_hash", b"")?;
    let info_hash = hpke_labeled_extract(b"", b"info_hash", info)?;

    let mut ks_context = [0u8; 65];
    ks_context[0] = 0x00; // mode_base
    ks_context[1..33].copy_from_slice(&psk_id_hash);
    ks_context[33..65].copy_from_slice(&info_hash);

    let mut secret = hpke_labeled_extract(shared_secret, b"secret", b"")?;
    let aead_key = hpke_labeled_expand::<32>(&secret, b"key", &ks_context)?;
    let base_nonce = hpke_labeled_expand::<12>(&secret, b"base_nonce", &ks_context)?;
    let exporter_secret = hpke_labeled_expand::<32>(&secret, b"exp", &ks_context)?;
    secret.zeroize();

    Ok(HpkeBaseSchedule {
        aead_key,
        base_nonce,
        exporter_secret,
    })
}

pub fn hpke_xwing_seal_with_context(
    shared_secret: &[u8; 32],
    info: &[u8],
    aad: &[u8],
    plaintext: &[u8],
) -> Result<(HpkeBaseSchedule, Vec<u8>)> {
    let schedule = hpke_key_schedule_base(shared_secret, info)?;
    let cipher = ChaCha20Poly1305::new((&schedule.aead_key).into());
    let nonce = (&schedule.base_nonce).into();
    let ciphertext = cipher
        .encrypt(
            nonce,
            Payload {
                msg: plaintext,
                aad,
            },
        )
        .map_err(|_| integrity_err("HPKE ChaCha20Poly1305 密封失败"))?;
    Ok((schedule, ciphertext))
}

pub fn hpke_xwing_seal_deterministic(
    pk_bytes: &[u8; XWING_PK_LEN],
    info: &[u8],
    aad: &[u8],
    plaintext: &[u8],
    encap_seed_64: &[u8; 64],
) -> Result<HpkeSealedBox> {
    let debug = XWingKeyPair::encapsulate_deterministic(pk_bytes, encap_seed_64)?;
    let (_schedule, ciphertext) =
        hpke_xwing_seal_with_context(&debug.shared_secret, info, aad, plaintext)?;
    Ok(HpkeSealedBox {
        enc: debug.enc.to_vec(),
        ciphertext,
    })
}

pub fn hpke_xwing_seal(
    pk_bytes: &[u8; XWING_PK_LEN],
    info: &[u8],
    aad: &[u8],
    plaintext: &[u8],
) -> Result<HpkeSealedBox> {
    let (enc, mut ss) = XWingKeyPair::encapsulate(pk_bytes)?;
    let res = hpke_xwing_seal_with_context(&ss, info, aad, plaintext);
    ss.zeroize();
    let (_schedule, ciphertext) = res?;
    Ok(HpkeSealedBox {
        enc: enc.to_vec(),
        ciphertext,
    })
}

pub fn hpke_xwing_open(
    recipient: &XWingKeyPair,
    info: &[u8],
    aad: &[u8],
    sealed: &HpkeSealedBox,
) -> Result<Vec<u8>> {
    if sealed.enc.len() != XWING_ENC_LEN {
        return Err(integrity_err(format!(
            "HPKE X-Wing enc 长度非法: 期望 {XWING_ENC_LEN}，实际 {}",
            sealed.enc.len()
        )));
    }
    let mut enc_arr = [0u8; XWING_ENC_LEN];
    enc_arr.copy_from_slice(&sealed.enc);
    let mut ss = recipient.decapsulate(&enc_arr)?;
    let schedule_res = hpke_key_schedule_base(&ss, info);
    ss.zeroize();
    let schedule = schedule_res?;

    let cipher = ChaCha20Poly1305::new((&schedule.aead_key).into());
    let nonce = (&schedule.base_nonce).into();
    cipher
        .decrypt(
            nonce,
            Payload {
                msg: &sealed.ciphertext,
                aad,
            },
        )
        .map_err(|_| integrity_err("HPKE ChaCha20Poly1305 解密认证失败"))
}

/// 授权设备公开记录。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DevicePublicRecord {
    pub device_id: DeviceId,
    pub ed25519_pubkey: [u8; 32],
    pub xwing_pubkey: Vec<u8>,
}

/// 授权设备本地私钥身份（Ed25519 单写者签名 + X-Wing HPKE 解封）。
#[derive(Clone, Zeroize, ZeroizeOnDrop)]
pub struct DeviceIdentity {
    #[zeroize(skip)]
    device_id: DeviceId,
    ed25519_seed: [u8; 32],
    #[zeroize(skip)]
    ed25519_pubkey: [u8; 32],
    xwing: XWingKeyPair,
}

impl DeviceIdentity {
    pub fn generate(device_id: DeviceId) -> Result<Self> {
        let mut ed_seed = [0u8; 32];
        let mut xw_seed = [0u8; 32];
        fill_random(&mut ed_seed);
        fill_random(&mut xw_seed);
        let res = Self::from_seeds(device_id, ed_seed, xw_seed);
        ed_seed.zeroize();
        xw_seed.zeroize();
        res
    }

    pub fn from_seeds(
        device_id: DeviceId,
        ed25519_seed: [u8; 32],
        xwing_seed: [u8; 32],
    ) -> Result<Self> {
        let signing_key = SigningKey::from_bytes(&ed25519_seed);
        let ed25519_pubkey = signing_key.verifying_key().to_bytes();
        let xwing = XWingKeyPair::from_seed(xwing_seed)?;
        Ok(Self {
            device_id,
            ed25519_seed,
            ed25519_pubkey,
            xwing,
        })
    }

    #[must_use]
    pub const fn device_id(&self) -> DeviceId {
        self.device_id
    }

    #[must_use]
    pub const fn ed25519_seed(&self) -> &[u8; 32] {
        &self.ed25519_seed
    }

    #[must_use]
    pub const fn ed25519_public_key(&self) -> &[u8; 32] {
        &self.ed25519_pubkey
    }

    #[must_use]
    pub const fn xwing_seed(&self) -> &[u8; 32] {
        self.xwing.seed()
    }

    #[must_use]
    pub const fn xwing_keypair(&self) -> &XWingKeyPair {
        &self.xwing
    }

    #[must_use]
    pub const fn xwing_public_key(&self) -> &[u8; XWING_PK_LEN] {
        self.xwing.public_key_bytes()
    }

    #[must_use]
    pub fn public_record(&self) -> DevicePublicRecord {
        DevicePublicRecord {
            device_id: self.device_id,
            ed25519_pubkey: self.ed25519_pubkey,
            xwing_pubkey: self.xwing.public_key_bytes().to_vec(),
        }
    }

    pub fn sign_bytes(&self, message: &[u8]) -> Result<[u8; 64]> {
        let signing_key = SigningKey::from_bytes(&self.ed25519_seed);
        let sig: Signature = signing_key.sign(message);
        Ok(sig.to_bytes())
    }
}

pub fn verify_ed25519_signature(
    pubkey: &[u8; 32],
    message: &[u8],
    signature: &[u8; 64],
) -> Result<()> {
    let vk = VerifyingKey::from_bytes(pubkey)
        .map_err(|e| integrity_err(format!("Ed25519 公钥格式无效: {e}")))?;
    let sig = Signature::from_bytes(signature);
    vk.verify(message, &sig)
        .map_err(|_| integrity_err("Ed25519 签名校验失败"))
}

/// 成员设备授权变更类型。
#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemberOperation {
    AddDevice,
    RevokeDevice,
}

impl MemberOperation {
    const fn as_str(self) -> &'static str {
        match self {
            Self::AddDevice => "add_device",
            Self::RevokeDevice => "revoke_device",
        }
    }
}

/// 由 `AccountRootKey` 签名的成员设备增删授权记录。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SignedMembershipChange {
    pub agent_id: AgentId,
    pub epoch: Epoch,
    pub op: MemberOperation,
    pub device_id: DeviceId,
    pub ed25519_pubkey: [u8; 32],
    pub xwing_pubkey_blake3: ArtifactId,
    pub root_signature: Vec<u8>,
}

impl SignedMembershipChange {
    fn signing_digest(
        agent_id: AgentId,
        epoch: Epoch,
        op: MemberOperation,
        device_id: DeviceId,
        ed25519_pubkey: &[u8; 32],
        xwing_pubkey_blake3: &ArtifactId,
    ) -> [u8; 32] {
        let canonical = format!(
            "{{\"agent_id\":\"{}\",\"device_id\":\"{}\",\"ed25519_pubkey\":\"{}\",\"epoch\":{},\"op\":\"{}\",\"xwing_pubkey_blake3\":\"{}\"}}",
            agent_id,
            device_id,
            crate::hex_encode(ed25519_pubkey),
            epoch.get(),
            op.as_str(),
            xwing_pubkey_blake3
        );
        blake3::derive_key(MEMBERSHIP_DOMAIN_CONTEXT, canonical.as_bytes())
    }
}

/// 单 Agent 主权根密钥（Ed25519 根签名权）。
#[derive(Clone, PartialEq, Eq, Zeroize, ZeroizeOnDrop)]
pub struct AccountRootKey {
    secret: [u8; 32],
}

impl AccountRootKey {
    pub fn generate() -> Result<Self> {
        let mut secret = [0u8; 32];
        fill_random(&mut secret);
        Ok(Self { secret })
    }

    #[must_use]
    pub const fn from_bytes(secret: [u8; 32]) -> Self {
        Self { secret }
    }

    #[must_use]
    pub const fn as_bytes(&self) -> &[u8; 32] {
        &self.secret
    }

    pub fn verifying_key_bytes(&self) -> Result<[u8; 32]> {
        let sk = SigningKey::from_bytes(&self.secret);
        Ok(sk.verifying_key().to_bytes())
    }

    pub fn sign_membership_change(
        &self,
        agent_id: AgentId,
        epoch: Epoch,
        op: MemberOperation,
        device: &DevicePublicRecord,
    ) -> Result<SignedMembershipChange> {
        let xwing_b3 = ArtifactId::from_bytes(*blake3::hash(&device.xwing_pubkey).as_bytes());
        let digest = SignedMembershipChange::signing_digest(
            agent_id,
            epoch,
            op,
            device.device_id,
            &device.ed25519_pubkey,
            &xwing_b3,
        );
        let sk = SigningKey::from_bytes(&self.secret);
        let sig = sk.sign(&digest);
        Ok(SignedMembershipChange {
            agent_id,
            epoch,
            op,
            device_id: device.device_id,
            ed25519_pubkey: device.ed25519_pubkey,
            xwing_pubkey_blake3: xwing_b3,
            root_signature: sig.to_bytes().to_vec(),
        })
    }

    pub fn verify_membership_change(
        root_verifying_key: &[u8; 32],
        change: &SignedMembershipChange,
    ) -> Result<()> {
        if change.root_signature.len() != 64 {
            return Err(integrity_err("成员变更根签名长度不为 64 字节"));
        }
        let mut sig_arr = [0u8; 64];
        sig_arr.copy_from_slice(&change.root_signature);
        let digest = SignedMembershipChange::signing_digest(
            change.agent_id,
            change.epoch,
            change.op,
            change.device_id,
            &change.ed25519_pubkey,
            &change.xwing_pubkey_blake3,
        );
        verify_ed25519_signature(root_verifying_key, &digest, &sig_arr)
    }
}

/// 纪元对称主密钥 `EpochKey[e]`（用于包裹每包随机 `PerPackDEK`）。
#[derive(Clone, PartialEq, Eq, Zeroize, ZeroizeOnDrop)]
pub struct EpochKey([u8; 32]);

impl EpochKey {
    pub fn generate() -> Result<Self> {
        let mut bytes = [0u8; 32];
        fill_random(&mut bytes);
        Ok(Self(bytes))
    }

    #[must_use]
    pub const fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }

    #[must_use]
    pub const fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }
}

/// 面向单台激活设备 X-Wing HPKE 封装的纪元密钥信封。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WrappedEpochKeyEntry {
    pub agent_id: AgentId,
    pub device_id: DeviceId,
    pub epoch: Epoch,
    pub aad_utf8: String,
    pub sealed: HpkeSealedBox,
}

fn canonical_epoch_wrap_aad(agent_id: AgentId, device_id: DeviceId, epoch: Epoch) -> String {
    format!(
        "{{\"agent_id\":\"{}\",\"device_id\":\"{}\",\"epoch\":{}}}",
        agent_id,
        device_id,
        epoch.get()
    )
}

fn wrap_epoch_key_for_device(
    agent_id: AgentId,
    epoch: Epoch,
    epoch_key: &EpochKey,
    device: &DevicePublicRecord,
) -> Result<WrappedEpochKeyEntry> {
    if device.xwing_pubkey.len() != XWING_PK_LEN {
        return Err(integrity_err(format!(
            "设备 X-Wing 公钥长度非法: {}",
            device.xwing_pubkey.len()
        )));
    }
    let mut pk_arr = [0u8; XWING_PK_LEN];
    pk_arr.copy_from_slice(&device.xwing_pubkey);
    let aad_utf8 = canonical_epoch_wrap_aad(agent_id, device.device_id, epoch);
    let sealed = hpke_xwing_seal(
        &pk_arr,
        EPOCH_KEY_WRAP_INFO,
        aad_utf8.as_bytes(),
        epoch_key.as_bytes(),
    )?;
    Ok(WrappedEpochKeyEntry {
        agent_id,
        device_id: device.device_id,
        epoch,
        aad_utf8,
        sealed,
    })
}

/// Agent 纪元密钥环（管理激活设备表、成员签名审计链与踢人前向轮换 `EpochKey[e+1]`）。
#[derive(Clone)]
pub struct EpochKeyRing {
    agent_id: AgentId,
    root_verifying_key: [u8; 32],
    current_epoch: Epoch,
    epoch_keys: BTreeMap<Epoch, EpochKey>,
    active_devices: BTreeMap<DeviceId, DevicePublicRecord>,
    membership_log: Vec<SignedMembershipChange>,
    wrapped_entries: BTreeMap<(Epoch, DeviceId), WrappedEpochKeyEntry>,
}

impl EpochKeyRing {
    pub fn new_genesis(
        agent_id: AgentId,
        root_key: &AccountRootKey,
        initial_device: DevicePublicRecord,
    ) -> Result<Self> {
        Self::new_genesis_with_key(agent_id, root_key, initial_device, EpochKey::generate()?)
    }

    /// 用本地已持有的创世纪元钥匙构造密钥环，设备封装与环内钥匙保持一致。
    pub fn new_genesis_with_key(
        agent_id: AgentId,
        root_key: &AccountRootKey,
        initial_device: DevicePublicRecord,
        key1: EpochKey,
    ) -> Result<Self> {
        let root_verifying_key = root_key.verifying_key_bytes()?;
        let epoch1 = Epoch::new(1);

        let signed = root_key.sign_membership_change(
            agent_id,
            epoch1,
            MemberOperation::AddDevice,
            &initial_device,
        )?;
        let wrapped = wrap_epoch_key_for_device(agent_id, epoch1, &key1, &initial_device)?;

        let mut epoch_keys = BTreeMap::new();
        epoch_keys.insert(epoch1, key1);

        let mut active_devices = BTreeMap::new();
        let dev_id = initial_device.device_id;
        active_devices.insert(dev_id, initial_device);

        let mut wrapped_entries = BTreeMap::new();
        wrapped_entries.insert((epoch1, dev_id), wrapped);

        Ok(Self {
            agent_id,
            root_verifying_key,
            current_epoch: epoch1,
            epoch_keys,
            active_devices,
            membership_log: vec![signed],
            wrapped_entries,
        })
    }

    /// 不用根私钥、只凭根公钥恢复密钥环：逐条核对签名后重放成员变更日志。
    ///
    /// 根私钥被口令包裹后，守护进程每次启动走这条路。`records` 是已知设备的完整公开记录
    /// （本机加上持久化的其它设备）；存活设备必须有公钥一致的记录。
    /// 转换顺序和吊销的公钥绑定从签名历史验证，被吊销掉的设备可以没有完整记录。
    pub fn restore_verified(
        agent_id: AgentId,
        root_verifying_key: [u8; 32],
        records: &[DevicePublicRecord],
        membership_log: Vec<SignedMembershipChange>,
        epoch_keys: BTreeMap<Epoch, EpochKey>,
    ) -> Result<Self> {
        if membership_log.first().is_none_or(|change| {
            change.op != MemberOperation::AddDevice || change.epoch != Epoch::new(1)
        }) {
            return Err(integrity_err("成员历史必须从纪元 1 的创世加入开始"));
        }
        let mut active = BTreeMap::new();
        let mut used_ids = BTreeSet::new();
        let mut used_keys = BTreeSet::new();
        let mut current_epoch = Epoch::new(1);
        for change in &membership_log {
            if change.agent_id != agent_id {
                return Err(integrity_err("成员变更日志里出现了别的 Agent"));
            }
            AccountRootKey::verify_membership_change(&root_verifying_key, change)?;
            let public_keys = (change.ed25519_pubkey, change.xwing_pubkey_blake3);
            match change.op {
                MemberOperation::AddDevice => {
                    if change.epoch != current_epoch
                        || active.len() >= 16
                        || !used_ids.insert(change.device_id)
                        || !used_keys.insert(change.ed25519_pubkey)
                    {
                        return Err(integrity_err("成员加入纪元、数量或身份复用非法"));
                    }
                    let key = VerifyingKey::from_bytes(&change.ed25519_pubkey)
                        .map_err(|_| integrity_err("成员签名公钥非法"))?;
                    if key.is_weak() {
                        return Err(integrity_err("成员签名公钥非法"));
                    }
                    active.insert(change.device_id, public_keys);
                }
                MemberOperation::RevokeDevice => {
                    if change.epoch != current_epoch.next()?
                        || active.len() <= 1
                        || active.get(&change.device_id) != Some(&public_keys)
                    {
                        return Err(integrity_err("成员吊销纪元、目标或公钥绑定非法"));
                    }
                    active.remove(&change.device_id);
                    current_epoch = change.epoch;
                }
            }
        }
        let mut active_devices = BTreeMap::new();
        for (device_id, (ed25519_pubkey, xwing_pubkey_blake3)) in active {
            let record = records
                .iter()
                .find(|record| record.device_id == device_id)
                .filter(|record| {
                    record.ed25519_pubkey == ed25519_pubkey
                        && record.xwing_pubkey.len() == XWING_PK_LEN
                        && ArtifactId::from_bytes(*blake3::hash(&record.xwing_pubkey).as_bytes())
                            == xwing_pubkey_blake3
                })
                .ok_or_else(|| {
                    integrity_err(format!("激活设备 {device_id} 缺少与签名一致的公开记录"))
                })?;
            active_devices.insert(device_id, record.clone());
        }
        if let Some(max_key_epoch) = epoch_keys.keys().next_back()
            && *max_key_epoch > current_epoch
        {
            return Err(integrity_err("纪元钥匙超出成员历史已授权的纪元"));
        }
        let mut wrapped_entries = BTreeMap::new();
        if let Some(key) = epoch_keys.get(&current_epoch) {
            for (device_id, record) in &active_devices {
                wrapped_entries.insert(
                    (current_epoch, *device_id),
                    wrap_epoch_key_for_device(agent_id, current_epoch, key, record)?,
                );
            }
        }
        Ok(Self {
            agent_id,
            root_verifying_key,
            current_epoch,
            epoch_keys,
            active_devices,
            membership_log,
            wrapped_entries,
        })
    }

    #[must_use]
    pub const fn agent_id(&self) -> AgentId {
        self.agent_id
    }

    #[must_use]
    pub const fn current_epoch(&self) -> Epoch {
        self.current_epoch
    }

    #[must_use]
    pub const fn root_verifying_key(&self) -> &[u8; 32] {
        &self.root_verifying_key
    }

    #[must_use]
    pub fn current_epoch_key(&self) -> Option<&EpochKey> {
        self.epoch_keys.get(&self.current_epoch)
    }

    #[must_use]
    pub fn epoch_key(&self, epoch: Epoch) -> Option<&EpochKey> {
        self.epoch_keys.get(&epoch)
    }

    /// 只填充成员历史已授权的钥匙槽；同值幂等，不推进纪元或覆盖不同钥匙。
    pub fn insert_epoch_key(&mut self, epoch: Epoch, key: EpochKey) -> Result<()> {
        if epoch > self.current_epoch {
            return Err(integrity_err("纪元钥匙超出成员历史已授权的纪元"));
        }
        if let Some(existing) = self.epoch_keys.get(&epoch) {
            return if existing == &key {
                Ok(())
            } else {
                Err(integrity_err("同一纪元已有不同钥匙"))
            };
        }
        if epoch == self.current_epoch {
            let wrapped = self
                .active_devices
                .iter()
                .map(|(&device_id, record)| {
                    wrap_epoch_key_for_device(self.agent_id, epoch, &key, record)
                        .map(|entry| ((epoch, device_id), entry))
                })
                .collect::<Result<Vec<_>>>()?;
            self.wrapped_entries.extend(wrapped);
        }
        self.epoch_keys.insert(epoch, key);
        Ok(())
    }

    #[must_use]
    pub fn is_device_active(&self, device_id: DeviceId) -> bool {
        self.active_devices.contains_key(&device_id)
    }

    #[must_use]
    pub fn active_device_pubkey(&self, device_id: DeviceId) -> Option<&[u8; 32]> {
        self.active_devices
            .get(&device_id)
            .map(|r| &r.ed25519_pubkey)
    }

    #[must_use]
    pub fn active_devices(&self) -> &BTreeMap<DeviceId, DevicePublicRecord> {
        &self.active_devices
    }

    #[must_use]
    pub fn membership_log(&self) -> &[SignedMembershipChange] {
        &self.membership_log
    }

    #[must_use]
    pub fn wrapped_entry_for(
        &self,
        epoch: Epoch,
        device_id: DeviceId,
    ) -> Option<&WrappedEpochKeyEntry> {
        self.wrapped_entries.get(&(epoch, device_id))
    }

    fn verify_root_owner(&self, root_key: &AccountRootKey) -> Result<()> {
        if root_key.verifying_key_bytes()? != self.root_verifying_key {
            return Err(GleanItError::PermissionDenied {
                detail: String::from("提供的 AccountRootKey 与当前主权脊柱根公钥不匹配"),
            });
        }
        Ok(())
    }

    /// 授权新设备加入当前主权脊柱并封装当前纪元密钥。
    pub fn add_device(
        &mut self,
        root_key: &AccountRootKey,
        device: DevicePublicRecord,
    ) -> Result<SignedMembershipChange> {
        self.verify_root_owner(root_key)?;
        let current_key = self
            .epoch_keys
            .get(&self.current_epoch)
            .ok_or_else(|| integrity_err("当前纪元密钥缺失"))?
            .clone();

        let change = root_key.sign_membership_change(
            self.agent_id,
            self.current_epoch,
            MemberOperation::AddDevice,
            &device,
        )?;
        let wrapped =
            wrap_epoch_key_for_device(self.agent_id, self.current_epoch, &current_key, &device)?;

        let dev_id = device.device_id;
        self.active_devices.insert(dev_id, device);
        self.wrapped_entries
            .insert((self.current_epoch, dev_id), wrapped);
        self.membership_log.push(change.clone());
        Ok(change)
    }

    /// 吊销丢失或失陷设备：立即推进至 `Epoch[e+1]` 并生成全新 `EpochKey[e+1]`，仅向剩余激活设备封装。
    pub fn revoke_device(
        &mut self,
        root_key: &AccountRootKey,
        revoked_device_id: DeviceId,
    ) -> Result<(Epoch, SignedMembershipChange)> {
        self.verify_root_owner(root_key)?;
        let removed = self
            .active_devices
            .remove(&revoked_device_id)
            .ok_or_else(|| integrity_err("待吊销设备不在当前激活设备集合中"))?;
        if self.active_devices.is_empty() {
            // 回滚防止主权脊柱零存活设备死锁
            self.active_devices.insert(revoked_device_id, removed);
            return Err(GleanItError::PermissionDenied {
                detail: String::from("不允许吊销最后一台存活授权设备"),
            });
        }

        let next_epoch = self.current_epoch.next()?;
        let new_epoch_key = EpochKey::generate()?;
        let change = root_key.sign_membership_change(
            self.agent_id,
            next_epoch,
            MemberOperation::RevokeDevice,
            &removed,
        )?;

        for (&dev_id, dev_record) in &self.active_devices {
            let wrapped =
                wrap_epoch_key_for_device(self.agent_id, next_epoch, &new_epoch_key, dev_record)?;
            self.wrapped_entries.insert((next_epoch, dev_id), wrapped);
        }

        self.current_epoch = next_epoch;
        self.epoch_keys.insert(next_epoch, new_epoch_key);
        self.membership_log.push(change.clone());
        Ok((next_epoch, change))
    }

    /// 供设备使用自身 `DeviceIdentity` 解封属于该设备的 `EpochKey[e]`。
    pub fn unwrap_for_device(
        device: &DeviceIdentity,
        entry: &WrappedEpochKeyEntry,
    ) -> Result<EpochKey> {
        let expected_aad =
            canonical_epoch_wrap_aad(entry.agent_id, device.device_id(), entry.epoch);
        if entry.device_id != device.device_id() || entry.aad_utf8 != expected_aad {
            return Err(integrity_err(
                "WrappedEpochKeyEntry 设备标识或 AAD 与当前设备不匹配",
            ));
        }
        let mut plain = hpke_xwing_open(
            device.xwing_keypair(),
            EPOCH_KEY_WRAP_INFO,
            entry.aad_utf8.as_bytes(),
            &entry.sealed,
        )?;
        if plain.len() != 32 {
            plain.zeroize();
            return Err(integrity_err("解封后的纪元密钥长度不为 32 字节"));
        }
        let mut key_bytes = [0u8; 32];
        key_bytes.copy_from_slice(&plain);
        plain.zeroize();
        Ok(EpochKey(key_bytes))
    }
}
