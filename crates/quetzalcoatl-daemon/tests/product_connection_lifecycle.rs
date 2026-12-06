#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use quetzalcoatl_daemon::{DaemonConfig, IpcClient, IpcRequest, IpcResponse, QuetzalcoatlDaemon};
use serde_json::{Value, json};
use std::{fs, path::PathBuf};

struct Home(PathBuf);
impl Home {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!("pc-{}", uuid::Uuid::new_v4().simple()));
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }
}
impl Drop for Home {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn request(params: Value) -> IpcRequest {
    serde_json::from_value(json!({"method":"product_connection", "params":params})).unwrap()
}

#[test]
fn master_product_status_requires_the_current_agents_unique_owner_pin() {
    let home = Home::new();
    let mut config = DaemonConfig::new(home.0.clone());
    config.fabric = None;
    let mut daemon = QuetzalcoatlDaemon::start(config).unwrap();
    let client = IpcClient::connect_from_home(&home.0).unwrap().unwrap();
    let response = client
        .call(&request(
            json!({"purpose":"behavior","command":{"action":"status"}}),
        ))
        .unwrap();
    assert!(
        matches!(response, IpcResponse::Error { .. }),
        "unpinned Agent must not get a Product binding"
    );
    assert!(matches!(
        client.call(&IpcRequest::Status).unwrap(),
        IpcResponse::Status(_)
    ));
    daemon.shutdown().unwrap();
}

#[test]
fn personal_token_connect_is_hard_stopped_before_any_business_request() {
    use std::{
        io::{Read, Write},
        net::TcpListener,
        sync::{
            Arc,
            atomic::{AtomicBool, AtomicUsize, Ordering},
        },
        thread,
        time::Duration,
    };
    let home = Home::new();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let requests = Arc::new(AtomicUsize::new(0));
    let stop = Arc::new(AtomicBool::new(false));
    let n = requests.clone();
    let stopping = stop.clone();
    let server = thread::spawn(move || {
        while !stopping.load(Ordering::Relaxed) {
            if let Ok((mut stream, _)) = listener.accept() {
                n.fetch_add(1, Ordering::Relaxed);
                stream
                    .set_read_timeout(Some(Duration::from_secs(1)))
                    .unwrap();
                let mut buf = [0; 4096];
                let _ = stream.read(&mut buf);
                let _ = stream.write_all(
                    b"HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                );
            } else {
                thread::sleep(Duration::from_millis(2));
            }
        }
    });
    let result =
        quetzalcoatl_daemon::sayit_pull::connect(&home.0, Some(&url), "PAT_CANARY_task2b3");
    stop.store(true, Ordering::Relaxed);
    server.join().unwrap();
    assert!(result.is_err());
    assert_eq!(
        requests.load(Ordering::Relaxed),
        0,
        "retired PAT path must not send even a /me request"
    );
}

#[cfg(feature = "product-test-support")]
mod lifecycle {
    use super::*;
    use quetzalcoatl_crypto::{AccountRootKey, hex_decode_fixed, roster::Checkpoint};
    use quetzalcoatl_daemon::{DaemonHandle, registry_lease::LocalPins};
    use sha2::{Digest, Sha256};
    use std::{
        io::{Read, Write},
        net::{SocketAddr, TcpListener},
        sync::{
            Arc, Mutex,
            atomic::{AtomicBool, Ordering},
        },
        thread,
    };

    const SUB: &str = "synthetic-owner-task2b3";
    const ID: &str = "aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee";
    const SECRET: &str = "PRODUCT_CANARY_task2b3_opaque";

    #[derive(Default)]
    struct Remote {
        requests: Vec<(String, String, Value)>,
        receipts: std::collections::BTreeMap<String, Value>,
        generation: u64,
        drop_reply: bool,
        forbidden: bool,
        unavailable: bool,
        wrong_subject: bool,
        wrong_owner: bool,
        gone: bool,
        last_response: Value,
        oauth_requests: usize,
    }
    struct Server {
        addr: SocketAddr,
        state: Arc<Mutex<Remote>>,
        stop: Arc<AtomicBool>,
        join: Option<thread::JoinHandle<()>>,
        pause: Arc<AtomicBool>,
        waiting: Arc<AtomicBool>,
    }
    impl Server {
        fn new() -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            listener.set_nonblocking(true).unwrap();
            let addr = listener.local_addr().unwrap();
            let state = Arc::new(Mutex::new(Remote::default()));
            let stop = Arc::new(AtomicBool::new(false));
            let s = state.clone();
            let stopping = stop.clone();
            let pause = Arc::new(AtomicBool::new(false));
            let waiting = Arc::new(AtomicBool::new(false));
            let pause_bg = pause.clone();
            let waiting_bg = waiting.clone();
            let join = thread::spawn(move || {
                while !stopping.load(Ordering::Relaxed) {
                    let Ok((mut stream, _)) = listener.accept() else {
                        thread::sleep(std::time::Duration::from_millis(2));
                        continue;
                    };
                    stream
                        .set_read_timeout(Some(std::time::Duration::from_secs(5)))
                        .unwrap();
                    let mut bytes = Vec::new();
                    let mut buf = [0; 2048];
                    let (end, len) = loop {
                        let n = stream.read(&mut buf).unwrap();
                        if n == 0 {
                            panic!("incomplete request");
                        }
                        bytes.extend_from_slice(&buf[..n]);
                        if let Some(end) = bytes.windows(4).position(|x| x == b"\r\n\r\n") {
                            let head = String::from_utf8_lossy(&bytes[..end]);
                            let len = head
                                .lines()
                                .find_map(|x| {
                                    x.to_lowercase()
                                        .strip_prefix("content-length: ")
                                        .map(str::to_owned)
                                })
                                .map(|s| s.parse::<usize>().unwrap())
                                .unwrap_or(0);
                            if bytes.len() >= end + 4 + len {
                                break (end, len);
                            }
                        }
                    };
                    let head = String::from_utf8_lossy(&bytes[..end]);
                    let path = head
                        .lines()
                        .next()
                        .unwrap()
                        .split_whitespace()
                        .nth(1)
                        .unwrap();
                    let mut remote = s.lock().unwrap();
                    let (status, value) = if path == "/oauth2/token" {
                        remote.oauth_requests += 1;
                        let form = String::from_utf8_lossy(&bytes[end + 4..end + 4 + len]);
                        assert!(form.contains("client_id=gleanit-runtime"));
                        assert!(form.contains("redirect_uri=xyz.causally.gleanit%3A%2F%2Fauth"));
                        let scopes = if form.contains("code=owner") {
                            vec!["openid"]
                        } else if form.contains("code=structure") {
                            vec!["sayit.cursor.write", "sayit.records.read"]
                        } else if form.contains("code=feedback") {
                            vec!["jellit.feedback.write"]
                        } else {
                            vec!["jellit.behavior.read"]
                        };
                        use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
                        let subject = if remote.wrong_subject {
                            "other-subject"
                        } else {
                            SUB
                        };
                        let claims =
                            json!({"sub":subject,"client_id":"gleanit-runtime","scp":scopes});
                        (
                            200,
                            json!({"access_token": format!("ACCESS_CANARY.{}.signature", URL_SAFE_NO_PAD.encode(claims.to_string())), "token_type":"Bearer"}),
                        )
                    } else if path == "/userinfo" {
                        (
                            200,
                            json!({"sub":if remote.wrong_owner { "wrong-owner" } else { SUB }}),
                        )
                    } else {
                        let key = head
                            .lines()
                            .find_map(|x| x.strip_prefix("idempotency-key: "))
                            .unwrap()
                            .to_owned();
                        let body = if len == 0 {
                            Value::Null
                        } else {
                            serde_json::from_slice(&bytes[end + 4..end + 4 + len]).unwrap()
                        };
                        assert!(head.contains("authorization: Bearer ACCESS_CANARY."));
                        remote
                            .requests
                            .push((path.into(), key.clone(), body.clone()));
                        if remote.forbidden {
                            (403, json!({"detail":"ACCESS_CANARY_private_error"}))
                        } else if remote.unavailable {
                            (503, json!({"detail":"unavailable"}))
                        } else if remote.gone {
                            (410, json!({"detail":"connection_gone"}))
                        } else {
                            let revoke = head.starts_with("DELETE ");
                            let create = path == "/v1/connections";
                            let response = if let Some(value) = remote.receipts.get(&key) {
                                value.clone()
                            } else {
                                if create {
                                    remote.generation = 1;
                                } else if !revoke {
                                    remote.generation += 1;
                                }
                                let value = if revoke {
                                    json!({"connection_id":remote.last_response["connection_id"],"status":"revoked"})
                                } else {
                                    // JellIt 35626e0a responseBody: exact six fields, expiry in ms.
                                    let mut value = if create {
                                        let id = if remote.last_response.is_null() {
                                            ID.to_owned()
                                        } else {
                                            uuid::Uuid::new_v4().to_string()
                                        };
                                        let mut value = json!({"connection_id":id,"purpose":body["purpose"],"scopes":body["scopes"],"product_token":SECRET});
                                        if body["purpose"] == "gleanit_structure" {
                                            let sub_hash =
                                                quetzalcoatl_crypto::hex_encode(&Sha256::digest(
                                                    format!("sayit-product-sub-v1\0{SUB}"),
                                                ));
                                            let hash = Sha256::digest(format!(
                                                "sayit-gleanit-consumer-v1\0{sub_hash}\0{}\0{id}",
                                                body["agent_id"].as_str().unwrap()
                                            ));
                                            // SayIt e97caf92 productResponse: exact additional three fields.
                                            value["consumer_id"] = json!(format!(
                                                "gsi_{}",
                                                &quetzalcoatl_crypto::hex_encode(&hash)[..40]
                                            ));
                                            value["agent_id"] = body["agent_id"].clone();
                                            value["resource_scope"] =
                                                body["resource_scope"].clone();
                                        }
                                        value
                                    } else {
                                        remote.last_response.clone()
                                    };
                                    value["generation"] = json!(remote.generation);
                                    value["expires_at"] = json!(
                                        time::OffsetDateTime::now_utc().unix_timestamp() * 1000
                                            + 2_592_000_000_i64
                                    );
                                    remote.last_response = value.clone();
                                    value
                                };
                                remote.receipts.insert(key, value.clone());
                                value
                            };
                            if remote.drop_reply {
                                remote.drop_reply = false;
                                continue;
                            }
                            (if create { 201 } else { 200 }, response)
                        }
                    };
                    drop(remote);
                    if path.starts_with("/v1/") && pause_bg.load(Ordering::Relaxed) {
                        waiting_bg.store(true, Ordering::Relaxed);
                        while pause_bg.load(Ordering::Relaxed) && !stopping.load(Ordering::Relaxed)
                        {
                            thread::sleep(std::time::Duration::from_millis(2));
                        }
                    }
                    let body = value.to_string();
                    write!(stream, "HTTP/1.1 {status} Test\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
                }
            });
            Self {
                addr,
                state,
                stop,
                join: Some(join),
                pause,
                waiting,
            }
        }
    }
    impl Drop for Server {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::Relaxed);
            self.join.take().unwrap().join().unwrap();
        }
    }
    fn start(home: &Home, server: &Server) -> (DaemonHandle, IpcClient) {
        let mut config = DaemonConfig::new(home.0.clone());
        config.fabric = None;
        config.product_test_origin = Some(server.addr);
        let daemon = QuetzalcoatlDaemon::start(config).unwrap();
        let client = IpcClient::connect_from_home(&home.0).unwrap().unwrap();
        (daemon, client)
    }
    fn pin(home: &Home, daemon: &DaemonHandle) {
        let keys: Value =
            serde_json::from_slice(&fs::read(home.0.join("identity/keys.json")).unwrap()).unwrap();
        let root = AccountRootKey::from_bytes(
            hex_decode_fixed::<32>("root", keys["root_key_hex"].as_str().unwrap()).unwrap(),
        );
        LocalPins::at(&home.0)
            .confirm(
                &Sha256::digest(SUB).into(),
                daemon.runtime_info().agent_id,
                &root.verifying_key_bytes().unwrap(),
                &Checkpoint::default(),
            )
            .unwrap();
    }
    fn call(client: &IpcClient, command: Value) -> Value {
        call_for(client, "behavior", command)
    }
    fn call_for(client: &IpcClient, purpose: &str, command: Value) -> Value {
        serde_json::to_value(
            client
                .call(&request(json!({"purpose":purpose, "command":command})))
                .unwrap(),
        )
        .unwrap()
    }
    fn begin(client: &IpcClient, kind: &str) -> Value {
        let v = call(client, json!({"action":"begin", "kind":kind}));
        assert_eq!(v["kind"], "product_connection", "{v}");
        v["data"]["operation"].clone()
    }
    fn authorize(client: &IpcClient, operation: Value) -> Value {
        call(
            client,
            json!({"action":"authorize", "operation":operation,"owner":{"code":"owner","verifier":"VERIFIER_CANARY_task2b3"},"grant":{"code":"business","verifier":"VERIFIER_CANARY_task2b3"}}),
        )
    }
    fn status(client: &IpcClient) -> Value {
        call(client, json!({"action":"status"}))["data"].clone()
    }

    fn cancel(client: &IpcClient, operation: Value) -> Value {
        call(client, json!({"action":"cancel", "operation":operation}))
    }

    #[test]
    fn headless_cli_can_cancel_unsent_typo_correct_scope_and_authorize_after_restart() {
        let home = Home::new();
        let server = Server::new();
        let (mut daemon, client) = start(&home, &server);
        pin(&home, &daemon);
        let cli = |args: &[&str]| {
            std::process::Command::new(env!("CARGO_BIN_EXE_qz"))
                .args(args)
                .arg("--home")
                .arg(&home.0)
                .env("QZ_NO_BROWSER", "1")
                .output()
                .unwrap()
        };
        let blocked = cli(&["sayit", "connect", "--projects", "project-typo"]);
        assert!(!blocked.status.success());
        assert!(String::from_utf8_lossy(&blocked.stderr).contains("交互被阻塞"));
        let first =
            call_for(&client, "glean_it_structure", json!({"action":"status"}))["data"].clone();
        assert_eq!(first["target_attempt"], "not_attempted");
        assert_eq!(first["cancellable"], true);
        let changed = cli(&["sayit", "connect", "--projects", "project-correct"]);
        assert!(!changed.status.success());
        assert_eq!(
            call_for(&client, "glean_it_structure", json!({"action":"status"}))["data"],
            first
        );
        daemon.shutdown().unwrap();
        let (mut daemon, client) = start(&home, &server);
        let cancelled = cli(&["sayit", "cancel"]);
        assert!(
            cancelled.status.success(),
            "{}",
            String::from_utf8_lossy(&cancelled.stderr)
        );
        let cancelled: Value = serde_json::from_slice(&cancelled.stdout).unwrap();
        assert_eq!(cancelled["state"], "cancelled");
        assert_eq!(cancelled["operation"], first["operation"]);
        assert_eq!(server.state.lock().unwrap().oauth_requests, 0);
        assert!(server.state.lock().unwrap().requests.is_empty());
        assert!(
            !cli(&["sayit", "connect", "--projects", "project-correct"])
                .status
                .success()
        );
        let corrected =
            call_for(&client, "glean_it_structure", json!({"action":"status"}))["data"].clone();
        assert_ne!(corrected["operation"]["key"], first["operation"]["key"]);
        assert_eq!(
            corrected["operation"]["local_id"],
            first["operation"]["local_id"]
        );
        assert_eq!(
            corrected["resource_scope"],
            json!({"project_ids":["project-correct"]})
        );
        assert_eq!(
            call_for(
                &client,
                "glean_it_structure",
                json!({"action":"cancel","operation":first["operation"]})
            )["kind"],
            "error",
            "stale cancellation cannot cancel the corrected intent"
        );
        daemon.shutdown().unwrap();
        let (mut daemon, client) = start(&home, &server);
        assert_eq!(
            call_for(&client, "glean_it_structure", json!({"action":"status"}))["data"],
            corrected
        );
        let accepted = call_for(
            &client,
            "glean_it_structure",
            json!({"action":"authorize","operation":corrected["operation"],"owner":{"code":"owner","verifier":"VERIFIER_CANARY_task2b3"},"grant":{"code":"structure","verifier":"VERIFIER_CANARY_task2b3"}}),
        );
        assert_eq!(accepted["data"]["generation"], 1, "{accepted}");
        assert_eq!(server.state.lock().unwrap().requests.len(), 1);
        assert_eq!(
            server.state.lock().unwrap().requests[0].2["resource_scope"],
            corrected["resource_scope"]
        );
        daemon.shutdown().unwrap();
        scan_canaries(&home.0);
    }

    #[test]
    fn target_attempt_marker_failure_sends_zero_target_requests_and_remains_cancellable() {
        let home = Home::new();
        let server = Server::new();
        let (mut daemon, client) = start(&home, &server);
        pin(&home, &daemon);
        let op = begin(&client, "connect");
        let before = rows(&home);
        let db = rusqlite::Connection::open(home.0.join("spine/spine.sqlite")).unwrap();
        db.execute_batch("CREATE TRIGGER fail_attempt BEFORE UPDATE ON private_blobs WHEN NEW.blob_key LIKE 'product-connection/%' BEGIN SELECT RAISE(ABORT,'attempt marker fault'); END;").unwrap();
        assert_eq!(authorize(&client, op.clone())["kind"], "error");
        assert_eq!(rows(&home), before);
        assert!(server.state.lock().unwrap().requests.is_empty());
        assert_eq!(server.state.lock().unwrap().oauth_requests, 2);
        assert_eq!(status(&client)["target_attempt"], "not_attempted");
        assert_eq!(cancel(&client, op.clone())["kind"], "error");
        assert_eq!(
            rows(&home),
            before,
            "failed cancellation must not replace the original intent"
        );
        db.execute_batch("DROP TRIGGER fail_attempt").unwrap();
        assert_eq!(cancel(&client, op)["data"]["state"], "cancelled");
        daemon.shutdown().unwrap();
    }

    #[test]
    fn unknown_target_outcome_then_forbidden_cannot_cancel_or_replace_intent() {
        let home = Home::new();
        let server = Server::new();
        let (mut daemon, client) = start(&home, &server);
        pin(&home, &daemon);
        let op = begin(&client, "connect");
        server.state.lock().unwrap().drop_reply = true;
        assert_eq!(authorize(&client, op.clone())["kind"], "error");
        assert_eq!(status(&client)["target_attempt"], "may_have_reached_target");
        assert_eq!(cancel(&client, op.clone())["kind"], "error");
        daemon.shutdown().unwrap();
        let (mut daemon, client) = start(&home, &server);
        server.state.lock().unwrap().forbidden = true;
        assert_eq!(authorize(&client, op.clone())["kind"], "error");
        assert_eq!(cancel(&client, op.clone())["kind"], "error");
        assert_eq!(begin(&client, "connect"), op);
        assert_eq!(
            call(&client, json!({"action":"begin","kind":"disconnect"}))["kind"],
            "error"
        );
        assert_eq!(status(&client)["cancellable"], false);
        server.state.lock().unwrap().forbidden = false;
        assert_eq!(authorize(&client, op)["data"]["generation"], 1);
        assert_eq!(server.state.lock().unwrap().generation, 1);
        daemon.shutdown().unwrap();
    }

    #[test]
    fn unknown_sayit_create_cannot_replace_scope_or_key_after_restart() {
        let home = Home::new();
        let server = Server::new();
        let (mut daemon, client) = start(&home, &server);
        pin(&home, &daemon);
        let create = json!({"action":"begin","kind":"connect","resource_scope":{"project_ids":["project-a"]}});
        let op =
            call_for(&client, "glean_it_structure", create.clone())["data"]["operation"].clone();
        let proof = json!({"action":"authorize","operation":op,"owner":{"code":"owner","verifier":"VERIFIER_CANARY_task2b3"},"grant":{"code":"structure","verifier":"VERIFIER_CANARY_task2b3"}});
        server.state.lock().unwrap().drop_reply = true;
        assert_eq!(
            call_for(&client, "glean_it_structure", proof.clone())["kind"],
            "error"
        );
        daemon.shutdown().unwrap();
        let (mut daemon, client) = start(&home, &server);
        let before = rows(&home);
        assert_eq!(
            call_for(
                &client,
                "glean_it_structure",
                json!({"action":"cancel","operation":op})
            )["kind"],
            "error"
        );
        assert_eq!(
            call_for(
                &client,
                "glean_it_structure",
                json!({"action":"begin","kind":"connect","resource_scope":{"project_ids":["project-b"]}})
            )["kind"],
            "error"
        );
        assert_eq!(
            call_for(&client, "glean_it_structure", create)["data"]["operation"],
            op
        );
        assert_eq!(rows(&home), before);
        assert_eq!(
            call_for(&client, "glean_it_structure", proof)["data"]["generation"],
            1
        );
        let remote = server.state.lock().unwrap();
        assert_eq!(remote.requests.len(), 2);
        assert_eq!(
            remote.requests[0], remote.requests[1],
            "recovery must use the same path, key and exact project scope"
        );
        assert_eq!(remote.generation, 1);
        drop(remote);
        daemon.shutdown().unwrap();
    }

    #[test]
    fn target_commit_response_loss_restarts_with_the_same_key_then_rotates_and_revokes() {
        let home = Home::new();
        let server = Server::new();
        let (mut daemon, client) = start(&home, &server);
        pin(&home, &daemon);
        let operation = begin(&client, "connect");
        server.state.lock().unwrap().drop_reply = true;
        let lost = authorize(&client, operation.clone());
        assert_eq!(lost["kind"], "error");
        assert_eq!(status(&client)["state"], "pending");
        daemon.shutdown().unwrap();
        let (mut daemon, client) = start(&home, &server);
        assert_eq!(begin(&client, "connect"), operation);
        let accepted = authorize(&client, operation);
        assert_eq!(accepted["data"]["generation"], 1, "{accepted}");
        assert_eq!(server.state.lock().unwrap().generation, 1);
        let rotation = begin(&client, "reauthorize");
        assert_eq!(status(&client)["state"], "pending");
        assert_eq!(authorize(&client, rotation)["data"]["generation"], 2);
        let revoke = begin(&client, "disconnect");
        server.state.lock().unwrap().drop_reply = true;
        assert_eq!(authorize(&client, revoke.clone())["kind"], "error");
        daemon.shutdown().unwrap();
        let (mut daemon, client) = start(&home, &server);
        assert_eq!(status(&client)["state"], "pending_revoke");
        assert_eq!(begin(&client, "disconnect"), revoke);
        assert_eq!(authorize(&client, revoke)["data"]["state"], "revoked");
        daemon.shutdown().unwrap();
        let db = rusqlite::Connection::open(home.0.join("spine/spine.sqlite")).unwrap();
        let count: i64 = db
            .query_row(
                "SELECT count(*) FROM private_blobs WHERE blob_key LIKE 'product-token/%'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(count, 0);
        for (_, _, body) in &server.state.lock().unwrap().requests {
            if !body.is_null() {
                assert_eq!(
                    body,
                    &json!({"schema_version":"product.connection.v1","purpose":"behavior","scopes":["jellit.behavior.read"]})
                );
            }
        }
    }

    #[test]
    fn wrong_grant_subject_or_operation_binding_never_reaches_target() {
        let home = Home::new();
        let server = Server::new();
        let (mut daemon, client) = start(&home, &server);
        pin(&home, &daemon);
        let operation = begin(&client, "connect");
        let mut wrong = operation.clone();
        wrong["agent_id"] = json!(uuid::Uuid::new_v4());
        assert_eq!(authorize(&client, wrong)["kind"], "error");
        server.state.lock().unwrap().wrong_subject = true;
        assert_eq!(authorize(&client, operation.clone())["kind"], "error");
        {
            let mut remote = server.state.lock().unwrap();
            remote.wrong_subject = false;
            remote.wrong_owner = true;
            remote.oauth_requests = 0;
        }
        assert_eq!(authorize(&client, operation)["kind"], "error");
        assert_eq!(
            server.state.lock().unwrap().oauth_requests,
            1,
            "a mismatched /userinfo owner must stop before business code redemption"
        );
        assert!(server.state.lock().unwrap().requests.is_empty());
        daemon.shutdown().unwrap();
    }

    fn rows(home: &Home) -> Vec<(String, String)> {
        let db = rusqlite::Connection::open(home.0.join("spine/spine.sqlite")).unwrap();
        db.prepare("SELECT blob_key,payload_json FROM private_blobs WHERE blob_key LIKE 'product-%' ORDER BY blob_key").unwrap().query_map([], |r| Ok((r.get(0)?, r.get(1)?))).unwrap().map(Result::unwrap).collect()
    }

    fn opened_record(home: &Home) -> Value {
        let keys: Value =
            serde_json::from_slice(&fs::read(home.0.join("identity/keys.json")).unwrap()).unwrap();
        let identity: Value = serde_json::from_slice(
            &fs::read(home.0.join("identity/sovereign_state.json")).unwrap(),
        )
        .unwrap();
        let device = quetzalcoatl_crypto::DeviceIdentity::from_seeds(
            identity["device_id"].as_str().unwrap().parse().unwrap(),
            hex_decode_fixed::<32>("ed", keys["ed25519_seed_hex"].as_str().unwrap()).unwrap(),
            hex_decode_fixed::<32>("xwing", keys["xwing_seed_hex"].as_str().unwrap()).unwrap(),
        )
        .unwrap();
        let (name, payload) = rows(home)
            .into_iter()
            .find(|(k, _)| k.starts_with("product-connection/"))
            .unwrap();
        let sealed = serde_json::from_str(&payload).unwrap();
        let bytes = quetzalcoatl_crypto::open_for_device(
            identity["agent_id"].as_str().unwrap().parse().unwrap(),
            &device,
            &name,
            &sealed,
        )
        .unwrap();
        serde_json::from_slice(&bytes).unwrap()
    }

    fn assert_only_attempt_advanced(home: &Home, before: &[(String, String)], mut intent: Value) {
        let tokens = |rows: &[(String, String)]| {
            rows.iter()
                .filter(|(key, _)| key.starts_with("product-token/"))
                .cloned()
                .collect::<Vec<_>>()
        };
        assert_eq!(
            tokens(&rows(home)),
            tokens(before),
            "vault value and manifest must remain byte-identical"
        );
        intent["target_attempt"] = json!("may_have_reached_target");
        assert_eq!(
            opened_record(home),
            intent,
            "only the durable attempt marker may advance; expected tuple, phase, key, prior and scope must not change"
        );
    }

    #[test]
    fn completion_keeps_immutable_prior_intent_separate_from_new_expected_tuple() {
        let home = Home::new();
        let server = Server::new();
        let (mut daemon, client) = start(&home, &server);
        pin(&home, &daemon);
        let create = begin(&client, "connect");
        assert_eq!(authorize(&client, create)["data"]["generation"], 1);
        let rotate = begin(&client, "reauthorize");
        let pending = opened_record(&home);
        assert_eq!(pending["prior_metadata"]["generation"], 1);
        assert_eq!(authorize(&client, rotate)["data"]["generation"], 2);
        let completed = opened_record(&home);
        assert_eq!(completed["prior_metadata"], pending["prior_metadata"]);
        assert_eq!(completed["metadata"]["generation"], 2);
        assert_eq!(completed["binding"], pending["binding"]);
        daemon.shutdown().unwrap();
    }

    #[test]
    fn failed_publication_is_atomic_and_restart_replays_original_intent() {
        for kind in ["connect", "reauthorize"] {
            let home = Home::new();
            let server = Server::new();
            let (mut daemon, client) = start(&home, &server);
            pin(&home, &daemon);
            if kind == "reauthorize" {
                let op = begin(&client, "connect");
                assert_eq!(authorize(&client, op)["data"]["generation"], 1);
            }
            let op = begin(&client, kind);
            let before = rows(&home);
            let intent = opened_record(&home);
            let db = rusqlite::Connection::open(home.0.join("spine/spine.sqlite")).unwrap();
            let generation = if kind == "connect" { 1 } else { 2 };
            db.execute_batch(&format!("CREATE TRIGGER fail_metadata BEFORE UPDATE ON private_blobs WHEN NEW.blob_key LIKE 'product-connection/%' AND EXISTS(SELECT 1 FROM private_blobs WHERE blob_key LIKE 'product-token/v1/value/%/{generation}') BEGIN SELECT RAISE(ABORT, 'publication fault'); END;")).unwrap();
            assert_eq!(authorize(&client, op.clone())["kind"], "error");
            assert_only_attempt_advanced(&home, &before, intent);
            assert_eq!(status(&client)["state"], "pending");
            daemon.shutdown().unwrap();
            db.execute_batch("DROP TRIGGER fail_metadata").unwrap();
            drop(db);
            let (mut daemon, client) = start(&home, &server);
            assert_eq!(begin(&client, kind), op);
            let response = authorize(&client, op);
            assert_eq!(
                response["data"]["generation"],
                if kind == "connect" { 1 } else { 2 }
            );
            let captured = &server.state.lock().unwrap().requests;
            assert_eq!(
                captured[captured.len() - 1].1,
                captured[captured.len() - 2].1
            );
            daemon.shutdown().unwrap();
        }
    }

    #[test]
    fn target_authentication_failure_preserves_data_and_never_publishes_decoded_claims() {
        let home = Home::new();
        let server = Server::new();
        let (mut daemon, client) = start(&home, &server);
        pin(&home, &daemon);
        let op = begin(&client, "connect");
        let before = rows(&home);
        let intent = opened_record(&home);
        server.state.lock().unwrap().forbidden = true;
        let response = authorize(&client, op.clone());
        assert_eq!(response["kind"], "error");
        assert!(!response.to_string().contains("ACCESS_CANARY"));
        assert_only_attempt_advanced(&home, &before, intent);
        assert_eq!(
            cancel(&client, op.clone())["kind"],
            "error",
            "an HTTP status alone is not proof that the intent never reached the target"
        );
        assert_eq!(begin(&client, "connect"), op);
        assert_eq!(server.state.lock().unwrap().requests.len(), 1);
        daemon.shutdown().unwrap();
    }

    #[test]
    fn all_purposes_use_their_real_producer_envelopes_and_fresh_create_after_revoke() {
        for purpose in ["glean_it_structure", "behavior", "feedback"] {
            let home = Home::new();
            let server = Server::new();
            let (mut daemon, client) = start(&home, &server);
            pin(&home, &daemon);
            let resource = if purpose == "glean_it_structure" {
                json!({"project_ids":["project-a","project-b"]})
            } else {
                Value::Null
            };
            let started = call_for(
                &client,
                purpose,
                json!({"action":"begin","kind":"connect","resource_scope":resource}),
            );
            assert_eq!(started["kind"], "product_connection", "{started}");
            let local = started["data"]["operation"]["local_id"].clone();
            // Stand-ins for payload rows owned by the not-yet-connected puller. The
            // management path must not discover, rewrite or clear their cursor/data.
            let payload =
                json!({"local_id":local,"cursor":42,"ledger":["one","two"],"projections":["p"]})
                    .to_string();
            fs::create_dir_all(home.0.join("source-data")).unwrap();
            fs::write(home.0.join("source-data/projection.json"), &payload).unwrap();
            let grant = match purpose {
                "glean_it_structure" => "structure",
                "feedback" => "feedback",
                _ => "business",
            };
            let finish = |operation| {
                call_for(
                    &client,
                    purpose,
                    json!({"action":"authorize","operation":operation,"owner":{"code":"owner","verifier":"VERIFIER_CANARY_task2b3"},"grant":{"code":grant,"verifier":"VERIFIER_CANARY_task2b3"}}),
                )
            };
            let first = finish(started["data"]["operation"].clone());
            assert_eq!(first["data"]["generation"], 1, "{first}");
            let revoke = call_for(
                &client,
                purpose,
                json!({"action":"begin","kind":"disconnect"}),
            );
            assert_eq!(
                finish(revoke["data"]["operation"].clone())["data"]["state"],
                "revoked"
            );
            let rotate = call_for(
                &client,
                purpose,
                json!({"action":"begin","kind":"reauthorize"}),
            );
            assert_eq!(
                rotate["kind"], "error",
                "revoked connections cannot be rotated back to life"
            );
            let fresh = call_for(
                &client,
                purpose,
                json!({"action":"begin","kind":"connect","resource_scope":resource}),
            );
            let created = finish(fresh["data"]["operation"].clone());
            assert_eq!(created["data"]["generation"], 1, "{created}");
            assert_ne!(
                created["data"]["connection_id"],
                first["data"]["connection_id"]
            );
            assert_eq!(created["data"]["operation"]["local_id"], local);
            assert_eq!(
                fs::read_to_string(home.0.join("source-data/projection.json")).unwrap(),
                payload
            );
            daemon.shutdown().unwrap();
        }
    }

    #[test]
    fn ambiguous_pin_wrong_root_and_changed_owner_fail_closed() {
        for mutation in ["root", "owner", "ambiguous"] {
            let home = Home::new();
            let server = Server::new();
            let (mut daemon, client) = start(&home, &server);
            pin(&home, &daemon);
            let op = begin(&client, "connect");
            let before = rows(&home);
            let db =
                rusqlite::Connection::open(home.0.join("fabric/registry-trust.sqlite3")).unwrap();
            match mutation {
                "root" => {
                    db.execute("UPDATE pins SET root=?", ["00".repeat(32)])
                        .unwrap();
                }
                "owner" => {
                    db.execute("UPDATE pins SET sub=?", ["11".repeat(32)])
                        .unwrap();
                }
                _ => {
                    db.execute(
                        "INSERT INTO pins SELECT ?,agent,root,height,tip FROM pins",
                        ["22".repeat(32)],
                    )
                    .unwrap();
                }
            }
            assert_eq!(authorize(&client, op.clone())["kind"], "error");
            assert_eq!(cancel(&client, op)["kind"], "error");
            assert_eq!(rows(&home), before);
            assert_eq!(server.state.lock().unwrap().oauth_requests, 0);
            assert!(server.state.lock().unwrap().requests.is_empty());
            daemon.shutdown().unwrap();
        }
    }

    #[test]
    fn confirmed_gone_cleans_exact_family_and_allows_explicit_fresh_create() {
        let home = Home::new();
        let server = Server::new();
        let (mut daemon, client) = start(&home, &server);
        pin(&home, &daemon);
        let op = begin(&client, "connect");
        assert_eq!(authorize(&client, op)["data"]["generation"], 1);
        let rotate = begin(&client, "reauthorize");
        server.state.lock().unwrap().gone = true;
        assert_eq!(authorize(&client, rotate)["data"]["state"], "revoked");
        assert!(
            rows(&home)
                .iter()
                .all(|(key, _)| !key.starts_with("product-token/"))
        );
        server.state.lock().unwrap().gone = false;
        let create = begin(&client, "connect");
        assert_eq!(authorize(&client, create)["data"]["generation"], 1);
        daemon.shutdown().unwrap();
    }

    #[test]
    fn disconnect_offline_then_cleanup_failure_never_reactivates_credentials() {
        let home = Home::new();
        let server = Server::new();
        let (mut daemon, client) = start(&home, &server);
        pin(&home, &daemon);
        let op = begin(&client, "connect");
        assert_eq!(authorize(&client, op)["data"]["state"], "active");
        let revoke = begin(&client, "disconnect");
        server.state.lock().unwrap().unavailable = true;
        assert_eq!(authorize(&client, revoke.clone())["kind"], "error");
        daemon.shutdown().unwrap();
        let (mut daemon, client) = start(&home, &server);
        assert_eq!(status(&client)["state"], "pending_revoke");
        assert_eq!(begin(&client, "disconnect"), revoke);
        server.state.lock().unwrap().unavailable = false;
        let db = rusqlite::Connection::open(home.0.join("spine/spine.sqlite")).unwrap();
        db.execute_batch("CREATE TRIGGER fail_cleanup BEFORE DELETE ON private_blobs WHEN OLD.blob_key LIKE 'product-token/%' BEGIN SELECT RAISE(ABORT,'cleanup fault'); END;").unwrap();
        assert_eq!(authorize(&client, revoke)["kind"], "error");
        assert_eq!(
            status(&client)["state"],
            "revocation_confirmed_cleanup_pending"
        );
        let count = server.state.lock().unwrap().requests.len();
        daemon.shutdown().unwrap();
        db.execute_batch("DROP TRIGGER fail_cleanup").unwrap();
        drop(db);
        let (mut daemon, client) = start(&home, &server);
        assert_eq!(
            call(&client, json!({"action":"begin","kind":"disconnect"}))["data"]["state"],
            "revoked"
        );
        assert_eq!(
            server.state.lock().unwrap().requests.len(),
            count,
            "confirmed cleanup requires no new authorization or target request"
        );
        assert!(
            rows(&home)
                .iter()
                .all(|(key, _)| !key.starts_with("product-token/"))
        );
        daemon.shutdown().unwrap();
    }

    #[test]
    fn network_io_releases_state_lock_but_gates_operations_and_rechecks_pin_before_publish() {
        let home = Home::new();
        let server = Server::new();
        let (mut daemon, client) = start(&home, &server);
        pin(&home, &daemon);
        let op = begin(&client, "connect");
        let before = rows(&home);
        let intent = opened_record(&home);
        server.pause.store(true, Ordering::Relaxed);
        let other = IpcClient::connect_from_home(&home.0).unwrap().unwrap();
        let copied = op.clone();
        let pending = thread::spawn(move || authorize(&other, copied));
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !server.waiting.load(Ordering::Relaxed) {
            assert!(std::time::Instant::now() < deadline);
            thread::sleep(std::time::Duration::from_millis(2));
        }
        let immediate = IpcClient::from_home_unprobed(&home.0)
            .unwrap()
            .with_timeout(std::time::Duration::from_millis(500));
        assert!(matches!(
            immediate.call(&IpcRequest::Status).unwrap(),
            IpcResponse::Status(_)
        ));
        assert_eq!(status(&immediate)["state"], "pending");
        assert_eq!(authorize(&immediate, op.clone())["kind"], "error");
        assert_eq!(cancel(&immediate, op)["kind"], "error");
        assert_eq!(
            server.state.lock().unwrap().oauth_requests,
            2,
            "competing operation cannot redeem another grant"
        );
        let db = rusqlite::Connection::open(home.0.join("fabric/registry-trust.sqlite3")).unwrap();
        db.execute("UPDATE pins SET sub=?", ["11".repeat(32)])
            .unwrap();
        server.pause.store(false, Ordering::Relaxed);
        assert_eq!(pending.join().unwrap()["kind"], "error");
        assert_only_attempt_advanced(&home, &before, intent);
        daemon.shutdown().unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn actual_cli_browser_handoff_hidden_callback_deny_accept_status_restart() {
        let home = Home::new();
        let server = Server::new();
        let (mut daemon, client) = start(&home, &server);
        pin(&home, &daemon);
        let script = r#"
import os,sys,socket,subprocess,pty,select,time,json,urllib.parse,termios
root,binary,home=sys.argv[1:]
os.mkdir(root+'/bin')
opener='''#!/usr/bin/python3
import sys,socket,urllib.parse,os
u=urllib.parse.urlsplit(sys.argv[1])
assert u.hostname=='127.0.0.1' and u.path.startswith('/authorize/')
assert 'state' not in sys.argv[1] and 'code' not in sys.argv[1]
s=socket.create_connection((u.hostname,u.port))
s.sendall(('GET '+u.path+' HTTP/1.1\\r\\nHost: '+u.netloc+'\\r\\nConnection: close\\r\\n\\r\\n').encode())
data=b''
while True:
 b=s.recv(4096)
 if not b: break
 data+=b
s.close()
location=[x for x in data.decode().split('\\r\\n') if x.startswith('Location: ')][0][10:]
c=socket.socket(socket.AF_UNIX)
c.connect(os.environ['CALLBACK_SOCKET'])
c.sendall(location.encode()); c.close()
'''
with open(root+'/bin/xdg-open','w') as f:f.write(opener)
os.chmod(root+'/bin/xdg-open',0o700)
listener=socket.socket(socket.AF_UNIX); listener.bind(root+'/cb'); listener.listen()
env=dict(os.environ,PATH=root+'/bin:'+os.environ['PATH'],DISPLAY=':synthetic',CALLBACK_SOCKET=root+'/cb')
env.pop('QZ_NO_BROWSER',None)
captures=[]; secrets=[]; cancelled_key=None
for deny in [True,False]:
 master,slave=pty.openpty()
 # rpassword reads /dev/tty: make the pty the child's controlling terminal.
 def setup():
  import fcntl
  os.setsid(); fcntl.ioctl(slave,termios.TIOCSCTTY,0)
 p=subprocess.Popen([binary,'jellit','connect','--purpose','behavior','--home',home],stdin=slave,stdout=slave,stderr=slave,env=env,preexec_fn=setup,close_fds=True)
 output=b''; callback=None; handled=0; prompt_count=0; deadline=time.monotonic()+20
 try:
  while p.poll() is None and time.monotonic()<deadline:
   ready,_,_=select.select([master,listener],[],[],0.1)
   if listener in ready:
    conn,_=listener.accept(); raw=b''
    while True:
     b=conn.recv(4096)
     if not b:break
     raw+=b
    conn.close()
    u=urllib.parse.urlsplit(raw.decode()); q=urllib.parse.parse_qs(u.query)
    assert q['client_id']==['gleanit-runtime'] and q['redirect_uri']==['xyz.causally.gleanit://auth']
    assert q['scope']==(['openid'] if handled==0 else ['jellit.behavior.read'])
    assert 'audience' not in q and 'offline_access' not in q['scope'][0]
    state=q['state'][0]; secrets.append(state.encode())
    callback='xyz.causally.gleanit://auth?state='+state+('&error=access_denied' if deny else '&code='+('owner' if handled==0 else 'business'))
    handled+=1
   if master in ready:
    try: output+=os.read(master,65536)
    except OSError:pass
   count=output.count('回调地址：'.encode())
   if callback and count>prompt_count:
    assert not termios.tcgetattr(slave)[3] & termios.ECHO, 'callback input must not echo'
    secrets.append(callback.encode()); os.write(master,callback.encode()+b'\n'); callback=None; prompt_count=count
  assert p.poll() is not None,'CLI stalled'
  while select.select([master],[],[],0)[0]:
   try:
    b=os.read(master,65536)
    if not b:break
    output+=b
   except OSError:break
  assert (p.returncode!=0) if deny else (p.returncode==0),output.decode()
  assert handled==(1 if deny else 2)
  captures.append(output)
  if deny:
   current=subprocess.run([binary,'jellit','status','--purpose','behavior','--home',home],capture_output=True,env=env)
   pending=json.loads(current.stdout)
   assert pending['cancellable'] and pending['target_attempt']=='not_attempted'
   cancelled_key=pending['operation']['key']
   cancelled=subprocess.run([binary,'jellit','cancel','--purpose','behavior','--home',home],capture_output=True,env=env)
   assert cancelled.returncode==0 and json.loads(cancelled.stdout)['state']=='cancelled'
   captures.extend([current.stdout,current.stderr,cancelled.stdout,cancelled.stderr])
 finally:
  if p.poll() is None:p.kill();p.wait()
  os.close(master);os.close(slave)
result=subprocess.run([binary,'jellit','status','--purpose','behavior','--home',home],capture_output=True,env=env)
assert result.returncode==0
value=json.loads(result.stdout); assert value['generation']==1 and value['state']=='active'
assert value['operation']['key']!=cancelled_key
captures.extend([result.stdout,result.stderr])
all_output=b''.join(captures)
for secret in secrets+[b'ACCESS_CANARY',b'PRODUCT_CANARY',b'VERIFIER_CANARY']:
 assert secret not in all_output,'secret leaked to CLI output'
with open(root+'/cli.log','wb') as f:f.write(all_output)
print('CLI deny/accept/status: hidden callback, fixed scope, output canaries absent')
"#;
        let temp = Home::new();
        let output = std::process::Command::new("python3")
            .arg("-c")
            .arg(script)
            .arg(&temp.0)
            .arg(env!("CARGO_BIN_EXE_qz"))
            .arg(&home.0)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(String::from_utf8_lossy(&output.stdout).contains("CLI deny/accept/status"));
        assert_eq!(status(&client)["generation"], 1);
        assert_eq!(server.state.lock().unwrap().requests.len(), 1);
        daemon.shutdown().unwrap();
        let (mut daemon, client) = start(&home, &server);
        assert_eq!(status(&client)["generation"], 1);
        daemon.shutdown().unwrap();
        scan_canaries(&home.0);
        scan_canaries(&temp.0);
    }

    fn scan_canaries(path: &std::path::Path) {
        for entry in fs::read_dir(path).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                scan_canaries(&path);
            } else if path.is_file() {
                let bytes = fs::read(&path).unwrap();
                for secret in [SECRET, "ACCESS_CANARY", "VERIFIER_CANARY_task2b3"] {
                    assert!(
                        !bytes.windows(secret.len()).any(|v| v == secret.as_bytes()),
                        "plaintext in {}",
                        path.display()
                    );
                }
            }
        }
    }

    #[test]
    fn process_fixture_only_accepts_loopback_endpoints() {
        use quetzalcoatl_fabric::{jellit::BehaviorClient, product_connections::Client};
        let remote = "192.0.2.1:8080".parse().unwrap();
        assert!(Client::for_loopback(remote).is_err());
        assert!(BehaviorClient::for_loopback(remote).is_err());
        let Ok(path) = std::env::var("PRODUCT_CHILD_HOME") else {
            return;
        };
        let home = Home(PathBuf::from(path));
        let mut config = DaemonConfig::new(home.0.clone());
        config.fabric = None;
        config.product_test_origin = Some(
            std::env::var("PRODUCT_CHILD_ORIGIN")
                .unwrap()
                .parse()
                .unwrap(),
        );
        let _daemon = QuetzalcoatlDaemon::start(config).unwrap();
        if !home.0.join("fabric/registry-trust.sqlite3").exists() {
            pin(&home, &_daemon);
        }
        fs::write(home.0.join("ready"), b"ready").unwrap();
        loop {
            thread::park();
        }
    }

    #[test]
    fn actual_publication_is_absent_from_recovery_archive_and_ipc_debug() {
        let home = Home::new();
        let server = Server::new();
        let (mut daemon, client) = start(&home, &server);
        pin(&home, &daemon);
        let op = begin(&client, "connect");
        let proof = request(
            json!({"purpose":"behavior","command":{"action":"authorize","operation":op,"owner":{"code":"owner","verifier":"VERIFIER_CANARY_task2b3"},"grant":{"code":"business","verifier":"VERIFIER_CANARY_task2b3"}}}),
        );
        assert!(!format!("{proof:?}").contains("VERIFIER_CANARY"));
        let response = client.call(&proof).unwrap();
        let safe = serde_json::to_string(&response).unwrap() + &format!("{response:?}");
        for canary in [SECRET, "ACCESS_CANARY", "VERIFIER_CANARY_task2b3"] {
            assert!(!safe.contains(canary));
        }
        let sealed = rows(&home);
        assert_eq!(sealed.len(), 3);
        for (_, ciphertext) in &sealed {
            let _: quetzalcoatl_crypto::DeviceSealedSecret =
                serde_json::from_str(ciphertext).unwrap();
        }
        let zip_path = home.0.join("recovery.zip");
        let exported = client
            .call(&IpcRequest::Export {
                zip_path: zip_path.clone(),
                include_sealed_spine: true,
                passphrase: Some("synthetic-export-passphrase".into()),
            })
            .unwrap();
        assert!(
            !matches!(exported, IpcResponse::Error { .. }),
            "{exported:?}"
        );
        let mut archive = zip::ZipArchive::new(fs::File::open(&zip_path).unwrap()).unwrap();
        let mut contents = Vec::new();
        for i in 0..archive.len() {
            let mut entry = archive.by_index(i).unwrap();
            if !entry.is_dir() {
                entry.read_to_end(&mut contents).unwrap();
            }
        }
        assert!(!contents.is_empty());
        for (key, ciphertext) in &sealed {
            for needle in [key, ciphertext] {
                assert!(
                    !contents
                        .windows(needle.len())
                        .any(|v| v == needle.as_bytes())
                );
            }
        }
        for secret in [SECRET, "ACCESS_CANARY", "VERIFIER_CANARY_task2b3"] {
            assert!(
                !contents
                    .windows(secret.len())
                    .any(|v| v == secret.as_bytes())
            );
        }
        drop(archive);
        daemon.shutdown().unwrap();
        scan_canaries(&home.0);
    }

    struct Child(std::process::Child);
    impl Child {
        fn start(home: &Home, server: &Server) -> Self {
            let _ = fs::remove_file(home.0.join("ready"));
            let child = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "lifecycle::process_fixture_only_accepts_loopback_endpoints",
                    "--nocapture",
                ])
                .env("PRODUCT_CHILD_HOME", &home.0)
                .env("PRODUCT_CHILD_ORIGIN", server.addr.to_string())
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped())
                .spawn()
                .unwrap();
            let guard = Self(child);
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
            while !home.0.join("ready").exists() {
                assert!(
                    std::time::Instant::now() < deadline,
                    "child daemon did not become ready"
                );
                thread::sleep(std::time::Duration::from_millis(5));
            }
            guard
        }
        fn kill_and_capture(&mut self) -> Vec<u8> {
            self.0.kill().unwrap();
            self.0.wait().unwrap();
            let mut bytes = Vec::new();
            self.0
                .stdout
                .take()
                .unwrap()
                .read_to_end(&mut bytes)
                .unwrap();
            self.0
                .stderr
                .take()
                .unwrap()
                .read_to_end(&mut bytes)
                .unwrap();
            assert!(!bytes.is_empty());
            bytes
        }
    }
    impl Drop for Child {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    #[test]
    fn process_kill_before_network_during_transaction_and_after_commit_recovers_one_generation() {
        for stage in ["journal", "response_lost", "transaction", "complete"] {
            let home = Home::new();
            let server = Server::new();
            let mut child = Child::start(&home, &server);
            let client = IpcClient::connect_from_home(&home.0).unwrap().unwrap();
            let op = begin(&client, "connect");
            let before = rows(&home);
            let intent = opened_record(&home);
            let db = rusqlite::Connection::open(home.0.join("spine/spine.sqlite")).unwrap();
            db.busy_timeout(std::time::Duration::ZERO).unwrap();
            let mut request_thread = None;
            match stage {
                "journal" => assert!(server.state.lock().unwrap().requests.is_empty()),
                "response_lost" => {
                    server.state.lock().unwrap().drop_reply = true;
                    assert_eq!(authorize(&client, op.clone())["kind"], "error");
                }
                "transaction" => {
                    // This trigger is reached only after value + manifest have been
                    // inserted in the publication transaction. It holds that real
                    // transaction open until the parent sends SIGKILL.
                    db.execute_batch("CREATE TRIGGER hold_publication BEFORE UPDATE ON private_blobs WHEN NEW.blob_key LIKE 'product-connection/%' AND EXISTS(SELECT 1 FROM private_blobs WHERE blob_key LIKE 'product-token/v1/value/%/1') BEGIN SELECT sum(x) FROM (WITH RECURSIVE seq(x) AS (SELECT 1 UNION ALL SELECT x+1 FROM seq WHERE x<1000000000) SELECT x FROM seq); END;").unwrap();
                    let request = request(
                        json!({"purpose":"behavior","command":{"action":"authorize","operation":op,"owner":{"code":"owner","verifier":"VERIFIER_CANARY_task2b3"},"grant":{"code":"business","verifier":"VERIFIER_CANARY_task2b3"}}}),
                    );
                    let other = IpcClient::connect_from_home(&home.0).unwrap().unwrap();
                    request_thread = Some(thread::spawn(move || other.call(&request)));
                    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
                    loop {
                        if !server.state.lock().unwrap().requests.is_empty() {
                            match db.execute_batch("BEGIN IMMEDIATE; ROLLBACK;") {
                                Err(rusqlite::Error::SqliteFailure(error, _))
                                    if error.code == rusqlite::ErrorCode::DatabaseBusy =>
                                {
                                    break;
                                }
                                result => result.unwrap(),
                            }
                        }
                        assert!(
                            std::time::Instant::now() < deadline,
                            "publication transaction never acquired the write lock"
                        );
                        thread::sleep(std::time::Duration::from_millis(2));
                    }
                    assert_only_attempt_advanced(&home, &before, intent.clone());
                }
                _ => assert_eq!(authorize(&client, op.clone())["data"]["generation"], 1),
            }
            let capture = child.kill_and_capture();
            for canary in [SECRET, "ACCESS_CANARY", "VERIFIER_CANARY_task2b3"] {
                assert!(
                    !capture
                        .windows(canary.len())
                        .any(|v| v == canary.as_bytes())
                );
            }
            if let Some(handle) = request_thread {
                assert!(handle.join().unwrap().is_err());
            }
            if stage == "transaction" {
                db.execute_batch("DROP TRIGGER hold_publication").unwrap();
            }
            drop(db);
            if stage == "journal" {
                assert_eq!(rows(&home), before);
            } else if stage != "complete" {
                assert_only_attempt_advanced(&home, &before, intent);
            }
            let (mut daemon, client) = start(&home, &server);
            if stage != "complete" {
                assert_eq!(begin(&client, "connect"), op);
                if stage != "journal" {
                    assert_eq!(cancel(&client, op.clone())["kind"], "error");
                    assert_eq!(status(&client)["cancellable"], false);
                }
                assert_eq!(authorize(&client, op)["data"]["generation"], 1);
            }
            assert_eq!(status(&client)["generation"], 1);
            assert_eq!(server.state.lock().unwrap().generation, 1);
            daemon.shutdown().unwrap();
            scan_canaries(&home.0);
        }
    }
}
