use super::*;
use gleanit_fabric::{EndpointAddr, peer_keys::PeerKeyChannel};
use std::future::Future;

/// Bounded I/O per peer turn. Exhausting work yields a retained cursor/channel,
/// not a restart at page zero. A truly timed-out I/O drops its key channel.
#[derive(Clone, Copy, Debug)]
pub struct PeerSyncLimits {
    pub request_timeout: Duration,
    pub max_requests: u32,
    pub page_items: u64,
}
impl Default for PeerSyncLimits {
    fn default() -> Self {
        Self {
            request_timeout: Duration::from_secs(5),
            max_requests: 16,
            page_items: 64,
        }
    }
}
impl PeerSyncLimits {
    pub(super) fn validate(&self) -> Result<()> {
        if self.request_timeout.is_zero()
            || self.request_timeout > Duration::from_secs(5)
            || !(1..=64).contains(&self.max_requests)
            || !(1..=64).contains(&self.page_items)
        {
            return Err(invalid("invalid peer sync limits"));
        }
        Ok(())
    }
}
pub(super) struct Turn {
    left: u32,
    timeout: Duration,
    deadline: tokio::time::Instant,
}
impl Turn {
    pub fn new(limits: PeerSyncLimits) -> Self {
        Self {
            left: limits.max_requests,
            timeout: limits.request_timeout,
            deadline: tokio::time::Instant::now() + limits.request_timeout,
        }
    }
    pub fn available(&self) -> bool {
        self.left > 0 && tokio::time::Instant::now() < self.deadline
    }
    pub async fn io<T>(&mut self, future: impl Future<Output = Result<T>>) -> Result<T> {
        self.left = self.left.saturating_sub(1);
        // Never cut a healthy page merely because the turn's quantum ended.
        // Start I/O only before deadline; each I/O itself has timeout T. Thus
        // network waiting is bounded by 2T and a finished page retains its cursor.
        tokio::time::timeout(self.timeout, future)
            .await
            .map_err(|_| GleanItError::StorageError {
                detail: "peer_sync_timeout".into(),
            })?
    }
}
pub(super) struct Pager {
    pub request: KeyRequest,
    pub channel: Option<PeerKeyChannel>,
    pub pages: Vec<KeyPage>,
    pub items: usize,
    pub entry_names: std::collections::BTreeSet<String>,
}
impl Pager {
    pub fn new(request: KeyRequest) -> Self {
        Self {
            request,
            channel: None,
            pages: Vec::new(),
            items: 0,
            entry_names: Default::default(),
        }
    }
    pub async fn fetch(
        &mut self,
        turn: &mut Turn,
        node: &FabricNode,
        peer: &EndpointAddr,
    ) -> Result<Option<KeyPage>> {
        if self.channel.is_none() {
            if !turn.available() {
                return Ok(None);
            }
            self.channel = Some(turn.io(node.open_peer_keys(peer.clone())).await?);
        }
        if !turn.available() {
            return Ok(None);
        }
        let channel = self
            .channel
            .as_mut()
            .ok_or_else(|| invalid("key channel unavailable"))?;
        Ok(Some(turn.io(channel.request(self.request.clone())).await?))
    }
    pub fn accept(&mut self, page: &KeyPage) {
        self.items += page.items.len();
        self.request.page_index += 1;
        self.request.snapshot_id = Some(page.snapshot_id.clone());
        self.request.cursor.clone_from(&page.next_cursor);
    }
}
pub(super) enum Stage {
    Members(Pager),
    Epochs(Pager),
    History,
    Entries(Pager),
}
pub(super) struct PeerRound {
    pub scope: KeyScope,
    pub stage: Stage,
    pub member_limit: usize,
    pub epoch_limit: usize,
    pub caught_up: bool,
    pub resume_entries: Option<Pager>,
}
