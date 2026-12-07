use super::*;
use gleanit_types::DeviceId;
use iroh::{
    Endpoint, EndpointAddr,
    endpoint::{Connection, RecvStream, SendStream, WeakConnectionHandle},
};
use std::{
    future::Future,
    sync::{Arc, RwLock},
    time::Duration,
};

const DEADLINE: Duration = Duration::from_secs(10);
const CHUNK: usize = 16 * 1024;

#[derive(Default)]
struct State {
    handler: Option<Arc<dyn GroupPeerHandler>>,
    generation: u64,
    connections: Vec<WeakConnectionHandle>,
    /// One-shot dial permits for a device that is not yet a room member (the
    /// invited joiner). They never authorize inbound serving or plain `open`.
    permits: std::collections::BTreeSet<[u8; 32]>,
}

async fn wait_direct(conn: &Connection) -> GroupPeerResult<()> {
    let deadline = tokio::time::sleep(DEADLINE);
    tokio::pin!(deadline);
    loop {
        if crate::endpoint::require_direct(conn).is_ok() {
            return Ok(());
        }
        tokio::select! {
            _ = &mut deadline => return Err(GroupPeerError::Timeout),
            _ = tokio::time::sleep(Duration::from_millis(25)) => {}
        }
    }
}

#[derive(Clone)]
pub(crate) struct GroupPeerService {
    state: Arc<RwLock<State>>,
    device: DeviceId,
}
impl GroupPeerService {
    pub(crate) fn new(device: DeviceId) -> Self {
        Self {
            state: Arc::new(RwLock::new(State::default())),
            device,
        }
    }
    pub(crate) fn install(&self, handler: Arc<dyn GroupPeerHandler>) -> GroupPeerResult<()> {
        let mut state = self
            .state
            .write()
            .map_err(|_| GroupPeerError::Unauthorized)?;
        Self::close(&mut state);
        state.generation = state.generation.saturating_add(1);
        state.handler = Some(handler);
        Ok(())
    }
    pub(crate) fn remove(&self) -> GroupPeerResult<()> {
        let mut state = self
            .state
            .write()
            .map_err(|_| GroupPeerError::Unauthorized)?;
        Self::close(&mut state);
        state.generation = state.generation.saturating_add(1);
        state.handler = None;
        Ok(())
    }
    fn close(state: &mut State) {
        for connection in state.connections.drain(..).filter_map(|c| c.upgrade()) {
            connection.close(403u32.into(), b"group authorization changed");
        }
    }
    fn known(&self, public_key: &[u8; 32]) -> bool {
        self.state.read().is_ok_and(|state| {
            state
                .handler
                .as_ref()
                .is_some_and(|handler| handler.known_device(public_key))
        })
    }
    /// A permit covers exactly one remote device key and never widens the
    /// handler-derived room authorization used by ordinary `open`.
    fn permitted(&self, public_key: &[u8; 32]) -> bool {
        self.state
            .read()
            .is_ok_and(|state| state.permits.contains(public_key))
    }
    pub(crate) fn allowed(&self, public_key: &[u8; 32]) -> bool {
        self.state.read().is_ok_and(|state| {
            state
                .handler
                .as_ref()
                .is_some_and(|handler| handler.known_device(public_key))
                || state.permits.contains(public_key)
        })
    }
    pub(crate) fn permit(&self, public_key: [u8; 32]) -> GroupPeerResult<()> {
        self.state
            .write()
            .map_err(|_| GroupPeerError::Unauthorized)?
            .permits
            .insert(public_key);
        Ok(())
    }
    pub(crate) fn revoke_permit(&self, public_key: &[u8; 32]) -> GroupPeerResult<()> {
        self.state
            .write()
            .map_err(|_| GroupPeerError::Unauthorized)?
            .permits
            .remove(public_key);
        Ok(())
    }
    fn consume_permit(&self, public_key: &[u8; 32]) {
        if let Ok(mut state) = self.state.write() {
            state.permits.remove(public_key);
        }
    }
    pub(crate) fn track(&self, conn: &Connection) -> GroupPeerResult<()> {
        if !self.allowed(conn.remote_id().as_bytes()) {
            return Err(GroupPeerError::Unauthorized);
        }
        let mut state = self
            .state
            .write()
            .map_err(|_| GroupPeerError::Unauthorized)?;
        state
            .connections
            .retain(|c| c.upgrade().is_some_and(|c| c.close_reason().is_none()));
        state.connections.push(conn.weak_handle());
        Ok(())
    }
    fn context(&self, conn: &Connection) -> GroupPeerResult<GroupPeerContext> {
        if conn.alpn() != GROUP_ALPN {
            return Err(GroupPeerError::Unauthorized);
        }
        crate::endpoint::require_direct(conn).map_err(|_| GroupPeerError::Unauthorized)?;
        let state = self
            .state
            .read()
            .map_err(|_| GroupPeerError::Unauthorized)?;
        if state.handler.is_none() || !self.allowed(conn.remote_id().as_bytes()) {
            return Err(GroupPeerError::Unauthorized);
        }
        Ok(GroupPeerContext {
            local_device: self.device,
            peer_public_key: *conn.remote_id().as_bytes(),
            generation: state.generation,
        })
    }
    fn check(&self, conn: &Connection, context: &GroupPeerContext) -> GroupPeerResult<()> {
        let current = self.context(conn)?;
        if &current != context {
            return Err(GroupPeerError::Unauthorized);
        }
        Ok(())
    }
    fn handler(&self, context: &GroupPeerContext) -> GroupPeerResult<Arc<dyn GroupPeerHandler>> {
        let state = self
            .state
            .read()
            .map_err(|_| GroupPeerError::Unauthorized)?;
        if state.generation != context.generation {
            return Err(GroupPeerError::Unauthorized);
        }
        state.handler.clone().ok_or(GroupPeerError::Unauthorized)
    }
    async fn bounded<T>(
        &self,
        conn: &Connection,
        context: &GroupPeerContext,
        work: impl Future<Output = GroupPeerResult<T>>,
    ) -> GroupPeerResult<T> {
        let deadline = tokio::time::sleep(DEADLINE);
        let mut tick = tokio::time::interval(Duration::from_millis(25));
        tokio::pin!(work, deadline);
        loop {
            tokio::select! {
                biased;
                _ = &mut deadline => return Err(GroupPeerError::Timeout),
                _ = tick.tick() => self.check(conn, context)?,
                result = &mut work => { self.check(conn, context)?; return result; }
            }
        }
    }
    pub(crate) async fn open(
        &self,
        endpoint: &Endpoint,
        addr: EndpointAddr,
    ) -> GroupPeerResult<GroupPeerChannel> {
        if !self.known(addr.id.as_bytes()) {
            return Err(GroupPeerError::Unauthorized);
        }
        self.channel(endpoint, addr, None).await
    }
    /// Dial a peer that holds a one-shot permit instead of a room binding. Only the
    /// permitted inviter key may be reached; the first successful reply consumes it.
    pub(crate) async fn open_permitted(
        &self,
        endpoint: &Endpoint,
        addr: EndpointAddr,
    ) -> GroupPeerResult<GroupPeerChannel> {
        if !self.permitted(addr.id.as_bytes()) {
            return Err(GroupPeerError::Unauthorized);
        }
        let permit = *addr.id.as_bytes();
        self.channel(endpoint, addr, Some(permit)).await
    }
    async fn channel(
        &self,
        endpoint: &Endpoint,
        addr: EndpointAddr,
        permit: Option<[u8; 32]>,
    ) -> GroupPeerResult<GroupPeerChannel> {
        if addr.ip_addrs().next().is_none() {
            return Err(GroupPeerError::Unauthorized);
        }
        let direct = addr
            .ip_addrs()
            .fold(EndpointAddr::new(addr.id), |a, ip| a.with_ip_addr(*ip));
        let conn = tokio::time::timeout(DEADLINE, endpoint.connect(direct, GROUP_ALPN))
            .await
            .map_err(|_| GroupPeerError::Timeout)?
            .map_err(|_| GroupPeerError::Transport)?;
        wait_direct(&conn).await?;
        let connection = CloseOnDrop(conn);
        let context = self.context(&connection.0)?;
        Ok(GroupPeerChannel {
            connection,
            service: self.clone(),
            context,
            permit,
        })
    }
    pub(crate) async fn serve(&self, conn: Connection) {
        let connection = CloseOnDrop(conn);
        let Ok(()) = wait_direct(&connection.0).await else {
            return;
        };
        let Ok(context) = self.context(&connection.0) else {
            return;
        };
        loop {
            let work = async {
                let (mut send, mut recv) = connection
                    .0
                    .accept_bi()
                    .await
                    .map_err(|_| GroupPeerError::Transport)?;
                let bytes = read_frame(&mut recv, MAX_REQUEST_BYTES).await?;
                require_fin(&mut recv).await?;
                let request: GroupPeerRequest =
                    serde_json::from_slice(&bytes).map_err(|_| GroupPeerError::InvalidRequest)?;
                request.validate()?;
                let handler = self.handler(&context)?;
                let reply = match handler.read(&context, &request) {
                    Ok(reply) => reply,
                    Err(e) => {
                        return Err(e);
                    }
                };
                reply.validate(&request)?;
                handler.revalidate(&context, &request)?;
                let bytes =
                    serde_json::to_vec(&reply).map_err(|_| GroupPeerError::InvalidResponse)?;
                send.write_all(&(bytes.len() as u32).to_be_bytes())
                    .await
                    .map_err(|_| GroupPeerError::Transport)?;
                for chunk in bytes.chunks(CHUNK) {
                    self.check(&connection.0, &context)?;
                    handler.revalidate(&context, &request)?;
                    send.write_all(chunk)
                        .await
                        .map_err(|_| GroupPeerError::Transport)?;
                }
                handler.revalidate(&context, &request)?;
                send.finish().map_err(|_| GroupPeerError::Transport)?;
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
        self.0.close(0u32.into(), b"group exchange closed");
    }
}

/// One DirectIp group-material connection. Drop closes QUIC; callers reopen for a
/// new permission generation rather than reusing a cached authorization decision.
pub struct GroupPeerChannel {
    connection: CloseOnDrop,
    service: GroupPeerService,
    context: GroupPeerContext,
    /// Present only for a permit-backed channel; consumed by the first reply.
    permit: Option<[u8; 32]>,
}
impl GroupPeerChannel {
    pub async fn request(&mut self, request: GroupPeerRequest) -> GroupPeerResult<GroupPeerReply> {
        request.validate()?;
        let mut cancellation = CancelGuard(Some(self.connection.0.clone()));
        let conn = &self.connection.0;
        let work = async {
            let bytes = serde_json::to_vec(&request).map_err(|_| GroupPeerError::InvalidRequest)?;
            if bytes.len() > MAX_REQUEST_BYTES {
                return Err(GroupPeerError::Limit);
            }
            let (mut send, mut recv) = conn
                .open_bi()
                .await
                .map_err(|_| GroupPeerError::Transport)?;
            self.service.check(conn, &self.context)?;
            write_frame(&mut send, &bytes).await?;
            send.finish().map_err(|_| GroupPeerError::Transport)?;
            let bytes = read_frame(&mut recv, request.max_reply_bytes()).await?;
            require_fin(&mut recv).await?;
            let reply: GroupPeerReply =
                serde_json::from_slice(&bytes).map_err(|_| GroupPeerError::InvalidResponse)?;
            reply.validate(&request)?;
            Ok(reply)
        };
        let reply = self.service.bounded(conn, &self.context, work).await?;
        cancellation.0 = None;
        if let Some(permit) = self.permit.take() {
            self.service.consume_permit(&permit);
        }
        Ok(reply)
    }
}
struct CancelGuard(Option<Connection>);
impl Drop for CancelGuard {
    fn drop(&mut self) {
        if let Some(conn) = &self.0 {
            conn.close(0u32.into(), b"group request cancelled");
        }
    }
}

async fn read_frame(recv: &mut RecvStream, max: usize) -> GroupPeerResult<Vec<u8>> {
    let mut prefix = [0; 4];
    recv.read_exact(&mut prefix)
        .await
        .map_err(|_| GroupPeerError::Transport)?;
    let len = u32::from_be_bytes(prefix) as usize;
    if len == 0 || len > max {
        return Err(GroupPeerError::Limit);
    }
    let mut bytes = vec![0; len];
    for chunk in bytes.chunks_mut(CHUNK) {
        recv.read_exact(chunk)
            .await
            .map_err(|_| GroupPeerError::Transport)?;
    }
    Ok(bytes)
}
async fn write_frame(send: &mut SendStream, bytes: &[u8]) -> GroupPeerResult<()> {
    if bytes.is_empty() || bytes.len() > MAX_REQUEST_BYTES {
        return Err(GroupPeerError::Limit);
    }
    send.write_all(&(bytes.len() as u32).to_be_bytes())
        .await
        .map_err(|_| GroupPeerError::Transport)?;
    send.write_all(bytes)
        .await
        .map_err(|_| GroupPeerError::Transport)
}
async fn require_fin(recv: &mut RecvStream) -> GroupPeerResult<()> {
    if recv
        .read(&mut [0; 1])
        .await
        .map_err(|_| GroupPeerError::Transport)?
        .is_some()
    {
        return Err(GroupPeerError::InvalidResponse);
    }
    Ok(())
}
