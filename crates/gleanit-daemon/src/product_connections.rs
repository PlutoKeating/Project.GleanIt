//! Master-IPC Product management. The daemon is the sole writer; OAuth and target
//! I/O run outside its state lock. Pending intent is device sealed before any I/O.
use gleanit_crypto::{DeviceIdentity, hex_encode};
use gleanit_fabric::{
    jellit::{BehaviorClient, CodeProof, Consent, JellItClient, deletion_capability},
    product_client::ProductClient,
    product_connections as wire,
    sayit::SayItClient,
};
use gleanit_spine::{AtomicPrivateBlobStore, MaterializedStore, RusqliteWalStore};
use gleanit_types::{AgentId, GleanItError, Result};
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use crate::{
    daemon::{DaemonMutableState, SharedDaemonCore, now_unix_ms},
    product_tokens::{
        ProductConnectionId, ProductTarget, ProductToken, ProductTokenFamily, ProductTokenVault,
    },
    registry_pins::LocalPins,
};

pub use crate::product_tokens::ProductTokenPurpose as Purpose;

/// 交回 SayIt、向 JellIt 写反馈都还没有可用的对端：正式版不新建这两种。
const EVERYTHING_OPEN: bool = cfg!(feature = "product-test-support");

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Connect,
    Reauthorize,
    Disconnect,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OperationRef {
    pub agent_id: AgentId,
    pub root: String,
    pub owner_hash: String,
    pub key: String,
    pub local_id: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum Command {
    Status,
    Cancel {
        operation: OperationRef,
    },
    Begin {
        kind: Kind,
        resource_scope: Option<wire::ResourceScope>,
        /// 只用于新连接：同意把一部分交过去。JellIt 只有这一种接法。
        #[serde(default)]
        give_back: bool,
    },
    Authorize {
        operation: OperationRef,
        owner: CodeProof,
        grant: CodeProof,
    },
    /// 只清掉这台机器上的：对方够不着、或两边对不上时用。产品那边的连接要在产品里断开。
    Forget,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct View {
    pub purpose: Purpose,
    pub state: String,
    pub operation: Option<OperationRef>,
    pub connection_id: Option<String>,
    pub generation: Option<u64>,
    pub expires_at_ms: Option<u64>,
    pub consumer_id: Option<String>,
    pub resource_scope: Option<wire::ResourceScope>,
    pub data_pull: String,
    pub target_attempt: Option<TargetAttempt>,
    pub cancellable: bool,
    /// 这条连接可以把一部分交回去。
    #[serde(default)]
    pub give_back: bool,
}

impl View {
    /// 向账号服务请求哪一项用途。
    pub(crate) fn consent(&self) -> wire::Purpose {
        match (self.purpose, self.give_back) {
            (Purpose::GleanItStructure, true) => wire::Purpose::GleanItStructureContext,
            (Purpose::GleanItStructure, false) => wire::Purpose::GleanItStructure,
            (Purpose::Behavior, true) => wire::Purpose::BehaviorContext,
            (Purpose::Behavior, false) => wire::Purpose::Behavior,
            (Purpose::Feedback, _) => wire::Purpose::Feedback,
        }
    }
}

/// Durable uncertainty boundary; this is not a claim that the target committed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TargetAttempt {
    NotAttempted,
    MayHaveReachedTarget,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Metadata {
    id: String,
    generation: u64,
    expires_at_ms: u64,
    consumer_id: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
enum Phase {
    Pending,
    Cancelled,
    Active,
    NeedsReauth,
    Cleanup,
    Revoked,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Record {
    version: u32,
    binding: OperationRef,
    purpose: Purpose,
    resource_scope: Option<wire::ResourceScope>,
    kind: Kind,
    phase: Phase,
    target_attempt: TargetAttempt,
    // Immutable PRE-operation tuple. Completion never rewrites the original intent.
    prior_metadata: Option<Metadata>,
    // Only a validated target reply may replace the authoritative expected tuple.
    metadata: Option<Metadata>,
    /// 没有这一项的是以前的连接：只读。
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    give_back: bool,
}

/// Data progress binding only; never a credential or a source of authority.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ProductBinding {
    agent_id: AgentId,
    root: String,
    owner_hash: String,
    local_id: String,
}

/// Snapshot of the sealed management record plus an exact vault load. No Debug/serde.
pub(crate) struct ProductContext {
    record: Record,
    pub(crate) token: ProductToken,
    pub(crate) binding: ProductBinding,
    pub(crate) connection_id: String,
}

impl ProductContext {
    pub(crate) fn gives_back(&self) -> bool {
        self.record.give_back
    }

    pub(crate) fn purpose(&self) -> Purpose {
        self.record.purpose
    }
}

/// SayIt 的连接另有自己的游标与项目范围。
pub(crate) struct SayItContext {
    product: ProductContext,
    pub(crate) consumer_id: String,
    pub(crate) scope: wire::ResourceScope,
}

impl std::ops::Deref for SayItContext {
    type Target = ProductContext;

    fn deref(&self) -> &ProductContext {
        &self.product
    }
}

impl SayItContext {
    pub(crate) fn check_me(&self, me: &gleanit_fabric::sayit::SayItAccount) -> Result<()> {
        let metadata = self.record.metadata.as_ref().ok_or_else(storage)?;
        if me.connection_id != metadata.id
            || me.consumer_id != self.consumer_id
            || me.agent_id != self.binding.agent_id.to_string()
            || me.generation != metadata.generation
            || me.scopes != granted(&self.record).scopes()
            || me.project_ids.as_deref() != self.scope.project_ids()
        {
            return Err(denied("SayIt Product me 与权威管理绑定不一致"));
        }
        Ok(())
    }
}

impl Record {
    fn cancellable(&self) -> bool {
        self.phase == Phase::Pending
            && self.kind == Kind::Connect
            && self.target_attempt == TargetAttempt::NotAttempted
    }
}

fn denied(detail: &str) -> GleanItError {
    GleanItError::PermissionDenied {
        detail: detail.into(),
    }
}
fn storage() -> GleanItError {
    denied("Product 本机密封状态不可用")
}
fn transport(e: wire::TransportError) -> GleanItError {
    let detail = match e {
        wire::TransportError::NotReady => String::from(
            "对方现在还没开放连接，什么都没建成。这次的操作可以直接取消（cancel），过些时候再接",
        ),
        wire::TransportError::Stale => String::from(
            "这条连接在对方那里刚变过。重新运行同一命令授权一次；还是不行就用 disconnect --local 只清掉这台机器上的",
        ),
        e => format!("Product: {e}; 操作已保留，重新运行同一命令授权即可继续"),
    };
    GleanItError::CredentialRejected { detail }
}

/// 这个用途连的是哪一款：本机文件与来源标记里的名字。
pub(crate) fn product_id(p: Purpose) -> &'static str {
    match p {
        Purpose::GleanItStructure => "sayit",
        Purpose::Behavior | Purpose::Feedback => "jellit",
    }
}
/// 写给人看的名字。
pub(crate) fn product_name(p: Purpose) -> &'static str {
    match p {
        Purpose::GleanItStructure => "SayIt",
        Purpose::Behavior | Purpose::Feedback => "JellIt",
    }
}

fn wire_purpose(p: Purpose) -> wire::Purpose {
    match p {
        Purpose::GleanItStructure => wire::Purpose::GleanItStructure,
        Purpose::Behavior => wire::Purpose::Behavior,
        Purpose::Feedback => wire::Purpose::Feedback,
    }
}
/// 这条连接实际向产品申请的用途。
fn granted(record: &Record) -> wire::Purpose {
    match record.purpose {
        Purpose::GleanItStructure if record.give_back => wire::Purpose::GleanItStructureContext,
        Purpose::Behavior if record.give_back => wire::Purpose::BehaviorContext,
        purpose => wire_purpose(purpose),
    }
}
pub(crate) fn slot(p: Purpose) -> usize {
    match p {
        Purpose::GleanItStructure => 0,
        Purpose::Behavior => 1,
        Purpose::Feedback => 2,
    }
}
fn name(agent: AgentId, p: Purpose) -> String {
    format!("product-connection/v1/{agent}/{}", wire_purpose(p).name())
}

fn family(record: &Record) -> Result<ProductTokenFamily> {
    let metadata = record.metadata.as_ref().ok_or_else(storage)?;
    ProductTokenFamily::new(
        if record.purpose == Purpose::GleanItStructure {
            ProductTarget::SayIt
        } else {
            ProductTarget::JellIt
        },
        record.binding.agent_id,
        ProductConnectionId::parse(&metadata.id)?,
        record.purpose,
    )
}

fn read_record(
    store: &mut RusqliteWalStore,
    device: &DeviceIdentity,
    agent: AgentId,
    p: Purpose,
) -> Result<Option<Record>> {
    let key = name(agent, p);
    let Some(ciphertext) = store.get_private_blob(&key)? else {
        return Ok(None);
    };
    let vault = ProductTokenVault::new(store, agent, device);
    let bytes = vault.open_json(&key, &ciphertext)?;
    let record: Record = serde_json::from_slice(&bytes).map_err(|_| storage())?;
    if record.version != 1 || record.binding.agent_id != agent || record.purpose != p {
        return Err(storage());
    }
    Ok(Some(record))
}

fn sealed_record(
    store: &mut RusqliteWalStore,
    device: &DeviceIdentity,
    record: &Record,
) -> Result<(String, String)> {
    let key = name(record.binding.agent_id, record.purpose);
    let bytes = Zeroizing::new(serde_json::to_vec(record).map_err(|_| storage())?);
    let vault = ProductTokenVault::new(store, record.binding.agent_id, device);
    Ok((key.clone(), vault.seal_json(&key, &bytes)?))
}
fn save(store: &mut RusqliteWalStore, device: &DeviceIdentity, record: &Record) -> Result<()> {
    let (key, ciphertext) = sealed_record(store, device, record)?;
    store.put_private_blobs_atomically(&[(&key, &ciphertext)])
}

fn view(purpose: Purpose, record: Option<&Record>) -> View {
    let metadata = record.and_then(|r| r.metadata.as_ref());
    let state = match record {
        None => "not_connected",
        Some(r) => match r.phase {
            Phase::Pending if r.kind == Kind::Disconnect => "pending_revoke",
            Phase::Pending => "pending",
            Phase::Cancelled => "cancelled",
            Phase::NeedsReauth => "needs_reauth",
            Phase::Cleanup => "revocation_confirmed_cleanup_pending",
            Phase::Revoked => "revoked",
            Phase::Active if metadata.is_some_and(|m| m.expires_at_ms <= now_unix_ms()) => {
                "needs_reauth"
            }
            Phase::Active => "active",
        },
    };
    View {
        purpose,
        state: state.into(),
        operation: record.map(|r| r.binding.clone()),
        connection_id: metadata.map(|m| m.id.clone()),
        generation: metadata.map(|m| m.generation),
        expires_at_ms: metadata.map(|m| m.expires_at_ms),
        consumer_id: metadata.and_then(|m| m.consumer_id.clone()),
        resource_scope: record.and_then(|r| r.resource_scope.clone()),
        data_pull: if purpose == Purpose::Feedback {
            "not_connected"
        } else {
            "available"
        }
        .into(),
        target_attempt: record.map(|r| r.target_attempt),
        cancellable: record.is_some_and(Record::cancellable),
        give_back: record.is_some_and(|r| r.give_back),
    }
}

fn contract(record: &Record, subject: &str) -> Result<wire::Contract> {
    match record.purpose {
        Purpose::GleanItStructure => wire::Contract::sayit(
            subject,
            &record.binding.agent_id.to_string(),
            record
                .resource_scope
                .as_ref()
                .ok_or_else(storage)?
                .project_ids()
                .map(<[String]>::to_vec),
            record.give_back,
        ),
        _ => wire::Contract::jellit(granted(record)),
    }
    .map_err(transport)
}

fn operation(record: &Record, subject: &str) -> Result<wire::Operation> {
    let contract = contract(record, subject)?;
    let key = wire::OperationKey::parse(&record.binding.key).map_err(transport)?;
    if record.kind == Kind::Connect {
        return Ok(wire::Operation::create(contract, key));
    }
    let m = record.prior_metadata.as_ref().ok_or_else(storage)?;
    let prior = wire::ExistingConnection::new(
        contract,
        wire::ConnectionId::parse(&m.id).map_err(transport)?,
        m.generation,
    )
    .map_err(transport)?;
    match record.kind {
        Kind::Reauthorize => wire::Operation::rotate(&prior, key).map_err(transport),
        Kind::Disconnect => Ok(wire::Operation::revoke(&prior, key)),
        Kind::Connect => Err(storage()),
    }
}

// Only a rejection filter. The exact Bearer must also be verified by the fixed
// Product target before its response can become authoritative metadata.
fn reject_mismatched_grant(token: &str, subject: &str, purpose: wire::Purpose) -> Result<()> {
    use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
    #[derive(Deserialize)]
    struct Claims {
        sub: String,
        client_id: String,
        scp: Vec<String>,
        aud: Vec<String>,
        azp: Option<serde::de::IgnoredAny>,
        nonce: Option<serde::de::IgnoredAny>,
        at_hash: Option<serde::de::IgnoredAny>,
    }
    let rejected = || denied("Product 授权账号或用途与本机所有者不一致");
    let mut parts = token.split('.');
    let (Some(_), Some(payload), Some(_), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return Err(rejected());
    };
    let bytes = Zeroizing::new(URL_SAFE_NO_PAD.decode(payload).map_err(|_| rejected())?);
    let mut claims: Claims = serde_json::from_slice(&bytes).map_err(|_| rejected())?;
    claims.scp.sort();
    if claims.sub != subject
        || claims.client_id != "gleanit-runtime"
        || claims.scp != purpose.scopes()
        || claims.aud != ["gleanit-runtime"]
        || claims.azp.is_some()
        || claims.nonce.is_some()
        || claims.at_hash.is_some()
    {
        return Err(rejected());
    }
    Ok(())
}

impl SharedDaemonCore {
    pub(crate) fn sayit_context(
        &self,
        state: &mut DaemonMutableState,
    ) -> Result<Option<SayItContext>> {
        let Some(product) = self.product_context(state, Purpose::GleanItStructure)? else {
            return Ok(None);
        };
        let metadata = product.record.metadata.as_ref().ok_or_else(storage)?;
        Ok(Some(SayItContext {
            consumer_id: metadata.consumer_id.clone().ok_or_else(storage)?,
            scope: product.record.resource_scope.clone().ok_or_else(storage)?,
            product,
        }))
    }

    pub(crate) fn product_context(
        &self,
        state: &mut DaemonMutableState,
        purpose: Purpose,
    ) -> Result<Option<ProductContext>> {
        let Some(record) = self.product_record(state, purpose)? else {
            return Ok(None);
        };
        let product = product_name(purpose);
        if purpose != Purpose::GleanItStructure
            && matches!(record.phase, Phase::Revoked | Phase::Cancelled)
        {
            return Ok(None);
        }
        if record.phase != Phase::Active {
            return Err(denied(&format!(
                "{product} Product 连接不可拉取；数据保持不变"
            )));
        }
        let metadata = record.metadata.as_ref().ok_or_else(storage)?;
        if metadata.expires_at_ms <= now_unix_ms() {
            return Err(GleanItError::CredentialRejected {
                detail: format!("{product} Product 已过期，请重新授权"),
            });
        }
        let tuple = family(&record)?.at_generation(metadata.generation)?;
        let device = state.kernel.spine().local_device().clone();
        let token = ProductTokenVault::new(
            state.kernel.spine_mut().store_mut(),
            record.binding.agent_id,
            &device,
        )
        .load_expected(&tuple)?;
        Ok(Some(ProductContext {
            binding: ProductBinding {
                agent_id: record.binding.agent_id,
                root: record.binding.root.clone(),
                owner_hash: record.binding.owner_hash.clone(),
                local_id: record.binding.local_id.clone(),
            },
            connection_id: metadata.id.clone(),
            record,
            token,
        }))
    }

    pub(crate) fn product_fence(
        &self,
        state: &mut DaemonMutableState,
        context: &ProductContext,
    ) -> Result<()> {
        if self.product_record(state, context.purpose())?.as_ref() != Some(&context.record)
            || context
                .record
                .metadata
                .as_ref()
                .ok_or_else(storage)?
                .expires_at_ms
                <= now_unix_ms()
        {
            return Err(denied(&format!(
                "{} 拉取期间 Product 绑定发生变化，结果未发布",
                product_name(context.purpose())
            )));
        }
        Ok(())
    }

    fn product_rejected(
        &self,
        state: &mut DaemonMutableState,
        context: &ProductContext,
    ) -> Result<()> {
        // Old errors cannot poison a replacement generation or changed owner pin.
        self.product_fence(state, context)?;
        let mut record = context.record.clone();
        record.phase = Phase::NeedsReauth;
        let device = state.kernel.spine().local_device().clone();
        save(state.kernel.spine_mut().store_mut(), &device, &record)
    }

    /// Every HTTP request is outside the daemon state lock, with a pin/record
    /// fence before sending and after receiving. Authorization failures persist
    /// only against the still-current generation.
    pub(crate) fn product_request<T>(
        &self,
        context: &ProductContext,
        rt: &tokio::runtime::Runtime,
        request: impl std::future::Future<Output = Result<T>>,
    ) -> Result<T> {
        {
            let mut state = self.state.lock().map_err(|_| storage())?;
            self.product_fence(&mut state, context)?;
        }
        let result = rt.block_on(request);
        let rejected = matches!(result, Err(GleanItError::CredentialRejected { .. }));
        // 用户可能已经在 JellIt 那边断开：确认过就把这边也收拾干净，不留着让他重新授权。
        let gone = rejected
            && context.purpose() == Purpose::Behavior
            && rt
                .block_on(self.product_client(context)?.revoked())
                .unwrap_or(false);
        let mut state = self.state.lock().map_err(|_| storage())?;
        self.product_fence(&mut state, context)?;
        if gone {
            let mut record = context.record.clone();
            record.phase = Phase::Cleanup;
            let device = state.kernel.spine().local_device().clone();
            save(state.kernel.spine_mut().store_mut(), &device, &record)?;
            self.cleanup_product(&mut state, &mut record)?;
            return Err(denied(&format!(
                "你已经在 {} 里断开了，这边也断开了",
                product_name(context.purpose())
            )));
        }
        if rejected {
            self.product_rejected(&mut state, context)?;
        }
        result
    }

    fn product_pin(&self, state: &DaemonMutableState) -> Result<(AgentId, String, String)> {
        let agent = state.kernel.spine().agent_id();
        if agent != self.runtime_info.agent_id {
            return Err(storage());
        }
        let root = state.persisted.root_pubkey()?;
        let owner = LocalPins::at(&self.config.gleanit_home).owner_hash(agent, &root)?;
        Ok((agent, hex_encode(&root), owner))
    }

    fn product_record(
        &self,
        state: &mut DaemonMutableState,
        purpose: Purpose,
    ) -> Result<Option<Record>> {
        let (agent, root, owner_hash) = self.product_pin(state)?;
        let device = state.kernel.spine().local_device().clone();
        let record = read_record(
            state.kernel.spine_mut().store_mut(),
            &device,
            agent,
            purpose,
        )?;
        if record
            .as_ref()
            .is_some_and(|r| r.binding.root != root || r.binding.owner_hash != owner_hash)
        {
            return Err(denied(
                "Product 连接与当前 Agent、签名根或所有者 pin 不一致",
            ));
        }
        Ok(record)
    }

    /// 这台机器上有没有登录过、确认过的账号。
    pub(crate) fn product_signed_in(&self) -> bool {
        self.state
            .lock()
            .is_ok_and(|state| self.product_pin(&state).is_ok())
    }

    /// 没办完的那一次是要做什么。
    pub(crate) fn pending_kind(&self, purpose: Purpose) -> Result<Option<Kind>> {
        let mut state = self.state.lock().map_err(|_| storage())?;
        Ok(self
            .product_record(&mut state, purpose)?
            .filter(|record| record.phase == Phase::Pending)
            .map(|record| record.kind))
    }

    fn cleanup_product(&self, state: &mut DaemonMutableState, record: &mut Record) -> Result<()> {
        let home = &self.config.gleanit_home;
        if record.purpose != Purpose::Feedback {
            let product = product_id(record.purpose);
            state.forget_reader(product)?;
            crate::product_giving::start_over(home, product)?;
            crate::access::forget_product(home, product)?;
            crate::product_desk::set_paused(home, record.purpose, false)?;
        }
        let device = state.kernel.spine().local_device().clone();
        let store = state.kernel.spine_mut().store_mut();
        ProductTokenVault::new(store, record.binding.agent_id, &device).revoke(&family(record)?)?;
        record.phase = Phase::Revoked;
        save(store, &device, record)
    }

    pub(crate) fn product_connection(&self, purpose: Purpose, command: Command) -> Result<View> {
        if matches!(command, Command::Status) {
            let mut state = self.state.lock().map_err(|_| storage())?;
            let record = self.product_record(&mut state, purpose)?;
            if let Some(r) = record.as_ref().filter(|r| r.phase == Phase::Active) {
                let device = state.kernel.spine().local_device().clone();
                let tuple = family(r)?
                    .at_generation(r.metadata.as_ref().ok_or_else(storage)?.generation)?;
                // Never choose a generation from the manifest or blob names.
                let _token = ProductTokenVault::new(
                    state.kernel.spine_mut().store_mut(),
                    r.binding.agent_id,
                    &device,
                )
                .load_expected(&tuple)?;
            }
            return Ok(view(purpose, record.as_ref()));
        }
        let _operation_gate = self.product_operations[slot(purpose)]
            .try_lock()
            .map_err(|_| denied("此 Product 连接正在处理授权，请等待当前操作结束"))?;
        match command {
            Command::Cancel {
                operation: expected,
            } => {
                let mut state = self.state.lock().map_err(|_| storage())?;
                let mut record = self
                    .product_record(&mut state, purpose)?
                    .ok_or_else(storage)?;
                if record.binding != expected || !record.cancellable() {
                    return Err(denied(
                        "只能取消尚未尝试目标请求的新连接；已可能触达目标的操作必须保留原 key 和范围",
                    ));
                }
                record.phase = Phase::Cancelled;
                let device = state.kernel.spine().local_device().clone();
                save(state.kernel.spine_mut().store_mut(), &device, &record)?;
                Ok(view(purpose, Some(&record)))
            }
            Command::Forget => {
                let mut state = self.state.lock().map_err(|_| storage())?;
                let device = state.kernel.spine().local_device().clone();
                let agent = state.kernel.spine().agent_id();
                // 不核对所有者：换过账号、对不上的那条正是要清掉的。
                let store = state.kernel.spine_mut().store_mut();
                let Some(mut record) = read_record(store, &device, agent, purpose)? else {
                    return Ok(view(purpose, None));
                };
                if record.metadata.is_some() {
                    self.cleanup_product(&mut state, &mut record)?;
                } else {
                    record.phase = Phase::Cancelled;
                    save(state.kernel.spine_mut().store_mut(), &device, &record)?;
                }
                Ok(view(purpose, Some(&record)))
            }
            Command::Begin {
                kind,
                resource_scope,
                give_back,
            } => {
                if kind == Kind::Connect && !EVERYTHING_OPEN {
                    match (purpose, give_back) {
                        (Purpose::GleanItStructure, false) | (Purpose::Behavior, true) => {}
                        (Purpose::GleanItStructure, true) => {
                            return Err(denied(
                                "现在只能读取 SayIt 的记录，把他记得的交回 SayIt 还没有开放",
                            ));
                        }
                        (Purpose::Behavior, false) => {
                            return Err(denied("接 JellIt 要同时同意把他记得的交过去"));
                        }
                        (Purpose::Feedback, _) => {
                            return Err(denied("向 JellIt 写反馈还没有开放"));
                        }
                    }
                }
                let mut state = self.state.lock().map_err(|_| storage())?;
                let mut prior = self.product_record(&mut state, purpose)?;
                if let Some(r) = prior.as_mut().filter(|r| r.phase == Phase::Cleanup) {
                    self.cleanup_product(&mut state, r)?;
                }
                if let Some(r) = prior.as_ref().filter(|r| r.phase == Phase::Pending) {
                    if r.kind != kind
                        || (resource_scope.is_some()
                            && (r.resource_scope != resource_scope || r.give_back != give_back))
                    {
                        return Err(denied("此连接有未完成授权；保持原操作和范围"));
                    }
                    return Ok(view(purpose, Some(r)));
                }
                if kind == Kind::Disconnect
                    && prior.as_ref().is_some_and(|r| r.phase == Phase::Revoked)
                {
                    return Ok(view(purpose, prior.as_ref()));
                }
                let active = prior
                    .as_ref()
                    .is_some_and(|r| matches!(r.phase, Phase::Active | Phase::NeedsReauth));
                if (kind == Kind::Connect && active) || (kind != Kind::Connect && !active) {
                    return Err(denied("Product 连接状态与操作不匹配"));
                }
                if purpose != Purpose::GleanItStructure && resource_scope.is_some() {
                    return Err(denied("JellIt 不接受 SayIt 项目范围"));
                }
                if give_back && (purpose == Purpose::Feedback || kind != Kind::Connect) {
                    return Err(denied("只有新接的时候能选择交回；已经接上的先断开再接"));
                }
                let scope = if kind == Kind::Connect {
                    resource_scope
                } else {
                    if resource_scope.is_some() {
                        return Err(denied("重新授权和断开沿用已固定的资源范围"));
                    }
                    prior.as_ref().and_then(|r| r.resource_scope.clone())
                };
                let (agent_id, root, owner_hash) = self.product_pin(&state)?;
                let record = Record {
                    version: 1,
                    binding: OperationRef {
                        agent_id,
                        root,
                        owner_hash,
                        key: uuid::Uuid::new_v4().to_string(),
                        local_id: prior
                            .as_ref()
                            .map(|r| r.binding.local_id.clone())
                            .unwrap_or_else(|| uuid::Uuid::new_v4().to_string()),
                    },
                    purpose,
                    resource_scope: scope,
                    kind,
                    phase: Phase::Pending,
                    target_attempt: TargetAttempt::NotAttempted,
                    give_back: if kind == Kind::Connect {
                        give_back
                    } else {
                        prior.as_ref().is_some_and(|r| r.give_back)
                    },
                    prior_metadata: if kind == Kind::Connect {
                        None
                    } else {
                        prior.as_ref().and_then(|r| r.metadata.clone())
                    },
                    metadata: if kind == Kind::Connect {
                        None
                    } else {
                        prior.take().and_then(|r| r.metadata)
                    },
                };
                // Validate resources now, without inventing an authenticated subject.
                if purpose == Purpose::GleanItStructure {
                    wire::Contract::sayit(
                        "validation-only",
                        &agent_id.to_string(),
                        record
                            .resource_scope
                            .as_ref()
                            .ok_or_else(|| denied("SayIt 连接必须明确选择项目范围"))?
                            .project_ids()
                            .map(<[String]>::to_vec),
                        record.give_back,
                    )
                    .map_err(transport)?;
                }
                let device = state.kernel.spine().local_device().clone();
                save(state.kernel.spine_mut().store_mut(), &device, &record)?;
                Ok(view(purpose, Some(&record)))
            }
            Command::Authorize {
                operation: expected,
                owner,
                grant,
            } => {
                let mut record = {
                    let mut state = self.state.lock().map_err(|_| storage())?;
                    let mut r = self
                        .product_record(&mut state, purpose)?
                        .ok_or_else(storage)?;
                    if r.binding != expected {
                        return Err(denied("Product 授权不属于当前操作"));
                    }
                    if r.phase == Phase::Cancelled {
                        return Err(denied("此 Product 连接操作已取消"));
                    }
                    if r.phase == Phase::Cleanup {
                        self.cleanup_product(&mut state, &mut r)?;
                    }
                    if r.phase != Phase::Pending {
                        return Ok(view(purpose, Some(&r)));
                    }
                    r
                };
                let rt = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .map_err(|_| storage())?;
                let oauth = self.product_oauth()?;
                let http = self.product_http()?;
                let first_attempt = record.target_attempt == TargetAttempt::NotAttempted;
                let product = self.product_client_of(&record)?;
                let (result, subject) = rt.block_on(async {
                    let subject = oauth.owner_subject(&owner).await?;
                    if deletion_capability(&subject) != record.binding.owner_hash {
                        return Err(denied("授权账号与已确认的本机所有者不一致"));
                    }
                    let token = oauth
                        .redeem(Consent::Product(granted(&record)), &grant)
                        .await?;
                    reject_mismatched_grant(&token, &subject, granted(&record))?;
                    let op = operation(&record, &subject)?;
                    let access = wire::AccessToken::new(token).map_err(transport)?;
                    // Commit uncertainty BEFORE any target I/O. Failed writes leave the
                    // unsent intent cancellable; unknown results can never reset it.
                    {
                        let mut state = self.state.lock().map_err(|_| storage())?;
                        if self.product_record(&mut state, purpose)?.as_ref() != Some(&record) {
                            return Err(denied("授权期间 Product 操作发生变化"));
                        }
                        if record.target_attempt == TargetAttempt::NotAttempted {
                            let mut attempting = record.clone();
                            attempting.target_attempt = TargetAttempt::MayHaveReachedTarget;
                            let device = state.kernel.spine().local_device().clone();
                            save(state.kernel.spine_mut().store_mut(), &device, &attempting)?;
                            record = attempting;
                        }
                    }
                    if let Some(client) = product
                        .as_ref()
                        .filter(|_| record.kind == Kind::Disconnect && record.give_back)
                    {
                        // 先把交回去的清空。清不掉也照样断开：撤销连接时对方会一并清掉。
                        let _ = client.put_context(&[]).await;
                    }
                    let mut result = http.execute(&op, &access).await;
                    if let (
                        Err(wire::TransportError::Stale | wire::TransportError::Conflict),
                        Some(client),
                    ) = (&result, &product)
                        && client.revoked().await?
                    {
                        // 用户已经在产品那边断开过。
                        result = Err(wire::TransportError::ConnectionGone);
                    }
                    Ok((result, subject))
                })?;
                let mut state = self.state.lock().map_err(|_| storage())?;
                if self.product_record(&mut state, purpose)?.as_ref() != Some(&record) {
                    return Err(denied("目标结果与当前 Product 操作不一致"));
                }
                let mut completed = record.clone();
                match result {
                    Err(wire::TransportError::NotReady) if first_attempt => {
                        completed.target_attempt = TargetAttempt::NotAttempted;
                        let device = state.kernel.spine().local_device().clone();
                        save(state.kernel.spine_mut().store_mut(), &device, &completed)?;
                        return Err(transport(wire::TransportError::NotReady));
                    }
                    Err(error @ (wire::TransportError::Stale | wire::TransportError::Conflict))
                        if record.kind != Kind::Connect =>
                    {
                        // 这个操作键对方不会再认，换一个新的才能重试。
                        completed.binding.key = uuid::Uuid::new_v4().to_string();
                        let device = state.kernel.spine().local_device().clone();
                        save(state.kernel.spine_mut().store_mut(), &device, &completed)?;
                        return Err(transport(error));
                    }
                    Ok(wire::ConnectionReply::Issued(issued)) => {
                        if record.kind == Kind::Disconnect {
                            return Err(storage());
                        }
                        completed.metadata = Some(Metadata {
                            id: issued.metadata.connection_id().as_str().into(),
                            generation: issued.metadata.generation(),
                            expires_at_ms: issued.metadata.expires_at_ms(),
                            consumer_id: issued.metadata.consumer_id().map(str::to_owned),
                        });
                        completed.phase = Phase::Active;
                        let tuple =
                            family(&completed)?.at_generation(issued.metadata.generation())?;
                        let device = state.kernel.spine().local_device().clone();
                        let store = state.kernel.spine_mut().store_mut();
                        let mut rows =
                            ProductTokenVault::new(store, completed.binding.agent_id, &device)
                                .prepare(
                                    &tuple,
                                    ProductToken::new(issued.token.into_secret()),
                                    record.kind == Kind::Reauthorize,
                                )?;
                        rows.push(sealed_record(store, &device, &completed)?);
                        // value + manifest + expected tuple + completed intent: ONE transaction.
                        store.put_private_blobs_atomically(
                            &rows
                                .iter()
                                .map(|(k, v)| (k.as_str(), v.as_str()))
                                .collect::<Vec<_>>(),
                        )?;
                        if completed.give_back && record.kind == Kind::Connect {
                            state.new_reader(product_id(purpose), &subject)?;
                        }
                    }
                    Ok(wire::ConnectionReply::Revoked(_))
                    | Err(wire::TransportError::ConnectionGone) => {
                        if record.metadata.is_none() {
                            return Err(storage());
                        }
                        completed.phase = Phase::Cleanup;
                        let device = state.kernel.spine().local_device().clone();
                        save(state.kernel.spine_mut().store_mut(), &device, &completed)?;
                        self.cleanup_product(&mut state, &mut completed)?;
                    }
                    Err(error) => return Err(transport(error)),
                }
                if completed.phase != Phase::Revoked && completed.give_back {
                    crate::access::note_stranger(&self.config.gleanit_home, product_id(purpose))?;
                }
                Ok(view(purpose, Some(&completed)))
            }
            Command::Status => Err(storage()),
        }
    }

    /// 已有的连接，用它自己的凭据去清空、去问状态。
    fn product_client_of(&self, record: &Record) -> Result<Option<ProductClient>> {
        let Some(metadata) = record
            .prior_metadata
            .as_ref()
            .filter(|_| record.purpose != Purpose::Feedback)
        else {
            return Ok(None);
        };
        let tuple = family(record)?.at_generation(metadata.generation)?;
        let token = {
            let mut state = self.state.lock().map_err(|_| storage())?;
            let device = state.kernel.spine().local_device().clone();
            ProductTokenVault::new(
                state.kernel.spine_mut().store_mut(),
                record.binding.agent_id,
                &device,
            )
            .load_expected(&tuple)?
        };
        self.client_for(record.purpose, token.expose()).map(Some)
    }

    fn client_for(&self, purpose: Purpose, token: &str) -> Result<ProductClient> {
        let target = if purpose == Purpose::GleanItStructure {
            wire::Target::SayIt
        } else {
            wire::Target::JellIt
        };
        #[cfg(feature = "product-test-support")]
        if let Some(addr) = self.config.product_test_origin {
            return ProductClient::for_loopback(target, addr, token);
        }
        ProductClient::new(target, token)
    }

    /// 交回去用的接口两边相同，按这条连接连到哪一款来选。
    pub(crate) fn product_client(&self, context: &ProductContext) -> Result<ProductClient> {
        self.client_for(context.purpose(), context.token.expose())
    }

    pub(crate) fn jellit_client(&self, token: &str) -> Result<JellItClient> {
        #[cfg(feature = "product-test-support")]
        if let Some(addr) = self.config.product_test_origin {
            return JellItClient::for_loopback(addr, token);
        }
        JellItClient::new(token)
    }

    pub(crate) fn sayit_client(&self, token: &str) -> Result<SayItClient> {
        #[cfg(feature = "product-test-support")]
        if let Some(addr) = self.config.product_test_origin {
            return SayItClient::for_loopback(addr, token);
        }
        SayItClient::new(token)
    }

    fn product_oauth(&self) -> Result<BehaviorClient> {
        #[cfg(feature = "product-test-support")]
        if let Some(addr) = self.config.product_test_origin {
            return BehaviorClient::for_loopback(addr);
        }
        BehaviorClient::new()
    }
    fn product_http(&self) -> Result<wire::Client> {
        #[cfg(feature = "product-test-support")]
        if let Some(addr) = self.config.product_test_origin {
            return wire::Client::for_loopback(addr).map_err(transport);
        }
        wire::Client::new().map_err(transport)
    }
}
