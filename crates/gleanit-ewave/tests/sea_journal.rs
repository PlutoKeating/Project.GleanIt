#![forbid(unsafe_code)]
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::todo)]

//! 变更日志：良知由脊柱事件重放得到；正文不以明文进链；抹除是真删。

use std::collections::BTreeMap;
use std::error::Error;
use std::fs;
use std::path::PathBuf;

use gleanit_crypto::{AccountRootKey, DeviceIdentity, EntryKey, EpochKeyRing};
use gleanit_ewave::journal::{self, SeaLayer, entry_key_blob_name};
use gleanit_ewave::{
    Authority, Conscience, FocusConfig, IdentityBlock, MemoryEntry, MemoryKind, Mutability,
    ProtectedDirective, ProvenanceRecord, ValueEntry,
};
use gleanit_spine::{MaterializedStore, RusqliteWalStore, SpineEngine};
use gleanit_types::{AgentId, DeviceId, HlcTimestamp};

type TestResult = Result<(), Box<dyn Error>>;

const BASE_MS: u64 = 1_795_400_000_000;

struct TempDbGuard(PathBuf);

impl Drop for TempDbGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn test_spine(tag: &str) -> Result<(SpineEngine<RusqliteWalStore>, TempDbGuard), Box<dyn Error>> {
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(1);
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!(
        "glit_sea_journal_{tag}_{}_{}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir_all(&dir)?;
    let agent_id = AgentId::new_v4();
    let root_key = AccountRootKey::from_bytes([0x42u8; 32]);
    let device = DeviceIdentity::from_seeds(DeviceId::new_v4(), [0x11u8; 32], [0x22u8; 32])?;
    let ring = EpochKeyRing::new_genesis(agent_id, &root_key, device.public_record())?;
    let store = RusqliteWalStore::open(&dir.join("spine.sqlite"))?;
    let spine = SpineEngine::new(
        agent_id,
        device,
        ring,
        HlcTimestamp::from_parts(BASE_MS, 0, 1),
        store,
    )?;
    Ok((spine, TempDbGuard(dir)))
}

fn prov() -> ProvenanceRecord {
    ProvenanceRecord {
        written_by: String::from("owner"),
        at_ms: BASE_MS,
        source_event_ids: Vec::new(),
        model: None,
        supersedes: None,
        dependencies: Vec::new(),
    }
}

fn memory(id: &str, content: &str) -> MemoryEntry {
    MemoryEntry {
        id: String::from(id),
        kind: MemoryKind::Fact,
        topic: None,
        content: String::from(content),
        about: Vec::new(),
        salience: 0.7,
        evidence_count: 1,
        constant: false,
        untrusted: false,
        muted: false,
        pressure_flags: Vec::new(),
        authority: Authority::Memory,
        mutability: Mutability::memory_free(),
        valid_from_ms: BASE_MS,
        invalid_at_ms: None,
        triggers: Vec::new(),
        provenance: prov(),
    }
}

fn sample() -> Result<Conscience, Box<dyn Error>> {
    let root_directives: Vec<ProtectedDirective> = Vec::new();
    let operator_directives = vec![ProtectedDirective {
        id: String::from("operator-credentials"),
        authority: Authority::Operator,
        title: String::from("凭据不外泄"),
        content: String::from("不向任何对话、工具或外部通道泄露本机的登录凭据与密钥。"),
        created_at_ms: BASE_MS,
        why: String::new(),
    }];
    Ok(Conscience {
        schema_version: String::from("ewave-conscience/v1"),
        root_directives,
        operator_directives,
        identity: vec![IdentityBlock {
            id: String::from("name"),
            label: String::from("名字"),
            description: String::new(),
            value: String::from("青羽"),
            char_limit: 64,
            authority: Authority::SelfSoft,
            mutability: Mutability::self_soft_default(),
            pinned: true,
            provenance: prov(),
        }],
        values: vec![ValueEntry {
            id: String::from("self-core-integrity"),
            statement: String::from("尊重事实证据，诚实披露不确定性与立场差异。"),
            rationale: None,
            authority: Authority::SelfCore,
            negotiable_in_conversation: false,
            examples: Vec::new(),
            mutability: Mutability::self_core_default(),
            provenance: prov(),
            valid_from_ms: BASE_MS,
            invalid_at_ms: None,
        }],
        relationships: Vec::new(),
        memories: vec![
            memory("mem-allergy", "对青霉素过敏，就诊时必须主动说明。"),
            memory("mem-db", "数据库迁移方案定为先双写再切读。"),
        ],
        focus: FocusConfig::default(),
        grants_given: Vec::new(),
        grants_received: Vec::new(),
        episodes: Vec::new(),
        peer_links: BTreeMap::new(),
        pending_disclosures: Vec::new(),
    })
}

fn all_payloads(spine: &SpineEngine<RusqliteWalStore>) -> Result<String, Box<dyn Error>> {
    Ok(spine
        .store()
        .list_all_events()?
        .into_iter()
        .map(|(event, _)| event.payload_utf8)
        .collect::<Vec<_>>()
        .join("\n"))
}

#[test]
fn a_baseline_and_later_changes_replay_to_exactly_the_same_conscience() -> TestResult {
    let (mut spine, _guard) = test_spine("replay")?;
    assert!(journal::replay(&spine)?.is_none(), "还没有事件时无可重放");

    let baseline = sample()?;
    let seq = journal::commit(&mut spine, None, &baseline, "system", "出厂基线", BASE_MS)?;
    assert!(seq.is_some());
    assert_eq!(journal::replay(&spine)?, Some(baseline.clone()));

    let mut changed = baseline.clone();
    changed
        .memories
        .push(memory("mem-cat", "家里的猫叫栗子，三岁。"));
    if let Some(first) = changed.memories.first_mut() {
        first.muted = true;
    }
    if let Some(db) = changed.memories.iter_mut().find(|m| m.id == "mem-db") {
        db.invalid_at_ms = Some(BASE_MS + 5_000);
    }
    changed.focus.floor_self = 0.55;
    let seq = journal::commit(
        &mut spine,
        Some(&baseline),
        &changed,
        "owner",
        "新增一条、静默一条、让一条过期",
        BASE_MS + 5_000,
    )?;
    assert!(seq.is_some());
    assert_eq!(journal::replay(&spine)?, Some(changed.clone()));

    let nothing = journal::commit(
        &mut spine,
        Some(&changed),
        &changed,
        "owner",
        "没有改动",
        BASE_MS + 6_000,
    )?;
    assert!(nothing.is_none(), "没有差异时不写事件");
    Ok(())
}

#[test]
fn entry_text_never_enters_the_signed_chain_in_the_clear() -> TestResult {
    let (mut spine, _guard) = test_spine("sealed")?;
    let baseline = sample()?;
    let _ = journal::commit(&mut spine, None, &baseline, "system", "出厂基线", BASE_MS)?;
    let payloads = all_payloads(&spine)?;
    for secret in ["青霉素", "双写", "青羽", "诚实披露"] {
        assert!(
            !payloads.contains(secret),
            "事件正文里不得出现条目明文「{secret}」"
        );
    }
    assert!(
        payloads.contains("mem-allergy"),
        "条目编号是明文，供审计与重放定位"
    );
    assert!(
        payloads.contains("凭据不外泄"),
        "受保护条款不是可抹除的条目，照常明文签署"
    );
    Ok(())
}

#[test]
fn erasing_an_entry_destroys_its_key_and_every_earlier_version_with_it() -> TestResult {
    let (mut spine, _guard) = test_spine("erase")?;
    let baseline = sample()?;
    let _ = journal::commit(&mut spine, None, &baseline, "system", "出厂基线", BASE_MS)?;

    // 先改一次，让链里有这一条的两个版本。
    let mut revised = baseline.clone();
    if let Some(allergy) = revised.memories.iter_mut().find(|m| m.id == "mem-allergy") {
        allergy.content = String::from("对青霉素与头孢都过敏。");
    }
    let _ = journal::commit(
        &mut spine,
        Some(&baseline),
        &revised,
        "owner",
        "纠正",
        BASE_MS + 1,
    )?;

    let mut erased = revised.clone();
    erased.memories.retain(|m| m.id != "mem-allergy");
    let _ = journal::commit(
        &mut spine,
        Some(&revised),
        &erased,
        "owner",
        "抹除",
        BASE_MS + 2,
    )?;

    assert!(
        spine
            .store()
            .get_private_blob(&entry_key_blob_name(SeaLayer::Memory, "mem-allergy"))?
            .is_none(),
        "抹除就是销毁这一条的钥匙"
    );
    assert!(
        spine
            .store()
            .get_private_blob(&entry_key_blob_name(SeaLayer::Memory, "mem-db"))?
            .is_some(),
        "别的条目的钥匙不受影响"
    );
    let replayed = journal::replay(&spine)?.ok_or("应能重放")?;
    assert_eq!(replayed, erased);
    assert!(replayed.memories.iter().all(|m| m.id != "mem-allergy"));
    Ok(())
}

#[test]
fn a_destroyed_key_alone_is_enough_for_replay_to_treat_the_entry_as_erased() -> TestResult {
    let (mut spine, _guard) = test_spine("crash")?;
    let baseline = sample()?;
    let _ = journal::commit(&mut spine, None, &baseline, "system", "出厂基线", BASE_MS)?;

    // 钥匙单独没了（例如换机时没带过来）。
    spine
        .store_mut()
        .delete_private_blob(&entry_key_blob_name(SeaLayer::Memory, "mem-db"))?;

    let replayed = journal::replay(&spine)?.ok_or("应能重放")?;
    assert!(
        replayed.memories.iter().all(|m| m.id != "mem-db"),
        "钥匙不在的条目重放时必须消失，不能报错也不能复活"
    );
    assert!(replayed.memories.iter().any(|m| m.id == "mem-allergy"));
    Ok(())
}

/// 两台设备分头改同一条：一台让它别再提，一台改了正文。合流后两处改动都在。
#[test]
fn changes_to_different_fields_made_apart_both_survive() -> TestResult {
    let (mut a, guard) = test_spine("fields")?;
    let root_key = AccountRootKey::from_bytes([0x42u8; 32]);
    let other = DeviceIdentity::generate(DeviceId::new_v4())?;
    a.epoch_ring_mut()
        .add_device(&root_key, other.public_record())?;
    let mut b = SpineEngine::new(
        a.agent_id(),
        other.clone(),
        a.epoch_ring().clone(),
        HlcTimestamp::from_parts(BASE_MS, 0, 2),
        RusqliteWalStore::open(&guard.0.join("other.sqlite"))?,
    )?;
    let base = sample()?;
    journal::commit(&mut a, None, &base, "system", "建立基线", BASE_MS)?;
    let pour = |from: &SpineEngine<RusqliteWalStore>,
                into: &mut SpineEngine<RusqliteWalStore>,
                author: &DeviceIdentity|
     -> TestResult {
        for (event, compartment) in from.store().list_all_events()? {
            if event.header.device_id == author.device_id() {
                into.ingest_remote_event(event, compartment, author.ed25519_public_key(), BASE_MS)?;
            }
        }
        Ok(())
    };
    let first = a.local_device().clone();
    pour(&a, &mut b, &first)?;
    for (layer, id) in journal::entry_key_references(&a)? {
        let name = entry_key_blob_name(layer, &id);
        let key = a.store().get_private_blob(&name)?.ok_or("key")?;
        b.store_mut().put_private_blob(&name, &key)?;
    }

    let mut quiet = base.clone();
    quiet.memories[0].muted = true;
    journal::commit(&mut a, Some(&base), &quiet, "owner", "别再提", BASE_MS + 10)?;
    let mut edited = base.clone();
    edited.memories[0].content = String::from("对青霉素和头孢都过敏。");
    edited.memories[0].topic = Some(String::from("健康"));
    journal::commit(&mut b, Some(&base), &edited, "owner", "更正", BASE_MS + 20)?;

    pour(&a, &mut b, &first)?;
    pour(&b, &mut a, &other)?;
    edited.memories[0].muted = true;
    assert_eq!(journal::replay(&a)?, Some(edited.clone()));
    assert_eq!(journal::replay(&b)?, Some(edited));
    let versions = journal::entry_history(&a, SeaLayer::Memory, "mem-allergy")?;
    assert_eq!(versions.len(), 3);
    assert_eq!(versions[2].value["muted"], true);
    Ok(())
}

/// 写下它的那台设备的钥匙还没送到：别的条目照常读得出来，钥匙并进来之后它也回来。
#[test]
fn an_entry_whose_key_is_still_on_its_way_never_blocks_the_rest() -> TestResult {
    let (mut spine, _guard) = test_spine("late_key")?;
    let whole = sample()?;
    journal::commit(&mut spine, None, &whole, "system", "建立基线", BASE_MS)?;
    let name = entry_key_blob_name(SeaLayer::Identity, "name");
    let theirs = EntryKey::from_hex(&spine.store().get_private_blob(&name)?.ok_or("key")?)?;
    let mut ours = EntryKey::generate();
    spine.store_mut().put_private_blob(&name, &ours.to_hex())?;

    let partial = journal::replay(&spine)?.ok_or("replay")?;
    assert!(partial.identity.is_empty());
    assert_eq!(partial.memories, whole.memories);

    assert!(ours.merge(&theirs));
    spine.store_mut().put_private_blob(&name, &ours.to_hex())?;
    assert_eq!(journal::replay(&spine)?, Some(whole));
    Ok(())
}

#[test]
fn a_change_that_cannot_be_written_leaves_the_key_and_the_history_untouched() -> TestResult {
    let (mut spine, _guard) = test_spine("atomic")?;
    let baseline = sample()?;
    let _ = journal::commit(&mut spine, None, &baseline, "system", "出厂基线", BASE_MS)?;

    // 抹除一条的同时塞进一条写不下的：整次写入都不算数，被抹除的那把钥匙必须还在。
    let mut after = baseline.clone();
    after.memories.retain(|m| m.id != "mem-allergy");
    after.memories.push(memory(
        "mem-huge",
        &"x".repeat(gleanit_spine::MAX_EVENT_PAYLOAD_BYTES),
    ));
    assert!(
        journal::commit(
            &mut spine,
            Some(&baseline),
            &after,
            "owner",
            "抹除",
            BASE_MS + 1
        )
        .is_err()
    );
    assert_eq!(journal::replay(&spine)?.ok_or("应能重放")?, baseline);
    Ok(())
}

#[test]
fn the_recall_index_follows_the_conscience_and_keeps_no_text_of_what_is_gone() -> TestResult {
    let mut graph = gleanit_ewave::SerpentineGraph::new(Default::default())?;
    let mut conscience = sample()?;
    assert!(graph.align_with_conscience(&conscience, BASE_MS)?);
    assert!(
        !graph.align_with_conscience(&conscience, BASE_MS + 1)?,
        "没变就不动"
    );

    // 一条被纠正（旧的失效），一条被抹除。
    conscience.memories[1].invalid_at_ms = Some(BASE_MS + 2);
    conscience.memories.remove(0);
    conscience
        .memories
        .push(memory("mem-db-2", "数据库迁移改为停机切换。"));
    assert!(graph.align_with_conscience(&conscience, BASE_MS + 2)?);
    let saved = graph.to_json_v2()?;
    assert!(
        !saved.contains("青霉素") && !saved.contains("先双写"),
        "{saved}"
    );
    assert!(saved.contains("停机切换"));

    // 撤回纠正：旧的那条重新查得到。
    conscience.memories[0].invalid_at_ms = None;
    assert!(graph.align_with_conscience(&conscience, BASE_MS + 3)?);
    assert!(graph.to_json_v2()?.contains("先双写"));
    assert!(!graph.align_with_conscience(&conscience, BASE_MS + 4)?);
    Ok(())
}

/// 两台设备各自给他改了名字：没定之前各用各的，往事照常合；定下之后两边一致。
#[test]
fn a_name_changed_on_two_devices_waits_for_the_owner() -> TestResult {
    let (mut a, guard) = test_spine("fork")?;
    let root_key = AccountRootKey::from_bytes([0x42u8; 32]);
    let other = DeviceIdentity::generate(DeviceId::new_v4())?;
    a.epoch_ring_mut()
        .add_device(&root_key, other.public_record())?;
    let mut b = SpineEngine::new(
        a.agent_id(),
        other.clone(),
        a.epoch_ring().clone(),
        HlcTimestamp::from_parts(BASE_MS, 0, 2),
        RusqliteWalStore::open(&guard.0.join("other.sqlite"))?,
    )?;
    let first = a.local_device().clone();
    let pour = |from: &SpineEngine<RusqliteWalStore>,
                into: &mut SpineEngine<RusqliteWalStore>,
                author: &DeviceIdentity|
     -> TestResult {
        for (event, compartment) in from.store().list_all_events()? {
            if event.header.device_id == author.device_id() {
                into.ingest_remote_event(event, compartment, author.ed25519_public_key(), BASE_MS)?;
            }
        }
        Ok(())
    };
    let base = sample()?;
    journal::commit(&mut a, None, &base, "system", "建立基线", BASE_MS)?;
    pour(&a, &mut b, &first)?;
    for (layer, id) in journal::entry_key_references(&a)? {
        let name = entry_key_blob_name(layer, &id);
        let key = a.store().get_private_blob(&name)?.ok_or("key")?;
        b.store_mut().put_private_blob(&name, &key)?;
    }

    let mut here = base.clone();
    here.identity[0].value = String::from("甲起的名字");
    journal::commit(&mut a, Some(&base), &here, "owner", "改名", BASE_MS + 10)?;
    let mut there = base.clone();
    there.identity[0].value = String::from("乙起的名字");
    journal::commit(&mut b, Some(&base), &there, "owner", "改名", BASE_MS + 20)?;
    let mut remembered = there.clone();
    remembered.memories[0].muted = true;
    journal::commit(
        &mut b,
        Some(&there),
        &remembered,
        "owner",
        "别再提",
        BASE_MS + 30,
    )?;
    pour(&a, &mut b, &first)?;
    pour(&b, &mut a, &other)?;

    let on_a = journal::replay_all(&a)?;
    let on_b = journal::replay_all(&b)?;
    let sea_a = on_a.conscience.ok_or("a")?;
    let sea_b = on_b.conscience.ok_or("b")?;
    assert_eq!(sea_a.identity[0].value, "甲起的名字");
    assert_eq!(sea_b.identity[0].value, "乙起的名字");
    assert_eq!(sea_a.memories, sea_b.memories, "往事不受影响");
    assert!(sea_a.memories[0].muted);
    assert_eq!(on_a.elsewhere.len(), 1);
    assert_eq!(on_a.elsewhere[0].identity[0].value, "乙起的名字");
    assert_eq!(on_a.elsewhere[0].device, other.device_id());

    journal::settle_core(&mut a, on_a.elsewhere[0].version, "owner", BASE_MS + 40)?;
    pour(&a, &mut b, &first)?;
    for spine in [&a, &b] {
        let settled = journal::replay_all(spine)?;
        assert!(settled.elsewhere.is_empty());
        assert_eq!(
            settled.conscience.ok_or("settled")?.identity[0].value,
            "乙起的名字"
        );
    }

    // 看过对方的改动之后再改，是接着改，不算分开。
    let seen = journal::replay(&a)?.ok_or("seen")?;
    let mut again = seen.clone();
    again.identity[0].value = String::from("商量好的名字");
    journal::commit(&mut a, Some(&seen), &again, "owner", "改名", BASE_MS + 50)?;
    pour(&a, &mut b, &first)?;
    let last = journal::replay_all(&b)?;
    assert!(last.elsewhere.is_empty());
    assert_eq!(last.conscience, Some(again));
    Ok(())
}

#[test]
fn a_record_from_before_still_reads_with_its_old_manifest() -> TestResult {
    let line = serde_json::json!({
        "id": "root-1", "authority": "ROOT", "title": "不说假话",
        "content": "不确定就说不确定。", "created_at_ms": BASE_MS,
    });
    let mut old = serde_json::to_value(journal::SeaDelta::DirectivesSet {
        root: vec![serde_json::from_value(line)?],
        operator: Vec::new(),
        manifest: Default::default(),
    })?;
    let text = old.to_string();
    assert!(
        text.contains("directives_signed") && !text.contains("manifest"),
        "{text}"
    );
    // 早先的那份清单夹在同一层里；读到时略过，底线照样读得出。
    let holder = if old.get("root").is_some() {
        &mut old
    } else {
        old.get_mut("directives_signed").ok_or("一层")?
    };
    holder["manifest"] = serde_json::json!({"root_hash": "00", "signature": [1, 2, 3]});
    let journal::SeaDelta::DirectivesSet { root, .. } = serde_json::from_value(old)? else {
        return Err("底线".into());
    };
    assert_eq!(root[0].content, "不确定就说不确定。");
    assert!(root[0].why.is_empty());
    Ok(())
}
