#![forbid(unsafe_code)]
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::todo)]

//! SayIt 与他相通：读到的记录成为往事；用户同意的几条封好交回去，云端看不见。

mod common;
#[path = "common/product_loopback.rs"]
mod product;

use std::collections::BTreeMap;
use std::error::Error;
use std::sync::{Arc, Mutex, MutexGuard};

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use gleanit_crypto::product_envelope::{
    LibraryPin, NextLibrary, ReaderKey, link_commitment, open_envelope, product_public,
    product_public_text, seal_envelope, seal_next_library,
};
use gleanit_daemon::{IpcClient, IpcRequest};
use gleanit_ewave::{BranchOptions, GraphOptions, ObserveOptions, SerpentineGraph};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

type TestResult = Result<(), Box<dyn Error>>;

#[derive(Default)]
struct Fake {
    changes: Vec<Value>,
    snapshots: BTreeMap<String, Vec<u8>>,
    /// 这边送来的登记，逐次记下。
    asked: Vec<Value>,
    /// 用户在 SayIt 里点开请求之后给出的随机数。
    opened: Option<String>,
    /// 现在第几代、哪一把库公钥，以及换代时留给读者的作证。
    library: Option<(u64, String)>,
    next: Vec<NextLibrary>,
    /// 交回的几个接口还没开。
    closed: bool,
    /// 下一次交回答「刚换过钥匙」。
    moved_once: bool,
    items: Vec<Value>,
    refused: Vec<String>,
    puts: usize,
}

fn lock(state: &Arc<Mutex<Fake>>) -> Result<MutexGuard<'_, Fake>, Box<dyn Error>> {
    state.lock().map_err(|_| "假服务锁中毒".into())
}

impl Fake {
    fn head(&self) -> u64 {
        self.changes.len() as u64
    }

    fn answer(&mut self, path: &str, body: &[u8], metadata: &Value) -> product::Response {
        let sent = || serde_json::from_slice::<Value>(body).unwrap_or_default();
        if path == "/v1/me" {
            return product::response(200, product::me(metadata, self.head()));
        }
        if let Some(query) = path.strip_prefix("/v1/changes?after=") {
            let after: usize = query
                .split('&')
                .next()
                .and_then(|v| v.parse().ok())
                .unwrap_or(0);
            let page = self.changes.iter().skip(after).cloned().collect::<Vec<_>>();
            return product::response(
                200,
                json!({"changes": page, "next": self.head(), "head_rev": self.head()}),
            );
        }
        if let Some(sha) = path.strip_prefix("/v1/snapshots/") {
            return match self.snapshots.get(sha) {
                Some(bytes) => (String::from("200 OK"), bytes.clone()),
                None => product::response(404, json!({"error": "not_found"})),
            };
        }
        if self.closed && ["/v1/reader", "/v1/vault/key", "/v1/context"].contains(&path) {
            return product::response(403, json!({"error": "product_operation_forbidden"}));
        }
        if path == "/v1/reader" {
            self.asked.push(sent());
            let shown = self.library.clone().filter(|_| self.opened.is_some());
            let (generation, library) = shown.unzip();
            return product::response(
                200,
                json!({"b": self.opened, "gen": generation, "library": library}),
            );
        }
        if path == "/v1/vault/key" {
            let (generation, library) = self.library.clone().unzip();
            return product::response(
                200,
                json!({"product": "sayit", "gen": generation, "pub": library, "next": self.next}),
            );
        }
        if path == "/v1/context" && std::mem::take(&mut self.moved_once) {
            return product::response(412, json!({"error": "directory_moved"}));
        }
        if path == "/v1/context" {
            self.puts += 1;
            let items = sent()["items"].as_array().cloned().unwrap_or_default();
            let (refused, kept): (Vec<_>, Vec<_>) = items
                .into_iter()
                .partition(|item| self.refused.iter().any(|id| item["id"] == json!(id)));
            self.items = kept;
            return product::response(
                200,
                json!({"stored": self.items.len(), "refused": refused.iter().map(|i| i["id"].clone()).collect::<Vec<_>>()}),
            );
        }
        product::response(200, json!({}))
    }

    fn change(&mut self, op: &str, session: &str, snapshot: Option<Vec<u8>>) {
        let rev = self.head() + 1;
        let mut change = json!({"rev": rev, "op": op, "user_hash": "u1", "slice_id": "w1", "session_id": session});
        if let Some(bytes) = snapshot {
            let sha: String = Sha256::digest(&bytes)
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect();
            change["snapshot_sha256"] = json!(sha);
            change["compiled_at"] = json!(1_795_700_000_000_u64 + rev);
            self.snapshots.insert(sha, bytes);
        }
        self.changes.push(change);
    }
}

fn snapshot(
    session: &str,
    title: &str,
    summary: &str,
    own: &str,
) -> Result<Vec<u8>, Box<dyn Error>> {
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
        data: Some(json!({"role": "project", "sessionId": session})),
        ..BranchOptions::default()
    })?;
    let record = graph.add_branch(BranchOptions {
        id: Some(format!("r_{session}")),
        label: Some(String::from(title)),
        text: Some(String::from(summary)),
        data: Some(json!({"role": "record", "sessionId": session})),
        parent: Some(project.id),
        ..BranchOptions::default()
    })?;
    for (index, (text, mine)) in [(own, true), ("别人说的一句，不该记在他名下", false)]
        .into_iter()
        .enumerate()
    {
        graph.add(
            json!({"role": "fact", "sessionId": session, "mine": mine}),
            ObserveOptions {
                id: Some(format!("f_{session}_{index}")),
                text: Some(String::from(text)),
                parent: Some(record.id.clone()),
                ..ObserveOptions::default()
            },
        )?;
    }
    let mut snapshot = graph.to_snapshot_with_emb_meta();
    snapshot
        .meta
        .get_or_insert_with(BTreeMap::new)
        .insert(String::from("handoff_version"), json!("2.1"));
    Ok(serde_json::to_vec(&snapshot)?)
}

fn serve(state: &Arc<Mutex<Fake>>) -> Result<product::Server, Box<dyn Error>> {
    let state = Arc::clone(state);
    Ok(product::Server::new(
        move |_, path, body, metadata| match state.lock() {
            Ok(mut fake) => fake.answer(path, body, metadata),
            Err(_) => product::response(500, json!({})),
        },
    )?)
}

fn ask(client: &IpcClient, method: &str, params: Value) -> Result<Value, Box<dyn Error>> {
    let mut request = json!({"method": method});
    if !params.is_null() {
        request["params"] = params;
    }
    let request: IpcRequest = serde_json::from_value(request)?;
    let reply = serde_json::to_value(client.call(&request)?)?;
    if reply["kind"] == "error" {
        return Err(reply.to_string().into());
    }
    Ok(reply["data"].clone())
}

fn pull(client: &IpcClient) -> Result<Value, Box<dyn Error>> {
    ask(client, "say_it_pull", Value::Null)
}

fn memories(client: &IpcClient) -> Result<Vec<Value>, Box<dyn Error>> {
    Ok(ask(client, "sea_memories", json!({}))?["items"]
        .as_array()
        .cloned()
        .unwrap_or_default())
}

#[test]
fn a_record_becomes_one_memory_that_follows_its_source() -> TestResult {
    let root = common::temp_root("sayit-memory")?;
    let home = root.join("h");
    let state = Arc::new(Mutex::new(Fake::default()));
    let server = serve(&state)?;
    lock(&state)?.change(
        "sealed",
        "a",
        Some(snapshot(
            "a",
            "搬家",
            "下个月搬到江边",
            "我想要一个朝南的书房",
        )?),
    );
    let (daemon, client) = product::start(&home, &server)?;
    product::connect(&home, &daemon, &client, json!({"project_ids": null}));
    pull(&client)?;

    let kept = memories(&client)?;
    assert_eq!(kept.len(), 1, "{kept:?}");
    let id = kept[0]["id"].as_str().unwrap_or_default().to_owned();
    let detail = ask(&client, "sea_memory", json!({"id": id}))?.to_string();
    assert!(
        detail.contains("「搬家」下个月搬到江边。我想要一个朝南的书房"),
        "{detail}"
    );
    assert!(!detail.contains("别人说的一句"), "{detail}");
    assert!(detail.contains("SayIt"), "要问得到来历: {detail}");

    // 来源改了，同一条跟着改；说过「别再提」的继续不提。
    ask(&client, "sea_entry_mute", json!({"id": id, "muted": true}))?;
    lock(&state)?.change(
        "edited",
        "a",
        Some(snapshot(
            "a",
            "搬家",
            "改到明年春天再搬",
            "我想要一个朝南的书房",
        )?),
    );
    pull(&client)?;
    let detail = ask(&client, "sea_memory", json!({"id": id}))?;
    assert!(detail.to_string().contains("改到明年春天再搬"), "{detail}");
    assert!(detail.to_string().contains("\"muted\":true"), "{detail}");

    ask(&client, "sea_entry_mute", json!({"id": id, "muted": false}))?;

    // 他改过的不盖回去。
    ask(
        &client,
        "sea_entry_update",
        json!({"id": id, "text": "不搬了，把现在的家重新装修"}),
    )?;
    lock(&state)?.change(
        "edited",
        "a",
        Some(snapshot("a", "搬家", "又说要搬", "我想要一个朝南的书房")?),
    );
    pull(&client)?;
    let kept = memories(&client)?;
    assert_eq!(kept.len(), 1, "{kept:?}");
    assert!(kept[0].to_string().contains("不搬了"), "{kept:?}");

    // 在这里抹掉的，来源再改也不回来；来源删了，由它来的跟着走。
    for (session, word) in [("b", "学钢琴"), ("c", "学游泳")] {
        lock(&state)?.change(
            "sealed",
            session,
            Some(snapshot(session, word, "每周一次", "想学")?),
        );
    }
    pull(&client)?;
    let find = |word: &str| -> Result<Option<String>, Box<dyn Error>> {
        Ok(memories(&client)?
            .iter()
            .find(|m| m.to_string().contains(word))
            .and_then(|m| m["id"].as_str().map(str::to_owned)))
    };
    let piano = find("学钢琴")?.ok_or("没有记下钢琴")?;
    assert!(find("学游泳")?.is_some());
    ask(&client, "sea_entry_erase", json!({"id": piano}))?;
    {
        let mut fake = lock(&state)?;
        fake.change(
            "edited",
            "b",
            Some(snapshot("b", "学钢琴", "每周两次", "想学")?),
        );
        fake.change("deleted", "c", None);
    }
    pull(&client)?;
    assert_eq!(find("学钢琴")?, None);
    assert_eq!(find("学游泳")?, None);
    drop(daemon);

    // 接上得更早、只合进过图的，补成往事。
    std::fs::remove_file(home.join("sayit/memories.json"))?;
    let (daemon, client) = product::start(&home, &server)?;
    assert_eq!(pull(&client)?["rebuilt"], true);
    assert!(home.join("sayit/memories.json").exists());
    drop(daemon);
    let _ = std::fs::remove_dir_all(&root);
    Ok(())
}

#[test]
fn what_he_knows_goes_back_sealed_only_after_the_owner_agrees() -> TestResult {
    let root = common::temp_root("sayit-giving")?;
    let home = root.join("h");
    let state = Arc::new(Mutex::new(Fake::default()));
    let server = serve(&state)?;
    let (daemon, client) = product::start(&home, &server)?;
    for (about, text) in [
        ("user", "用户说的「薛哥」指的是陈雪"),
        ("user", "用户喜欢手冲咖啡"),
        ("user", "用户家里的 wifi 密码是 Riverside-88x"),
        ("user", "用户怕冷，冬天常咳嗽"),
        ("us", "约好每周五复盘"),
        ("world", "仓库的部署在周三"),
    ] {
        ask(
            &client,
            "sea_entry_add",
            json!({"about": about, "text": text}),
        )?;
    }
    // 说过「别再提」的不交回。
    let quiet = memories(&client)?
        .iter()
        .find(|m| m.to_string().contains("怕冷"))
        .and_then(|m| m["id"].as_str().map(str::to_owned))
        .ok_or("没有记下怕冷")?;
    ask(
        &client,
        "sea_entry_mute",
        json!({"id": quiet, "muted": true}),
    )?;
    product::connect_giving_back(&home, &daemon, &client);

    // 接口还没开：拉取照常，一条都不交。
    lock(&state)?.closed = true;
    pull(&client)?;
    assert!(
        ask(
            &client,
            "product_link",
            json!({"purpose": "glean_it_structure", "step": "ask"})
        )
        .is_err()
    );
    lock(&state)?.closed = false;
    lock(&state)?.asked.clear();

    // 还没核对：一条都不交；只先亮出承诺，公钥还不给。
    pull(&client)?;
    assert_eq!(lock(&state)?.puts, 0);
    let view = ask(
        &client,
        "product_link",
        json!({"purpose": "glean_it_structure", "step": "ask"}),
    )?;
    assert_eq!(
        (&view["paired"], &view["code"]),
        (&json!(false), &Value::Null)
    );
    let first = lock(&state)?.asked.first().cloned().ok_or("没有登记")?;
    assert_eq!(
        first.as_object().map(serde_json::Map::len),
        Some(1),
        "{first}"
    );

    // 用户在 SayIt 里点开：两边各算六位数，算出来一样。
    let library = ReaderKey::generate();
    let b = [7_u8; 32];
    {
        let mut fake = lock(&state)?;
        fake.library = Some((1, product_public_text(library.public())));
        fake.opened = Some(URL_SAFE_NO_PAD.encode(b));
    }
    let view = ask(
        &client,
        "product_link",
        json!({"purpose": "glean_it_structure", "step": "ask"}),
    )?;
    let revealed = lock(&state)?.asked.last().cloned().ok_or("没有亮底")?;
    let reader = product_public(revealed["public"].as_str().unwrap_or_default())
        .ok_or("没有登记读者公钥")?;
    let a: [u8; 32] = URL_SAFE_NO_PAD
        .decode(revealed["a"].as_str().unwrap_or_default())?
        .try_into()
        .map_err(|_| "随机数长度不对")?;
    assert_eq!(first["commit"], json!(link_commitment(&reader, &a)));
    let mut pin = LibraryPin {
        sub: product::SUB.into(),
        product: "sayit".into(),
        generation: 1,
        library: *library.public(),
    };
    assert_eq!(view["code"], json!(pin.short_code(&reader, &a, &b)));

    // 没说一样之前仍然一条都不交。
    pull(&client)?;
    assert_eq!(lock(&state)?.puts, 0);
    let view = ask(
        &client,
        "product_link",
        json!({"purpose": "glean_it_structure", "step": "same"}),
    )?;
    assert_eq!(view["paired"], true, "{view}");

    // 核对过之后：只交关于他的，且云端看不见原文。
    pull(&client)?;
    let open_with = |library: &ReaderKey, items: &[Value]| -> Result<Vec<String>, Box<dyn Error>> {
        items
            .iter()
            .map(|item| {
                let place = format!(
                    "sayit/card/{}/context",
                    item["id"].as_str().unwrap_or_default()
                );
                let sealed = item["sealed"].as_str().unwrap_or_default();
                let plain: Value =
                    serde_json::from_slice(&open_envelope(library, &place, sealed.as_bytes())?)?;
                assert_eq!(plain.as_object().map(serde_json::Map::len), Some(2));
                assert_eq!(plain["r"], Value::Null);
                assert_eq!(plain["d"]["origin"], "gleanit");
                Ok(plain["d"]["text"].as_str().unwrap_or_default().to_owned())
            })
            .collect()
    };
    let open = |items: &[Value]| open_with(&library, items);
    let given = lock(&state)?.items.clone();
    assert_eq!(
        open(&given)?,
        ["用户说的「薛哥」指的是陈雪", "用户喜欢手冲咖啡"],
        "密码、你们之间的约定和别的事都不交"
    );
    let on_the_wire = serde_json::to_string(&given)?;
    for word in ["薛哥", "陈雪", "咖啡", "Riverside"] {
        assert!(!on_the_wire.contains(word));
    }
    pull(&client)?;
    assert_eq!(lock(&state)?.puts, 1, "没有变化就不再送");

    // 在工具页关掉「关于你」：下一次整份清空。再打开又回来。
    let toggle = |category: &str, allowed: bool| {
        ask(
            &client,
            "sea_host_access_set",
            json!({"host": "sayit", "category": category, "allowed": allowed}),
        )
    };
    toggle("about_you", false)?;
    pull(&client)?;
    assert!(lock(&state)?.items.is_empty());
    toggle("about_you", true)?;
    pull(&client)?;
    assert_eq!(lock(&state)?.items.len(), 2);

    // 用户在 SayIt 里删掉一条：不再送。
    {
        let mut fake = lock(&state)?;
        let gone = fake.items.remove(1);
        let rev = fake.head() + 1;
        fake.changes.push(
            json!({"rev": rev, "op": "context_deleted", "id": gone["id"], "digest": gone["digest"]}),
        );
    }
    pull(&client)?;
    let given = lock(&state)?.items.clone();
    assert_eq!(open(&given)?, ["用户说的「薛哥」指的是陈雪"]);

    // 反过来：用户的设备把记录封给他，只有这台机器打得开。
    let sealed = |place: &str| -> Result<Vec<u8>, Box<dyn Error>> {
        let graph: Value =
            serde_json::from_slice(&snapshot("s", "密封的一条", "只有他看得到", "嗯")?)?;
        Ok(
            seal_envelope(place, json!({"d": graph}).to_string().as_bytes(), &[reader])?
                .into_bytes(),
        )
    };
    lock(&state)?.change("sealed", "s", Some(sealed("sayit/record/s/graph")?));
    pull(&client)?;
    assert!(
        memories(&client)?
            .iter()
            .any(|m| m.to_string().contains("密封的一条"))
    );
    lock(&state)?.change("edited", "s", Some(sealed("sayit/record/other/graph")?));
    let moved = pull(&client).err().ok_or("挪了位置的密文不该收")?;
    assert!(moved.to_string().contains("misplaced"), "{moved}");

    // 换代：旧一代的库私钥作过证才跟上，整份重封给新的一把；写的那一刻恰好换代也跟得上。
    let second = ReaderKey::generate();
    {
        let mut fake = lock(&state)?;
        fake.change("deleted", "s", None);
        fake.next = seal_next_library(&pin, &library, &reader, second.public())
            .into_iter()
            .collect();
        fake.library = Some((2, product_public_text(second.public())));
        fake.moved_once = true;
    }
    pull(&client)?;
    let given = lock(&state)?.items.clone();
    assert_eq!(open_with(&second, &given)?, ["用户说的「薛哥」指的是陈雪"]);
    pin.generation = 2;
    pin.library = *second.public();

    // 对方给的代数更旧：这次不写，不算出事。
    let puts = lock(&state)?.puts;
    lock(&state)?.library = Some((1, product_public_text(library.public())));
    pull(&client)?;
    assert_eq!(lock(&state)?.puts, puts);
    assert_eq!(
        ask(
            &client,
            "product_giving",
            json!({"purpose": "glean_it_structure"})
        )?["stopped"],
        false
    );

    // 云端塞自己的一把：停写，重启、之后又对上都不恢复，直到用户重新接一次。
    let cloud = ReaderKey::generate();
    {
        let mut fake = lock(&state)?;
        fake.library = Some((3, product_public_text(cloud.public())));
        fake.next = seal_next_library(&pin, &cloud, &reader, cloud.public())
            .into_iter()
            .collect();
    }
    assert!(pull(&client).is_err());
    assert_eq!(lock(&state)?.puts, puts);
    drop(daemon);
    let (daemon, client) = product::start(&home, &server)?;
    lock(&state)?.library = Some((2, product_public_text(second.public())));
    ask(
        &client,
        "sea_entry_add",
        json!({"about": "user", "text": "用户不吃香菜"}),
    )?;
    pull(&client)?;
    assert_eq!(lock(&state)?.puts, puts);
    assert_eq!(
        ask(
            &client,
            "product_giving",
            json!({"purpose": "glean_it_structure"})
        )?["stopped"],
        true
    );
    let view = ask(
        &client,
        "product_link",
        json!({"purpose": "glean_it_structure", "step": "ask"}),
    )?;
    assert!(view["code"].is_string(), "{view}");
    let fresh = lock(&state)?.asked.last().cloned().ok_or("没有亮底")?;
    assert_ne!(fresh["public"], revealed["public"], "重新接要换新的钥匙");
    ask(
        &client,
        "product_link",
        json!({"purpose": "glean_it_structure", "step": "same"}),
    )?;
    pull(&client)?;
    assert_eq!(lock(&state)?.puts, puts + 1);

    // 十分钟里最多接三次。
    ask(
        &client,
        "product_link",
        json!({"purpose": "glean_it_structure", "step": "ask"}),
    )?;
    ask(
        &client,
        "product_link",
        json!({"purpose": "glean_it_structure", "step": "stop"}),
    )?;
    let refused = ask(
        &client,
        "product_link",
        json!({"purpose": "glean_it_structure", "step": "ask"}),
    );
    assert!(refused.is_err(), "第四次应当拒绝：{refused:?}");

    // 钥匙与原文都不以明文落在文件里。
    let giving = std::fs::read_to_string(home.join("sayit/giving.json"))?;
    assert!(!giving.contains("薛哥") && !giving.contains("香菜"));

    // 断开：先送一份空清单，再把钥匙与认准的公钥一起删掉；删过的那条还记着不送。
    let operation = product::begin(&client, "disconnect", None);
    let done = product::authorize_for(&client, operation, "context");
    assert_eq!(done["data"]["state"], "revoked", "{done}");
    assert!(lock(&state)?.items.is_empty());
    let left: i64 = rusqlite::Connection::open(home.join("spine/spine.sqlite"))?.query_row(
        "SELECT count(*) FROM private_blobs WHERE blob_key LIKE 'product-reader/%'",
        [],
        |row| row.get(0),
    )?;
    assert_eq!(left, 0);
    let giving: Value = serde_json::from_slice(&std::fs::read(home.join("sayit/giving.json"))?)?;
    assert_eq!(giving["given"], json!([]));
    assert_eq!(giving["generation"], Value::Null);
    assert!(giving["refused"].as_array().is_some_and(|r| !r.is_empty()));
    product::connect_giving_back(&home, &daemon, &client);
    let view = ask(
        &client,
        "product_giving",
        json!({"purpose": "glean_it_structure"}),
    )?;
    assert_eq!(
        (&view["paired"], &view["code"]),
        (&json!(false), &Value::Null)
    );
    drop(daemon);
    let _ = std::fs::remove_dir_all(&root);
    Ok(())
}
