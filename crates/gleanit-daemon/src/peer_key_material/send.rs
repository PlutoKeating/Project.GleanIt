use super::*;
use gleanit_crypto::seal_for_device;
use gleanit_fabric::peer_keys::{
    KeyItem, KeyKind, KeyPage, KeyRequest, MAX_PAGE_BYTES, MAX_PAGE_ITEMS, SecretItem,
    snapshot_expired,
};
use std::{
    collections::VecDeque,
    sync::{Arc, Weak},
};

// Bound generations and exchanges, never the number of historical entry references.
const SNAPSHOTS: usize = 4;
const EXCHANGES: usize = 32;
#[derive(PartialEq, Eq)]
enum Reference {
    Member(DeviceId),
    Epoch(Epoch),
    Entry(String, [u8; 32]),
}
#[derive(PartialEq, Eq)]
struct Snapshot {
    binding: SourceBinding,
    checkpoint: Checkpoint,
    source: DeviceId,
    kind: KeyKind,
    heads: Vec<(DeviceId, u64)>,
    refs: Vec<Reference>,
}
struct Exchange {
    id: String,
    first: KeyRequest,
    scope: KeyScope,
    snapshot: Weak<Snapshot>,
    offset: usize,
    index: u64,
    cursor: Option<String>,
    last: Option<(KeyRequest, KeyPage)>,
}

/// Small shared metadata cache. Eviction yields `snapshot_expired`; no plaintext
/// key survives a build call. Keep one builder per controller, not one per peer.
#[derive(Default)]
pub struct PageBuilder {
    snapshots: VecDeque<Arc<Snapshot>>,
    exchanges: VecDeque<Exchange>,
}
impl PageBuilder {
    /// Build unsigned material for the transport to validate/sign. `scope` and
    /// request must come from its authenticated `PeerKeyContext`. Root material is
    /// accepted only when explicitly prepared for the exact approved pair.
    pub fn build<S: MaterializedStore>(
        &mut self,
        spine: &SpineEngine<S>,
        material: &VerifiedMaterial,
        scope: &KeyScope,
        request: &KeyRequest,
        root: Option<&PreparedPairRoot>,
    ) -> Result<KeyPage> {
        let recipient = export_recipient(spine, material, scope, request)?;
        if request.kind == KeyKind::PairRoot {
            let page = root
                .ok_or_else(|| invalid("explicit pair approval required"))?
                .page(spine, material, scope, request)?;
            let snapshot = Snapshot {
                binding: material.binding.clone(),
                checkpoint: material.roster.checkpoint.clone(),
                source: spine.local_device().device_id(),
                kind: KeyKind::PairRoot,
                heads: page.heads.clone(),
                refs: vec![],
            };
            let position = self.start_exchange(snapshot, scope, request, page.snapshot_id.clone());
            self.exchanges[position].last = Some((request.clone(), page.clone()));
            return Ok(page);
        }
        let position = if let Some(id) = &request.snapshot_id {
            self.exchanges
                .iter()
                .position(|s| &s.id == id)
                .ok_or_else(snapshot_expired)?
        } else {
            self.start_exchange(
                make_snapshot(spine, material, request.kind)?,
                scope,
                request,
                uuid::Uuid::new_v4().simple().to_string(),
            )
        };
        let exchange = &mut self.exchanges[position];
        if exchange.scope != *scope || !same_exchange(&exchange.first, request) {
            return Err(snapshot_expired());
        }
        let snapshot = exchange.snapshot.upgrade().ok_or_else(snapshot_expired)?;
        validate_snapshot(spine, material, &snapshot)?;
        if let Some((last, page)) = &exchange.last
            && last == request
        {
            return Ok(page.clone());
        }
        if exchange.index != request.page_index || exchange.cursor != request.cursor {
            return Err(invalid("invalid snapshot cursor/index"));
        }
        let mut page = KeyPage::reply(
            request,
            exchange.id.clone(),
            snapshot.heads.clone(),
            vec![],
            None,
        );
        // Reserve the actual encoded signature length before fitting each item.
        page.signature = "0".repeat(128);
        let mut offset = exchange.offset;
        while offset < snapshot.refs.len()
            && page.items.len() < MAX_PAGE_ITEMS.min(request.limit as usize)
        {
            page.items
                .push(export(spine, recipient, &snapshot.refs[offset])?);
            page.next_cursor = if offset + 1 < snapshot.refs.len() {
                Some("0".repeat(32))
            } else {
                None
            };
            if serde_json::to_vec(&page)
                .map_err(|_| invalid("page encoding"))?
                .len()
                > MAX_PAGE_BYTES
            {
                page.items.pop();
                break;
            }
            offset += 1;
        }
        if offset == exchange.offset && offset < snapshot.refs.len() {
            return Err(invalid("single material exceeds page bound"));
        }
        page.next_cursor = if offset < snapshot.refs.len() {
            Some(uuid::Uuid::new_v4().simple().to_string())
        } else {
            None
        };
        page.validate()?;
        page.signature.clear();
        exchange.offset = offset;
        exchange.index += 1;
        exchange.cursor = page.next_cursor.clone();
        exchange.last = Some((request.clone(), page.clone()));
        Ok(page)
    }

    /// Guard the transport's exact cached retry without allocating an exchange,
    /// generating a page, signing, or sealing. Locate even an initial request
    /// (`snapshot_id=None`) by the cached response's original snapshot ID.
    /// Compare every original request/page field; only `signature` is excluded
    /// because the transport adds it after `build`. The transport still owns
    /// signature/TLS verification and must resend its original bytes unchanged.
    pub fn revalidate_cached<S: MaterializedStore>(
        &self,
        spine: &SpineEngine<S>,
        material: &VerifiedMaterial,
        scope: &KeyScope,
        request: &KeyRequest,
        cached: &KeyPage,
        prepared_root: Option<&PreparedPairRoot>,
    ) -> Result<()> {
        export_recipient(spine, material, scope, request).map_err(|_| snapshot_expired())?;
        cached.validate()?;
        let exchange = self
            .exchanges
            .iter()
            .find(|s| s.id == cached.snapshot_id)
            .ok_or_else(snapshot_expired)?;
        let (original_request, original_page) =
            exchange.last.as_ref().ok_or_else(snapshot_expired)?;
        let mut unsigned = cached.clone();
        unsigned.signature.clear();
        if exchange.scope != *scope || original_request != request || original_page != &unsigned {
            return Err(snapshot_expired());
        }
        let snapshot = exchange.snapshot.upgrade().ok_or_else(snapshot_expired)?;
        validate_snapshot(spine, material, &snapshot)?;
        if request.kind == KeyKind::PairRoot {
            prepared_root
                .ok_or_else(snapshot_expired)?
                .revalidate_cached(material, scope, request, cached)
                .map_err(|_| snapshot_expired())?;
        }
        Ok(())
    }

    fn start_exchange(
        &mut self,
        snapshot: Snapshot,
        scope: &KeyScope,
        request: &KeyRequest,
        id: String,
    ) -> usize {
        let shared = if let Some(existing) = self.snapshots.iter().find(|s| s.as_ref() == &snapshot)
        {
            existing.clone()
        } else {
            let snapshot = Arc::new(snapshot);
            if self.snapshots.len() == SNAPSHOTS {
                self.snapshots.pop_front();
            }
            self.snapshots.push_back(snapshot.clone());
            snapshot
        };
        if self.exchanges.len() == EXCHANGES {
            self.exchanges.pop_front();
        }
        self.exchanges.push_back(Exchange {
            id,
            first: request.clone(),
            scope: scope.clone(),
            snapshot: Arc::downgrade(&shared),
            offset: 0,
            index: 0,
            cursor: None,
            last: None,
        });
        self.exchanges.len() - 1
    }
}

fn export_recipient<'a, S: MaterializedStore>(
    spine: &'a SpineEngine<S>,
    material: &VerifiedMaterial,
    scope: &KeyScope,
    request: &KeyRequest,
) -> Result<&'a DevicePublicRecord> {
    request.validate()?;
    material.source(spine, scope)?;
    if request.snapshot_id.is_some() && request.checkpoint != scope.checkpoint {
        return Err(snapshot_expired());
    }
    if request.agent_id != scope.agent_id
        || request.checkpoint != scope.checkpoint
        || request.recipient_device_id != spine.local_device().device_id()
    {
        return Err(invalid("source request mismatch"));
    }
    // Neither a shared snapshot nor a transport-cached page retains authorization.
    let ring = spine.epoch_ring();
    if ring.current_epoch() != material.roster.epoch
        || ring.membership_log().len() != material.entries.len()
        || !ring
            .membership_log()
            .iter()
            .zip(&material.entries)
            .all(|(change, entry)| change == &entry.change)
    {
        return Err(snapshot_expired());
    }
    material.member(&spine.local_device().public_record())?;
    let recipient = ring
        .active_devices()
        .get(&request.sender_device_id)
        .ok_or_else(snapshot_expired)?;
    material.member(recipient)?;
    Ok(recipient)
}
fn same_exchange(a: &KeyRequest, b: &KeyRequest) -> bool {
    a.kind == b.kind
        && a.pairing_id == b.pairing_id
        && a.agent_id == b.agent_id
        && a.sender_device_id == b.sender_device_id
        && a.recipient_device_id == b.recipient_device_id
        && a.checkpoint == b.checkpoint
}
fn make_snapshot<S: MaterializedStore>(
    spine: &SpineEngine<S>,
    material: &VerifiedMaterial,
    kind: KeyKind,
) -> Result<Snapshot> {
    let mut refs = vec![];
    match kind {
        KeyKind::Members => {
            for record in spine.epoch_ring().active_devices().values() {
                material.member(record)?;
                refs.push(Reference::Member(record.device_id));
            }
        }
        KeyKind::Epochs => {
            for epoch in material.roster.epoch_key_commitments.keys() {
                if let Some(key) = spine.epoch_ring().epoch_key(*epoch) {
                    material.commitment(*epoch, key.as_bytes())?;
                    refs.push(Reference::Epoch(*epoch));
                }
            }
        }
        KeyKind::EntryKeys => {
            for name in references(spine)? {
                if let Some(key) = entry_key(spine, &name)? {
                    refs.push(Reference::Entry(name, sha(&key.to_bytes())));
                }
            }
        }
        KeyKind::PairRoot => return Err(invalid("root needs approval")),
    }
    Ok(Snapshot {
        binding: material.binding.clone(),
        checkpoint: material.roster.checkpoint.clone(),
        source: spine.local_device().device_id(),
        kind,
        heads: heads(spine)?,
        refs,
    })
}
fn validate_snapshot<S: MaterializedStore>(
    spine: &SpineEngine<S>,
    material: &VerifiedMaterial,
    snapshot: &Snapshot,
) -> Result<()> {
    if snapshot.binding != material.binding
        || snapshot.checkpoint != material.roster.checkpoint
        || snapshot.source != spine.local_device().device_id()
    {
        return Err(snapshot_expired());
    }
    let current = if snapshot.kind == KeyKind::EntryKeys {
        references(spine)?
    } else {
        BTreeSet::new()
    };
    for reference in &snapshot.refs {
        match reference {
            Reference::Entry(name, digest) => {
                if !current.contains(name) {
                    return Err(snapshot_expired());
                }
                let key = entry_key(spine, name)?.ok_or_else(snapshot_expired)?;
                if &sha(&key.to_bytes()) != digest {
                    return Err(snapshot_expired());
                }
            }
            Reference::Epoch(epoch) => material.commitment(
                *epoch,
                spine
                    .epoch_ring()
                    .epoch_key(*epoch)
                    .ok_or_else(snapshot_expired)?
                    .as_bytes(),
            )?,
            Reference::Member(id) => material.member(
                spine
                    .epoch_ring()
                    .active_devices()
                    .get(id)
                    .ok_or_else(snapshot_expired)?,
            )?,
        }
    }
    Ok(())
}
fn export<S: MaterializedStore>(
    spine: &SpineEngine<S>,
    recipient: &DevicePublicRecord,
    reference: &Reference,
) -> Result<KeyItem> {
    match reference {
        Reference::Member(id) => Ok(spine
            .epoch_ring()
            .active_devices()
            .get(id)
            .ok_or_else(snapshot_expired)?
            .clone()
            .into()),
        Reference::Epoch(epoch) => Ok(KeyItem::Epoch {
            epoch: epoch.get(),
            sealed: seal_for_device(
                spine.agent_id(),
                recipient,
                &format!("epoch-key/{}", epoch.get()),
                spine
                    .epoch_ring()
                    .epoch_key(*epoch)
                    .ok_or_else(snapshot_expired)?
                    .as_bytes(),
            )?
            .into(),
        }),
        Reference::Entry(name, _) => {
            let key = entry_key(spine, name)?.ok_or_else(snapshot_expired)?;
            Ok(KeyItem::Secret(SecretItem {
                name: name.clone(),
                sealed: seal_for_device(spine.agent_id(), recipient, name, &key.to_bytes())?.into(),
            }))
        }
    }
}
