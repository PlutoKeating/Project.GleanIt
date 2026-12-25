use super::progress::{Pager, PeerRound, Stage, Turn};
use super::*;
use crate::peer_key_material::apply_page;
use gleanit_crypto::roster::{Checkpoint, verify_prefix};
use gleanit_fabric::{
    EndpointAddr,
    peer_keys::{KeyItem, KeyKind},
};
use gleanit_types::DeviceId;

impl PeerEngine {
    pub(super) fn replay_local(&self) -> Result<()> {
        if super::super::lock_or_storage(&self.state)?.stopped {
            return Err(invalid("engine stopped"));
        }
        // Verified SQLite history is the durable retry source. Do not gate this
        // local work on another peer response, cursor, or in-memory success flag.
        self.source.replay()
    }
    fn pager(&self, scope: &KeyScope, local: DeviceId, remote: DeviceId, kind: KeyKind) -> Pager {
        let mut request = super::sync::request(scope, local, remote, None, kind);
        request.limit = self.sync_limits.page_items;
        Pager::new(request)
    }
    fn start_round(&self, node: &FabricNode, remote: DeviceId) -> Result<PeerRound> {
        let state = super::super::lock_or_storage(&self.state)?;
        if state.stopped {
            return Err(invalid("engine stopped"));
        }
        let scope = state.bound.scope.clone();
        let roster = verify_prefix(
            &scope.subject,
            scope.agent_id,
            &state.bound.root,
            &Checkpoint::default(),
            &state.bound.entries,
        )?;
        if !roster.active.contains_key(&node.device_id()) || !roster.active.contains_key(&remote) {
            return Err(invalid("inactive sync participant"));
        }
        Ok(PeerRound {
            stage: Stage::Members(self.pager(&scope, node.device_id(), remote, KeyKind::Members)),
            scope,
            member_limit: roster.active.len(),
            epoch_limit: roster.epoch_key_commitments.len(),
            caught_up: false,
            resume_entries: None,
        })
    }
    pub(super) async fn run_peer(
        &self,
        node: &FabricNode,
        peer: EndpointAddr,
        remote: DeviceId,
        now: u64,
    ) -> Result<PeerSyncState> {
        self.replay_local()?;
        let fresh = self.start_round(node, remote)?;
        let saved = super::super::lock_or_storage(&self.progress)?.remove(&remote);
        let mut round = saved
            .filter(|saved| saved.scope == fresh.scope)
            .unwrap_or(fresh);
        let mut turn = Turn::new(self.sync_limits);
        let result = self
            .drive(node, &peer, remote, now, &mut round, &mut turn)
            .await;
        let (status, retain) = match result {
            Ok(result) => result,
            Err(GleanItError::StorageError { detail }) if detail == "peer_sync_timeout" => {
                // Dropping the cancelled request future cancels its QUIC streams.
                // A timed-out key channel cannot retain a connection-bound cursor.
                if !matches!(round.stage, Stage::History) {
                    round = self.start_round(node, remote)?;
                }
                (PeerSyncState::WaitingDirect, true)
            }
            Err(GleanItError::StorageError { detail }) if detail == "snapshot_expired" => {
                (PeerSyncState::Syncing, false)
            }
            Err(error) => return Err(error),
        };
        let state = super::super::lock_or_storage(&self.state)?;
        if state.stopped || state.bound.scope != round.scope {
            return Err(invalid("checkpoint changed during exchange"));
        }
        if retain {
            super::super::lock_or_storage(&self.progress)?.insert(remote, round);
        }
        Ok(status)
    }
    async fn drive(
        &self,
        node: &FabricNode,
        peer: &EndpointAddr,
        remote: DeviceId,
        now: u64,
        round: &mut PeerRound,
        turn: &mut Turn,
    ) -> Result<(PeerSyncState, bool)> {
        loop {
            match &mut round.stage {
                Stage::Members(pager) | Stage::Epochs(pager) => {
                    let members = pager.request.kind == KeyKind::Members;
                    let Some(page) = pager.fetch(turn, node, peer).await? else {
                        return Ok((PeerSyncState::Syncing, true));
                    };
                    let limit = if members {
                        round.member_limit
                    } else {
                        round.epoch_limit
                    };
                    if pager.items.saturating_add(page.items.len()) > limit {
                        return Err(invalid("key collection exceeds verified roster"));
                    }
                    let terminal = page.next_cursor.is_none();
                    pager.accept(&page);
                    pager.pages.push(page);
                    if !terminal {
                        continue;
                    }
                    let ring = self.publish(&round.scope, &pager.pages, members)?;
                    node.sync_membership(&ring)?;
                    if members {
                        round.stage = Stage::Epochs(self.pager(
                            &round.scope,
                            node.device_id(),
                            remote,
                            KeyKind::Epochs,
                        ));
                    } else {
                        if ring.current_epoch_key().is_none() {
                            return Ok((PeerSyncState::KeysPending, false));
                        }
                        round.stage = Stage::History;
                    }
                }
                Stage::History => {
                    if !turn.available() {
                        return Ok((PeerSyncState::Syncing, true));
                    }
                    let heads = borrow(self.source.as_ref(), |spine| {
                        spine.seal_checkpoint(None, now)?;
                        spine
                            .store()
                            .list_device_pubkeys()?
                            .into_iter()
                            .map(|(id, _)| {
                                Ok((
                                    id,
                                    spine
                                        .store()
                                        .device_chain_head(id)?
                                        .map_or(0, |head| head.0),
                                ))
                            })
                            .collect::<Result<Vec<_>>>()
                    })?;
                    let received = Default::default();
                    let mut packs = Vec::new();
                    let pulled = turn
                        .transfer(
                            &received,
                            node.pull_history_page(peer.clone(), heads, &mut packs, &received),
                        )
                        .await;
                    if !packs.is_empty() {
                        if !self.history_keys_ready(&round.scope, &packs)? {
                            return Ok((PeerSyncState::KeysPending, false));
                        }
                        self.source.ingest(&packs, now)?;
                        // The accepted page may contain a tombstone. Clear and
                        // replay it before yielding a budget or awaiting any more
                        // network I/O. A failure is retried locally on the next turn.
                        self.source.replay()?;
                        // Each verified batch persists its chain heads. A yielded
                        // history round resumes there, including after a restart.
                        // 断在半路也一样：先把收完整的入账，再报告这次中断。
                        pulled?;
                        continue;
                    }
                    let seen = pulled?;
                    round.caught_up = borrow(self.source.as_ref(), |spine| {
                        Ok(spine
                            .store()
                            .device_chain_head(node.device_id())?
                            .map_or(0, |h| h.0)
                            == seen)
                    })?;
                    self.source.replay()?;
                    round.stage =
                        Stage::Entries(round.resume_entries.take().unwrap_or_else(|| {
                            self.pager(&round.scope, node.device_id(), remote, KeyKind::EntryKeys)
                        }));
                }
                Stage::Entries(pager) => {
                    let Some(page) = pager.fetch(turn, node, peer).await? else {
                        return Ok((PeerSyncState::Syncing, true));
                    };
                    let mut names = Vec::new();
                    for item in &page.items {
                        let KeyItem::Secret(item) = item else {
                            return Err(invalid("invalid entry key item"));
                        };
                        if pager.entry_names.contains(&item.name) {
                            return Err(invalid("duplicate entry across pages"));
                        }
                        names.push(item.name.clone());
                    }
                    let needs_replay = {
                        let state = super::super::lock_or_storage(&self.state)?;
                        if state.stopped || state.bound.scope != round.scope {
                            return Err(invalid("checkpoint changed during exchange"));
                        }
                        match borrow(self.source.as_ref(), |spine| {
                            Ok(
                                apply_page(spine, &state.bound.material, &round.scope, &page)?
                                    .needs_replay,
                            )
                        }) {
                            Err(GleanItError::IntegrityViolation { detail })
                                if detail == "history_pending" =>
                            {
                                // Keep the SAME pending request. Its exact retry
                                // rechecks live authorization/erasure on the peer
                                // before a later turn can install it.
                                let pending = std::mem::replace(&mut round.stage, Stage::History);
                                if let Stage::Entries(pager) = pending {
                                    round.resume_entries = Some(pager);
                                }
                                return Ok((PeerSyncState::Syncing, true));
                            }
                            result => result?,
                        }
                    };
                    pager.entry_names.extend(names);
                    pager.accept(&page);
                    if needs_replay {
                        self.source.replay()?;
                    }
                    if page.next_cursor.is_some() {
                        continue;
                    }
                    let status = if self.missing_keys()? > 0 {
                        PeerSyncState::KeysPending
                    } else if round.caught_up {
                        PeerSyncState::Synced
                    } else {
                        PeerSyncState::Syncing
                    };
                    return Ok((status, false));
                }
            }
        }
    }
}
