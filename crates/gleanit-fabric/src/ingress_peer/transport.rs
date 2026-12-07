use super::*;
use crate::registry_witness::VerifiedPeers;
use gleanit_crypto::DeviceIdentity;
use iroh::{
    Endpoint, EndpointAddr,
    endpoint::{Connection, RecvStream, SendStream, WeakConnectionHandle},
};
use std::{
    collections::BTreeSet,
    future::Future,
    sync::{Arc, RwLock},
    time::Duration,
};

const DEADLINE: Duration = Duration::from_secs(5);
const CHUNK: usize = 16 * 1024;

#[derive(Default)]
struct State {
    scope: Option<IngressScope>,
    handler: Option<Arc<dyn IngressHandler>>,
    generation: u64,
    revoked: BTreeSet<DeviceId>,
    connections: Vec<WeakConnectionHandle>,
}
#[derive(Clone)]
pub(crate) struct IngressService {
    state: Arc<RwLock<State>>,
    agent: AgentId,
    root: [u8; 32],
    device: DeviceId,
    public_key: [u8; 32],
    xwing_hash: [u8; 32],
    registry: Option<VerifiedPeers>,
}
impl IngressService {
    pub(crate) fn new(
        agent: AgentId,
        root: [u8; 32],
        identity: &DeviceIdentity,
        registry: Option<VerifiedPeers>,
    ) -> Self {
        Self {
            state: Arc::new(RwLock::new(State::default())),
            agent,
            root,
            device: identity.device_id(),
            public_key: *identity.ed25519_public_key(),
            xwing_hash: *blake3::hash(&identity.public_record().xwing_pubkey).as_bytes(),
            registry,
        }
    }
    pub(crate) fn install(
        &self,
        scope: IngressScope,
        handler: Arc<dyn IngressHandler>,
    ) -> IngressResult<()> {
        if scope.agent_id != self.agent
            || scope.root_verifying_key != self.root
            || self.registry.is_none()
        {
            return Err(IngressError::Unauthorized);
        }
        let mut state = self.state.write().map_err(|_| IngressError::Unauthorized)?;
        // Never repin account claims on this node, including after removal.
        if state.scope.as_ref().is_some_and(|old| old != &scope) {
            return Err(IngressError::Unauthorized);
        }
        Self::close(&mut state);
        state.generation += 1;
        state.scope = Some(scope);
        state.handler = Some(handler);
        Ok(())
    }
    pub(crate) fn remove(&self) -> IngressResult<()> {
        let mut state = self.state.write().map_err(|_| IngressError::Unauthorized)?;
        Self::close(&mut state);
        state.generation += 1;
        state.handler = None;
        Ok(())
    }
    pub(crate) fn revoke(&self, device: DeviceId) {
        if let Ok(mut state) = self.state.write() {
            state.revoked.insert(device);
            Self::close(&mut state);
        }
    }
    fn close(state: &mut State) {
        for connection in state.connections.drain(..).filter_map(|w| w.upgrade()) {
            connection.close(403u32.into(), b"ingress authorization changed");
        }
    }
    fn peer(&self, pk: &[u8; 32], state: &State) -> Option<DeviceId> {
        let roster = self.registry.as_ref()?.current()?;
        let local = roster.active.get(&self.device)?;
        if state.handler.is_none()
            || state.revoked.contains(&self.device)
            || local.ed25519_pubkey != self.public_key
            || local.xwing_pubkey_blake3.as_bytes() != &self.xwing_hash
        {
            return None;
        }
        roster.active.iter().find_map(|(id, keys)| {
            (*id != self.device && keys.ed25519_pubkey == *pk && !state.revoked.contains(id))
                .then_some(*id)
        })
    }
    pub(crate) fn allowed(&self, pk: &[u8; 32]) -> bool {
        self.state
            .read()
            .is_ok_and(|state| self.peer(pk, &state).is_some())
    }
    pub(crate) fn track(&self, conn: &Connection) -> IngressResult<()> {
        let mut state = self.state.write().map_err(|_| IngressError::Unauthorized)?;
        self.peer(conn.remote_id().as_bytes(), &state)
            .ok_or(IngressError::Unauthorized)?;
        state
            .connections
            .retain(|w| w.upgrade().is_some_and(|c| c.close_reason().is_none()));
        state.connections.push(conn.weak_handle());
        Ok(())
    }
    fn context(&self, conn: &Connection) -> IngressResult<IngressContext> {
        if conn.alpn() != INGRESS_ALPN {
            return Err(IngressError::Unauthorized);
        }
        crate::endpoint::require_direct(conn).map_err(|_| IngressError::Unauthorized)?;
        let state = self.state.read().map_err(|_| IngressError::Unauthorized)?;
        let peer_device = self
            .peer(conn.remote_id().as_bytes(), &state)
            .ok_or(IngressError::Unauthorized)?;
        Ok(IngressContext {
            scope: state.scope.clone().ok_or(IngressError::Unauthorized)?,
            local_device: self.device,
            peer_device,
            peer_public_key: *conn.remote_id().as_bytes(),
            generation: state.generation,
        })
    }
    fn check(&self, conn: &Connection, ctx: &IngressContext) -> IngressResult<()> {
        if &self.context(conn)? != ctx {
            return Err(IngressError::Unauthorized);
        }
        Ok(())
    }
    fn handler(&self, ctx: &IngressContext) -> IngressResult<Arc<dyn IngressHandler>> {
        let state = self.state.read().map_err(|_| IngressError::Unauthorized)?;
        if state.generation != ctx.generation {
            return Err(IngressError::Unauthorized);
        }
        state.handler.clone().ok_or(IngressError::Unauthorized)
    }
    /// Monitor live Registry and DirectIp even during stalled read/write/idle waits.
    async fn bounded<T>(
        &self,
        conn: &Connection,
        ctx: &IngressContext,
        work: impl Future<Output = IngressResult<T>>,
    ) -> IngressResult<T> {
        let deadline = tokio::time::sleep(DEADLINE);
        let mut tick = tokio::time::interval(Duration::from_millis(25));
        tokio::pin!(work, deadline);
        loop {
            tokio::select! {
                biased;
                _ = &mut deadline => return Err(IngressError::Timeout),
                _ = tick.tick() => self.check(conn, ctx)?,
                result = &mut work => { self.check(conn, ctx)?; return result; }
            }
        }
    }
    pub(crate) async fn open(
        &self,
        endpoint: &Endpoint,
        addr: EndpointAddr,
    ) -> IngressResult<IngressChannel> {
        if !self.allowed(addr.id.as_bytes()) || addr.ip_addrs().next().is_none() {
            return Err(IngressError::Unauthorized);
        }
        let direct = addr
            .ip_addrs()
            .fold(EndpointAddr::new(addr.id), |a, ip| a.with_ip_addr(*ip));
        let conn = tokio::time::timeout(DEADLINE, endpoint.connect(direct, INGRESS_ALPN))
            .await
            .map_err(|_| IngressError::Timeout)?
            .map_err(|_| IngressError::Transport)?;
        let guard = CloseOnDrop(conn);
        let context = self.context(&guard.0)?;
        Ok(IngressChannel {
            connection: guard,
            service: self.clone(),
            context,
            progress: Progress::default(),
        })
    }
    pub(crate) async fn serve(&self, conn: Connection) {
        let connection = CloseOnDrop(conn);
        let Ok(context) = self.context(&connection.0) else {
            return;
        };
        let mut progress = Progress::default();
        loop {
            let work = async {
                let (mut send, mut recv) = connection
                    .0
                    .accept_bi()
                    .await
                    .map_err(|_| IngressError::Transport)?;
                let bytes = read_frame(&mut recv, MAX_REQUEST_BYTES).await?;
                require_fin(&mut recv).await?;
                let req: IngressRequest =
                    serde_json::from_slice(&bytes).map_err(|_| IngressError::InvalidRequest)?;
                if req.scope != context.scope {
                    return Err(IngressError::Unauthorized);
                }
                progress.check(&req)?;
                self.check(&connection.0, &context)?;
                let handler = self.handler(&context)?;
                let reply = match handler
                    .revalidate(&context, &req)
                    .and_then(|()| handler.read(&context, &req))
                {
                    Ok(reply) => reply,
                    Err(IngressError::SnapshotUnavailable) => {
                        self.check(&connection.0, &context)?;
                        write_frame(&mut send, b"{\"missing\":true}").await?;
                        send.finish().map_err(|_| IngressError::Transport)?;
                        // Deliver the fixed failure before closing this exchange.
                        send.stopped().await.map_err(|_| IngressError::Transport)?;
                        return Err(IngressError::SnapshotUnavailable);
                    }
                    Err(error) => return Err(error),
                };
                reply.validate(&req)?;
                progress.same_retry(&req, &reply)?;
                self.check(&connection.0, &context)?;
                handler.revalidate(&context, &req)?;
                let header = serde_json::to_vec(&Header {
                    missing: false,
                    last_key: reply.last_key.clone(),
                    done: reply.done,
                })
                .map_err(|_| IngressError::InvalidResponse)?;
                write_frame(&mut send, &header).await?;
                send.write_all(&(reply.bytes.len() as u32).to_be_bytes())
                    .await
                    .map_err(|_| IngressError::Transport)?;
                for chunk in reply.bytes.chunks(CHUNK) {
                    self.check(&connection.0, &context)?;
                    handler.revalidate(&context, &req)?;
                    send.write_all(chunk)
                        .await
                        .map_err(|_| IngressError::Transport)?;
                }
                self.check(&connection.0, &context)?;
                handler.revalidate(&context, &req)?;
                send.finish().map_err(|_| IngressError::Transport)?;
                progress.commit(req, &reply);
                Ok(())
            };
            if self.bounded(&connection.0, &context, work).await.is_err() {
                return;
            }
        }
    }
}

struct CloseOnDrop(Connection);
impl Drop for CloseOnDrop {
    fn drop(&mut self) {
        self.0.close(0u32.into(), b"ingress exchange closed");
    }
}

/// One exact source/checkpoint exchange. First request Manifest, then ordered pages.
/// Exact retries reread/revalidate the source and must reproduce original bytes.
/// Drop or cancellation of request closes the connection, even if this channel is
/// retained. Reopen and restart at Manifest after any error, timeout or cancellation.
pub struct IngressChannel {
    connection: CloseOnDrop,
    service: IngressService,
    context: IngressContext,
    progress: Progress,
}
impl IngressChannel {
    pub async fn request(&mut self, req: IngressRequest) -> IngressResult<IngressReply> {
        // Disarm only on complete success, so dropping this future also closes QUIC.
        let mut cancellation = CancelGuard(Some(self.connection.0.clone()));
        let conn = &self.connection.0;
        let work = async {
            self.progress.check(&req)?;
            if req.scope != self.context.scope {
                return Err(IngressError::Unauthorized);
            }
            let bytes = serde_json::to_vec(&req).map_err(|_| IngressError::InvalidRequest)?;
            if bytes.len() > MAX_REQUEST_BYTES {
                return Err(IngressError::Limit);
            }
            let (mut send, mut recv) = conn.open_bi().await.map_err(|_| IngressError::Transport)?;
            self.service.check(conn, &self.context)?;
            write_frame(&mut send, &bytes).await?;
            send.finish().map_err(|_| IngressError::Transport)?;
            let header: Header =
                serde_json::from_slice(&read_frame(&mut recv, MAX_REQUEST_BYTES).await?)
                    .map_err(|_| IngressError::InvalidResponse)?;
            if header.missing {
                return Err(IngressError::SnapshotUnavailable);
            }
            let mut prefix = [0; 4];
            recv.read_exact(&mut prefix)
                .await
                .map_err(|_| IngressError::Transport)?;
            let length = u32::from_be_bytes(prefix) as usize;
            if length == 0 || length > req.max_bytes() {
                return Err(IngressError::Limit);
            }
            let mut bytes = vec![0; length];
            for chunk in bytes.chunks_mut(CHUNK) {
                self.service.check(conn, &self.context)?;
                recv.read_exact(chunk)
                    .await
                    .map_err(|_| IngressError::Transport)?;
            }
            require_fin(&mut recv).await?;
            let reply = IngressReply {
                bytes,
                last_key: header.last_key,
                done: header.done,
            };
            reply.validate(&req)?;
            self.progress.same_retry(&req, &reply)?;
            Ok(reply)
        };
        let reply = self.service.bounded(conn, &self.context, work).await?;
        self.progress.commit(req, &reply);
        cancellation.0 = None;
        Ok(reply)
    }
}
struct CancelGuard(Option<Connection>);
impl Drop for CancelGuard {
    fn drop(&mut self) {
        if let Some(conn) = &self.0 {
            conn.close(0u32.into(), b"ingress request cancelled");
        }
    }
}

#[derive(Default)]
struct Progress {
    last: Option<(IngressRequest, [u8; 32], Option<String>, bool)>,
}
impl Progress {
    fn check(&self, req: &IngressRequest) -> IngressResult<()> {
        req.validate()?;
        let Some((last, _, key, done)) = &self.last else {
            return if req.part == IngressPart::Manifest {
                Ok(())
            } else {
                Err(IngressError::InvalidRequest)
            };
        };
        if req == last {
            return Ok(());
        }
        if req.scope != last.scope
            || req.source_id != last.source_id
            || req.checkpoint != last.checkpoint
        {
            return Err(IngressError::InvalidRequest);
        }
        let IngressPart::Page { after, .. } = &req.part else {
            return Err(IngressError::InvalidRequest);
        };
        match &last.part {
            IngressPart::Manifest if after.is_none() => Ok(()),
            IngressPart::Page { .. } if !done && after == key => Ok(()),
            _ => Err(IngressError::InvalidRequest),
        }
    }
    fn same_retry(&self, req: &IngressRequest, reply: &IngressReply) -> IngressResult<()> {
        if let Some((last, hash, key, done)) = &self.last
            && req == last
            && (hash != blake3::hash(&reply.bytes).as_bytes()
                || key != &reply.last_key
                || *done != reply.done)
        {
            return Err(IngressError::SnapshotUnavailable);
        }
        Ok(())
    }
    fn commit(&mut self, req: IngressRequest, reply: &IngressReply) {
        self.last = Some((
            req,
            *blake3::hash(&reply.bytes).as_bytes(),
            reply.last_key.clone(),
            reply.done,
        ));
    }
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Header {
    missing: bool,
    #[serde(default)]
    last_key: Option<String>,
    #[serde(default)]
    done: bool,
}
async fn read_frame(recv: &mut RecvStream, max: usize) -> IngressResult<Vec<u8>> {
    let mut prefix = [0; 4];
    recv.read_exact(&mut prefix)
        .await
        .map_err(|_| IngressError::Transport)?;
    let len = u32::from_be_bytes(prefix) as usize;
    if len == 0 || len > max {
        return Err(IngressError::Limit);
    }
    let mut bytes = vec![0; len];
    recv.read_exact(&mut bytes)
        .await
        .map_err(|_| IngressError::Transport)?;
    Ok(bytes)
}
async fn write_frame(send: &mut SendStream, bytes: &[u8]) -> IngressResult<()> {
    if bytes.len() > MAX_REQUEST_BYTES {
        return Err(IngressError::Limit);
    }
    send.write_all(&(bytes.len() as u32).to_be_bytes())
        .await
        .map_err(|_| IngressError::Transport)?;
    send.write_all(bytes)
        .await
        .map_err(|_| IngressError::Transport)
}
async fn require_fin(recv: &mut RecvStream) -> IngressResult<()> {
    if recv
        .read(&mut [0; 1])
        .await
        .map_err(|_| IngressError::Transport)?
        .is_some()
    {
        return Err(IngressError::InvalidResponse);
    }
    Ok(())
}
