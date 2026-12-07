//! Device sealing is owned by the daemon; these opaque bytes must never be stored in plaintext.

use super::*;
use openmls::prelude::{
    KeyPackage, KeyPackageBundle, KeyPackageIn, LeafNodeLifetimePolicy, ProtocolVersion,
};
use openmls_traits::storage::StorageProvider as _;
use zeroize::Zeroize as _;

const MAX_STATE_BYTES: usize = 16 * 1024 * 1024;
const MAX_KEY_PACKAGE_BYTES: usize = 64 * 1024;
const MAX_WELCOME_BYTES: usize = 4 * 1024 * 1024;

/// Sensitive full join state. No Debug/Serialize implementation; use only as input to
/// `gleanit_crypto::device_seal::seal_for_device`, never logs or a plaintext database column.
pub struct PrivateJoinState(Zeroizing<Vec<u8>>);

impl std::ops::Deref for PrivateJoinState {
    type Target = [u8];
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

/// An exact duplicate never returns an engine that could reset an already advanced room's ratchet.
pub enum JoinAcceptance {
    Joined(Box<GroupRoomEngine>),
    AlreadyJoined { epoch: u64 },
}

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct AcceptedWelcome {
    welcome_digest: [u8; 32],
    tree_digest: [u8; 32],
    epoch: u64,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct JoinState {
    version: u32,
    room_id: String,
    identity: String,
    signing_seed: [u8; 32],
    key_package: Vec<u8>,
    entries: Vec<(String, String)>,
    accepted: Option<AcceptedWelcome>,
}

impl Drop for JoinState {
    fn drop(&mut self) {
        self.signing_seed.zeroize();
        self.entries.zeroize();
    }
}

pub(super) fn validate_room_id(room_id: &str) -> Result<()> {
    if room_id.trim().is_empty() || room_id.len() > 1024 {
        return Err(mls_error("PendingJoin room", "empty or over 1024 bytes"));
    }
    Ok(())
}

impl PendingJoin {
    /// Full snapshot including signer and KeyPackage private material, or accepted room + consumed
    /// receipt. Seal with the existing device seal under Agent/device/room/operation/KP binding,
    /// then atomically persist BEFORE publishing a KeyPackage or acknowledging a Welcome.
    /// Do not replicate this provider to another device or put it on the control plane.
    pub fn export_private_state(&self) -> Result<PrivateJoinState> {
        let state = JoinState {
            version: 1,
            room_id: self.room_id.clone(),
            identity: self.identity.name().into(),
            signing_seed: self.identity.signing_key().to_bytes(),
            key_package: self.key_package_bytes.clone(),
            entries: self.provider.snapshot_entries()?,
            accepted: self.accepted.clone(),
        };
        let bytes = Zeroizing::new(
            serde_json::to_vec(&state).map_err(|err| mls_error("编码 PendingJoin", err))?,
        );
        if bytes.len() > MAX_STATE_BYTES {
            return Err(mls_error("PendingJoin", "snapshot exceeds 16 MiB"));
        }
        Ok(PrivateJoinState(bytes))
    }

    /// Import only after `open_for_device` authenticated the expected operation binding. Checks
    /// exact room, local identity/key, public KeyPackage and its stored private bundle. Input is
    /// bounded to 16 MiB; KeyPackage to 64 KiB. This does not authenticate an unsealed blob.
    pub fn import_private_state(
        room_id: &str,
        identity: &MlsIdentity,
        key_package: &[u8],
        bytes: &[u8],
    ) -> Result<Self> {
        validate_room_id(room_id)?;
        if bytes.len() > MAX_STATE_BYTES || key_package.len() > MAX_KEY_PACKAGE_BYTES {
            return Err(mls_error("PendingJoin", "state or KeyPackage too large"));
        }
        let state: JoinState =
            serde_json::from_slice(bytes).map_err(|err| mls_error("解析 PendingJoin", err))?;
        if state.version != 1
            || state.room_id != room_id
            || state.identity != identity.name()
            || SigningKey::from_bytes(&state.signing_seed)
                .verifying_key()
                .to_bytes()
                != identity.verifying_key_bytes()
            || state.key_package != key_package
        {
            return Err(mls_error(
                "PendingJoin",
                "room, identity or KeyPackage binding mismatch",
            ));
        }
        // Reject duplicate/noncanonical entries instead of silently replacing a private value.
        if state.entries.is_empty()
            || state.entries.len() > 65536
            || state.entries.windows(2).any(|pair| pair[0].0 >= pair[1].0)
        {
            return Err(mls_error("PendingJoin", "invalid snapshot entries"));
        }
        let provider = RoomProvider::restore_from(&state.entries)?;
        let kp = validate_key_package(&provider, identity, key_package, state.accepted.is_some())?;
        let reference = kp
            .hash_ref(provider.crypto())
            .map_err(|err| mls_error("PendingJoin ref", err))?;
        let bundle: Option<KeyPackageBundle> = provider
            .storage()
            .key_package(&reference)
            .map_err(|err| mls_error("PendingJoin bundle", err))?;
        match &state.accepted {
            None => {
                let bundle = bundle
                    .ok_or_else(|| mls_error("PendingJoin", "missing private KeyPackage bundle"))?;
                if bundle.key_package() != &kp {
                    return Err(mls_error("PendingJoin", "stored KeyPackage mismatch"));
                }
            }
            Some(_) if bundle.is_some() => {
                return Err(mls_error(
                    "PendingJoin",
                    "accepted KeyPackage was not consumed",
                ));
            }
            Some(_) => {}
        }
        let pending = Self {
            room_id: room_id.into(),
            identity: identity.clone(),
            provider,
            key_package_bytes: key_package.to_vec(),
            accepted: state.accepted.clone(),
        };
        if pending.accepted.is_some() {
            pending.restore_joined_room()?;
        }
        Ok(pending)
    }

    /// Checks Welcome in a fresh provider copy. Bad or wrong-room Welcome never consumes private
    /// material. Success replaces the pending with ONE exportable accepted-room/consumption record.
    /// The caller must verify winning-candidate/permit authorization before this call, seal/persist
    /// the returned state before using the engine, and retry persistence or reload after write failure.
    pub fn accept_welcome(&mut self, welcome: &[u8], tree: &[u8]) -> Result<JoinAcceptance> {
        if welcome.len() > MAX_WELCOME_BYTES || tree.len() > MAX_WELCOME_BYTES {
            return Err(mls_error("PendingJoin", "Welcome or tree exceeds 4 MiB"));
        }
        let welcome_digest = *blake3::hash(welcome).as_bytes();
        let tree_digest = *blake3::hash(tree).as_bytes();
        if let Some(accepted) = &self.accepted {
            if accepted.welcome_digest != welcome_digest || accepted.tree_digest != tree_digest {
                return Err(mls_error(
                    "PendingJoin",
                    "already consumed by a different Welcome",
                ));
            }
            return Ok(JoinAcceptance::AlreadyJoined {
                epoch: accepted.epoch,
            });
        }
        // The legacy join parser permits trailing bytes; this checked boundary requires exact input.
        MlsMessageIn::tls_deserialize_exact_bytes(welcome)
            .map_err(|err| mls_error("PendingJoin Welcome", err))?;
        let working = Self {
            room_id: self.room_id.clone(),
            identity: self.identity.clone(),
            provider: RoomProvider::restore_from(&self.provider.snapshot_entries()?)?,
            key_package_bytes: self.key_package_bytes.clone(),
            accepted: None,
        };
        let joined = GroupRoomEngine::join(working, welcome, tree)?;
        self.check_joined(&joined.group)?;
        let provider = RoomProvider::restore_from(&joined.provider.snapshot_entries()?)?;
        self.provider = provider;
        self.accepted = Some(AcceptedWelcome {
            welcome_digest,
            tree_digest,
            epoch: joined.mls_epoch(),
        });
        Ok(JoinAcceptance::Joined(Box::new(joined)))
    }

    fn check_joined(&self, group: &MlsGroup) -> Result<()> {
        let kp = validate_key_package(
            &self.provider,
            &self.identity,
            &self.key_package_bytes,
            self.accepted.is_some(),
        )?;
        if group.group_id() != &GroupRoomEngine::group_id(&self.room_id)
            || group.own_leaf_node() != Some(kp.leaf_node())
        {
            return Err(mls_error(
                "PendingJoin",
                "Welcome room or own leaf mismatch",
            ));
        }
        Ok(())
    }

    /// Crash recovery ONLY: install this initial joined engine when no live/durable room has yet
    /// been installed. Never overwrite a more advanced room with this retained join receipt.
    pub fn restore_joined_room(&self) -> Result<Option<GroupRoomEngine>> {
        let Some(accepted) = &self.accepted else {
            return Ok(None);
        };
        let provider = RoomProvider::restore_from(&self.provider.snapshot_entries()?)?;
        let group = MlsGroup::load(
            provider.storage(),
            &GroupRoomEngine::group_id(&self.room_id),
        )
        .map_err(|err| mls_error("PendingJoin accepted room", err))?
        .ok_or_else(|| mls_error("PendingJoin", "missing accepted room"))?;
        self.check_joined(&group)?;
        if group.epoch().as_u64() != accepted.epoch {
            return Err(mls_error("PendingJoin", "accepted epoch mismatch"));
        }
        Ok(Some(GroupRoomEngine {
            room_id: self.room_id.clone(),
            identity: self.identity.clone(),
            provider,
            group,
            signer: RoomSigner {
                key: self.identity.signing_key().clone(),
            },
            publication: None,
            invitations: BTreeMap::new(),
        }))
    }
}

fn validate_key_package(
    provider: &RoomProvider,
    identity: &MlsIdentity,
    bytes: &[u8],
    already_accepted: bool,
) -> Result<KeyPackage> {
    // A device-authenticated success receipt remains recoverable after invitation expiry.
    // Fresh/pending joins still enforce lifetime; signatures and all bindings are always checked.
    let lifetime = if already_accepted {
        LeafNodeLifetimePolicy::Skip
    } else {
        LeafNodeLifetimePolicy::Verify
    };
    let kp = KeyPackageIn::tls_deserialize_exact_bytes(bytes)
        .map_err(|err| mls_error("PendingJoin KeyPackage", err))?
        .validate_with_lifetime_policy(provider.crypto(), ProtocolVersion::Mls10, lifetime)
        .map_err(|err| mls_error("PendingJoin KeyPackage validation", err))?;
    if kp.ciphersuite() != GROUP_CIPHERSUITE
        || kp.leaf_node().credential() != &identity.credential_with_key().credential
        || kp.leaf_node().signature_key().as_slice() != identity.verifying_key_bytes()
    {
        return Err(mls_error(
            "PendingJoin",
            "KeyPackage identity binding mismatch",
        ));
    }
    Ok(kp)
}

#[cfg(test)]
mod tests {
    use super::*;
    use openmls::prelude::Lifetime;

    #[test]
    fn accepted_recovery_checks_signatures_without_reapplying_invitation_expiry() -> Result<()> {
        let identity = MlsIdentity::from_seed("expired-test", [9; 32])?;
        let provider = RoomProvider::default();
        let signer = RoomSigner {
            key: identity.signing_key().clone(),
        };
        let bundle = KeyPackage::builder()
            .key_package_lifetime(Lifetime::init(0, 1))
            .build(
                GROUP_CIPHERSUITE,
                &provider,
                &signer,
                identity.credential_with_key(),
            )
            .map_err(|err| mls_error("test expired package", err))?;
        let mut bytes = bundle
            .key_package()
            .tls_serialize_detached()
            .map_err(|err| mls_error("test expired encoding", err))?;
        assert!(validate_key_package(&provider, &identity, &bytes, false).is_err());
        assert!(validate_key_package(&provider, &identity, &bytes, true).is_ok());
        if let Some(last) = bytes.last_mut() {
            *last ^= 1;
        }
        assert!(validate_key_package(&provider, &identity, &bytes, true).is_err());
        Ok(())
    }
}
