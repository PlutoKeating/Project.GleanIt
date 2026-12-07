use super::{
    Inner, SessionError, SessionResult, SessionState,
    storage::{Binding, Store},
};
use gleanit_crypto::{hex_encode, roster::Checkpoint};
use gleanit_fabric::registry_witness::RegistryPinStore;
use gleanit_types::{AgentId, GleanItError};
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use std::sync::Arc;

pub struct AccountPinStore {
    pub(super) inner: Arc<Inner>,
    pub(super) owner: [u8; 32],
    pub(super) authority: [u8; 32],
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Pin {
    profile: Binding,
    owner: [u8; 32],
    agent: AgentId,
    root: [u8; 32],
    checkpoint: Checkpoint,
}
fn valid(checkpoint: &Checkpoint) -> bool {
    checkpoint.height <= 9_007_199_254_740_991
        && checkpoint.tip.len() == 64
        && checkpoint
            .tip
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}
fn monotonic(old: &Checkpoint, new: &Checkpoint) -> bool {
    valid(new) && new.height >= old.height && (new.height != old.height || new.tip == old.tip)
}
impl Store {
    pub(super) fn pin_owner(&self) -> SessionResult<[u8; 32]> {
        if self.status()?.state != SessionState::Ready {
            return Err(SessionError::AuthRequired);
        }
        Ok(self.current()?.ok_or(SessionError::AuthRequired)?.subject)
    }
    fn pin_name(&self, owner: &[u8; 32], agent: AgentId) -> String {
        format!(
            "account.pin/{}/{}/{}/{agent}",
            hex_encode(&self.profile.authority),
            self.profile.revision,
            hex_encode(owner)
        )
    }
    fn load_pin(&self, owner: &[u8; 32], agent: AgentId) -> SessionResult<Option<Pin>> {
        let encoded: Option<String> = self
            .db
            .query_row(
                "SELECT sealed FROM pins WHERE authority=?1 AND owner=?2 AND agent=?3",
                params![
                    self.profile.authority.as_slice(),
                    owner.as_slice(),
                    agent.to_string()
                ],
                |r| r.get(0),
            )
            .optional()?;
        encoded
            .map(|s| {
                let pin: Pin = self.unseal(&self.pin_name(owner, agent), &s)?;
                if pin.profile != self.profile
                    || pin.owner != *owner
                    || pin.agent != agent
                    || !valid(&pin.checkpoint)
                {
                    return Err(SessionError::Integrity);
                }
                Ok(pin)
            })
            .transpose()
    }
    fn save_pin(&mut self, pin: &Pin) -> SessionResult<()> {
        let encoded = self.seal(&self.pin_name(&pin.owner, pin.agent), pin)?;
        self.db.execute("INSERT INTO pins VALUES(?1,?2,?3,?4) ON CONFLICT(authority,owner,agent) DO UPDATE SET sealed=excluded.sealed",
            params![pin.profile.authority.as_slice(),pin.owner.as_slice(),pin.agent.to_string(),encoded])?;
        Ok(())
    }
    pub(super) fn confirm_pin(
        &mut self,
        agent: AgentId,
        root: [u8; 32],
        checkpoint: Checkpoint,
    ) -> SessionResult<()> {
        let owner = self.pin_owner()?;
        if !valid(&checkpoint) {
            return Err(SessionError::PinConflict);
        }
        if let Some(old) = self.load_pin(&owner, agent)? {
            // Explicit confirm is initialization/idempotent confirmation only.
            // All floor changes require the Registry compare-and-swap path.
            if old.root != root || old.checkpoint != checkpoint {
                return Err(SessionError::PinConflict);
            }
            return Ok(());
        }
        self.save_pin(&Pin {
            profile: self.profile.clone(),
            owner,
            agent,
            root,
            checkpoint,
        })
    }
}
impl AccountPinStore {
    fn bound(&self, store: &Store, sub: &[u8; 32]) -> SessionResult<()> {
        if self.authority != store.profile.authority {
            return Err(SessionError::ProfileMismatch);
        }
        if *sub != self.owner || store.pin_owner()? != self.owner {
            return Err(SessionError::OwnerMismatch);
        }
        Ok(())
    }
}
fn registry_error(_: SessionError) -> GleanItError {
    GleanItError::PermissionDenied {
        detail: "account pin unavailable or conflicting".into(),
    }
}
impl RegistryPinStore for AccountPinStore {
    fn load(
        &self,
        sub: &[u8; 32],
        agent: AgentId,
    ) -> gleanit_types::Result<([u8; 32], Checkpoint)> {
        let result = (|| {
            let store = self.inner.store()?;
            self.bound(&store, sub)?;
            let pin = store
                .load_pin(&self.owner, agent)?
                .ok_or(SessionError::PinConflict)?;
            Ok((pin.root, pin.checkpoint))
        })();
        result.map_err(registry_error)
    }
    fn advance(
        &self,
        sub: &[u8; 32],
        agent: AgentId,
        root: &[u8; 32],
        old: &Checkpoint,
        new: &Checkpoint,
    ) -> gleanit_types::Result<()> {
        let result = (|| {
            // One controller holds the process lock. This short mutex covers the
            // whole read/compare/write, independently of long HTTP operations.
            let mut store = self.inner.store()?;
            self.bound(&store, sub)?;
            let mut pin = store
                .load_pin(&self.owner, agent)?
                .ok_or(SessionError::PinConflict)?;
            if pin.root != *root || pin.checkpoint != *old || !monotonic(old, new) {
                return Err(SessionError::PinConflict);
            }
            pin.checkpoint = new.clone();
            store.save_pin(&pin)
        })();
        result.map_err(registry_error)
    }
}
