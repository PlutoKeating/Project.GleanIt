#![forbid(unsafe_code)]
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::todo)]

//! 接 JellIt 走一遍：核对六位数、交过去、那边删掉的不再送、停用、打开封给本机的标题、那边断开。

mod common;
#[path = "common/product_loopback.rs"]
mod product;

use std::error::Error;
use std::sync::{Arc, Mutex, MutexGuard};

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use gleanit_crypto::product_envelope::{
    LibraryPin, ReaderKey, open_envelope, product_public, product_public_text, seal_envelope,
};
use gleanit_daemon::{IpcClient, IpcRequest};
use serde_json::{Value, json};

type TestResult = Result<(), Box<dyn Error>>;

/// 照 JellIt 的答法：标题只以密文出现，用户两边都点过「一样」才收卡片。
#[derive(Default)]
struct Fake {
    asked: Vec<Value>,
    opened: Option<(String, String)>,
    too_many: bool,
    same: bool,
    paused: bool,
    cards: Vec<Value>,
    refused: Vec<Value>,
    items: Vec<Value>,
}

impl Fake {
    fn answer(&mut self, path: &str, body: &[u8]) -> product::Response {
        let sent: Value = serde_json::from_slice(body).unwrap_or_default();
        let library = self.opened.as_ref().map(|(_, library)| library.clone());
        match path.split('?').next().unwrap_or_default() {
            "/v1/reader" if self.too_many => {
                product::response(429, json!({"error": "rate_limited", "id": "e"}))
            }
            "/v1/reader" => {
                self.asked.push(sent);
                product::response(
                    200,
                    json!({"b": self.opened.as_ref().map(|(b, _)| b), "gen": library.as_ref().map(|_| 1), "library": library}),
                )
            }
            "/v1/vault/key" => match library {
                Some(library) => product::response(
                    200,
                    json!({"product": "jellit", "gen": 1, "pub": library, "next": []}),
                ),
                None => product::response(404, json!({"error": "not_found", "id": "e"})),
            },
            "/v1/context" if !self.same => product::response(
                403,
                json!({"error": "product_operation_forbidden", "id": "e"}),
            ),
            "/v1/context" if self.paused => {
                product::response(409, json!({"error": "context_paused", "id": "e"}))
            }
            "/v1/context" => {
                self.cards = sent["items"].as_array().cloned().unwrap_or_default();
                product::response(200, json!({"stored": self.cards.len(), "refused": []}))
            }
            "/v1/behavior/snapshot" => product::response(
                200,
                json!({"schema_version": "jellit.behavior.v1", "generation": 1, "head_cursor": 0, "oldest_cursor": 0, "generated_at": "2026-12-27T00:00:00.000Z", "items": self.items}),
            ),
            _ => product::response(
                200,
                json!({"schema_version": "jellit.behavior.v1", "after": 0, "limit": 500, "head_cursor": 0, "oldest_cursor": 0, "next_after": 0, "has_more": false, "events": [], "context": self.refused}),
            ),
        }
    }
}

fn lock(state: &Arc<Mutex<Fake>>) -> Result<MutexGuard<'_, Fake>, Box<dyn Error>> {
    state.lock().map_err(|_| "假服务锁中毒".into())
}

fn ask(client: &IpcClient, request: Value) -> Result<Value, Box<dyn Error>> {
    let request: IpcRequest = serde_json::from_value(request)?;
    let reply = serde_json::to_value(client.call(&request)?)?;
    if reply["kind"] == "error" {
        return Err(reply.to_string().into());
    }
    Ok(reply["data"].clone())
}

fn link(client: &IpcClient, step: &str) -> Result<Value, Box<dyn Error>> {
    ask(
        client,
        json!({"method": "product_link", "params": {"purpose": "behavior", "step": step}}),
    )
}

fn pull(client: &IpcClient) -> Result<Value, Box<dyn Error>> {
    ask(client, json!({"method": "jell_it_pull"}))
}

fn giving(client: &IpcClient) -> Result<Value, Box<dyn Error>> {
    ask(
        client,
        json!({"method": "product_giving", "params": {"purpose": "behavior"}}),
    )
}

fn past(client: &IpcClient) -> Result<Vec<String>, Box<dyn Error>> {
    let listed = ask(client, json!({"method": "sea_memories", "params": {}}))?;
    Ok(listed["items"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|entry| entry["text"].as_str().map(String::from))
        .collect())
}

#[test]
fn jellit_gets_what_he_remembers_and_tells_what_got_done() -> TestResult {
    let root = common::temp_root("jellit-link")?;
    let home = root.join("h");
    let state = Arc::new(Mutex::new(Fake::default()));
    let served = Arc::clone(&state);
    let server = product::Server::new(move |_, path, body, _| match served.lock() {
        Ok(mut fake) => fake.answer(path, body),
        Err(_) => product::response(500, json!({})),
    })?;
    let (daemon, client) = product::start(&home, &server)?;
    product::pin(&home, &daemon);
    for text in ["「薛哥」指的是陈雪", "不吃香菜"] {
        ask(
            &client,
            json!({"method": "sea_entry_add", "params": {"about": "user", "text": text}}),
        )?;
    }

    // 没接上时什么都不做。
    assert_eq!(pull(&client)?["connected"], false);
    let begun = product::call_for(
        &client,
        "behavior",
        json!({"action": "begin", "kind": "connect", "give_back": true}),
    );
    let connected = product::call_for(
        &client,
        "behavior",
        json!({"action": "authorize", "operation": begun["data"]["operation"], "owner": {"code": "owner", "verifier": "v"}, "grant": {"code": "jellit", "verifier": "v"}}),
    );
    assert_eq!(connected["data"]["state"], "active", "{connected}");

    // 核对六位数：点开之前只送承诺，之后两边算出同一个数。
    lock(&state)?.too_many = true;
    let told = link(&client, "ask").err().ok_or("应当说清楚")?.to_string();
    assert!(told.contains("过十分钟再接"), "{told}");
    lock(&state)?.too_many = false;
    assert_eq!(link(&client, "ask")?["code"], Value::Null);
    let library = ReaderKey::generate();
    let b = [7_u8; 32];
    lock(&state)?.opened = Some((
        URL_SAFE_NO_PAD.encode(b),
        product_public_text(library.public()),
    ));
    let view = link(&client, "ask")?;
    let revealed = lock(&state)?.asked.last().cloned().ok_or("没有登记")?;
    let reader = product_public(revealed["public"].as_str().ok_or("没有公钥")?).ok_or("公钥")?;
    let a: [u8; 32] = URL_SAFE_NO_PAD
        .decode(revealed["a"].as_str().ok_or("没有随机数")?)?
        .try_into()
        .map_err(|_| "随机数")?;
    let pin = LibraryPin {
        sub: String::from(product::SUB),
        product: String::from("jellit"),
        generation: 1,
        library: *library.public(),
    };
    assert_eq!(view["code"], json!(pin.short_code(&reader, &a, &b)));
    assert_eq!(link(&client, "same")?["paired"], true);

    // 那边还没点「一样」：不收，这边也不当成交过。
    pull(&client)?;
    assert_eq!(giving(&client)?["last_given_ms"], Value::Null);
    lock(&state)?.same = true;
    pull(&client)?;
    let cards = lock(&state)?.cards.clone();
    let mut texts = Vec::new();
    for card in &cards {
        let place = format!("jellit/card/{}/context", card["id"].as_str().ok_or("编号")?);
        let sealed = card["sealed"].as_str().ok_or("密文")?;
        assert!(!sealed.contains("薛哥"));
        let plain: Value =
            serde_json::from_slice(&open_envelope(&library, &place, sealed.as_bytes())?)?;
        texts.push(plain["d"]["text"].as_str().unwrap_or_default().to_owned());
    }
    assert!(
        texts.iter().any(|text| text == "「薛哥」指的是陈雪"),
        "{texts:?}"
    );

    // 用户在那边删掉一条：记下，不再送。
    let gone = cards.first().cloned().ok_or("没有卡片")?;
    lock(&state)?.refused = vec![json!({"id": gone["id"], "digest": gone["digest"]})];
    pull(&client)?;
    assert_eq!(giving(&client)?["refused"], 2);

    // 停用之后新的不送，恢复之后补上。
    lock(&state)?.paused = true;
    ask(
        &client,
        json!({"method": "sea_entry_add", "params": {"about": "user", "text": "周末上午洗车"}}),
    )?;
    pull(&client)?;
    assert_eq!(giving(&client)?["paused"], true);
    lock(&state)?.paused = false;
    pull(&client)?;
    assert_eq!(giving(&client)?["paused"], false);
    assert!(lock(&state)?.cards.iter().all(|c| c["id"] != gone["id"]));

    // 做完的事：标题封给本机，打开后成一条往事；重新打开就抹掉，再做完又是一条。
    let id = "0b0c1f2e-1111-4222-8333-444455556666";
    let sealed = seal_envelope(
        &format!("jellit/item/{id}/behavior"),
        json!({"d": {"title": "给奶奶买生日蛋糕", "outcome": "done"}})
            .to_string()
            .as_bytes(),
        &[reader],
    )?;
    let item = |status: &str, revision: u64| json!({"item_id": id, "revision": revision, "status": status, "updated_at": "2026-12-27T03:00:00.000Z", "muted": false, "source": null, "due_at": null, "sealed": sealed});
    let done = "做完了「给奶奶买生日蛋糕」。";
    lock(&state)?.items = vec![item("done", 3)];
    assert_eq!(pull(&client)?["written"], 1);
    assert_eq!(pull(&client)?["written"], 0);
    assert!(past(&client)?.iter().any(|text| text == done));
    lock(&state)?.items = vec![item("open", 4)];
    assert_eq!(pull(&client)?["erased"], 1);
    assert!(!past(&client)?.iter().any(|text| text == done));
    lock(&state)?.items = vec![item("done", 5)];
    assert_eq!(pull(&client)?["written"], 1);
    lock(&state)?.items = Vec::new();
    assert_eq!(pull(&client)?["erased"], 1);

    // 用户在 JellIt 里断开：这边跟着断开，之后安安静静。
    server.remote.lock().map_err(|_| "remote")?.revoked_there = true;
    assert!(pull(&client).is_err());
    let status = product::call_for(&client, "behavior", json!({"action": "status"}));
    assert_eq!(status["data"]["state"], "revoked", "{status}");
    assert_eq!(pull(&client)?["connected"], false);
    drop(daemon);
    let _ = std::fs::remove_dir_all(&root);
    Ok(())
}
