#![forbid(unsafe_code)]
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::todo)]

//! SayIt Product 端到端验收：管理/vault → 变更流 → 静态编译夹具 → 图投影。
//!
//! 覆盖设计的 QA-6 / QA-7：多父归属、篇章、条目、时间与逻辑边可查询；新版失效旧投影
//! 且独立批注保留；长章节完整；删除清投影但保留独立记忆；`after=0` 不复活正文；
//! 按当前 provenance 删除来源；墓碑与游标跨重启仍在。

mod common;
#[path = "common/product_loopback.rs"]
mod product;

use std::collections::{BTreeMap, BTreeSet};
use std::error::Error;
use std::fs;
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard};

use gleanit_crypto::{AccountRootKey, DeviceIdentity, EpochKey, EpochKeyRing, hex_decode_fixed};
use gleanit_daemon::{DaemonConfig, DaemonHandle, GleanItDaemon, IpcClient, IpcRequest};
use gleanit_ewave::{
    Authority, GraphOptions, MemoryEntry, MemoryKind, Mutability, ObserveOptions, ProvenanceRecord,
    SerpentineGraph, SourceDependency,
};
use gleanit_spine::{MaterializedStore, RusqliteWalStore, SpineEngine};
use gleanit_types::AgentId;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

type TestResult = Result<(), Box<dyn Error>>;

const USER_HASH: &str = "abc123";
const SLICE_ID: &str = "2026-W49";
const SESSION: &str = "s_mp_2026w49";
const NOW_MS: u64 = 1_795_800_000_000;
const COMPILED_AT: u64 = 1_795_700_000_000;
const DUE_AT: u64 = 1_797_811_200_000;

const OWNER_NOTE_TEXT: &str = "我自己的批注";
const SYS_ALPHA_TEXT: &str = "系统派生的 alpha 摘要";
const USER_ALPHA_TEXT: &str = "我记得 alpha 的要点";
const SYS_OTHER_TEXT: &str = "其他项目的摘要";
const SYS_MEM_ONLY_TEXT: &str = "只依赖一个没有图的来源";
const SYS_CROSS_A_TEXT: &str = "依赖来源 A 的摘要";
const SYS_CROSS_B_TEXT: &str = "依赖来源 B 的摘要";

fn fixture_bytes() -> &'static [u8] {
    include_bytes!("fixtures/sayit/v2_1/multi_parent_edge_snapshot.json")
}

fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn register(state: &Arc<Mutex<FakeSayIt>>, bytes: &[u8]) -> Result<String, Box<dyn Error>> {
    let sha = sha256_hex(bytes);
    lock(state)?.snapshots.insert(sha.clone(), bytes.to_vec());
    Ok(sha)
}

// ---------------------------------------------------------------- 假 SayIt 服务

#[derive(Default)]
struct FakeSayIt {
    /// 当前全部变更（按 rev 升序）：(rev, 变更)。
    changes: Vec<(u64, Value)>,
    /// sha → 快照原始字节。
    snapshots: BTreeMap<String, Vec<u8>>,
    head_rev: u64,
    /// `after > 0 && after < floor` 时返回 410 cursor_too_old。
    floor: u64,
    snapshot_requests: Vec<String>,
    cursors: Vec<u64>,
    projects: BTreeMap<String, Vec<String>>,
    partial: bool,
    unavailable_sha: Option<String>,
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
            route(&state, method, path, body, metadata)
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
    metadata: &Value,
) -> (String, Vec<u8>) {
    let mut guard = match state.lock() {
        Ok(guard) => guard,
        Err(_) => return error_response(500, "Internal Server Error", "lock_poisoned"),
    };
    if let Some(query) = target.strip_prefix("/v1/changes?") {
        if guard.partial {
            return product::response(200, json!({"changes":[]}));
        }
        let after: u64 = query
            .split('&')
            .find_map(|kv| kv.strip_prefix("after="))
            .and_then(|v| v.parse().ok())
            .unwrap_or(0);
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
            // Producer hubside.ts::inScope: ANY project hit exposes the whole record.
            .filter(|(_, change)| {
                let Some(scope) = metadata["resource_scope"]["project_ids"].as_array() else {
                    return true;
                };
                guard
                    .projects
                    .get(change["session_id"].as_str().unwrap_or_default())
                    .is_some_and(|projects| projects.iter().any(|id| scope.contains(&json!(id))))
            })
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
        return (
            "200 OK".to_owned(),
            json_payload(&json!({
                "changes": page,
                "next": next,
                "head_rev": guard.head_rev,
            })),
        );
    }
    if let Some(sha) = target.strip_prefix("/v1/snapshots/") {
        guard.snapshot_requests.push(sha.to_owned());
        if guard.unavailable_sha.as_deref() == Some(sha) {
            return error_response(404, "Test", "not_found");
        }
        if let Some(bytes) = guard.snapshots.get(sha) {
            return ("200 OK".to_owned(), bytes.clone());
        }
        return error_response(404, "Not Found", "snapshot_not_found");
    }
    if method == "PUT" && target.starts_with("/v1/consumers/") {
        let rev = serde_json::from_slice::<Value>(body)
            .ok()
            .and_then(|value| value["rev"].as_u64())
            .unwrap_or(0);
        guard.cursors.push(rev);
        return ("200 OK".to_owned(), json_payload(&json!({ "rev": rev })));
    }
    error_response(404, "Not Found", "not_found")
}

fn sealed(rev: u64, sha: &str) -> Value {
    json!({
        "op": "sealed", "rev": rev, "user_hash": USER_HASH,
        "slice_id": SLICE_ID, "session_id": SESSION,
        "snapshot_sha256": sha, "compiled_at": COMPILED_AT,
    })
}

fn edited(rev: u64, sha: &str) -> Value {
    json!({
        "op": "edited", "rev": rev, "user_hash": USER_HASH,
        "slice_id": SLICE_ID, "session_id": SESSION,
        "snapshot_sha256": sha, "compiled_at": COMPILED_AT + rev,
    })
}

fn deleted_for(session: &str, rev: u64) -> Value {
    json!({
        "op": "deleted", "rev": rev, "user_hash": USER_HASH,
        "slice_id": SLICE_ID, "session_id": session,
    })
}

fn deleted(rev: u64) -> Value {
    deleted_for(SESSION, rev)
}

// ---------------------------------------------------------------- 家目录夹具

fn sayit_dependency(object_id: &str) -> SourceDependency {
    SourceDependency {
        product: String::from("sayit"),
        account_hash: Some(String::from(USER_HASH)),
        object_id: String::from(object_id),
        revision: 1,
        snapshot_sha256: None,
    }
}

fn memory(
    id: &str,
    text: &str,
    written_by: &str,
    sources: &[&str],
    supersedes: Option<&str>,
    dependencies: Vec<SourceDependency>,
) -> MemoryEntry {
    MemoryEntry {
        id: String::from(id),
        kind: MemoryKind::Fact,
        topic: None,
        content: String::from(text),
        about: Vec::new(),
        salience: 0.5,
        evidence_count: 1,
        constant: false,
        untrusted: false,
        muted: false,
        pressure_flags: Vec::new(),
        authority: Authority::Memory,
        mutability: Mutability::memory_free(),
        valid_from_ms: NOW_MS,
        invalid_at_ms: None,
        triggers: Vec::new(),
        provenance: ProvenanceRecord {
            written_by: String::from(written_by),
            at_ms: NOW_MS,
            source_event_ids: sources.iter().map(|s| String::from(*s)).collect(),
            model: None,
            supersedes: supersedes.map(String::from),
            dependencies,
        },
    }
}

fn seed_memories() -> Vec<MemoryEntry> {
    vec![
        memory(
            "owner-note",
            OWNER_NOTE_TEXT,
            "owner",
            &["host:claude-code/one"],
            None,
            Vec::new(),
        ),
        memory(
            "sys-alpha",
            SYS_ALPHA_TEXT,
            "agent_reflection",
            &["arbiter:alpha"],
            None,
            vec![sayit_dependency(SESSION)],
        ),
        memory(
            "user-alpha",
            USER_ALPHA_TEXT,
            "owner",
            &["host:claude-code/two"],
            None,
            vec![sayit_dependency(SESSION)],
        ),
        memory(
            "sys-other",
            SYS_OTHER_TEXT,
            "agent_reflection",
            &["arbiter:other"],
            None,
            vec![SourceDependency {
                product: String::from("notes"),
                account_hash: None,
                object_id: String::from("note-1"),
                revision: 1,
                snapshot_sha256: None,
            }],
        ),
        memory(
            "sys-mem-only",
            SYS_MEM_ONLY_TEXT,
            "agent_reflection",
            &["arbiter:mem-only"],
            None,
            vec![sayit_dependency("ses_mem_only")],
        ),
        memory(
            "sys-cross-a",
            SYS_CROSS_A_TEXT,
            "agent_reflection",
            &["arbiter:cross-a"],
            None,
            vec![sayit_dependency("ses_cross_a")],
        ),
        memory(
            "sys-cross-b",
            SYS_CROSS_B_TEXT,
            "agent_reflection",
            &["arbiter:cross-b"],
            None,
            vec![sayit_dependency("ses_cross_b")],
        ),
    ]
}

fn seed_graph() -> Result<SerpentineGraph, Box<dyn Error>> {
    let mut graph = SerpentineGraph::new(GraphOptions {
        name: Some(String::from("gleanit-home")),
        auto_split: false,
        ..GraphOptions::default()
    })?;
    graph.observe(
        json!({ "note": "independent" }),
        ObserveOptions {
            id: Some(String::from("user_note")),
            text: Some(String::from(OWNER_NOTE_TEXT)),
            ..ObserveOptions::default()
        },
    )?;
    Ok(graph)
}

/// 身份由守护进程自己创世；合成往事作为签名事件写进它的脊柱，不含任何产品凭据。
fn seed_home(home: &Path) -> TestResult {
    GleanItDaemon::start(DaemonConfig::new(home.to_path_buf()))?.shutdown()?;
    let path = home.join("identity/sovereign_state.json");
    let mut state: Value = serde_json::from_slice(&fs::read(&path)?)?;
    let keys: Value = serde_json::from_slice(&fs::read(home.join("identity/keys.json"))?)?;
    let key = |name: &'static str| -> Result<[u8; 32], Box<dyn Error>> {
        Ok(hex_decode_fixed::<32>(
            name,
            keys[name].as_str().ok_or(name)?,
        )?)
    };
    let agent: AgentId = serde_json::from_value(state["agent_id"].clone())?;
    let device = DeviceIdentity::from_seeds(
        serde_json::from_value(state["device_id"].clone())?,
        key("ed25519_seed_hex")?,
        key("xwing_seed_hex")?,
    )?;
    let ring = EpochKeyRing::new_genesis_with_key(
        agent,
        &AccountRootKey::from_bytes(key("root_key_hex")?),
        device.public_record(),
        EpochKey::from_bytes(key("epoch1_key_hex")?),
    )?;
    let store = RusqliteWalStore::open(&home.join("spine/spine.sqlite"))?;
    let head = store
        .list_device_events(device.device_id())?
        .last()
        .map(|event| event.header.hlc)
        .ok_or("创世后脊柱不该是空的")?;
    let now_ms = head.wall_ms() + 1;
    let mut spine = SpineEngine::new(agent, device, ring, head, store)?;
    let base = gleanit_ewave::journal::replay(&mut spine)?.ok_or("创世后应有良知基线")?;
    let mut seeded = base.clone();
    seeded.memories = seed_memories();
    gleanit_ewave::journal::commit(
        &mut spine,
        Some(&base),
        &seeded,
        "system",
        "合成往事",
        now_ms,
    )?;
    drop(spine);
    state["graph_json_v2"] = json!(seed_graph()?.to_json_v2()?);
    fs::write(&path, serde_json::to_vec_pretty(&state)?)?;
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

fn pull_report(client: &IpcClient) -> Result<Value, Box<dyn Error>> {
    let response = serde_json::to_value(client.call(&IpcRequest::SayItPull)?)?;
    assert_eq!(response["kind"], "say_it_pull", "{response}");
    Ok(response["data"].clone())
}

fn pull_error(client: &IpcClient) -> Result<String, Box<dyn Error>> {
    let response = serde_json::to_value(client.call(&IpcRequest::SayItPull)?)?;
    assert_eq!(response["kind"], "error", "{response}");
    Ok(String::from(
        response["data"]["detail"].as_str().unwrap_or_default(),
    ))
}

fn memory_items(client: &IpcClient) -> Result<Vec<Value>, Box<dyn Error>> {
    let response = serde_json::to_value(client.call(&IpcRequest::SeaMemories {
        query: None,
        state: Some(String::from("all")),
        cursor: None,
        limit: Some(100),
    })?)?;
    assert_eq!(response["kind"], "sea_memories", "{response}");
    Ok(response["data"]["items"]
        .as_array()
        .cloned()
        .unwrap_or_default())
}

fn memory_texts(client: &IpcClient) -> Result<Vec<String>, Box<dyn Error>> {
    Ok(memory_items(client)?
        .iter()
        .filter_map(|item| item["text"].as_str().map(String::from))
        .collect())
}

fn memory_ids(client: &IpcClient) -> Result<Vec<String>, Box<dyn Error>> {
    Ok(memory_items(client)?
        .iter()
        .filter_map(|item| item["id"].as_str().map(String::from))
        .collect())
}

/// 报告三桶的优先级与最终良知一致：erased 不在良知里，kept / needs 一定在；
/// 三桶两两不相交。
fn assert_report_matches_final_state(
    report: &Value,
    client: &IpcClient,
) -> Result<(), Box<dyn Error>> {
    let erased = string_list(&report["deletion"]["erased"]);
    let kept = string_list(&report["deletion"]["kept"]);
    let needs = string_list(&report["deletion"]["needs_confirmation"]);
    let existing: BTreeSet<String> = memory_ids(client)?.into_iter().collect();
    for id in &erased {
        assert!(
            !existing.contains(id),
            "erased 编号不得仍在良知里: {id} / {report}"
        );
        assert!(!kept.contains(id), "编号同时出现在 erased 与 kept: {id}");
        assert!(!needs.contains(id), "编号同时出现在 erased 与 needs: {id}");
    }
    for id in &kept {
        assert!(existing.contains(id), "kept 编号必须仍在良知里: {id}");
        assert!(!needs.contains(id), "编号同时出现在 kept 与 needs: {id}");
    }
    for id in &needs {
        assert!(
            existing.contains(id),
            "needs_confirmation 编号必须仍在良知里: {id}"
        );
    }
    Ok(())
}

fn connection(home: &Path) -> Result<Value, Box<dyn Error>> {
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

fn node_with_role<'a>(graph: &'a Value, role: &str) -> Option<&'a Value> {
    graph["nodes"]
        .as_array()?
        .iter()
        .find(|node| node["data"]["role"].as_str() == Some(role))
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

fn string_list(value: &Value) -> Vec<String> {
    value
        .as_array()
        .map(|items| {
            items
                .iter()
                .filter_map(|item| item.as_str().map(String::from))
                .collect()
        })
        .unwrap_or_default()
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

// ---------------------------------------------------------------- 验收

#[test]
fn static_v2_1_fixture_keeps_structure_and_independent_annotations() -> TestResult {
    let root = common::temp_root("sayit_e2e")?;
    let home = root.join("h");
    seed_home(&home)?;
    let state = Arc::new(Mutex::new(FakeSayIt::default()));
    let base = serve(Arc::clone(&state))?;

    let bytes = fixture_bytes();
    let fixture: Value = serde_json::from_slice(bytes)?;
    let long_section = fixture["nodes"]
        .as_array()
        .and_then(|nodes| {
            nodes
                .iter()
                .find(|node| node["id"] == "c_mp2026w49_0")
                .and_then(|node| node["text"].as_str())
        })
        .ok_or("夹具缺少长章节")?;
    assert!(
        long_section.chars().count() > 4_000,
        "夹具里的长章节必须超过 4000 字符"
    );
    let fixture_root_label = fixture["nodes"].as_array().and_then(|nodes| {
        nodes
            .iter()
            .find(|node| node["kind"] == "root")
            .and_then(|node| node["label"].as_str())
    });
    assert_eq!(
        fixture_root_label,
        Some("操作系统大作业的选题"),
        "compileRecord 会把记录标题写进根节点标签"
    );

    let sha = register(&state, bytes)?;
    {
        let mut fake = lock(&state)?;
        fake.changes = vec![(1, sealed(1, &sha))];
        fake.head_rev = 1;
    }
    let (daemon, client) = start(&home, &base)?;

    let first = pull_report(&client)?;
    assert_eq!(first["added"], 1, "{first}");
    assert_eq!(first["cursor"], 1, "{first}");
    assert_eq!(
        first["deletion"],
        json!({ "erased": [], "kept": [], "needs_confirmation": [] }),
        "纯结构导入不应伪造来源删除报告: {first}"
    );

    let graph = graph_json(&home)?;
    let record = node_with_role(&graph, "record").ok_or("缺少记录分支")?;
    assert_eq!(
        record["label"].as_str(),
        Some("操作系统大作业的选题"),
        "记录标签"
    );
    assert_eq!(
        record["meta"]["glit_sayit_source"]["session_id"].as_str(),
        Some(SESSION),
        "来源标记必须落在节点上"
    );
    let parents = record["parents"].as_array().ok_or("记录缺少父节点")?;
    assert!(parents.len() >= 2, "记录必须保留多父归属: {parents:?}");
    let project_labels: Vec<&str> = graph["nodes"]
        .as_array()
        .map(|nodes| {
            nodes
                .iter()
                .filter(|node| node["data"]["role"] == "project")
                .filter_map(|node| node["label"].as_str())
                .collect()
        })
        .unwrap_or_default();
    assert!(
        project_labels.contains(&"操作系统课程大作业"),
        "{project_labels:?}"
    );
    assert!(
        project_labels.contains(&"做点不一样的"),
        "{project_labels:?}"
    );
    let secondary_parent_edge = graph["edges"]
        .as_array()
        .and_then(|edges| {
            edges.iter().find(|edge| {
                edge["kind"] == "hierarchy"
                    && edge["weight"].as_f64() == Some(0.5)
                    && edge["to"].as_str() == record["id"].as_str()
            })
        })
        .ok_or("缺少 0.5 权重的次级父边")?;
    assert!(
        secondary_parent_edge["relation"].is_null(),
        "compileRecord 的默认次级父边不带 relation"
    );

    let section = node_with_text(&graph, long_section).ok_or("长章节必须完整存在")?;
    assert!(node_is_valid(section), "长章节必须有效");
    let items: Vec<&str> = section["children"]
        .as_array()
        .map(|children| children.iter().filter_map(|id| id.as_str()).collect())
        .unwrap_or_default();
    assert!(items.len() >= 3, "章节下应挂条目: {items:?}");

    let deadline = node_with_text(&graph, "交报告").ok_or("缺少事项条目")?;
    assert_eq!(
        deadline["data"]["role"].as_str(),
        Some("deadline"),
        "事项角色"
    );
    assert_eq!(deadline["data"]["dueAt"].as_u64(), Some(DUE_AT), "截止时间");
    assert_eq!(
        deadline["time"]["at"].as_u64(),
        Some(COMPILED_AT),
        "记录时间"
    );
    assert_eq!(
        deadline["time"]["sliceId"].as_str(),
        Some(SLICE_ID),
        "时间切片"
    );

    let edges = graph["edges"].as_array().ok_or("图缺少边")?;
    let undermines = edges
        .iter()
        .find(|edge| edge["relation"].as_str() == Some("undermines"))
        .ok_or("缺少 undermines 边")?;
    assert_eq!(undermines["kind"].as_str(), Some("link"));
    assert_eq!(undermines["polarity"].as_i64(), Some(-1));
    let supports = edges
        .iter()
        .find(|edge| edge["relation"].as_str() == Some("supports"))
        .ok_or("缺少 supports 边")?;
    assert_eq!(supports["polarity"].as_i64(), Some(1));

    let annotation = node_with_text(&graph, OWNER_NOTE_TEXT).ok_or("独立批注应保留")?;
    assert!(node_is_valid(annotation));
    assert!(
        memory_texts(&client)?.iter().any(|t| t == OWNER_NOTE_TEXT),
        "独立记忆也应保留"
    );

    // 新版快照：同一会话、不同 sha。旧投影失效，新投影有效，独立批注不动。
    let mut updated: Value = serde_json::from_slice(bytes)?;
    let new_long_section = long_section.replace("文件系统最稳", "文件系统最新版");
    if let Some(nodes) = updated["nodes"].as_array_mut() {
        for node in nodes {
            if node["id"] == "c_mp2026w49_0" {
                node["text"] = json!(new_long_section);
            }
        }
    }
    let updated_bytes = serde_json::to_vec(&updated)?;
    let updated_sha = register(&state, &updated_bytes)?;
    {
        let mut fake = lock(&state)?;
        fake.changes.push((2, edited(2, &updated_sha)));
        fake.head_rev = 2;
    }
    let second = pull_report(&client)?;
    assert_eq!(second["updated"], 1, "{second}");
    assert_eq!(second["cursor"], 2, "{second}");

    let graph = graph_json(&home)?;
    let old_section = node_with_text(&graph, long_section).ok_or("旧章节应留作历史")?;
    assert!(!node_is_valid(old_section), "旧投影必须失效");
    let new_section = node_with_text(&graph, &new_long_section).ok_or("新章节必须存在")?;
    assert!(node_is_valid(new_section), "新投影必须有效");
    let annotation = node_with_text(&graph, OWNER_NOTE_TEXT).ok_or("独立批注应保留")?;
    assert!(node_is_valid(annotation), "来源更新不得动独立批注");

    drop(daemon);
    let _ = fs::remove_dir_all(&root);
    Ok(())
}

#[test]
fn deletion_report_does_not_hide_memory_only_erasure() -> TestResult {
    let root = common::temp_root("sayit_e2e")?;
    let home = root.join("h");
    seed_home(&home)?;
    let state = Arc::new(Mutex::new(FakeSayIt::default()));
    let base = serve(Arc::clone(&state))?;

    {
        let mut fake = lock(&state)?;
        // 这个来源没有图投影，只有依赖它的派生往事。
        fake.changes = vec![(2, deleted_for("ses_mem_only", 2))];
        fake.head_rev = 2;
    }
    let (daemon, client) = start(&home, &base)?;
    let report = pull_report(&client)?;
    assert_eq!(report["cursor"], 2, "{report}");
    assert_eq!(
        report["erased"], 1,
        "只销毁派生往事也必须算一次删除，不能报 0: {report}"
    );
    let erased = string_list(&report["deletion"]["erased"]);
    assert!(
        erased.iter().any(|id| id == "sys-mem-only"),
        "删除报告不能因为只有往事被删就报 0: {report}"
    );
    assert!(
        !memory_texts(&client)?
            .iter()
            .any(|text| text == SYS_MEM_ONLY_TEXT),
        "依赖该来源的派生往事必须销毁"
    );
    assert_report_matches_final_state(&report, &client)?;

    drop(daemon);
    let _ = fs::remove_dir_all(&root);
    Ok(())
}

#[test]
fn cross_source_deletions_remove_later_erasures_from_kept() -> TestResult {
    let root = common::temp_root("sayit_e2e")?;
    let home = root.join("h");
    seed_home(&home)?;
    let state = Arc::new(Mutex::new(FakeSayIt::default()));
    let base = serve(Arc::clone(&state))?;

    {
        let mut fake = lock(&state)?;
        // 一次拉取删两个来源：A 的 plan 会把依赖 B 的往事列为 kept，随后 B 再把它销毁。
        fake.changes = vec![
            (2, deleted_for("ses_cross_a", 2)),
            (3, deleted_for("ses_cross_b", 3)),
        ];
        fake.head_rev = 3;
    }
    let (daemon, client) = start(&home, &base)?;
    let report = pull_report(&client)?;
    assert_eq!(report["erased"], 2, "{report}");
    let erased = string_list(&report["deletion"]["erased"]);
    let kept = string_list(&report["deletion"]["kept"]);
    assert!(erased.iter().any(|id| id == "sys-cross-a"), "{report}");
    assert!(erased.iter().any(|id| id == "sys-cross-b"), "{report}");
    assert!(
        !kept
            .iter()
            .any(|id| id == "sys-cross-a" || id == "sys-cross-b"),
        "后一个来源销毁的往事必须从 kept 里划掉: {report}"
    );
    assert_report_matches_final_state(&report, &client)?;
    let texts = memory_texts(&client)?;
    assert!(!texts.iter().any(|text| text == SYS_CROSS_A_TEXT));
    assert!(!texts.iter().any(|text| text == SYS_CROSS_B_TEXT));

    drop(daemon);
    let _ = fs::remove_dir_all(&root);
    Ok(())
}

#[test]
fn import_and_delete_in_one_pull_reconciles_current_provenance_kept() -> TestResult {
    let root = common::temp_root("sayit_e2e")?;
    let home = root.join("h");
    seed_home(&home)?;
    let state = Arc::new(Mutex::new(FakeSayIt::default()));
    let base = serve(Arc::clone(&state))?;

    let sha = register(&state, fixture_bytes())?;
    {
        let mut fake = lock(&state)?;
        fake.changes = vec![
            (1, sealed(1, &sha)),
            (2, deleted_for("ses_cross_a", 2)),
            (3, deleted_for("ses_cross_b", 3)),
        ];
        fake.head_rev = 3;
    }
    let (daemon, client) = start(&home, &base)?;
    let report = pull_report(&client)?;
    assert_eq!(report["added"], 1, "{report}");
    assert_eq!(report["erased"], 2, "{report}");
    assert_eq!(report["cursor"], 3, "{report}");
    assert_eq!(
        string_list(&report["deletion"]["erased"]),
        vec!["sys-cross-a", "sys-cross-b"]
    );
    let kept = string_list(&report["deletion"]["kept"]);
    assert!(
        !kept
            .iter()
            .any(|id| id == "sys-cross-a" || id == "sys-cross-b"),
        "同轮后续删除的来源不能残留在 kept: {report}"
    );
    assert!(
        !memory_texts(&client)?
            .iter()
            .any(|text| text == SYS_CROSS_A_TEXT || text == SYS_CROSS_B_TEXT),
        "依赖已删除来源的派生记忆必须销毁"
    );
    assert_report_matches_final_state(&report, &client)?;

    drop(daemon);
    let _ = fs::remove_dir_all(&root);
    Ok(())
}

#[test]
fn deletion_clears_projection_keeps_independent_annotations_and_does_not_resurrect() -> TestResult {
    let root = common::temp_root("sayit_e2e")?;
    let home = root.join("h");
    seed_home(&home)?;
    let state = Arc::new(Mutex::new(FakeSayIt::default()));
    let base = serve(Arc::clone(&state))?;

    let sha = register(&state, fixture_bytes())?;
    {
        let mut fake = lock(&state)?;
        fake.changes = vec![(1, sealed(1, &sha))];
        fake.head_rev = 1;
    }
    let (daemon, client) = start(&home, &base)?;
    let first = pull_report(&client)?;
    assert_eq!(first["cursor"], 1, "{first}");

    let fixture: Value = serde_json::from_slice(fixture_bytes())?;
    let long_section = fixture["nodes"]
        .as_array()
        .and_then(|nodes| {
            nodes
                .iter()
                .find(|node| node["id"] == "c_mp2026w49_0")
                .and_then(|node| node["text"].as_str())
        })
        .ok_or("夹具缺少长章节")?;

    {
        let mut fake = lock(&state)?;
        fake.changes.push((2, deleted(2)));
        fake.head_rev = 2;
    }
    let removed = pull_report(&client)?;
    assert_eq!(removed["erased"], 1, "{removed}");
    assert_eq!(removed["cursor"], 2, "{removed}");
    let erased_memory_ids = string_list(&removed["deletion"]["erased"]);
    let kept_memory_ids = string_list(&removed["deletion"]["kept"]);
    let need_confirmation = string_list(&removed["deletion"]["needs_confirmation"]);
    assert!(
        erased_memory_ids.iter().any(|id| id == "sys-alpha"),
        "删除报告必须列出系统派生销毁的往事: {removed}"
    );
    assert!(
        kept_memory_ids.iter().any(|id| id == "owner-note"),
        "删除报告必须列出保留的独立记忆: {removed}"
    );
    assert!(
        kept_memory_ids.iter().any(|id| id == "sys-other"),
        "删除报告必须列出保留的其他来源记忆: {removed}"
    );
    assert!(
        need_confirmation.iter().any(|id| id == "user-alpha"),
        "删除报告必须列出手写依赖的待确认记忆: {removed}"
    );
    assert!(
        projection_sessions(&connection(&home)?).is_empty(),
        "删除后投影应清空"
    );

    let graph = graph_json(&home)?;
    assert!(
        !graph_text(&home)?.contains(long_section),
        "删除后不得残留来源正文"
    );
    let annotation = node_with_text(&graph, OWNER_NOTE_TEXT).ok_or("独立批注应保留")?;
    assert!(node_is_valid(annotation), "来源删除不得动独立批注");
    assert!(has_tombstone(&graph, SESSION), "删除必须留无正文墓碑");

    let memories = memory_texts(&client)?;
    assert!(
        !memories.iter().any(|text| text == SYS_ALPHA_TEXT),
        "系统派生且只依赖该来源的记忆必须销毁: {memories:?}"
    );
    assert!(
        memories.iter().any(|text| text == USER_ALPHA_TEXT),
        "本人写下、显式引用该来源的记忆进入待确认，不能自动销毁"
    );
    assert!(
        memories.iter().any(|text| text == OWNER_NOTE_TEXT),
        "不依赖该来源的记忆保留"
    );
    assert!(
        memories.iter().any(|text| text == SYS_OTHER_TEXT),
        "依赖别的来源的记忆保留"
    );
    assert_report_matches_final_state(&removed, &client)?;

    // 410 重建只回放旧的 sealed 行，删除行已被清理：墓碑必须挡住复活。
    {
        let mut fake = lock(&state)?;
        fake.changes = vec![(1, sealed(1, &sha))];
        fake.head_rev = 1;
    }
    let rebuilt = pull_report(&client)?;
    assert_eq!(rebuilt["rebuilt"], true, "{rebuilt}");
    assert_eq!(rebuilt["cursor"], 1, "{rebuilt}");
    assert!(
        !graph_text(&home)?.contains(long_section),
        "after=0 重建不得复活已删除正文"
    );
    assert!(
        has_tombstone(&graph_json(&home)?, SESSION),
        "重建后墓碑仍在"
    );
    assert_eq!(
        lock(&state)?
            .snapshot_requests
            .iter()
            .filter(|s| **s == sha)
            .count(),
        1,
        "墓碑来源不应在重建中再次下载快照"
    );

    drop(daemon);
    let _ = fs::remove_dir_all(&root);
    Ok(())
}

#[test]
fn tombstones_and_cursor_survive_a_restart() -> TestResult {
    let root = common::temp_root("sayit_e2e")?;
    let home = root.join("h");
    seed_home(&home)?;
    let state = Arc::new(Mutex::new(FakeSayIt::default()));
    let base = serve(Arc::clone(&state))?;

    let sha = register(&state, fixture_bytes())?;
    {
        let mut fake = lock(&state)?;
        fake.changes = vec![(1, sealed(1, &sha))];
        fake.head_rev = 1;
    }
    let (daemon, client) = start(&home, &base)?;
    let first = pull_report(&client)?;
    assert_eq!(first["cursor"], 1, "{first}");
    {
        let mut fake = lock(&state)?;
        fake.changes.push((2, deleted(2)));
        fake.head_rev = 2;
    }
    let report = pull_report(&client)?;
    assert_eq!(report["erased"], 1, "{report}");
    assert_eq!(report["cursor"], 2, "{report}");
    drop(daemon);

    let requests_before = base.remote.lock().map_err(|_| "lock")?.management_requests;
    let (daemon, client) = product::start(&home, &base)?;
    assert_eq!(connection(&home)?["cursor"], 2, "游标必须跨重启保留");
    let graph = graph_json(&home)?;
    assert!(has_tombstone(&graph, SESSION), "墓碑必须跨重启保留");
    assert!(
        !graph_text(&home)?.contains("操作系统大作业的选题"),
        "删除后正文不得因重启回来"
    );
    let again = pull_report(&client)?;
    assert_eq!(again["cursor"], 2, "{again}");
    assert_eq!(again["erased"], 0, "{again}");
    assert_eq!(
        base.remote.lock().map_err(|_| "lock")?.management_requests,
        requests_before,
        "重启只从权威 vault 读凭据"
    );

    drop(daemon);
    let _ = fs::remove_dir_all(&root);
    Ok(())
}

#[test]
fn scope_change_requires_fresh_connection_and_only_complete_rebuild_deletes_provenance()
-> TestResult {
    let root = common::temp_root("sayit_scope")?;
    let home = root.join("h");
    seed_home(&home)?;
    let state = Arc::new(Mutex::new(FakeSayIt::default()));
    let server = serve(state.clone())?;
    let old_sha = register(&state, fixture_bytes())?;
    let other_session = "scope_multi";
    let other_bytes = String::from_utf8(fixture_bytes().to_vec())?
        .replace(SESSION, other_session)
        .replace("操作系统大作业的选题", "另一条多项目记录")
        .into_bytes();
    let other_sha = register(&state, &other_bytes)?;
    let mut other = sealed(2, &other_sha);
    other["session_id"] = json!(other_session);
    {
        let mut s = lock(&state)?;
        s.changes = vec![(1, sealed(1, &old_sha)), (2, other)];
        s.head_rev = 2;
        s.projects.insert(SESSION.into(), vec!["project-c".into()]);
        s.projects.insert(
            other_session.into(),
            vec!["project-a".into(), "project-b".into()],
        );
    }
    let (daemon, client) = start(&home, &server)?;
    assert_eq!(pull_report(&client)?["added"], 2);
    let original = connection(&home)?;
    let old_id = original["connection_id"].clone();
    let count = lock(&state)?.snapshot_requests.len();
    let changed = product::call(
        &client,
        json!({"action":"begin","kind":"reauthorize","resource_scope":{"project_ids":["project-a"]}}),
    );
    assert_eq!(changed["kind"], "error");
    let op = product::begin(&client, "reauthorize", None);
    assert_eq!(product::authorize(&client, op)["data"]["generation"], 2);
    let same = pull_report(&client)?;
    assert_eq!(same["rebuilt"], false);
    assert_eq!(same["added"], 0);
    assert_eq!(connection(&home)?, original);
    assert_eq!(lock(&state)?.snapshot_requests.len(), count);
    let op = product::begin(&client, "disconnect", None);
    let requests = server.remote.lock().map_err(|_| "lock")?.requests.len();
    assert!(!pull_error(&client)?.is_empty());
    assert_eq!(product::authorize(&client, op)["data"]["state"], "revoked");
    assert!(!pull_error(&client)?.is_empty());
    assert_eq!(
        server.remote.lock().map_err(|_| "lock")?.requests.len(),
        requests
    );
    assert_eq!(connection(&home)?, original);
    let op = product::begin(
        &client,
        "connect",
        Some(json!({"project_ids":["project-a"]})),
    );
    let fresh = product::authorize(&client, op);
    assert_ne!(fresh["data"]["connection_id"], old_id);
    assert_eq!(
        connection(&home)?,
        original,
        "fresh connect does not clear progress"
    );
    lock(&state)?.partial = true;
    assert!(!pull_error(&client)?.is_empty());
    assert_eq!(connection(&home)?, original);
    assert!(!has_tombstone(&graph_json(&home)?, SESSION));
    lock(&state)?.partial = false;
    lock(&state)?.unavailable_sha = Some(other_sha.clone());
    assert!(!pull_error(&client)?.is_empty());
    assert_eq!(connection(&home)?, original);
    assert!(!has_tombstone(&graph_json(&home)?, SESSION));
    lock(&state)?.unavailable_sha = None;
    server.remote.lock().map_err(|_| "lock")?.reject = Some(("/v1/snapshots/".into(), 403));
    assert!(!pull_error(&client)?.is_empty());
    assert_eq!(connection(&home)?, original);
    assert!(!has_tombstone(&graph_json(&home)?, SESSION));
    server.remote.lock().map_err(|_| "lock")?.reject = None;
    let op = product::begin(&client, "reauthorize", None);
    assert_eq!(product::authorize(&client, op)["data"]["state"], "active");
    let report = pull_report(&client)?;
    assert_eq!(report["rebuilt"], true);
    assert_eq!(report["erased"], 1);
    assert_eq!(
        projection_sessions(&connection(&home)?),
        vec![other_session]
    );
    assert!(has_tombstone(&graph_json(&home)?, SESSION));
    assert!(string_list(&report["deletion"]["erased"]).contains(&"sys-alpha".into()));
    assert!(string_list(&report["deletion"]["needs_confirmation"]).contains(&"user-alpha".into()));
    assert!(string_list(&report["deletion"]["kept"]).contains(&"owner-note".into()));
    assert!(memory_texts(&client)?.contains(&OWNER_NOTE_TEXT.into()));
    assert!(memory_texts(&client)?.contains(&SYS_OTHER_TEXT.into()));
    let graph = graph_json(&home)?;
    let records: Vec<&Value> = graph["nodes"]
        .as_array()
        .ok_or("nodes")?
        .iter()
        .filter(|n| n["data"]["role"] == "record" && node_is_valid(n))
        .collect();
    assert_eq!(records.len(), 1);
    assert!(
        records[0]["parents"].as_array().ok_or("parents")?.len() >= 2,
        "one scope hit retains whole multi-parent record"
    );
    assert_report_matches_final_state(&report, &client)?;
    drop(daemon);
    fs::remove_dir_all(root)?;
    Ok(())
}

fn fresh_scope(client: &IpcClient, scope: Value) {
    let op = product::begin(client, "disconnect", None);
    assert_eq!(product::authorize(client, op)["data"]["state"], "revoked");
    let op = product::begin(client, "connect", Some(scope));
    assert_eq!(product::authorize(client, op)["data"]["state"], "active");
}

fn cli_pull(home: &Path) -> Result<String, Box<dyn Error>> {
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_glit"))
        .args(["sayit", "pull", "--home"])
        .arg(home)
        .output()?;
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(String::from_utf8(output.stdout)?)
}

fn cli_pull_failure(home: &Path) -> TestResult {
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_glit"))
        .args(["sayit", "pull", "--home"])
        .arg(home)
        .output()?;
    assert!(!output.status.success());
    assert!(
        output.stdout.is_empty(),
        "a failed rebuild cannot print success"
    );
    assert!(!output.stderr.is_empty());
    Ok(())
}

fn tombstone(home: &Path, session: &str) -> Result<Value, Box<dyn Error>> {
    let graph = graph_json(home)?;
    Ok(graph["nodes"]
        .as_array()
        .ok_or("nodes")?
        .iter()
        .filter_map(|node| node["meta"]["glit_sayit_tombstones"].as_array())
        .flatten()
        .find(|marker| marker["key"]["session_id"] == session)
        .ok_or("missing source marker")?
        .clone())
}

#[test]
fn scope_excluded_unchanged_source_returns_after_fresh_all_and_restart() -> TestResult {
    let root = common::temp_root("sayit_scope_return")?;
    let home = root.join("h");
    seed_home(&home)?;
    let state = Arc::new(Mutex::new(FakeSayIt::default()));
    let server = serve(state.clone())?;
    let sha = register(&state, fixture_bytes())?;
    {
        let mut s = lock(&state)?;
        s.changes = vec![(1, sealed(1, &sha))];
        s.head_rev = 2;
        s.projects.insert(SESSION.into(), vec!["project-c".into()]);
    }
    let (daemon, client) = start(&home, &server)?;
    assert!(cli_pull(&home)?.contains("added=1"));
    fresh_scope(&client, json!({"project_ids":["project-a"]}));
    assert!(cli_pull(&home)?.contains("erased=1"));
    assert!(!graph_text(&home)?.contains("操作系统大作业的选题"));
    assert!(memory_texts(&client)?.contains(&OWNER_NOTE_TEXT.into()));
    assert!(memory_texts(&client)?.contains(&USER_ALPHA_TEXT.into()));
    drop(daemon);
    let (daemon, client) = product::start(&home, &server)?;
    fresh_scope(&client, json!({"project_ids":null}));
    drop(daemon);
    let (daemon, client) = product::start(&home, &server)?;
    let excluded_graph = graph_json(&home)?;
    let progress = connection(&home)?;
    for failure in ["partial", "404", "403"] {
        match failure {
            "partial" => lock(&state)?.partial = true,
            "404" => lock(&state)?.unavailable_sha = Some(sha.clone()),
            _ => {
                server.remote.lock().map_err(|_| "lock")?.reject =
                    Some(("/v1/snapshots/".into(), 403))
            }
        }
        cli_pull_failure(&home)?;
        assert_eq!(graph_json(&home)?, excluded_graph);
        assert_eq!(connection(&home)?, progress);
        assert_eq!(server.remote.lock().map_err(|_| "lock")?.cursor, 0);
        lock(&state)?.partial = false;
        lock(&state)?.unavailable_sha = None;
        server.remote.lock().map_err(|_| "lock")?.reject = None;
    }
    let op = product::begin(&client, "reauthorize", None);
    assert_eq!(product::authorize(&client, op)["data"]["state"], "active");
    let before = lock(&state)?.snapshot_requests.len();
    let stdout = cli_pull(&home)?;
    // A successful CLI/ack cannot stand in for actual source restoration.
    assert!(
        graph_text(&home)?.contains("操作系统大作业的选题"),
        "false success: {stdout}"
    );
    assert!(stdout.contains("added=1"));
    assert_eq!(lock(&state)?.snapshot_requests.len(), before + 1);
    assert_eq!(projection_sessions(&connection(&home)?), vec![SESSION]);
    assert_eq!(connection(&home)?["cursor"], 2);
    assert_eq!(server.remote.lock().map_err(|_| "lock")?.cursor, 2);
    assert!(!has_tombstone(&graph_json(&home)?, SESSION));
    drop(daemon);
    fs::remove_dir_all(root)?;
    Ok(())
}

#[test]
fn scope_cycles_restore_only_excluded_sources_and_keep_real_deletions_across_restart() -> TestResult
{
    for delete_while_excluded in [false, true] {
        let root = common::temp_root("sayit_mixed_scope")?;
        let home = root.join("h");
        seed_home(&home)?;
        let state = Arc::new(Mutex::new(FakeSayIt::default()));
        let server = serve(state.clone())?;
        let sha = register(&state, fixture_bytes())?;
        let deleted_session = "real_deleted";
        let bytes = String::from_utf8(fixture_bytes().to_vec())?
            .replace(SESSION, deleted_session)
            .replace("操作系统大作业的选题", "真实删除记录")
            .into_bytes();
        let deleted_sha = register(&state, &bytes)?;
        let mut other = sealed(2, &deleted_sha);
        other["session_id"] = json!(deleted_session);
        {
            let mut s = lock(&state)?;
            s.changes = vec![(1, sealed(1, &sha)), (2, other.clone())];
            s.head_rev = 2;
            s.projects.insert(SESSION.into(), vec!["project-c".into()]);
            s.projects
                .insert(deleted_session.into(), vec!["project-d".into()]);
        }
        let (daemon, client) = start(&home, &server)?;
        assert!(cli_pull(&home)?.contains("added=2"));
        if !delete_while_excluded {
            let mut s = lock(&state)?;
            s.changes.push((3, deleted_for(deleted_session, 3)));
            s.head_rev = 3;
            drop(s);
            fs::write(home.join("sayit/connection.json.fail"), b"injected")?;
            cli_pull_failure(&home)?;
            assert!(projection_sessions(&connection(&home)?).contains(&deleted_session.into()));
            assert_eq!(tombstone(&home, deleted_session)?["kind"], "source_deleted");
        }
        fresh_scope(&client, json!({"project_ids":["project-a"]}));
        cli_pull(&home)?;
        assert_eq!(tombstone(&home, SESSION)?["kind"], "scope_excluded");
        if delete_while_excluded {
            assert_eq!(tombstone(&home, deleted_session)?["kind"], "scope_excluded");
            let mut s = lock(&state)?;
            s.changes.push((3, deleted_for(deleted_session, 3)));
            s.head_rev = 3;
        }
        drop(daemon);
        let (daemon, client) = product::start(&home, &server)?;
        fresh_scope(&client, json!({"project_ids":null}));
        assert!(cli_pull(&home)?.contains("added=1"));
        assert!(graph_text(&home)?.contains("操作系统大作业的选题"));
        assert!(!graph_text(&home)?.contains("真实删除记录"));
        assert_eq!(tombstone(&home, deleted_session)?["kind"], "source_deleted");
        assert_eq!(tombstone(&home, deleted_session)?["deleted_rev"], 3);
        // Compacted/pruned history can replay an old sealed row. Scope cycles must
        // not downgrade the already observed real deletion into an exclusion.
        lock(&state)?.changes = vec![(1, sealed(1, &sha)), (2, other)];
        lock(&state)?.head_rev = 4;
        fresh_scope(&client, json!({"project_ids":["project-a"]}));
        cli_pull(&home)?;
        let deletion = tombstone(&home, deleted_session)?;
        drop(daemon);
        let (daemon, client) = product::start(&home, &server)?;
        fresh_scope(&client, json!({"project_ids":null}));
        cli_pull(&home)?;
        assert_eq!(tombstone(&home, deleted_session)?, deletion);
        assert_eq!(projection_sessions(&connection(&home)?), vec![SESSION]);
        assert!(graph_text(&home)?.contains("操作系统大作业的选题"));
        assert!(!graph_text(&home)?.contains("真实删除记录"));
        assert_eq!(
            lock(&state)?
                .snapshot_requests
                .iter()
                .filter(|sha| **sha == deleted_sha)
                .count(),
            1
        );
        assert!(memory_texts(&client)?.contains(&OWNER_NOTE_TEXT.into()));
        assert!(memory_texts(&client)?.contains(&USER_ALPHA_TEXT.into()));
        assert!(memory_texts(&client)?.contains(&SYS_OTHER_TEXT.into()));
        drop(daemon);
        fs::remove_dir_all(root)?;
    }
    Ok(())
}

#[test]
fn scope_exclusion_restores_after_existing_or_absent_progress_write_failure() -> TestResult {
    for existing_progress in [true, false] {
        let root = common::temp_root("sayit_scope_write")?;
        let home = root.join("h");
        seed_home(&home)?;
        let state = Arc::new(Mutex::new(FakeSayIt::default()));
        let server = serve(state.clone())?;
        let sha = register(&state, fixture_bytes())?;
        {
            let mut s = lock(&state)?;
            s.changes = vec![(1, sealed(1, &sha))];
            s.head_rev = 2;
            s.projects.insert(SESSION.into(), vec!["project-c".into()]);
        }
        let (daemon, client) = start(&home, &server)?;
        fs::create_dir_all(home.join("sayit"))?;
        if existing_progress {
            cli_pull(&home)?;
        } else {
            fs::write(home.join("sayit/connection.json.fail"), b"injected")?;
            cli_pull_failure(&home)?;
            assert!(!home.join("sayit/connection.json").exists());
            assert!(graph_text(&home)?.contains("操作系统大作业的选题"));
        }
        fresh_scope(&client, json!({"project_ids":["project-a"]}));
        fs::write(home.join("sayit/connection.json.fail"), b"injected")?;
        cli_pull_failure(&home)?;
        assert_eq!(
            home.join("sayit/connection.json").exists(),
            existing_progress
        );
        assert!(!graph_text(&home)?.contains("操作系统大作业的选题"));
        assert_eq!(tombstone(&home, SESSION)?["kind"], "scope_excluded");
        assert_eq!(server.remote.lock().map_err(|_| "lock")?.cursor, 0);
        drop(daemon);
        let (daemon, client) = product::start(&home, &server)?;
        fresh_scope(&client, json!({"project_ids":null}));
        assert!(cli_pull(&home)?.contains("added=1"));
        assert!(graph_text(&home)?.contains("操作系统大作业的选题"));
        assert_eq!(projection_sessions(&connection(&home)?), vec![SESSION]);
        assert!(!has_tombstone(&graph_json(&home)?, SESSION));
        assert_eq!(lock(&state)?.snapshot_requests.len(), 2);
        assert_eq!(server.remote.lock().map_err(|_| "lock")?.cursor, 2);
        drop(daemon);
        fs::remove_dir_all(root)?;
    }
    Ok(())
}
