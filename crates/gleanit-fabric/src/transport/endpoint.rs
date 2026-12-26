//! 面向上层协议的端点：按设备公钥拨号，按协议标识接入。
//!
//! 一对设备之间只有一条经过身份确认的对等连接；上层看到的“连接”是其上的一个会话，
//! 由协议标识与发起方生成的编号确定，可以独立关闭而不影响同一对设备间的其他会话。
//! 会话里的每条流对应一个数据通道，通道标签为 `协议标识#会话编号`。

use super::{
    auth,
    conn::{Connection, Link, RecvStream, SendStream, Transport},
    meet,
    stun::Observation,
};
use rand_core::{OsRng, RngCore};
use std::{
    collections::{HashMap, HashSet},
    io,
    net::SocketAddr,
    sync::{Arc, Mutex, RwLock},
    time::{Duration, Instant},
};
use tokio::sync::{Notify, mpsc, watch};

pub type PeerKey = [u8; 32];
/// 用本设备密钥对给定字节签名。
pub type Sign = Arc<dyn Fn(&[u8]) -> io::Result<[u8; 64]> + Send + Sync>;
/// 授权判定：`None` 问“这台设备能否建立对等连接”，`Some(协议标识)` 问“能否开这个协议的会话”。
/// 每次建连、每个新会话都现查，名册或许可变化后无需通知端点。
pub type Permit = Arc<dyn Fn(&PeerKey, Option<&str>) -> bool + Send + Sync>;
type Streams = (SendStream, RecvStream);

/// 会话关闭通知使用的标签前缀；其后是被关闭会话的完整标签，流内容是原因。
/// 前缀后为空表示整条对等连接即将断开，原因适用于它上面的全部会话。
const CLOSE: &str = "\0close:";
/// 断开对等连接前，等对端收下关闭原因的上限。
const FAREWELL_WAIT: Duration = Duration::from_millis(500);

/// 告知对端整条连接即将断开及其原因，然后断开。对端收下后释放这条流，这里据此提前结束等待。
async fn farewell(conn: Connection, reason: String) {
    let notice = async {
        let (mut send, mut recv) = conn.open_bi(CLOSE).await?;
        send.write_all(&reason.as_bytes()[..reason.len().min(REASON_LIMIT)])
            .await?;
        send.finish().await?;
        recv.read_to_end(0).await.map(drop)
    };
    let _ = tokio::time::timeout(FAREWELL_WAIT, notice).await;
    conn.close(&reason);
}
/// 开一条流只需一次往返；等过这么久还没开成，说明对端那一头已经不在了。
const OPEN_WAIT: Duration = Duration::from_secs(3);
const AUTH_WAIT: Duration = Duration::from_secs(15);
/// 生日打洞执行阶段的等待上限。
const BIRTHDAY_WAIT: Duration = Duration::from_secs(5);
const REASON_LIMIT: usize = 256;

fn closed_error(reason: &str) -> io::Error {
    io::Error::new(io::ErrorKind::ConnectionAborted, reason.to_owned())
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

struct Session {
    peer: PeerKey,
    alpn: String,
    label: String,
    conn: Connection,
    incoming_tx: mpsc::UnboundedSender<Streams>,
    incoming: tokio::sync::Mutex<mpsc::UnboundedReceiver<Streams>>,
    closed: watch::Sender<Option<String>>,
    /// 关闭是否由本端发起。
    local: std::sync::atomic::AtomicBool,
    /// 传输层的运行时（见 [`super::conn::runtime`]）。会话的后台任务都派到这里。
    runtime: tokio::runtime::Handle,
}

impl Session {
    fn new(
        peer: PeerKey,
        alpn: &str,
        label: String,
        conn: Connection,
        runtime: tokio::runtime::Handle,
    ) -> Arc<Self> {
        let (incoming_tx, incoming) = mpsc::unbounded_channel();
        Arc::new(Self {
            peer,
            alpn: alpn.to_owned(),
            label,
            conn,
            incoming_tx,
            incoming: tokio::sync::Mutex::new(incoming),
            closed: watch::channel(None).0,
            local: std::sync::atomic::AtomicBool::new(false),
            runtime,
        })
    }

    /// 只记录一次关闭原因。
    fn end(&self, reason: &str) -> bool {
        self.closed.send_if_modified(|current| {
            current.is_none() && {
                *current = Some(reason.to_owned());
                true
            }
        })
    }
}

/// 上层协议眼中的一条连接：同一对设备、同一协议下的一个会话。
/// 克隆共享同一会话；最后一个克隆释放时会话关闭并通知对端。
#[derive(Clone)]
pub struct AlpnConnection(Arc<Held>);

struct Held {
    session: Arc<Session>,
    peers: Arc<Mutex<HashMap<PeerKey, PeerLink>>>,
}

impl AlpnConnection {
    fn new(session: Arc<Session>, peers: Arc<Mutex<HashMap<PeerKey, PeerLink>>>) -> Self {
        Self(Arc::new(Held { session, peers }))
    }
}

impl Held {
    /// 关闭会话并通知对端。已关闭时无效果。
    fn close(&self, reason: &str) {
        if !self.session.end(reason) {
            return;
        }
        self.session
            .local
            .store(true, std::sync::atomic::Ordering::Relaxed);
        if let Some(link) = lock(&self.peers).get_mut(&self.session.peer) {
            link.retire(&self.session.label);
        }
        let (conn, label, reason) = (
            self.session.conn.clone(),
            format!("{CLOSE}{}", self.session.label),
            reason.as_bytes()[..reason.len().min(REASON_LIMIT)].to_vec(),
        );
        // 运行时已停（进程退出阶段）时任务不会执行：对端会随对等连接断开得知。
        self.session.runtime.spawn(async move {
            if let Ok((mut send, _recv)) = conn.open_bi(&label).await {
                let _ = send.write_all(&reason).await;
                let _ = send.finish().await;
            }
        });
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        // 关闭码 0、无原因，写法与上层 `net` 的关闭原因编码一致：对端读到的是一次正常关闭。
        self.close("0:");
    }
}

impl AlpnConnection {
    pub fn remote_id(&self) -> PeerKey {
        self.0.session.peer
    }

    pub fn alpn(&self) -> &str {
        &self.0.session.alpn
    }

    /// 底层对等连接实际选用的对端地址。
    pub fn remote_addr(&self) -> SocketAddr {
        self.0.session.conn.remote_addr()
    }

    pub fn close_reason(&self) -> Option<String> {
        self.0.session.closed.borrow().clone()
    }

    /// 会话已关闭且关闭由本端发起。
    pub fn closed_locally(&self) -> bool {
        self.0
            .session
            .local
            .load(std::sync::atomic::Ordering::Relaxed)
    }

    /// 进程内区分会话用的标识。
    pub fn session_id(&self) -> usize {
        Arc::as_ptr(&self.0.session) as usize
    }

    /// 弱句柄：不延长会话与底层连接的存活。
    pub fn downgrade(&self) -> WeakAlpnConnection {
        WeakAlpnConnection(Arc::downgrade(&self.0))
    }

    pub async fn closed(&self) -> String {
        let mut closed = self.0.session.closed.subscribe();
        loop {
            if let Some(reason) = closed.borrow_and_update().clone() {
                return reason;
            }
            if closed.changed().await.is_err() {
                return String::from("endpoint stopped");
            }
        }
    }

    pub async fn open_bi(&self) -> io::Result<Streams> {
        if let Some(reason) = self.close_reason() {
            return Err(closed_error(&reason));
        }
        let conn = &self.0.session.conn;
        let begin = Instant::now();
        // ICE 口令由两台设备的公钥算出，每次都一样：对端进程重启后，它的探测包会让旧连接
        // 一直显示连通，加密通道却已经不在。等待期间一点加密数据都没来，才断开整条连接，
        // 好让下一次拨号重新建立；还有数据来往就只是线路忙，这一条流没开成而已。
        match tokio::time::timeout(OPEN_WAIT, conn.open_bi(&self.0.session.label)).await {
            Ok(opened) => opened,
            Err(_) => {
                if conn.heard() < begin {
                    conn.close("peer not responding");
                }
                Err(io::ErrorKind::TimedOut.into())
            }
        }
    }

    pub async fn accept_bi(&self) -> io::Result<Streams> {
        let mut closed = self.0.session.closed.subscribe();
        let mut incoming = self.0.session.incoming.lock().await;
        loop {
            if let Some(reason) = closed.borrow_and_update().clone() {
                return Err(closed_error(&reason));
            }
            tokio::select! {
                stream = incoming.recv() => return stream.ok_or_else(|| closed_error("session ended")),
                changed = closed.changed() => if changed.is_err() {
                    return Err(closed_error("endpoint stopped"));
                },
            }
        }
    }

    /// 关闭这个会话并通知对端；同一对设备间的其他会话不受影响。
    pub fn close(&self, reason: &str) {
        self.0.close(reason);
    }
}

/// [`AlpnConnection`] 的弱句柄。
#[derive(Clone)]
pub struct WeakAlpnConnection(std::sync::Weak<Held>);

impl WeakAlpnConnection {
    pub fn upgrade(&self) -> Option<AlpnConnection> {
        self.0.upgrade().map(AlpnConnection)
    }
}

struct PeerLink {
    conn: Connection,
    sessions: HashMap<String, Arc<Session>>,
    /// 最近关闭的会话标签。对端在得知关闭前发出的流会迟到，不能据此重新建出同名会话。
    retired: std::collections::VecDeque<String>,
}

/// 记住多少个已关闭的会话标签。标签是随机的，迟到的流只会在关闭后的片刻内出现。
const RETIRED_LIMIT: usize = 256;

impl PeerLink {
    fn new(conn: Connection) -> Self {
        Self {
            conn,
            sessions: HashMap::new(),
            retired: std::collections::VecDeque::new(),
        }
    }

    /// 摘掉一个会话并记下它的标签。
    fn retire(&mut self, label: &str) -> Option<Arc<Session>> {
        if self.retired.len() == RETIRED_LIMIT {
            self.retired.pop_front();
        }
        self.retired.push_back(label.to_owned());
        self.sessions.remove(label)
    }
}

struct Inner {
    transport: Transport,
    local_key: PeerKey,
    sign: Sign,
    permit: Permit,
    alpns: RwLock<HashSet<String>>,
    peers: Arc<Mutex<HashMap<PeerKey, PeerLink>>>,
    /// 有对等连接完成身份确认或结束时唤醒等待者。
    changed: Notify,
    reflexive: RwLock<Vec<SocketAddr>>,
    accepted_tx: mpsc::UnboundedSender<AlpnConnection>,
    accepted: tokio::sync::Mutex<mpsc::UnboundedReceiver<AlpnConnection>>,
    /// 传输层的运行时，见 [`Session::runtime`]。
    runtime: tokio::runtime::Handle,
}

/// 绑定在一个 UDP 地址上的端点。克隆共享同一端点。
#[derive(Clone)]
pub struct Endpoint(Arc<Inner>);

impl Endpoint {
    /// `alpns` 是本端愿意接入的协议标识；其余标识的入站流被直接丢弃。
    pub async fn bind(
        addr: SocketAddr,
        local_key: PeerKey,
        sign: Sign,
        alpns: &[&str],
        permit: Permit,
    ) -> io::Result<Self> {
        let passive = permit.clone();
        let transport = Transport::bind(
            addr,
            Arc::new(move |local, remote| {
                meet::resolve(&local_key, local, remote, |peer| passive(peer, None))
            }),
        )
        .await?;
        let runtime = super::conn::runtime()?.clone();
        let (accepted_tx, accepted) = mpsc::unbounded_channel();
        let endpoint = Self(Arc::new(Inner {
            transport,
            local_key,
            sign,
            permit,
            alpns: RwLock::new(alpns.iter().map(|a| (*a).to_owned()).collect()),
            peers: Arc::new(Mutex::new(HashMap::new())),
            changed: Notify::new(),
            reflexive: RwLock::new(Vec::new()),
            accepted_tx,
            accepted: tokio::sync::Mutex::new(accepted),
            runtime: runtime.clone(),
        }));
        let weak = Arc::downgrade(&endpoint.0);
        let transport = endpoint.0.transport.clone();
        runtime.spawn(async move {
            while let Some(conn) = transport.accept().await {
                let Some(inner) = weak.upgrade() else { return };
                inner.runtime.clone().spawn(async move {
                    let _ = Endpoint(inner).admit(conn).await;
                });
            }
        });
        Ok(endpoint)
    }

    pub fn local_addr(&self) -> SocketAddr {
        self.0.transport.local_addr()
    }

    /// 全部本机地址，主地址在最前。
    pub fn local_addrs(&self) -> &[SocketAddr] {
        self.0.transport.local_addrs()
    }

    /// 最近一次探测得到的外侧地址。
    pub fn reflexive_addrs(&self) -> Vec<SocketAddr> {
        self.0
            .reflexive
            .read()
            .map(|r| r.clone())
            .unwrap_or_default()
    }

    /// 与该设备的对等连接实际选用的对端地址；没有已确认身份的连接时为 `None`。
    pub fn remote_addr_of(&self, peer: &PeerKey) -> Option<SocketAddr> {
        lock(&self.0.peers)
            .get(peer)
            .filter(|l| l.conn.close_reason().is_none())
            .map(|l| l.conn.remote_addr())
    }

    /// 当前有已确认身份连接的设备。
    pub fn connected_peers(&self) -> Vec<PeerKey> {
        lock(&self.0.peers)
            .iter()
            .filter(|(_, l)| l.conn.close_reason().is_none())
            .map(|(k, _)| *k)
            .collect()
    }

    /// 断开全部对等连接（对端各自收到 `reason`），然后释放套接字。端点之后不再可用。
    pub async fn shutdown(&self, reason: &str) {
        let peers = lock(&self.0.peers).drain().collect::<Vec<_>>();
        let mut leaving = Vec::new();
        for (_, link) in peers {
            for session in link.sessions.values() {
                session.end(reason);
            }
            leaving.push(self.0.runtime.spawn(farewell(link.conn, reason.to_owned())));
        }
        self.0.changed.notify_waiters();
        for task in leaving {
            let _ = task.await;
        }
        self.0.transport.stop().await;
    }

    pub fn id(&self) -> PeerKey {
        self.0.local_key
    }

    /// 断开与某台设备的现有连接并结束其全部会话。它之后能否再连，由授权判定决定。
    pub fn revoke(&self, peer: PeerKey, reason: &str) {
        match lock(&self.0.peers).remove(&peer) {
            Some(link) => {
                for session in link.sessions.values() {
                    session.end(reason);
                }
                self.0.runtime.spawn(farewell(link.conn, reason.to_owned()));
            }
            // 尚未确认身份的连接：直接丢弃。
            None => self.0.transport.forget(peer),
        }
        self.0.changed.notify_waiters();
    }

    /// 从数据端口探测外侧地址，并记下结果供之后的建连使用。
    pub async fn probe(&self, servers: &[SocketAddr], timeout: Duration) -> Vec<Observation> {
        let seen = self.0.transport.probe(servers, timeout).await;
        let mut mapped = seen.iter().map(|o| o.mapped).collect::<Vec<_>>();
        mapped.sort();
        mapped.dedup();
        if let Ok(mut reflexive) = self.0.reflexive.write() {
            *reflexive = mapped;
        }
        seen
    }

    /// 从数据端口向这些地址各发一个小包，让本端的 NAT 与防火墙放行它们的来包。
    pub fn open(&self, targets: &[SocketAddr]) {
        self.0.transport.open(targets);
    }

    /// 生日打洞的执行阶段：按计划找出一对可达地址，返回对端的可达地址供随后的建连使用。
    pub async fn birthday(
        &self,
        peer: PeerKey,
        plan: &super::punch::Plan,
        tag: [u8; 16],
    ) -> io::Result<SocketAddr> {
        if !(self.0.permit)(&peer, None) {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        self.0
            .transport
            .birthday(
                peer,
                tag,
                &plan.targets,
                plan.extra_local_sockets,
                BIRTHDAY_WAIT,
            )
            .await
    }

    /// 与该设备之间当前是否有已确认身份的对等连接。
    pub fn is_connected(&self, peer: &PeerKey) -> bool {
        lock(&self.0.peers)
            .get(peer)
            .is_some_and(|l| l.conn.close_reason().is_none())
    }

    /// 等待对端发起的下一个会话。
    pub async fn accept(&self) -> Option<AlpnConnection> {
        self.0.accepted.lock().await.recv().await
    }

    /// 在与 `peer` 的对等连接上开一个 `alpn` 会话；没有对等连接时先按 `addrs` 建立。
    pub async fn connect(
        &self,
        peer: PeerKey,
        addrs: &[SocketAddr],
        alpn: &str,
        timeout: Duration,
    ) -> io::Result<AlpnConnection> {
        if !(self.0.permit)(&peer, Some(alpn)) {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        let conn = tokio::time::timeout(timeout, self.link(peer, addrs, timeout))
            .await
            .map_err(|_| io::Error::from(io::ErrorKind::TimedOut))??;
        let mut id = [0u8; 8];
        OsRng.fill_bytes(&mut id);
        let label = format!("{alpn}#{:016x}", u64::from_be_bytes(id));
        let session = Session::new(peer, alpn, label.clone(), conn, self.0.runtime.clone());
        match lock(&self.0.peers).get_mut(&peer) {
            Some(link) => link.sessions.insert(label, session.clone()),
            None => return Err(closed_error("peer disconnected")),
        };
        Ok(AlpnConnection::new(session, self.0.peers.clone()))
    }

    async fn link(
        &self,
        peer: PeerKey,
        addrs: &[SocketAddr],
        timeout: Duration,
    ) -> io::Result<Connection> {
        if peer == self.0.local_key {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "self connection",
            ));
        }
        loop {
            let waiting = self.0.changed.notified();
            if let Some(link) = lock(&self.0.peers).get(&peer)
                && link.conn.close_reason().is_none()
            {
                return Ok(link.conn.clone());
            }
            let link = Link {
                pairing: meet::pairing(&self.0.local_key, &peer),
                local_reflexive: self
                    .0
                    .reflexive
                    .read()
                    .map(|r| r.clone())
                    .unwrap_or_default(),
                remote_candidates: addrs.to_vec(),
            };
            // 建连与身份确认在端点自己的运行时里做完，不随调用者的等待一起取消：
            // 对端可能正用着同一条连接，调用者等不及就丢掉它会把对端也断开。
            let endpoint = self.clone();
            let dialed = self.0.runtime.spawn(async move {
                let conn = endpoint.0.transport.connect(link, timeout).await?;
                // 同一条对等连接可能同时被两个调用者拿到；`admit` 对重复的句柄是幂等的。
                endpoint.admit(conn).await
            });
            match dialed
                .await
                .unwrap_or_else(|_| Err(closed_error("endpoint stopped")))
            {
                Ok(()) => {}
                // 对等连接已连通但身份确认还在进行（或刚被对端发起）：等它登记或结束。
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => waiting.await,
                Err(e) => return Err(e),
            }
        }
    }

    /// 确认对端身份，登记对等连接并开始分发它的入站流。
    async fn admit(&self, conn: Connection) -> io::Result<()> {
        let peer = conn.peer();
        let _turn = conn.admitting().await;
        if lock(&self.0.peers)
            .get(&peer)
            .is_some_and(|l| l.conn.same(&conn))
        {
            return Ok(());
        }
        let sign = self.0.sign.clone();
        let result = auth::authenticate(&conn, self.0.local_key, |m| sign(m), AUTH_WAIT).await;
        if result.is_ok() {
            lock(&self.0.peers).insert(peer, PeerLink::new(conn.clone()));
            let inner = Arc::downgrade(&self.0);
            self.0.runtime.spawn(Self::demux(inner, conn.clone()));
        }
        self.0.changed.notify_waiters();
        result
    }

    async fn demux(inner: std::sync::Weak<Inner>, conn: Connection) {
        let peer = conn.peer();
        loop {
            let accepted = tokio::select! {
                accepted = conn.accept_bi() => accepted,
                _ = conn.closed() => Err(closed_error("closed")),
            };
            let Some(inner) = inner.upgrade() else { return };
            let Ok((label, send, recv)) = accepted else {
                let reason = conn
                    .close_reason()
                    .unwrap_or_else(|| String::from("peer disconnected"));
                let mut peers = lock(&inner.peers);
                if peers.get(&peer).is_some_and(|l| l.conn.same(&conn))
                    && let Some(link) = peers.remove(&peer)
                {
                    for session in link.sessions.values() {
                        session.end(&reason);
                    }
                }
                drop(peers);
                inner.changed.notify_waiters();
                return;
            };
            if label == CLOSE {
                // 对端即将断开整条连接：它上面的会话都以对端给出的原因结束。
                let link = {
                    let mut peers = lock(&inner.peers);
                    peers
                        .get(&peer)
                        .is_some_and(|l| l.conn.same(&conn))
                        .then(|| peers.remove(&peer))
                        .flatten()
                };
                let mut recv = recv;
                let reason = recv.read_to_end(REASON_LIMIT).await.unwrap_or_default();
                let reason = String::from_utf8_lossy(&reason);
                for session in link.iter().flat_map(|l| l.sessions.values()) {
                    session.end(&reason);
                }
                inner.changed.notify_waiters();
                return;
            }
            if let Some(target) = label.strip_prefix(CLOSE) {
                let session = lock(&inner.peers)
                    .get_mut(&peer)
                    .and_then(|l| l.retire(target));
                if let Some(session) = session {
                    let mut recv = recv;
                    inner.runtime.spawn(async move {
                        let reason = recv.read_to_end(REASON_LIMIT).await.unwrap_or_default();
                        session.end(&String::from_utf8_lossy(&reason));
                    });
                }
                continue;
            }
            let Some((alpn, _id)) = label.rsplit_once('#') else {
                continue;
            };
            if !inner.alpns.read().is_ok_and(|a| a.contains(alpn))
                || !(inner.permit)(&peer, Some(alpn))
            {
                // 未登记的协议或未获许可：两个半流在这里释放，对端看到的是流被重置。
                continue;
            }
            let (session, fresh) = {
                let mut peers = lock(&inner.peers);
                let Some(link) = peers.get_mut(&peer) else {
                    return;
                };
                match link.sessions.get(&label) {
                    Some(session) => (session.clone(), false),
                    // 已关闭会话的迟到流：两个半流在这里释放。
                    None if link.retired.contains(&label) => continue,
                    None => {
                        let session = Session::new(
                            peer,
                            alpn,
                            label.clone(),
                            conn.clone(),
                            inner.runtime.clone(),
                        );
                        link.sessions.insert(label, session.clone());
                        (session, true)
                    }
                }
            };
            let _ = session.incoming_tx.send((send, recv));
            if fresh {
                let _ = inner
                    .accepted_tx
                    .send(AlpnConnection::new(session, inner.peers.clone()));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_dalek::{Signer, SigningKey};

    const WAIT: Duration = Duration::from_secs(20);
    const ECHO: &str = "/gleanit/test/echo/1";
    const OTHER: &str = "/gleanit/test/other/1";

    struct Node {
        key: PeerKey,
        endpoint: Endpoint,
        /// 被许可的 `(设备, 协议)`；协议为空串表示该设备的全部协议。
        allowed: Arc<Mutex<Vec<(PeerKey, &'static str)>>>,
    }

    impl Node {
        fn allow(&self, peer: PeerKey, alpn: &'static str) {
            lock(&self.allowed).push((peer, alpn));
        }
    }

    async fn node(seed: u8, alpns: &[&str]) -> io::Result<Node> {
        let signing = SigningKey::from_bytes(&[seed; 32]);
        let key = signing.verifying_key().to_bytes();
        let sign: Sign = Arc::new(move |m| Ok(signing.sign(m).to_bytes()));
        let allowed = Arc::new(Mutex::new(Vec::<(PeerKey, &'static str)>::new()));
        let list = allowed.clone();
        let permit: Permit = Arc::new(move |peer, alpn| {
            lock(&list)
                .iter()
                .any(|(p, a)| p == peer && alpn.is_none_or(|x| a.is_empty() || *a == x))
        });
        let at = SocketAddr::from(([127, 0, 0, 1], 0));
        let endpoint = Endpoint::bind(at, key, sign, alpns, permit).await?;
        Ok(Node {
            key,
            endpoint,
            allowed,
        })
    }

    async fn pair() -> io::Result<(Node, Node)> {
        let (a, b) = (
            node(1, &[ECHO, OTHER]).await?,
            node(2, &[ECHO, OTHER]).await?,
        );
        a.allow(b.key, "");
        b.allow(a.key, "");
        Ok((a, b))
    }

    async fn echo_once(conn: &AlpnConnection) -> io::Result<()> {
        let (mut send, mut recv) = conn.accept_bi().await?;
        let body = recv.read_to_end(1024).await?;
        send.write_all(&body).await?;
        send.finish().await
    }

    async fn ask(conn: &AlpnConnection, body: &[u8]) -> io::Result<Vec<u8>> {
        let (mut send, mut recv) = conn.open_bi().await?;
        send.write_all(body).await?;
        send.finish().await?;
        recv.read_to_end(1024).await
    }

    #[tokio::test]
    async fn dial_by_key_then_many_streams_on_one_session() -> io::Result<()> {
        let (a, b) = pair().await?;
        let to_b = [b.endpoint.local_addr()];
        let client = a.endpoint.connect(b.key, &to_b, ECHO, WAIT).await?;
        assert_eq!(client.remote_id(), b.key);
        // 会话在第一条流到达时才对接入方可见，所以首问与接入并行。
        let (reply, served) = tokio::join!(ask(&client, b"first"), async {
            let s = b
                .endpoint
                .accept()
                .await
                .ok_or_else(|| closed_error("none"))?;
            echo_once(&s).await?;
            io::Result::Ok(s)
        });
        let server = served?;
        assert_eq!(reply?, b"first");
        assert_eq!((server.remote_id(), server.alpn()), (a.key, ECHO));
        assert!(a.endpoint.is_connected(&b.key) && b.endpoint.is_connected(&a.key));
        for round in 0..3u8 {
            let body = [round; 9];
            let (reply, served) = tokio::join!(ask(&client, &body), echo_once(&server));
            served?;
            assert_eq!(reply?, vec![round; 9]);
        }
        Ok(())
    }

    #[tokio::test]
    async fn sessions_are_independent_and_close_is_seen_by_the_peer() -> io::Result<()> {
        let (a, b) = pair().await?;
        let to_b = [b.endpoint.local_addr()];
        let first = a.endpoint.connect(b.key, &to_b, ECHO, WAIT).await?;
        let second = a.endpoint.connect(b.key, &[], OTHER, WAIT).await?;
        // 会话在第一条流到达时才对接入方可见。
        let (r1, r2) = tokio::join!(ask(&first, b"one"), async {
            let s = b
                .endpoint
                .accept()
                .await
                .ok_or_else(|| closed_error("none"))?;
            echo_once(&s).await?;
            io::Result::Ok(s)
        });
        let (served_first, _) = (r2?, r1?);
        let (r1, r2) = tokio::join!(ask(&second, b"two"), async {
            let s = b
                .endpoint
                .accept()
                .await
                .ok_or_else(|| closed_error("none"))?;
            echo_once(&s).await?;
            io::Result::Ok(s)
        });
        let (served_second, _) = (r2?, r1?);
        assert_eq!((served_first.alpn(), served_second.alpn()), (ECHO, OTHER));
        first.close("done with echo");
        assert_eq!(
            tokio::time::timeout(WAIT, served_first.closed())
                .await
                .ok()
                .as_deref(),
            Some("done with echo")
        );
        assert!(first.open_bi().await.is_err());
        // 另一个会话与底层对等连接不受影响。
        assert_eq!(served_second.close_reason(), None);
        let (reply, served) = tokio::join!(ask(&second, b"still"), echo_once(&served_second));
        served?;
        assert_eq!(reply?, b"still");
        Ok(())
    }

    #[tokio::test]
    async fn both_sides_dialing_at_once_end_up_on_one_link() -> io::Result<()> {
        let (a, b) = pair().await?;
        let to_a = [a.endpoint.local_addr()];
        let to_b = [b.endpoint.local_addr()];
        let (ab, ba) = tokio::join!(
            a.endpoint.connect(b.key, &to_b, ECHO, WAIT),
            b.endpoint.connect(a.key, &to_a, ECHO, WAIT)
        );
        let (ab, ba) = (ab?, ba?);
        let (r, s) = tokio::join!(ask(&ab, b"a->b"), async {
            let s = b
                .endpoint
                .accept()
                .await
                .ok_or_else(|| closed_error("none"))?;
            echo_once(&s).await
        });
        s?;
        assert_eq!(r?, b"a->b");
        let (r, s) = tokio::join!(ask(&ba, b"b->a"), async {
            let s = a
                .endpoint
                .accept()
                .await
                .ok_or_else(|| closed_error("none"))?;
            echo_once(&s).await
        });
        s?;
        assert_eq!(r?, b"b->a");
        Ok(())
    }

    #[tokio::test]
    async fn unknown_devices_unlisted_and_unpermitted_protocols_are_refused() -> io::Result<()> {
        let (a, b) = (node(1, &[ECHO, OTHER]).await?, node(2, &[ECHO]).await?);
        let to_b = [b.endpoint.local_addr()];
        let short = Duration::from_secs(2);
        // 本端不许可的拨出直接被拒，不发任何报文。
        let err = a.endpoint.connect(b.key, &to_b, ECHO, short).await.err();
        assert_eq!(err.map(|e| e.kind()), Some(io::ErrorKind::PermissionDenied));
        a.allow(b.key, "");
        // b 不认可 a：a 得不到任何应答。
        let err = a.endpoint.connect(b.key, &to_b, ECHO, short).await.err();
        assert_eq!(err.map(|e| e.kind()), Some(io::ErrorKind::TimedOut));
        // b 只许可 a 的 ECHO。OTHER 既未被 b 登记也未获许可：流被重置，接入队列里没有会话。
        b.allow(a.key, ECHO);
        let other = a.endpoint.connect(b.key, &to_b, OTHER, WAIT).await?;
        assert!(ask(&other, b"x").await.is_err());
        let echo = a.endpoint.connect(b.key, &[], ECHO, WAIT).await?;
        let (reply, served) = tokio::join!(ask(&echo, b"ok"), async {
            let s = b
                .endpoint
                .accept()
                .await
                .ok_or_else(|| closed_error("none"))?;
            assert_eq!(s.alpn(), ECHO);
            echo_once(&s).await
        });
        served?;
        assert_eq!(reply?, b"ok");
        Ok(())
    }

    #[tokio::test]
    async fn revoking_a_device_ends_its_sessions_and_blocks_redial() -> io::Result<()> {
        let (a, b) = pair().await?;
        let to_b = [b.endpoint.local_addr()];
        let client = a.endpoint.connect(b.key, &to_b, ECHO, WAIT).await?;
        let (reply, served) = tokio::join!(ask(&client, b"hi"), async {
            let s = b
                .endpoint
                .accept()
                .await
                .ok_or_else(|| closed_error("none"))?;
            echo_once(&s).await?;
            io::Result::Ok(s)
        });
        let (server, _) = (served?, reply?);
        lock(&b.allowed).clear();
        b.endpoint.revoke(a.key, "device revoked");
        assert_eq!(server.close_reason().as_deref(), Some("device revoked"));
        assert!(tokio::time::timeout(WAIT, client.closed()).await.is_ok());
        assert!(!b.endpoint.is_connected(&a.key));
        let err = a
            .endpoint
            .connect(b.key, &to_b, ECHO, Duration::from_secs(2))
            .await
            .err();
        assert_eq!(err.map(|e| e.kind()), Some(io::ErrorKind::TimedOut));
        Ok(())
    }

    /// 一条流被对端拒收后，紧接着在同一条对等连接上开的流不受它影响。
    #[tokio::test]
    async fn a_refused_stream_does_not_disturb_the_next_one() -> io::Result<()> {
        let (a, b) = (
            node(1, &[ECHO, OTHER]).await?,
            node(2, &[ECHO, OTHER]).await?,
        );
        a.allow(b.key, "");
        b.allow(a.key, ECHO);
        let to_b = [b.endpoint.local_addr()];
        for round in 0..40u8 {
            let refused = a.endpoint.connect(b.key, &to_b, OTHER, WAIT).await?;
            assert!(ask(&refused, b"x").await.is_err(), "round {round}");
            let echo = a.endpoint.connect(b.key, &[], ECHO, WAIT).await?;
            let body = [round; 4];
            let (reply, served) = tokio::join!(ask(&echo, &body), async {
                let s = b
                    .endpoint
                    .accept()
                    .await
                    .ok_or_else(|| closed_error("none"))?;
                echo_once(&s).await
            });
            served?;
            assert_eq!(reply?, vec![round; 4], "round {round}");
        }
        Ok(())
    }

    /// 接入方关闭会话并撤回许可后，拨号方在旧会话上的请求失败；许可恢复后新会话立即可用。
    #[tokio::test]
    async fn a_session_closed_by_the_acceptor_does_not_disturb_its_successor() -> io::Result<()> {
        let (a, b) = pair().await?;
        let to_b = [b.endpoint.local_addr()];
        let serve = |b: &Node| {
            let endpoint = b.endpoint.clone();
            async move {
                let s = endpoint
                    .accept()
                    .await
                    .ok_or_else(|| closed_error("none"))?;
                echo_once(&s).await?;
                io::Result::Ok(s)
            }
        };
        for round in 0..60u8 {
            let body = [round; 4];
            let old = a.endpoint.connect(b.key, &to_b, ECHO, WAIT).await?;
            let (reply, served) = tokio::join!(ask(&old, &body), serve(&b));
            let (served, _) = (served?, reply?);
            lock(&b.allowed).clear();
            served.close("403:00");
            assert!(ask(&old, &body).await.is_err(), "round {round}");
            b.allow(a.key, "");
            let new = a.endpoint.connect(b.key, &[], ECHO, WAIT).await?;
            let (reply, served) = tokio::join!(ask(&new, &body), serve(&b));
            served?;
            assert_eq!(reply?, body, "round {round}");
        }
        Ok(())
    }

    /// 两端同时关闭一条刚开的流后，紧接着开的流不受影响。
    #[tokio::test]
    async fn closing_a_stream_from_both_ends_does_not_disturb_the_next_one() -> io::Result<()> {
        let (a, b) = (
            node(1, &[ECHO, OTHER]).await?,
            node(2, &[ECHO, OTHER]).await?,
        );
        a.allow(b.key, "");
        b.allow(a.key, ECHO);
        let to_b = [b.endpoint.local_addr()];
        let refused = a.endpoint.connect(b.key, &to_b, OTHER, WAIT).await?;
        for round in 0..80u8 {
            // b 拒收这条流的同时，a 也放手。
            drop(refused.open_bi().await?);
            let body = [round; 4];
            let echo = a.endpoint.connect(b.key, &[], ECHO, WAIT).await?;
            let (reply, served) = tokio::join!(ask(&echo, &body), async {
                let s = b
                    .endpoint
                    .accept()
                    .await
                    .ok_or_else(|| closed_error("none"))?;
                echo_once(&s).await
            });
            served?;
            assert_eq!(reply?, body, "round {round}");
        }
        Ok(())
    }

    /// 对端进程没有道别就没了（断电、被杀），又用同一把密钥从新端口回来：两边都要能重新连上。
    #[tokio::test]
    async fn a_peer_that_vanished_and_restarted_is_reached_again() -> io::Result<()> {
        let (a, b) = pair().await?;
        let old = a
            .endpoint
            .connect(b.key, &[b.endpoint.local_addr()], ECHO, WAIT)
            .await?;
        let (reply, served) = tokio::join!(ask(&old, b"before"), async {
            let s = b
                .endpoint
                .accept()
                .await
                .ok_or_else(|| closed_error("none"))?;
            echo_once(&s).await
        });
        served?;
        assert_eq!(reply?, b"before");
        b.endpoint.0.transport.vanish();
        let again = node(2, &[ECHO, OTHER]).await?;
        again.allow(a.key, "");
        let (to_a, to_b) = ([a.endpoint.local_addr()], [again.endpoint.local_addr()]);
        // 重启的一端不停拨号，它的探测包会让旧连接看起来仍然连通。
        let dialer = again.endpoint.clone();
        let key = a.key;
        let dialing = tokio::spawn(async move {
            loop {
                let _held = dialer
                    .connect(key, &to_a, OTHER, Duration::from_secs(4))
                    .await;
                tokio::time::sleep(Duration::from_millis(500)).await;
            }
        });
        let started = tokio::time::Instant::now();
        let reached = tokio::time::timeout(Duration::from_secs(40), async {
            loop {
                let Ok(conn) = a
                    .endpoint
                    .connect(again.key, &to_b, ECHO, Duration::from_secs(4))
                    .await
                else {
                    continue;
                };
                let echo = async {
                    let s = again
                        .endpoint
                        .accept()
                        .await
                        .ok_or_else(|| closed_error("none"))?;
                    echo_once(&s).await
                };
                let round = async { tokio::try_join!(ask(&conn, b"after"), echo) };
                if let Ok(Ok((reply, ()))) =
                    tokio::time::timeout(Duration::from_secs(4), round).await
                {
                    return reply;
                }
            }
        })
        .await;
        dialing.abort();
        println!("reached after {:?}", started.elapsed());
        assert_eq!(reached.ok().as_deref(), Some(&b"after"[..]));
        Ok(())
    }
}
