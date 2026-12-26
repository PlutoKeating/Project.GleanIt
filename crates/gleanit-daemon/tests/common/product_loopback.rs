//! Synthetic producer builders + real master IPC/OAuth/management/vault path.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, dead_code)]

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use gleanit_crypto::{AccountRootKey, hex_decode_fixed, hex_encode, roster::Checkpoint};
use gleanit_daemon::{
    DaemonConfig, DaemonHandle, GleanItDaemon, IpcClient, IpcRequest, registry_pins::LocalPins,
};
use gleanit_fabric::registry_witness::RegistryPinStore;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs,
    io::{BufRead, BufReader, Read, Write},
    net::{SocketAddr, TcpListener},
    path::Path,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::Duration,
};

pub const SUB: &str = "synthetic-sayit-product-owner";
pub const SECRET: &str = "PRODUCT_CANARY_sayit_reader";
pub const ERROR_CANARY: &str = "RESPONSE_CANARY_sayit_reader";
pub type Response = (String, Vec<u8>);

#[derive(Default)]
pub struct Remote {
    pub metadata: Value,
    pub receipts: BTreeMap<String, Value>,
    pub requests: Vec<(String, u64)>,
    pub management_requests: usize,
    pub oauth_requests: usize,
    pub wrong_owner: bool,
    pub reject: Option<(String, u16)>,
    pub me_override: Option<Value>,
    /// 访问令牌的受众；没设就是真实签发的样子。
    pub audience: Option<Value>,
    /// 连接管理接口现在一律这样答。
    pub management: Option<(u16, Value)>,
    /// 用户已经在产品那边断开。
    pub revoked_there: bool,
    pub cursor: u64,
}

pub struct Server {
    pub addr: SocketAddr,
    pub remote: Arc<Mutex<Remote>>,
    pub pause: Arc<Mutex<Option<String>>>,
    pub waiting: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
    join: Option<thread::JoinHandle<()>>,
}

pub fn response(status: u16, value: Value) -> Response {
    (format!("{status} Test"), value.to_string().into_bytes())
}

// SayIt e97caf92 hubside.ts::me: exactly seven fields, project_ids is present even when null.
pub fn me(metadata: &Value, head: u64) -> Value {
    json!({"connection_id":metadata["connection_id"],"consumer_id":metadata["consumer_id"],
        "agent_id":metadata["agent_id"],"generation":metadata["generation"],
        "scopes":metadata["scopes"],"project_ids":metadata["resource_scope"]["project_ids"],"head_rev":head})
}

impl Server {
    pub fn new(
        handler: impl Fn(&str, &str, &[u8], &Value) -> Response + Send + 'static,
    ) -> std::io::Result<Self> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        listener.set_nonblocking(true)?;
        let addr = listener.local_addr()?;
        let remote = Arc::new(Mutex::new(Remote::default()));
        let stop = Arc::new(AtomicBool::new(false));
        let pause = Arc::new(Mutex::new(None::<String>));
        let waiting = Arc::new(AtomicBool::new(false));
        let (r, s, p, w) = (remote.clone(), stop.clone(), pause.clone(), waiting.clone());
        let join = thread::spawn(move || {
            while !s.load(Ordering::Relaxed) {
                let Ok((stream, _)) = listener.accept() else {
                    thread::sleep(Duration::from_millis(2));
                    continue;
                };
                stream
                    .set_read_timeout(Some(Duration::from_secs(3)))
                    .unwrap();
                let mut reader = BufReader::new(stream);
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                let mut parts = line.split_whitespace();
                let method = parts.next().unwrap().to_owned();
                let path = parts.next().unwrap().to_owned();
                let mut headers = BTreeMap::new();
                loop {
                    line.clear();
                    reader.read_line(&mut line).unwrap();
                    if line == "\r\n" {
                        break;
                    }
                    let (key, value) = line.split_once(':').unwrap();
                    headers.insert(key.to_lowercase(), value.trim().to_owned());
                }
                let len = headers
                    .get("content-length")
                    .map(|v| v.parse().unwrap())
                    .unwrap_or(0);
                let mut body = vec![0; len];
                reader.read_exact(&mut body).unwrap();
                let mut remote = r.lock().unwrap();
                let reply = if path == "/oauth2/token" {
                    remote.oauth_requests += 1;
                    let form = String::from_utf8_lossy(&body);
                    assert!(form.contains("client_id=gleanit-runtime"));
                    assert!(
                        form.contains("redirect_uri=xyz.causally.gleanit%3A%2F%2Fauth")
                            || (form.contains("redirect_uri=http%3A%2F%2F127.0.0.1%3A")
                                && form.contains("%2Foauth%2Fcallback%2Fb01c97465d10ef5b66f527d46c7cc38c32b8431d1599f2ab293a4d890bd68478"))
                    );
                    let scopes = if form.contains("code=owner") {
                        vec!["openid"]
                    } else if form.contains("code=context") {
                        vec![
                            "sayit.context.write",
                            "sayit.cursor.write",
                            "sayit.records.read",
                        ]
                    } else if form.contains("code=jellit") {
                        vec!["jellit.behavior.read", "jellit.context.write"]
                    } else {
                        vec!["sayit.cursor.write", "sayit.records.read"]
                    };
                    let mut claims = json!({"sub":SUB,"client_id":"gleanit-runtime","scp":scopes,"aud":["gleanit-runtime"]});
                    match &remote.audience {
                        Some(Value::Null) => {
                            claims.as_object_mut().unwrap().remove("aud");
                        }
                        Some(audience) => claims["aud"] = audience.clone(),
                        None => {}
                    }
                    response(
                        200,
                        json!({"access_token":format!("ACCESS_CANARY.{}.signature", URL_SAFE_NO_PAD.encode(claims.to_string())),"token_type":"Bearer"}),
                    )
                } else if path == "/userinfo" {
                    response(
                        200,
                        json!({"sub":if remote.wrong_owner { "other-owner" } else { SUB }}),
                    )
                } else if path.starts_with("/v1/connections") {
                    assert!(headers["authorization"].starts_with("Bearer ACCESS_CANARY."));
                    remote.management_requests += 1;
                    let key = &headers["idempotency-key"];
                    let create = path == "/v1/connections";
                    let refused = remote.management.clone().or_else(|| {
                        remote.revoked_there.then(|| {
                            (
                                409,
                                json!({"error":"stale_connection","message":ERROR_CANARY}),
                            )
                        })
                    });
                    let reply = if refused.is_some() {
                        Value::Null
                    } else if let Some(reply) = remote.receipts.get(key) {
                        reply.clone()
                    } else {
                        let value = if method == "DELETE" {
                            json!({"connection_id":remote.metadata["connection_id"],"status":"revoked"})
                        } else {
                            let mut value = if create {
                                let input: Value = serde_json::from_slice(&body).unwrap();
                                let jellit = input["purpose"] == "behavior_context";
                                assert_eq!(
                                    input["scopes"],
                                    if jellit {
                                        json!(["jellit.behavior.read", "jellit.context.write"])
                                    } else if input["purpose"] == "gleanit_structure_context" {
                                        json!([
                                            "sayit.context.write",
                                            "sayit.cursor.write",
                                            "sayit.records.read"
                                        ])
                                    } else {
                                        json!(["sayit.cursor.write", "sayit.records.read"])
                                    }
                                );
                                let id = uuid::Uuid::new_v4().to_string();
                                remote.cursor = 0;
                                if jellit {
                                    json!({"connection_id":id,"generation":0,"purpose":input["purpose"],"scopes":input["scopes"]})
                                } else {
                                    let subhash = hex_encode(&Sha256::digest(format!(
                                        "sayit-product-sub-v1\0{SUB}"
                                    )));
                                    let hash = hex_encode(&Sha256::digest(format!(
                                        "sayit-gleanit-consumer-v1\0{subhash}\0{}\0{id}",
                                        input["agent_id"].as_str().unwrap()
                                    )));
                                    // SayIt e97caf92 connections.ts::productResponse, exact nine fields.
                                    json!({"connection_id":id,"consumer_id":format!("gsi_{}", &hash[..40]),"agent_id":input["agent_id"],"resource_scope":input["resource_scope"],"generation":0,"purpose":input["purpose"],"scopes":input["scopes"]})
                                }
                            } else {
                                remote.metadata.clone()
                            };
                            let generation = value["generation"].as_u64().unwrap() + 1;
                            value["generation"] = json!(generation);
                            value["expires_at"] = json!(
                                time::OffsetDateTime::now_utc().unix_timestamp() * 1000
                                    + 2_592_000_000_i64
                            );
                            value["product_token"] = json!(format!(
                                "{SECRET}_{}_g{generation}",
                                value["connection_id"].as_str().unwrap()
                            ));
                            remote.metadata = value.clone();
                            value
                        };
                        remote.receipts.insert(key.clone(), value.clone());
                        value
                    };
                    match refused {
                        Some((status, body)) => response(status, body),
                        None => response(if create { 201 } else { 200 }, reply),
                    }
                } else {
                    let generation = remote.metadata["generation"].as_u64().unwrap();
                    assert_eq!(
                        headers["authorization"],
                        format!(
                            "Product {}",
                            remote.metadata["product_token"].as_str().unwrap()
                        )
                    );
                    remote.requests.push((path.clone(), generation));
                    if path.starts_with("/v1/consumers/") {
                        assert_eq!(
                            path,
                            format!(
                                "/v1/consumers/{}/cursor",
                                remote.metadata["consumer_id"].as_str().unwrap()
                            )
                        );
                    }
                    if remote.revoked_there && remote.metadata["purpose"] == "behavior_context" {
                        response(410, json!({"detail":"connection_gone"}))
                    } else if remote.revoked_there {
                        response(
                            403,
                            json!({"error":"product_connection_forbidden","message":ERROR_CANARY}),
                        )
                    } else if let Some((prefix, status)) = &remote.reject
                        && path.starts_with(prefix)
                    {
                        response(*status, json!({"error":ERROR_CANARY}))
                    } else if path == "/v1/me" && remote.me_override.is_some() {
                        response(200, remote.me_override.clone().unwrap())
                    } else {
                        let reply = handler(&method, &path, &body, &remote.metadata);
                        if path.starts_with("/v1/consumers/") && reply.0.starts_with("200") {
                            let rev = serde_json::from_slice::<Value>(&body).unwrap()["rev"]
                                .as_u64()
                                .unwrap();
                            remote.cursor = remote.cursor.max(rev);
                            response(200, json!({"rev":remote.cursor}))
                        } else {
                            reply
                        }
                    }
                };
                drop(remote);
                if p.lock()
                    .unwrap()
                    .as_ref()
                    .is_some_and(|prefix| path.starts_with(prefix))
                {
                    w.store(true, Ordering::Relaxed);
                    while p.lock().unwrap().is_some() && !s.load(Ordering::Relaxed) {
                        thread::sleep(Duration::from_millis(2));
                    }
                }
                let mut stream = reader.into_inner();
                let _ = write!(
                    stream,
                    "HTTP/1.1 {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    reply.0,
                    reply.1.len()
                );
                let _ = stream.write_all(&reply.1);
            }
        });
        Ok(Self {
            addr,
            remote,
            pause,
            waiting,
            stop,
            join: Some(join),
        })
    }
}
impl Drop for Server {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        self.join.take().unwrap().join().unwrap();
    }
}

pub fn start(
    home: &Path,
    server: &Server,
) -> Result<(DaemonHandle, IpcClient), Box<dyn std::error::Error>> {
    let mut config = DaemonConfig::new(home.to_owned());
    config.product_test_origin = Some(server.addr);
    let daemon = GleanItDaemon::start(config)?;
    let client = IpcClient::connect_from_home(home)?.ok_or("missing IPC")?;
    Ok((daemon, client))
}
pub fn pin(home: &Path, daemon: &DaemonHandle) {
    let keys: Value =
        serde_json::from_slice(&fs::read(home.join("identity/keys.json")).unwrap()).unwrap();
    let root = AccountRootKey::from_bytes(
        hex_decode_fixed::<32>("root", keys["root_key_hex"].as_str().unwrap()).unwrap(),
    );
    let pins = LocalPins::at(home);
    let owner = Sha256::digest(SUB).into();
    if RegistryPinStore::load(&pins, &owner, daemon.runtime_info().agent_id).is_ok() {
        return;
    }
    pins.confirm(
        &owner,
        daemon.runtime_info().agent_id,
        &root.verifying_key_bytes().unwrap(),
        &Checkpoint::default(),
    )
    .unwrap();
}
pub fn call(client: &IpcClient, command: Value) -> Value {
    call_for(client, "glean_it_structure", command)
}
pub fn call_for(client: &IpcClient, purpose: &str, command: Value) -> Value {
    let request: IpcRequest = serde_json::from_value(
        json!({"method":"product_connection","params":{"purpose":purpose,"command":command}}),
    )
    .unwrap();
    serde_json::to_value(client.call(&request).unwrap()).unwrap()
}
pub fn begin(client: &IpcClient, kind: &str, scope: Option<Value>) -> Value {
    let mut command = json!({"action":"begin","kind":kind});
    if let Some(scope) = scope {
        command["resource_scope"] = scope;
    }
    let reply = call(client, command);
    assert_eq!(reply["kind"], "product_connection", "{reply}");
    reply["data"]["operation"].clone()
}
pub fn authorize(client: &IpcClient, operation: Value) -> Value {
    authorize_for(client, operation, "structure")
}
/// `purpose` 要与那次连接同意的用途一致。
pub fn authorize_for(client: &IpcClient, operation: Value, purpose: &str) -> Value {
    call(
        client,
        json!({"action":"authorize","operation":operation,"owner":{"code":"owner","verifier":"VERIFIER_CANARY_reader"},"grant":{"code":purpose,"verifier":"VERIFIER_CANARY_reader"}}),
    )
}
/// 同意把一部分交回去的连接。
pub fn connect_giving_back(home: &Path, daemon: &DaemonHandle, client: &IpcClient) {
    pin(home, daemon);
    let begun = call(
        client,
        json!({"action":"begin","kind":"connect","resource_scope":{"project_ids":null},"give_back":true}),
    );
    let reply = call(
        client,
        json!({"action":"authorize","operation":begun["data"]["operation"],"owner":{"code":"owner","verifier":"VERIFIER_CANARY_reader"},"grant":{"code":"context","verifier":"VERIFIER_CANARY_reader"}}),
    );
    assert_eq!(reply["data"]["state"], "active", "{reply}");
    assert_eq!(reply["data"]["give_back"], true, "{reply}");
}
pub fn connect(home: &Path, daemon: &DaemonHandle, client: &IpcClient, scope: Value) {
    pin(home, daemon);
    let op = begin(client, "connect", Some(scope));
    let reply = authorize(client, op);
    assert_eq!(reply["data"]["state"], "active", "{reply}");
}
