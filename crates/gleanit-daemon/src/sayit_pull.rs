//! SayIt 自动流入：消费 `/v1/changes` 变更流与 v2.1 结构快照，按来源修订幂等替换投影。
//!
//! - 只读拉取；唯一的远端写是在「图与连接文件都已落盘」之后上报游标。
//! - `sealed` / `edited`：取快照字节、验 sha、解析、准入、在图的副本上合入、`verify_strict`、
//!   原子保存图，然后才更新内存与连接账本。
//! - `deleted`：按来源删除投影并留修订墓碑，阻挡旧修订重放。完整授权视图缺失只记范围排除；
//!   后续授权重新可见时可恢复同修订结构，永久擦除始终优先。
//! - `410 cursor_too_old`：从 `after=0` 重建；重建完整成功前不覆盖持久游标。
//! - 数据读取失败不写新游标；ack 失败保留本地已提交进度。重试靠快照哈希与来源账本幂等。

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

use gleanit_ewave::{
    EwaveSnapshot, MergeOptions, SayItIngestContext, SayItIngestStatus, SayItSourceKey,
    SayItTombstoneKind, SourceDependency,
};
use gleanit_fabric::{
    product_connections::ResourceScope,
    sayit::{SayItChange, SayItClient, SayItReadError},
};
use gleanit_types::{GleanItError, Result};
use serde::{Deserialize, Serialize};

use crate::daemon::{
    DaemonMutableState, SharedDaemonCore, commit_graph_snapshot, now_unix_ms,
    write_private_file_atomic,
};
use crate::product_connections::{SayItBinding, SayItContext};
use crate::product_giving::SAYIT;
use crate::sayit_memory::SayItMemories;

const STATE_FILE: &str = "sayit/connection.json";
const PAGE: u32 = 200;
/// 构造 `SourceDependency` 时用的产品名；与 SayIt 来源标记一致。
const SAYIT_PRODUCT: &str = "sayit";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct SayItProjectionState {
    pub snapshot_sha256: String,
    pub rev: u64,
}

#[derive(Serialize, Deserialize)]
struct SayItProjectionEntry {
    key: SayItSourceKey,
    state: SayItProjectionState,
}

mod projections_serde {
    use std::collections::BTreeMap;

    use gleanit_ewave::SayItSourceKey;
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    use super::{SayItProjectionEntry, SayItProjectionState};

    pub(super) fn serialize<S>(
        projections: &BTreeMap<SayItSourceKey, SayItProjectionState>,
        serializer: S,
    ) -> std::result::Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        let entries: Vec<SayItProjectionEntry> = projections
            .iter()
            .map(|(key, state)| SayItProjectionEntry {
                key: key.clone(),
                state: state.clone(),
            })
            .collect();
        entries.serialize(serializer)
    }

    pub(super) fn deserialize<'de, D>(
        deserializer: D,
    ) -> std::result::Result<BTreeMap<SayItSourceKey, SayItProjectionState>, D::Error>
    where
        D: Deserializer<'de>,
    {
        let entries = Vec::<SayItProjectionEntry>::deserialize(deserializer)?;
        Ok(entries
            .into_iter()
            .map(|entry| (entry.key, entry.state))
            .collect())
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct SayItConnection {
    binding: SayItBinding,
    /// Last completely consumed target and scope; never selects a vault generation.
    connection_id: String,
    resource_scope: ResourceScope,
    pub cursor: u64,
    /// 每个来源当前有效的投影：键是账号、切片与会话，值是已合入的快照哈希与修订。
    #[serde(with = "projections_serde")]
    pub projections: BTreeMap<SayItSourceKey, SayItProjectionState>,
}

fn load(glit_home: &Path) -> Result<Option<SayItConnection>> {
    match fs::read(glit_home.join(STATE_FILE)) {
        Ok(raw) => serde_json::from_slice(&raw)
            .map(Some)
            .map_err(|_| protocol_error("本地进度格式无效；不加载旧凭据连接")),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(_) => Err(protocol_error("无法读取本地进度")),
    }
}

fn save(glit_home: &Path, state: &SayItConnection) -> Result<()> {
    let bytes = serde_json::to_vec_pretty(state).map_err(|e| GleanItError::SerializationError {
        detail: format!("无法写出 SayIt 连接: {e}"),
    })?;
    write_private_file_atomic(&glit_home.join(STATE_FILE), &bytes)
}

fn runtime() -> Result<tokio::runtime::Runtime> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| GleanItError::StorageError {
            detail: format!("无法启动 SayIt 拉取: {e}"),
        })
}

/// 来源删除对良知里往事条目的处置明细。
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SayItDeletionReport {
    /// 实际销毁的往事编号。
    #[serde(default)]
    pub erased: Vec<String>,
    /// 不依赖被删来源、原样保留的往事编号。
    #[serde(default)]
    pub kept: Vec<String>,
    /// 本人写下且显式引用该来源、需要本人确认的往事编号。
    #[serde(default)]
    pub needs_confirmation: Vec<String>,
}

impl SayItDeletionReport {
    fn absorb(&mut self, outcome: &crate::sea_ops::SourceEraseOutcome) {
        // 每个来源的 plan 都包含“全部不依赖它的往事”；多个来源连续删除时不能重复
        // 追加同一批编号。用集合累计，报告大小只随真实往事数增长。
        let mut erased: BTreeSet<String> = std::mem::take(&mut self.erased).into_iter().collect();
        let mut kept: BTreeSet<String> = std::mem::take(&mut self.kept).into_iter().collect();
        let mut needs: BTreeSet<String> = std::mem::take(&mut self.needs_confirmation)
            .into_iter()
            .collect();
        erased.extend(outcome.erased_memory_ids.iter().cloned());
        kept.extend(outcome.plan.keep_memory_ids.iter().cloned());
        needs.extend(outcome.plan.needs_confirmation_memory_ids.iter().cloned());
        self.erased = erased.into_iter().collect();
        self.kept = kept.into_iter().collect();
        self.needs_confirmation = needs.into_iter().collect();
    }

    /// 用拉取结束时的良知对齐三个桶。优先级：erased > needs_confirmation > kept。
    ///
    /// - 已销毁的编号不再出现在 kept / needs_confirmation；
    /// - needs_confirmation 只保留仍存在的往事；
    /// - kept 只保留仍存在、且没有更优先归属的往事。
    fn reconcile(&mut self, existing: &BTreeSet<String>) {
        let erased: BTreeSet<&str> = self.erased.iter().map(String::as_str).collect();
        self.needs_confirmation
            .retain(|id| existing.contains(id) && !erased.contains(id.as_str()));
        let needs: BTreeSet<&str> = self.needs_confirmation.iter().map(String::as_str).collect();
        self.kept.retain(|id| {
            existing.contains(id) && !erased.contains(id.as_str()) && !needs.contains(id.as_str())
        });
        self.sort_and_dedup();
    }

    fn sort_and_dedup(&mut self) {
        for bucket in [
            &mut self.erased,
            &mut self.kept,
            &mut self.needs_confirmation,
        ] {
            bucket.sort();
            bucket.dedup();
        }
    }
}

/// 一次拉取的结果。
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SayItPullReport {
    pub connected: bool,
    pub added: usize,
    pub updated: usize,
    /// 这次因删除或重建而动过的来源数：清掉来源投影，或销毁了依赖它的派生往事。
    pub erased: usize,
    pub cursor: u64,
    /// 这次是否从零重建过：fresh 连接、`410 cursor_too_old` 或远端 head 低于本地游标。
    #[serde(default)]
    pub rebuilt: bool,
    /// 删除来源时对往事条目的处置明细；没有删除时三个列表都为空。
    #[serde(default)]
    pub deletion: SayItDeletionReport,
}

/// Retired PAT entry; never reads, migrates or sends a credential.
pub fn connect(_glit_home: &Path, _base_url: Option<&str>, _token: &str) -> Result<String> {
    Err(GleanItError::PermissionDenied {
        detail: "SayIt 个人令牌入口已停用，请使用 Product 连接管理".into(),
    })
}

pub fn disconnect(_glit_home: &Path) -> Result<()> {
    Err(GleanItError::PermissionDenied {
        detail: "SayIt 旧连接入口已停用，请使用 Product 连接管理".into(),
    })
}

fn source_key(change: &SayItChange) -> Option<(SayItSourceKey, u64)> {
    match change {
        SayItChange::Sealed {
            rev,
            user_hash,
            slice_id,
            session_id,
            ..
        }
        | SayItChange::Edited {
            rev,
            user_hash,
            slice_id,
            session_id,
            ..
        }
        | SayItChange::Deleted {
            rev,
            user_hash,
            slice_id,
            session_id,
        } => Some((
            SayItSourceKey {
                user_hash: user_hash.clone(),
                slice_id: slice_id.clone(),
                session_id: session_id.clone(),
            },
            *rev,
        )),
        SayItChange::VocabPut { .. }
        | SayItChange::VocabDeleted { .. }
        | SayItChange::ContextDeleted { .. }
        | SayItChange::Unknown => None,
    }
}

/// 把一页变更并入整次拉取的来源收敛表：同一来源保留修订号最大的那条。
///
/// 词表变更与未知 `op` 不携带来源投影，直接跳过；它们不阻塞游标。
fn coalesce_changes(
    coalesced: &mut BTreeMap<SayItSourceKey, (u64, SayItChange)>,
    changes: Vec<SayItChange>,
) {
    for change in changes {
        let Some((key, rev)) = source_key(&change) else {
            continue;
        };
        match coalesced.get(&key) {
            Some((existing_rev, _)) if *existing_rev > rev => {}
            _ => {
                coalesced.insert(key, (rev, change));
            }
        }
    }
}

/// 按修订号升序排好待应用的来源，让“更早的修订先失败”可预测，也便于重建中途失败时不
/// 把后面的来源先写进图。
fn ordered_changes(
    coalesced: BTreeMap<SayItSourceKey, (u64, SayItChange)>,
) -> Vec<(SayItSourceKey, SayItChange)> {
    let mut pending: Vec<(u64, SayItSourceKey, SayItChange)> = coalesced
        .into_iter()
        .map(|(key, (rev, change))| (rev, key, change))
        .collect();
    pending.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    pending
        .into_iter()
        .map(|(_, key, change)| (key, change))
        .collect()
}

fn change_rev(change: &SayItChange) -> u64 {
    source_key(change).map_or(0, |(_, rev)| rev)
}

fn protocol_error(detail: impl Into<String>) -> GleanItError {
    GleanItError::StorageError {
        detail: format!("SAYIT_PROTOCOL: {}", detail.into()),
    }
}

impl SharedDaemonCore {
    /// Every HTTP request is outside the daemon state lock, with a pin/record
    /// fence before sending and after receiving. Authorization failures persist
    /// only against the still-current generation.
    pub(crate) fn sayit_request<T>(
        &self,
        context: &SayItContext,
        rt: &tokio::runtime::Runtime,
        request: impl std::future::Future<Output = Result<T>>,
    ) -> Result<T> {
        {
            let mut guard = self
                .state
                .lock()
                .map_err(|_| protocol_error("状态锁中毒"))?;
            self.sayit_fence(&mut guard, context)?;
        }
        let result = rt.block_on(request);
        let mut guard = self
            .state
            .lock()
            .map_err(|_| protocol_error("状态锁中毒"))?;
        self.sayit_fence(&mut guard, context)?;
        if matches!(result, Err(GleanItError::CredentialRejected { .. })) {
            self.sayit_rejected(&mut guard, context)?;
        }
        result
    }

    /// 拉一次：取到目标 head 为止，逐条合进海里，图与连接都落盘之后再上报游标。
    pub(crate) fn pull_sayit(&self) -> Result<SayItPullReport> {
        let _connection_gate =
            self.product_operations[0]
                .try_lock()
                .map_err(|_| GleanItError::PermissionDenied {
                    detail: "SayIt Product 连接正在处理操作".into(),
                })?;
        // IPC 手动拉取与后台线程串行化：连接文件的读改写不能交错。
        let _pull = self
            .sayit_pull
            .lock()
            .map_err(|_| GleanItError::StorageError {
                detail: String::from("SayIt 拉取锁中毒"),
            })?;
        let home = self.config.gleanit_home.clone();
        let context = {
            let mut guard = self
                .state
                .lock()
                .map_err(|_| protocol_error("状态锁中毒"))?;
            self.sayit_context(&mut guard)?
        };
        let Some(context) = context else {
            return Ok(SayItPullReport::default());
        };
        let loaded = load(&home)?;
        let no_progress = loaded.is_none();
        let mut state = loaded.unwrap_or_else(|| SayItConnection {
            binding: context.binding.clone(),
            connection_id: context.connection_id.clone(),
            resource_scope: context.scope.clone(),
            cursor: 0,
            projections: BTreeMap::new(),
        });
        if state.binding != context.binding {
            return Err(protocol_error("本地进度不属于当前 Agent/root/owner/连接"));
        }
        let fresh =
            state.connection_id != context.connection_id || state.resource_scope != context.scope;
        let client = SayItClient::new(context.token.expose())?;
        #[cfg(feature = "product-test-support")]
        let client = if let Some(addr) = self.config.product_test_origin {
            SayItClient::for_loopback(addr, context.token.expose())?
        } else {
            client
        };
        let rt = runtime()?;
        let mut report = SayItPullReport {
            connected: true,
            ..SayItPullReport::default()
        };
        let me = self.sayit_request(&context, &rt, client.me())?;
        context.check_me(&me)?;
        let mut target_head = me.head_rev;
        // fresh 连接或远端 head 落后于本地游标时从零重建，
        // 不能被这个比较卡死，也不能用旧游标去请求一个已经不存在的区间。
        let mut old_projections = state.projections.clone();
        {
            let mut guard = self
                .state
                .lock()
                .map_err(|_| protocol_error("状态锁中毒"))?;
            self.sayit_fence(&mut guard, &context)?;
            // Graph commit precedes progress commit. An interrupted pull can leave
            // a real graph source absent from connection.json. Use the existing
            // persisted graph provenance contract so a later fresh scope rebuild
            // also cleans those sources (without treating it as authority).
            let snapshot = guard.graph.to_snapshot();
            let root_id = &guard.graph.root()?.id;
            if let Some(records) = snapshot
                .nodes
                .iter()
                .find(|node| &node.id == root_id)
                .and_then(|node| node.meta.get("glit_sayit_records"))
            {
                let records: Vec<gleanit_ewave::SayItSessionRecord> =
                    serde_json::from_value(records.clone())
                        .map_err(|_| protocol_error("图来源账本无效"))?;
                for record in records {
                    old_projections.insert(
                        SayItSourceKey {
                            user_hash: record.sayit_user_hash,
                            slice_id: record.slice_id,
                            session_id: record.session_id,
                        },
                        SayItProjectionState {
                            snapshot_sha256: record.snapshot_sha256,
                            rev: record.change_rev,
                        },
                    );
                }
            }
        }
        // The first progress write may itself have failed after graph commit.
        // 只合进过图、还没落成往事的老连接，也从头取一遍补上。
        let known_memories = SayItMemories::load(&home)?;
        let backfill = known_memories.is_none() && !old_projections.is_empty();
        let mut memories = known_memories.unwrap_or_default();
        let mut rebuilt = fresh
            || target_head < state.cursor
            || (no_progress && !old_projections.is_empty())
            || backfill;
        let mut after = if rebuilt { 0 } else { state.cursor };
        let mut staged_projections = state.projections.clone();
        if rebuilt {
            staged_projections.clear();
        }
        let mut coalesced: BTreeMap<SayItSourceKey, (u64, SayItChange)> = BTreeMap::new();
        let mut refused = Vec::new();
        let reached_head;

        // 第一阶段：先把整段变更翻到 head，并在整个区间内按来源收敛。
        // 不能边翻页边取快照：服务端只保留当前快照，跨页的旧 sha 会 404。
        loop {
            // Preserve the explicit 410 variant while the outer Result carries
            // CredentialRejected through the same persistent rejection path.
            let page = match self.sayit_request(&context, &rt, async {
                match client.changes(after, PAGE).await {
                    Err(SayItReadError::Other(error)) => Err(error),
                    result => Ok(result),
                }
            })? {
                Ok(page) => page,
                Err(SayItReadError::CursorTooOld) if !rebuilt => {
                    // 只在这次拉取内从 0 重建；持久游标等完整成功后才覆盖。
                    rebuilt = true;
                    after = 0;
                    coalesced.clear();
                    staged_projections.clear();
                    continue;
                }
                Err(error) => return Err(error.into()),
            };
            target_head = target_head.max(page.head_rev);
            for change in &page.changes {
                if let SayItChange::ContextDeleted { id, digest, .. } = change {
                    refused.push((id.clone(), digest.clone()));
                }
            }
            coalesce_changes(&mut coalesced, page.changes);
            let advanced = page.next > after;
            if advanced {
                after = page.next;
            }
            if after >= target_head {
                reached_head = true;
                break;
            }
            if !advanced {
                // 分页没推进又没到 head：不能把它当成结束，否则会提前清理并回退游标。
                return Err(protocol_error(format!(
                    "变更流在 after={after} 未推进且未到 head={target_head}"
                )));
            }
        }

        // 第二阶段：只取收敛后每个来源的最后一条变更。
        for (key, change) in ordered_changes(coalesced) {
            self.apply_sayit_change(
                &home,
                &client,
                &rt,
                &context,
                &key,
                &change,
                &mut staged_projections,
                &mut memories,
                &mut report,
                true,
            )?;
        }

        // Only a complete rebuild may exclude missing sources from this authorized view.
        if rebuilt && reached_head {
            for key in old_projections.keys() {
                if staged_projections.contains_key(key) {
                    continue;
                }
                let previous = old_projections.get(key);
                let dependency = SourceDependency {
                    product: String::from(SAYIT_PRODUCT),
                    account_hash: Some(key.user_hash.clone()),
                    object_id: key.session_id.clone(),
                    // A complete authorized view omits this source; it does not
                    // prove producer deletion or advance that source's revision.
                    revision: target_head,
                    snapshot_sha256: previous.map(|projection| projection.snapshot_sha256.clone()),
                };
                let mut guard = self.state.lock().map_err(|_| GleanItError::StorageError {
                    detail: String::from("后台程序状态锁中毒"),
                })?;
                self.sayit_fence(&mut guard, &context)?;
                let outcome = guard.erase_source_projection(
                    &home,
                    &dependency,
                    Some(key),
                    SayItTombstoneKind::ScopeExcluded,
                    now_unix_ms(),
                )?;
                memories.release(key, &outcome.erased_memory_ids);
                report.deletion.absorb(&outcome);
                // 这个来源在 old_projections 里，重建结果没出现就是清掉了一条旧投影。
                report.erased += 1;
            }
        }

        // Reconcile deletion buckets against the final current-provenance state.
        if reached_head {
            let mut guard = self.state.lock().map_err(|_| GleanItError::StorageError {
                detail: String::from("后台程序状态锁中毒"),
            })?;
            self.sayit_fence(&mut guard, &context)?;
            let existing: BTreeSet<String> = guard
                .conscience
                .memories
                .iter()
                .map(|entry| entry.id.clone())
                .collect();
            report.deletion.reconcile(&existing);
        }

        report.deletion.sort_and_dedup();
        state.projections = staged_projections;
        state.cursor = after;
        state.connection_id = context.connection_id.clone();
        state.resource_scope = context.scope.clone();
        {
            let mut guard = self
                .state
                .lock()
                .map_err(|_| protocol_error("状态锁中毒"))?;
            self.sayit_fence(&mut guard, &context)?;
            memories.save(&home)?;
            self.sayit_refused(refused)?;
            save(&home, &state)?;
        }
        // 图和连接文件都已成功落盘，才上报远端游标；失败留给下一次拉取重试。
        self.sayit_request(
            &context,
            &rt,
            client.put_cursor(&context.consumer_id, state.cursor),
        )?;
        self.give_back_to_sayit(&context, &rt, &client)?;
        report.cursor = state.cursor;
        report.rebuilt = rebuilt;
        Ok(report)
    }

    #[allow(clippy::too_many_arguments)]
    fn apply_sayit_change(
        &self,
        home: &Path,
        client: &SayItClient,
        rt: &tokio::runtime::Runtime,
        context: &SayItContext,
        key: &SayItSourceKey,
        change: &SayItChange,
        staged_projections: &mut BTreeMap<SayItSourceKey, SayItProjectionState>,
        memories: &mut SayItMemories,
        report: &mut SayItPullReport,
        allow_resolve: bool,
    ) -> Result<()> {
        match change {
            SayItChange::Sealed {
                rev,
                snapshot_sha256,
                compiled_at,
                ..
            }
            | SayItChange::Edited {
                rev,
                snapshot_sha256,
                compiled_at,
                ..
            } => self.apply_sayit_snapshot(
                home,
                client,
                rt,
                context,
                key,
                *rev,
                snapshot_sha256,
                Some(*compiled_at),
                staged_projections,
                memories,
                report,
                allow_resolve,
            ),
            SayItChange::Deleted { rev, .. } => {
                let previous = staged_projections.get(key).cloned();
                let dependency = SourceDependency {
                    product: String::from(SAYIT_PRODUCT),
                    account_hash: Some(key.user_hash.clone()),
                    object_id: key.session_id.clone(),
                    revision: *rev,
                    snapshot_sha256: previous
                        .as_ref()
                        .map(|projection| projection.snapshot_sha256.clone()),
                };
                let mut guard = self.state.lock().map_err(|_| GleanItError::StorageError {
                    detail: String::from("后台程序状态锁中毒"),
                })?;
                self.sayit_fence(&mut guard, context)?;
                let outcome = guard.erase_source_projection(
                    home,
                    &dependency,
                    Some(key),
                    SayItTombstoneKind::SourceDeleted,
                    now_unix_ms(),
                )?;
                memories.release(key, &outcome.erased_memory_ids);
                report.deletion.absorb(&outcome);
                let had_projection = staged_projections.remove(key).is_some();
                if had_projection || outcome.graph_erased || !outcome.erased_memory_ids.is_empty() {
                    report.erased += 1;
                }
                Ok(())
            }
            SayItChange::VocabPut { .. }
            | SayItChange::VocabDeleted { .. }
            | SayItChange::ContextDeleted { .. }
            | SayItChange::Unknown => Ok(()),
        }
    }

    /// 在快照被新版取代后，从变更流里重新解析该来源的最新一条变更。
    fn newer_change_for(
        &self,
        client: &SayItClient,
        rt: &tokio::runtime::Runtime,
        context: &SayItContext,
        key: &SayItSourceKey,
        after_rev: u64,
    ) -> Result<Option<SayItChange>> {
        let mut after = after_rev;
        let mut latest: Option<SayItChange> = None;
        loop {
            let page = self.sayit_request(context, rt, async {
                client.changes(after, PAGE).await.map_err(Into::into)
            })?;
            for change in page.changes {
                let Some((change_key, rev)) = source_key(&change) else {
                    continue;
                };
                if change_key != *key || rev <= after_rev {
                    continue;
                }
                let replace = latest
                    .as_ref()
                    .is_none_or(|existing| change_rev(existing) < rev);
                if replace {
                    latest = Some(change);
                }
            }
            let advanced = page.next > after;
            if advanced {
                after = page.next;
            }
            if after >= page.head_rev {
                break;
            }
            if !advanced {
                return Err(protocol_error("重新解析的变更页未推进"));
            }
        }
        Ok(latest)
    }

    #[allow(clippy::too_many_arguments)]
    fn apply_sayit_snapshot(
        &self,
        home: &Path,
        client: &SayItClient,
        rt: &tokio::runtime::Runtime,
        binding: &SayItContext,
        key: &SayItSourceKey,
        rev: u64,
        snapshot_sha256: &str,
        compiled_at_ms: Option<u64>,
        staged_projections: &mut BTreeMap<SayItSourceKey, SayItProjectionState>,
        memories: &mut SayItMemories,
        report: &mut SayItPullReport,
        allow_resolve: bool,
    ) -> Result<()> {
        if let Some(existing) = staged_projections.get(key)
            && existing.rev >= rev
        {
            // 已经合入过同修订或更新的版本，不回退。
            return Ok(());
        }
        {
            let mut guard = self.state.lock().map_err(|_| GleanItError::StorageError {
                detail: String::from("后台程序状态锁中毒"),
            })?;
            self.sayit_fence(&mut guard, binding)?;
            if let Some(tombstone) = guard.graph.sayit_tombstone(key)
                && tombstone.blocks_revision(rev)
            {
                // Explicit deletion fences old replay; permanent erasure fences
                // every revision. Scope exclusions never skip an authorized download.
                staged_projections.remove(key);
                return Ok(());
            }
        }

        let bytes = match self.sayit_request(binding, rt, async {
            match client.snapshot(snapshot_sha256).await {
                Err(SayItReadError::Other(error)) => Err(error),
                result => Ok(result),
            }
        })? {
            Ok(bytes) => bytes,
            Err(SayItReadError::SnapshotNotFound) if allow_resolve => {
                let Some(newer) = self.newer_change_for(client, rt, binding, key, rev)? else {
                    return Err(SayItReadError::SnapshotNotFound.into());
                };
                return self.apply_sayit_change(
                    home,
                    client,
                    rt,
                    binding,
                    key,
                    &newer,
                    staged_projections,
                    memories,
                    report,
                    false,
                );
            }
            Err(error) => return Err(error.into()),
        };
        let unreadable = || GleanItError::SerializationError {
            detail: String::from("解析 SayIt 快照失败"),
        };
        let raw: serde_json::Value = serde_json::from_slice(&bytes).map_err(|_| unreadable())?;
        // 密文由用户的设备封给本机的读者公钥，在这里打开；云端没有钥匙。
        let raw = if gleanit_crypto::product_envelope::looks_sealed(&raw) {
            let mut guard = self
                .state
                .lock()
                .map_err(|_| protocol_error("状态锁中毒"))?;
            guard.open_from_product(
                SAYIT,
                &format!("{SAYIT}/record/{}/graph", key.session_id),
                &bytes,
            )?
        } else {
            raw
        };
        let snapshot: EwaveSnapshot = serde_json::from_value(raw).map_err(|_| unreadable())?;
        let context = SayItIngestContext {
            sayit_user_hash: key.user_hash.clone(),
            slice_id: key.slice_id.clone(),
            session_id: key.session_id.clone(),
            snapshot_sha256: String::from(snapshot_sha256),
            change_rev: rev,
            compiled_at_ms,
            now_ms: now_unix_ms(),
            merge_options: MergeOptions::default(),
        };

        let mut guard = self.state.lock().map_err(|_| GleanItError::StorageError {
            detail: String::from("后台程序状态锁中毒"),
        })?;
        self.sayit_fence(&mut guard, binding)?;
        let DaemonMutableState {
            ref mut persisted,
            ref mut graph,
            ..
        } = *guard;
        let mut staged = graph.clone();
        let ingested = staged
            .ingest_sayit_subtree(snapshot.clone(), context)
            .map_err(|_| protocol_error("快照结构验证失败"))?;
        match ingested.status {
            SayItIngestStatus::IngestedNew => report.added += 1,
            SayItIngestStatus::RefiledUpdated => report.updated += 1,
            SayItIngestStatus::DuplicateNoOp => {}
            SayItIngestStatus::DeletedSourceSkipped => {
                staged_projections.remove(key);
                return Ok(());
            }
        }
        if ingested.status != SayItIngestStatus::DuplicateNoOp {
            commit_graph_snapshot(home, persisted, &staged)?;
            *graph = staged;
        }
        let now = now_unix_ms();
        guard.remember_sayit(
            home,
            memories,
            key,
            &snapshot,
            rev,
            snapshot_sha256,
            compiled_at_ms.unwrap_or(now),
            now,
        )?;
        staged_projections.insert(
            key.clone(),
            SayItProjectionState {
                snapshot_sha256: String::from(snapshot_sha256),
                rev,
            },
        );
        Ok(())
    }
}
