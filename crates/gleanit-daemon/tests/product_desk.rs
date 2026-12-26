#![forbid(unsafe_code)]
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::todo)]

//! 只按界面上的按钮把 JellIt 接上：去浏览器同意、核对六位数、停用、恢复、断开。

mod common;
#[path = "common/product_loopback.rs"]
mod product;

use std::collections::BTreeMap;
use std::error::Error;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use gleanit_crypto::product_envelope::{ReaderKey, product_public_text};
use gleanit_daemon::{IpcClient, IpcRequest};
use serde_json::{Value, json};

type TestResult = Result<(), Box<dyn Error>>;

fn ask(client: &IpcClient, request: Value) -> Result<Value, Box<dyn Error>> {
    let request: IpcRequest = serde_json::from_value(request)?;
    let reply = serde_json::to_value(client.call(&request)?)?;
    if reply["kind"] == "error" {
        return Err(reply.to_string().into());
    }
    Ok(reply["data"].clone())
}

fn act(client: &IpcClient, act: &str) -> Result<Value, Box<dyn Error>> {
    ask(
        client,
        json!({"method": "sea_product_act", "params": {"product": "jellit", "act": act}}),
    )
}

/// JellIt 那一行，等到它成了要的样子。
fn until(client: &IpcClient, state: &str) -> Result<Value, Box<dyn Error>> {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let view = ask(client, json!({"method": "sea_products"}))?;
        let row = view["products"][0].clone();
        if row["state"] == state {
            return Ok(row);
        }
        if Instant::now() > deadline {
            return Err(format!("一直没有等到「{state}」：{row}").into());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// 浏览器打开一个本机地址：答的状态行、去哪、页面上的话。
fn visit(url: &str) -> Result<(String, Option<String>, String), Box<dyn Error>> {
    let (host, path) = url
        .strip_prefix("http://")
        .and_then(|rest| rest.split_once('/'))
        .ok_or("地址不对")?;
    let mut stream = TcpStream::connect(host)?;
    write!(stream, "GET /{path} HTTP/1.1\r\nHost: {host}\r\n\r\n")?;
    let mut reply = String::new();
    stream.read_to_string(&mut reply)?;
    let to = reply
        .lines()
        .find_map(|line| line.strip_prefix("Location: "))
        .map(String::from);
    Ok((
        reply.lines().next().unwrap_or_default().to_owned(),
        to,
        reply,
    ))
}

fn query(url: &str) -> BTreeMap<String, String> {
    url.split_once('?')
        .map(|(_, query)| query)
        .unwrap_or_default()
        .split('&')
        .filter_map(|pair| pair.split_once('='))
        .map(|(key, value)| {
            (
                key.to_owned(),
                value.replace("%3A", ":").replace("%2F", "/"),
            )
        })
        .collect()
}

/// 在两张授权单上都点同意，返回最后那一页。
fn consent(start: &str, scope: &str) -> Result<String, Box<dyn Error>> {
    let (_, sheet, _) = visit(start)?;
    let owner = query(&sheet.ok_or("没有去授权")?);
    assert_eq!(owner["scope"], "openid");
    let back = format!(
        "{}?code=owner&state={}",
        owner["redirect_uri"], owner["state"]
    );
    let (_, sheet, _) = visit(&back)?;
    let grant = query(&sheet.ok_or("没有第二张")?);
    assert!(grant["scope"].contains(scope), "{grant:?}");
    assert_ne!(owner["state"], grant["state"]);
    // 第一张用过就作废。
    assert!(visit(&back)?.0.contains("400"));
    let back = format!(
        "{}?code=jellit&state={}",
        grant["redirect_uri"], grant["state"]
    );
    Ok(visit(&back)?.2)
}

#[test]
fn jellit_is_linked_paused_and_disconnected_from_the_buttons() -> TestResult {
    let root = common::temp_root("product-desk")?;
    let home = root.join("h");
    let library = ReaderKey::generate();
    let public = product_public_text(library.public());
    let cards = Arc::new(Mutex::new(0_usize));
    let stored = Arc::clone(&cards);
    let server = product::Server::new(move |_, path, body, _| {
        match path.split('?').next().unwrap_or_default() {
            "/v1/reader" => product::response(
                200,
                json!({"b": URL_SAFE_NO_PAD.encode([7_u8; 32]), "gen": 1, "library": public}),
            ),
            "/v1/vault/key" => product::response(
                200,
                json!({"product": "jellit", "gen": 1, "pub": public, "next": []}),
            ),
            "/v1/context" => {
                let sent: Value = serde_json::from_slice(body).unwrap_or_default();
                let count = sent["items"].as_array().map_or(0, Vec::len);
                if let Ok(mut stored) = stored.lock() {
                    *stored = count;
                }
                product::response(200, json!({"stored": count, "refused": []}))
            }
            "/v1/behavior/snapshot" => product::response(
                200,
                json!({"schema_version": "jellit.behavior.v1", "generation": 1, "head_cursor": 0, "oldest_cursor": 0, "generated_at": "2026-12-27T00:00:00.000Z", "items": []}),
            ),
            _ => product::response(
                200,
                json!({"schema_version": "jellit.behavior.v1", "after": 0, "limit": 500, "head_cursor": 0, "oldest_cursor": 0, "next_after": 0, "has_more": false, "events": [], "context": []}),
            ),
        }
    })?;
    let (daemon, client) = product::start(&home, &server)?;

    // 没登录过账号：只有「登录」；以前登记过的，说清楚是要重新登录。
    let row = until(&client, "没接")?;
    assert_eq!(row["buttons"][0]["act"], "login");
    assert_eq!(row["buttons"][0]["label"], "登录");
    std::fs::create_dir_all(home.join("fabric"))?;
    let enrolled = home.join("fabric/enrollment.json");
    std::fs::write(&enrolled, "{}")?;
    assert_eq!(until(&client, "没接")?["buttons"][0]["label"], "重新登录");
    std::fs::remove_file(&enrolled)?;
    product::pin(&home, &daemon);
    for text in ["「薛哥」指的是陈雪", "不吃香菜"] {
        ask(
            &client,
            json!({"method": "sea_entry_add", "params": {"about": "user", "text": text}}),
        )?;
    }

    // 点了又不接了，再点一次换一个地址。
    let dropped = act(&client, "connect")?["open"].clone();
    assert_eq!(until(&client, "等你同意")?["waiting"], true);
    act(&client, "cancel")?;
    until(&client, "没接")?;

    // 没有同意：说一句，什么都没接。
    let start = act(&client, "connect")?["open"].clone();
    assert_ne!(start, dropped);
    let sheet = query(
        &visit(start.as_str().ok_or("没有地址")?)?
            .1
            .ok_or("没有授权单")?,
    );
    visit(&format!(
        "{}?error=access_denied&state={}",
        sheet["redirect_uri"], sheet["state"]
    ))?;
    assert_eq!(
        until(&client, "没办完")?["problem"],
        "你没有同意，什么都没有变。"
    );

    let start = act(&client, "connect")?["open"].clone();
    let page = consent(start.as_str().ok_or("没有地址")?, "jellit.context.write")?;
    assert!(page.contains("核对六位数"), "{page}");
    let deadline = Instant::now() + Duration::from_secs(20);
    let row = loop {
        let row = until(&client, "要核对")?;
        if row["code"].is_string() {
            break row;
        }
        assert!(Instant::now() < deadline, "{row}");
        std::thread::sleep(Duration::from_millis(100));
    };
    assert_eq!(row["code"].as_str().map(str::len), Some(6));
    assert_eq!(*cards.lock().map_err(|_| "锁")?, 0);
    act(&client, "same")?;
    let deadline = Instant::now() + Duration::from_secs(20);
    while *cards.lock().map_err(|_| "锁")? == 0 {
        assert!(Instant::now() < deadline, "说了一样，却一直没有送");
        std::thread::sleep(Duration::from_millis(100));
    }
    assert_eq!(until(&client, "已接上")?["connected"], true);

    // 停用：一个请求也不发；恢复就接着读。
    act(&client, "pause")?;
    assert_eq!(until(&client, "停用着")?["connected"], false);
    let quiet = server.remote.lock().map_err(|_| "锁")?.requests.len();
    ask(&client, json!({"method": "jell_it_pull"}))?;
    assert_eq!(
        server.remote.lock().map_err(|_| "锁")?.requests.len(),
        quiet
    );
    act(&client, "resume")?;
    until(&client, "已接上")?;
    let deadline = Instant::now() + Duration::from_secs(20);
    while server.remote.lock().map_err(|_| "锁")?.requests.len() == quiet {
        assert!(Instant::now() < deadline, "恢复之后没有去读");
        std::thread::sleep(Duration::from_millis(100));
    }

    let start = act(&client, "disconnect")?["open"].clone();
    let page = consent(start.as_str().ok_or("没有地址")?, "jellit.context.write")?;
    assert!(page.contains("断开了"), "{page}");
    until(&client, "没接")?;
    drop(daemon);
    let _ = std::fs::remove_dir_all(&root);
    Ok(())
}
