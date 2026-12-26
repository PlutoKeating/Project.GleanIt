#![forbid(unsafe_code)]
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::todo)]

//! 接 SayIt 的岔路：令牌的受众、对方还没开、在对方那边断开过、对方够不着。

mod common;
#[path = "common/product_loopback.rs"]
mod product;

use std::error::Error;
use std::path::Path;

use serde_json::{Value, json};

type TestResult = Result<(), Box<dyn Error>>;

fn serve() -> Result<product::Server, Box<dyn Error>> {
    Ok(product::Server::new(|_, path, _, metadata| {
        if path == "/v1/me" {
            product::response(200, product::me(metadata, 0))
        } else {
            product::response(200, json!({"changes": [], "next": 0, "head_rev": 0}))
        }
    })?)
}

fn everything() -> Option<Value> {
    Some(json!({"project_ids": null}))
}

fn tokens_left(home: &Path) -> Result<i64, Box<dyn Error>> {
    Ok(
        rusqlite::Connection::open(home.join("spine/spine.sqlite"))?.query_row(
            "SELECT count(*) FROM private_blobs WHERE blob_key LIKE 'product-token/%' OR blob_key LIKE 'product-reader/%'",
            [],
            |row| row.get(0),
        )?,
    )
}

#[test]
fn only_a_token_meant_for_this_client_alone_is_sent_on() -> TestResult {
    let root = common::temp_root("sayit-audience")?;
    let home = root.join("h");
    let server = serve()?;
    let (daemon, client) = product::start(&home, &server)?;
    product::pin(&home, &daemon);
    let operation = product::begin(&client, "connect", everything());
    let set = |audience: Option<Value>| -> TestResult {
        server.remote.lock().map_err(|_| "remote")?.audience = audience;
        Ok(())
    };
    for wrong in [
        Value::Null,
        json!([]),
        json!(["sayit-web"]),
        json!(["gleanit-runtime", "sayit-web"]),
        json!("gleanit-runtime"),
    ] {
        set(Some(wrong.clone()))?;
        let refused = product::authorize(&client, operation.clone());
        assert_eq!(refused["kind"], "error", "{wrong}: {refused}");
    }
    assert_eq!(
        server
            .remote
            .lock()
            .map_err(|_| "remote")?
            .management_requests,
        0
    );
    set(None)?;
    let connected = product::authorize(&client, operation);
    assert_eq!(connected["data"]["state"], "active", "{connected}");
    drop(daemon);
    let _ = std::fs::remove_dir_all(&root);
    Ok(())
}

#[test]
fn a_product_that_is_not_open_yet_leaves_nothing_stuck() -> TestResult {
    let root = common::temp_root("sayit-not-ready")?;
    let home = root.join("h");
    let server = serve()?;
    let (daemon, client) = product::start(&home, &server)?;
    product::pin(&home, &daemon);
    let answer = |reply: Option<(u16, Value)>| -> TestResult {
        server.remote.lock().map_err(|_| "remote")?.management = reply;
        Ok(())
    };
    let operation = product::begin(&client, "connect", everything());
    answer(Some((
        503,
        json!({"error": "not_ready", "message": product::ERROR_CANARY}),
    )))?;
    let refused = product::authorize(&client, operation.clone());
    assert_eq!(refused["kind"], "error");
    assert!(refused.to_string().contains("还没开放"), "{refused}");
    assert!(!refused.to_string().contains(product::ERROR_CANARY));
    let status = product::call(&client, json!({"action": "status"}));
    assert_eq!(status["data"]["cancellable"], true, "{status}");
    let cancelled = product::call(&client, json!({"action": "cancel", "operation": operation}));
    assert_eq!(cancelled["data"]["state"], "cancelled", "{cancelled}");

    // 别的 503 说不清建成没有：不许取消，可以只清掉本机的。
    let operation = product::begin(&client, "connect", everything());
    answer(Some((
        503,
        json!({"error": "connection_state_unavailable"}),
    )))?;
    assert_eq!(
        product::authorize(&client, operation.clone())["kind"],
        "error"
    );
    assert_eq!(
        product::call(&client, json!({"action": "cancel", "operation": operation}))["kind"],
        "error"
    );
    let forgotten = product::call(&client, json!({"action": "forget"}));
    assert_eq!(forgotten["data"]["state"], "cancelled", "{forgotten}");
    answer(None)?;
    let operation = product::begin(&client, "connect", everything());
    let connected = product::authorize(&client, operation);
    assert_eq!(connected["data"]["state"], "active", "{connected}");
    drop(daemon);
    let _ = std::fs::remove_dir_all(&root);
    Ok(())
}

#[test]
fn disconnecting_in_sayit_first_still_lets_him_let_go_here() -> TestResult {
    let root = common::temp_root("sayit-stale")?;
    let home = root.join("h");
    let server = serve()?;
    let (daemon, client) = product::start(&home, &server)?;
    product::connect(&home, &daemon, &client, json!({"project_ids": null}));

    // 对方说状态变过，但连接还在：换一个操作键，下一次就能断开。
    let operation = product::begin(&client, "disconnect", None);
    server.remote.lock().map_err(|_| "remote")?.management =
        Some((409, json!({"error": "stale_connection"})));
    assert_eq!(
        product::authorize(&client, operation.clone())["kind"],
        "error"
    );
    let retry = product::begin(&client, "disconnect", None);
    assert_ne!(retry["key"], operation["key"]);
    assert!(tokens_left(&home)? > 0);

    // 用户已经在 SayIt 里断开：这边收拾干净，算断开了。
    {
        let mut remote = server.remote.lock().map_err(|_| "remote")?;
        remote.management = None;
        remote.revoked_there = true;
    }
    let done = product::authorize(&client, retry);
    assert_eq!(done["data"]["state"], "revoked", "{done}");
    assert_eq!(tokens_left(&home)?, 0);
    drop(daemon);
    let _ = std::fs::remove_dir_all(&root);
    Ok(())
}

#[test]
fn letting_go_of_only_this_machine_needs_no_network() -> TestResult {
    let root = common::temp_root("sayit-forget")?;
    let home = root.join("h");
    let server = serve()?;
    let (daemon, client) = product::start(&home, &server)?;
    product::connect_giving_back(&home, &daemon, &client);
    let _pending = product::begin(&client, "disconnect", None);
    let before = {
        let remote = server.remote.lock().map_err(|_| "remote")?;
        (remote.management_requests, remote.requests.len())
    };
    let done = product::call(&client, json!({"action": "forget"}));
    assert_eq!(done["data"]["state"], "revoked", "{done}");
    assert_eq!(tokens_left(&home)?, 0);
    let after = {
        let remote = server.remote.lock().map_err(|_| "remote")?;
        (remote.management_requests, remote.requests.len())
    };
    assert_eq!(before, after);
    drop(daemon);
    let _ = std::fs::remove_dir_all(&root);
    Ok(())
}
