//! SayIt / JellIt 产品连接令牌的本机设备封存库。
//!
//! 令牌只以现有 X-Wing 设备密封后的 JSON 存入 `private_blobs`。索引本身也设备密封，
//! 因而新设备不会随脊柱、归档或配对钥匙同步得到这些令牌。

use quetzalcoatl_crypto::{DeviceIdentity, DeviceSealedSecret, open_for_device, seal_for_device};
use quetzalcoatl_spine::AtomicPrivateBlobStore;
use quetzalcoatl_types::{AgentId, QuetzalcoatlError, Result};
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

const PRODUCT_TOKEN_PREFIX: &str = "product-token/v1";
const MAX_SEALED_JSON_BYTES: usize = 1_048_576;
const MAX_TOKEN_BYTES: usize = 65_536;

/// 产品端点。固定枚举阻止把任意路径注入私有状态块名称。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProductTarget {
    SayIt,
    JellIt,
}

impl ProductTarget {
    const fn label(self) -> &'static str {
        match self {
            Self::SayIt => "sayit",
            Self::JellIt => "jellit",
        }
    }
}

/// 产品授权的精确用途。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProductTokenPurpose {
    GleanItStructure,
    Behavior,
    Feedback,
}

impl ProductTokenPurpose {
    const fn label(self) -> &'static str {
        match self {
            Self::GleanItStructure => "gleanit_structure",
            Self::Behavior => "behavior",
            Self::Feedback => "feedback",
        }
    }
}

/// 可安全进入本地 blob 名称的连接编号。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProductConnectionId(String);

impl ProductConnectionId {
    pub fn parse(value: &str) -> Result<Self> {
        if value.is_empty()
            || value.len() > 128
            || !value
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
        {
            return Err(QuetzalcoatlError::invalid_id(
                "product_connection_id",
                "连接编号必须是 1..=128 字节的 ASCII 字母、数字、短横线或下划线",
            ));
        }
        Ok(Self(String::from(value)))
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// 不含代次的令牌族；吊销以这个边界精确隔离。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProductTokenFamily {
    target: ProductTarget,
    agent_id: AgentId,
    connection_id: ProductConnectionId,
    purpose: ProductTokenPurpose,
}

impl ProductTokenFamily {
    pub fn new(
        target: ProductTarget,
        agent_id: AgentId,
        connection_id: ProductConnectionId,
        purpose: ProductTokenPurpose,
    ) -> Result<Self> {
        let valid = matches!(
            (target, purpose),
            (ProductTarget::SayIt, ProductTokenPurpose::GleanItStructure)
                | (ProductTarget::JellIt, ProductTokenPurpose::Behavior)
                | (ProductTarget::JellIt, ProductTokenPurpose::Feedback)
        );
        if !valid {
            return Err(QuetzalcoatlError::invalid_id(
                "product_token_purpose",
                "产品与令牌用途的组合不受支持",
            ));
        }
        Ok(Self {
            target,
            agent_id,
            connection_id,
            purpose,
        })
    }

    pub fn at_generation(&self, generation: u64) -> Result<ProductTokenTuple> {
        if generation == 0 {
            return Err(QuetzalcoatlError::invalid_id(
                "product_token_generation",
                "代次必须从 1 开始",
            ));
        }
        Ok(ProductTokenTuple {
            family: self.clone(),
            generation,
        })
    }

    fn current_blob_key(&self) -> String {
        format!(
            "{PRODUCT_TOKEN_PREFIX}/current/{}/{}/{}/{}",
            self.target.label(),
            self.agent_id,
            self.connection_id.as_str(),
            self.purpose.label()
        )
    }

    fn value_blob_prefix(&self) -> String {
        format!(
            "{PRODUCT_TOKEN_PREFIX}/value/{}/{}/{}/{}/",
            self.target.label(),
            self.agent_id,
            self.connection_id.as_str(),
            self.purpose.label()
        )
    }
}

/// 完整身份元组 `(target, agent, connection, purpose, generation)`。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProductTokenTuple {
    family: ProductTokenFamily,
    generation: u64,
}

impl ProductTokenTuple {
    fn blob_key(&self) -> String {
        format!(
            "{PRODUCT_TOKEN_PREFIX}/value/{}/{}/{}/{}/{}",
            self.family.target.label(),
            self.family.agent_id,
            self.family.connection_id.as_str(),
            self.family.purpose.label(),
            self.generation
        )
    }
}

/// 令牌值。刻意不实现 `Clone`、`Debug` 或 serde；内存由 `Zeroizing` 托管。
///
/// ```compile_fail
/// use quetzalcoatl_daemon::product_tokens::ProductToken;
/// use zeroize::Zeroizing;
/// let token = ProductToken::new(Zeroizing::new(String::from("secret")));
/// let _copy = token.clone();
/// ```
///
/// ```compile_fail
/// use quetzalcoatl_daemon::product_tokens::ProductToken;
/// use zeroize::Zeroizing;
/// let token = ProductToken::new(Zeroizing::new(String::from("secret")));
/// let _debug = format!("{token:?}");
/// ```
///
/// ```compile_fail
/// use quetzalcoatl_daemon::product_tokens::ProductToken;
/// use zeroize::Zeroizing;
/// let token = ProductToken::new(Zeroizing::new(String::from("secret")));
/// let _json = serde_json::to_string(&token);
/// ```
pub struct ProductToken(Zeroizing<String>);

impl ProductToken {
    #[must_use]
    pub fn new(value: Zeroizing<String>) -> Self {
        Self(value)
    }

    #[must_use]
    pub fn expose(&self) -> &str {
        self.0.as_str()
    }
}

#[derive(Serialize, Deserialize)]
struct CurrentManifest {
    version: u32,
    target: ProductTarget,
    agent_id: AgentId,
    connection_id: String,
    purpose: ProductTokenPurpose,
    current_generation: u64,
    generations: Vec<u64>,
}

impl CurrentManifest {
    fn new(tuple: &ProductTokenTuple) -> Self {
        Self {
            version: 1,
            target: tuple.family.target,
            agent_id: tuple.family.agent_id,
            connection_id: tuple.family.connection_id.as_str().to_owned(),
            purpose: tuple.family.purpose,
            current_generation: tuple.generation,
            generations: vec![tuple.generation],
        }
    }

    fn validate(&self, family: &ProductTokenFamily) -> Result<()> {
        let valid_connection = ProductConnectionId::parse(&self.connection_id)?;
        if self.version != 1
            || self.target != family.target
            || self.agent_id != family.agent_id
            || valid_connection != family.connection_id
            || self.purpose != family.purpose
            || self.current_generation == 0
            || !self.generations.contains(&self.current_generation)
        {
            return Err(integrity_error("产品令牌索引与请求的身份元组不匹配"));
        }
        Ok(())
    }
}

fn integrity_error(detail: &str) -> QuetzalcoatlError {
    QuetzalcoatlError::IntegrityViolation {
        detail: String::from(detail),
    }
}

fn expected_device_aad(agent_id: AgentId, device: &DeviceIdentity, name: &str) -> String {
    format!(
        "quetzalcoatl/device-secret|{agent_id}|{}|{name}",
        device.device_id()
    )
}

fn parse_sealed(payload_json: &str, expected_aad: &str) -> Result<DeviceSealedSecret> {
    if payload_json.len() > MAX_SEALED_JSON_BYTES {
        return Err(integrity_error("产品令牌密封 JSON 超过大小上限"));
    }
    let sealed: DeviceSealedSecret = serde_json::from_str(payload_json)
        .map_err(|_| integrity_error("产品令牌密封 JSON 已损坏"))?;
    if sealed.aad_utf8 != expected_aad {
        return Err(integrity_error("产品令牌密封 AAD 与本机身份元组不匹配"));
    }
    Ok(sealed)
}

/// 绑定当前 Agent 与设备的本地令牌库。
///
/// 普通 `MaterializedStore` 不具备原子写入能力，不能构造令牌库：
///
/// ```compile_fail
/// use quetzalcoatl_crypto::DeviceIdentity;
/// use quetzalcoatl_daemon::product_tokens::ProductTokenVault;
/// use quetzalcoatl_spine::MaterializedStore;
/// use quetzalcoatl_types::AgentId;
/// fn legacy_only<'a, S: MaterializedStore>(
///     store: &'a mut S,
///     agent: AgentId,
///     device: &'a DeviceIdentity,
/// ) {
///     let _ = ProductTokenVault::new(store, agent, device);
/// }
/// ```
pub struct ProductTokenVault<'a, S: AtomicPrivateBlobStore> {
    store: &'a mut S,
    agent_id: AgentId,
    device: &'a DeviceIdentity,
}

impl<'a, S: AtomicPrivateBlobStore> ProductTokenVault<'a, S> {
    #[must_use]
    pub fn new(store: &'a mut S, agent_id: AgentId, device: &'a DeviceIdentity) -> Self {
        Self {
            store,
            agent_id,
            device,
        }
    }

    fn require_family(&self, family: &ProductTokenFamily) -> Result<()> {
        if family.agent_id != self.agent_id {
            return Err(integrity_error("产品令牌不属于当前本机 Agent"));
        }
        Ok(())
    }

    pub(crate) fn seal_json(&self, name: &str, plaintext: &[u8]) -> Result<String> {
        let sealed = seal_for_device(self.agent_id, &self.device.public_record(), name, plaintext)?;
        serde_json::to_string(&sealed).map_err(|_| integrity_error("产品令牌密封 JSON 无法序列化"))
    }

    pub(crate) fn open_json(&self, name: &str, payload_json: &str) -> Result<Zeroizing<Vec<u8>>> {
        let expected_aad = expected_device_aad(self.agent_id, self.device, name);
        let sealed = parse_sealed(payload_json, &expected_aad)?;
        Ok(Zeroizing::new(open_for_device(
            self.agent_id,
            self.device,
            name,
            &sealed,
        )?))
    }

    fn load_manifest(&self, family: &ProductTokenFamily) -> Result<Option<CurrentManifest>> {
        self.require_family(family)?;
        let key = family.current_blob_key();
        let Some(payload_json) = self.store.get_private_blob(&key)? else {
            return Ok(None);
        };
        let plaintext = self.open_json(&key, &payload_json)?;
        let manifest: CurrentManifest = serde_json::from_slice(plaintext.as_slice())
            .map_err(|_| integrity_error("产品令牌索引已损坏"))?;
        manifest.validate(family)?;
        Ok(Some(manifest))
    }

    fn seal_manifest(
        &self,
        family: &ProductTokenFamily,
        manifest: &CurrentManifest,
    ) -> Result<(String, String)> {
        manifest.validate(family)?;
        let plaintext = Zeroizing::new(
            serde_json::to_vec(manifest).map_err(|_| integrity_error("产品令牌索引无法序列化"))?,
        );
        let key = family.current_blob_key();
        let payload_json = self.seal_json(&key, plaintext.as_slice())?;
        Ok((key, payload_json))
    }

    /// 初次保存，或在同一代次下重新密封。改变代次必须走 `rotate`。
    pub fn store(&mut self, tuple: &ProductTokenTuple, token: ProductToken) -> Result<()> {
        let rows = self.prepare(tuple, token, false)?;
        self.store.put_private_blobs_atomically(
            &rows
                .iter()
                .map(|(k, v)| (k.as_str(), v.as_str()))
                .collect::<Vec<_>>(),
        )
    }

    /// Ciphertext only: the daemon adds sealed authoritative metadata and the completed
    /// operation record to these rows before submitting one SQLite transaction.
    pub(crate) fn prepare(
        &self,
        tuple: &ProductTokenTuple,
        token: ProductToken,
        rotate: bool,
    ) -> Result<Vec<(String, String)>> {
        self.require_family(&tuple.family)?;
        if token.expose().len() > MAX_TOKEN_BYTES {
            return Err(integrity_error("产品令牌超过大小上限"));
        }
        let manifest = match self.load_manifest(&tuple.family)? {
            Some(manifest) if !rotate && manifest.current_generation == tuple.generation => {
                manifest
            }
            Some(mut manifest) if rotate && tuple.generation > manifest.current_generation => {
                manifest.current_generation = tuple.generation;
                manifest.generations.push(tuple.generation);
                manifest
            }
            Some(_) => {
                return Err(QuetzalcoatlError::PermissionDenied {
                    detail: String::from("改变产品令牌代次必须使用 rotate"),
                });
            }
            None if !rotate => CurrentManifest::new(tuple),
            None => return Err(integrity_error("旋转前的产品令牌索引不存在")),
        };
        let blob_key = tuple.blob_key();
        let payload_json = self.seal_json(&blob_key, token.expose().as_bytes())?;
        let (manifest_key, manifest_payload) = self.seal_manifest(&tuple.family, &manifest)?;
        Ok(vec![
            (blob_key, payload_json),
            (manifest_key, manifest_payload),
        ])
    }

    /// 只打开调用方给出的权威完整元组。密封索引不得自行选择代次；索引与预期代次不一致时，
    /// 在读取和打开 value row 之前失败关闭。
    pub fn load_expected(&mut self, tuple: &ProductTokenTuple) -> Result<ProductToken> {
        self.require_family(&tuple.family)?;
        let manifest = self
            .load_manifest(&tuple.family)?
            .ok_or_else(|| integrity_error("产品令牌索引不存在"))?;
        if manifest.current_generation != tuple.generation {
            return Err(integrity_error("请求的产品令牌代次不是当前代次"));
        }
        let blob_key = tuple.blob_key();
        let payload_json = self
            .store
            .get_private_blob(&blob_key)?
            .ok_or_else(|| integrity_error("请求的产品令牌不存在"))?;
        let plaintext = self.open_json(&blob_key, &payload_json)?;
        let token = std::str::from_utf8(plaintext.as_slice())
            .map_err(|_| integrity_error("产品令牌明文不是 UTF-8"))?;
        Ok(ProductToken::new(Zeroizing::new(token.to_owned())))
    }

    /// 先写入新代次，再原子替换设备密封的当前索引，最后清理旧代次密文。
    pub fn rotate(
        &mut self,
        family: &ProductTokenFamily,
        generation: u64,
        token: ProductToken,
    ) -> Result<ProductTokenTuple> {
        self.require_family(family)?;
        if token.expose().len() > MAX_TOKEN_BYTES {
            return Err(integrity_error("产品令牌超过大小上限"));
        }
        let mut manifest = self
            .load_manifest(family)?
            .ok_or_else(|| integrity_error("旋转前的产品令牌索引不存在"))?;
        if generation <= manifest.current_generation {
            return Err(QuetzalcoatlError::invalid_id(
                "product_token_generation",
                "新代次必须严格大于当前代次",
            ));
        }
        let tuple = family.at_generation(generation)?;
        let blob_key = tuple.blob_key();
        let payload_json = self.seal_json(&blob_key, token.expose().as_bytes())?;
        manifest.current_generation = generation;
        manifest.generations.push(generation);
        manifest.generations.sort_unstable();
        manifest.generations.dedup();
        let (manifest_key, manifest_payload) = self.seal_manifest(family, &manifest)?;
        self.store.put_private_blobs_atomically(&[
            (&blob_key, &payload_json),
            (&manifest_key, &manifest_payload),
        ])?;

        // 当前索引已经只指向新代次。清理失败时，带新 expected tuple 的读取仍会拒绝旧密文；
        // generations 清单保留它，后续 revoke 也会按精确族前缀再次删除。
        for obsolete in manifest
            .generations
            .iter()
            .copied()
            .filter(|known| *known != generation)
        {
            let old_key = family.at_generation(obsolete)?.blob_key();
            let _ = self.store.delete_private_blob(&old_key);
        }
        Ok(tuple)
    }

    /// 删除精确产品 + Agent + 连接 + 用途下的全部已知代次，不触及其它令牌族。
    pub fn revoke(&mut self, family: &ProductTokenFamily) -> Result<usize> {
        self.require_family(family)?;
        let current_key = family.current_blob_key();
        self.store.delete_private_blob_prefix_atomically(
            &family.value_blob_prefix(),
            &[current_key.as_str()],
        )
    }
}
