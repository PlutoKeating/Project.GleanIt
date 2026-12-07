use super::*;
use gleanit_fabric::{
    LeaseWitnessRecord,
    registry_witness::{LocalMembership, RegistrySnapshot},
};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// Constructed only by comparing the actor's actual grant/verified roster with
/// authenticated ingress GET state. No self-authentication or lease acquisition.
#[derive(Clone)]
pub struct Lease {
    scope: IngressScope,
    source: String,
    device: DeviceId,
    pub(super) run: Run,
    pub(super) floor: Option<CheckpointRef>,
    deadline: Instant,
    expires_at: u64,
}
impl IngressRuntime {
    pub async fn verify_lease(
        &self,
        access: &AccountAccess,
        client: &MetadataClient,
        snapshot: &RegistrySnapshot,
        grant: &LeaseWitnessRecord,
        requested_at: Instant,
    ) -> Result<Lease> {
        self.access(access)?;
        if snapshot.membership != LocalMembership::Active
            || !snapshot
                .verified
                .active
                .get(&self.device)
                .is_some_and(|k| k.ed25519_pubkey == self.key)
            || grant.agent_id != self.scope.agent_id
            || grant.holder_device_id != self.device.to_string()
        {
            return Err(Error::WaitingLease);
        }
        let state = client
            .ingress_state(&borrowed(access), &self.metadata_scope())
            .await?;
        let remote = state.lease.ok_or(Error::WaitingLease)?;
        if !state.lease_active
            || remote.device_id != grant.holder_device_id
            || remote.witness_epoch != grant.witness_epoch
            || state.run_id != Some(remote.run_id)
            || u64::try_from(grant.expires_at_ms).ok() != Some(remote.expires_at)
        {
            return Err(Error::WaitingLease);
        }
        let duration = grant
            .expires_at_ms
            .checked_sub(grant.updated_at_ms)
            .and_then(|v| u64::try_from(v).ok())
            .filter(|v| *v > 0 && *v <= 30_000)
            .ok_or(Error::WaitingLease)?;
        let lease = Lease {
            scope: self.scope.clone(),
            source: self.config.source_id.clone(),
            device: self.device,
            run: Run {
                run_id: remote.run_id,
                witness_epoch: remote.witness_epoch,
                tip: snapshot.verified.checkpoint.tip.clone(),
            },
            floor: state.floor.map(|r| CheckpointRef {
                run_id: r.run_id,
                seq: r.seq,
                commitment: r.commitment,
            }),
            deadline: requested_at + Duration::from_millis(duration),
            expires_at: remote.expires_at,
        };
        self.check_lease(&lease)?;
        Ok(lease)
    }
    fn check_lease(&self, lease: &Lease) -> Result<()> {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|_| Error::WaitingLease)?
            .as_millis();
        if lease.scope != self.scope
            || lease.source != self.config.source_id
            || lease.device != self.device
            || Instant::now() >= lease.deadline
            || now >= u128::from(lease.expires_at)
        {
            return Err(Error::WaitingLease);
        }
        Ok(())
    }
    pub(super) fn current(&self, leases: &watch::Receiver<Option<Lease>>) -> Result<Lease> {
        let lease = leases.borrow().clone().ok_or(Error::WaitingLease)?;
        self.check_lease(&lease)?;
        Ok(lease)
    }
    pub(super) fn start_run(&self, lease: &Lease) -> Result<()> {
        self.check_lease(lease)?;
        let mut inbox = self.inbox()?;
        if inbox.status()?.run.as_ref() == Some(&lease.run) {
            return Ok(());
        }
        inbox
            .start_run(lease.run.clone(), lease.floor.clone())
            .map_err(|e| match e {
                InboxError::Missing | InboxError::NeedsCheckpoint => Error::WaitingMaterial,
                other => Error::Inbox(other),
            })
    }
    pub(super) async fn fence(
        &self,
        mut leases: watch::Receiver<Option<Lease>>,
        initial: &Lease,
    ) -> Result<()> {
        let mut previous = initial.clone();
        loop {
            let next = self.current(&leases)?;
            if Instant::now() >= previous.deadline
                || next.run.run_id != initial.run.run_id
                || next.floor != initial.floor
                || next.run.witness_epoch < previous.run.witness_epoch
            {
                return Err(Error::WaitingLease);
            }
            previous = next;
            tokio::select! { biased;
                _ = tokio::time::sleep_until(previous.deadline.into()) => return Err(Error::WaitingLease),
                changed = leases.changed() => { if changed.is_err() { return Err(Error::WaitingLease); } }
            }
        }
    }
}
