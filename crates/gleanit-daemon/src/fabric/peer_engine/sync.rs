use super::*;
use crate::peer_key_material::apply_page;
use gleanit_crypto::{
    EpochKey, EpochKeyRing, SealedPackfile,
    roster::{Checkpoint, verify_prefix},
};
use gleanit_fabric::EndpointAddr;
use gleanit_fabric::peer_keys::{KeyKind, PeerKeyChannel};
use gleanit_types::{DeviceId, Epoch};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PeerSyncState {
    Synced,
    Syncing,
    KeysPending,
    WaitingDirect,
}
pub struct SyncRound {
    pub peers: BTreeMap<DeviceId, Result<PeerSyncState>>,
    pub missing_keys: usize,
}
pub struct PairReception {
    pub materials: crate::pair_adopt::PairMaterials,
    pub root_channel: PeerKeyChannel,
}

/// Created only after actual DirectIp TLS and the remote restricted handler's
/// readiness response. This is not a membership or material-delivery receipt.
pub struct DirectPairReady {
    peer: DevicePublicRecord,
}
impl DirectPairReady {
    pub fn peer(&self) -> &DevicePublicRecord {
        &self.peer
    }
}
pub async fn prove_pair_direct(
    node: &FabricNode,
    peer: EndpointAddr,
    expected: &DevicePublicRecord,
) -> Result<DirectPairReady> {
    if peer.id.as_bytes() != &expected.ed25519_pubkey {
        return Err(invalid("pair TLS peer mismatch"));
    }
    let channel = node.open_peer_keys(peer).await?;
    drop(channel);
    Ok(DirectPairReady {
        peer: expected.clone(),
    })
}
pub(super) fn request(
    scope: &KeyScope,
    local: DeviceId,
    remote: DeviceId,
    pairing: Option<&str>,
    kind: KeyKind,
) -> KeyRequest {
    KeyRequest {
        kind,
        pairing_id: pairing.map(str::to_owned),
        agent_id: scope.agent_id,
        sender_device_id: local,
        recipient_device_id: remote,
        checkpoint: scope.checkpoint.clone(),
        snapshot_id: None,
        page_index: 0,
        cursor: None,
        limit: 64,
    }
}
async fn pages_once(
    node: &FabricNode,
    peer: EndpointAddr,
    mut request: KeyRequest,
    max_items: usize,
) -> Result<Vec<KeyPage>> {
    let mut channel = node.open_peer_keys(peer).await?;
    let mut pages = Vec::new();
    let mut items = 0usize;
    loop {
        let page = channel.request(request.clone()).await?;
        items = items.saturating_add(page.items.len());
        if items > max_items {
            return Err(invalid("material collection exceeds verified roster"));
        }
        let complete = page.next_cursor.is_none();
        request.page_index += 1;
        request.snapshot_id = Some(page.snapshot_id.clone());
        request.cursor.clone_from(&page.next_cursor);
        pages.push(page);
        if complete {
            return Ok(pages);
        }
    }
}
async fn pages(
    node: &FabricNode,
    peer: EndpointAddr,
    request: KeyRequest,
    max_items: usize,
) -> Result<Vec<KeyPage>> {
    match pages_once(node, peer.clone(), request.clone(), max_items).await {
        Err(GleanItError::StorageError { detail }) if detail == "snapshot_expired" => {
            pages_once(node, peer, request, max_items).await
        }
        result => result,
    }
}
/// Caller has already installed the independently approved permit and committed
/// checkpoint. Each kind gets a fresh connection; original Spine is never touched.
pub async fn receive_pair(
    node: &FabricNode,
    peer: EndpointAddr,
    pair: &crate::pair_adopt::ConfirmedPair,
) -> Result<PairReception> {
    let ttl = remaining(pair.expires_at_ms())?;
    tokio::time::timeout(ttl, receive_pair_inner(node, peer, pair))
        .await
        .map_err(|_| invalid("pairing_expired"))?
}
async fn receive_pair_inner(
    node: &FabricNode,
    peer: EndpointAddr,
    pair: &crate::pair_adopt::ConfirmedPair,
) -> Result<PairReception> {
    let scope = pair.scope();
    let local = node.device_id();
    let remote = pair.sender().device_id;
    let pairing = Some(pair.pairing_id());
    let (member_limit, epoch_limit) = pair.collection_limits()?;
    let mut root_channel = node.open_peer_keys(peer.clone()).await?;
    let root = root_channel
        .request(request(&scope, local, remote, pairing, KeyKind::PairRoot))
        .await?;
    let members = pages(
        node,
        peer.clone(),
        request(&scope, local, remote, pairing, KeyKind::Members),
        member_limit,
    )
    .await?;
    let epochs = pages(
        node,
        peer,
        request(&scope, local, remote, pairing, KeyKind::Epochs),
        epoch_limit,
    )
    .await?;
    Ok(PairReception {
        materials: crate::pair_adopt::PairMaterials {
            root,
            members,
            epochs,
        },
        root_channel,
    })
}
fn keys(ring: &EpochKeyRing, entries: &[RosterEntry]) -> BTreeMap<Epoch, EpochKey> {
    entries
        .iter()
        .filter_map(|e| {
            ring.epoch_key(e.change.epoch)
                .map(|key| (e.change.epoch, key.clone()))
        })
        .collect()
}
impl PeerEngine {
    /// Actor first refreshes Registry/expiry/revocations, then supplies the complete
    /// verified chain. Changing scope closes old channels when install is called.
    pub fn refresh(&self, scope: KeyScope, entries: Vec<RosterEntry>) -> Result<()> {
        let mut state = super::super::lock_or_storage(&self.state)?;
        if state.stopped
            || scope.authority != state.bound.scope.authority
            || scope.subject != state.bound.scope.subject
            || scope.agent_id != state.bound.scope.agent_id
        {
            return Err(invalid("source_binding_mismatch"));
        }
        verify_prefix(
            &scope.subject,
            scope.agent_id,
            &state.bound.root,
            &state.bound.scope.checkpoint,
            &entries,
        )?;
        let bound = borrow(self.source.as_ref(), |spine| {
            BoundMaterial::from_spine(spine, scope, entries)
        })?;
        if bound.scope == state.bound.scope
            && bound.root == state.bound.root
            && bound.entries == state.bound.entries
        {
            return Ok(());
        }
        // Existing ciphertext remains durably saved. Restoring each still-approved
        // pairing requires its original checkpoint and deadline, never a new grant.
        state.roots.clear();
        state.bound = bound;
        state.builder = PageBuilder::default();
        drop(state);
        super::super::lock_or_storage(&self.progress)?.clear();
        Ok(())
    }
    pub(super) fn missing_keys(&self) -> Result<usize> {
        borrow(self.source.as_ref(), |spine| {
            let mut missing = 0;
            for (layer, id) in gleanit_ewave::journal::entry_key_references(spine)? {
                let name = gleanit_ewave::journal::entry_key_blob_name(layer, &id);
                if let Some(key) = spine.store().get_private_blob(&name)? {
                    let key = zeroize::Zeroizing::new(key);
                    gleanit_crypto::hex_decode_fixed::<32>("entry key", key.trim())?;
                } else {
                    missing += 1;
                }
            }
            Ok(missing)
        })
    }
    pub(super) fn history_keys_ready(
        &self,
        scope: &KeyScope,
        packs: &[SealedPackfile],
    ) -> Result<bool> {
        let state = super::super::lock_or_storage(&self.state)?;
        if state.stopped || scope != &state.bound.scope {
            return Err(invalid("checkpoint changed during exchange"));
        }
        borrow(self.source.as_ref(), |spine| {
            if spine.agent_id() != scope.agent_id
                || spine.epoch_ring().root_verifying_key() != &state.bound.root
            {
                return Err(invalid("source_binding_mismatch"));
            }
            let mut ready = true;
            let mut authors = BTreeMap::new();
            if !spine
                .epoch_ring()
                .is_device_active(spine.local_device().device_id())
            {
                return Err(invalid("history recipient is not active"));
            }
            for pack in packs {
                let epoch = Epoch::new(pack.aad.epoch);
                if pack.aad.agent_id != scope.agent_id
                    || !state
                        .bound
                        .entries
                        .iter()
                        .any(|entry| entry.change.epoch == epoch)
                {
                    return Err(invalid("history epoch outside verified roster"));
                }
                let author = state
                    .bound
                    .entries
                    .iter()
                    .rev()
                    .map(|entry| &entry.change)
                    .find(|change| change.device_id == pack.aad.device_id && change.epoch <= epoch)
                    .filter(|change| change.op == gleanit_crypto::MemberOperation::AddDevice)
                    .ok_or_else(|| invalid("history author is unauthorized for epoch"))?;
                authors.insert(author.device_id, author.ed25519_pubkey);
                ready &= spine.epoch_ring().epoch_key(epoch).is_some();
            }
            if ready {
                // These public keys come from the complete verified v2 log, not
                // from the supplying peer or untrusted pack fields. Retain past
                // authors so the audited ingest primitive can verify their copies.
                for (device, public) in authors {
                    spine.store_mut().register_device_pubkey(device, &public)?;
                }
            }
            Ok(ready)
        })
    }
    pub(super) fn publish(
        &self,
        scope: &KeyScope,
        pages: &[KeyPage],
        members: bool,
    ) -> Result<EpochKeyRing> {
        let state = super::super::lock_or_storage(&self.state)?;
        if state.stopped || scope != &state.bound.scope {
            return Err(invalid("checkpoint changed during exchange"));
        }
        borrow(self.source.as_ref(), |spine| {
            let mut candidate = spine.epoch_ring().clone();
            if members {
                let mut records = Vec::new();
                for page in pages {
                    records.extend(apply_page(spine, &state.bound.material, scope, page)?.members);
                }
                candidate = state
                    .bound
                    .material
                    .restore_candidate(&records, keys(&candidate, &state.bound.entries))?;
            } else {
                for page in pages {
                    let report = apply_page(spine, &state.bound.material, scope, page)?;
                    let received = report
                        .candidate_ring
                        .ok_or_else(|| invalid("epochs candidate missing"))?;
                    for (epoch, key) in keys(&received, &state.bound.entries) {
                        candidate.insert_epoch_key(epoch, key)?;
                    }
                }
            }
            super::super::persist_membership(
                &self.home,
                &candidate,
                spine.local_device().device_id(),
            )?;
            *spine.epoch_ring_mut() = candidate.clone();
            Ok(candidate)
        })
    }
    /// One peer, one round. No lease-holder condition; no network await holds a
    /// core or material mutex. Failure leaves an explicit non-synced result.
    pub async fn sync_peer(
        &self,
        node: &FabricNode,
        peer: EndpointAddr,
        remote: DeviceId,
        now_ms: u64,
    ) -> Result<PeerSyncState> {
        self.run_peer(node, peer, remote, now_ms).await
    }
    /// Attempt every other active device. One incomplete peer never prevents
    /// complementary keys from another peer being installed in the same round.
    pub async fn sync_all(
        &self,
        node: &FabricNode,
        discovered: &BTreeMap<DeviceId, EndpointAddr>,
        now_ms: u64,
    ) -> Result<SyncRound> {
        self.replay_local()?;
        let active = {
            let state = super::super::lock_or_storage(&self.state)?;
            verify_prefix(
                &state.bound.scope.subject,
                state.bound.scope.agent_id,
                &state.bound.root,
                &Checkpoint::default(),
                &state.bound.entries,
            )?
            .active
        };
        let mut peers = BTreeMap::new();
        let targets = active
            .keys()
            .filter(|id| **id != node.device_id())
            .copied()
            .collect::<Vec<_>>();
        let start = if targets.is_empty() {
            0
        } else {
            self.next_peer
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
                % targets.len()
        };
        for remote in targets.iter().cycle().skip(start).take(targets.len()) {
            let outcome = if let Some(addr) = discovered.get(remote) {
                self.sync_peer(node, addr.clone(), *remote, now_ms).await
            } else {
                Ok(PeerSyncState::WaitingDirect)
            };
            peers.insert(*remote, outcome);
        }
        Ok(SyncRound {
            peers,
            missing_keys: self.missing_keys()?,
        })
    }
}
