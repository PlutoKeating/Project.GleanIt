//! 交回去：把用户同意的几条封好，放到产品那边，让那一款也认得他。
//!
//! 挑哪几类由工具页上这款产品的开关决定；内容只封给用户那台产品设备认过的库公钥，云端打不开。
//! 用户在产品里删掉的，编号或摘要相同的不再送。

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use gleanit_crypto::hex_encode;
use gleanit_crypto::product_envelope::{
    PRODUCT_PUBLIC_LEN, ReaderKey, open_envelope, pairing_note, pairing_tag_ok, product_public,
    product_public_text, seal_envelope,
};
use gleanit_ewave::{Conscience, MemoryEntry};
use gleanit_fabric::sayit::{SayItClient, SayItContextItem};
use gleanit_redact::Kind;
use gleanit_types::{AgentId, GleanItError, Result};
use hmac::{Hmac, Mac};
use rand_core::{OsRng, RngCore};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use zeroize::{Zeroize, ZeroizeOnDrop, Zeroizing};

use crate::access::{HostAccess, access_of};
use crate::daemon::{DaemonMutableState, SharedDaemonCore, now_unix_ms, write_private_file_atomic};
use crate::product_connections::SayItContext;
use crate::product_tokens::ProductTokenVault;
use crate::sea_ops::{
    SEA_ACTOR_OWNER, SEA_ACTOR_OWNER_EVIDENCE, is_about_us, is_about_user, product_of,
};
use gleanit_spine::{AtomicPrivateBlobStore, MaterializedStore};

pub(crate) const SAYIT: &str = "sayit";
const STATE_FILE: &str = "sayit/giving.json";
const MAX_ITEMS: usize = 40;
const MAX_TEXT_CHARS: usize = 400;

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

/// 本机作为读者的钥匙与配对记录，只以本设备能开的密文落盘。
#[derive(Serialize, Deserialize, Zeroize, ZeroizeOnDrop)]
struct ReaderRecord {
    version: u32,
    private: String,
    /// 口信里的一次性秘密。
    note: String,
    /// 摘要用的钥匙：对方看得到摘要，没有这把钥匙猜不出内容。
    digest: String,
    /// 核对过标记的库公钥。
    library: Option<String>,
}

impl ReaderRecord {
    fn fresh() -> Self {
        let random = |bytes: usize| {
            let mut raw = Zeroizing::new(vec![0u8; bytes]);
            OsRng.fill_bytes(&mut raw);
            URL_SAFE_NO_PAD.encode(&raw[..])
        };
        Self {
            version: 1,
            private: URL_SAFE_NO_PAD.encode(&ReaderKey::generate().secret()[..]),
            note: random(16),
            digest: random(32),
            library: None,
        }
    }

    fn key(&self) -> Result<ReaderKey> {
        URL_SAFE_NO_PAD
            .decode(&self.private)
            .ok()
            .map(Zeroizing::new)
            .and_then(|raw| ReaderKey::from_secret(&raw))
            .ok_or_else(unreadable)
    }

    fn note(&self) -> Result<[u8; 16]> {
        URL_SAFE_NO_PAD
            .decode(&self.note)
            .ok()
            .and_then(|raw| raw.try_into().ok())
            .ok_or_else(unreadable)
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
        if let Some(sealed) = store.get_private_blob(&name)? {
            let raw = ProductTokenVault::new(store, agent, &device).open_json(&name, &sealed)?;
            return serde_json::from_slice(&raw).map_err(|_| unreadable());
        }
        let record = ReaderRecord::fresh();
        self.save_reader(product, &record)?;
        Ok(record)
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
    library: Option<String>,
    refused: BTreeSet<String>,
    at_ms: Option<u64>,
    paused: bool,
}

fn load(glit_home: &Path) -> Result<GivingState> {
    match fs::read(glit_home.join(STATE_FILE)) {
        Ok(raw) => serde_json::from_slice(&raw).map_err(|_| GleanItError::IntegrityViolation {
            detail: format!("{STATE_FILE} 读不懂，先不交回任何内容"),
        }),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(GivingState::default()),
        Err(e) => Err(GleanItError::StorageError {
            detail: format!("读不到 {STATE_FILE}: {e}"),
        }),
    }
}

fn save(glit_home: &Path, state: &GivingState) -> Result<()> {
    let bytes = serde_json::to_vec(state).map_err(|e| GleanItError::SerializationError {
        detail: e.to_string(),
    })?;
    write_private_file_atomic(&glit_home.join(STATE_FILE), &bytes)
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

/// 界面与命令行看到的：正交出去什么、配对到哪一步。
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GivingView {
    pub product: String,
    /// 连接时同意过交回。
    pub allowed: bool,
    /// 用户那台产品设备已经点过同意。
    pub paired: bool,
    /// 还没配对时，在用户的浏览器里打开这个地址点同意。# 后面的部分不会发给任何服务器。
    pub pairing_url: Option<String>,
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
    pub(crate) fn sayit_giving(&self) -> Result<GivingView> {
        let home = &self.config.gleanit_home;
        let mut state = self.state.lock().map_err(|_| unreadable())?;
        let mut view = GivingView {
            product: String::from(SAYIT),
            ..GivingView::default()
        };
        if !self
            .sayit_context(&mut state)?
            .is_some_and(|context| context.gives_back())
        {
            return Ok(view);
        }
        let progress = load(home)?;
        let record = state.reader(SAYIT)?;
        view.allowed = true;
        view.paired = record.library.is_some();
        if !view.paired {
            let origin = gleanit_fabric::product_connections::Target::SayIt
                .origin()
                .map_err(|_| unreadable())?;
            view.pairing_url = Some(format!(
                "{origin}/app/now/gleanit#{}",
                pairing_note(record.key()?.public(), &record.note()?)
            ));
        }
        view.items = choose(SAYIT, &state.conscience, &access_of(home, SAYIT))
            .into_iter()
            .map(|(source, item)| GivingItem {
                refused: progress.refused.contains(&item_id(SAYIT, &source)),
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

    /// 用户在 SayIt 里删掉的几条，记下来不再送。
    pub(crate) fn sayit_refused(&self, gone: Vec<(String, String)>) -> Result<()> {
        if gone.is_empty() {
            return Ok(());
        }
        let home = &self.config.gleanit_home;
        let mut progress = load(home)?;
        for (id, digest) in gone {
            progress.given.retain(|given| given.id != id);
            progress.refused.extend([id, digest]);
        }
        save(home, &progress)
    }

    /// 跟在一次拉取后面：核对配对，再把现在该交的整份交过去。没有变化就不发请求。
    pub(crate) fn give_back_to_sayit(
        &self,
        context: &SayItContext,
        rt: &tokio::runtime::Runtime,
        client: &SayItClient,
    ) -> Result<()> {
        if !context.gives_back() {
            return Ok(());
        }
        let home = &self.config.gleanit_home;
        let mut record = {
            let mut state = self.state.lock().map_err(|_| unreadable())?;
            state.reader(SAYIT)?
        };
        let public = *record.key()?.public();
        let Some(reply) = self.sayit_request(
            context,
            rt,
            client.put_reader(&product_public_text(&public)),
        )?
        else {
            return Ok(());
        };
        let (Some(library), Some(tag)) = (reply.library, reply.tag) else {
            return Ok(());
        };
        let library_key: [u8; PRODUCT_PUBLIC_LEN] = product_public(&library)
            .filter(|key| {
                record
                    .note()
                    .is_ok_and(|note| pairing_tag_ok(SAYIT, &note, &public, key, &tag))
            })
            .ok_or_else(|| GleanItError::IntegrityViolation {
                detail: String::from("SayIt 给的公钥核对不上你点同意的那台设备，没有交出任何内容"),
            })?;
        if record.library.as_ref() != Some(&library) {
            record.library = Some(library.clone());
            let mut state = self.state.lock().map_err(|_| unreadable())?;
            self.sayit_fence(&mut state, context)?;
            state.save_reader(SAYIT, &record)?;
        }
        let mut progress = load(home)?;
        let digest_key = Zeroizing::new(
            URL_SAFE_NO_PAD
                .decode(&record.digest)
                .map_err(|_| unreadable())?,
        );
        let chosen = {
            let state = self.state.lock().map_err(|_| unreadable())?;
            choose(SAYIT, &state.conscience, &access_of(home, SAYIT))
        };
        let mut given = Vec::new();
        let mut plain = Vec::new();
        for (source, item) in chosen {
            let id = item_id(SAYIT, &source);
            let text = serde_json::to_string(&item).map_err(|_| unreadable())?;
            let digest = digest(&digest_key, &text)?;
            if progress.refused.contains(&id) || progress.refused.contains(&digest) {
                continue;
            }
            given.push(Given { id, digest });
            plain.push(text);
        }
        if given == progress.given
            && progress.library.as_ref() == Some(&library)
            && !progress.paused
        {
            return Ok(());
        }
        let items = given
            .iter()
            .zip(&plain)
            .map(|(given, text)| {
                Ok(SayItContextItem {
                    sealed: seal_envelope(
                        &format!("{SAYIT}/card/{}/context", given.id),
                        text.as_bytes(),
                        &[library_key],
                    )
                    .map_err(|_| unreadable())?,
                    id: given.id.clone(),
                    digest: given.digest.clone(),
                })
            })
            .collect::<Result<Vec<_>>>()?;
        let reply = self.sayit_request(context, rt, client.put_context(&items))?;
        progress.paused = reply.paused;
        if !reply.paused {
            given.retain(|item| !reply.refused.contains(&item.id));
            progress.refused.extend(reply.refused);
            progress.given = given;
            progress.library = Some(library);
            progress.at_ms = Some(now_unix_ms());
        }
        save(home, &progress)
    }
}
