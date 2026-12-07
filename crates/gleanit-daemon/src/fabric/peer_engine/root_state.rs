use super::*;
use gleanit_crypto::{open_for_device, roster::Checkpoint, seal_for_device};
use gleanit_fabric::peer_keys::SealedSecret;
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct RootState {
    expires_at: u64,
    checkpoint: Checkpoint,
    prepared: Vec<u8>,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct SignedRootState {
    body: RootState,
    signature: String,
}
impl PeerEngine {
    pub(super) fn root_path(&self, pairing: &str) -> Result<PathBuf> {
        let raw = gleanit_crypto::hex_decode_fixed::<32>("pairing", pairing)?;
        if gleanit_crypto::hex_encode(&raw) != pairing {
            return Err(invalid("invalid pairing path"));
        }
        Ok(self
            .home
            .join("fabric/prepared_peer_roots")
            .join(format!("{pairing}.json")))
    }
    pub(super) fn persist_root(
        &self,
        pairing: &str,
        expires_at: u64,
        prepared: &PreparedPairRoot,
        bound: &BoundMaterial,
    ) -> Result<()> {
        let path = self.root_path(pairing)?;
        if path
            .with_extension("revoked")
            .try_exists()
            .map_err(|_| invalid("prepared root read failed"))?
        {
            return Err(invalid("pairing revoked"));
        }
        if path
            .try_exists()
            .map_err(|_| invalid("prepared root read failed"))?
        {
            return Err(invalid("prepared root exists; restore original approval"));
        }
        borrow(self.source.as_ref(), |spine| {
            let body = RootState {
                expires_at,
                checkpoint: bound.scope.checkpoint.clone(),
                prepared: prepared.export_local(spine, &bound.material, &bound.scope)?,
            };
            let metadata =
                serde_json::to_vec(&body).map_err(|_| invalid("root deadline encoding"))?;
            let signature =
                gleanit_crypto::hex_encode(&spine.local_device().sign_bytes(&metadata)?);
            let raw = Zeroizing::new(
                serde_json::to_vec(&SignedRootState { body, signature })
                    .map_err(|_| invalid("root state encoding"))?,
            );
            let sealed: SealedSecret = seal_for_device(
                spine.agent_id(),
                &spine.local_device().public_record(),
                &format!("peer/root-state/{pairing}"),
                &raw,
            )?
            .into();
            write_private_file_atomic(
                &path,
                &serde_json::to_vec(&sealed).map_err(|_| invalid("root state encoding"))?,
            )?;
            for directory in [
                self.home.join("fabric/prepared_peer_roots"),
                self.home.join("fabric"),
                self.home.clone(),
            ] {
                std::fs::File::open(directory)
                    .and_then(|file| file.sync_all())
                    .map_err(|_| invalid("root state directory sync failed"))?;
            }
            Ok(())
        })
    }
    /// Requires the ORIGINAL approval checkpoint, not the refreshed tip. This only
    /// restores ciphertext; the Actor must reinstall a separately verified permit.
    pub fn restore_root(
        &self,
        pairing: &str,
        recipient: DevicePublicRecord,
        original_checkpoint: Checkpoint,
    ) -> Result<()> {
        let path = self.root_path(pairing)?;
        if path
            .with_extension("revoked")
            .try_exists()
            .map_err(|_| invalid("prepared root read failed"))?
        {
            return Err(invalid("pairing revoked"));
        }
        let bytes = std::fs::read(&path).map_err(|_| invalid("prepared root unavailable"))?;
        let sealed: SealedSecret =
            serde_json::from_slice(&bytes).map_err(|_| invalid("root state corrupt"))?;
        let mut state = super::super::lock_or_storage(&self.state)?;
        if state.stopped || state.roots.contains_key(pairing) {
            return Err(invalid("root restore lifecycle mismatch"));
        }
        let (root, expires_at) = borrow(self.source.as_ref(), |spine| {
            let raw = Zeroizing::new(open_for_device(
                spine.agent_id(),
                spine.local_device(),
                &format!("peer/root-state/{pairing}"),
                &sealed.into(),
            )?);
            let saved: SignedRootState =
                serde_json::from_slice(&raw).map_err(|_| invalid("root state corrupt"))?;
            let metadata =
                serde_json::to_vec(&saved.body).map_err(|_| invalid("root state encoding"))?;
            gleanit_crypto::verify_ed25519_signature(
                spine.local_device().ed25519_public_key(),
                &metadata,
                &gleanit_crypto::hex_decode_fixed::<64>("root state signature", &saved.signature)?,
            )?;
            let RootState {
                expires_at,
                checkpoint,
                prepared,
            } = saved.body;
            remaining(expires_at)?;
            if checkpoint != original_checkpoint {
                return Err(invalid("original root approval checkpoint changed"));
            }
            let mut original_scope = state.bound.scope.clone();
            original_scope.checkpoint = checkpoint;
            let approval = ApprovedPair {
                scope: original_scope,
                pairing_id: pairing.into(),
                sender: spine.local_device().device_id(),
                recipient,
            };
            Ok((
                PreparedPairRoot::restore_local(
                    spine,
                    &state.bound.material,
                    &state.bound.scope,
                    approval,
                    &prepared,
                )?,
                expires_at,
            ))
        })?;
        state
            .roots
            .insert(pairing.into(), RootDelivery { expires_at, root });
        Ok(())
    }
}
