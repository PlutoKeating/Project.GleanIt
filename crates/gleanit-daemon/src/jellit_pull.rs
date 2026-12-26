//! JellIt 自动流入：做完了的、放下了的，各成一条往事；再把该交的交过去。
//!
//! 那边的服务看不到标题：用户的浏览器把收口的事封给本机的读者公钥，在这里打开。
//! 重新打开的、删掉的，连带的往事一起抹掉。

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

use gleanit_ewave::{MemoryEntry, SayItTombstoneKind, SourceDependency};
use gleanit_types::{GleanItError, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::daemon::{DaemonMutableState, SharedDaemonCore, now_unix_ms, write_private_file_atomic};
use crate::product_connections::{ProductBinding, Purpose, slot};
use crate::sayit_memory::{Mark, entry_id, from_product, place, squeeze};

const JELLIT: &str = "jellit";
const STATE_FILE: &str = "jellit/connection.json";
/// 那边的快照至多给这么多件；不满时，没出现的就是已经删掉的。
const SNAPSHOT_ITEMS: usize = 1000;

/// 一件事写到第几份、照哪一版写的。
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize)]
struct Kept {
    #[serde(flatten)]
    mark: Mark,
    revision: u64,
}

#[derive(Serialize, Deserialize)]
struct Progress {
    binding: ProductBinding,
    connection_id: String,
    cursor: u64,
    items: BTreeMap<String, Kept>,
}

/// 一次读取的结果。
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct JellItPullReport {
    pub connected: bool,
    pub written: usize,
    pub erased: usize,
    /// 封给别的钥匙、在这里打不开的。
    pub unreadable: usize,
}

fn unreadable() -> GleanItError {
    GleanItError::IntegrityViolation {
        detail: format!("{STATE_FILE} 读不懂"),
    }
}

fn load(glit_home: &Path) -> Result<Option<Progress>> {
    match fs::read(glit_home.join(STATE_FILE)) {
        Ok(raw) => serde_json::from_slice(&raw)
            .map(Some)
            .map_err(|_| unreadable()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(GleanItError::StorageError {
            detail: format!("读不到 {STATE_FILE}: {e}"),
        }),
    }
}

/// 编号由来源算出，几台机器各自读取也只有一条。
fn memory_id(item: &str, serial: u32) -> String {
    let digest = Sha256::digest(item.as_bytes());
    entry_id(
        &format!("jellit-{}", &gleanit_crypto::hex_encode(&digest)[..24]),
        serial,
    )
}

fn at_ms(text: &str) -> Option<u64> {
    let at =
        time::OffsetDateTime::parse(text, &time::format_description::well_known::Rfc3339).ok()?;
    u64::try_from(at.unix_timestamp_nanos().div_euclid(1_000_000)).ok()
}

fn source(item: &str, revision: u64) -> SourceDependency {
    SourceDependency {
        product: String::from(JELLIT),
        account_hash: None,
        object_id: String::from(item),
        revision,
        snapshot_sha256: None,
    }
}

fn remembered(
    item: &gleanit_fabric::jellit::JellItItem,
    title: String,
    serial: u32,
    now: u64,
) -> MemoryEntry {
    let content = if item.status == "done" {
        format!("做完了「{title}」。")
    } else {
        format!("「{title}」后来没做，放下了。")
    };
    from_product(
        memory_id(&item.item_id, serial),
        Some(title),
        content,
        at_ms(&item.updated_at).unwrap_or(now),
        source(&item.item_id, item.revision),
    )
}

impl DaemonMutableState {
    /// 抹掉一件事连带的往事；抹掉的编号不能再用，下次写用下一份。
    fn let_go_of(&mut self, home: &Path, id: &str, kept: &mut Kept, now: u64) -> Result<usize> {
        if !kept.mark.written {
            return Ok(0);
        }
        let outcome = self.erase_source_projection(
            home,
            &source(id, kept.revision),
            None,
            SayItTombstoneKind::SourceDeleted,
            now,
        )?;
        kept.mark = Mark {
            serial: kept.mark.serial + 1,
            written: false,
        };
        Ok(outcome.erased_memory_ids.len())
    }
}

impl SharedDaemonCore {
    pub(crate) fn pull_jellit(&self) -> Result<JellItPullReport> {
        let _gate = self.product_operations[slot(Purpose::Behavior)]
            .try_lock()
            .map_err(|_| GleanItError::PermissionDenied {
                detail: String::from("JellIt 正在处理别的操作，稍等再试"),
            })?;
        let poisoned = || GleanItError::StorageError {
            detail: String::from("后台程序状态锁中毒"),
        };
        let context = {
            let mut state = self.state.lock().map_err(|_| poisoned())?;
            self.product_context(&mut state, Purpose::Behavior)?
        };
        let Some(context) = context else {
            return Ok(JellItPullReport::default());
        };
        let home = &self.config.gleanit_home;
        if crate::product_desk::paused(home, Purpose::Behavior) {
            return Ok(JellItPullReport {
                connected: true,
                ..JellItPullReport::default()
            });
        }
        let client = self.jellit_client(context.token.expose())?;
        let rt = crate::sayit_pull::runtime()?;
        let mut report = JellItPullReport {
            connected: true,
            ..JellItPullReport::default()
        };

        let snapshot = self.product_request(&context, &rt, client.snapshot())?;
        let prior = load(home)?.filter(|progress| progress.binding == context.binding);
        let mut cursor = prior
            .as_ref()
            .filter(|progress| progress.connection_id == context.connection_id)
            .map_or(snapshot.head_cursor, |progress| progress.cursor);
        let mut items = prior.map(|progress| progress.items).unwrap_or_default();
        let mut gone = BTreeSet::new();
        let mut refused = Vec::new();
        loop {
            let Some(page) = self.product_request(&context, &rt, client.events(cursor))? else {
                // 离开太久，那边不留这么早的了：快照里没有的就是删掉的。
                cursor = snapshot.head_cursor;
                break;
            };
            cursor = page.next_after;
            gone.extend(
                page.events
                    .into_iter()
                    .filter(|event| event.tombstone && event.aggregate_type == "item")
                    .map(|event| event.aggregate_id),
            );
            refused = page
                .context
                .into_iter()
                .map(|card| (card.id, card.digest))
                .collect();
            if !page.has_more {
                break;
            }
        }
        if snapshot.items.len() < SNAPSHOT_ITEMS {
            let there: BTreeSet<&str> = snapshot.items.iter().map(|i| i.item_id.as_str()).collect();
            gone.extend(
                items
                    .keys()
                    .filter(|id| !there.contains(id.as_str()))
                    .cloned(),
            );
        }

        {
            let mut state = self.state.lock().map_err(|_| poisoned())?;
            self.product_fence(&mut state, &context)?;
            let now = now_unix_ms();
            for id in &gone {
                if let Some(kept) = items.get_mut(id) {
                    report.erased += state.let_go_of(home, id, kept, now)?;
                }
            }
            for item in snapshot.items.iter().filter(|i| i.status == "open") {
                if let Some(kept) = items.get_mut(&item.item_id) {
                    report.erased += state.let_go_of(home, &item.item_id, kept, now)?;
                }
            }
            let erased: BTreeSet<String> =
                gleanit_ewave::journal::erased_entries(state.kernel.spine())?
                    .into_iter()
                    .map(|(_, id)| id)
                    .collect();
            let before = state.conscience.clone();
            for item in &snapshot.items {
                let Some(sealed) = item
                    .sealed
                    .as_ref()
                    .filter(|_| matches!(item.status.as_str(), "done" | "dropped"))
                else {
                    continue;
                };
                let known = items.get(&item.item_id).copied().unwrap_or_default();
                if known.mark.written && known.revision == item.revision {
                    continue;
                }
                let opened = state.open_from_product(
                    JELLIT,
                    &format!("{JELLIT}/item/{}/behavior", item.item_id),
                    sealed.as_bytes(),
                );
                let title = opened
                    .ok()
                    .map(|body| squeeze(body.get("title").and_then(serde_json::Value::as_str)))
                    .filter(|title| !title.is_empty());
                let Some(title) = title else {
                    report.unreadable += 1;
                    continue;
                };
                let kept = items.entry(item.item_id.clone()).or_default();
                kept.revision = item.revision;
                let next = remembered(item, title, kept.mark.serial, now);
                let was_erased = erased.contains(&next.id);
                if place(
                    &mut state.conscience.memories,
                    &mut kept.mark,
                    next,
                    was_erased,
                ) {
                    report.written += 1;
                }
            }
            if report.written > 0 {
                state.finish_sea_write(home, before, JELLIT, "从 JellIt 记下几条", now)?;
            }
            let progress = Progress {
                binding: context.binding.clone(),
                connection_id: context.connection_id.clone(),
                cursor,
                items,
            };
            let bytes = serde_json::to_vec(&progress).map_err(|_| unreadable())?;
            write_private_file_atomic(&home.join(STATE_FILE), &bytes)?;
            self.product_refused(JELLIT, refused)?;
        }
        self.give_back(&context, &rt, client.product())?;
        Ok(report)
    }
}
