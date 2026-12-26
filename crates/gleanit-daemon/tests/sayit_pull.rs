#![forbid(unsafe_code)]
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::todo)]

//! SayIt 结构快照主拉取链路：变更流 → 快照字节 → 幂等合入 → 原子落盘 → 游标。
//!
//! 假 SayIt 服务提供 `/v1/me`、`/v1/changes`、`/v1/snapshots/:sha` 与游标上报，
//! 并按需注入 410、404、哈希不符、快照 500、游标上报失败与本地写盘失败。

mod common;
#[cfg(feature = "product-test-support")]
#[path = "common/product_loopback.rs"]
mod product;

use std::collections::{BTreeMap, BTreeSet};
use std::error::Error;
use std::fs;
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard};

use gleanit_daemon::{DaemonHandle, IpcClient, IpcRequest};
use gleanit_ewave::{BranchOptions, GraphOptions, ObserveOptions, SerpentineGraph};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

type TestResult = Result<(), Box<dyn Error>>;

const USER_HASH: &str = "abc123";
const SLICE_ID: &str = "2026-W49";
const COMPILED_AT: u64 = 1_795_700_000_000;

#[derive(Default)]
struct FakeSayIt {
    /// 当前全部变更（按 rev 升序）：(rev, 变更)。
    changes: Vec<(u64, Value)>,
    /// sha → 快照原始字节。
    snapshots: BTreeMap<String, Vec<u8>>,
    /// 这些 sha 已被新版取代，服务端只保留当前快照，请求它们返回 404。
    superseded_shas: BTreeSet<String>,
    head_rev: u64,
    /// `after > 0 && after < floor` 时返回 410 cursor_too_old。
    floor: u64,
    changes_requests: Vec<u64>,
    snapshot_requests: Vec<String>,
    cursor_attempts: Vec<u64>,
    cursors: Vec<u64>,
    /// 命中这个 sha 时返回 500。
    fail_snapshot_sha: Option<String>,
    /// 命中这个 sha 时返回另一份字节（用于制造哈希不符）。
    override_snapshot: Option<(String, Vec<u8>)>,
    /// 还要让接下来 N 次游标上报失败。
    fail_cursor_puts: usize,
    /// 模拟分页服务端的截断响应：`after=0` 时只回 `{"changes":[]}`。
    partial_after_zero: bool,
    /// 模拟分页不推进：`next` 恒等于 `after`，但 `head_rev` 更高。
    stall: bool,
    /// 某个 sha 404 时追加这些变更（用于验证重新解析）。
    on_snapshot_404: Option<(String, Vec<(u64, Value)>)>,
}

fn lock(state: &Arc<Mutex<FakeSayIt>>) -> Result<MutexGuard<'_, FakeSayIt>, Box<dyn Error>> {
    state
        .lock()
        .map_err(|_| Box::<dyn Error>::from(std::io::Error::other("SayIt 假服务锁中毒")))
}

fn serve(state: Arc<Mutex<FakeSayIt>>) -> Result<product::Server, Box<dyn Error>> {
    Ok(product::Server::new(
        move |method, path, body, metadata| {
            if path == "/v1/me" {
                return match lock(&state) {
                    Ok(state) => product::response(200, product::me(metadata, state.head_rev)),
                    Err(_) => error_response(500, "Test", "lock"),
                };
            }
            route(&state, method, path, body)
        },
    )?)
}

fn json_payload(value: &Value) -> Vec<u8> {
    value.to_string().into_bytes()
}

fn error_response(status: u16, reason: &str, code: &str) -> (String, Vec<u8>) {
    (
        format!("{status} {reason}"),
        json_payload(&json!({ "error": code })),
    )
}

fn route(
    state: &Arc<Mutex<FakeSayIt>>,
    method: &str,
    target: &str,
    body: &[u8],
) -> (String, Vec<u8>) {
    let mut guard = match state.lock() {
        Ok(guard) => guard,
        Err(_) => return error_response(500, "Internal Server Error", "lock_poisoned"),
    };
    if let Some(query) = target.strip_prefix("/v1/changes?") {
        let after: u64 = query
            .split('&')
            .find_map(|kv| kv.strip_prefix("after="))
            .and_then(|v| v.parse().ok())
            .unwrap_or(0);
        guard.changes_requests.push(after);
        if guard.partial_after_zero && after == 0 {
            return ("200 OK".to_owned(), json_payload(&json!({ "changes": [] })));
        }
        if guard.stall {
            return (
                "200 OK".to_owned(),
                json_payload(&json!({
                    "changes": [],
                    "next": after,
                    "head_rev": guard.head_rev,
                })),
            );
        }
        if after > 0 && after < guard.floor {
            return error_response(410, "Gone", "cursor_too_old");
        }
        let limit: usize = query
            .split('&')
            .find_map(|kv| kv.strip_prefix("limit="))
            .and_then(|v| v.parse().ok())
            .unwrap_or(200);
        let matching: Vec<Value> = guard
            .changes
            .iter()
            .filter(|(rev, _)| *rev > after)
            .map(|(_, change)| change.clone())
            .collect();
        let more = matching.len() > limit;
        let page: Vec<Value> = matching.into_iter().take(limit).collect();
        let last_rev = page
            .last()
            .and_then(|change| change["rev"].as_u64())
            .unwrap_or(after);
        let next = if more {
            last_rev
        } else {
            guard.head_rev.max(last_rev)
        };
        let payload = json!({
            "changes": page,
            "next": next,
            "head_rev": guard.head_rev,
        });
        return ("200 OK".to_owned(), json_payload(&payload));
    }
    if let Some(sha) = target.strip_prefix("/v1/snapshots/") {
        guard.snapshot_requests.push(sha.to_owned());
        if guard.fail_snapshot_sha.as_deref() == Some(sha) {
            return error_response(500, "Internal Server Error", "snapshot_failed");
        }
        if let Some((override_sha, bytes)) = &guard.override_snapshot
            && override_sha == sha
        {
            return ("200 OK".to_owned(), bytes.clone());
        }
        if !guard.superseded_shas.contains(sha)
            && let Some(bytes) = guard.snapshots.get(sha)
        {
            return ("200 OK".to_owned(), bytes.clone());
        }
        if let Some((trigger, additions)) = guard.on_snapshot_404.clone()
            && trigger == sha
        {
            guard.on_snapshot_404 = None;
            for (rev, change) in additions {
                guard.changes.push((rev, change));
                guard.head_rev = guard.head_rev.max(rev);
            }
        }
        return error_response(404, "Not Found", "snapshot_not_found");
    }
    if method == "PUT" && target.starts_with("/v1/consumers/") {
        let rev = serde_json::from_slice::<Value>(body)
            .ok()
            .and_then(|value| value["rev"].as_u64())
            .unwrap_or(0);
        guard.cursor_attempts.push(rev);
        if guard.fail_cursor_puts > 0 {
            guard.fail_cursor_puts -= 1;
            return error_response(500, "Internal Server Error", "cursor_failed");
        }
        guard.cursors.push(rev);
        return ("200 OK".to_owned(), json_payload(&json!({ "rev": rev })));
    }
    error_response(404, "Not Found", "not_found")
}

fn sealed(session: &str, rev: u64, sha: &str) -> Value {
    json!({
        "op": "sealed", "rev": rev, "user_hash": USER_HASH,
        "slice_id": SLICE_ID, "session_id": session,
        "snapshot_sha256": sha, "compiled_at": COMPILED_AT,
    })
}

fn edited(session: &str, rev: u64, sha: &str) -> Value {
    json!({
        "op": "edited", "rev": rev, "user_hash": USER_HASH,
        "slice_id": SLICE_ID, "session_id": session,
        "snapshot_sha256": sha, "compiled_at": COMPILED_AT + rev,
    })
}

fn deleted(session: &str, rev: u64) -> Value {
    json!({
        "op": "deleted", "rev": rev, "user_hash": USER_HASH,
        "slice_id": SLICE_ID, "session_id": session,
    })
}

fn vocab(rev: u64) -> Value {
    json!({
        "op": "vocab_put", "rev": rev, "term": format!("词{rev}"),
        "aliases": [], "source": "edit",
    })
}

fn unknown(rev: u64) -> Value {
    json!({ "op": "future_op", "rev": rev, "payload": "ignored" })
}

/// 制造一次本地原子写失败：`write_private_file_atomic` 在 debug 构建里会消费这个标记。
fn inject_write_failure(home: &Path, relative: &str) -> TestResult {
    fs::create_dir_all(home.join("sayit"))?;
    fs::write(home.join(format!("{relative}.fail")), b"injected")?;
    Ok(())
}

fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// 按 SayIt `compile.ts` 的层级构造一份 v2.1 快照，返回 (sha256, 原始字节)。
fn snapshot_for(session: &str, text: &str) -> Result<(String, Vec<u8>), Box<dyn Error>> {
    let mut graph = SerpentineGraph::new(GraphOptions {
        name: Some(format!("sayit:{session}")),
        emb_model_id: String::from("sayit-embed-64d-v1"),
        emb_dim: 64,
        auto_split: false,
        ..GraphOptions::default()
    })?;
    let project = graph.add_branch(BranchOptions {
        id: Some(format!("p_{session}")),
        label: Some(String::from("工作")),
        text: Some(String::from("工作项目")),
        data: Some(json!({ "role": "project", "sessionId": session })),
        ..BranchOptions::default()
    })?;
    let record = graph.add_branch(BranchOptions {
        id: Some(format!("r_{session}")),
        label: Some(String::from("记录")),
        text: Some(String::from("记录说明")),
        data: Some(json!({ "role": "record", "sessionId": session })),
        parent: Some(project.id),
        ..BranchOptions::default()
    })?;
    let section = graph.add_branch(BranchOptions {
        id: Some(format!("s_{session}")),
        label: Some(String::from("第一篇")),
        text: Some(String::from("章节正文")),
        data: Some(json!({ "role": "section", "sessionId": session })),
        parent: Some(record.id),
        ..BranchOptions::default()
    })?;
    graph.add(
        json!({ "role": "fact", "sessionId": session }),
        ObserveOptions {
            id: Some(format!("i_{session}")),
            text: Some(String::from(text)),
            parent: Some(section.id),
            ..ObserveOptions::default()
        },
    )?;
    let mut snapshot = graph.to_snapshot_with_emb_meta();
    snapshot
        .meta
        .get_or_insert_with(BTreeMap::new)
        .insert(String::from("handoff_version"), json!("2.1"));
    let bytes = serde_json::to_vec(&snapshot)?;
    let sha = sha256_hex(&bytes);
    Ok((sha, bytes))
}

fn register(snapshot: &(String, Vec<u8>), state: &Arc<Mutex<FakeSayIt>>) -> TestResult {
    lock(state)?
        .snapshots
        .insert(snapshot.0.clone(), snapshot.1.clone());
    Ok(())
}

fn start(
    home: &Path,
    server: &product::Server,
) -> Result<(DaemonHandle, IpcClient), Box<dyn Error>> {
    let (daemon, client) = product::start(home, server)?;
    product::connect(home, &daemon, &client, json!({"project_ids":null}));
    Ok((daemon, client))
}

fn pull_raw(client: &IpcClient) -> Result<Value, Box<dyn Error>> {
    Ok(serde_json::to_value(client.call(&IpcRequest::SayItPull)?)?)
}

fn pull_report(client: &IpcClient) -> Result<Value, Box<dyn Error>> {
    let response = pull_raw(client)?;
    assert_eq!(response["kind"], "say_it_pull", "{response}");
    Ok(response["data"].clone())
}

fn pull_error(client: &IpcClient) -> Result<String, Box<dyn Error>> {
    let response = pull_raw(client)?;
    assert_eq!(response["kind"], "error", "{response}");
    let detail = response["data"]["detail"].as_str().unwrap_or_default();
    Ok(String::from(detail))
}

fn connection(home: &Path) -> Result<Value, Box<dyn Error>> {
    // No completed pull means no progress file; do not invent a credential/state write.
    if !home.join("sayit/connection.json").exists() {
        return Ok(json!({"cursor":0,"projections":[]}));
    }
    Ok(serde_json::from_slice(&fs::read(
        home.join("sayit/connection.json"),
    )?)?)
}

fn graph_json(home: &Path) -> Result<Value, Box<dyn Error>> {
    let state: Value =
        serde_json::from_slice(&fs::read(home.join("identity/sovereign_state.json"))?)?;
    let raw = state["graph_json_v2"]
        .as_str()
        .ok_or_else(|| Box::<dyn Error>::from("主权状态缺少 graph_json_v2"))?;
    Ok(serde_json::from_str(raw)?)
}

fn graph_text(home: &Path) -> Result<String, Box<dyn Error>> {
    Ok(serde_json::to_string(&graph_json(home)?)?)
}

/// 图里有几个节点的正文恰好是这一句（由它写成的往事是另一条，不算在内）。
fn text_count(home: &Path, needle: &str) -> Result<usize, Box<dyn Error>> {
    Ok(graph_json(home)?["nodes"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|node| node["text"].as_str() == Some(needle))
        .count())
}

fn node_with_text<'a>(graph: &'a Value, text: &str) -> Option<&'a Value> {
    graph["nodes"]
        .as_array()?
        .iter()
        .find(|node| node["text"].as_str() == Some(text))
}

fn node_is_valid(node: &Value) -> bool {
    node["time"]["invalidAt"].is_null()
}

fn has_tombstone(graph: &Value, session: &str) -> bool {
    graph["nodes"].as_array().is_some_and(|nodes| {
        nodes.iter().any(|node| {
            node["kind"] == "root"
                && node["meta"]["glit_sayit_tombstones"]
                    .as_array()
                    .is_some_and(|tombstones| {
                        tombstones.iter().any(|tombstone| {
                            tombstone["key"]["session_id"].as_str() == Some(session)
                        })
                    })
        })
    })
}

fn projection_state(conn: &Value, session: &str) -> Option<(String, u64)> {
    conn["projections"].as_array()?.iter().find_map(|entry| {
        if entry["key"]["session_id"].as_str() != Some(session) {
            return None;
        }
        Some((
            entry["state"]["snapshot_sha256"].as_str()?.to_owned(),
            entry["state"]["rev"].as_u64()?,
        ))
    })
}

fn projection_sessions(conn: &Value) -> Vec<String> {
    conn["projections"]
        .as_array()
        .map(|entries| {
            entries
                .iter()
                .filter_map(|entry| entry["key"]["session_id"].as_str().map(String::from))
                .collect()
        })
        .unwrap_or_default()
}

#[test]
fn sealed_edited_deleted_replace_projection_and_persist_cursor() -> TestResult {
    let root = common::temp_root("sayit")?;
    let home = root.join("h");
    let state = Arc::new(Mutex::new(FakeSayIt::default()));
    let base = serve(Arc::clone(&state))?;

    let v1 = snapshot_for("ses_a", "第一版正文")?;
    register(&v1, &state)?;
    {
        let mut fake = lock(&state)?;
        fake.changes = vec![(1, sealed("ses_a", 1, &v1.0))];
        fake.head_rev = 1;
    }
    let (daemon, client) = start(&home, &base)?;

    let first = pull_report(&client)?;
    assert_eq!(first["connected"], true, "{first}");
    assert_eq!(first["added"], 1, "{first}");
    assert_eq!(first["updated"], 0, "{first}");
    assert_eq!(first["erased"], 0, "{first}");
    assert_eq!(first["cursor"], 1, "{first}");
    assert_eq!(first["rebuilt"], false, "{first}");
    assert!(
        graph_text(&home)?.contains("第一版正文"),
        "首次拉取必须把结构正文合进图"
    );
    let conn = connection(&home)?;
    assert_eq!(conn["cursor"], 1, "{conn}");
    assert_eq!(
        projection_state(&conn, "ses_a"),
        Some((v1.0.clone(), 1)),
        "{conn}"
    );
    assert_eq!(lock(&state)?.cursors, vec![1]);

    let v2 = snapshot_for("ses_a", "第二版正文")?;
    register(&v2, &state)?;
    {
        let mut fake = lock(&state)?;
        fake.changes.push((2, edited("ses_a", 2, &v2.0)));
        fake.head_rev = 2;
    }
    let second = pull_report(&client)?;
    assert_eq!(second["updated"], 1, "{second}");
    assert_eq!(second["added"], 0, "{second}");
    assert_eq!(second["cursor"], 2, "{second}");
    let graph = graph_json(&home)?;
    let new_node = node_with_text(&graph, "第二版正文").ok_or("缺少新版正文")?;
    assert!(node_is_valid(new_node), "新版正文必须有效");
    let old_node = node_with_text(&graph, "第一版正文").ok_or("旧版历史应保留")?;
    assert!(!node_is_valid(old_node), "旧版正文必须失效");
    let conn = connection(&home)?;
    assert_eq!(
        projection_state(&conn, "ses_a"),
        Some((v2.0.clone(), 2)),
        "{conn}"
    );
    assert_eq!(lock(&state)?.cursors, vec![1, 2]);

    {
        let mut fake = lock(&state)?;
        fake.changes.push((3, deleted("ses_a", 3)));
        fake.head_rev = 3;
    }
    let third = pull_report(&client)?;
    assert_eq!(third["erased"], 1, "{third}");
    assert_eq!(third["cursor"], 3, "{third}");
    let text = graph_text(&home)?;
    assert!(!text.contains("第一版正文"), "删除后不得残留旧正文: {text}");
    assert!(!text.contains("第二版正文"), "删除后不得残留新正文: {text}");
    assert!(
        has_tombstone(&graph_json(&home)?, "ses_a"),
        "删除必须留墓碑"
    );
    let conn = connection(&home)?;
    assert_eq!(projection_state(&conn, "ses_a"), None, "{conn}");
    assert_eq!(conn["cursor"], 3, "{conn}");
    assert_eq!(lock(&state)?.cursors, vec![1, 2, 3]);

    drop(daemon);
    let _ = fs::remove_dir_all(&root);
    Ok(())
}

#[test]
fn multiple_revisions_in_one_page_apply_only_the_last() -> TestResult {
    let root = common::temp_root("sayit")?;
    let home = root.join("h");
    let state = Arc::new(Mutex::new(FakeSayIt::default()));
    let base = serve(Arc::clone(&state))?;

    let old = snapshot_for("ses_multi", "旧正文")?;
    let new = snapshot_for("ses_multi", "新正文")?;
    register(&old, &state)?;
    register(&new, &state)?;
    {
        let mut fake = lock(&state)?;
        fake.changes = vec![
            (1, sealed("ses_multi", 1, &old.0)),
            (2, edited("ses_multi", 2, &new.0)),
        ];
        fake.head_rev = 2;
    }
    let (daemon, client) = start(&home, &base)?;

    let report = pull_report(&client)?;
    assert_eq!(report["added"], 1, "同页只应合入最后修订: {report}");
    assert_eq!(report["cursor"], 2, "{report}");
    assert_eq!(
        lock(&state)?.snapshot_requests,
        vec![new.0.clone()],
        "较早修订的快照不应被下载"
    );
    let graph = graph_json(&home)?;
    assert!(node_with_text(&graph, "新正文").is_some());
    assert!(node_with_text(&graph, "旧正文").is_none());

    drop(daemon);
    let _ = fs::remove_dir_all(&root);
    Ok(())
}

#[test]
fn remote_cursor_failure_is_retried_without_new_changes() -> TestResult {
    let root = common::temp_root("sayit")?;
    let home = root.join("h");
    let state = Arc::new(Mutex::new(FakeSayIt::default()));
    let base = serve(Arc::clone(&state))?;

    let v1 = snapshot_for("ses_cursor", "游标重试正文")?;
    register(&v1, &state)?;
    {
        let mut fake = lock(&state)?;
        fake.changes = vec![(1, sealed("ses_cursor", 1, &v1.0))];
        fake.head_rev = 1;
        fake.fail_cursor_puts = 1;
    }
    let (daemon, client) = start(&home, &base)?;

    assert!(pull_error(&client)?.contains("上报游标"));
    assert_eq!(text_count(&home, "游标重试正文")?, 1);
    assert_eq!(connection(&home)?["cursor"], 1, "本地游标已落盘");
    {
        let fake = lock(&state)?;
        assert_eq!(fake.cursors, Vec::<u64>::new(), "第一次远端上报失败");
        assert_eq!(fake.cursor_attempts, vec![1]);
    }

    let second = pull_report(&client)?;
    assert_eq!(second["cursor"], 1, "{second}");
    {
        let fake = lock(&state)?;
        assert_eq!(fake.cursor_attempts, vec![1, 1], "无新变更也要重试远端游标");
        assert_eq!(fake.cursors, vec![1]);
        assert_eq!(
            fake.snapshot_requests,
            vec![v1.0.clone()],
            "游标已落盘，不应重复下载同一快照"
        );
    }

    drop(daemon);
    let _ = fs::remove_dir_all(&root);
    Ok(())
}

#[test]
fn hash_mismatch_does_not_touch_graph_or_cursor() -> TestResult {
    let root = common::temp_root("sayit")?;
    let home = root.join("h");
    let state = Arc::new(Mutex::new(FakeSayIt::default()));
    let base = serve(Arc::clone(&state))?;

    let v1 = snapshot_for("ses_bad", "不该进来的正文")?;
    register(&v1, &state)?;
    {
        let mut fake = lock(&state)?;
        fake.changes = vec![(1, sealed("ses_bad", 1, &v1.0))];
        fake.head_rev = 1;
        fake.override_snapshot = Some((v1.0.clone(), b"not the snapshot".to_vec()));
    }
    let (daemon, client) = start(&home, &base)?;

    let detail = pull_error(&client)?;
    assert!(
        detail.contains("sha256") || detail.contains("Integrity"),
        "必须报告哈希不符: {detail}"
    );
    assert_eq!(connection(&home)?["cursor"], 0, "失败不得推进游标");
    assert!(projection_state(&connection(&home)?, "ses_bad").is_none());
    assert!(!graph_text(&home)?.contains("不该进来的正文"));
    assert_eq!(lock(&state)?.cursors, Vec::<u64>::new());

    drop(daemon);
    let _ = fs::remove_dir_all(&root);
    Ok(())
}

#[test]
fn missing_snapshot_does_not_advance_cursor_and_can_retry() -> TestResult {
    let root = common::temp_root("sayit")?;
    let home = root.join("h");
    let state = Arc::new(Mutex::new(FakeSayIt::default()));
    let base = serve(Arc::clone(&state))?;

    let v1 = snapshot_for("ses_404", "稍后补上的正文")?;
    {
        let mut fake = lock(&state)?;
        fake.changes = vec![(1, sealed("ses_404", 1, &v1.0))];
        fake.head_rev = 1;
    }
    let (daemon, client) = start(&home, &base)?;

    let detail = pull_error(&client)?;
    assert!(detail.contains("快照"), "必须说明快照缺失: {detail}");
    assert_eq!(connection(&home)?["cursor"], 0, "404 不得推进游标");

    register(&v1, &state)?;
    let report = pull_report(&client)?;
    assert_eq!(report["added"], 1, "{report}");
    assert_eq!(report["cursor"], 1, "{report}");
    assert!(graph_text(&home)?.contains("稍后补上的正文"));
    assert_eq!(lock(&state)?.cursors, vec![1]);

    drop(daemon);
    let _ = fs::remove_dir_all(&root);
    Ok(())
}

#[test]
fn cursor_too_old_rebuilds_from_zero_and_clears_missing_projections() -> TestResult {
    let root = common::temp_root("sayit")?;
    let home = root.join("h");
    let state = Arc::new(Mutex::new(FakeSayIt::default()));
    let base = serve(Arc::clone(&state))?;

    let a1 = snapshot_for("ses_a", "A旧正文")?;
    let b = snapshot_for("ses_b", "B正文")?;
    register(&a1, &state)?;
    register(&b, &state)?;
    {
        let mut fake = lock(&state)?;
        fake.changes = vec![
            (1, sealed("ses_a", 1, &a1.0)),
            (2, sealed("ses_b", 2, &b.0)),
        ];
        fake.head_rev = 2;
    }
    let (daemon, client) = start(&home, &base)?;

    let first = pull_report(&client)?;
    assert_eq!(first["added"], 2, "{first}");
    assert_eq!(first["cursor"], 2, "{first}");
    let conn = connection(&home)?;
    assert_eq!(projection_sessions(&conn), vec!["ses_a", "ses_b"]);

    let a2 = snapshot_for("ses_a", "A新正文")?;
    register(&a2, &state)?;
    {
        let mut fake = lock(&state)?;
        // 清理窗口吞掉了 B 的全部行，A 只剩最新一条修订。
        fake.changes = vec![
            (1, sealed("ses_a", 1, &a1.0)),
            (3, edited("ses_a", 3, &a2.0)),
        ];
        fake.head_rev = 3;
        fake.floor = 3;
    }
    let rebuilt = pull_report(&client)?;
    assert_eq!(rebuilt["rebuilt"], true, "{rebuilt}");
    assert_eq!(rebuilt["updated"], 1, "{rebuilt}");
    assert_eq!(rebuilt["erased"], 1, "{rebuilt}");
    assert_eq!(rebuilt["cursor"], 3, "{rebuilt}");
    let conn = connection(&home)?;
    assert_eq!(projection_sessions(&conn), vec!["ses_a"], "{conn}");
    assert_eq!(
        projection_state(&conn, "ses_a"),
        Some((a2.0.clone(), 3)),
        "{conn}"
    );
    let graph = graph_json(&home)?;
    assert!(node_with_text(&graph, "A新正文").is_some());
    assert!(
        node_with_text(&graph, "B正文").is_none(),
        "410 重建时没出现的来源必须当作已删除"
    );
    assert!(has_tombstone(&graph, "ses_b"));

    drop(daemon);
    let _ = fs::remove_dir_all(&root);
    Ok(())
}

#[test]
fn cursor_too_old_rebuild_does_not_resurrect_deleted_text() -> TestResult {
    let root = common::temp_root("sayit")?;
    let home = root.join("h");
    let state = Arc::new(Mutex::new(FakeSayIt::default()));
    let base = serve(Arc::clone(&state))?;

    let secret = snapshot_for("ses_deleted", "秘密正文")?;
    let other = snapshot_for("ses_alive", "保留正文")?;
    register(&secret, &state)?;
    register(&other, &state)?;
    {
        let mut fake = lock(&state)?;
        fake.changes = vec![
            (1, sealed("ses_deleted", 1, &secret.0)),
            (2, sealed("ses_alive", 2, &other.0)),
        ];
        fake.head_rev = 2;
    }
    let (daemon, client) = start(&home, &base)?;
    let first = pull_report(&client)?;
    assert_eq!(first["added"], 2, "{first}");

    {
        let mut fake = lock(&state)?;
        fake.changes.push((3, deleted("ses_deleted", 3)));
        fake.head_rev = 3;
    }
    let deleted_report = pull_report(&client)?;
    assert_eq!(deleted_report["erased"], 1, "{deleted_report}");
    assert!(!graph_text(&home)?.contains("秘密正文"));

    let replacement = snapshot_for("ses_alive", "保留正文新版")?;
    register(&replacement, &state)?;
    {
        let mut fake = lock(&state)?;
        // 删除记录被清理，只剩更早的 sealed 行；墓碑必须挡住复活。
        fake.changes = vec![
            (1, sealed("ses_deleted", 1, &secret.0)),
            (4, edited("ses_alive", 4, &replacement.0)),
        ];
        fake.head_rev = 4;
        fake.floor = 4;
    }
    let rebuilt = pull_report(&client)?;
    assert_eq!(rebuilt["rebuilt"], true, "{rebuilt}");
    assert_eq!(rebuilt["cursor"], 4, "{rebuilt}");
    let graph = graph_json(&home)?;
    assert!(
        !graph_text(&home)?.contains("秘密正文"),
        "410 重建不得复活已删除正文"
    );
    assert!(has_tombstone(&graph, "ses_deleted"));
    let requests = lock(&state)?.snapshot_requests.clone();
    assert_eq!(
        requests.iter().filter(|sha| **sha == secret.0).count(),
        1,
        "墓碑来源在重建中不应再次下载快照: {requests:?}"
    );

    drop(daemon);
    let _ = fs::remove_dir_all(&root);
    Ok(())
}

#[test]
fn changes_newer_than_the_rebuild_head_are_not_lost() -> TestResult {
    let root = common::temp_root("sayit")?;
    let home = root.join("h");
    let state = Arc::new(Mutex::new(FakeSayIt::default()));
    let base = serve(Arc::clone(&state))?;

    let a = snapshot_for("ses_head", "重建时正文")?;
    register(&a, &state)?;
    {
        let mut fake = lock(&state)?;
        fake.changes = vec![(1, sealed("ses_head", 1, &a.0))];
        fake.head_rev = 1;
    }
    let (daemon, client) = start(&home, &base)?;
    let first = pull_report(&client)?;
    assert_eq!(first["cursor"], 1, "{first}");

    {
        let mut fake = lock(&state)?;
        fake.floor = 2;
        fake.head_rev = 2;
    }
    let rebuilt = pull_report(&client)?;
    assert_eq!(rebuilt["rebuilt"], true, "{rebuilt}");
    assert_eq!(rebuilt["cursor"], 2, "{rebuilt}");

    let b = snapshot_for("ses_after", "重建后新正文")?;
    register(&b, &state)?;
    {
        let mut fake = lock(&state)?;
        fake.changes.push((3, sealed("ses_after", 3, &b.0)));
        fake.head_rev = 3;
    }
    let after = pull_report(&client)?;
    assert_eq!(after["added"], 1, "重建 head 之后的变更不得漏掉: {after}");
    assert_eq!(after["cursor"], 3, "{after}");
    assert!(graph_text(&home)?.contains("重建后新正文"));

    drop(daemon);
    let _ = fs::remove_dir_all(&root);
    Ok(())
}

#[test]
fn unknown_and_vocab_changes_do_not_block_the_cursor() -> TestResult {
    let root = common::temp_root("sayit")?;
    let home = root.join("h");
    let state = Arc::new(Mutex::new(FakeSayIt::default()));
    let base = serve(Arc::clone(&state))?;

    {
        let mut fake = lock(&state)?;
        fake.changes = vec![(1, vocab(1)), (2, unknown(2))];
        fake.head_rev = 2;
    }
    let (daemon, client) = start(&home, &base)?;

    let first = pull_report(&client)?;
    assert_eq!(first["added"], 0, "{first}");
    assert_eq!(first["cursor"], 2, "未知与词表变更不得阻塞游标: {first}");
    assert_eq!(lock(&state)?.snapshot_requests, Vec::<String>::new());

    let v = snapshot_for("ses_vocab", "词表之后的正文")?;
    register(&v, &state)?;
    {
        let mut fake = lock(&state)?;
        fake.changes.push((3, sealed("ses_vocab", 3, &v.0)));
        fake.head_rev = 3;
    }
    let second = pull_report(&client)?;
    assert_eq!(second["added"], 1, "{second}");
    assert_eq!(second["cursor"], 3, "{second}");

    drop(daemon);
    let _ = fs::remove_dir_all(&root);
    Ok(())
}

#[test]
fn graph_save_failure_keeps_cursor_and_retry_does_not_double_apply() -> TestResult {
    let root = common::temp_root("sayit")?;
    let home = root.join("h");
    let state = Arc::new(Mutex::new(FakeSayIt::default()));
    let base = serve(Arc::clone(&state))?;

    let v1 = snapshot_for("ses_graphfail", "只应出现一次")?;
    register(&v1, &state)?;
    {
        let mut fake = lock(&state)?;
        fake.changes = vec![(1, sealed("ses_graphfail", 1, &v1.0))];
        fake.head_rev = 1;
    }
    let (daemon, client) = start(&home, &base)?;

    inject_write_failure(&home, "identity/sovereign_state.json")?;
    let detail = pull_error(&client)?;
    assert!(
        detail.contains("注入的写盘失败"),
        "必须报告图保存失败: {detail}"
    );
    assert_eq!(connection(&home)?["cursor"], 0, "图保存失败不得推进游标");
    assert_eq!(lock(&state)?.cursors, Vec::<u64>::new());

    let retry = pull_report(&client)?;
    assert_eq!(retry["added"], 1, "{retry}");
    assert_eq!(retry["cursor"], 1, "{retry}");
    assert_eq!(
        text_count(&home, "只应出现一次")?,
        1,
        "重试不得重复合入同一快照"
    );
    assert_eq!(lock(&state)?.cursors, vec![1]);

    drop(daemon);
    let _ = fs::remove_dir_all(&root);
    Ok(())
}

#[test]
fn connection_save_failure_keeps_cursor_and_retry_is_idempotent() -> TestResult {
    let root = common::temp_root("sayit")?;
    let home = root.join("h");
    let state = Arc::new(Mutex::new(FakeSayIt::default()));
    let base = serve(Arc::clone(&state))?;

    let v1 = snapshot_for("ses_connfail", "连接写失败正文")?;
    register(&v1, &state)?;
    {
        let mut fake = lock(&state)?;
        fake.changes = vec![(1, sealed("ses_connfail", 1, &v1.0))];
        fake.head_rev = 1;
    }
    let (daemon, client) = start(&home, &base)?;

    inject_write_failure(&home, "sayit/connection.json")?;
    let detail = pull_error(&client)?;
    assert!(
        detail.contains("注入的写盘失败"),
        "必须报告连接文件保存失败: {detail}"
    );
    assert_eq!(
        connection(&home)?["cursor"],
        0,
        "连接保存失败时游标不得推进"
    );
    assert_eq!(lock(&state)?.cursors, Vec::<u64>::new());
    assert!(
        graph_text(&home)?.contains("连接写失败正文"),
        "图必须先于连接成功落盘"
    );

    let retry = pull_report(&client)?;
    assert_eq!(retry["added"], 0, "重试应看到既有投影: {retry}");
    assert_eq!(retry["cursor"], 1, "{retry}");
    assert_eq!(text_count(&home, "连接写失败正文")?, 1, "重试不得重复合入");
    let conn = connection(&home)?;
    assert_eq!(
        projection_state(&conn, "ses_connfail"),
        Some((v1.0.clone(), 1)),
        "{conn}"
    );
    assert_eq!(lock(&state)?.cursors, vec![1]);

    drop(daemon);
    let _ = fs::remove_dir_all(&root);
    Ok(())
}

#[test]
fn revisions_straddling_a_page_boundary_fetch_only_the_current_snapshot() -> TestResult {
    let root = common::temp_root("sayit")?;
    let home = root.join("h");
    let state = Arc::new(Mutex::new(FakeSayIt::default()));
    let base = serve(Arc::clone(&state))?;

    let old = snapshot_for("ses_straddle", "旧页正文")?;
    let new = snapshot_for("ses_straddle", "新页正文")?;
    register(&new, &state)?;
    {
        let mut fake = lock(&state)?;
        let mut changes: Vec<(u64, Value)> = (1..=199).map(|rev| (rev, vocab(rev))).collect();
        changes.push((200, sealed("ses_straddle", 200, &old.0)));
        changes.push((201, edited("ses_straddle", 201, &new.0)));
        fake.changes = changes;
        fake.head_rev = 201;
        // 服务端只保留当前快照；旧 sha 已被取代，直接请求会 404。
        fake.superseded_shas.insert(old.0.clone());
    }
    let (daemon, client) = start(&home, &base)?;

    let report = pull_report(&client)?;
    assert_eq!(report["added"], 1, "跨页只应合入最后修订: {report}");
    assert_eq!(report["cursor"], 201, "{report}");
    let graph = graph_json(&home)?;
    assert!(node_with_text(&graph, "新页正文").is_some());
    assert!(node_with_text(&graph, "旧页正文").is_none());
    {
        let fake = lock(&state)?;
        assert!(
            fake.changes_requests.len() >= 2,
            "必须跨两页读取变更流: {:?}",
            fake.changes_requests
        );
        assert!(
            fake.snapshot_requests.contains(&new.0),
            "必须请求当前快照: {:?}",
            fake.snapshot_requests
        );
        assert!(
            !fake.snapshot_requests.contains(&old.0),
            "不得请求已被取代的快照: {:?}",
            fake.snapshot_requests
        );
    }

    drop(daemon);
    let _ = fs::remove_dir_all(&root);
    Ok(())
}

#[test]
fn multi_page_change_stream_reaches_head_and_applies_the_last_change() -> TestResult {
    let root = common::temp_root("sayit")?;
    let home = root.join("h");
    let state = Arc::new(Mutex::new(FakeSayIt::default()));
    let base = serve(Arc::clone(&state))?;

    let current = snapshot_for("ses_pages", "跨页正文")?;
    register(&current, &state)?;
    {
        let mut fake = lock(&state)?;
        let mut changes: Vec<(u64, Value)> = (1..=205).map(|rev| (rev, vocab(rev))).collect();
        changes.push((206, sealed("ses_pages", 206, &current.0)));
        fake.changes = changes;
        fake.head_rev = 206;
    }
    let (daemon, client) = start(&home, &base)?;

    let report = pull_report(&client)?;
    assert_eq!(report["added"], 1, "{report}");
    assert_eq!(report["cursor"], 206, "必须翻到 head: {report}");
    assert!(graph_text(&home)?.contains("跨页正文"));
    {
        let fake = lock(&state)?;
        assert!(
            fake.changes_requests.len() >= 2,
            "超过一页的变更流必须分页读取: {:?}",
            fake.changes_requests
        );
        assert_eq!(fake.snapshot_requests, vec![current.0.clone()]);
    }

    drop(daemon);
    let _ = fs::remove_dir_all(&root);
    Ok(())
}

#[test]
fn partial_rebuild_page_fails_without_cleanup_or_cursor_write() -> TestResult {
    let root = common::temp_root("sayit")?;
    let home = root.join("h");
    let state = Arc::new(Mutex::new(FakeSayIt::default()));
    let base = serve(Arc::clone(&state))?;

    let a = snapshot_for("ses_keep_a", "保留A")?;
    let b = snapshot_for("ses_keep_b", "保留B")?;
    register(&a, &state)?;
    register(&b, &state)?;
    {
        let mut fake = lock(&state)?;
        fake.changes = vec![
            (1, sealed("ses_keep_a", 1, &a.0)),
            (2, sealed("ses_keep_b", 2, &b.0)),
        ];
        fake.head_rev = 2;
    }
    let (daemon, client) = start(&home, &base)?;
    let first = pull_report(&client)?;
    assert_eq!(first["cursor"], 2, "{first}");

    {
        let mut fake = lock(&state)?;
        fake.floor = 3;
        fake.head_rev = 3;
        fake.partial_after_zero = true;
    }
    let detail = pull_error(&client)?;
    assert!(!detail.is_empty(), "截断的分页必须报错");
    let conn = connection(&home)?;
    assert_eq!(conn["cursor"], 2, "重建未到 head 不得写游标");
    assert!(projection_state(&conn, "ses_keep_a").is_some(), "{conn}");
    assert!(projection_state(&conn, "ses_keep_b").is_some(), "{conn}");
    let graph = graph_json(&home)?;
    assert!(
        node_with_text(&graph, "保留A").is_some(),
        "不得提前清理投影"
    );
    assert!(
        node_with_text(&graph, "保留B").is_some(),
        "不得提前清理投影"
    );
    assert!(!has_tombstone(&graph, "ses_keep_a"));
    assert!(!has_tombstone(&graph, "ses_keep_b"));
    assert_eq!(lock(&state)?.cursors, vec![2], "失败不得上报远端游标");

    drop(daemon);
    let _ = fs::remove_dir_all(&root);
    Ok(())
}

#[test]
fn mid_rebuild_snapshot_failure_keeps_old_projections_and_cursor() -> TestResult {
    let root = common::temp_root("sayit")?;
    let home = root.join("h");
    let state = Arc::new(Mutex::new(FakeSayIt::default()));
    let base = serve(Arc::clone(&state))?;

    let a = snapshot_for("ses_mid_a", "A旧正文")?;
    let b = snapshot_for("ses_mid_b", "B旧正文")?;
    let c = snapshot_for("ses_mid_c", "C旧正文")?;
    let a_new = snapshot_for("ses_mid_a", "A新正文")?;
    let b_new = snapshot_for("ses_mid_b", "B新正文")?;
    register(&a, &state)?;
    register(&b, &state)?;
    register(&c, &state)?;
    register(&a_new, &state)?;
    // b_new 故意不登记：重建到第二个来源时 404。
    {
        let mut fake = lock(&state)?;
        fake.changes = vec![
            (1, sealed("ses_mid_a", 1, &a.0)),
            (2, sealed("ses_mid_b", 2, &b.0)),
            (3, sealed("ses_mid_c", 3, &c.0)),
        ];
        fake.head_rev = 3;
    }
    let (daemon, client) = start(&home, &base)?;
    let first = pull_report(&client)?;
    assert_eq!(first["cursor"], 3, "{first}");

    {
        let mut fake = lock(&state)?;
        // 重建结果里 C 消失；B 的新版快照不可用。B 的修订更小，会先失败。
        fake.changes = vec![
            (4, edited("ses_mid_b", 4, &b_new.0)),
            (5, edited("ses_mid_a", 5, &a_new.0)),
        ];
        fake.floor = 4;
        fake.head_rev = 5;
    }
    let detail = pull_error(&client)?;
    assert!(!detail.is_empty(), "第二个来源的快照失败必须整次失败");
    let conn = connection(&home)?;
    assert_eq!(conn["cursor"], 3, "重建中途失败不得写游标");
    assert_eq!(
        projection_state(&conn, "ses_mid_a"),
        Some((a.0.clone(), 1)),
        "{conn}"
    );
    assert_eq!(
        projection_state(&conn, "ses_mid_b"),
        Some((b.0.clone(), 2)),
        "{conn}"
    );
    assert_eq!(
        projection_state(&conn, "ses_mid_c"),
        Some((c.0.clone(), 3)),
        "{conn}"
    );
    let graph = graph_json(&home)?;
    assert!(node_with_text(&graph, "B旧正文").is_some());
    assert!(node_with_text(&graph, "C旧正文").is_some());
    assert!(!has_tombstone(&graph, "ses_mid_c"), "失败不得清理缺失投影");
    assert_eq!(lock(&state)?.cursors, vec![3]);

    drop(daemon);
    let _ = fs::remove_dir_all(&root);
    Ok(())
}

#[test]
fn missing_snapshot_is_re_resolved_from_a_newer_change() -> TestResult {
    let root = common::temp_root("sayit")?;
    let home = root.join("h");
    let state = Arc::new(Mutex::new(FakeSayIt::default()));
    let base = serve(Arc::clone(&state))?;

    let old = snapshot_for("ses_resolve", "旧解析正文")?;
    let new = snapshot_for("ses_resolve", "新解析正文")?;
    register(&new, &state)?;
    {
        let mut fake = lock(&state)?;
        fake.changes = vec![(1, sealed("ses_resolve", 1, &old.0))];
        fake.head_rev = 1;
        fake.superseded_shas.insert(old.0.clone());
        fake.on_snapshot_404 = Some((old.0.clone(), vec![(2, edited("ses_resolve", 2, &new.0))]));
    }
    let (daemon, client) = start(&home, &base)?;

    let report = pull_report(&client)?;
    assert_eq!(report["added"], 1, "{report}");
    assert_eq!(report["cursor"], 1, "第一阶段 head 为 1: {report}");
    let graph = graph_json(&home)?;
    assert!(node_with_text(&graph, "新解析正文").is_some());
    assert!(node_with_text(&graph, "旧解析正文").is_none());

    let second = pull_report(&client)?;
    assert_eq!(second["cursor"], 2, "下一次拉取必须补到新修订: {second}");
    assert_eq!(text_count(&home, "新解析正文")?, 1, "不得重复合入");

    drop(daemon);
    let _ = fs::remove_dir_all(&root);
    Ok(())
}

#[test]
fn reconnecting_with_a_different_account_is_rejected_and_agents_do_not_share_progress() -> TestResult
{
    let root = common::temp_root("sayit")?;
    let home = root.join("h");
    let state = Arc::new(Mutex::new(FakeSayIt::default()));
    let base = serve(Arc::clone(&state))?;

    let v = snapshot_for("ses_account", "账号正文")?;
    register(&v, &state)?;
    {
        let mut fake = lock(&state)?;
        fake.changes = vec![(1, sealed("ses_account", 1, &v.0))];
        fake.head_rev = 1;
    }
    let (daemon, client) = start(&home, &base)?;
    let first = pull_report(&client)?;
    assert_eq!(first["cursor"], 1, "{first}");
    assert!(projection_state(&connection(&home)?, "ses_account").is_some());

    let before = connection(&home)?;
    let graph_before = graph_json(&home)?;
    let operation = product::begin(&client, "reauthorize", None);
    let pending = product::call(&client, json!({"action":"status"}));
    let requests = base.remote.lock().map_err(|_| "lock")?.management_requests;
    base.remote.lock().map_err(|_| "lock")?.wrong_owner = true;
    let rejected = product::authorize(&client, operation);
    assert_eq!(rejected["kind"], "error", "{rejected}");
    assert_eq!(product::call(&client, json!({"action":"status"})), pending);
    assert_eq!(
        base.remote.lock().map_err(|_| "lock")?.management_requests,
        requests
    );
    assert_eq!(connection(&home)?, before);
    assert_eq!(graph_json(&home)?, graph_before);
    base.remote.lock().map_err(|_| "lock")?.wrong_owner = false;
    let other_home = root.join("other");
    let (other, other_client) = start(&other_home, &base)?;
    assert_ne!(
        other.runtime_info().agent_id,
        daemon.runtime_info().agent_id
    );
    assert_eq!(connection(&other_home)?["cursor"], 0);
    assert_eq!(pull_report(&other_client)?["added"], 1);
    assert_eq!(connection(&home)?, before);
    drop(other);

    drop(daemon);
    let _ = fs::remove_dir_all(&root);
    Ok(())
}

#[test]
fn remote_head_behind_local_cursor_rebuilds_instead_of_wedging() -> TestResult {
    let root = common::temp_root("sayit")?;
    let home = root.join("h");
    let state = Arc::new(Mutex::new(FakeSayIt::default()));
    let base = serve(Arc::clone(&state))?;

    let a = snapshot_for("ses_rollback_a", "回退前的A")?;
    let b = snapshot_for("ses_rollback_b", "回退前的B")?;
    register(&a, &state)?;
    register(&b, &state)?;
    {
        let mut fake = lock(&state)?;
        fake.changes = vec![
            (1, sealed("ses_rollback_a", 1, &a.0)),
            (2, sealed("ses_rollback_b", 2, &b.0)),
        ];
        fake.head_rev = 2;
    }
    let (daemon, client) = start(&home, &base)?;

    let first = pull_report(&client)?;
    assert_eq!(first["cursor"], 2, "{first}");
    assert_eq!(
        projection_sessions(&connection(&home)?),
        vec!["ses_rollback_a", "ses_rollback_b"]
    );

    {
        let mut fake = lock(&state)?;
        // 服务端回退：head 低于本地游标，不能一直卡在“拒绝回退”。
        fake.changes = vec![(1, sealed("ses_rollback_a", 1, &a.0))];
        fake.head_rev = 1;
    }
    let rebuilt = pull_report(&client)?;
    assert_eq!(rebuilt["rebuilt"], true, "{rebuilt}");
    assert_eq!(rebuilt["cursor"], 1, "{rebuilt}");
    assert_eq!(rebuilt["erased"], 1, "{rebuilt}");
    let conn = connection(&home)?;
    assert_eq!(conn["cursor"], 1, "{conn}");
    assert_eq!(projection_sessions(&conn), vec!["ses_rollback_a"], "{conn}");
    let graph = graph_json(&home)?;
    assert!(node_with_text(&graph, "回退前的A").is_some());
    assert!(
        node_with_text(&graph, "回退前的B").is_none(),
        "重建结果里没出现的旧投影必须清掉"
    );
    assert!(has_tombstone(&graph, "ses_rollback_b"));
    assert_eq!(lock(&state)?.cursors, vec![2, 1]);
    assert_eq!(
        base.remote.lock().map_err(|_| "lock")?.cursor,
        2,
        "较低 ack 请求不回退服务端游标"
    );

    drop(daemon);
    let _ = fs::remove_dir_all(&root);
    Ok(())
}

#[test]
fn a_change_page_that_does_not_advance_before_head_is_a_protocol_error() -> TestResult {
    let root = common::temp_root("sayit")?;
    let home = root.join("h");
    let state = Arc::new(Mutex::new(FakeSayIt::default()));
    let base = serve(Arc::clone(&state))?;

    let v = snapshot_for("ses_stall", "不应被合入")?;
    register(&v, &state)?;
    {
        let mut fake = lock(&state)?;
        fake.changes = vec![(1, sealed("ses_stall", 1, &v.0))];
        fake.head_rev = 1;
        fake.stall = true;
    }
    let (daemon, client) = start(&home, &base)?;

    let detail = pull_error(&client)?;
    assert!(detail.contains("未推进"), "必须报告分页卡住: {detail}");
    assert_eq!(connection(&home)?["cursor"], 0, "卡住的页不得推进游标");
    assert!(!graph_text(&home)?.contains("不应被合入"));
    assert_eq!(lock(&state)?.cursors, Vec::<u64>::new());

    drop(daemon);
    let _ = fs::remove_dir_all(&root);
    Ok(())
}

#[test]
fn product_me_mismatch_or_missing_field_never_changes_authority_or_progress() -> TestResult {
    let root = common::temp_root("sayit_me")?;
    let home = root.join("h");
    let state = Arc::new(Mutex::new(FakeSayIt::default()));
    let server = serve(state.clone())?;
    let (daemon, client) = start(&home, &server)?;
    pull_report(&client)?;
    let progress = connection(&home)?;
    let graph = graph_json(&home)?;
    let authority = product::call(&client, json!({"action":"status"}));
    let me = product::me(&server.remote.lock().map_err(|_| "lock")?.metadata, 0);
    let mut invalid = Vec::new();
    for field in [
        "connection_id",
        "consumer_id",
        "agent_id",
        "generation",
        "scopes",
        "project_ids",
        "head_rev",
    ] {
        let mut value = me.clone();
        value.as_object_mut().ok_or("object")?.remove(field);
        invalid.push(value);
    }
    for (field, value) in [
        ("connection_id", json!("other")),
        ("consumer_id", json!("other")),
        ("agent_id", json!("other")),
        ("generation", json!(2)),
        ("scopes", json!(["sayit.records.read"])),
        ("project_ids", json!(["other"])),
    ] {
        let mut bad = me.clone();
        bad[field] = value;
        invalid.push(bad);
    }
    for bad in invalid {
        server.remote.lock().map_err(|_| "lock")?.me_override = Some(bad);
        assert!(!pull_error(&client)?.is_empty());
        assert_eq!(connection(&home)?, progress);
        assert_eq!(graph_json(&home)?, graph);
        assert_eq!(
            product::call(&client, json!({"action":"status"})),
            authority
        );
    }
    drop(daemon);
    fs::remove_dir_all(root)?;
    Ok(())
}

#[test]
fn every_product_401_403_persists_needs_reauth_and_keeps_committed_data() -> TestResult {
    for path in ["/v1/me", "/v1/changes", "/v1/snapshots/", "/v1/consumers/"] {
        for status in [401, 403] {
            let root = common::temp_root("sayit_auth")?;
            let home = root.join("h");
            let state = Arc::new(Mutex::new(FakeSayIt::default()));
            let server = serve(state.clone())?;
            let (daemon, client) = start(&home, &server)?;
            let first = snapshot_for("first", "已提交正文")?;
            let next = snapshot_for("next", "新正文")?;
            register(&first, &state)?;
            register(&next, &state)?;
            {
                let mut s = lock(&state)?;
                s.changes = vec![(1, sealed("first", 1, &first.0))];
                s.head_rev = 1;
            }
            pull_report(&client)?;
            {
                let mut s = lock(&state)?;
                s.changes.push((2, sealed("next", 2, &next.0)));
                s.head_rev = 2;
            }
            server.remote.lock().map_err(|_| "lock")?.reject = Some((path.into(), status));
            let reply = client.call(&IpcRequest::SayItPull)?;
            let safe = format!("{reply:?}") + &serde_json::to_string(&reply)?;
            assert!(!safe.contains("CANARY"));
            assert_eq!(
                serde_json::to_value(reply)?["data"]["code"],
                "CREDENTIAL_REJECTED"
            );
            assert_eq!(
                product::call(&client, json!({"action":"status"}))["data"]["state"],
                "needs_reauth"
            );
            assert!(graph_text(&home)?.contains("已提交正文"));
            let expected = if path == "/v1/consumers/" { 2 } else { 1 };
            assert_eq!(connection(&home)?["cursor"], expected);
            assert_eq!(graph_text(&home)?.contains("新正文"), expected == 2);
            let requests = server.remote.lock().map_err(|_| "lock")?.requests.len();
            assert!(!pull_error(&client)?.is_empty());
            drop(daemon);
            let (daemon, client) = product::start(&home, &server)?;
            assert_eq!(
                product::call(&client, json!({"action":"status"}))["data"]["state"],
                "needs_reauth"
            );
            assert!(!pull_error(&client)?.is_empty());
            assert_eq!(
                server.remote.lock().map_err(|_| "lock")?.requests.len(),
                requests
            );
            server.remote.lock().map_err(|_| "lock")?.reject = None;
            let operation = product::begin(&client, "reauthorize", None);
            assert_eq!(
                product::authorize(&client, operation)["data"]["generation"],
                2
            );
            assert_eq!(pull_report(&client)?["cursor"], 2);
            assert_eq!(text_count(&home, "新正文")?, 1);
            drop(daemon);
            fs::remove_dir_all(root)?;
        }
    }
    Ok(())
}

#[test]
fn each_data_http_releases_global_lock_gates_management_and_fences_late_results() -> TestResult {
    use std::{
        sync::atomic::Ordering,
        time::{Duration, Instant},
    };
    for (path, rejected) in [
        ("/v1/me", false),
        ("/v1/changes", false),
        ("/v1/snapshots/", false),
        ("/v1/consumers/", false),
        ("/v1/me", true),
    ] {
        let root = common::temp_root("sayit_gate")?;
        let home = root.join("h");
        let state = Arc::new(Mutex::new(FakeSayIt::default()));
        let server = serve(state.clone())?;
        let (daemon, client) = start(&home, &server)?;
        pull_report(&client)?;
        let before_graph = graph_json(&home)?;
        let before_progress = connection(&home)?;
        let snapshot = snapshot_for("late", "迟到正文")?;
        register(&snapshot, &state)?;
        {
            let mut s = lock(&state)?;
            s.changes = vec![(1, sealed("late", 1, &snapshot.0))];
            s.head_rev = 1;
        }
        if rejected {
            server.remote.lock().map_err(|_| "lock")?.reject = Some((path.into(), 401));
        }
        *server.pause.lock().map_err(|_| "lock")? = Some(path.into());
        let other = IpcClient::connect_from_home(&home)?.ok_or("IPC")?;
        let pending = std::thread::spawn(move || other.call(&IpcRequest::SayItPull));
        let deadline = Instant::now() + Duration::from_secs(5);
        while !server.waiting.load(Ordering::Relaxed) {
            assert!(
                Instant::now() < deadline,
                "data request did not reach server"
            );
            std::thread::sleep(Duration::from_millis(2));
        }
        let fast = IpcClient::from_home_unprobed(&home)
            .ok_or("IPC")?
            .with_timeout(Duration::from_millis(500));
        assert_eq!(
            serde_json::to_value(fast.call(&IpcRequest::Status)?)?["kind"],
            "status"
        );
        assert_eq!(
            product::call(&fast, json!({"action":"status"}))["data"]["state"],
            "active"
        );
        for kind in ["reauthorize", "disconnect"] {
            assert_eq!(
                product::call(&fast, json!({"action":"begin","kind":kind}))["kind"],
                "error"
            );
        }
        let other_purpose: IpcRequest = serde_json::from_value(
            json!({"method":"product_connection","params":{"purpose":"feedback","command":{"action":"begin","kind":"connect"}}}),
        )?;
        assert_eq!(
            serde_json::to_value(fast.call(&other_purpose)?)?["kind"],
            "product_connection"
        );
        assert_eq!(
            server
                .remote
                .lock()
                .map_err(|_| "lock")?
                .management_requests,
            1
        );
        assert_eq!(server.remote.lock().map_err(|_| "lock")?.oauth_requests, 2);
        let db = rusqlite::Connection::open(home.join("fabric/registry-trust.sqlite3"))?;
        db.execute("UPDATE pins SET sub=?", ["11".repeat(32)])?;
        *server.pause.lock().map_err(|_| "lock")? = None;
        let result = pending.join().map_err(|_| "thread")??;
        assert_eq!(serde_json::to_value(result)?["kind"], "error");
        if path != "/v1/consumers/" {
            assert_eq!(connection(&home)?, before_progress);
            assert_eq!(graph_json(&home)?, before_graph);
            assert_eq!(server.remote.lock().map_err(|_| "lock")?.cursor, 0);
        } else {
            // Ack is already in flight; its earlier local commit is retained, not rolled back.
            assert_eq!(connection(&home)?["cursor"], 1);
        }
        db.execute(
            "UPDATE pins SET sub=?",
            [gleanit_crypto::hex_encode(&Sha256::digest(product::SUB))],
        )?;
        assert_eq!(
            product::call(&client, json!({"action":"status"}))["data"]["state"],
            "active"
        );
        drop(daemon);
        fs::remove_dir_all(root)?;
    }
    Ok(())
}

#[test]
fn data_pull_uses_only_sealed_authority_and_exports_no_credentials() -> TestResult {
    use std::io::Read;
    let root = common::temp_root("sayit_private")?;
    let home = root.join("h");
    let state = Arc::new(Mutex::new(FakeSayIt::default()));
    let server = serve(state.clone())?;
    let (daemon, client) = start(&home, &server)?;
    let snapshot = snapshot_for("private", "公开合成正文")?;
    register(&snapshot, &state)?;
    {
        let mut s = lock(&state)?;
        s.changes = vec![(1, sealed("private", 1, &snapshot.0))];
        s.head_rev = 1;
    }
    pull_report(&client)?;
    let progress = connection(&home)?;
    let db = rusqlite::Connection::open(home.join("spine/spine.sqlite"))?;
    let rows: Vec<(String, String)> = db
        .prepare("SELECT blob_key,payload_json FROM private_blobs WHERE blob_key LIKE 'product-%'")?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<Result<_, _>>()?;
    assert_eq!(rows.len(), 3);
    for (_, ciphertext) in &rows {
        let _: gleanit_crypto::DeviceSealedSecret = serde_json::from_str(ciphertext)?;
    }
    for field in [
        "token",
        "base_url",
        "generation",
        "records",
        "consumer_id",
        "account",
    ] {
        assert!(progress.get(field).is_none());
    }
    let requests = server.remote.lock().map_err(|_| "lock")?.requests.len();
    let mut tampered = progress.clone();
    tampered["generation"] = json!(99);
    tampered["token"] = json!("UNTRUSTED_LOCAL");
    fs::write(
        home.join("sayit/connection.json"),
        serde_json::to_vec(&tampered)?,
    )?;
    assert!(!pull_error(&client)?.is_empty());
    assert_eq!(
        server.remote.lock().map_err(|_| "lock")?.requests.len(),
        requests
    );
    fs::write(
        home.join("sayit/connection.json"),
        serde_json::to_vec(&progress)?,
    )?;
    drop(daemon);
    let (mut daemon, client) = product::start(&home, &server)?;
    assert_eq!(pull_report(&client)?["cursor"], 1);
    assert_eq!(
        server
            .remote
            .lock()
            .map_err(|_| "lock")?
            .management_requests,
        1
    );
    let zip_path = root.join("export.zip");
    let exported = client.call(&IpcRequest::Export {
        zip_path: zip_path.clone(),
        include_sealed_spine: true,
        passphrase: Some("synthetic-reader-export".into()),
    })?;
    assert!(
        !matches!(exported, gleanit_daemon::IpcResponse::Error { .. }),
        "{exported:?}"
    );
    let mut archive = zip::ZipArchive::new(fs::File::open(zip_path)?)?;
    let mut contents = Vec::new();
    for i in 0..archive.len() {
        let mut entry = archive.by_index(i)?;
        if !entry.is_dir() {
            entry.read_to_end(&mut contents)?;
        }
    }
    assert!(!contents.is_empty());
    for (key, ciphertext) in &rows {
        for needle in [key, ciphertext] {
            assert!(
                !contents
                    .windows(needle.len())
                    .any(|v| v == needle.as_bytes())
            );
        }
    }
    for needle in [
        product::SECRET,
        "ACCESS_CANARY",
        "VERIFIER_CANARY",
        product::ERROR_CANARY,
    ] {
        assert!(
            !contents
                .windows(needle.len())
                .any(|v| v == needle.as_bytes())
        );
    }
    daemon.shutdown()?;
    fn scan(path: &Path) -> TestResult {
        for entry in fs::read_dir(path)? {
            let path = entry?.path();
            if path.is_dir() {
                scan(&path)?;
            } else if path.is_file() {
                let bytes = fs::read(&path)?;
                for needle in [
                    product::SECRET,
                    "ACCESS_CANARY",
                    "VERIFIER_CANARY",
                    product::ERROR_CANARY,
                ] {
                    assert!(
                        !bytes.windows(needle.len()).any(|v| v == needle.as_bytes()),
                        "plaintext in {}",
                        path.display()
                    );
                }
            }
        }
        Ok(())
    }
    scan(&root)?;
    fs::remove_dir_all(root)?;
    Ok(())
}

#[test]
fn malformed_snapshot_error_never_echoes_upstream_fields() -> TestResult {
    let root = common::temp_root("sayit_bad")?;
    let home = root.join("h");
    let state = Arc::new(Mutex::new(FakeSayIt::default()));
    let server = serve(state.clone())?;
    let (daemon, client) = start(&home, &server)?;
    let snapshot = snapshot_for("bad", "not imported")?;
    let mut value: Value = serde_json::from_slice(&snapshot.1)?;
    value["meta"]["handoff_version"] = json!(product::ERROR_CANARY);
    let bytes = serde_json::to_vec(&value)?;
    let hash = sha256_hex(&bytes);
    {
        let mut s = lock(&state)?;
        s.snapshots.insert(hash.clone(), bytes);
        s.changes = vec![(1, sealed("bad", 1, &hash))];
        s.head_rev = 1;
    }
    let reply = client.call(&IpcRequest::SayItPull)?;
    assert_eq!(serde_json::to_value(&reply)?["kind"], "error");
    assert!(!format!("{reply:?}").contains(product::ERROR_CANARY));
    assert!(!graph_text(&home)?.contains("not imported"));
    drop(daemon);
    fs::remove_dir_all(root)?;
    Ok(())
}

#[test]
fn completed_scope_rebuild_cleans_graph_committed_before_a_ledger_failure() -> TestResult {
    let root = common::temp_root("sayit_graph_ledger")?;
    let home = root.join("h");
    let state = Arc::new(Mutex::new(FakeSayIt::default()));
    let server = serve(state.clone())?;
    let (daemon, client) = start(&home, &server)?;
    let a = snapshot_for("a", "keep A")?;
    let b = snapshot_for("b", "remove B")?;
    register(&a, &state)?;
    register(&b, &state)?;
    {
        let mut s = lock(&state)?;
        s.changes = vec![(1, sealed("a", 1, &a.0))];
        s.head_rev = 1;
    }
    pull_report(&client)?;
    {
        let mut s = lock(&state)?;
        s.changes.push((2, sealed("b", 2, &b.0)));
        s.head_rev = 2;
    }
    inject_write_failure(&home, "sayit/connection.json")?;
    assert!(pull_error(&client)?.contains("写盘失败"));
    assert_eq!(projection_sessions(&connection(&home)?), vec!["a"]);
    assert!(graph_text(&home)?.contains("remove B"));
    let op = product::begin(&client, "disconnect", None);
    assert_eq!(product::authorize(&client, op)["data"]["state"], "revoked");
    let op = product::begin(
        &client,
        "connect",
        Some(json!({"project_ids":["project-a"]})),
    );
    assert_eq!(product::authorize(&client, op)["data"]["state"], "active");
    {
        let mut s = lock(&state)?;
        s.changes = vec![(1, sealed("a", 1, &a.0))];
    }
    let rebuilt = pull_report(&client)?;
    assert_eq!(rebuilt["rebuilt"], true);
    assert_eq!(rebuilt["erased"], 1);
    assert!(!graph_text(&home)?.contains("remove B"));
    assert!(graph_text(&home)?.contains("keep A"));
    drop(daemon);
    fs::remove_dir_all(root)?;
    Ok(())
}

#[test]
fn first_progress_write_failure_then_fresh_scope_does_not_orphan_graph_sources() -> TestResult {
    let root = common::temp_root("sayit_first_ledger")?;
    let home = root.join("h");
    let state = Arc::new(Mutex::new(FakeSayIt::default()));
    let server = serve(state.clone())?;
    let (daemon, client) = start(&home, &server)?;
    let a = snapshot_for("a", "keep first A")?;
    let b = snapshot_for("b", "remove first B")?;
    register(&a, &state)?;
    register(&b, &state)?;
    {
        let mut s = lock(&state)?;
        s.changes = vec![(1, sealed("a", 1, &a.0)), (2, sealed("b", 2, &b.0))];
        s.head_rev = 2;
    }
    inject_write_failure(&home, "sayit/connection.json")?;
    assert!(pull_error(&client)?.contains("写盘失败"));
    assert!(!home.join("sayit/connection.json").exists());
    assert!(graph_text(&home)?.contains("remove first B"));
    let op = product::begin(&client, "disconnect", None);
    assert_eq!(product::authorize(&client, op)["data"]["state"], "revoked");
    let op = product::begin(
        &client,
        "connect",
        Some(json!({"project_ids":["project-a"]})),
    );
    assert_eq!(product::authorize(&client, op)["data"]["state"], "active");
    lock(&state)?.changes = vec![(1, sealed("a", 1, &a.0))];
    let report = pull_report(&client)?;
    assert_eq!(report["rebuilt"], true);
    assert_eq!(report["erased"], 1);
    assert!(!graph_text(&home)?.contains("remove first B"));
    assert!(graph_text(&home)?.contains("keep first A"));
    drop(daemon);
    fs::remove_dir_all(root)?;
    Ok(())
}

fn cli_pull(home: &Path, default_home: &Path) -> Result<std::process::Output, Box<dyn Error>> {
    Ok(std::process::Command::new(env!("CARGO_BIN_EXE_glit"))
        .args(["sayit", "pull", "--home"])
        .arg(home)
        .env("GLEANIT_HOME", default_home)
        .output()?)
}

fn assert_cli_private(output: &std::process::Output) {
    for bytes in [&output.stdout, &output.stderr] {
        let text = String::from_utf8_lossy(bytes);
        for needle in [
            product::SECRET,
            "ACCESS_CANARY",
            "VERIFIER_CANARY",
            product::ERROR_CANARY,
            "CLI_PAYLOAD_CANARY",
            "CLI_ARGUMENT_CANARY",
        ] {
            assert!(
                !text.contains(needle),
                "CLI output contains a private canary"
            );
        }
    }
}

#[test]
fn real_cli_sayit_pull_uses_exact_home_and_commits_graph_cursor_and_ack() -> TestResult {
    let root = common::temp_root("sayit_cli")?;
    let home = root.join("h");
    let default_home = root.join("d");
    let state = Arc::new(Mutex::new(FakeSayIt::default()));
    let server = serve(state.clone())?;
    let (daemon, _client) = start(&home, &server)?;
    let decoy_state = Arc::new(Mutex::new(FakeSayIt::default()));
    let decoy_server = serve(decoy_state.clone())?;
    let (decoy, _decoy_client) = start(&default_home, &decoy_server)?;
    let snapshot = snapshot_for("cli", "CLI_PAYLOAD_CANARY")?;
    register(&snapshot, &state)?;
    {
        let mut s = lock(&state)?;
        s.changes = vec![(1, sealed("cli", 1, &snapshot.0))];
        s.head_rev = 1;
    }
    let output = cli_pull(&home, &default_home)?;
    assert_cli_private(&output);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8(output.stdout)?;
    assert!(
        stdout.contains("added=1") && stdout.contains("cursor=1"),
        "{stdout}"
    );
    assert!(graph_text(&home)?.contains("CLI_PAYLOAD_CANARY"));
    assert_eq!(projection_sessions(&connection(&home)?), vec!["cli"]);
    assert_eq!(connection(&home)?["cursor"], 1);
    assert_eq!(server.remote.lock().map_err(|_| "lock")?.cursor, 1);
    assert!(
        decoy_server
            .remote
            .lock()
            .map_err(|_| "lock")?
            .requests
            .is_empty()
    );
    assert!(!graph_text(&default_home)?.contains("CLI_PAYLOAD_CANARY"));

    {
        let mut s = lock(&state)?;
        s.changes.push((2, deleted("cli", 2)));
        s.head_rev = 2;
    }
    let output = cli_pull(&home, &default_home)?;
    assert_cli_private(&output);
    assert!(output.status.success());
    assert!(String::from_utf8_lossy(&output.stdout).contains("erased=1"));
    assert!(!graph_text(&home)?.contains("CLI_PAYLOAD_CANARY"));
    assert_eq!(connection(&home)?["cursor"], 2);
    assert_eq!(lock(&state)?.cursors, vec![1, 2]);

    // Omitted --home follows the isolated environment, not the prior invocation.
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_glit"))
        .args(["sayit", "pull"])
        .env("GLEANIT_HOME", &default_home)
        .output()?;
    assert_cli_private(&output);
    assert!(output.status.success());
    assert!(String::from_utf8_lossy(&output.stdout).contains("cursor=0"));
    assert_eq!(lock(&decoy_state)?.cursors, vec![0]);
    assert_eq!(connection(&home)?["cursor"], 2);
    drop(decoy);
    drop(daemon);
    fs::remove_dir_all(root)?;
    Ok(())
}

#[test]
fn real_cli_sayit_pull_rejects_all_credential_failures_and_needs_reauth_without_success()
-> TestResult {
    for path in ["/v1/me", "/v1/changes", "/v1/snapshots/", "/v1/consumers/"] {
        for status in [401, 403] {
            let root = common::temp_root("sayit_cli_auth")?;
            let home = root.join("h");
            let state = Arc::new(Mutex::new(FakeSayIt::default()));
            let server = serve(state.clone())?;
            let (daemon, client) = start(&home, &server)?;
            let first = snapshot_for("first", "已提交 CLI 正文")?;
            let next = snapshot_for("next", "CLI_PAYLOAD_CANARY")?;
            register(&first, &state)?;
            register(&next, &state)?;
            {
                let mut s = lock(&state)?;
                s.changes = vec![(1, sealed("first", 1, &first.0))];
                s.head_rev = 1;
            }
            let output = cli_pull(&home, &home)?;
            assert_cli_private(&output);
            assert!(output.status.success());
            {
                let mut s = lock(&state)?;
                s.changes.push((2, sealed("next", 2, &next.0)));
                s.head_rev = 2;
            }
            server.remote.lock().map_err(|_| "lock")?.reject = Some((path.into(), status));
            let output = cli_pull(&home, &home)?;
            assert_cli_private(&output);
            assert!(!output.status.success(), "{path} {status}");
            assert!(
                output.stdout.is_empty(),
                "failure cannot print a success summary"
            );
            assert!(!output.stderr.is_empty());
            assert_eq!(
                product::call(&client, json!({"action":"status"}))["data"]["state"],
                "needs_reauth"
            );
            let cursor = if path == "/v1/consumers/" { 2 } else { 1 };
            assert_eq!(connection(&home)?["cursor"], cursor);
            assert!(graph_text(&home)?.contains("已提交 CLI 正文"));
            assert_eq!(
                graph_text(&home)?.contains("CLI_PAYLOAD_CANARY"),
                cursor == 2
            );
            let requests = server.remote.lock().map_err(|_| "lock")?.requests.len();
            let output = cli_pull(&home, &home)?;
            assert_cli_private(&output);
            assert!(!output.status.success());
            assert!(output.stdout.is_empty());
            assert_eq!(
                server.remote.lock().map_err(|_| "lock")?.requests.len(),
                requests
            );
            drop(daemon);
            fs::remove_dir_all(root)?;
        }
    }
    Ok(())
}

#[test]
fn real_cli_sayit_pull_invalid_arguments_and_jellit_pull_send_no_requests() -> TestResult {
    let root = common::temp_root("sayit_cli_args")?;
    let home = root.join("h");
    let state = Arc::new(Mutex::new(FakeSayIt::default()));
    let server = serve(state.clone())?;
    let (daemon, client) = start(&home, &server)?;
    let before = product::call(&client, json!({"action":"status"}));
    let graph = graph_json(&home)?;
    for args in [
        vec!["sayit", "pull", "--token", "CLI_ARGUMENT_CANARY"],
        vec!["sayit", "pull", "--base-url", "CLI_ARGUMENT_CANARY"],
        vec!["sayit", "pull", "--projects", "CLI_ARGUMENT_CANARY"],
        vec!["sayit", "pull", "--all-projects"],
        vec!["sayit", "pull", "--purpose", "behavior"],
        vec!["sayit", "pull", "--home"],
        vec![
            "sayit",
            "pull",
            "--home",
            "ignored",
            "--home",
            "ignored-again",
        ],
        vec!["sayit", "pull", "CLI_ARGUMENT_CANARY"],
        vec!["jellit", "pull", "--purpose", "behavior"],
    ] {
        let output = std::process::Command::new(env!("CARGO_BIN_EXE_glit"))
            .args(args)
            .env("GLEANIT_HOME", &home)
            .output()?;
        assert_cli_private(&output);
        assert!(!output.status.success());
        assert!(output.stdout.is_empty());
        assert!(!output.stderr.is_empty());
        assert!(
            server
                .remote
                .lock()
                .map_err(|_| "lock")?
                .requests
                .is_empty()
        );
        assert_eq!(
            server
                .remote
                .lock()
                .map_err(|_| "lock")?
                .management_requests,
            1
        );
        assert_eq!(server.remote.lock().map_err(|_| "lock")?.oauth_requests, 2);
        assert_eq!(product::call(&client, json!({"action":"status"})), before);
        assert_eq!(graph_json(&home)?, graph);
        assert!(!home.join("sayit/connection.json").exists());
    }
    drop(daemon);
    fs::remove_dir_all(root)?;
    Ok(())
}
