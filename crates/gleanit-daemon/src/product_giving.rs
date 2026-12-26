//! 交回去：把用户同意的几条封好，放到产品那边，让那一款也认得他。
//!
//! 挑哪几类由工具页上这款产品的开关决定；内容只封给用户核对过短码的那把库公钥，云端打不开。
//! 接上与换代后跟上照 `causally.vault.v1` 4.3。用户在产品里删掉的，编号或摘要相同的不再送。

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use gleanit_crypto::hex_encode;
use gleanit_crypto::product_envelope::{
    FollowError, LibraryPin, PRODUCT_PUBLIC_LEN, ReaderKey, link_commitment, open_envelope,
    product_public, product_public_text, seal_envelope,
};
use gleanit_ewave::{Conscience, MemoryEntry};
use gleanit_fabric::product_client::{ContextItem, ContextOutcome, ProductClient};
use gleanit_redact::Kind;
use gleanit_types::{AgentId, GleanItError, Result};
use hmac::{Hmac, Mac};
use rand_core::{OsRng, RngCore};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

use crate::access::{HostAccess, access_of};
use crate::daemon::{DaemonMutableState, SharedDaemonCore, now_unix_ms, write_private_file_atomic};
use crate::product_connections::{ProductContext, Purpose, product_id, product_name, slot};
use crate::product_tokens::ProductTokenVault;
use crate::sea_ops::{
    SEA_ACTOR_OWNER, SEA_ACTOR_OWNER_EVIDENCE, is_about_us, is_about_user, product_of,
};
use gleanit_spine::{AtomicPrivateBlobStore, MaterializedStore};

const MAX_ITEMS: usize = 40;
const MAX_TEXT_CHARS: usize = 400;
/// 十分钟内最多接三次：每多一次，云端就多一次猜中短码的机会。
const LINK_WINDOW_MS: u64 = 10 * 60 * 1000;
const LINKS_PER_WINDOW: usize = 3;

/// 卡片里的一条（`ewave.context.card.v1` 的 item）。字段按字母排，写出来就是规范 JSON。
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
struct CardItem {
    at: u64,
    authority: String,
    kind: &'static str,
    origin: &'static str,
    provenance: &'static str,
    #[serde(rename = "ref", skip_serializing_if = "Option::is_none")]
    reference: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    subject: Option<&'static str>,
    text: String,
}

/// 名字那一条的 `ref`：产品凭它知道该怎么称呼这个 agent。
const NAME_REF: &str = "agent-name";

/// 本机作为读者的钥匙，以及它认准的库公钥。只以本设备能开的密文落盘，断开时整份删掉。
#[derive(Serialize, Deserialize)]
struct ReaderRecord {
    version: u32,
    private: Zeroizing<String>,
    /// 摘要用的钥匙：对方看得到摘要，没有这把钥匙猜不出内容。
    digest: Zeroizing<String>,
    /// 用户在账号服务里的编号，授权时由本机自己取得。
    sub: String,
    /// 用户核对过短码的库公钥。
    pin: Option<LibraryPin>,
    /// 库公钥对不上过：停写，直到用户重新接一次。
    stopped: bool,
    linking: Option<Linking>,
    /// 最近几次发起接上的时刻。
    asked_ms: Vec<u64>,
}

/// 正在接上的一次。
#[derive(Serialize, Deserialize)]
struct Linking {
    a: Zeroizing<String>,
    /// 用户在产品里点开之后：对方的随机数与库公钥，以及屏幕上的六位数。
    shown: Option<(LibraryPin, String)>,
}

fn random() -> [u8; 32] {
    let mut raw = [0; 32];
    OsRng.fill_bytes(&mut raw);
    raw
}

fn bytes32(text: &str) -> Result<[u8; 32]> {
    URL_SAFE_NO_PAD
        .decode(text)
        .ok()
        .and_then(|raw| raw.try_into().ok())
        .ok_or_else(unreadable)
}

impl ReaderRecord {
    fn fresh(sub: &str) -> Self {
        Self {
            version: 2,
            private: Zeroizing::new(URL_SAFE_NO_PAD.encode(&ReaderKey::generate().secret()[..])),
            digest: Zeroizing::new(URL_SAFE_NO_PAD.encode(random())),
            sub: String::from(sub),
            pin: None,
            stopped: false,
            linking: None,
            asked_ms: Vec::new(),
        }
    }

    fn key(&self) -> Result<ReaderKey> {
        URL_SAFE_NO_PAD
            .decode(self.private.as_bytes())
            .ok()
            .map(Zeroizing::new)
            .and_then(|raw| ReaderKey::from_secret(&raw))
            .ok_or_else(unreadable)
    }

    /// 能不能再发起一次；能就记上。时钟拨回过的，记在将来的当作现在。
    fn ask(&mut self, now: u64) -> bool {
        self.asked_ms.iter_mut().for_each(|at| *at = (*at).min(now));
        self.asked_ms.retain(|at| now - *at < LINK_WINDOW_MS);
        let allowed = self.asked_ms.len() < LINKS_PER_WINDOW;
        if allowed {
            self.asked_ms.push(now);
        }
        allowed
    }
}

fn denied(detail: &str) -> GleanItError {
    GleanItError::PermissionDenied {
        detail: String::from(detail),
    }
}

fn unreadable() -> GleanItError {
    GleanItError::IntegrityViolation {
        detail: String::from("本机与产品往来的钥匙读不出来"),
    }
}

fn blob_name(agent: AgentId, product: &str) -> String {
    format!("product-reader/v1/{agent}/{product}")
}

impl DaemonMutableState {
    fn reader(&mut self, product: &str) -> Result<ReaderRecord> {
        let agent = self.kernel.spine().agent_id();
        let device = self.kernel.spine().local_device().clone();
        let name = blob_name(agent, product);
        let store = self.kernel.spine_mut().store_mut();
        let sealed = store.get_private_blob(&name)?.ok_or_else(unreadable)?;
        let raw = ProductTokenVault::new(store, agent, &device).open_json(&name, &sealed)?;
        serde_json::from_slice(&raw).map_err(|_| unreadable())
    }

    fn save_reader(&mut self, product: &str, record: &ReaderRecord) -> Result<()> {
        let agent = self.kernel.spine().agent_id();
        let device = self.kernel.spine().local_device().clone();
        let name = blob_name(agent, product);
        let raw = Zeroizing::new(serde_json::to_vec(record).map_err(|_| unreadable())?);
        let store = self.kernel.spine_mut().store_mut();
        let sealed = ProductTokenVault::new(store, agent, &device).seal_json(&name, &raw)?;
        store.put_private_blobs_atomically(&[(&name, &sealed)])
    }

    /// 新接上一次：钥匙全部新生成，要重新核对短码。
    pub(crate) fn new_reader(&mut self, product: &str, sub: &str) -> Result<()> {
        self.save_reader(product, &ReaderRecord::fresh(sub))
    }

    pub(crate) fn forget_reader(&mut self, product: &str) -> Result<()> {
        let name = blob_name(self.kernel.spine().agent_id(), product);
        self.kernel
            .spine_mut()
            .store_mut()
            .delete_private_blob(&name)
    }

    /// 打开产品封给本机的一份内容；明文是 `{"d": …}`。
    pub(crate) fn open_from_product(
        &mut self,
        product: &str,
        place: &str,
        envelope: &[u8],
    ) -> Result<serde_json::Value> {
        let key = self.reader(product)?.key()?;
        let plain = open_envelope(&key, place, envelope).map_err(|error| {
            GleanItError::IntegrityViolation {
                detail: format!("打不开 {product} 封给本机的内容（{error}）"),
            }
        })?;
        serde_json::from_slice::<serde_json::Value>(&plain)
            .ok()
            .and_then(|mut value| value.get_mut("d").map(serde_json::Value::take))
            .ok_or_else(|| GleanItError::SerializationError {
                detail: format!("{product} 封给本机的内容格式不对"),
            })
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Given {
    id: String,
    digest: String,
}

/// 上一次交回去的是哪几条，以及用户在产品里删掉的。只有编号与摘要。
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
struct GivingState {
    given: Vec<Given>,
    /// 上一次封给第几代。
    generation: Option<u64>,
    refused: BTreeSet<String>,
    at_ms: Option<u64>,
    paused: bool,
}

fn state_file(product: &str) -> String {
    format!("{product}/giving.json")
}

fn load(glit_home: &Path, product: &str) -> Result<GivingState> {
    let file = state_file(product);
    match fs::read(glit_home.join(&file)) {
        Ok(raw) => serde_json::from_slice(&raw).map_err(|_| GleanItError::IntegrityViolation {
            detail: format!("{file} 读不懂，先不交回任何内容"),
        }),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(GivingState::default()),
        Err(e) => Err(GleanItError::StorageError {
            detail: format!("读不到 {file}: {e}"),
        }),
    }
}

fn save(glit_home: &Path, product: &str, state: &GivingState) -> Result<()> {
    let bytes = serde_json::to_vec(state).map_err(|e| GleanItError::SerializationError {
        detail: e.to_string(),
    })?;
    write_private_file_atomic(&glit_home.join(state_file(product)), &bytes)
}

/// 断开之后：交过什么不再记着，用户删过的编号还记着，重新接上也不送。
pub(crate) fn start_over(glit_home: &Path, product: &str) -> Result<()> {
    if !glit_home.join(state_file(product)).exists() {
        return Ok(());
    }
    let refused = load(glit_home, product)?.refused;
    save(
        glit_home,
        product,
        &GivingState {
            refused,
            ..GivingState::default()
        },
    )
}

/// 编号由来源条目算出，每台机器一样；看不出内容。
fn item_id(product: &str, source: &str) -> String {
    let digest = Sha256::digest(format!("gleanit-context/1|{product}|{source}").as_bytes());
    format!("ctx_{}", &hex_encode(&digest)[..24])
}

const ALIASES: &[&str] = &[
    "指的是",
    "外号",
    "昵称",
    "简称",
    "又叫",
    "说的是",
    "stands for",
    "is short for",
];
const RELATIONS: &[&str] = &[
    "妻子",
    "丈夫",
    "老婆",
    "老公",
    "爸",
    "妈",
    "父亲",
    "母亲",
    "儿子",
    "女儿",
    "哥哥",
    "姐姐",
    "弟弟",
    "妹妹",
    "朋友",
    "同事",
    "老板",
    "老师",
    "同学",
    "搭档",
    "wife",
    "husband",
    "friend",
    "colleague",
    "daughter",
    "son ",
    "mother",
    "father",
];
const NAMES: &[&str] = &[
    "用户叫",
    "用户名叫",
    "用户的名字",
    "The user's name",
    "user is called",
];

fn kind_of(memory: &MemoryEntry) -> &'static str {
    let has = |words: &[&str]| words.iter().any(|word| memory.content.contains(word));
    if has(ALIASES) {
        "alias"
    } else if has(RELATIONS) {
        "relation"
    } else if has(NAMES) {
        "identity"
    } else if is_about_user(memory) {
        "preference"
    } else {
        "episode"
    }
}

/// 含凭据、证件号、银行卡号的不交出去。
fn carries_secret(text: &str) -> bool {
    let mut redactor = gleanit_redact::Redactor::new([]);
    redactor.redact(text);
    let counts = redactor.counts();
    [Kind::Secret, Kind::Id, Kind::Card]
        .iter()
        .any(|kind| counts.contains_key(kind))
}

/// 挑出要交回的：称呼与关系在前，新的在前，最多 40 条。
fn choose(product: &str, conscience: &Conscience, access: &HostAccess) -> Vec<(String, CardItem)> {
    let mut chosen: Vec<(String, CardItem)> = conscience
        .memories
        .iter()
        .filter(|m| m.invalid_at_ms.is_none() && !m.muted && !m.untrusted)
        .filter(|m| product_of(m) != Some(product) && access.sees(m))
        // 你们之间的约定单独有开关，不混进「关于你的」。
        .filter(|m| !is_about_us(m) || access.us)
        .filter(|m| {
            (1..=MAX_TEXT_CHARS).contains(&m.content.chars().count()) && !carries_secret(&m.content)
        })
        .map(|m| {
            let said = [SEA_ACTOR_OWNER, SEA_ACTOR_OWNER_EVIDENCE]
                .contains(&m.provenance.written_by.as_str());
            (
                m.id.clone(),
                CardItem {
                    at: m.valid_from_ms,
                    authority: serde_json::to_value(m.authority)
                        .ok()
                        .and_then(|v| v.as_str().map(str::to_owned))
                        .unwrap_or_default(),
                    kind: kind_of(m),
                    origin: "gleanit",
                    provenance: if said { "user_said" } else { "model_inference" },
                    reference: None,
                    subject: None,
                    text: m.content.clone(),
                },
            )
        })
        .collect();
    let rank = |kind: &str| match kind {
        "alias" => 0,
        "relation" => 1,
        "identity" => 2,
        "preference" => 3,
        _ => 4,
    };
    chosen.sort_by(|(a_id, a), (b_id, b)| {
        rank(a.kind)
            .cmp(&rank(b.kind))
            .then(b.at.cmp(&a.at))
            .then_with(|| a_id.cmp(b_id))
    });
    if access.myself
        && let Some(name) = crate::naming::own_name(conscience)
    {
        chosen.insert(
            0,
            (
                String::from("name"),
                CardItem {
                    at: 0,
                    authority: String::from("SELF_SOFT"),
                    kind: "thing",
                    origin: "gleanit",
                    provenance: "user_said",
                    reference: Some(NAME_REF),
                    subject: Some("陪着用户的 agent"),
                    text: String::from(name),
                },
            ),
        );
    }
    chosen.truncate(MAX_ITEMS);
    chosen
}

fn digest(key: &[u8], plain: &str) -> Result<String> {
    let mut mac = <Hmac<Sha256> as Mac>::new_from_slice(key).map_err(|_| unreadable())?;
    mac.update(plain.as_bytes());
    Ok(hex_encode(&mac.finalize().into_bytes()))
}

/// 接上的一步。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LinkStep {
    /// 发起一次，并看看用户在产品里点开没有。
    Ask,
    /// 用户说两边的数一样。
    Same,
    /// 不一样，或者不接了。
    Stop,
}

/// 界面与命令行看到的：正交出去什么、接到哪一步。
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GivingView {
    pub product: String,
    /// 连接时同意过交回。
    pub allowed: bool,
    /// 用户核对过短码。
    pub paired: bool,
    /// 要与产品那边核对的六位数。
    pub code: Option<String>,
    /// 库公钥对不上过，停着，要重新接一次。
    pub stopped: bool,
    /// 用户在产品里停用了。
    pub paused: bool,
    pub last_given_ms: Option<u64>,
    /// 现在会交出去的每一条原文。
    pub items: Vec<GivingItem>,
    /// 用户在产品里删掉、不会再送的条数。
    pub refused: usize,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GivingItem {
    pub kind: String,
    pub text: String,
    pub refused: bool,
}

impl SharedDaemonCore {
    pub(crate) fn product_giving(&self, purpose: Purpose) -> Result<GivingView> {
        let product = product_id(purpose);
        let home = &self.config.gleanit_home;
        let mut state = self.state.lock().map_err(|_| unreadable())?;
        let mut view = GivingView {
            product: String::from(product),
            ..GivingView::default()
        };
        if !self
            .product_context(&mut state, purpose)?
            .is_some_and(|context| context.gives_back())
        {
            return Ok(view);
        }
        let progress = load(home, product)?;
        let record = state.reader(product)?;
        view.allowed = true;
        view.paired = record.pin.is_some() && !record.stopped;
        view.stopped = record.stopped;
        view.code = record
            .linking
            .and_then(|linking| linking.shown)
            .map(|(_, code)| code);
        view.items = choose(product, &state.conscience, &access_of(home, product))
            .into_iter()
            .map(|(source, item)| GivingItem {
                refused: progress.refused.contains(&item_id(product, &source)),
                kind: String::from(item.kind),
                text: match item.subject {
                    Some(subject) => format!("{subject}：{}", item.text),
                    None => item.text,
                },
            })
            .collect();
        view.refused = progress.refused.len();
        view.paused = progress.paused;
        view.last_given_ms = progress.at_ms;
        Ok(view)
    }

    /// 用户在产品里删掉的几条，记下来不再送。
    pub(crate) fn product_refused(&self, product: &str, gone: Vec<(String, String)>) -> Result<()> {
        if gone.is_empty() {
            return Ok(());
        }
        let home = &self.config.gleanit_home;
        let mut progress = load(home, product)?;
        for (id, digest) in gone {
            progress.given.retain(|given| given.id != id);
            progress.refused.extend([id, digest]);
        }
        save(home, product, &progress)
    }

    /// 接上的一步：先只亮出承诺，用户在产品里点开之后两边各显示六位数，
    /// 用户说一样才认那把库公钥。
    pub(crate) fn product_link(&self, purpose: Purpose, step: LinkStep) -> Result<GivingView> {
        let (product, name) = (product_id(purpose), product_name(purpose));
        let _gate = self.product_operations[slot(purpose)]
            .try_lock()
            .map_err(|_| denied(&format!("{name} 正在处理别的操作，稍等再试")))?;
        let (context, mut record) = {
            let mut state = self.state.lock().map_err(|_| unreadable())?;
            let context = self
                .product_context(&mut state, purpose)?
                .filter(ProductContext::gives_back)
                .ok_or_else(|| denied(&format!("没有接上 {name}，或接的时候没有选择交回")))?;
            let record = state.reader(product)?;
            (context, record)
        };
        match step {
            LinkStep::Stop => record.linking = None,
            LinkStep::Same => {
                let (pin, _) = record
                    .linking
                    .take()
                    .and_then(|linking| linking.shown)
                    .ok_or_else(|| {
                        denied(&format!("屏幕上还没有六位数，先在 {name} 里点开这个请求"))
                    })?;
                record.pin = Some(pin);
                record.stopped = false;
            }
            LinkStep::Ask => self.ask_link(&context, &mut record)?,
        }
        {
            let mut state = self.state.lock().map_err(|_| unreadable())?;
            self.product_fence(&mut state, &context)?;
            state.save_reader(product, &record)?;
        }
        self.product_giving(purpose)
    }

    fn ask_link(&self, context: &ProductContext, record: &mut ReaderRecord) -> Result<()> {
        let (product, name) = (
            product_id(context.purpose()),
            product_name(context.purpose()),
        );
        if record
            .linking
            .as_ref()
            .is_some_and(|linking| linking.shown.is_some())
        {
            return Ok(());
        }
        if record.linking.is_none() {
            if !record.ask(now_unix_ms()) {
                return Err(denied("十分钟里已经试过三次，过一会儿再接"));
            }
            if record.stopped {
                // 对不上过的那次作废，钥匙也换新的。
                let asked_ms = std::mem::take(&mut record.asked_ms);
                *record = ReaderRecord {
                    asked_ms,
                    ..ReaderRecord::fresh(&record.sub)
                };
            }
            record.linking = Some(Linking {
                a: Zeroizing::new(URL_SAFE_NO_PAD.encode(random())),
                shown: None,
            });
            // 先记下这一次，再发出去。
            let mut state = self.state.lock().map_err(|_| unreadable())?;
            self.product_fence(&mut state, context)?;
            state.save_reader(product, record)?;
        }
        let key = record.key()?;
        let linking = record.linking.as_mut().ok_or_else(unreadable)?;
        let a = bytes32(&linking.a)?;
        let commit = link_commitment(key.public(), &a);
        let rt = crate::sayit_pull::runtime()?;
        let client = self.product_client(context)?;
        let reply = self
            .product_request(context, &rt, client.put_reader(&commit, None))?
            .ok_or_else(|| denied(&format!("{name} 还没开放交回，这次没有接上")))?;
        let (Some(b), Some(generation), Some(library)) = (reply.b, reply.generation, reply.library)
        else {
            return Ok(());
        };
        let pin = LibraryPin {
            sub: record.sub.clone(),
            product: String::from(product),
            generation,
            library: product_public(&library)
                .ok_or_else(|| denied(&format!("{name} 给的公钥不对")))?,
        };
        let code = pin
            .short_code(key.public(), &a, &bytes32(&b)?)
            .ok_or_else(unreadable)?;
        let public = product_public_text(key.public());
        self.product_request(
            context,
            &rt,
            client.put_reader(&commit, Some((&public, &linking.a))),
        )?;
        linking.shown = Some((pin, code));
        Ok(())
    }

    /// 与产品现在用的库公钥核对；换过代就凭旧一代的作证跟上。现在不能写时为 `None`。
    fn follow_library(
        &self,
        context: &ProductContext,
        rt: &tokio::runtime::Runtime,
        client: &ProductClient,
        record: &mut ReaderRecord,
    ) -> Result<Option<LibraryPin>> {
        let product = product_id(context.purpose());
        let Some(pin) = record.pin.clone().filter(|_| !record.stopped) else {
            return Ok(None);
        };
        let Some(now) = self.product_request(context, rt, client.library())? else {
            return Ok(None);
        };
        let followed = pin.follow(
            &record.key()?,
            &now.product,
            now.generation,
            &now.public,
            &now.next,
        );
        match &followed {
            Ok(new) if *new == pin => return Ok(Some(pin)),
            Ok(new) => record.pin = Some(new.clone()),
            // 对方给的比手里的旧：这次不写，下次再取。
            Err(FollowError::RolledBack) => return Ok(None),
            Err(FollowError::Tampered) => record.stopped = true,
        }
        {
            let mut state = self.state.lock().map_err(|_| unreadable())?;
            self.product_fence(&mut state, context)?;
            state.save_reader(product, record)?;
        }
        followed
            .map(Some)
            .map_err(|_| GleanItError::IntegrityViolation {
                detail: format!(
                    "{} 换过钥匙，要重新接一下：glit {product} link",
                    product_name(context.purpose())
                ),
            })
    }

    /// 跟在一次拉取后面：把现在该交的整份交过去。没有变化就不发请求。
    pub(crate) fn give_back(
        &self,
        context: &ProductContext,
        rt: &tokio::runtime::Runtime,
        client: &ProductClient,
    ) -> Result<()> {
        if !context.gives_back() {
            return Ok(());
        }
        let product = product_id(context.purpose());
        let home = &self.config.gleanit_home;
        let mut record = {
            let mut state = self.state.lock().map_err(|_| unreadable())?;
            state.reader(product)?
        };
        let mut progress = load(home, product)?;
        // 写的那一刻对方恰好换了代，就重新取一次再封，只重来一次。
        for _ in 0..2 {
            let Some(pin) = self.follow_library(context, rt, client, &mut record)? else {
                return Ok(());
            };
            let (given, plain) = self.to_give(product, &record, &progress)?;
            if given == progress.given
                && progress.generation == Some(pin.generation)
                && !progress.paused
            {
                return Ok(());
            }
            let items = sealed_items(product, &given, &plain, &pin.library)?;
            match self.product_request(context, rt, client.put_context(&items))? {
                ContextOutcome::Moved => {}
                ContextOutcome::NotOpen => return Ok(()),
                ContextOutcome::Paused => {
                    progress.paused = true;
                    return save(home, product, &progress);
                }
                ContextOutcome::Stored(refused) => {
                    progress.given = given
                        .into_iter()
                        .filter(|item| !refused.contains(&item.id))
                        .collect();
                    progress.refused.extend(refused);
                    progress.generation = Some(pin.generation);
                    progress.at_ms = Some(now_unix_ms());
                    progress.paused = false;
                    return save(home, product, &progress);
                }
            }
        }
        Ok(())
    }

    fn to_give(
        &self,
        product: &str,
        record: &ReaderRecord,
        progress: &GivingState,
    ) -> Result<(Vec<Given>, Vec<String>)> {
        let home = &self.config.gleanit_home;
        let key = Zeroizing::new(bytes32(&record.digest)?);
        let chosen = {
            let state = self.state.lock().map_err(|_| unreadable())?;
            choose(product, &state.conscience, &access_of(home, product))
        };
        let mut given = Vec::new();
        let mut plain = Vec::new();
        for (source, item) in chosen {
            let id = item_id(product, &source);
            let text = serde_json::to_string(&item).map_err(|_| unreadable())?;
            let digest = digest(&key[..], &text)?;
            if progress.refused.contains(&id) || progress.refused.contains(&digest) {
                continue;
            }
            given.push(Given { id, digest });
            plain.push(text);
        }
        Ok((given, plain))
    }
}

/// 卡的明文是 `{"d": <这一条>, "r": null}`，规范 JSON。
fn sealed_items(
    product: &str,
    given: &[Given],
    plain: &[String],
    library: &[u8; PRODUCT_PUBLIC_LEN],
) -> Result<Vec<ContextItem>> {
    given
        .iter()
        .zip(plain)
        .map(|(given, text)| {
            Ok(ContextItem {
                sealed: seal_envelope(
                    &format!("{product}/card/{}/context", given.id),
                    format!("{{\"d\":{text},\"r\":null}}").as_bytes(),
                    &[*library],
                )
                .map_err(|_| unreadable())?,
                id: given.id.clone(),
                digest: given.digest.clone(),
            })
        })
        .collect()
}
