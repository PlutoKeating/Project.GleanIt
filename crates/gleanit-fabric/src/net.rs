//! 上层协议使用的网络类型：端点、设备地址、连接与流。
//!
//! 这是 [`crate::transport`] 之上的一层薄封装，提供“按设备公钥拨号、按协议标识接入”的
//! 连接语义。一条 [`Connection`] 是同一对设备、同一协议下的一个会话；关闭它不影响其他会话。

use crate::transport::{
    conn,
    endpoint::{self as inner, AlpnConnection, WeakAlpnConnection},
    stun::Observation,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt, io,
    net::SocketAddr,
    str::FromStr,
    sync::{
        Arc, RwLock,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tokio::sync::oneshot;

pub use inner::{Permit, Sign};

/// 主动建连与开会话的默认等待上限。调用方通常在外层另设更短的期限。
const CONNECT_WAIT: Duration = Duration::from_secs(20);

/// 设备的网络身份：它的 Ed25519 公钥。
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct EndpointId([u8; 32]);

impl EndpointId {
    pub fn from_bytes(bytes: &[u8; 32]) -> Result<Self, InvalidEndpointId> {
        // 与签名验证使用同一套解码，拒绝不是曲线点的字节。
        ed25519_dalek::VerifyingKey::from_bytes(bytes)
            .map(|_| Self(*bytes))
            .map_err(|_| InvalidEndpointId)
    }

    pub fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }

    /// 日志里用的短形式：前 5 个字节的十六进制。
    pub fn fmt_short(&self) -> String {
        gleanit_crypto::hex_encode(&self.0[..5])
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InvalidEndpointId;

impl fmt::Display for InvalidEndpointId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("invalid endpoint id")
    }
}

impl std::error::Error for InvalidEndpointId {}

impl fmt::Display for EndpointId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&gleanit_crypto::hex_encode(&self.0))
    }
}

impl fmt::Debug for EndpointId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "EndpointId({})", self.fmt_short())
    }
}

impl FromStr for EndpointId {
    type Err = InvalidEndpointId;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let bytes =
            gleanit_crypto::hex_decode_fixed("endpoint id", s).map_err(|_| InvalidEndpointId)?;
        Self::from_bytes(&bytes)
    }
}

/// 一台设备及其已知的直达地址。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EndpointAddr {
    pub id: EndpointId,
    addrs: BTreeSet<SocketAddr>,
}

impl EndpointAddr {
    pub fn new(id: EndpointId) -> Self {
        Self {
            id,
            addrs: BTreeSet::new(),
        }
    }

    pub fn with_ip_addr(mut self, addr: SocketAddr) -> Self {
        self.addrs.insert(addr);
        self
    }

    pub fn ip_addrs(&self) -> impl Iterator<Item = &SocketAddr> {
        self.addrs.iter()
    }
}

impl From<EndpointId> for EndpointAddr {
    fn from(id: EndpointId) -> Self {
        Self::new(id)
    }
}

/// 会话关闭码。随关闭原因一起送达对端。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VarInt(u32);

impl From<u32> for VarInt {
    fn from(code: u32) -> Self {
        Self(code)
    }
}

/// 对端关闭会话时给出的关闭码与原因。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ApplicationClose {
    pub error_code: VarInt,
    pub reason: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConnectionError {
    /// 对端关闭了这个会话。
    ApplicationClosed(ApplicationClose),
    /// 本端关闭了这个会话。
    LocallyClosed,
    /// 底层连接断开，或对端给出的关闭原因无法解析。
    ConnectionLost(String),
}

impl fmt::Display for ConnectionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ApplicationClosed(c) => write!(
                f,
                "closed by peer ({}): {}",
                c.error_code.0,
                String::from_utf8_lossy(&c.reason)
            ),
            Self::LocallyClosed => f.write_str("closed locally"),
            Self::ConnectionLost(reason) => write!(f, "connection lost: {reason}"),
        }
    }
}

impl std::error::Error for ConnectionError {}

fn lost(e: io::Error) -> ConnectionError {
    ConnectionError::ConnectionLost(e.to_string())
}

/// 关闭原因在线上的形式：十进制关闭码、冒号、原因的十六进制。
fn encode_close(code: VarInt, reason: &[u8]) -> String {
    format!("{}:{}", code.0, gleanit_crypto::hex_encode(reason))
}

fn decode_close(raw: &str) -> Option<ApplicationClose> {
    let (code, reason) = raw.split_once(':')?;
    Some(ApplicationClose {
        error_code: VarInt(code.parse().ok()?),
        reason: gleanit_crypto::hex_decode("close reason", reason).ok()?,
    })
}

/// 同一对设备、同一协议下的一个会话。克隆共享同一会话。
#[derive(Clone)]
pub struct Connection {
    inner: AlpnConnection,
    alpn: Arc<[u8]>,
}

impl Connection {
    fn new(inner: AlpnConnection) -> Self {
        let alpn = Arc::from(inner.alpn().as_bytes());
        Self { inner, alpn }
    }

    pub fn remote_id(&self) -> EndpointId {
        EndpointId(self.inner.remote_id())
    }

    pub fn alpn(&self) -> &[u8] {
        &self.alpn
    }

    /// 底层对等连接实际选用的对端地址。这里不存在中继路径，它总是对端的直达地址。
    pub fn remote_addr(&self) -> SocketAddr {
        self.inner.remote_addr()
    }

    /// 进程内区分会话用的标识，只作内存里的查找键。
    pub fn stable_id(&self) -> usize {
        self.inner.session_id()
    }

    pub fn close(&self, code: VarInt, reason: &[u8]) {
        self.inner.close(&encode_close(code, reason));
    }

    pub fn close_reason(&self) -> Option<ConnectionError> {
        let raw = self.inner.close_reason()?;
        Some(if self.inner.closed_locally() {
            ConnectionError::LocallyClosed
        } else {
            decode_close(&raw)
                .map(ConnectionError::ApplicationClosed)
                .unwrap_or(ConnectionError::ConnectionLost(raw))
        })
    }

    pub async fn closed(&self) -> ConnectionError {
        self.inner.closed().await;
        self.close_reason()
            .unwrap_or_else(|| ConnectionError::ConnectionLost(String::from("closed")))
    }

    pub async fn open_bi(&self) -> Result<(SendStream, RecvStream), ConnectionError> {
        let (send, recv) = self.inner.open_bi().await.map_err(lost)?;
        Ok((SendStream::new(send), RecvStream::new(recv, &self.inner)))
    }

    pub async fn accept_bi(&self) -> Result<(SendStream, RecvStream), ConnectionError> {
        let (send, recv) = self.inner.accept_bi().await.map_err(lost)?;
        Ok((SendStream::new(send), RecvStream::new(recv, &self.inner)))
    }

    pub fn weak_handle(&self) -> WeakConnectionHandle {
        WeakConnectionHandle(self.inner.downgrade())
    }
}

#[derive(Clone)]
pub struct WeakConnectionHandle(WeakAlpnConnection);

impl WeakConnectionHandle {
    pub fn upgrade(&self) -> Option<Connection> {
        self.0.upgrade().map(Connection::new)
    }
}

pub struct SendStream {
    inner: conn::SendStream,
    finishing: Option<oneshot::Receiver<io::Result<()>>>,
}

impl SendStream {
    fn new(inner: conn::SendStream) -> Self {
        Self {
            inner,
            finishing: None,
        }
    }

    pub async fn write_all(&mut self, buf: &[u8]) -> io::Result<()> {
        self.inner.write_all(buf).await
    }

    /// 告知对端不再有数据。立即返回；要等结束标记进入发送缓冲，再调用 [`Self::stopped`]。
    pub fn finish(&mut self) -> io::Result<()> {
        if let Some(accepted) = self.inner.finish_later()? {
            self.finishing = Some(accepted);
        }
        Ok(())
    }

    /// 等到此前写入的全部数据与结束标记都已交给发送缓冲。
    pub async fn stopped(&mut self) -> io::Result<()> {
        match self.finishing.take() {
            Some(accepted) => accepted
                .await
                .map_err(|_| io::Error::from(io::ErrorKind::ConnectionAborted))?,
            None => Ok(()),
        }
    }
}

pub struct RecvStream {
    inner: conn::RecvStream,
    session: WeakAlpnConnection,
}

/// 对端关闭会话时，流的重置与关闭通知走不同的流，先后不定。读失败后等这么久，
/// 让调用方随后读到的关闭原因是对端给出的那个，而不是“连接丢失”。
const CLOSE_NOTICE_WAIT: Duration = Duration::from_millis(250);

impl RecvStream {
    fn new(inner: conn::RecvStream, session: &AlpnConnection) -> Self {
        Self {
            inner,
            session: session.downgrade(),
        }
    }

    async fn settle<T>(&self, result: io::Result<T>) -> io::Result<T> {
        // 只在流被对端中止时等：超出长度上限、提前结束这类错误与会话是否关闭无关。
        if result
            .as_ref()
            .is_err_and(|e| e.kind() == io::ErrorKind::ConnectionAborted)
            && let Some(session) = self.session.upgrade()
            && session.close_reason().is_none()
        {
            let _ = tokio::time::timeout(CLOSE_NOTICE_WAIT, session.closed()).await;
        }
        result
    }

    pub async fn read(&mut self, buf: &mut [u8]) -> io::Result<Option<usize>> {
        let result = self.inner.read(buf).await;
        self.settle(result).await
    }

    pub async fn read_exact(&mut self, buf: &mut [u8]) -> io::Result<()> {
        let result = self.inner.read_exact(buf).await;
        self.settle(result).await
    }

    pub async fn read_to_end(&mut self, limit: usize) -> io::Result<Vec<u8>> {
        let result = self.inner.read_to_end(limit).await;
        self.settle(result).await
    }
}

struct Shared {
    inner: inner::Endpoint,
    id: EndpointId,
    /// 各设备的已知直达地址：局域网发现、虚拟网、手动登记与会合结果都写到这里。
    book: RwLock<BTreeMap<EndpointId, BTreeSet<SocketAddr>>>,
    /// 本机可被直达的额外地址（虚拟网网卡等）。
    external: RwLock<BTreeSet<SocketAddr>>,
    closed: AtomicBool,
}

/// 绑定在一个 UDP 地址上的端点。克隆共享同一端点。
#[derive(Clone)]
pub struct Endpoint(Arc<Shared>);

impl Endpoint {
    /// `alpns` 是本端愿意接入的协议标识。`permit` 每次建连、每个新会话都会被询问。
    pub async fn bind(
        addr: SocketAddr,
        id: EndpointId,
        sign: Sign,
        alpns: &[&[u8]],
        permit: Permit,
    ) -> io::Result<Self> {
        let alpns = alpns
            .iter()
            .map(|a| std::str::from_utf8(a))
            .collect::<Result<Vec<_>, _>>()
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "non-UTF-8 ALPN"))?;
        let inner = inner::Endpoint::bind(addr, id.0, sign, &alpns, permit).await?;
        Ok(Self(Arc::new(Shared {
            inner,
            id,
            book: RwLock::new(BTreeMap::new()),
            external: RwLock::new(BTreeSet::new()),
            closed: AtomicBool::new(false),
        })))
    }

    /// 在回环地址上绑定一个只用于诊断与测试的端点：密钥由 `seed` 给出，认可任何对端与协议。
    /// 对端是否接受它，仍由对端自己的授权判定决定。
    pub async fn bind_local(seed: &[u8; 32], alpns: &[&[u8]]) -> io::Result<Self> {
        use ed25519_dalek::Signer;
        let key = ed25519_dalek::SigningKey::from_bytes(seed);
        let id = EndpointId(key.verifying_key().to_bytes());
        let sign: Sign = Arc::new(move |message| Ok(key.sign(message).to_bytes()));
        let at = SocketAddr::from(([127, 0, 0, 1], 0));
        Self::bind(at, id, sign, alpns, Arc::new(|_, _| true)).await
    }

    pub fn id(&self) -> EndpointId {
        self.0.id
    }

    pub fn local_addr(&self) -> SocketAddr {
        self.0.inner.local_addr()
    }

    pub fn bound_sockets(&self) -> Vec<SocketAddr> {
        self.0.inner.local_addrs().to_vec()
    }

    /// 本端可公布给对端的地址：全部本机地址、探测到的外侧地址与登记的额外地址。
    pub fn addr(&self) -> EndpointAddr {
        let mut addr = EndpointAddr::new(self.0.id);
        for a in self.0.inner.local_addrs() {
            addr = addr.with_ip_addr(*a);
        }
        for a in self.0.inner.reflexive_addrs() {
            addr = addr.with_ip_addr(a);
        }
        if let Ok(external) = self.0.external.read() {
            for a in external.iter() {
                addr = addr.with_ip_addr(*a);
            }
        }
        addr
    }

    pub fn add_external_addr(&self, addr: SocketAddr) {
        if let Ok(mut external) = self.0.external.write() {
            external.insert(addr);
        }
    }

    /// 记下某台设备的直达地址，之后按公钥拨号时使用。
    pub fn add_peer_addr(&self, addr: &EndpointAddr) {
        if let Ok(mut book) = self.0.book.write() {
            book.entry(addr.id)
                .or_default()
                .extend(addr.ip_addrs().copied());
        }
    }

    pub fn known_addrs(&self, id: &EndpointId) -> Vec<SocketAddr> {
        self.0
            .book
            .read()
            .ok()
            .and_then(|b| b.get(id).map(|s| s.iter().copied().collect()))
            .unwrap_or_default()
    }

    pub async fn probe(&self, servers: &[SocketAddr], timeout: Duration) -> Vec<Observation> {
        self.0.inner.probe(servers, timeout).await
    }

    pub fn is_connected(&self, id: &EndpointId) -> bool {
        self.0.inner.is_connected(&id.0)
    }

    /// 与该设备的对等连接实际选用的对端地址。
    pub fn remote_addr_of(&self, id: &EndpointId) -> Option<SocketAddr> {
        self.0.inner.remote_addr_of(&id.0)
    }

    pub fn connected_peers(&self) -> Vec<EndpointId> {
        self.0
            .inner
            .connected_peers()
            .into_iter()
            .map(EndpointId)
            .collect()
    }

    /// 断开与某台设备的对等连接并结束其全部会话。
    pub fn disconnect(&self, id: &EndpointId, code: VarInt, reason: &[u8]) {
        self.0.inner.revoke(id.0, &encode_close(code, reason));
    }

    /// 在与 `addr.id` 的对等连接上开一个 `alpn` 会话。
    /// 尚无对等连接时，用 `addr` 里的地址加上此前记下的地址建立。
    pub async fn connect(
        &self,
        addr: impl Into<EndpointAddr>,
        alpn: &[u8],
    ) -> Result<Connection, ConnectionError> {
        if self.is_closed() {
            return Err(ConnectionError::LocallyClosed);
        }
        let addr = addr.into();
        let alpn = std::str::from_utf8(alpn)
            .map_err(|_| ConnectionError::ConnectionLost(String::from("non-UTF-8 ALPN")))?;
        let mut addrs = addr.ip_addrs().copied().collect::<BTreeSet<_>>();
        addrs.extend(self.known_addrs(&addr.id));
        let addrs = addrs.into_iter().collect::<Vec<_>>();
        self.0
            .inner
            .connect(addr.id.0, &addrs, alpn, CONNECT_WAIT)
            .await
            .map(Connection::new)
            .map_err(lost)
    }

    /// 生日打洞：按计划找出一对可达地址，返回对端的可达地址供随后的建连使用。
    pub async fn birthday(
        &self,
        id: EndpointId,
        plan: &crate::transport::punch::Plan,
        tag: [u8; 16],
    ) -> io::Result<SocketAddr> {
        self.0.inner.birthday(id.0, plan, tag).await
    }

    /// 等待对端发起的下一个会话。端点关闭后返回 `None`。
    pub async fn accept(&self) -> Option<Connection> {
        if self.is_closed() {
            return None;
        }
        self.0.inner.accept().await.map(Connection::new)
    }

    pub fn is_closed(&self) -> bool {
        self.0.closed.load(Ordering::Relaxed)
    }

    pub async fn close(&self) {
        if !self.0.closed.swap(true, Ordering::Relaxed) {
            self.0
                .inner
                .shutdown(&encode_close(VarInt(0), b"shutdown"))
                .await;
        }
    }
}
