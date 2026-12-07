//! Exact signed revoke and device-sealed candidate. A losing key is never installed.
use super::*;
use gleanit_crypto::{
    EpochKey, hex_decode_fixed, open_for_device, roster::RosterEntry, seal_for_device,
    verify_ed25519_signature,
};
use gleanit_fabric::peer_keys::SealedSecret;
use gleanit_types::DeviceId;
use serde::{Deserialize, Serialize};
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Intent {
    authority: [u8; 32],
    subject: [u8; 32],
    agent: AgentId,
    checkpoint: Checkpoint,
    device: DeviceId,
    entry: RosterEntry,
    body: Vec<u8>,
    key: SealedSecret,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Saved {
    intent: Intent,
    signature: String,
}
fn purpose(entry: &RosterEntry) -> String {
    format!("registry/revoke/{}", entry.signature)
}
impl Actor {
    pub(super) async fn revoke_peer(
        &mut self,
        device: DeviceId,
        passphrase: Option<String>,
    ) -> Result<Reply> {
        self.reconcile(None, false).await?;
        let session = self
            .session
            .as_ref()
            .ok_or_else(|| error("auth_required"))?;
        let access = session.access().await.map_err(session_error)?;
        let registry = self
            .registry
            .clone()
            .ok_or_else(|| error("registry unavailable"))?;
        registry.update_access(access.metadata(), access.access_token())?;
        let mut snapshot = registry.refresh_roster().await?;
        let path = self.home.join(format!("fabric/revocations/{device}.json"));
        let core = self.core.upgrade().ok_or_else(|| error("stopped"))?;
        let saved = match fs::read(&path) {
            Ok(bytes) => {
                let saved: Saved =
                    serde_json::from_slice(&bytes).map_err(|_| error("invalid revoke intent"))?;
                verify_ed25519_signature(
                    self.device.ed25519_public_key(),
                    &serde_json::to_vec(&saved.intent).map_err(|_| error("revoke encoding"))?,
                    &hex_decode_fixed::<64>("revoke signature", &saved.signature)?,
                )?;
                saved
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                if !snapshot.verified.active.contains_key(&device) {
                    return Err(error("device already inactive"));
                }
                let root = core.account_root(passphrase.as_deref())?;
                let (entry, key) = core.plan_account_revoke(&access, &snapshot, device, &root)?;
                let sealed = seal_for_device(
                    self.agent,
                    &self.device.public_record(),
                    &purpose(&entry),
                    key.as_bytes(),
                )?
                .into();
                let intent = Intent {
                    authority: access.authority(),
                    subject: access.subject_hash(),
                    agent: self.agent,
                    checkpoint: snapshot.verified.checkpoint.clone(),
                    device,
                    body: serde_json::to_vec(&entry).map_err(|_| error("revoke encoding"))?,
                    entry,
                    key: sealed,
                };
                let signature = hex_encode(&self.device.sign_bytes(
                    &serde_json::to_vec(&intent).map_err(|_| error("revoke encoding"))?,
                )?);
                let saved = Saved { intent, signature };
                crate::daemon::write_private_file_atomic(
                    &path,
                    &serde_json::to_vec(&saved).map_err(|_| error("revoke encoding"))?,
                )?;
                saved
            }
            Err(_) => return Err(error("revoke intent unavailable")),
        };
        let intent = saved.intent;
        if intent.authority != access.authority()
            || intent.subject != access.subject_hash()
            || intent.agent != self.agent
            || intent.device != device
            || intent.entry.writer_device_id != self.device.device_id()
        {
            return Err(error("revoke intent binding changed"));
        }
        let index = usize::try_from(intent.entry.height.saturating_sub(1))
            .map_err(|_| error("invalid revoke height"))?;
        if snapshot.entries.get(index) != Some(&intent.entry) {
            if snapshot.verified.checkpoint != intent.checkpoint {
                return Err(error("checkpoint_conflict"));
            }
            let response = registry.append_exact(&intent.body).await;
            if matches!(&response, Err(GleanItError::CredentialRejected { .. })) {
                let _ = session
                    .refresh_rejected(access.generation())
                    .await
                    .map_err(session_error)?;
            }
            response?;
            snapshot = registry.refresh_roster().await?;
            if snapshot.entries.get(index) != Some(&intent.entry) {
                return Err(error("revoke not confirmed"));
            }
        }
        let bytes = zeroize::Zeroizing::new(open_for_device(
            self.agent,
            &self.device,
            &purpose(&intent.entry),
            &intent.key.into(),
        )?);
        let key = EpochKey::from_bytes(
            bytes
                .as_slice()
                .try_into()
                .map_err(|_| error("invalid revoke key"))?,
        );
        core.install_account_roster(
            &access,
            &snapshot,
            None,
            Some((intent.entry.change.epoch, key)),
        )?;
        self.reconcile(None, false).await?;
        Ok(Reply::Pair(Box::new(PairStatus {
            state: "revoked".into(),
            pairing_id: None,
            agent_id: Some(self.agent),
            fingerprint: None,
            expires_at: None,
            invitation: None,
        })))
    }
}
