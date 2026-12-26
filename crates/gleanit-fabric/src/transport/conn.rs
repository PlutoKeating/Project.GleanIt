//! 自有 UDP 套接字上的对等连接：一个驱动任务持有套接字与全部连接状态。
//!
//! - 公共 STUN 服务器的应答与连接流量共用同一端口：事务号挂在探测表里的交给探测，其余交给连接。
//! - 连接用 str0m 的直连接口建立，不经 SDP。每个对端设备至多一条连接，以其设备公钥为键。
//! - 这一层不验证对端身份：DTLS 指纹在握手后读出并交给上层，由上层在连接内用设备签名互相确认。
//! - 对端先发来连通检查时，由调用方提供的判定函数决定是否被动建连，因此局域网与虚拟网直连不需要云端会合。
//! - 这里从不构造中继候选，也不实现 TURN，所有报文都由本套接字直接发往对端地址。
//! - 一条“流”是一个可靠有序的数据通道。消息首字节区分数据与结束标记。

use super::stun::{self, Observation, TransactionId};
use std::{
    collections::{HashMap, VecDeque},
    io,
    net::SocketAddr,
    sync::Arc,
    time::{Duration, Instant},
};
use str0m::{
    Candidate, Event, IceConnectionState, IceCreds, Input, Output, Rtc, RtcConfig,
    channel::{ChannelConfig, ChannelId},
    config::{CryptoProvider, DtlsCert, Fingerprint},
    ice::StunMessage,
    net::{Protocol, Receive},
};
use tokio::{
    net::UdpSocket,
    sync::{mpsc, oneshot, watch},
};

const DATA: u8 = 0;
const FIN: u8 = 1;
/// 接收方放手：请开流的一方关闭这条流。数据通道只由开它的一方关闭，
/// 两端同时关闭同一条通道会让紧接着新开的通道被一并重置。
const RST: u8 = 2;
/// 单条消息的载荷上限；加上首字节后不超过各实现都接受的 16KiB。
const CHUNK: usize = 16 * 1024 - 1;
/// 在途与待发字节的上限，与 SCTP 默认的 1 MiB 接收窗口一致。
const SCTP_BUFFER: usize = 1 << 20;
/// 发送积压的范围。上限比 SCTP 的缓冲少一条消息，由我们先停手，测速才不会漏掉。
const MAX_BACKLOG: usize = SCTP_BUFFER - 2 * CHUNK;
const MIN_BACKLOG: usize = 64 << 10;
const HORIZON: Duration = Duration::from_secs(1);
const HASH: &str = "sha-256";

/// 绑定一个收发端口，接收缓冲要装得下对端一整份积压；系统给得少时照样能用。
pub(crate) async fn bind(at: SocketAddr) -> io::Result<UdpSocket> {
    let socket = UdpSocket::bind(at).await?;
    let _ = socket2::SockRef::from(&socket).set_recv_buffer_size(2 * SCTP_BUFFER);
    Ok(socket)
}

fn lost(reason: &str) -> io::Error {
    io::Error::new(io::ErrorKind::ConnectionAborted, reason.to_owned())
}

fn gone() -> io::Error {
    lost("transport stopped")
}

/// 与某个对端设备建连所需的固定参数。两端各自由双方公钥算出，互为镜像。
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Pairing {
    /// 对端设备公钥，连接以它为键。
    pub peer: [u8; 32],
    /// ICE 控制方、DTLS 主动方与 SCTP 客户端由同一个布尔值决定；两端必须相反。
    pub controlling: bool,
    pub local_ice: (String, String),
    pub remote_ice: (String, String),
}

/// 一次主动建连：固定参数加上这一次要尝试的地址。
#[derive(Clone, Debug)]
pub struct Link {
    pub pairing: Pairing,
    /// 本端经 STUN 或端口映射得到的外侧地址。
    pub local_reflexive: Vec<SocketAddr>,
    /// 对端的目标地址：打洞计划的输出，或局域网、虚拟网上的直达地址。
    pub remote_candidates: Vec<SocketAddr>,
}

/// 被动建连的判定：给出连通检查里的 `(本端用户名片段, 对端用户名片段)`，
/// 返回该对端的固定参数表示允许接入，返回 `None` 表示丢弃。每次收到无主报文时调用，结果不缓存。
pub type Resolver = Arc<dyn Fn(&str, &str) -> Option<Pairing> + Send + Sync>;

/// 生日打洞的探测帧：固定前缀、16 字节的轮次标签、1 字节类型（0 探测，1 应答）。
/// 标签由会合随机数与双方公钥派生，第三方无法伪造。
const PUNCH_MAGIC: &[u8; 8] = b"GLNTPNCH";
const PUNCH_PROBE: u8 = 0;
const PUNCH_ACK: u8 = 1;

fn punch_frame(tag: &[u8; 16], kind: u8) -> [u8; 25] {
    let mut frame = [0u8; 25];
    frame[..8].copy_from_slice(PUNCH_MAGIC);
    frame[8..24].copy_from_slice(tag);
    frame[24] = kind;
    frame
}

fn is_punch_frame(buf: &[u8], tag: &[u8; 16]) -> bool {
    buf.len() == 25 && &buf[..8] == PUNCH_MAGIC && &buf[8..24] == tag && buf[24] <= PUNCH_ACK
}

/// 被动建连的等待上限：对端发来第一个连通检查后，在此时间内未连通则丢弃。
const PASSIVE_WAIT: Duration = Duration::from_secs(30);

type Stream = (SendStream, RecvStream);
type Opened = oneshot::Sender<io::Result<Stream>>;
type Accepted = (String, SendStream, RecvStream);
/// 连通前暂存、连通时交给 `Connection` 的两个接收端。
type Handle = (
    mpsc::UnboundedReceiver<Accepted>,
    watch::Receiver<Option<String>>,
);

/// 一条连接的编号。同一对设备会反复重连，只凭公钥分不清是哪一条：
/// 旧连接的句柄与流往往在新连接建好之后才释放，它们的命令只能落在旧连接上。
#[derive(Clone, Copy, PartialEq, Eq)]
struct ConnId {
    peer: [u8; 32],
    serial: u64,
}

enum Msg {
    Data(Vec<u8>),
    Fin,
}

enum Cmd {
    Probe {
        servers: Vec<SocketAddr>,
        timeout: Duration,
        reply: oneshot::Sender<Vec<Observation>>,
    },
    /// 向这些地址各发一个小包，让本端的 NAT 与防火墙放行它们的来包。
    Knock(Vec<SocketAddr>),
    Forget([u8; 32]),
    /// 不道别直接停下，模拟进程被杀。
    #[cfg(test)]
    Vanish,
    /// 停止驱动并释放全部套接字；释放完成后应答。
    Stop(oneshot::Sender<()>),
    /// 生日打洞的散射方：向一批端口发探测帧，并等对端的探测帧或应答到达数据端口。
    Scatter {
        tag: [u8; 16],
        targets: Vec<SocketAddr>,
        reply: oneshot::Sender<SocketAddr>,
    },
    /// 重发一轮散射。
    Burst,
    ScatterEnd,
    /// 生日打洞的多端口方：之后与该对端的连接改走这个临时端口。
    Adopt {
        peer: [u8; 32],
        socket: Arc<UdpSocket>,
    },
    AuxRecv {
        peer: [u8; 32],
        from: SocketAddr,
        bytes: Vec<u8>,
    },
    /// 主套接字之外的本机地址上收到的报文。
    Recv {
        local: SocketAddr,
        from: SocketAddr,
        bytes: Vec<u8>,
    },
    Dial {
        link: Link,
        timeout: Duration,
        reply: oneshot::Sender<io::Result<Connection>>,
    },
    Open {
        conn: ConnId,
        label: String,
        reply: Opened,
    },
    Write {
        conn: ConnId,
        chan: ChannelId,
        msg: Vec<u8>,
        reply: oneshot::Sender<io::Result<()>>,
    },
    CloseChan {
        conn: ConnId,
        chan: ChannelId,
    },
    CloseConn {
        conn: ConnId,
        reason: String,
    },
}

/// 绑定在一个 UDP 端口上的传输。克隆得到的是同一个驱动的句柄。
#[derive(Clone)]
pub struct Transport {
    tx: mpsc::UnboundedSender<Cmd>,
    local: SocketAddr,
    /// 全部本机地址，主地址在最前。
    locals: Arc<[SocketAddr]>,
    fingerprint: [u8; 32],
    accepted: Arc<tokio::sync::Mutex<mpsc::UnboundedReceiver<Connection>>>,
}

/// 传输层自己的运行时：套接字、驱动与会话的后台任务都在这里。
///
/// 调用方的线程可能被别的事占住（持锁等待、同步调用），也可能身处一个只在 `block_on`
/// 期间运转的运行时；收发报文不能因此停摆，所以不借用调用方的运行时。全进程共用一个。
pub(crate) fn runtime() -> io::Result<&'static tokio::runtime::Handle> {
    static RUNTIME: std::sync::OnceLock<tokio::runtime::Runtime> = std::sync::OnceLock::new();
    if RUNTIME.get().is_none() {
        let built = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("gleanit-transport")
            .enable_all()
            .build()?;
        // 并发初始化时只留下先到的那个；多出来的在后台线程上关闭，不阻塞当前的异步上下文。
        if let Err(spare) = RUNTIME.set(built) {
            spare.shutdown_background();
        }
    }
    RUNTIME
        .get()
        .map(tokio::runtime::Runtime::handle)
        .ok_or_else(|| io::Error::other("transport runtime unavailable"))
}

impl Transport {
    /// 在给定地址绑定。
    ///
    /// 给出具体 IP 时只绑定那一个地址。IP 未指定（`0.0.0.0`）时，在本机每个非回环的 IPv4 地址上
    /// 各绑一个同端口的套接字：局域网、虚拟网与默认出口上的对端都能直达本机，
    /// 每个地址都是一个主机候选。默认出口所在的地址是主地址，STUN 探测从它发出。
    pub async fn bind(addr: SocketAddr, resolver: Resolver) -> io::Result<Self> {
        // 套接字与驱动都建在传输层自己的运行时上，见 [`runtime`]。
        runtime()?
            .spawn(Self::bind_here(addr, resolver))
            .await
            .map_err(io::Error::other)?
    }

    async fn bind_here(addr: SocketAddr, resolver: Resolver) -> io::Result<Self> {
        let ips = if addr.ip().is_unspecified() {
            local_ipv4s()
        } else {
            vec![addr.ip()]
        };
        let mut ips = ips.into_iter();
        let primary = ips
            .next()
            .ok_or_else(|| io::Error::new(io::ErrorKind::AddrNotAvailable, "no local address"))?;
        let socket = bind(SocketAddr::new(primary, addr.port())).await?;
        let local = socket.local_addr()?;
        let mut extra = Vec::new();
        for ip in ips {
            // 某个地址绑不上（端口被占、网卡刚消失）时跳过它，其余地址照常可用。
            if let Ok(socket) = bind(SocketAddr::new(ip, local.port())).await
                && let Ok(at) = socket.local_addr()
            {
                extra.push((Arc::new(socket), at));
            }
        }
        let locals = std::iter::once(local)
            .chain(extra.iter().map(|(_, at)| *at))
            .collect::<Arc<[_]>>();
        let provider = Arc::new(str0m::crypto::from_feature_flags());
        let cert = provider
            .dtls_provider
            .generate_certificate()
            .ok_or_else(|| io::Error::other("no DTLS certificate"))?;
        let fingerprint = fingerprint_of(&provider, &cert)?;
        let (tx, rx) = mpsc::unbounded_channel();
        let (accepted_tx, accepted) = mpsc::unbounded_channel();
        let mut readers = Vec::new();
        for (socket, at) in &extra {
            // 读取任务只持有弱引用：所有句柄释放后驱动照常结束，任务随之退出。
            let (socket, at, tx) = (socket.clone(), *at, tx.downgrade());
            readers.push(tokio::spawn(async move {
                let mut buf = vec![0u8; 2048];
                while let Ok((len, from)) = socket.recv_from(&mut buf).await {
                    let Some(tx) = tx.upgrade() else { break };
                    let bytes = buf[..len].to_vec();
                    if tx
                        .send(Cmd::Recv {
                            local: at,
                            from,
                            bytes,
                        })
                        .is_err()
                    {
                        break;
                    }
                }
            }));
        }
        tokio::spawn(
            Driver {
                socket,
                local,
                extra,
                readers,
                stopping: None,
                provider,
                cert,
                fingerprint,
                tx: tx.clone(),
                rx,
                peers: HashMap::new(),
                resolver,
                accepted: accepted_tx,
                scatter: None,
                aux: HashMap::new(),
                probes: HashMap::new(),
                rounds: HashMap::new(),
                next_round: 0,
                next_serial: 0,
            }
            .run(),
        );
        Ok(Self {
            tx,
            local,
            locals,
            fingerprint,
            accepted: Arc::new(tokio::sync::Mutex::new(accepted)),
        })
    }

    /// 主地址：默认出口所在的本机地址。
    pub fn local_addr(&self) -> SocketAddr {
        self.local
    }

    /// 全部本机地址，主地址在最前。
    pub fn local_addrs(&self) -> &[SocketAddr] {
        &self.locals
    }

    /// 本传输的 DTLS 证书指纹（SHA-256）。
    pub fn fingerprint(&self) -> [u8; 32] {
        self.fingerprint
    }

    /// 断开与该对端的现有连接。之后是否还接受它，由判定函数决定。
    pub fn forget(&self, peer: [u8; 32]) {
        let _ = self.tx.send(Cmd::Forget(peer));
    }

    #[cfg(test)]
    pub fn vanish(&self) {
        let _ = self.tx.send(Cmd::Vanish);
    }

    /// 等待下一条由对端发起并已连通的连接。
    pub async fn accept(&self) -> Option<Connection> {
        self.accepted.lock().await.recv().await
    }

    /// 从数据端口向各服务器探测一次外侧地址；连接运行期间同样可用。
    pub async fn probe(&self, servers: &[SocketAddr], timeout: Duration) -> Vec<Observation> {
        let (reply, rx) = oneshot::channel();
        let sent = self.tx.send(Cmd::Probe {
            servers: servers.to_vec(),
            timeout,
            reply,
        });
        match sent {
            Ok(()) => rx.await.unwrap_or_default(),
            Err(_) => Vec::new(),
        }
    }

    /// 从数据端口向这些地址各发一个小包，不等应答。本端的 NAT 与防火墙此后放行它们的来包。
    pub fn open(&self, targets: &[SocketAddr]) {
        let _ = self.tx.send(Cmd::Knock(targets.to_vec()));
    }

    /// 停止传输并释放它的全部套接字；返回时端口已可重新绑定。之后这个句柄上的操作都失败。
    pub async fn stop(&self) {
        let (done, stopped) = oneshot::channel();
        if self.tx.send(Cmd::Stop(done)).is_ok() {
            let _ = stopped.await;
        }
    }

    /// 生日打洞的执行阶段，在主动建连之前调用。成功时返回对端的可达地址。
    ///
    /// `extra_sockets > 0` 表示本端是多端口方（自己的 NAT 按目的地址换端口）：临时打开这么多端口，
    /// 各向 `targets`（对端的稳定地址）发探测帧；被对端的散射命中的那个端口留下，之后与该对端的
    /// 连接改走它。`extra_sockets == 0` 表示本端是散射方：从数据端口向 `targets` 逐个发探测帧。
    pub async fn birthday(
        &self,
        peer: [u8; 32],
        tag: [u8; 16],
        targets: &[SocketAddr],
        extra_sockets: usize,
        timeout: Duration,
    ) -> io::Result<SocketAddr> {
        const ROUND: Duration = Duration::from_millis(400);
        let deadline = tokio::time::Instant::now() + timeout;
        if extra_sockets == 0 {
            let (reply, mut hit) = oneshot::channel();
            self.tx
                .send(Cmd::Scatter {
                    tag,
                    targets: targets.to_vec(),
                    reply,
                })
                .map_err(|_| gone())?;
            let found = loop {
                tokio::select! {
                    found = &mut hit => break found.ok(),
                    () = tokio::time::sleep(ROUND) => {
                        if tokio::time::Instant::now() >= deadline {
                            break None;
                        }
                        let _ = self.tx.send(Cmd::Burst);
                    }
                }
            };
            let _ = self.tx.send(Cmd::ScatterEnd);
            return found.ok_or_else(|| io::ErrorKind::TimedOut.into());
        }
        let ips = targets.iter().map(SocketAddr::ip).collect::<Vec<_>>();
        let mut sockets = Vec::new();
        for _ in 0..extra_sockets.min(256) {
            // 打不开更多端口（文件描述符上限等）时用已有的继续。
            match bind(SocketAddr::new(self.local.ip(), 0)).await {
                Ok(socket) => sockets.push(Arc::new(socket)),
                Err(_) => break,
            }
        }
        if sockets.is_empty() {
            return Err(io::Error::other("no auxiliary sockets"));
        }
        let (hit_tx, mut hit) = mpsc::unbounded_channel();
        let mut readers = tokio::task::JoinSet::new();
        for socket in &sockets {
            let (socket, hit_tx, ips) = (socket.clone(), hit_tx.clone(), ips.clone());
            readers.spawn(async move {
                let mut buf = [0u8; 64];
                while let Ok((len, from)) = socket.recv_from(&mut buf).await {
                    if is_punch_frame(&buf[..len], &tag) && ips.contains(&from.ip()) {
                        let _ = hit_tx.send((socket, from));
                        break;
                    }
                }
            });
        }
        drop(hit_tx);
        let probe = punch_frame(&tag, PUNCH_PROBE);
        let found = loop {
            for socket in &sockets {
                for target in targets.iter().take(8) {
                    let _ = socket.send_to(&probe, target).await;
                }
            }
            tokio::select! {
                found = hit.recv() => break found,
                () = tokio::time::sleep(ROUND) => {
                    if tokio::time::Instant::now() >= deadline {
                        break None;
                    }
                }
            }
        };
        readers.shutdown().await;
        drop(sockets);
        let (socket, from) = found.ok_or_else(|| io::Error::from(io::ErrorKind::TimedOut))?;
        let ack = punch_frame(&tag, PUNCH_ACK);
        for _ in 0..3 {
            let _ = socket.send_to(&ack, from).await;
        }
        self.tx
            .send(Cmd::Adopt { peer, socket })
            .map_err(|_| gone())?;
        Ok(from)
    }

    /// 主动建连。与该对端已有连通的连接时返回 `AlreadyExists`；正在建连时把新地址并入同一次尝试。
    /// 到期仍未连通则返回超时，连接状态随之丢弃。
    pub async fn connect(&self, link: Link, timeout: Duration) -> io::Result<Connection> {
        let (reply, rx) = oneshot::channel();
        self.tx
            .send(Cmd::Dial {
                link,
                timeout,
                reply,
            })
            .map_err(|_| gone())?;
        rx.await.map_err(|_| gone())?
    }
}

/// 本机可用于直连的 IPv4 地址：默认出口所在的地址在最前，其后是其余非回环、非链路本地的地址。
/// 上限 8 个，候选对的数量随之有界。一个都没有时退回回环地址。
fn local_ipv4s() -> Vec<std::net::IpAddr> {
    use std::net::{IpAddr, Ipv4Addr};
    // 只做路由查询，不发任何报文。
    let primary = std::net::UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0))
        .and_then(|probe| {
            probe.connect((Ipv4Addr::new(192, 0, 2, 1), 9))?;
            probe.local_addr()
        })
        .ok()
        .map(|addr| addr.ip())
        .filter(|ip| !ip.is_unspecified() && !ip.is_loopback());
    let mut ips = primary.into_iter().collect::<Vec<_>>();
    for interface in if_addrs::get_if_addrs().unwrap_or_default() {
        let ip = interface.ip();
        if matches!(ip, IpAddr::V4(v4) if !v4.is_loopback() && !v4.is_link_local())
            && !ips.contains(&ip)
            && ips.len() < 8
        {
            ips.push(ip);
        }
    }
    if ips.is_empty() {
        ips.push(IpAddr::V4(Ipv4Addr::LOCALHOST));
    }
    ips
}

fn fingerprint_of(provider: &Arc<CryptoProvider>, cert: &DtlsCert) -> io::Result<[u8; 32]> {
    let mut rtc = RtcConfig::new()
        .set_crypto_provider(provider.clone())
        .set_dtls_cert(cert.clone())
        .build(Instant::now());
    let fp = rtc.direct_api().local_dtls_fingerprint().clone();
    if !fp.hash_func.eq_ignore_ascii_case(HASH) {
        return Err(io::Error::other("unexpected fingerprint hash"));
    }
    <[u8; 32]>::try_from(fp.bytes.as_slice()).map_err(|_| io::Error::other("fingerprint length"))
}

/// 一条已连通的对等连接。克隆共享同一条连接；最后一个句柄释放时连接关闭。
#[derive(Clone)]
pub struct Connection(Arc<ConnInner>);

struct ConnInner {
    id: ConnId,
    tx: mpsc::UnboundedSender<Cmd>,
    incoming: tokio::sync::Mutex<mpsc::UnboundedReceiver<Accepted>>,
    closed: watch::Receiver<Option<String>>,
    remote: SocketAddr,
    local_fingerprint: [u8; 32],
    remote_fingerprint: [u8; 32],
    admitting: tokio::sync::Mutex<()>,
    heard: watch::Receiver<Instant>,
}

impl Connection {
    /// 两个句柄是否指向同一条连接。
    pub fn same(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }

    /// 身份确认轮流做：几个调用者同时拿到这条连接时，后来的等前一个的结果。
    pub(super) async fn admitting(&self) -> tokio::sync::MutexGuard<'_, ()> {
        self.0.admitting.lock().await
    }

    /// 最近一次收到对端加密数据的时刻。连通检查不算：对端进程重启后它照样会来。
    pub(super) fn heard(&self) -> Instant {
        *self.0.heard.borrow()
    }

    /// 打开一条流。`label` 是协议标识，对端在接受时读到同一个值。
    pub async fn open_bi(&self, label: &str) -> io::Result<(SendStream, RecvStream)> {
        let (reply, rx) = oneshot::channel();
        self.0
            .tx
            .send(Cmd::Open {
                conn: self.0.id,
                label: label.to_owned(),
                reply,
            })
            .map_err(|_| gone())?;
        rx.await.map_err(|_| gone())?
    }

    /// 等待对端打开的下一条流。
    pub async fn accept_bi(&self) -> io::Result<(String, SendStream, RecvStream)> {
        let mut incoming = self.0.incoming.lock().await;
        match incoming.recv().await {
            Some(stream) => Ok(stream),
            None => Err(lost(&self.close_reason().unwrap_or_default())),
        }
    }

    /// 连通时实际选用的对端地址。
    pub fn remote_addr(&self) -> SocketAddr {
        self.0.remote
    }

    /// 建连参数里声明的对端设备公钥。握手本身不证明对端持有它，见模块说明。
    pub fn peer(&self) -> [u8; 32] {
        self.0.id.peer
    }

    /// 握手两端实际使用的证书指纹：`(本端, 对端)`。上层据此做连接内的身份确认。
    pub fn fingerprints(&self) -> ([u8; 32], [u8; 32]) {
        (self.0.local_fingerprint, self.0.remote_fingerprint)
    }

    pub fn close_reason(&self) -> Option<String> {
        self.0.closed.borrow().clone()
    }

    /// 等到连接结束，返回原因。
    pub async fn closed(&self) -> String {
        let mut closed = self.0.closed.clone();
        loop {
            if let Some(reason) = closed.borrow_and_update().clone() {
                return reason;
            }
            if closed.changed().await.is_err() {
                return String::from("transport stopped");
            }
        }
    }

    pub fn close(&self, reason: &str) {
        let _ = self.0.tx.send(Cmd::CloseConn {
            conn: self.0.id,
            reason: reason.to_owned(),
        });
    }
}

impl Drop for ConnInner {
    fn drop(&mut self) {
        let _ = self.tx.send(Cmd::CloseConn {
            conn: self.id,
            reason: String::from("dropped"),
        });
    }
}

/// 两个半流共享；都释放后关闭底层数据通道。
struct ChanGuard {
    conn: ConnId,
    chan: ChannelId,
    tx: mpsc::UnboundedSender<Cmd>,
}

impl Drop for ChanGuard {
    fn drop(&mut self) {
        let _ = self.tx.send(Cmd::CloseChan {
            conn: self.conn,
            chan: self.chan,
        });
    }
}

pub struct SendStream {
    guard: Arc<ChanGuard>,
    finished: bool,
}

impl SendStream {
    async fn send(&self, msg: Vec<u8>) -> io::Result<()> {
        let (reply, rx) = oneshot::channel();
        self.guard
            .tx
            .send(Cmd::Write {
                conn: self.guard.conn,
                chan: self.guard.chan,
                msg,
                reply,
            })
            .map_err(|_| gone())?;
        rx.await.map_err(|_| gone())?
    }

    /// 写入全部字节。每块在被发送缓冲接受后才继续下一块，由此形成背压。
    pub async fn write_all(&mut self, buf: &[u8]) -> io::Result<()> {
        if self.finished {
            return Err(io::Error::new(io::ErrorKind::BrokenPipe, "stream finished"));
        }
        for chunk in buf.chunks(CHUNK) {
            let mut msg = Vec::with_capacity(chunk.len() + 1);
            msg.push(DATA);
            msg.extend_from_slice(chunk);
            self.send(msg).await?;
        }
        Ok(())
    }

    /// 告知对端不再有数据。重复调用无效果。
    pub async fn finish(&mut self) -> io::Result<()> {
        match self.finish_later()? {
            Some(accepted) => accepted.await.map_err(|_| gone())?,
            None => Ok(()),
        }
    }

    /// 把结束标记排进发送队列并立即返回；返回的接收端在标记被发送缓冲接受时得到结果。
    /// 已经结束过时返回 `None`。
    pub fn finish_later(&mut self) -> io::Result<Option<oneshot::Receiver<io::Result<()>>>> {
        if self.finished {
            return Ok(None);
        }
        self.finished = true;
        let (reply, rx) = oneshot::channel();
        self.guard
            .tx
            .send(Cmd::Write {
                conn: self.guard.conn,
                chan: self.guard.chan,
                msg: vec![FIN],
                reply,
            })
            .map_err(|_| gone())?;
        Ok(Some(rx))
    }
}

pub struct RecvStream {
    _guard: Arc<ChanGuard>,
    rx: mpsc::UnboundedReceiver<Msg>,
    pending: VecDeque<u8>,
    ended: bool,
}

impl RecvStream {
    async fn fill(&mut self) -> io::Result<bool> {
        if !self.pending.is_empty() {
            return Ok(true);
        }
        if self.ended {
            return Ok(false);
        }
        match self.rx.recv().await {
            Some(Msg::Data(data)) => {
                self.pending.extend(data);
                Ok(true)
            }
            Some(Msg::Fin) => {
                self.ended = true;
                Ok(false)
            }
            // 没有结束标记就断开：不能当作正常读完。
            None => Err(lost("stream reset")),
        }
    }

    /// 读取至多 `buf.len()` 字节；对端正常结束后返回 `None`。
    pub async fn read(&mut self, buf: &mut [u8]) -> io::Result<Option<usize>> {
        loop {
            if !self.fill().await? {
                return Ok(None);
            }
            let n = buf.len().min(self.pending.len());
            if n == 0 && !buf.is_empty() {
                continue;
            }
            for (slot, byte) in buf.iter_mut().zip(self.pending.drain(..n)) {
                *slot = byte;
            }
            return Ok(Some(n));
        }
    }

    pub async fn read_exact(&mut self, buf: &mut [u8]) -> io::Result<()> {
        let mut filled = 0;
        while filled < buf.len() {
            match self.read(&mut buf[filled..]).await? {
                Some(n) => filled += n,
                None => return Err(io::ErrorKind::UnexpectedEof.into()),
            }
        }
        Ok(())
    }

    /// 读到对端结束。超过 `limit` 字节时报错，不继续缓冲。
    pub async fn read_to_end(&mut self, limit: usize) -> io::Result<Vec<u8>> {
        let mut out = Vec::new();
        while self.fill().await? {
            if out.len() + self.pending.len() > limit {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "stream too long",
                ));
            }
            out.extend(self.pending.drain(..));
        }
        Ok(out)
    }
}

struct Chan {
    inbound: Option<mpsc::UnboundedSender<Msg>>,
    /// 这条通道由本端开启。
    local: bool,
}

/// 发送积压：只放进线路一秒能送完的量。快线因此跑得满，慢线上新开的流也只需等一秒左右。
struct Backlog {
    limit: usize,
    /// 累计交给 SCTP 的字节。
    accepted: usize,
    /// 积压到顶时开始计时：时刻，以及当时已送达的字节。
    full_since: Option<(Instant, usize)>,
}

impl Backlog {
    /// `queued` 是此刻在途与待发的字节。还能不能再放一条。
    fn has_room(&mut self, queued: usize, now: Instant) -> bool {
        let delivered = self.accepted.saturating_sub(queued);
        if let Some((since, before)) = self.full_since {
            let (sent, took) = (delivered.saturating_sub(before), now - since);
            // 送完一整份就能算速度；一秒还没送完，说明线路变慢了，也要重算。
            if sent >= self.limit || took >= HORIZON {
                let fits = sent as f64 * HORIZON.as_secs_f64() / took.as_secs_f64();
                self.limit = (fits as usize).clamp(MIN_BACKLOG, MAX_BACKLOG);
                self.full_since = None;
            }
        }
        if queued < self.limit {
            return true;
        }
        self.full_since.get_or_insert((now, delivered));
        false
    }

    /// 有通道关掉了，它没送完的字节不再算在途：这一次的测速作废。
    fn channel_gone(&mut self) {
        self.full_since = None;
    }
}

struct Peer {
    serial: u64,
    backlog: Backlog,
    heard: watch::Sender<Instant>,
    rtc: Rtc,
    deadline: Instant,
    /// 连通前的截止时刻与等待者；连通后为 `None`。被动建连时没有等待者。
    dialing: Option<(Instant, Vec<oneshot::Sender<io::Result<Connection>>>)>,
    handle: Option<Handle>,
    incoming: mpsc::UnboundedSender<Accepted>,
    closed: watch::Sender<Option<String>>,
    chans: HashMap<ChannelId, Chan>,
    opening: HashMap<ChannelId, Opened>,
    writes: VecDeque<(ChannelId, Vec<u8>, oneshot::Sender<io::Result<()>>)>,
    remote: Option<SocketAddr>,
    /// 本端已请求关闭：发完关闭通知后以这个原因结束。
    closing: Option<String>,
    /// 生日打洞得到的临时端口；有它时这条连接的全部报文都从这里收发。
    via: Option<Arc<UdpSocket>>,
    /// 主动方尚未发起握手：连通检查通过后发起并置为 `false`。
    handshake_pending: bool,
}

impl Peer {
    fn input(&mut self, input: Input, from: SocketAddr, buf: &[u8]) {
        if self.dialing.is_some() {
            self.remote = Some(from);
        }
        // DTLS 应用数据：1.2 的内容类型 23，或 1.3 的统一头。
        if matches!(buf.first(), Some(23 | 32..=63)) {
            self.heard.send_replace(Instant::now());
        }
        let _ = self.rtc.handle_input(input);
    }
}

struct Scatter {
    tag: [u8; 16],
    targets: Vec<SocketAddr>,
    reply: Option<oneshot::Sender<SocketAddr>>,
}

struct Round {
    remaining: usize,
    seen: Vec<Observation>,
    servers: Vec<SocketAddr>,
    deadline: Instant,
    reply: Option<oneshot::Sender<Vec<Observation>>>,
}

struct Driver {
    socket: UdpSocket,
    local: SocketAddr,
    /// 主套接字之外的本机地址，各有一个读取任务把报文送进命令队列。
    extra: Vec<(Arc<UdpSocket>, SocketAddr)>,
    /// `extra` 各套接字的读取任务。
    readers: Vec<tokio::task::JoinHandle<()>>,
    /// 收到停止命令后的应答端。
    stopping: Option<oneshot::Sender<()>>,
    provider: Arc<CryptoProvider>,
    cert: DtlsCert,
    fingerprint: [u8; 32],
    tx: mpsc::UnboundedSender<Cmd>,
    rx: mpsc::UnboundedReceiver<Cmd>,
    peers: HashMap<[u8; 32], Peer>,
    resolver: Resolver,
    accepted: mpsc::UnboundedSender<Connection>,
    scatter: Option<Scatter>,
    /// 已为某个对端收下、尚未被连接取用的临时端口及其读取任务。
    aux: HashMap<[u8; 32], (Arc<UdpSocket>, tokio::task::JoinHandle<()>)>,
    probes: HashMap<TransactionId, (SocketAddr, u64)>,
    rounds: HashMap<u64, Round>,
    next_round: u64,
    next_serial: u64,
}

impl Driver {
    /// 编号所指的那一条连接；它已被同一对端的新连接取代时为 `None`。
    fn live(&mut self, conn: ConnId) -> Option<&mut Peer> {
        self.peers
            .get_mut(&conn.peer)
            .filter(|peer| peer.serial == conn.serial)
    }

    async fn run(mut self) {
        let mut buf = vec![0u8; 2048];
        loop {
            self.pump().await;
            let now = Instant::now();
            let wake = self
                .peers
                .values()
                .map(|p| {
                    p.dialing
                        .as_ref()
                        .map_or(p.deadline, |d| d.0.min(p.deadline))
                })
                .chain(self.rounds.values().map(|r| r.deadline))
                .min()
                .unwrap_or(now + Duration::from_secs(3600));
            tokio::select! {
                received = self.socket.recv_from(&mut buf) => {
                    if let Ok((len, from)) = received {
                        let local = self.local;
                        self.receive(&buf[..len], from, local, None);
                    }
                }
                cmd = self.rx.recv() => match cmd {
                    #[cfg(test)]
                    Some(Cmd::Vanish) => return,
                    Some(cmd) => self.command(cmd).await,
                    // 所有句柄都已释放。
                    None => return,
                },
                () = tokio::time::sleep_until(tokio::time::Instant::from_std(wake)) => {}
            }
            if self.stopping.is_some() {
                break;
            }
            self.expire();
        }
        // 把已排好的关闭通知发出去，然后结束全部连接与读取任务，套接字随之释放。
        self.pump().await;
        for id in self.peers.keys().copied().collect::<Vec<_>>() {
            self.drop_peer(id, "endpoint stopped");
        }
        let readers = std::mem::take(&mut self.readers)
            .into_iter()
            .chain(self.aux.drain().map(|(_, (_, reader))| reader));
        for reader in readers {
            reader.abort();
            let _ = reader.await;
        }
        let done = self.stopping.take();
        drop(self);
        if let Some(done) = done {
            let _ = done.send(());
        }
    }

    fn stream(
        &self,
        conn: ConnId,
        chan: ChannelId,
    ) -> (SendStream, RecvStream, mpsc::UnboundedSender<Msg>) {
        let (inbound, rx) = mpsc::unbounded_channel();
        let guard = Arc::new(ChanGuard {
            conn,
            chan,
            tx: self.tx.clone(),
        });
        (
            SendStream {
                guard: guard.clone(),
                finished: false,
            },
            RecvStream {
                _guard: guard,
                rx,
                pending: VecDeque::new(),
                ended: false,
            },
            inbound,
        )
    }

    /// 取出每条连接的待发报文与事件，直到它们都只剩定时器。
    async fn pump(&mut self) {
        let ids = self.peers.keys().copied().collect::<Vec<_>>();
        for id in ids {
            let mut events = Vec::new();
            let mut failed = None;
            if let Some(peer) = self.peers.get_mut(&id) {
                // 先重试被发送缓冲拒绝的写入，保持各通道内的顺序。
                while !peer.writes.is_empty() {
                    let queued = peer
                        .chans
                        .keys()
                        .filter_map(|chan| Some(peer.rtc.channel(*chan)?.buffered_amount()))
                        .sum();
                    if !peer.backlog.has_room(queued, Instant::now()) {
                        break;
                    }
                    let Some((chan, msg, reply)) = peer.writes.pop_front() else {
                        break;
                    };
                    let accepted = match peer.rtc.channel(chan) {
                        Some(mut channel) => channel.write(true, &msg),
                        None => {
                            let _ = reply.send(Err(lost("stream closed")));
                            continue;
                        }
                    };
                    match accepted {
                        Ok(true) => {
                            peer.backlog.accepted += msg.len();
                            let _ = reply.send(Ok(()));
                        }
                        Ok(false) => {
                            peer.writes.push_front((chan, msg, reply));
                            break;
                        }
                        Err(e) => {
                            let _ = reply.send(Err(io::Error::other(e.to_string())));
                        }
                    }
                }
                loop {
                    match peer.rtc.poll_output() {
                        Ok(Output::Transmit(t)) => {
                            // 临时端口优先；否则按报文的本地地址选套接字。
                            let socket = peer.via.as_deref().unwrap_or_else(|| {
                                self.extra
                                    .iter()
                                    .find(|(_, at)| *at == t.source)
                                    .map_or(&self.socket, |(socket, _)| socket)
                            });
                            let _ = socket.send_to(&t.contents, t.destination).await;
                        }
                        Ok(Output::Timeout(at)) => {
                            peer.deadline = at;
                            break;
                        }
                        Ok(Output::Event(event)) => events.push(event),
                        Err(e) => {
                            failed = Some(e.to_string());
                            break;
                        }
                    }
                }
                if failed.is_none() && !peer.rtc.is_alive() {
                    failed = Some(
                        peer.closing
                            .clone()
                            .unwrap_or_else(|| String::from("connection closed")),
                    );
                }
            }
            for event in events {
                self.event(id, event);
            }
            if let Some(reason) = failed {
                self.drop_peer(id, &reason);
            }
        }
    }

    fn connected(&mut self, id: [u8; 32]) {
        let Some(peer) = self.peers.get_mut(&id) else {
            return;
        };
        let (Some((_, waiters)), Some((incoming, closed))) =
            (peer.dialing.take(), peer.handle.take())
        else {
            return;
        };
        let remote_fingerprint = peer
            .rtc
            .direct_api()
            .remote_dtls_fingerprint()
            .filter(|fp| fp.hash_func.eq_ignore_ascii_case(HASH))
            .and_then(|fp| <[u8; 32]>::try_from(fp.bytes.as_slice()).ok());
        let Some(remote_fingerprint) = remote_fingerprint else {
            for w in waiters {
                let _ = w.send(Err(lost("no peer fingerprint")));
            }
            self.drop_peer(id, "no peer fingerprint");
            return;
        };
        let conn = Connection(Arc::new(ConnInner {
            id: ConnId {
                peer: id,
                serial: peer.serial,
            },
            tx: self.tx.clone(),
            incoming: tokio::sync::Mutex::new(incoming),
            closed,
            remote: peer.remote.unwrap_or(self.local),
            local_fingerprint: self.fingerprint,
            remote_fingerprint,
            admitting: tokio::sync::Mutex::new(()),
            heard: peer.heard.subscribe(),
        }));
        // 没有任何一方收下句柄时，`conn` 在这里释放并触发关闭。
        let mut taken = false;
        for w in waiters {
            taken |= w.send(Ok(conn.clone())).is_ok();
        }
        if !taken {
            let _ = self.accepted.send(conn);
        }
    }

    fn event(&mut self, id: [u8; 32], event: Event) {
        match event {
            Event::Connected => self.connected(id),
            Event::IceConnectionStateChange(IceConnectionState::Disconnected) => {
                self.drop_peer(id, "peer unreachable");
            }
            Event::IceConnectionStateChange(
                IceConnectionState::Connected | IceConnectionState::Completed,
            ) => {
                let started = self.peers.get_mut(&id).is_none_or(|peer| {
                    if !std::mem::take(&mut peer.handshake_pending) {
                        return true;
                    }
                    let mut api = peer.rtc.direct_api();
                    let ok = api.start_dtls(true).is_ok();
                    if ok {
                        api.start_sctp(true);
                    }
                    ok
                });
                if !started {
                    self.drop_peer(id, "handshake could not start");
                }
            }
            Event::Closed => {
                let reason = self.peers.get(&id).and_then(|p| p.closing.clone());
                self.drop_peer(id, reason.as_deref().unwrap_or("closed by peer"));
            }
            Event::ChannelOpen(chan, label) => {
                let Some(serial) = self.peers.get(&id).map(|peer| peer.serial) else {
                    return;
                };
                let (send, recv, inbound) = self.stream(ConnId { peer: id, serial }, chan);
                let Some(peer) = self.peers.get_mut(&id) else {
                    return;
                };
                let opening = peer.opening.remove(&chan);
                peer.chans.insert(
                    chan,
                    Chan {
                        inbound: Some(inbound),
                        local: opening.is_some(),
                    },
                );
                match opening {
                    Some(reply) => {
                        let _ = reply.send(Ok((send, recv)));
                    }
                    None => {
                        let _ = peer.incoming.send((label, send, recv));
                    }
                }
            }
            Event::ChannelData(data) => {
                let Some(peer) = self.peers.get_mut(&id) else {
                    return;
                };
                if data.data.as_slice() == [RST]
                    && peer.chans.get(&data.id).is_some_and(|c| c.local)
                {
                    // 接收方已放手：由本端关闭，读端看到的是重置。
                    peer.chans.remove(&data.id);
                    peer.backlog.channel_gone();
                    peer.rtc.direct_api().close_data_channel(data.id);
                    return;
                }
                let Some(chan) = peer.chans.get_mut(&data.id) else {
                    return;
                };
                let msg = match data.data.split_first() {
                    Some((&DATA, rest)) => Msg::Data(rest.to_vec()),
                    Some((&FIN, [])) => Msg::Fin,
                    // 未知首字节：按协议错误处理，读端看到的是重置而不是正常结束。
                    _ => {
                        chan.inbound = None;
                        return;
                    }
                };
                let fin = matches!(msg, Msg::Fin);
                if let Some(inbound) = &chan.inbound {
                    let _ = inbound.send(msg);
                }
                if fin {
                    chan.inbound = None;
                }
            }
            Event::ChannelClose(chan) => {
                if let Some(peer) = self.peers.get_mut(&id) {
                    peer.chans.remove(&chan);
                    peer.backlog.channel_gone();
                    if let Some(reply) = peer.opening.remove(&chan) {
                        let _ = reply.send(Err(lost("stream closed")));
                    }
                }
            }
            _ => {}
        }
    }

    fn drop_peer(&mut self, id: [u8; 32], reason: &str) {
        let Some(mut peer) = self.peers.remove(&id) else {
            return;
        };
        peer.rtc.disconnect();
        if let Some((_, reader)) = self.aux.remove(&id) {
            reader.abort();
        }
        let _ = peer.closed.send(Some(reason.to_owned()));
        if let Some((_, waiters)) = peer.dialing.take() {
            for w in waiters {
                let _ = w.send(Err(lost(reason)));
            }
        }
        for (_, reply) in peer.opening.drain() {
            let _ = reply.send(Err(lost(reason)));
        }
        for (_, _, reply) in peer.writes.drain(..) {
            let _ = reply.send(Err(lost(reason)));
        }
    }

    /// `local` 是报文到达的本地地址；`only` 限定报文只能交给某个对端的连接（临时端口上的报文）。
    fn receive(&mut self, buf: &[u8], from: SocketAddr, local: SocketAddr, only: Option<[u8; 32]>) {
        if only.is_none()
            && let Some(scatter) = self.scatter.as_mut()
            && is_punch_frame(buf, &scatter.tag)
        {
            // 对端的探测帧或应答到了：这一对地址可达。只认来自散射目标 IP 的帧。
            if scatter.targets.iter().any(|t| t.ip() == from.ip())
                && let Some(reply) = scatter.reply.take()
            {
                let ack = punch_frame(&scatter.tag, PUNCH_ACK);
                let _ = self.socket.try_send_to(&ack, from);
                let _ = reply.send(from);
            }
            return;
        }
        if let Some(id) = stun::transaction_of(buf)
            && let Some((server, round)) = self.probes.get(&id).copied()
        {
            // 事务号属于探测：无论应答是否有效，都不交给连接。
            if server == from
                && let Some(mapped) = stun::mapped_address(buf, &id)
            {
                self.probes.remove(&id);
                if let Some(r) = self.rounds.get_mut(&round) {
                    r.seen.push(Observation {
                        server: from,
                        mapped,
                    });
                    r.remaining = r.remaining.saturating_sub(1);
                }
            }
            return;
        }
        let Ok(receive) = Receive::new(Protocol::Udp, from, local, buf) else {
            return;
        };
        let input = Input::Receive(Instant::now(), receive);
        if let Some(peer) = only {
            if let Some(peer) = self.peers.get_mut(&peer)
                && peer.rtc.accepts(&input)
            {
                peer.input(input, from, buf);
            }
            return;
        }
        if !self.peers.values().any(|p| p.rtc.accepts(&input)) {
            // 没有连接认领这个报文：只有判定函数认可的对端发来的连通检查才会触发被动建连。
            let Some(pairing) = self.passive(buf) else {
                return;
            };
            let link = Link {
                pairing,
                local_reflexive: Vec::new(),
                remote_candidates: vec![from],
            };
            if self.start(link, PASSIVE_WAIT, None).is_err() {
                return;
            }
        }
        if let Some(peer) = self.peers.values_mut().find(|p| p.rtc.accepts(&input)) {
            peer.input(input, from, buf);
        }
    }

    /// 报文是否为被认可对端的连通检查；是则返回它的固定参数。
    fn passive(&self, buf: &[u8]) -> Option<Pairing> {
        let msg = StunMessage::parse(buf).ok()?;
        if !msg.is_binding_request() {
            return None;
        }
        let (local, remote) = msg.split_username()?;
        let pairing = (self.resolver)(local, remote)?;
        (pairing.local_ice.0 == local
            && pairing.remote_ice.0 == remote
            && !self.peers.contains_key(&pairing.peer))
        .then_some(pairing)
    }

    fn expire(&mut self) {
        let now = Instant::now();
        let done = self
            .rounds
            .iter()
            .filter(|(_, r)| r.remaining == 0 || r.deadline <= now)
            .map(|(id, _)| *id)
            .collect::<Vec<_>>();
        for id in done {
            if let Some(mut round) = self.rounds.remove(&id) {
                self.probes.retain(|_, (_, r)| *r != id);
                round
                    .seen
                    .sort_by_key(|o| round.servers.iter().position(|s| *s == o.server));
                if let Some(reply) = round.reply.take() {
                    let _ = reply.send(round.seen);
                }
            }
        }
        let late = self
            .peers
            .iter()
            .filter(|(_, p)| p.dialing.as_ref().is_some_and(|d| d.0 <= now))
            .map(|(id, _)| *id)
            .collect::<Vec<_>>();
        for id in late {
            if let Some(peer) = self.peers.get_mut(&id)
                && let Some((_, waiters)) = peer.dialing.take()
            {
                for w in waiters {
                    let _ = w.send(Err(io::ErrorKind::TimedOut.into()));
                }
            }
            self.drop_peer(id, "connect timed out");
        }
        for peer in self.peers.values_mut() {
            if peer.deadline <= now {
                let _ = peer.rtc.handle_input(Input::Timeout(now));
            }
        }
    }

    /// 建立或补充与某个对端的建连尝试。
    fn start(
        &mut self,
        link: Link,
        timeout: Duration,
        waiter: Option<oneshot::Sender<io::Result<Connection>>>,
    ) -> io::Result<()> {
        let now = Instant::now();
        if let Some(peer) = self.peers.get_mut(&link.pairing.peer) {
            let Some((deadline, waiters)) = peer.dialing.as_mut() else {
                return Err(io::ErrorKind::AlreadyExists.into());
            };
            // 同一对端的并发尝试合并：新地址并入，等待者共享结果。
            for addr in &link.remote_candidates {
                if let Ok(c) = Candidate::host(*addr, "udp") {
                    peer.rtc.add_remote_candidate(c);
                }
            }
            *deadline = (*deadline).max(now + timeout);
            waiters.extend(waiter);
            return Ok(());
        }
        let via = self
            .aux
            .get(&link.pairing.peer)
            .map(|(socket, _)| socket.clone());
        let local = via
            .as_ref()
            .and_then(|socket| socket.local_addr().ok())
            .unwrap_or(self.local);
        let rtc = self.dial(&link, local)?;
        let handshake_pending = link.pairing.controlling;
        let (incoming, incoming_rx) = mpsc::unbounded_channel();
        let (closed, closed_rx) = watch::channel(None);
        let serial = self.next_serial;
        self.next_serial += 1;
        self.peers.insert(
            link.pairing.peer,
            Peer {
                serial,
                rtc,
                deadline: now,
                dialing: Some((now + timeout, waiter.into_iter().collect())),
                handle: Some((incoming_rx, closed_rx)),
                incoming,
                closed,
                chans: HashMap::new(),
                opening: HashMap::new(),
                writes: VecDeque::new(),
                heard: watch::Sender::new(Instant::now()),
                backlog: Backlog {
                    limit: MIN_BACKLOG,
                    accepted: 0,
                    full_since: None,
                },
                remote: None,
                closing: None,
                via,
                handshake_pending,
            },
        );
        Ok(())
    }

    async fn command(&mut self, cmd: Cmd) {
        match cmd {
            Cmd::Probe {
                servers,
                timeout,
                reply,
            } => {
                let round = self.next_round;
                self.next_round += 1;
                let mut remaining = 0;
                for server in &servers {
                    let id = stun::transaction_id();
                    if self
                        .socket
                        .send_to(&stun::binding_request(&id), server)
                        .await
                        .is_ok()
                    {
                        self.probes.insert(id, (*server, round));
                        remaining += 1;
                    }
                }
                self.rounds.insert(
                    round,
                    Round {
                        remaining,
                        seen: Vec::new(),
                        servers,
                        deadline: Instant::now() + timeout,
                        reply: Some(reply),
                    },
                );
            }
            Cmd::Knock(targets) => {
                for target in targets {
                    let _ = self
                        .socket
                        .send_to(&stun::binding_request(&stun::transaction_id()), target)
                        .await;
                }
            }
            Cmd::Forget(peer) => self.close_conn(peer, "peer forgotten"),
            Cmd::Stop(done) => self.stopping = Some(done),
            Cmd::Scatter {
                tag,
                targets,
                reply,
            } => {
                self.scatter = Some(Scatter {
                    tag,
                    targets,
                    reply: Some(reply),
                });
                self.burst();
            }
            Cmd::Burst => self.burst(),
            Cmd::ScatterEnd => self.scatter = None,
            Cmd::Adopt { peer, socket } => {
                // 旧的临时端口（上一轮留下的）让位给新的。
                if let Some((_, reader)) = self.aux.remove(&peer) {
                    reader.abort();
                }
                let (tx, reading) = (self.tx.downgrade(), socket.clone());
                let reader = tokio::spawn(async move {
                    let mut buf = vec![0u8; 2048];
                    while let Ok((len, from)) = reading.recv_from(&mut buf).await {
                        let Some(tx) = tx.upgrade() else { break };
                        let bytes = buf[..len].to_vec();
                        if tx.send(Cmd::AuxRecv { peer, from, bytes }).is_err() {
                            break;
                        }
                    }
                });
                self.aux.insert(peer, (socket, reader));
            }
            Cmd::Recv { local, from, bytes } => self.receive(&bytes, from, local, None),
            Cmd::AuxRecv { peer, from, bytes } => {
                if let Some(local) = self
                    .aux
                    .get(&peer)
                    .and_then(|(socket, _)| socket.local_addr().ok())
                {
                    self.receive(&bytes, from, local, Some(peer));
                }
            }
            Cmd::Dial {
                link,
                timeout,
                reply,
            } => {
                let (probe, rx) = oneshot::channel();
                match self.start(link, timeout, Some(probe)) {
                    Ok(()) => {
                        // 结果由连通或超时给出；中转一次以保持命令处理不阻塞。
                        tokio::spawn(async move {
                            let _ = reply.send(rx.await.unwrap_or_else(|_| Err(gone())));
                        });
                    }
                    Err(e) => {
                        let _ = reply.send(Err(e));
                    }
                }
            }
            Cmd::Open { conn, label, reply } => match self.live(conn) {
                Some(peer) => {
                    let chan = peer.rtc.direct_api().create_data_channel(ChannelConfig {
                        label,
                        ..Default::default()
                    });
                    peer.opening.insert(chan, reply);
                }
                None => {
                    let _ = reply.send(Err(lost("connection closed")));
                }
            },
            Cmd::Write {
                conn,
                chan,
                msg,
                reply,
            } => match self.live(conn) {
                Some(peer) => peer.writes.push_back((chan, msg, reply)),
                None => {
                    let _ = reply.send(Err(lost("connection closed")));
                }
            },
            Cmd::CloseChan { conn, chan } => {
                let Some(peer) = self.live(conn) else {
                    return;
                };
                match peer.chans.get_mut(&chan) {
                    Some(held) if held.local => {
                        peer.chans.remove(&chan);
                        peer.backlog.channel_gone();
                        peer.rtc.direct_api().close_data_channel(chan);
                    }
                    // 对端开的通道由对端关闭：请它关，本端在通道关闭事件到达时清理。
                    Some(held) => {
                        held.inbound = None;
                        peer.writes
                            .push_back((chan, vec![RST], oneshot::channel().0));
                    }
                    None => {}
                }
            }
            #[cfg(test)]
            Cmd::Vanish => {}
            Cmd::CloseConn { conn, reason } => {
                if self.live(conn).is_some() {
                    self.close_conn(conn.peer, &reason);
                }
            }
        }
    }

    /// 向散射目标各发一个探测帧。发送缓冲满时丢弃其余目标，下一轮再发。
    fn burst(&self) {
        if let Some(scatter) = self.scatter.as_ref().filter(|s| s.reply.is_some()) {
            let probe = punch_frame(&scatter.tag, PUNCH_PROBE);
            for target in &scatter.targets {
                if self.socket.try_send_to(&probe, *target).is_err() {
                    break;
                }
            }
        }
    }

    /// 先让对端收到关闭通知；随后的 `pump` 发出报文并在连接结束时清理。
    /// 尚未连通或无法优雅关闭时直接丢弃。
    fn close_conn(&mut self, conn: [u8; 32], reason: &str) {
        let graceful = self.peers.get_mut(&conn).is_some_and(|peer| {
            peer.dialing.is_none() && peer.closing.is_none() && peer.rtc.close().is_ok() && {
                peer.closing = Some(reason.to_owned());
                true
            }
        });
        if !graceful {
            self.drop_peer(conn, reason);
        }
    }

    fn dial(&self, link: &Link, local: SocketAddr) -> io::Result<Rtc> {
        let bad = |e: String| io::Error::new(io::ErrorKind::InvalidInput, e);
        let creds = |(ufrag, pass): &(String, String)| IceCreds {
            ufrag: ufrag.clone(),
            pass: pass.clone(),
        };
        let pairing = &link.pairing;
        let mut rtc = RtcConfig::new()
            .set_crypto_provider(self.provider.clone())
            .set_dtls_cert(self.cert.clone())
            .set_sctp_max_buffered_amount(SCTP_BUFFER)
            .set_local_ice_credentials(creds(&pairing.local_ice))
            // 这一层不预先比对指纹，见下方 `set_remote_fingerprint` 处的说明。
            .set_fingerprint_verification(false)
            .build(Instant::now());
        let host = Candidate::host(local, "udp").map_err(|e| bad(e.to_string()))?;
        rtc.add_local_candidate(host);
        // 走数据端口时，其余本机地址也各是一个主机候选。
        for (_, at) in self.extra.iter().filter(|_| local == self.local) {
            if let Ok(c) = Candidate::host(*at, "udp") {
                rtc.add_local_candidate(c);
            }
        }
        // 探测到的外侧地址属于数据端口；连接走临时端口时不适用。
        for addr in link.local_reflexive.iter().filter(|_| local == self.local) {
            // 与主机候选不同族的外侧地址不属于这个套接字。
            if let Ok(c) = Candidate::server_reflexive(*addr, self.local, "udp") {
                rtc.add_local_candidate(c);
            }
        }
        if link.remote_candidates.is_empty() {
            return Err(bad(String::from("no remote candidates")));
        }
        for addr in &link.remote_candidates {
            // 对端地址一律按主机类型登记：这里没有构造中继候选的途径。
            if let Ok(c) = Candidate::host(*addr, "udp") {
                rtc.add_remote_candidate(c);
            }
        }
        let mut api = rtc.direct_api();
        api.set_ice_controlling(pairing.controlling);
        api.set_remote_ice_credentials(creds(&pairing.remote_ice));
        // str0m 要求握手前存在一个期望指纹，否则直接断开。这里给占位值并关闭比对：
        // 握手后读到的是对端证书的真实指纹，由上层在连接内用设备签名确认身份。
        api.set_remote_fingerprint(Fingerprint {
            hash_func: HASH.to_owned(),
            bytes: vec![0; 32],
        });
        // 被动方的握手立刻就绪，等对方的第一个握手包。主动方等连通检查通过后再发：
        // 路径未通时发出的握手包会被丢弃，重传定时器要等一秒。
        if !pairing.controlling {
            api.start_dtls(false).map_err(|e| bad(e.to_string()))?;
            api.start_sctp(false);
        }
        Ok(rtc)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WAIT: Duration = Duration::from_secs(20);
    const A: [u8; 32] = [1; 32];
    const B: [u8; 32] = [2; 32];

    fn ice(name: &str) -> (String, String) {
        (
            format!("{name}ufrag"),
            format!("{name}passwordpassword1234"),
        )
    }

    /// `me` 眼中与 `peer` 的固定参数。公钥较小的一端控制。
    fn pairing(me: [u8; 32], peer: [u8; 32]) -> Pairing {
        let name = |k: [u8; 32]| if k == A { "a" } else { "b" };
        Pairing {
            peer,
            controlling: me < peer,
            local_ice: ice(name(me)),
            remote_ice: ice(name(peer)),
        }
    }

    fn link(me: [u8; 32], peer: [u8; 32], to: &Transport) -> Link {
        Link {
            pairing: pairing(me, peer),
            local_reflexive: Vec::new(),
            remote_candidates: vec![to.local_addr()],
        }
    }

    /// 测试用判定：只认可列表里的固定参数。
    fn only(allowed: Arc<std::sync::Mutex<Vec<Pairing>>>) -> Resolver {
        Arc::new(move |local, remote| {
            allowed
                .lock()
                .ok()?
                .iter()
                .find(|p| p.local_ice.0 == local && p.remote_ice.0 == remote)
                .cloned()
        })
    }

    async fn bind_with(
        allowed: Vec<Pairing>,
    ) -> io::Result<(Transport, Arc<std::sync::Mutex<Vec<Pairing>>>)> {
        let allowed = Arc::new(std::sync::Mutex::new(allowed));
        let t =
            Transport::bind(SocketAddr::from(([127, 0, 0, 1], 0)), only(allowed.clone())).await?;
        Ok((t, allowed))
    }

    async fn bind() -> io::Result<Transport> {
        Ok(bind_with(Vec::new()).await?.0)
    }

    async fn pair() -> io::Result<(Transport, Transport, Connection, Connection)> {
        let (a, b) = (bind().await?, bind().await?);
        let (ca, cb) = tokio::join!(
            a.connect(link(A, B, &b), WAIT),
            b.connect(link(B, A, &a), WAIT)
        );
        Ok((a.clone(), b.clone(), ca?, cb?))
    }

    #[test]
    fn the_backlog_follows_the_line_up_and_down() {
        let mut now = Instant::now();
        let mut backlog = Backlog {
            limit: MIN_BACKLOG,
            accepted: 0,
            full_since: None,
        };
        // 每 10 毫秒按线路速度送走一些，再尽量补满。
        let mut queued = 0;
        let mut run = |backlog: &mut Backlog, queued: &mut usize, rate: usize, ticks: usize| {
            for _ in 0..ticks {
                now += Duration::from_millis(10);
                *queued = queued.saturating_sub(rate / 100);
                while backlog.has_room(*queued, now) {
                    *queued += CHUNK;
                    backlog.accepted += CHUNK;
                }
            }
            now
        };
        run(&mut backlog, &mut queued, 10_000_000, 100);
        assert_eq!(backlog.limit, MAX_BACKLOG);
        run(&mut backlog, &mut queued, 200_000, 1000);
        assert!(
            (150_000..250_000).contains(&backlog.limit),
            "{}",
            backlog.limit
        );
        // 关掉的通道没送完的字节突然不算在途，不能当成送得快。
        let at = run(&mut backlog, &mut queued, 200_000, 1);
        let before = backlog.limit;
        backlog.channel_gone();
        backlog.has_room(0, at);
        assert_eq!(backlog.limit, before);
    }

    #[tokio::test]
    async fn two_transports_connect_and_exchange_a_stream() -> io::Result<()> {
        let (a, b, ca, cb) = pair().await?;
        assert_eq!(ca.remote_addr(), b.local_addr());
        assert_eq!(cb.remote_addr(), a.local_addr());
        assert_eq!((ca.peer(), cb.peer()), (B, A));
        // 两端看到的是同一对证书，方向相反。
        assert_eq!(ca.fingerprints(), (a.fingerprint(), b.fingerprint()));
        assert_eq!(cb.fingerprints(), (b.fingerprint(), a.fingerprint()));
        let (mut send, mut recv) = ca.open_bi("gleanit/test/1").await?;
        // 大于单条消息上限，覆盖分块与重组。
        let request = (0..100_000u32).map(|i| (i % 251) as u8).collect::<Vec<_>>();
        let expected = request.clone();
        let server = tokio::spawn(async move {
            let (label, mut send, mut recv) = cb.accept_bi().await?;
            let got = recv.read_to_end(1 << 20).await?;
            send.write_all(&got[..4]).await?;
            send.finish().await?;
            io::Result::Ok((label, got, cb))
        });
        send.write_all(&request).await?;
        send.finish().await?;
        let mut head = [0u8; 4];
        recv.read_exact(&mut head).await?;
        assert_eq!(recv.read(&mut head).await?, None);
        let (label, got, _cb) = server.await.map_err(io::Error::other)??;
        assert_eq!(label, "gleanit/test/1");
        assert_eq!(got, expected);
        assert_eq!(head, expected[..4]);
        Ok(())
    }

    /// 写完、结束、立刻释放两个半流：对端仍应读到全部数据与正常结束。
    #[tokio::test]
    async fn data_written_before_an_immediate_drop_still_arrives() -> io::Result<()> {
        let (_a, _b, ca, cb) = pair().await?;
        let body = vec![0x5au8; 300_000];
        {
            let (mut send, _recv) = ca.open_bi("drop-after-finish").await?;
            send.write_all(&body).await?;
            send.finish().await?;
        }
        let (_, _send, mut recv) = cb.accept_bi().await?;
        let got = tokio::time::timeout(WAIT, recv.read_to_end(1 << 20)).await;
        assert_eq!(
            got.ok().and_then(Result::ok).map(|g| g.len()),
            Some(body.len())
        );
        Ok(())
    }

    #[tokio::test]
    async fn read_to_end_enforces_the_limit() -> io::Result<()> {
        let (_a, _b, ca, cb) = pair().await?;
        let (mut send, _recv) = ca.open_bi("limit").await?;
        send.write_all(&[7u8; 4096]).await?;
        send.finish().await?;
        let (_, _send, mut recv) = cb.accept_bi().await?;
        let err = recv.read_to_end(1024).await.err().map(|e| e.kind());
        assert_eq!(err, Some(io::ErrorKind::InvalidData));
        Ok(())
    }

    /// 只有一端主动：另一端凭登记被动接入，不需要知道对方地址。
    #[tokio::test]
    async fn an_expected_peer_is_accepted_passively() -> io::Result<()> {
        let (a, (b, _)) = (bind().await?, bind_with(vec![pairing(B, A)]).await?);
        let (ca, cb) = tokio::join!(a.connect(link(A, B, &b), WAIT), b.accept());
        let (ca, cb) = (ca?, cb.ok_or_else(gone)?);
        assert_eq!((cb.peer(), cb.remote_addr()), (A, a.local_addr()));
        let (mut send, _recv) = cb.open_bi("passive").await?;
        send.write_all(b"ok").await?;
        send.finish().await?;
        let (_, _send, mut recv) = ca.accept_bi().await?;
        assert_eq!(recv.read_to_end(8).await?, b"ok");
        Ok(())
    }

    #[tokio::test]
    async fn peers_the_resolver_rejects_get_no_answer() -> io::Result<()> {
        let (a, (b, allowed)) = (bind().await?, bind_with(Vec::new()).await?);
        let short = Duration::from_secs(2);
        // 判定函数不认可：对端不应答，主动方超时。
        let err = a.connect(link(A, B, &b), short).await.err();
        assert_eq!(err.map(|e| e.kind()), Some(io::ErrorKind::TimedOut));
        // 判定给出的参数与报文里的用户名片段对不上：不建连。
        let mut wrong = pairing(B, A);
        wrong.remote_ice = ice("c");
        if let Ok(mut list) = allowed.lock() {
            list.push(wrong);
        }
        let err = a.connect(link(A, B, &b), short).await.err();
        assert_eq!(err.map(|e| e.kind()), Some(io::ErrorKind::TimedOut));
        // 判定每次现查：认可之后立刻能连，撤回并断开之后又连不上。
        if let Ok(mut list) = allowed.lock() {
            *list = vec![pairing(B, A)];
        }
        let conn = a.connect(link(A, B, &b), WAIT).await?;
        if let Ok(mut list) = allowed.lock() {
            list.clear();
        }
        b.forget(A);
        assert!(tokio::time::timeout(WAIT, conn.closed()).await.is_ok());
        let err = a.connect(link(A, B, &b), short).await.err();
        assert_eq!(err.map(|e| e.kind()), Some(io::ErrorKind::TimedOut));
        Ok(())
    }

    #[tokio::test]
    async fn concurrent_dials_share_one_connection_and_a_second_is_refused() -> io::Result<()> {
        let (a, (b, _)) = (bind().await?, bind_with(vec![pairing(B, A)]).await?);
        let (first, second) = tokio::join!(
            a.connect(link(A, B, &b), WAIT),
            a.connect(link(A, B, &b), WAIT)
        );
        let (first, second) = (first?, second?);
        assert_eq!(first.fingerprints(), second.fingerprints());
        let again = a.connect(link(A, B, &b), WAIT).await.err();
        assert_eq!(again.map(|e| e.kind()), Some(io::ErrorKind::AlreadyExists));
        // 一个句柄释放不影响另一个。
        drop(first);
        assert!(second.open_bi("still-open").await.is_ok());
        Ok(())
    }

    /// 旧连接的句柄与流在重连之后才释放：新连接不受牵连。
    #[tokio::test]
    async fn late_release_of_an_old_connection_leaves_the_new_one_alone() -> io::Result<()> {
        let (a, b, old, old_b) = pair().await?;
        let old_stream = old.open_bi("old").await?;
        old_b.close("restart");
        old.closed().await;
        old_b.closed().await;
        let (new, new_b) = tokio::join!(
            a.connect(link(A, B, &b), WAIT),
            b.connect(link(B, A, &a), WAIT)
        );
        let (new, new_b) = (new?, new_b?);
        assert!(!new.same(&old));
        let (mut send, _recv) = new.open_bi("new").await?;
        drop(old_stream);
        drop((old, old_b));
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert_eq!((new.close_reason(), new_b.close_reason()), (None, None));
        send.write_all(b"x").await?;
        send.finish().await?;
        let (_, _send, mut recv) = new_b.accept_bi().await?;
        assert_eq!(recv.read_to_end(4).await?, b"x".to_vec());
        Ok(())
    }

    #[tokio::test]
    async fn closing_one_side_ends_the_other_and_resets_open_streams() -> io::Result<()> {
        let (_a, _b, ca, cb) = pair().await?;
        let (mut send, _recv) = ca.open_bi("reset").await?;
        send.write_all(b"partial").await?;
        let (_, _send, mut recv) = cb.accept_bi().await?;
        let mut buf = [0u8; 7];
        recv.read_exact(&mut buf).await?;
        ca.close("bye");
        assert_eq!(ca.closed().await, "bye");
        // 没有结束标记：读端得到错误，不是正常读完。
        assert!(
            tokio::time::timeout(WAIT, recv.read(&mut buf))
                .await
                .is_ok_and(|r| r.is_err())
        );
        assert!(tokio::time::timeout(WAIT, cb.closed()).await.is_ok());
        Ok(())
    }

    #[tokio::test]
    async fn probing_keeps_working_while_a_connection_runs() -> io::Result<()> {
        let (a, _b, _ca, _cb) = pair().await?;
        let server = UdpSocket::bind("127.0.0.1:0").await?;
        let server_addr = server.local_addr()?;
        let answer = tokio::spawn(async move {
            let mut buf = [0u8; 64];
            let (len, from) = server.recv_from(&mut buf).await?;
            let id = stun::transaction_of(&buf[..len]).unwrap_or_default();
            // 手工拼一个只含 XOR-MAPPED-ADDRESS 的成功应答：203.0.113.7:4000。
            let mut reply = vec![0x01, 0x01, 0, 12, 0x21, 0x12, 0xA4, 0x42];
            reply.extend(id);
            reply.extend([0, 0x20, 0, 8, 0, 1]);
            reply.extend((4000u16 ^ 0x2112).to_be_bytes());
            reply.extend([203 ^ 0x21, 0x12, 113 ^ 0xA4, 7 ^ 0x42]);
            server.send_to(&reply, from).await
        });
        let seen = a.probe(&[server_addr], Duration::from_secs(5)).await;
        answer.await.map_err(io::Error::other)??;
        assert_eq!(
            seen,
            vec![Observation {
                server: server_addr,
                mapped: SocketAddr::from(([203, 0, 113, 7], 4000)),
            }]
        );
        Ok(())
    }

    #[tokio::test]
    async fn opening_a_path_sends_from_the_data_port() -> io::Result<()> {
        let a = bind().await?;
        let peer = UdpSocket::bind("127.0.0.1:0").await?;
        a.open(&[peer.local_addr()?]);
        let mut buf = [0u8; 64];
        let (len, from) = tokio::time::timeout(WAIT, peer.recv_from(&mut buf)).await??;
        assert_eq!(from, a.local_addr());
        assert!(stun::is_stun(&buf[..len]));
        Ok(())
    }

    /// 回环上没有 NAT，这里验证的是执行阶段本身：探测帧互认、应答、多端口方改走命中的临时端口，
    /// 以及随后的连接确实建立在那一对地址上。
    #[tokio::test]
    async fn birthday_finds_a_pair_and_the_connection_runs_over_the_adopted_port() -> io::Result<()>
    {
        let (a, b) = (bind().await?, bind().await?);
        let tag = [7u8; 16];
        // b 是多端口方，只知道 a 的稳定地址；a 是散射方，目标里混入无人监听的端口。
        let stable = [a.local_addr()];
        let opener = b.birthday(A, tag, &stable, 8, WAIT);
        let scatter = async {
            // 散射方事先不知道对方的临时端口：先发往一批无关端口，靠对方的探测帧命中。
            let decoys = (1..=16u16)
                .map(|i| SocketAddr::from(([127, 0, 0, 1], 40_000 + i)))
                .collect::<Vec<_>>();
            a.birthday(B, tag, &decoys, 0, WAIT).await
        };
        let (at_b, at_a) = tokio::join!(opener, scatter);
        let (peer_of_b, peer_of_a) = (at_b?, at_a?);
        assert_eq!(peer_of_b, a.local_addr());
        // a 看到的是 b 的某个临时端口，不是 b 的数据端口。
        assert_ne!(peer_of_a, b.local_addr());
        let to_b = Link {
            pairing: pairing(A, B),
            local_reflexive: Vec::new(),
            remote_candidates: vec![peer_of_a],
        };
        let to_a = Link {
            pairing: pairing(B, A),
            local_reflexive: Vec::new(),
            remote_candidates: vec![peer_of_b],
        };
        let (ca, cb) = tokio::join!(a.connect(to_b, WAIT), b.connect(to_a, WAIT));
        let (ca, cb) = (ca?, cb?);
        assert_eq!(ca.remote_addr(), peer_of_a);
        assert_eq!(cb.remote_addr(), a.local_addr());
        let (mut send, _recv) = cb.open_bi("over-aux").await?;
        send.write_all(b"punched").await?;
        send.finish().await?;
        let (_, _send, mut recv) = ca.accept_bi().await?;
        assert_eq!(recv.read_to_end(16).await?, b"punched");
        Ok(())
    }

    #[tokio::test]
    async fn birthday_ignores_frames_with_another_tag_or_from_another_address() -> io::Result<()> {
        let a = bind().await?;
        let stranger = UdpSocket::bind("127.0.0.1:0").await?;
        let target = SocketAddr::from(([127, 0, 0, 1], 40_100));
        let short = Duration::from_millis(900);
        let targets = [target];
        let scatter = a.birthday(B, [1u8; 16], &targets, 0, short);
        let noise = async {
            tokio::time::sleep(Duration::from_millis(100)).await;
            // 标签不对；以及标签对但来源 IP 不在目标里（这里同为回环，所以只验证标签）。
            let wrong = punch_frame(&[2u8; 16], PUNCH_PROBE);
            stranger.send_to(&wrong, a.local_addr()).await
        };
        let (found, sent) = tokio::join!(scatter, noise);
        sent?;
        assert_eq!(found.err().map(|e| e.kind()), Some(io::ErrorKind::TimedOut));
        Ok(())
    }

    #[tokio::test]
    async fn unspecified_bind_address_covers_every_local_address_on_one_port() -> io::Result<()> {
        let t = Transport::bind(
            SocketAddr::from(([0, 0, 0, 0], 0)),
            only(Default::default()),
        )
        .await?;
        let addrs = t.local_addrs();
        assert_eq!(addrs.first(), Some(&t.local_addr()));
        assert!(addrs.iter().all(|a| !a.ip().is_unspecified()));
        assert!(
            addrs
                .iter()
                .all(|a| a.port() == t.local_addr().port() && a.port() != 0)
        );
        let unique = addrs.iter().collect::<std::collections::BTreeSet<_>>();
        assert_eq!(unique.len(), addrs.len());
        Ok(())
    }

    /// 对端只知道本机的一个次要地址（另一块网卡）时也能连上。
    #[tokio::test]
    async fn a_peer_can_reach_a_secondary_local_address() -> io::Result<()> {
        let a = Transport::bind(
            SocketAddr::from(([0, 0, 0, 0], 0)),
            only(Arc::new(std::sync::Mutex::new(vec![pairing(A, B)]))),
        )
        .await?;
        // 只有一个本机地址的环境里没有“次要地址”可测。
        let Some(secondary) = a.local_addrs().get(1).copied() else {
            return Ok(());
        };
        let b =
            Transport::bind(SocketAddr::new(secondary.ip(), 0), only(Default::default())).await?;
        let link = Link {
            pairing: pairing(B, A),
            local_reflexive: Vec::new(),
            remote_candidates: vec![secondary],
        };
        let (cb, ca) = tokio::join!(b.connect(link, WAIT), a.accept());
        let (cb, ca) = (cb?, ca.ok_or_else(gone)?);
        // 同一台主机上各地址互通，最终选用哪一个由连通检查决定；这里只要求它是对端的本机地址之一。
        assert!(a.local_addrs().contains(&cb.remote_addr()));
        assert_eq!(ca.peer(), B);
        Ok(())
    }
}
