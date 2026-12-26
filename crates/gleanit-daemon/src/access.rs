//! 看多少，你来拨：每个接上来的 agent 能看哪几类、能不能记，各有一个开关。
//!
//! 开关记在本机的 `hosts/access.json`，每次都重新读，拨了立刻生效。文件里没有的 agent 用默认值：
//! - 你能用 `glit connect` 接上的几个：看得到它自己、关于你、你们之间和往事，能记；
//!   从 SayIt、JellIt 来的内容默认关着。
//! - 别的：只看得到它自己是谁，其余全关。
//!
//! 有这个开关之前就接上的，第一次启动时按原来的范围写进文件并标成「沿用」，等你看一眼。

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use gleanit_ewave::{Conscience, MemoryEntry};
use gleanit_types::{GleanItError, Result};
use serde::{Deserialize, Serialize};

use crate::sea_ops::{is_about_us, is_about_user, product_of};

const ACCESS_FILE: &str = "hosts/access.json";
/// `glit connect` 认得的 agent。
const KNOWN_HOSTS: &[&str] = &["claude-code", "codex", "opencode", "dsh"];
/// 交回内容的产品，也各有一份开关。
const PRODUCTS: &[&str] = &["sayit", "jellit"];

/// 分开授权的几类。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Category {
    /// 它自己：名字、自述、底线、看重的、性情。
    Myself,
    /// 关于你：偏好与事实。
    AboutYou,
    /// 你们之间：约定与共同经历。
    Us,
    /// 往事：其余的记忆。
    Past,
    /// 从 SayIt、JellIt 来的内容。
    Products,
    /// 能不能留下新的记忆、改已有的。
    Write,
}

/// 这份范围是怎么来的。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Origin {
    /// 没拨过，用的默认值。
    Default,
    /// 有开关之前就接上了，沿用原来的范围，还没看过。
    CarriedOver,
    /// 你拨过，或者看过说「就这样」。
    Chosen,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostAccess {
    pub myself: bool,
    pub about_you: bool,
    pub us: bool,
    pub past: bool,
    pub products: bool,
    pub write: bool,
    pub origin: Origin,
}

impl HostAccess {
    const fn everything(origin: Origin) -> Self {
        Self {
            myself: true,
            about_you: true,
            us: true,
            past: true,
            products: true,
            write: true,
            origin,
        }
    }

    #[must_use]
    pub fn default_for(host: &str) -> Self {
        if KNOWN_HOSTS.contains(&host) {
            Self {
                products: false,
                ..Self::everything(Origin::Default)
            }
        } else if PRODUCTS.contains(&host) {
            // 连接时已经同意过交回：默认只给名字与关于你的。
            Self {
                myself: true,
                about_you: true,
                us: false,
                past: false,
                products: false,
                write: false,
                origin: Origin::Default,
            }
        } else {
            Self {
                myself: true,
                about_you: false,
                us: false,
                past: false,
                products: false,
                write: false,
                origin: Origin::Default,
            }
        }
    }

    fn set(&mut self, category: Category, allowed: bool) {
        match category {
            Category::Myself => self.myself = allowed,
            Category::AboutYou => self.about_you = allowed,
            Category::Us => self.us = allowed,
            Category::Past => self.past = allowed,
            Category::Products => self.products = allowed,
            Category::Write => self.write = allowed,
        }
        self.origin = Origin::Chosen;
    }

    /// 看得到的范围没有任何收窄。
    #[must_use]
    pub const fn sees_everything(&self) -> bool {
        self.myself && self.about_you && self.us && self.past && self.products
    }

    /// 这条往事他看不看得到。一条只归一类：先看是不是从产品来的，再看是谁的事。
    #[must_use]
    pub fn sees(&self, memory: &MemoryEntry) -> bool {
        if product_of(memory).is_some() {
            self.products
        } else if is_about_us(memory) {
            self.us
        } else if is_about_user(memory) {
            self.about_you
        } else {
            self.past
        }
    }

    /// 他眼里的良知：看不到的整条拿掉。随程序出厂的部署约束始终在。
    #[must_use]
    pub fn view_of(&self, conscience: &Conscience) -> Conscience {
        let mut seen = conscience.clone();
        if !self.myself {
            seen.identity.clear();
            seen.values.clear();
            seen.root_directives.clear();
            seen.pending_disclosures.clear();
        }
        if !self.us {
            seen.relationships.clear();
        }
        seen.memories.retain(|memory| self.sees(memory));
        seen
    }
}

#[derive(Default, Serialize, Deserialize)]
struct AccessFile {
    version: u32,
    hosts: BTreeMap<String, HostAccess>,
}

fn load(glit_home: &Path) -> Result<Option<AccessFile>> {
    match fs::read(glit_home.join(ACCESS_FILE)) {
        Ok(raw) => {
            serde_json::from_slice(&raw)
                .map(Some)
                .map_err(|_| GleanItError::IntegrityViolation {
                    detail: format!("{ACCESS_FILE} 读不懂，工具的开关暂时全部按关处理"),
                })
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(GleanItError::StorageError {
            detail: format!("读不到 {ACCESS_FILE}: {e}"),
        }),
    }
}

fn save(glit_home: &Path, file: &AccessFile) -> Result<()> {
    let bytes = serde_json::to_vec_pretty(file).map_err(|e| GleanItError::SerializationError {
        detail: e.to_string(),
    })?;
    crate::daemon::write_private_file_atomic(&glit_home.join(ACCESS_FILE), &bytes)
}

/// 这个 agent 现在的范围。文件损坏时按「认不出的 agent」处理：宁可少给。
#[must_use]
pub fn access_of(glit_home: &Path, host: &str) -> HostAccess {
    match load(glit_home) {
        Ok(file) => file
            .and_then(|file| file.hosts.get(host).copied())
            .unwrap_or_else(|| HostAccess::default_for(host)),
        Err(_) => HostAccess::default_for(""),
    }
}

/// 出现过、不在 `glit connect` 名单里的 agent，管理页也要列出来。
#[must_use]
pub fn other_hosts(glit_home: &Path) -> Vec<String> {
    load(glit_home)
        .ok()
        .flatten()
        .map(|file| {
            file.hosts
                .into_keys()
                .filter(|host| !KNOWN_HOSTS.contains(&host.as_str()))
                .collect()
        })
        .unwrap_or_default()
}

/// 拨一个开关；`change` 为空时表示看过了、就这样。
pub fn change_access(
    glit_home: &Path,
    host: &str,
    change: Option<(Category, bool)>,
) -> Result<HostAccess> {
    let mut file = load(glit_home)?.unwrap_or_default();
    file.version = 1;
    let access = file
        .hosts
        .entry(String::from(host))
        .or_insert_with(|| HostAccess::default_for(host));
    match change {
        Some((category, allowed)) => access.set(category, allowed),
        None => access.origin = Origin::Chosen,
    }
    let changed = *access;
    save(glit_home, &file)?;
    Ok(changed)
}

/// 第一次见到一个认不出的 agent：记下来，好让用户在管理页上看到并拨开关。
pub(crate) fn note_stranger(glit_home: &Path, host: &str) -> Result<()> {
    if KNOWN_HOSTS.contains(&host) {
        return Ok(());
    }
    let mut file = load(glit_home)?.unwrap_or_default();
    if file.hosts.contains_key(host) {
        return Ok(());
    }
    file.version = 1;
    file.hosts
        .insert(String::from(host), HostAccess::default_for(host));
    save(glit_home, &file)
}

/// 断开的产品从名单里去掉；再接上时从默认值开始。
pub(crate) fn forget_product(glit_home: &Path, product: &str) -> Result<()> {
    let Some(mut file) = load(glit_home)? else {
        return Ok(());
    };
    if file.hosts.remove(product).is_none() {
        return Ok(());
    }
    save(glit_home, &file)
}

/// 有开关之前就在用的 agent 保持原样。只在第一次启动、文件还不存在时做一次。
pub(crate) fn carry_over(glit_home: &Path, conscience: &Conscience) -> Result<()> {
    if load(glit_home)?.is_some() {
        return Ok(());
    }
    let talked = conscience
        .episodes
        .iter()
        .filter_map(|episode| episode.channel.strip_prefix("host:"));
    // 接上了却还没聊过的也算；一片空的海是新装的，从默认值开始。
    let lived_in = !conscience.episodes.is_empty() || !conscience.memories.is_empty();
    let connected = KNOWN_HOSTS
        .iter()
        .copied()
        .filter(|host| lived_in && glit_home.join("hosts").join(host).is_dir());
    let hosts = talked
        .chain(connected)
        .map(|host| {
            (
                String::from(host),
                HostAccess::everything(Origin::CarriedOver),
            )
        })
        .collect();
    save(glit_home, &AccessFile { version: 1, hosts })
}
