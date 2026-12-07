use crate::peer_key_material::{SourceBinding, VerifiedMaterial, open_pair_root};
use gleanit_crypto::{
    AccountRootKey, DeviceIdentity, DevicePublicRecord, EpochKey, EpochKeyRing, hex_decode_fixed,
    open_for_device,
    roster::{Checkpoint, RosterEntry, verify_prefix},
};
use gleanit_fabric::{
    metadata::{PairStart, PairingResponse, PairingScope, verify_invitation},
    peer_keys::{KeyItem, KeyKind, KeyPage, KeyRequest, KeyScope},
};
use gleanit_types::{Epoch, GleanItError, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use zeroize::Zeroizing;

/// Public evidence. `invitation` and `fingerprint` MUST come from the other
/// device/user independently, never automatically from the rendezvous response.
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PairApproval {
    pub scope: PairingScope,
    pub invitation: PairStart,
    pub response: PairingResponse,
    pub fingerprint: String,
    pub checkpoint: Checkpoint,
    pub entries: Vec<RosterEntry>,
}
pub struct ConfirmedPair {
    pub(super) approval: PairApproval,
    pub(super) approved_at: u64,
    pub(super) root: [u8; 32],
    pub(super) material: VerifiedMaterial,
}
impl ConfirmedPair {
    /// Extend only an already checked approval. The signed invitation, Join,
    /// fingerprint and TTL are unchanged; a full chain must contain its old tip.
    pub(super) fn extend(&self, entries: &[RosterEntry], now_ms: u64) -> Result<Self> {
        let scope = &self.approval.scope;
        let roster = verify_prefix(
            &scope.subject_hash,
            scope.agent_id,
            &self.root,
            &self.approval.checkpoint,
            entries,
        )?;
        let mut approval = self.approval.clone();
        approval.checkpoint = roster.checkpoint;
        approval.entries = entries.to_vec();
        Self::verify(approval, scope.authority_digest, scope.subject_hash, now_ms)
    }
    pub fn expires_at_ms(&self) -> u64 {
        self.approval.invitation.expires_at
    }
    pub(crate) fn collection_limits(&self) -> Result<(usize, usize)> {
        let roster = verify_prefix(
            &self.approval.scope.subject_hash,
            self.approval.scope.agent_id,
            &self.root,
            &self.approval.checkpoint,
            &self.approval.entries,
        )?;
        Ok((roster.active.len(), roster.epoch_key_commitments.len()))
    }
    pub fn pairing_id(&self) -> &str {
        &self.approval.scope.pairing_id
    }
    pub fn sender(&self) -> &DevicePublicRecord {
        &self.approval.invitation.device
    }
    /// A/U are obtained from the unique Actor's current AccountAccess.
    pub fn verify(
        approval: PairApproval,
        authority: [u8; 32],
        subject: [u8; 32],
        now_ms: u64,
    ) -> Result<Self> {
        let scope = &approval.scope;
        if scope.authority_digest != authority || scope.subject_hash != subject {
            return Err(invalid("account binding mismatch"));
        }
        verify_invitation(scope, &approval.invitation, &approval.response, now_ms)
            .map_err(|_| invalid("invitation invalid or expired"))?;
        approval
            .response
            .verify_confirmation(scope, &approval.fingerprint, now_ms)
            .map_err(|_| invalid("independent confirmation rejected"))?;
        let root = hex_decode_fixed::<32>("pair root", &approval.invitation.root_key_hex)?;
        let start_height = usize::try_from(approval.invitation.checkpoint.height)
            .map_err(|_| invalid("checkpoint range"))?;
        let prefix = approval
            .entries
            .get(..start_height)
            .ok_or_else(|| invalid("missing start checkpoint"))?;
        let start = verify_prefix(
            &subject,
            scope.agent_id,
            &root,
            &approval.invitation.checkpoint,
            prefix,
        )?;
        // Starting device must have been authorized at the independently delivered
        // checkpoint, not merely somewhere later in the downloaded chain.
        let sender = &approval.invitation.device;
        if !start.active.get(&sender.device_id).is_some_and(|d| {
            d.ed25519_pubkey == sender.ed25519_pubkey
                && d.xwing_pubkey_blake3.as_bytes() == blake3::hash(&sender.xwing_pubkey).as_bytes()
        }) {
            return Err(invalid("inviter not active at invitation"));
        }
        let material = VerifiedMaterial::new(
            SourceBinding {
                authority,
                subject,
                agent_id: scope.agent_id,
                root,
            },
            approval.checkpoint.clone(),
            approval.entries.clone(),
        )?;
        let committed = verify_prefix(
            &subject,
            scope.agent_id,
            &root,
            &approval.invitation.checkpoint,
            &approval.entries,
        )?;
        let join = approval
            .response
            .join
            .as_ref()
            .ok_or_else(|| invalid("join missing"))?;
        for record in [sender, &join.device] {
            if !committed.active.get(&record.device_id).is_some_and(|d| {
                d.ed25519_pubkey == record.ed25519_pubkey
                    && d.xwing_pubkey_blake3.as_bytes()
                        == blake3::hash(&record.xwing_pubkey).as_bytes()
            }) {
                return Err(invalid("committed pairing membership missing"));
            }
        }
        Ok(Self {
            approval,
            approved_at: now_ms,
            root,
            material,
        })
    }
    pub fn scope(&self) -> KeyScope {
        KeyScope {
            authority: self.approval.scope.authority_digest,
            subject: self.approval.scope.subject_hash,
            agent_id: self.approval.scope.agent_id,
            checkpoint: self.approval.checkpoint.clone(),
        }
    }
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PairMaterials {
    pub root: KeyPage,
    pub members: Vec<KeyPage>,
    pub epochs: Vec<KeyPage>,
}
pub struct AdoptionCandidate {
    pub(super) root: AccountRootKey,
    pub(super) ring: EpochKeyRing,
}
impl AdoptionCandidate {
    pub fn ring(&self) -> &EpochKeyRing {
        &self.ring
    }
}
/// Receives target material without ever opening/relabeling the original Spine.
/// Pages come from fresh restricted QUIC channels; signatures and pagination are
/// rechecked here so disk recovery has the same checked construction path.
pub fn validate_pair_materials(
    pair: &ConfirmedPair,
    device: &DeviceIdentity,
    pages: &PairMaterials,
) -> Result<AdoptionCandidate> {
    let join = pair
        .approval
        .response
        .join
        .as_ref()
        .ok_or_else(|| invalid("join missing"))?;
    if join.device != device.public_record() {
        return Err(invalid("actual joining device mismatch"));
    }
    validate_pages(
        pair,
        device,
        KeyKind::PairRoot,
        std::slice::from_ref(&pages.root),
    )?;
    validate_pages(pair, device, KeyKind::Members, &pages.members)?;
    validate_pages(pair, device, KeyKind::Epochs, &pages.epochs)?;
    let scope = pair.scope();
    let root = open_pair_root(
        &pages.root,
        &scope,
        &pair.root,
        &pair.approval.scope.pairing_id,
        pair.approval.invitation.device.device_id,
        device,
    )?;
    let mut records = Vec::new();
    for page in &pages.members {
        for item in &page.items {
            let KeyItem::Member {
                device_id,
                ed25519_pubkey,
                xwing_pubkey,
            } = item
            else {
                return Err(invalid("invalid member item"));
            };
            records.push(DevicePublicRecord {
                device_id: *device_id,
                ed25519_pubkey: *ed25519_pubkey,
                xwing_pubkey: xwing_pubkey.clone(),
            });
        }
    }
    let mut keys = BTreeMap::new();
    for page in &pages.epochs {
        for item in &page.items {
            let KeyItem::Epoch { epoch, sealed } = item else {
                return Err(invalid("invalid epoch item"));
            };
            let raw = Zeroizing::new(open_for_device(
                scope.agent_id,
                device,
                &format!("epoch-key/{epoch}"),
                &sealed.clone().into(),
            )?);
            let bytes: [u8; 32] = raw
                .as_slice()
                .try_into()
                .map_err(|_| invalid("invalid epoch key length"))?;
            if keys
                .insert(Epoch::new(*epoch), EpochKey::from_bytes(bytes))
                .is_some()
            {
                return Err(invalid("duplicate epoch key"));
            }
        }
    }
    let ring = pair.material.restore_candidate(&records, keys)?;
    if ring.current_epoch_key().is_none() {
        return Err(invalid("keys_pending"));
    }
    Ok(AdoptionCandidate { root, ring })
}
/// Recheck a current root reply independently of the original material pages.
/// Membership/key installation is separate; this does not relabel an old page.
pub(super) fn validate_root_reply(
    pair: &ConfirmedPair,
    device: &DeviceIdentity,
    page: &KeyPage,
) -> Result<AccountRootKey> {
    let join = pair
        .approval
        .response
        .join
        .as_ref()
        .ok_or_else(|| invalid("join missing"))?;
    if join.device != device.public_record() {
        return Err(invalid("actual joining device mismatch"));
    }
    validate_pages(pair, device, KeyKind::PairRoot, std::slice::from_ref(page))?;
    open_pair_root(
        page,
        &pair.scope(),
        &pair.root,
        pair.pairing_id(),
        pair.sender().device_id,
        device,
    )
}
fn validate_pages(
    pair: &ConfirmedPair,
    device: &DeviceIdentity,
    kind: KeyKind,
    pages: &[KeyPage],
) -> Result<()> {
    if pages.is_empty() {
        return Err(invalid("material pages missing"));
    }
    let scope = pair.scope();
    let mut request = KeyRequest {
        kind,
        pairing_id: Some(pair.approval.scope.pairing_id.clone()),
        agent_id: scope.agent_id,
        sender_device_id: device.device_id(),
        recipient_device_id: pair.approval.invitation.device.device_id,
        checkpoint: scope.checkpoint.clone(),
        snapshot_id: None,
        page_index: 0,
        cursor: None,
        limit: 64,
    };
    let mut heads = None;
    for (index, page) in pages.iter().enumerate() {
        page.validate()?;
        if page.kind != request.kind
            || page.pairing_id != request.pairing_id
            || page.agent_id != request.agent_id
            || page.sender_device_id != request.recipient_device_id
            || page.recipient_device_id != request.sender_device_id
            || page.checkpoint != request.checkpoint
            || page.page_index != request.page_index
            || page.request_cursor != request.cursor
            || request
                .snapshot_id
                .as_ref()
                .is_some_and(|s| s != &page.snapshot_id)
        {
            return Err(invalid("material request binding mismatch"));
        }
        page.verify(&scope, &pair.approval.invitation.device.ed25519_pubkey)?;
        if heads.as_ref().is_some_and(|h| h != &page.heads)
            || (page.next_cursor.is_none() != (index + 1 == pages.len()))
        {
            return Err(invalid("incomplete or changing material snapshot"));
        }
        heads = Some(page.heads.clone());
        request.snapshot_id = Some(page.snapshot_id.clone());
        request.page_index += 1;
        request.cursor.clone_from(&page.next_cursor);
    }
    Ok(())
}
pub(super) fn invalid(detail: &str) -> GleanItError {
    GleanItError::IntegrityViolation {
        detail: format!("peer adoption: {detail}"),
    }
}
