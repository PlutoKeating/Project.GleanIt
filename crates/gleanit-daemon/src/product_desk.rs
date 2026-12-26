//! 在界面上接 SayIt 与 JellIt：点一下就去浏览器里同意，回来核对六位数，接上以后能停用、断开。
//!
//! 一句现状和能按的几个按钮都在这里定，网页与各个桌面端照着画，四处说的是同一句话。
//! 授权的回调由后台程序在本机接住，界面只拿到一个本机地址，看不到授权码与令牌。

use std::io::{ErrorKind, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::Path;
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

use gleanit_fabric::jellit::{self, CodeProof, Consent};
use gleanit_fabric::product_connections::Target;
use gleanit_types::{GleanItError, Result};
use serde::{Deserialize, Serialize};

use crate::daemon::{SharedDaemonCore, write_private_file_atomic};
use crate::network_account::Command as Account;
use crate::network_account::login::{self, request};
use crate::product_connections::{Command, Kind, Purpose, View, product_id, product_name, slot};
use crate::product_giving::LinkStep;

/// 去同意、去核对，各给十分钟。
const PATIENCE: Duration = Duration::from_secs(600);
/// 等人的时候网络断几下不算数。
const MISSES: u32 = 5;
const WAITING_FOR_LOGIN: &str = "等你登录";
const PRODUCTS: [Purpose; 2] = [Purpose::Behavior, Purpose::GleanItStructure];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProductAct {
    /// 登录账号，之后才有「接上」。
    Login,
    /// 接上，或接着上次没接完的。
    Connect,
    /// 授权到期了，重新同意一次。
    Renew,
    /// 核对六位数。
    Link,
    Same,
    Different,
    Pause,
    Resume,
    Disconnect,
    /// 不等了。
    Cancel,
    /// 只清掉这台机器上的。
    Forget,
    /// 只是打开一个地址，不必告诉后台程序。
    Open,
}

/// 一个按钮。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProductButton {
    pub act: ProductAct,
    pub label: String,
    /// `open` 要打开的地址。
    pub url: Option<String>,
}

/// 一款产品的一行。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProductRow {
    pub product: String,
    pub name: String,
    /// 右上角的两三个字。
    pub state: String,
    /// 正常接着：状态用平常的颜色；否则用提醒的颜色。没接的时候两样都不是。
    pub connected: bool,
    pub note: String,
    /// 要核对的六位数。
    pub code: Option<String>,
    /// 上一步没成的原因。
    pub problem: Option<String>,
    pub buttons: Vec<ProductButton>,
    /// 在等你或等对方：界面隔两秒再问一次。
    pub waiting: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProductsView {
    pub products: Vec<ProductRow>,
    /// 刚按下的按钮要界面去打开的地址。
    pub open: Option<String>,
}

/// 正在进行的一次。换一次就换编号，旧的那条线自己收手。
#[derive(Clone, Default)]
pub(crate) struct Attempt {
    id: Option<uuid::Uuid>,
    /// 在等浏览器里同意，这是起头的地址。
    url: Option<String>,
    linking: bool,
    problem: Option<String>,
}

#[derive(Default)]
pub(crate) struct Desk([Mutex<Attempt>; 2]);

impl Desk {
    /// 停机：正在等的那几条线看到编号没了就收手。
    pub(crate) fn stop(&self) {
        for attempt in &self.0 {
            if let Ok(mut attempt) = attempt.lock() {
                *attempt = Attempt::default();
            }
        }
    }
}

fn denied(detail: &str) -> GleanItError {
    GleanItError::PermissionDenied {
        detail: String::from(detail),
    }
}

fn words(error: &GleanItError) -> String {
    error
        .detail()
        .map_or_else(|| error.to_string(), String::from)
}

pub(crate) fn paused(home: &Path, purpose: Purpose) -> bool {
    home.join(product_id(purpose)).join("paused").exists()
}

pub(crate) fn set_paused(home: &Path, purpose: Purpose, on: bool) -> Result<()> {
    let file = home.join(product_id(purpose)).join("paused");
    if on {
        return write_private_file_atomic(&file, b"");
    }
    match std::fs::remove_file(&file) {
        Err(e) if e.kind() != ErrorKind::NotFound => Err(GleanItError::StorageError {
            detail: format!("没有恢复成：{e}"),
        }),
        _ => Ok(()),
    }
}

fn button(act: ProductAct, label: &str) -> ProductButton {
    ProductButton {
        act,
        label: String::from(label),
        url: None,
    }
}

fn purpose_of(product: &str) -> Result<Purpose> {
    PRODUCTS
        .into_iter()
        .find(|purpose| product_id(*purpose) == product)
        .ok_or_else(|| denied("没有这款产品"))
}

/// 浏览器里去同意的那一次：两张授权单，先确认是本人，再同意这项用途。
struct Asking {
    listener: TcpListener,
    addr: SocketAddr,
    start: String,
    redirect: String,
    view: View,
    /// 正在办的那张：地址、随机数、校验串。
    sheet: Sheet,
    owner: Option<CodeProof>,
}

struct Sheet {
    url: String,
    state: String,
    verifier: String,
}

impl Sheet {
    fn new(consent: Consent, redirect: &str, origin: Option<SocketAddr>) -> Result<Self> {
        use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
        use rand_core::{OsRng, RngCore};
        use sha2::{Digest, Sha256};
        let mut entropy = [0_u8; 32];
        OsRng.fill_bytes(&mut entropy);
        let verifier = URL_SAFE_NO_PAD.encode(entropy);
        let state = uuid::Uuid::new_v4().to_string();
        let url = jellit::consent_url_to(
            consent,
            &URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes())),
            &state,
            redirect,
        )?;
        Ok(Self {
            url: match origin {
                Some(addr) => url.replacen("https://id.causally.xyz", &format!("http://{addr}"), 1),
                None => url,
            },
            state,
            verifier,
        })
    }
}

fn respond(stream: &mut TcpStream, status: &str, location: Option<&str>, said: &str) {
    let body = format!(
        "<!doctype html><html lang=zh-CN><meta charset=utf-8><meta name=viewport content=\"width=device-width\"><title>GleanIt</title><style>body{{margin:0;min-height:100vh;display:grid;place-items:center;background:#161827;color:#e9e7f2;font:18px/1.7 system-ui,sans-serif}}p{{margin:32px;max-width:26em}}</style><p>{said}</p></html>"
    );
    let location = location
        .map(|url| format!("Location: {url}\r\n"))
        .unwrap_or_default();
    let _ = write!(
        stream,
        "HTTP/1.1 {status}\r\n{location}Cache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
}

impl SharedDaemonCore {
    /// 本机联调时，登录也走那一个回环地址；正式版没有这回事。
    #[allow(clippy::unused_self, reason = "正式版里没有可读的配置")]
    fn consent_origin(&self) -> Option<SocketAddr> {
        #[cfg(feature = "product-test-support")]
        return self.config.product_test_origin;
        #[cfg(not(feature = "product-test-support"))]
        None
    }

    fn attempt<T>(&self, purpose: Purpose, work: impl FnOnce(&mut Attempt) -> T) -> Result<T> {
        self.product_desk
            .0
            .get(slot(purpose))
            .and_then(|attempt| attempt.lock().ok())
            .map(|mut attempt| work(&mut attempt))
            .ok_or_else(|| denied("后台程序没有读到连接的状态"))
    }

    fn current(&self, purpose: Purpose, id: uuid::Uuid) -> bool {
        self.attempt(purpose, |attempt| attempt.id == Some(id))
            .unwrap_or(false)
    }

    /// 这一次到此为止；没成的话留一句原因。
    fn over(&self, purpose: Purpose, id: uuid::Uuid, problem: Option<String>) {
        let _ = self.attempt(purpose, |attempt| {
            if attempt.id == Some(id) {
                *attempt = Attempt {
                    problem,
                    ..Attempt::default()
                };
            }
        });
    }

    pub(crate) fn products(&self, open: Option<String>) -> Result<ProductsView> {
        Ok(ProductsView {
            products: PRODUCTS
                .into_iter()
                .map(|purpose| self.product_row(purpose))
                .collect::<Result<_>>()?,
            open,
        })
    }

    fn product_row(&self, purpose: Purpose) -> Result<ProductRow> {
        use ProductAct::{
            Cancel, Connect, Different, Disconnect, Forget, Link, Open, Pause, Renew, Resume, Same,
        };
        let name = product_name(purpose);
        let attempt = self.attempt(purpose, |attempt| attempt.clone())?;
        let mut row = ProductRow {
            product: String::from(product_id(purpose)),
            name: String::from(name),
            state: String::from("没接"),
            connected: false,
            note: String::from(if purpose == Purpose::Behavior {
                "他记得的人和事，在 JellIt 里也问得到；你在那边做完了什么，他也会知道。"
            } else {
                "你在 SayIt 里说过的，每条记录成为他的一条往事；那边改了删了，这里跟着变。"
            }),
            code: None,
            problem: attempt.problem,
            buttons: vec![button(Connect, "接上")],
            waiting: false,
        };
        let state = |text: &str| String::from(text);
        if let Some(url) = attempt.url {
            row.state = state("等你同意");
            row.note = String::from("在浏览器打开的页面里点同意。");
            row.buttons = vec![
                ProductButton {
                    url: Some(url),
                    ..button(Open, "没有打开？再开一次")
                },
                button(Cancel, "不接了"),
            ];
            row.waiting = true;
            return Ok(row);
        }
        if !self.product_signed_in() {
            let (state, note, login) = self.before_login();
            row.state = String::from(state);
            row.note.push_str(note);
            row.waiting = state == WAITING_FOR_LOGIN;
            row.buttons = login
                .map(|label| button(ProductAct::Login, label))
                .into_iter()
                .collect();
            return Ok(row);
        }
        let forget = || button(Forget, "只清掉这台机器上的");
        let view = match self.product_connection(purpose, Command::Status) {
            Ok(view) => view,
            Err(error) => {
                row.state = state("对不上");
                row.note = words(&error);
                row.buttons = vec![forget()];
                return Ok(row);
            }
        };
        match view.state.as_str() {
            "not_connected" | "cancelled" | "revoked" => {}
            "pending" => {
                row.state = state("没办完");
                row.note = String::from("上次没有办完，接着来就行。");
                row.buttons = vec![
                    button(Connect, "接着接"),
                    if view.cancellable {
                        button(Cancel, "不接了")
                    } else {
                        forget()
                    },
                ];
            }
            "needs_reauth" => {
                row.state = state("要重新同意");
                row.note = format!("{name} 的授权到期了，同意一次就接着用。");
                row.buttons = vec![button(Renew, "重新同意"), button(Disconnect, "断开")];
            }
            "active" => {
                row.connected = true;
                row.state = state("已接上");
                row.note = format!("每几分钟去 {name} 看一次。");
                row.buttons = vec![button(Pause, "停用"), button(Disconnect, "断开")];
                if paused(&self.config.gleanit_home, purpose) {
                    row.connected = false;
                    row.state = state("停用着");
                    row.note = format!("现在不去 {name} 读，也不往那边送。");
                    row.buttons = vec![button(Resume, "恢复"), button(Disconnect, "断开")];
                    return Ok(row);
                }
                let giving = self.product_giving(purpose)?;
                if !giving.allowed {
                    return Ok(row);
                }
                if giving.paired {
                    row.waiting = attempt.linking;
                    if giving.paused {
                        row.note =
                            format!("你在 {name} 里停用了，现在什么都不送。要恢复，到那边打开。");
                    } else if giving.last_given_ms.is_none() {
                        row.note = format!("在 {name} 那边也点一下「一样」，就开始送。");
                    }
                    return Ok(row);
                }
                row.connected = false;
                row.state = state("要核对");
                row.waiting = attempt.linking;
                if giving.code.is_some() {
                    row.note = format!("{name} 上显示的数，和这里一样吗？");
                    row.code = giving.code;
                    row.buttons = vec![button(Same, "一样"), button(Different, "不一样")];
                } else if attempt.linking {
                    row.note =
                        format!("打开 {name} 的设置，进「GleanIt」，点「核对」。数会出现在这里。");
                    row.buttons = vec![
                        ProductButton {
                            url: Target::JellIt
                                .origin()
                                .ok()
                                .map(|origin| format!("{origin}/app")),
                            ..button(Open, &format!("打开 {name}"))
                        },
                        button(Cancel, "以后再核对"),
                    ];
                } else {
                    row.note = if giving.stopped {
                        format!("{name} 换过钥匙，要重新核对一次。")
                    } else {
                        String::from("还差一步：核对过六位数才开始送。")
                    };
                    row.buttons = vec![button(Link, "核对六位数"), button(Disconnect, "断开")];
                }
            }
            _ => {
                row.state = state("没断完");
                row.note = String::from("断开还没有办完，这里已经不再读也不再送。");
                row.buttons = vec![button(Disconnect, "接着断开"), forget()];
            }
        }
        Ok(row)
    }

    /// 界面上按了一个按钮。
    pub(crate) fn product_act(
        self: &Arc<Self>,
        product: &str,
        act: ProductAct,
    ) -> Result<ProductsView> {
        let purpose = purpose_of(product)?;
        let home = &self.config.gleanit_home;
        let mut open = None;
        match act {
            ProductAct::Login => open = Some(self.start_login(purpose)?),
            ProductAct::Connect => {
                let kind = self.pending_kind(purpose)?.unwrap_or(Kind::Connect);
                open = self.ask_consent(purpose, kind)?;
            }
            ProductAct::Renew => open = self.ask_consent(purpose, Kind::Reauthorize)?,
            ProductAct::Disconnect => open = self.ask_consent(purpose, Kind::Disconnect)?,
            ProductAct::Link => self.start_linking(purpose)?,
            ProductAct::Same => {
                self.patiently(|| self.product_link(purpose, LinkStep::Same))?;
                // 后台程序重启过的话，等第一批的那条线要重新起。
                if !self.attempt(purpose, |attempt| attempt.linking)? {
                    self.start_linking(purpose)?;
                }
            }
            ProductAct::Different => {
                self.attempt(purpose, |attempt| *attempt = Attempt::default())?;
                self.patiently(|| self.product_link(purpose, LinkStep::Stop))?;
                self.attempt(purpose, |attempt| {
                    attempt.problem = Some(String::from(
                        "数不一样，没有接上，什么都不会送。重新核对会换一组数。",
                    ));
                })?;
            }
            ProductAct::Pause => set_paused(home, purpose, true)?,
            ProductAct::Resume => {
                set_paused(home, purpose, false)?;
                self.look_now(purpose);
            }
            ProductAct::Cancel => {
                self.attempt(purpose, |attempt| *attempt = Attempt::default())?;
                let view = self.product_connection(purpose, Command::Status)?;
                if let Some(operation) = view.operation.filter(|_| view.cancellable) {
                    self.patiently(|| {
                        self.product_connection(
                            purpose,
                            Command::Cancel {
                                operation: operation.clone(),
                            },
                        )
                    })?;
                }
            }
            ProductAct::Forget => {
                self.attempt(purpose, |attempt| *attempt = Attempt::default())?;
                self.patiently(|| self.product_connection(purpose, Command::Forget))?;
            }
            ProductAct::Open => {}
        }
        self.products(open)
    }

    /// 还不能接的时候说什么：现状、接在说明后面的一句、登录按钮上的字。
    fn before_login(&self) -> (&'static str, &'static str, Option<&'static str>) {
        let account = self.account_state();
        match account.as_deref() {
            Some("login_pending") => (
                WAITING_FOR_LOGIN,
                "在浏览器打开的页面里登录。",
                Some("没有打开？再开一次"),
            ),
            Some("pairing_required" | "not_member") => (
                "没接",
                "已经登录，还要先和你的另一台设备配对：在终端运行 glit pair。",
                None,
            ),
            Some("root_unlock_required") => (
                "没接",
                "已经登录，还差你的口令：在终端运行 glit login。",
                None,
            ),
            _ if crate::network_account::signed_in_before(&self.config.gleanit_home) => {
                ("没接", "登录失效了，要重新登录一次。", Some("重新登录"))
            }
            _ => ("没接", "要先登录账号。", Some("登录")),
        }
    }

    fn account_state(&self) -> Option<String> {
        Some(self.account.get()?.status().ok()?.state)
    }

    /// 和 `glit login` 走同一条路，只是浏览器由按下按钮的界面打开。
    fn start_login(self: &Arc<Self>, purpose: Purpose) -> Result<String> {
        let home = self.config.gleanit_home.clone();
        let client = crate::IpcClient::connect_from_home(&home)?
            .ok_or_else(|| denied("联系不上本机的后台程序。"))?
            .with_timeout(Duration::from_secs(120));
        if self.account_state().as_deref() == Some("login_pending") {
            login::call(&client, Account::Cancel { operation: None })?;
        }
        self.attempt(purpose, |attempt| attempt.problem = None)?;
        let weak = Arc::downgrade(self);
        let (opened, address) = std::sync::mpsc::channel();
        std::thread::Builder::new()
            .name(String::from("gleanit-login"))
            .spawn(move || {
                let shown = opened.clone();
                let done = login::authorize(&client, None, |url| {
                    let _ = shown.send(Ok(String::from(url)));
                });
                let Err(error) = done else { return };
                let why = words(&error);
                let why = String::from(why.strip_prefix("account ").unwrap_or(&why));
                // 地址没给出去就断了的，按钮那边直接说；给出去以后没成的，留在这一行里。
                if opened.send(Err(why.clone())).is_err()
                    && !login::interrupted(&error)
                    && let Some(core) = weak.upgrade()
                {
                    let _ = core.attempt(purpose, |attempt| attempt.problem = Some(why));
                }
            })
            .map_err(|_| denied("没有办法开始登录"))?;
        address
            .recv_timeout(Duration::from_secs(30))
            .map_err(|_| denied("登录服务没有回应，过一会儿再试。"))?
            .map_err(|why| denied(&why))
    }

    /// 后台正好在读，等它几秒。
    fn patiently<T>(&self, mut work: impl FnMut() -> Result<T>) -> Result<T> {
        for _ in 0..20 {
            match work() {
                Err(GleanItError::PermissionDenied { detail }) if detail.contains("稍等再试") =>
                {
                    std::thread::sleep(Duration::from_millis(250));
                }
                done => return done,
            }
        }
        work()
    }

    /// 接上、恢复之后不等下一轮，马上读一次。
    fn look_now(self: &Arc<Self>, purpose: Purpose) {
        let weak = Arc::downgrade(self);
        let _ = std::thread::Builder::new()
            .name(String::from("gleanit-product-look"))
            .spawn(move || {
                if let Some(core) = weak.upgrade()
                    && let Err(error) = core.look(purpose)
                {
                    eprintln!("gleanitd {}: {error}", product_id(purpose));
                }
            });
    }

    fn look(&self, purpose: Purpose) -> Result<()> {
        if purpose == Purpose::GleanItStructure {
            self.pull_sayit().map(drop)
        } else {
            self.pull_jellit().map(drop)
        }
    }

    /// 开一个本机回调，返回要在浏览器里打开的地址。断开过的不必再问，返回空。
    fn ask_consent(self: &Arc<Self>, purpose: Purpose, kind: Kind) -> Result<Option<String>> {
        if let Some(url) = self.attempt(purpose, |attempt| attempt.url.clone())? {
            return Ok(Some(url));
        }
        let fresh = kind == Kind::Connect && self.pending_kind(purpose)?.is_none();
        let scope = if fresh && purpose == Purpose::GleanItStructure {
            Some(
                serde_json::from_value(serde_json::json!({ "project_ids": null }))
                    .map_err(|_| denied("范围不对"))?,
            )
        } else {
            None
        };
        let view = self.patiently(|| {
            self.product_connection(
                purpose,
                Command::Begin {
                    kind,
                    resource_scope: scope.clone(),
                    give_back: fresh && purpose == Purpose::Behavior,
                },
            )
        })?;
        if view.state == "revoked" {
            return Ok(None);
        }
        let blocked = |_| denied("本机没有空出来的端口，没有办法接住浏览器回来的那一步");
        let listener = TcpListener::bind("127.0.0.1:0").map_err(blocked)?;
        listener.set_nonblocking(true).map_err(blocked)?;
        let addr = listener.local_addr().map_err(blocked)?;
        let redirect = jellit::loopback_callback(addr.port());
        let asking = Asking {
            start: format!("/start/{}", uuid::Uuid::new_v4()),
            sheet: Sheet::new(Consent::Owner, &redirect, self.consent_origin())?,
            listener,
            addr,
            redirect,
            view,
            owner: None,
        };
        let url = format!("http://{addr}{}", asking.start);
        let id = uuid::Uuid::new_v4();
        self.attempt(purpose, |attempt| {
            *attempt = Attempt {
                id: Some(id),
                url: Some(url.clone()),
                ..Attempt::default()
            };
        })?;
        let weak = Arc::downgrade(self);
        std::thread::Builder::new()
            .name(String::from("gleanit-product-consent"))
            .spawn(move || {
                let done = asking.wait(&weak, purpose, id, kind);
                let Some(core) = weak.upgrade() else { return };
                match done {
                    Ok(Some(view)) if kind == Kind::Connect => {
                        core.over(purpose, id, None);
                        let next = if view.give_back {
                            core.start_linking(purpose)
                        } else {
                            core.look(purpose)
                        };
                        if let Err(error) = next {
                            eprintln!("gleanitd {}: {error}", product_id(purpose));
                        }
                    }
                    Ok(_) => core.over(purpose, id, None),
                    Err(error) => core.over(purpose, id, Some(words(&error))),
                }
            })
            .map_err(|_| denied("后台程序忙不过来，稍后再试"))?;
        Ok(Some(url))
    }

    fn start_linking(self: &Arc<Self>, purpose: Purpose) -> Result<()> {
        let id = uuid::Uuid::new_v4();
        self.attempt(purpose, |attempt| {
            *attempt = Attempt {
                id: Some(id),
                linking: true,
                ..Attempt::default()
            };
        })?;
        let weak = Arc::downgrade(self);
        std::thread::Builder::new()
            .name(String::from("gleanit-product-link"))
            .spawn(move || {
                let done = wait_link(&weak, purpose, id);
                if let Some(core) = weak.upgrade() {
                    core.over(purpose, id, done.err().map(|error| words(&error)));
                }
            })
            .map(drop)
            .map_err(|_| denied("后台程序忙不过来，稍后再试"))
    }
}

/// 等用户在产品里点开，再等两边都说一样，直到第一批送到。
fn wait_link(weak: &Weak<SharedDaemonCore>, purpose: Purpose, id: uuid::Uuid) -> Result<()> {
    let until = Instant::now() + PATIENCE;
    let mut missed = 0;
    while let Some(core) = weak.upgrade().filter(|core| core.current(purpose, id)) {
        let giving = core.product_giving(purpose)?;
        let step = if !giving.allowed || (giving.paired && giving.last_given_ms.is_some()) {
            return Ok(());
        } else if giving.paired {
            core.look(purpose)
        } else if giving.code.is_none() {
            core.product_link(purpose, LinkStep::Ask).map(drop)
        } else {
            Ok(())
        };
        match step {
            Ok(()) => missed = 0,
            Err(error) => {
                let passing = matches!(&error, GleanItError::StorageError { .. })
                    || words(&error).contains("稍等再试");
                missed += 1;
                if !passing || missed > MISSES {
                    return Err(error);
                }
            }
        }
        if Instant::now() > until {
            if core.product_giving(purpose)?.paired {
                return Ok(());
            }
            core.patiently(|| core.product_link(purpose, LinkStep::Stop))?;
            return Err(denied("十分钟里没有核对，这一次作废。要接再点一次。"));
        }
        drop(core);
        std::thread::sleep(Duration::from_secs(2));
    }
    Ok(())
}

impl Asking {
    /// 只认本机、只认这一次的地址；其余的连接答完就丢。
    fn wait(
        mut self,
        weak: &Weak<SharedDaemonCore>,
        purpose: Purpose,
        id: uuid::Uuid,
        kind: Kind,
    ) -> Result<Option<View>> {
        let until = Instant::now() + PATIENCE;
        let alive = || {
            weak.upgrade()
                .is_some_and(|core| core.current(purpose, id) && Instant::now() < until)
        };
        while alive() {
            let mut stream = match self.listener.accept() {
                Ok((stream, peer)) if peer.ip().is_loopback() => stream,
                Ok(_) => continue,
                Err(e) if e.kind() == ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(50));
                    continue;
                }
                Err(_) => return Err(denied("浏览器回来的那一步没有接住，再点一次")),
            };
            // 浏览器会先探一条空连接：不答，直接放掉。
            let _ = stream.set_nonblocking(false);
            let _ = stream.set_read_timeout(Some(Duration::from_millis(300)));
            let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));
            if !matches!(stream.peek(&mut [0_u8; 1]), Ok(n) if n > 0) {
                continue;
            }
            let deadline = Instant::now() + Duration::from_secs(2);
            let Ok(target) = request(&mut stream, &self.addr.to_string(), deadline, || {
                if Instant::now() < deadline {
                    Ok(())
                } else {
                    Err(denied("太久"))
                }
            }) else {
                respond(&mut stream, "400 Bad Request", None, "这个地址不对。");
                continue;
            };
            if target == self.start {
                respond(&mut stream, "302 Found", Some(&self.sheet.url), "");
                continue;
            }
            let back = format!("http://{}{target}", self.addr);
            if back.split('?').next() != Some(self.redirect.as_str()) {
                respond(&mut stream, "404 Not Found", None, "这里没有东西。");
                continue;
            }
            if !back.contains(&self.sheet.state) {
                respond(
                    &mut stream,
                    "400 Bad Request",
                    None,
                    "这一页已经用过了。回到 GleanIt 看看。",
                );
                continue;
            }
            let proof = match jellit::callback_proof_at(
                &back,
                &self.redirect,
                &self.sheet.state,
                std::mem::take(&mut self.sheet.verifier),
            ) {
                Ok(proof) => proof,
                Err(_) => {
                    respond(&mut stream, "200 OK", None, "没有同意，什么都没有变。");
                    return Err(denied("你没有同意，什么都没有变。"));
                }
            };
            let Some(owner) = self.owner.take() else {
                let origin = weak.upgrade().and_then(|core| core.consent_origin());
                self.sheet = Sheet::new(
                    Consent::Product(self.view.consent()),
                    &self.redirect,
                    origin,
                )?;
                self.owner = Some(proof);
                respond(&mut stream, "302 Found", Some(&self.sheet.url), "");
                continue;
            };
            let Some(core) = weak.upgrade() else {
                return Ok(None);
            };
            let operation = self
                .view
                .operation
                .take()
                .ok_or_else(|| denied("这一次已经不在了，再点一次"))?;
            let done = core.product_connection(
                purpose,
                Command::Authorize {
                    operation,
                    owner,
                    grant: proof,
                },
            );
            let said = match &done {
                Err(_) => "没有办成，回到 GleanIt 看看原因。",
                Ok(_) if kind == Kind::Disconnect => "断开了，可以关掉这一页。",
                Ok(view) if kind == Kind::Connect && view.give_back => {
                    "同意过了。回到 GleanIt，核对六位数。"
                }
                Ok(_) => "接好了，可以关掉这一页。",
            };
            respond(&mut stream, "200 OK", None, said);
            return done.map(Some);
        }
        if weak.upgrade().is_some_and(|core| core.current(purpose, id)) {
            return Err(denied("十分钟里没有同意，这一次作废。要接再点一次。"));
        }
        Ok(None)
    }
}
