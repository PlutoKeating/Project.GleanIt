use super::*;
use gleanit_crypto::{
    AccountRootKey, DeviceIdentity, hex_encode, open_for_device, seal_for_device,
    verify_ed25519_signature,
};
use gleanit_fabric::peer_keys::{KeyItem, KeyKind, KeyPage, KeyRequest, SealedSecret, SecretItem};
use serde::{Deserialize, Serialize};

const LOCAL_ROOT_DOMAIN: &str = "gleanit/prepared-pair-root/local/v1";
const MAX_LOCAL_ROOT_BYTES: usize = 64 * 1024;

// Local-only authenticated persistence; these types deliberately have no Debug.
// The sole secret-bearing item is already sealed to the approved recipient.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct LocalRootPayload {
    version: u8,
    authority: [u8; 32],
    subject: [u8; 32],
    agent_id: AgentId,
    root: [u8; 32],
    original_checkpoint: Checkpoint,
    checkpoint: Checkpoint,
    pairing_id: String,
    sender: DevicePublicRecord,
    recipient: DevicePublicRecord,
    item: SecretItem,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct SignedLocalRoot {
    payload: LocalRootPayload,
    signature: String,
}

fn local_root_name(pairing_id: &str) -> String {
    format!("pair/{pairing_id}/prepared-root-local-v1")
}
fn local_root_signing_bytes(payload: &LocalRootPayload) -> Result<Vec<u8>> {
    serde_json::to_vec(&(LOCAL_ROOT_DOMAIN, payload))
        .map_err(|_| invalid("prepared pair root local encoding rejected"))
}
fn root_request(approval: &ApprovedPair) -> KeyRequest {
    KeyRequest {
        kind: KeyKind::PairRoot,
        pairing_id: Some(approval.pairing_id.clone()),
        agent_id: approval.scope.agent_id,
        sender_device_id: approval.recipient.device_id,
        recipient_device_id: approval.sender,
        checkpoint: approval.scope.checkpoint.clone(),
        snapshot_id: None,
        page_index: 0,
        cursor: None,
        limit: 1,
    }
}

/// Explicit controller approval, constructed ONLY after verifying the signed pair
/// transcript, independent full fingerprint and committed Add. A request is not
/// approval. The channel remains responsible for permit expiry on every send.
pub struct ApprovedPair {
    pub scope: KeyScope,
    pub pairing_id: String,
    pub sender: DeviceId,
    pub recipient: DevicePublicRecord,
}
/// Contains only a recipient-bound ciphertext, never an unlocked root.
pub struct PreparedPairRoot {
    approval: ApprovedPair,
    original_checkpoint: Checkpoint,
    sender_record: DevicePublicRecord,
    root: [u8; 32],
    item: SecretItem,
}

/// No storage lookup or password input: root unlocking is a separate explicit
/// controller action. The supplied secret must match the actual source root.
pub fn prepare_pair_root<S: MaterializedStore>(
    spine: &SpineEngine<S>,
    material: &VerifiedMaterial,
    approval: ApprovedPair,
    root: &AccountRootKey,
) -> Result<PreparedPairRoot> {
    material.source(spine, &approval.scope)?;
    if approval.sender != spine.local_device().device_id()
        || root.verifying_key_bytes()? != material.binding.root
    {
        return Err(invalid("pair root/source mismatch"));
    }
    material.member(&approval.recipient)?;
    material.member(&spine.local_device().public_record())?;
    root_request(&approval).validate()?;
    let name = format!("pair/{}/root", approval.pairing_id);
    let item = SecretItem {
        sealed: seal_for_device(
            spine.agent_id(),
            &approval.recipient,
            &name,
            root.as_bytes(),
        )?
        .into(),
        name,
    };
    Ok(PreparedPairRoot {
        original_checkpoint: approval.scope.checkpoint.clone(),
        approval,
        sender_record: spine.local_device().public_record(),
        root: material.binding.root,
        item,
    })
}
impl PreparedPairRoot {
    /// Opaque local bytes for the controller's private atomic storage. The caller
    /// must still hold a live, independently verified approval. Rebind first if
    /// the current verified checkpoint advanced. No root secret is serialized:
    /// the original recipient ciphertext and public bindings are signed by the
    /// sender, then sealed to that same local device. HPKE public-key sealing
    /// alone would not authenticate who created the persisted payload.
    pub fn export_local<S: MaterializedStore>(
        &self,
        spine: &SpineEngine<S>,
        material: &VerifiedMaterial,
        scope: &KeyScope,
    ) -> Result<Vec<u8>> {
        self.export_local_checked(spine, material, scope)
            .map_err(|_| invalid("prepared pair root local export rejected"))
    }

    fn export_local_checked<S: MaterializedStore>(
        &self,
        spine: &SpineEngine<S>,
        material: &VerifiedMaterial,
        scope: &KeyScope,
    ) -> Result<Vec<u8>> {
        material.source(spine, scope)?;
        if spine.local_device().public_record() != self.sender_record {
            return Err(invalid("local sender mismatch"));
        }
        self.validate_request(material, scope, &root_request(&self.approval))?;
        verify_prefix(
            &scope.subject,
            scope.agent_id,
            &self.root,
            &self.original_checkpoint,
            &material.entries,
        )?;
        let payload = LocalRootPayload {
            version: 1,
            authority: scope.authority,
            subject: scope.subject,
            agent_id: scope.agent_id,
            root: self.root,
            original_checkpoint: self.original_checkpoint.clone(),
            checkpoint: scope.checkpoint.clone(),
            pairing_id: self.approval.pairing_id.clone(),
            sender: self.sender_record.clone(),
            recipient: self.approval.recipient.clone(),
            item: self.item.clone(),
        };
        let signature = hex_encode(
            &spine
                .local_device()
                .sign_bytes(&local_root_signing_bytes(&payload)?)?,
        );
        let plaintext = Zeroizing::new(
            serde_json::to_vec(&SignedLocalRoot { payload, signature })
                .map_err(|_| invalid("local encoding"))?,
        );
        let sealed: SealedSecret = seal_for_device(
            scope.agent_id,
            &self.sender_record,
            &local_root_name(&self.approval.pairing_id),
            &plaintext,
        )?
        .into();
        let bytes = serde_json::to_vec(&sealed).map_err(|_| invalid("local encoding"))?;
        if bytes.len() > MAX_LOCAL_ROOT_BYTES {
            return Err(invalid("local material too large"));
        }
        Ok(bytes)
    }

    /// Restore ONLY after the controller independently revalidates the ORIGINAL
    /// approval (including its unchanged expiry). `approval.scope.checkpoint` is
    /// that original approved checkpoint; `scope` is the current verified tip.
    /// This packet grants no permit, sets no deadline, and cannot renew approval.
    /// Checks both retained checkpoints against the current complete v2 chain,
    /// original public records and actual local identity. Never opens/reseals the
    /// recipient's root item. All failures are redacted; neither state nor secrets
    /// are included in errors. Files and their lifecycle belong to the controller.
    pub fn restore_local<S: MaterializedStore>(
        spine: &SpineEngine<S>,
        material: &VerifiedMaterial,
        scope: &KeyScope,
        approval: ApprovedPair,
        sealed: &[u8],
    ) -> Result<Self> {
        Self::restore_local_checked(spine, material, scope, approval, sealed)
            .map_err(|_| invalid("prepared pair root local restore rejected"))
    }

    fn restore_local_checked<S: MaterializedStore>(
        spine: &SpineEngine<S>,
        material: &VerifiedMaterial,
        scope: &KeyScope,
        approval: ApprovedPair,
        sealed: &[u8],
    ) -> Result<Self> {
        material.source(spine, scope)?;
        if approval.scope.authority != scope.authority
            || approval.scope.subject != scope.subject
            || approval.scope.agent_id != scope.agent_id
            || approval.sender != spine.local_device().device_id()
            || sealed.len() > MAX_LOCAL_ROOT_BYTES
        {
            return Err(invalid("local approval mismatch"));
        }
        root_request(&approval).validate()?;
        let sender = spine.local_device().public_record();
        material.member(&sender)?;
        material.member(&approval.recipient)?;
        // Verify the original prefix itself, including both original member
        // records, not merely its presence somewhere in today's valid chain.
        let end = material
            .entries
            .partition_point(|entry| entry.height <= approval.scope.checkpoint.height);
        let original = VerifiedMaterial::new(
            material.binding.clone(),
            approval.scope.checkpoint.clone(),
            material.entries[..end].to_vec(),
        )?;
        original.member(&sender)?;
        original.member(&approval.recipient)?;
        let envelope: SealedSecret =
            serde_json::from_slice(sealed).map_err(|_| invalid("local decoding"))?;
        let plaintext = Zeroizing::new(open_for_device(
            scope.agent_id,
            spine.local_device(),
            &local_root_name(&approval.pairing_id),
            &envelope.into(),
        )?);
        let signed: SignedLocalRoot =
            serde_json::from_slice(&plaintext).map_err(|_| invalid("local decoding"))?;
        verify_ed25519_signature(
            &sender.ed25519_pubkey,
            &local_root_signing_bytes(&signed.payload)?,
            &gleanit_crypto::hex_decode_fixed::<64>("local signature", &signed.signature)?,
        )?;
        let payload = signed.payload;
        if payload.version != 1
            || payload.authority != scope.authority
            || payload.subject != scope.subject
            || payload.agent_id != scope.agent_id
            || payload.root != material.binding.root
            || payload.original_checkpoint != approval.scope.checkpoint
            || payload.sender != sender
            || payload.recipient != approval.recipient
            || payload.pairing_id != approval.pairing_id
        {
            return Err(invalid("local payload binding mismatch"));
        }
        let mut restored = Self {
            approval: ApprovedPair {
                scope: KeyScope {
                    checkpoint: payload.checkpoint,
                    ..approval.scope
                },
                ..approval
            },
            original_checkpoint: payload.original_checkpoint,
            sender_record: payload.sender,
            root: payload.root,
            item: payload.item,
        };
        // Reuses the same no-unlock continuation rules as a live CP refresh and
        // additionally pins the most recent checkpoint saved by this sender.
        restored.rebind(spine, material, scope)?;
        let request = root_request(&restored.approval);
        KeyPage::reply(
            &request,
            "local-restore-validation".into(),
            vec![],
            vec![KeyItem::Secret(restored.item.clone())],
            None,
        )
        .validate()?;
        Ok(restored)
    }

    /// Explicitly advance the approval's checkpoint after a verified roster
    /// refresh. The new chain must contain the old retained checkpoint; root,
    /// account/deployment, both original public records and recipient stay fixed.
    /// No root secret is accepted or unlocked, and the sealed item is unchanged.
    /// Failure leaves the old approval intact. Live pairing permit expiry remains
    /// the controller/channel's responsibility; this is not renewed approval.
    pub fn rebind<S: MaterializedStore>(
        &mut self,
        spine: &SpineEngine<S>,
        material: &VerifiedMaterial,
        scope: &KeyScope,
    ) -> Result<()> {
        material.source(spine, scope)?;
        let previous = &self.approval.scope;
        if scope.authority != previous.authority
            || scope.subject != previous.subject
            || scope.agent_id != previous.agent_id
            || material.binding.root != self.root
            || spine.local_device().public_record() != self.sender_record
        {
            return Err(invalid("pair rebind source mismatch"));
        }
        verify_prefix(
            &scope.subject,
            scope.agent_id,
            &self.root,
            &previous.checkpoint,
            &material.entries,
        )?;
        material.member(&self.sender_record)?;
        material.member(&self.approval.recipient)?;
        self.approval.scope = scope.clone();
        Ok(())
    }

    fn validate_request(
        &self,
        material: &VerifiedMaterial,
        scope: &KeyScope,
        request: &KeyRequest,
    ) -> Result<()> {
        if scope != &self.approval.scope
            || self.root != material.binding.root
            || request.kind != KeyKind::PairRoot
            || request.pairing_id.as_deref() != Some(self.approval.pairing_id.as_str())
            || request.sender_device_id != self.approval.recipient.device_id
            || request.recipient_device_id != self.approval.sender
            || request.page_index != 0
            || request.cursor.is_some()
            || request.snapshot_id.is_some()
        {
            return Err(invalid("pair approval mismatch"));
        }
        material.member(&self.sender_record)?;
        material.member(&self.approval.recipient)?;
        Ok(())
    }

    pub(super) fn revalidate_cached(
        &self,
        material: &VerifiedMaterial,
        scope: &KeyScope,
        request: &KeyRequest,
        cached: &KeyPage,
    ) -> Result<()> {
        self.validate_request(material, scope, request)?;
        if cached.items != [KeyItem::Secret(self.item.clone())] {
            return Err(invalid("cached pair root material mismatch"));
        }
        Ok(())
    }

    pub(super) fn page<S: MaterializedStore>(
        &self,
        spine: &SpineEngine<S>,
        material: &VerifiedMaterial,
        scope: &KeyScope,
        request: &KeyRequest,
    ) -> Result<KeyPage> {
        self.validate_request(material, scope, request)?;
        let mut page = KeyPage::reply(
            request,
            uuid::Uuid::new_v4().simple().to_string(),
            heads(spine)?,
            vec![KeyItem::Secret(self.item.clone())],
            None,
        );
        page.signature = "0".repeat(128);
        page.validate()?;
        page.signature.clear();
        Ok(page)
    }
}

/// For a pre-adoption joiner: no local Spine is relabelled or opened. The caller
/// supplies its independently confirmed root pin and expected pair/sender; page
/// signature/TLS/scope/pending-request verification must already have succeeded.
pub fn open_pair_root(
    page: &KeyPage,
    scope: &KeyScope,
    pinned_root: &[u8; 32],
    pairing_id: &str,
    sender: DeviceId,
    recipient: &DeviceIdentity,
) -> Result<AccountRootKey> {
    page.validate()?;
    if page.kind != KeyKind::PairRoot
        || page.agent_id != scope.agent_id
        || page.checkpoint != scope.checkpoint
        || page.pairing_id.as_deref() != Some(pairing_id)
        || page.sender_device_id != sender
        || page.recipient_device_id != recipient.device_id()
    {
        return Err(invalid("pair root binding mismatch"));
    }
    let Some(KeyItem::Secret(item)) = page.items.first() else {
        return Err(invalid("missing root item"));
    };
    let key = super::receive::open_key(
        scope.agent_id,
        recipient,
        &format!("pair/{pairing_id}/root"),
        &item.sealed,
    )?;
    let root = AccountRootKey::from_bytes(*key);
    if &root.verifying_key_bytes()? != pinned_root {
        return Err(invalid("root pin mismatch"));
    }
    Ok(root)
}
