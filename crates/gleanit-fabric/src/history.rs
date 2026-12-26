//! 历史页的传输：应答头之后，加密包在同一条流上连续发送，一趟往返带走一整页。
//!
//! 一帧装一组包：`长度(4) | 标签(32) | postcard(包列表)`。范围重叠的包必须一起验证，所以同组不拆开；
//! 每一帧都能单独入账，断线时已收完整的帧照样有用，下次从入账后的序号接着要。
use super::*;

/// 一页最多这么多字节。发送方按更小的目标装页，这里只防对端失控。
const MAX_PAGE: usize = 64 << 20;
/// 每次收发的一小段。有没有进展按段算，慢链路上只要还在动就不放弃。
const STEP: usize = 32 << 10;
/// 一段都没动的最长等待。
const IDLE: Duration = Duration::from_secs(30);

fn refused() -> GleanItError {
    GleanItError::PermissionDenied {
        detail: "history outside authorized scope".into(),
    }
}

async fn idle<T>(step: impl std::future::Future<Output = std::io::Result<T>>) -> Result<T> {
    tokio::time::timeout(IDLE, step)
        .await
        .map_err(|_| waiting_direct())?
        .map_err(|e| GleanItError::StorageError {
            detail: format!("历史传输中断: {e}"),
        })
}

#[derive(Clone)]
pub(super) struct HistoryPlane {
    pub(super) peers: Arc<RwLock<AuthorizedPeerDirectory>>,
    pub(super) agent: AgentId,
}

impl HistoryPlane {
    /// 对端此刻仍在名册上、连接仍直连时，返回当前纪元。
    pub(super) fn scope(&self, conn: &Connection) -> Result<u64> {
        require_direct(conn)?;
        let dir = self.peers.read().map_err(|_| refused())?;
        if dir.authorized(conn.remote_id().as_bytes()).is_none() {
            return Err(refused());
        }
        Ok(dir.epoch)
    }

    /// 证明发送方持有当前纪元的钥匙，并把这一帧绑定到收件设备。
    fn tag(&self, epoch: u64, recipient: EndpointId, body: &[u8]) -> Result<[u8; 32]> {
        let dir = self.peers.read().map_err(|_| refused())?;
        if dir.epoch != epoch {
            return Err(refused());
        }
        let mut h =
            blake3::Hasher::new_keyed(dir.object_key.as_ref().ok_or_else(refused)?.as_bytes());
        h.update(b"gleanit/history-frame/1");
        h.update(self.agent.as_bytes());
        h.update(&epoch.to_be_bytes());
        h.update(recipient.as_bytes());
        h.update(body);
        Ok(*h.finalize().as_bytes())
    }

    pub(super) async fn send(
        &self,
        conn: &Connection,
        stream: &mut SendStream,
        groups: Vec<Vec<SealedPackfile>>,
    ) -> Result<()> {
        let epoch = self.scope(conn)?;
        for group in groups {
            if group.iter().any(|pack| pack.aad.agent_id != self.agent) {
                return Err(refused());
            }
            let body = postcard::to_allocvec(&group).map_err(|_| refused())?;
            let len = u32::try_from(body.len()).map_err(|_| refused())?;
            let tag = self.tag(epoch, conn.remote_id(), &body)?;
            let head = [&len.to_be_bytes()[..], &tag].concat();
            for step in std::iter::once(&head[..]).chain(body.chunks(STEP)) {
                // 发送途中对端被移除或纪元轮换，立即停下。
                if self.scope(conn)? != epoch {
                    return Err(refused());
                }
                idle(stream.write_all(step)).await?;
            }
        }
        Ok(())
    }

    /// 收到流结束为止。`packs` 里始终只有已收完整并核对过的组，中途出错或被取消时调用方照样能用。
    pub(super) async fn receive(
        &self,
        conn: &Connection,
        local: EndpointId,
        stream: &mut RecvStream,
        packs: &mut Vec<SealedPackfile>,
        received: &AtomicU64,
    ) -> Result<()> {
        let epoch = self.scope(conn)?;
        let mut room = MAX_PAGE;
        let mut step = vec![0u8; STEP];
        loop {
            let mut len = [0u8; 4];
            let Some(n) = idle(stream.read(&mut len)).await? else {
                return Ok(());
            };
            idle(stream.read_exact(&mut len[n..])).await?;
            let mut tag = [0u8; 32];
            idle(stream.read_exact(&mut tag)).await?;
            let mut left = usize::try_from(u32::from_be_bytes(len)).map_err(|_| refused())?;
            room = room.checked_sub(left).ok_or_else(refused)?;
            let mut body = Vec::new();
            while left > 0 {
                let want = left.min(STEP);
                let n = idle(stream.read(&mut step[..want]))
                    .await?
                    .ok_or_else(waiting_direct)?;
                body.extend_from_slice(&step[..n]);
                left -= n;
                received.fetch_add(n as u64, Ordering::Relaxed);
            }
            if self.scope(conn)? != epoch || tag != self.tag(epoch, local, &body)? {
                return Err(refused());
            }
            let group: Vec<SealedPackfile> = postcard::from_bytes(&body).map_err(|_| refused())?;
            if group.iter().any(|pack| {
                pack.aad.agent_id != self.agent
                    || pack.aad.v != 2
                    || pack.pack_id.as_bytes() != blake3::hash(&pack.ciphertext).as_bytes()
            }) {
                return Err(refused());
            }
            packs.extend(group);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gleanit_crypto::{AccountRootKey, PackCompartment, seal_packfile};
    use gleanit_types::HlcTimestamp;

    type TestResult<T = ()> = std::result::Result<T, Box<dyn std::error::Error>>;

    /// 同一个 Agent 的两台设备，已在回环上连好。
    struct Pair {
        sender: HistoryPlane,
        receiver: HistoryPlane,
        out: Connection,
        inn: Connection,
        local: EndpointId,
        ring: EpochKeyRing,
        author: DeviceId,
        _ends: (Endpoint, Endpoint),
    }

    /// 一段线路：单程延迟，和发起方上行每秒能过的字节。
    #[derive(Clone, Copy)]
    struct Road {
        delay: Duration,
        upload: f64,
        /// 路由器里最多排这么久的队，排不下就丢。
        queue: Duration,
    }

    /// 经这段线路转发两端之间的 UDP 包。
    async fn slow_road(to: SocketAddr, road: Road) -> TestResult<SocketAddr> {
        let socket = Arc::new(crate::transport::conn::bind(([127, 0, 0, 1], 0).into()).await?);
        let at = socket.local_addr()?;
        tokio::spawn(async move {
            let (mut from, mut buf) = (None, vec![0u8; 2048]);
            let mut free = Instant::now();
            while let Ok((n, source)) = socket.recv_from(&mut buf).await {
                let mut due = Instant::now();
                if source != to {
                    from = Some(source);
                    free = free.max(due) + Duration::from_secs_f64(n as f64 / road.upload);
                    if free > due + road.queue {
                        free -= Duration::from_secs_f64(n as f64 / road.upload);
                        continue;
                    }
                    due = free;
                }
                let Some(target) = (if source == to { from } else { Some(to) }) else {
                    continue;
                };
                let (socket, packet) = (socket.clone(), buf[..n].to_vec());
                tokio::spawn(async move {
                    tokio::time::sleep_until((due + road.delay).into()).await;
                    let _ = socket.send_to(&packet, target).await;
                });
            }
        });
        Ok(at)
    }

    /// 压缩不动的内容，传输量才等于看上去的大小。
    fn noise(len: usize, seed: u64) -> Vec<u8> {
        let mut out = vec![0; len];
        let mut hasher = blake3::Hasher::new();
        hasher.update(&seed.to_be_bytes());
        hasher.finalize_xof().fill(&mut out);
        out
    }

    async fn pair() -> TestResult<Pair> {
        pair_over(None).await
    }

    async fn pair_over(road: Option<Road>) -> TestResult<Pair> {
        let agent = AgentId::new_v4();
        let root = AccountRootKey::generate()?;
        let a = DeviceIdentity::generate(DeviceId::new_v4())?;
        let b = DeviceIdentity::generate(DeviceId::new_v4())?;
        let mut ring = EpochKeyRing::new_genesis(agent, &root, a.public_record())?;
        ring.add_device(&root, b.public_record())?;
        let plane = |device: &DeviceIdentity| HistoryPlane {
            peers: Arc::new(RwLock::new(AuthorizedPeerDirectory::from_ring(
                &ring,
                device.device_id(),
            ))),
            agent,
        };
        let ea = Endpoint::bind_local(a.ed25519_seed(), &[FABRIC_ALPN]).await?;
        let eb = Endpoint::bind_local(b.ed25519_seed(), &[FABRIC_ALPN]).await?;
        let road = match road {
            Some(road) => slow_road(eb.local_addr(), road).await?,
            None => eb.local_addr(),
        };
        let out = ea
            .connect(EndpointAddr::new(eb.id()).with_ip_addr(road), FABRIC_ALPN)
            .await?;
        assert_eq!(out.remote_addr(), road);
        // 对端在第一条流到达时才看到这个会话。
        let _first = out.open_bi().await?;
        let inn = eb.accept().await.ok_or("no session")?;
        let _first = inn.accept_bi().await?;
        Ok(Pair {
            sender: plane(&a),
            receiver: plane(&b),
            out,
            inn,
            local: eb.id(),
            author: a.device_id(),
            ring,
            _ends: (ea, eb),
        })
    }

    impl Pair {
        fn pack(&self, seq: u64, body: &[u8]) -> TestResult<SealedPackfile> {
            let at = HlcTimestamp::from_parts(seq, 0, self.author.hlc_node_tag());
            Ok(seal_packfile(
                self.sender.agent,
                self.author,
                PackCompartment::Core,
                self.ring.current_epoch(),
                self.ring.current_epoch_key().ok_or("key")?,
                seq,
                seq,
                at,
                at,
                body,
            )?)
        }
    }

    #[tokio::test]
    async fn one_stream_carries_a_whole_page_in_order() -> TestResult {
        let pair = pair().await?;
        let mut groups = (1..=150)
            .map(|seq| Ok(vec![pair.pack(seq, b"small")?]))
            .collect::<TestResult<Vec<_>>>()?;
        // 比一段大得多的包，以及必须一起验证的一组。
        groups.push(vec![
            pair.pack(151, &noise(3 << 20, 151))?,
            pair.pack(152, b"x")?,
        ]);
        let expected = groups.concat();
        let (mut send, _r) = pair.out.open_bi().await?;
        let (mut packs, received) = (Vec::new(), AtomicU64::new(0));
        let serve = async {
            pair.sender.send(&pair.out, &mut send, groups).await?;
            finish(&mut send)
        };
        let pull = async {
            let (_s, mut recv) = pair.inn.accept_bi().await.map_err(|_| refused())?;
            pair.receiver
                .receive(&pair.inn, pair.local, &mut recv, &mut packs, &received)
                .await
        };
        let (served, pulled) = tokio::join!(serve, pull);
        served?;
        pulled?;
        assert_eq!(packs, expected);
        assert!(received.load(Ordering::Relaxed) > 0);
        Ok(())
    }

    /// 往返 200 毫秒。取件的往返次数不能随包数增长：逐包来回的话，这一页要一分钟以上。
    #[tokio::test]
    async fn many_small_packs_cost_few_round_trips_on_a_slow_road() -> TestResult {
        let pair = pair_over(Some(Road {
            delay: Duration::from_millis(100),
            upload: 10e6,
            queue: Duration::from_secs(1),
        }))
        .await?;
        let groups = (1..=300)
            .map(|seq| Ok(vec![pair.pack(seq, &noise(4 << 10, seq))?]))
            .collect::<TestResult<Vec<_>>>()?;
        let (mut send, _r) = pair.out.open_bi().await?;
        let (mut packs, received) = (Vec::new(), AtomicU64::new(0));
        let begin = Instant::now();
        let serve = async {
            pair.sender.send(&pair.out, &mut send, groups).await?;
            finish(&mut send)
        };
        let pull = async {
            let (_s, mut recv) = pair.inn.accept_bi().await.map_err(|_| refused())?;
            pair.receiver
                .receive(&pair.inn, pair.local, &mut recv, &mut packs, &received)
                .await
        };
        let (served, pulled) = tokio::join!(serve, pull);
        served?;
        pulled?;
        assert_eq!(packs.len(), 300);
        let took = begin.elapsed();
        println!("{} bytes in {took:?}", received.load(Ordering::Relaxed));
        assert!(took < Duration::from_secs(10), "{took:?}");
        Ok(())
    }

    /// 上行只有每秒 100 KB：正在发历史时，发送方自己的同步照样能开流，连接不断。
    #[tokio::test]
    async fn a_slow_upload_leaves_room_for_other_streams() -> TestResult {
        let pair = pair_over(Some(Road {
            delay: Duration::from_millis(50),
            upload: 100e3,
            queue: Duration::from_secs(2),
        }))
        .await?;
        let groups = (1..=15)
            .map(|seq| Ok(vec![pair.pack(seq, &noise(60 << 10, seq))?]))
            .collect::<TestResult<Vec<_>>>()?;
        let (mut send, _r) = pair.out.open_bi().await?;
        let (mut packs, received) = (Vec::new(), AtomicU64::new(0));
        let serve = async {
            pair.sender.send(&pair.out, &mut send, groups).await?;
            finish(&mut send)
        };
        let pull = async {
            let (_s, mut recv) = pair.inn.accept_bi().await.map_err(|_| refused())?;
            pair.receiver
                .receive(&pair.inn, pair.local, &mut recv, &mut packs, &received)
                .await
        };
        let other = async {
            tokio::time::sleep(Duration::from_secs(3)).await;
            let begin = Instant::now();
            pair.out.open_bi().await.map(|_| begin.elapsed())
        };
        let (served, pulled, opened) = tokio::join!(serve, pull, other);
        served?;
        pulled?;
        assert_eq!(packs.len(), 15);
        let opened = opened?;
        println!("opened in {opened:?}");
        assert!(opened < Duration::from_secs(2), "{opened:?}");
        Ok(())
    }

    /// 路由器缓冲浅，积压涨上去会丢一批包。重传期间开不成新流也不能断开连接。
    #[tokio::test]
    async fn a_shallow_router_does_not_cost_the_connection() -> TestResult {
        let pair = pair_over(Some(Road {
            delay: Duration::from_millis(50),
            upload: 2e6,
            queue: Duration::from_millis(100),
        }))
        .await?;
        let groups = (1..=64)
            .map(|seq| Ok(vec![pair.pack(seq, &noise(64 << 10, seq))?]))
            .collect::<TestResult<Vec<_>>>()?;
        let (mut send, _r) = pair.out.open_bi().await?;
        let (mut packs, received) = (Vec::new(), AtomicU64::new(0));
        let begin = Instant::now();
        let transfer = async {
            tokio::join!(
                async {
                    pair.sender.send(&pair.out, &mut send, groups).await?;
                    finish(&mut send)
                },
                async {
                    let (_s, mut recv) = pair.inn.accept_bi().await.map_err(|_| refused())?;
                    pair.receiver
                        .receive(&pair.inn, pair.local, &mut recv, &mut packs, &received)
                        .await
                }
            )
        };
        let others = async {
            loop {
                tokio::time::sleep(Duration::from_millis(500)).await;
                let _ = pair.out.open_bi().await;
            }
        };
        let (served, pulled): (Result<()>, Result<()>) = tokio::select! {
            done = transfer => done,
            () = others => unreachable!(),
        };
        println!("{:?} in {:?}", received, begin.elapsed());
        served?;
        pulled?;
        assert_eq!(packs.len(), 64);
        assert_eq!(pair.out.close_reason(), None);
        Ok(())
    }

    #[tokio::test]
    async fn a_broken_stream_keeps_every_complete_group_and_nothing_else() -> TestResult {
        let pair = pair().await?;
        let whole = vec![vec![pair.pack(1, b"a")?], vec![pair.pack(2, b"b")?]];
        let expected = whole.concat();
        let (mut send, back) = pair.out.open_bi().await?;
        pair.sender.send(&pair.out, &mut send, whole).await?;
        // 第三帧说有一千字节，只来了一半就断。
        send.write_all(&[&1000u32.to_be_bytes()[..], &[0; 532]].concat())
            .await?;
        let (_s, mut recv) = pair.inn.accept_bi().await?;
        let (mut packs, received) = (Vec::new(), AtomicU64::new(0));
        let pull = pair
            .receiver
            .receive(&pair.inn, pair.local, &mut recv, &mut packs, &received);
        let cut = async {
            tokio::time::sleep(Duration::from_millis(300)).await;
            drop((send, back));
        };
        let (pulled, ()) = tokio::join!(pull, cut);
        assert!(pulled.is_err());
        assert_eq!(packs, expected);
        Ok(())
    }

    #[tokio::test]
    async fn frames_for_another_device_or_agent_are_refused() -> TestResult {
        let pair = pair().await?;
        for case in ["recipient", "agent"] {
            let body = postcard::to_allocvec(&vec![pair.pack(1, b"a")?])?;
            let mut plane = pair.sender.clone();
            let recipient = match case {
                "recipient" => pair.inn.remote_id(),
                _ => {
                    plane.agent = AgentId::new_v4();
                    pair.local
                }
            };
            let tag = plane.tag(pair.ring.current_epoch().get(), recipient, &body)?;
            let len = u32::try_from(body.len())?;
            let (mut send, _r) = pair.out.open_bi().await?;
            send.write_all(&[&len.to_be_bytes()[..], &tag, &body].concat())
                .await?;
            finish(&mut send)?;
            let (_s, mut recv) = pair.inn.accept_bi().await?;
            let mut packs = Vec::new();
            let pulled = pair
                .receiver
                .receive(
                    &pair.inn,
                    pair.local,
                    &mut recv,
                    &mut packs,
                    &AtomicU64::new(0),
                )
                .await;
            assert!(pulled.is_err(), "{case}");
            assert!(packs.is_empty(), "{case}");
        }
        Ok(())
    }
}
