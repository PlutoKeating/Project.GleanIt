//! Ingress coordination on the existing Account Actor's runtime. No login, second
//! Inbox writer, implicit reconnect, model loop, or outbound channel is created.
//!
//! The actor supplies its verified access/roster, actual lease and existing node.
//! Drive `serve` to completion after clearing its lease watch; do not abort it:
//! completion includes joining source I/O and retiring only proven closed WS ACKs.
mod business;
mod lease;
mod peer;
mod source;
pub use lease::Lease;
pub use peer::IngressRouter;
pub use source::{Credentials, SourceConfig, SourceIdentity};

use crate::account_session::{AccountAccess, AccountSession};
use gleanit_channels::{connectors, inbox::*};
use gleanit_crypto::{DeviceIdentity, hex_encode};
use gleanit_fabric::{
    ingress_peer::IngressScope,
    metadata::{self, MetadataClient},
};
use gleanit_types::DeviceId;
use std::{
    path::Path,
    sync::{
        Arc, Mutex, MutexGuard,
        atomic::{AtomicBool, Ordering},
    },
};
use tokio::sync::watch;

pub type Result<T> = std::result::Result<T, Error>;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Binding,
    Busy,
    WaitingLease,
    WaitingCredentials,
    WaitingMaterial,
    Storage,
    Account,
    Inbox(InboxError),
    Metadata(metadata::MetadataError),
    Source(connectors::Error),
    Peer(gleanit_fabric::ingress_peer::IngressError),
}
impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "ingress runtime {self:?}")
    }
}
impl std::error::Error for Error {}
impl From<InboxError> for Error {
    fn from(e: InboxError) -> Self {
        Self::Inbox(e)
    }
}
impl From<metadata::MetadataError> for Error {
    fn from(e: metadata::MetadataError) -> Self {
        Self::Metadata(e)
    }
}
impl From<connectors::Error> for Error {
    fn from(e: connectors::Error) -> Self {
        Self::Source(e)
    }
}
impl From<gleanit_fabric::ingress_peer::IngressError> for Error {
    fn from(e: gleanit_fabric::ingress_peer::IngressError) -> Self {
        Self::Peer(e)
    }
}

/// Unknown is not Sent. SQLite Pending includes unpublished, authorized-unsent and
/// send-unknown operations; exact original material remains available for reconciliation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AckOutcome {
    Unknown(AckId),
    Sent(AckId),
    Retired(AckId),
}
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Progress {
    /// Session task exists; this does not claim a successful platform handshake.
    pub source_task_running: bool,
    pub last_ack: Option<AckOutcome>,
}

pub struct IngressRuntime {
    inbox: Mutex<Inbox>,
    config: SourceConfig,
    binding: Binding,
    scope: IngressScope,
    device: DeviceId,
    key: [u8; 32],
    active: AtomicBool,
    progress: Mutex<Progress>,
}
struct Active<'a>(&'a AtomicBool);
impl Drop for Active<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}
impl IngressRuntime {
    fn enter(&self) -> Result<Active<'_>> {
        if self.active.swap(true, Ordering::SeqCst) {
            return Err(Error::Busy);
        }
        Ok(Active(&self.active))
    }
    /// `path` is in the actor's protected Agent data tree. Config is loaded from
    /// protected local configuration with a stable opaque source_id, never a secret.
    /// Opening pins the actual Inbox binding; callers cannot swap its private handle.
    pub fn open(
        path: &Path,
        access: &AccountAccess,
        scope: IngressScope,
        device: DeviceIdentity,
        config: SourceConfig,
    ) -> Result<Arc<Self>> {
        if access.authority() != scope.authority || access.subject_hash() != scope.owner {
            return Err(Error::Binding);
        }
        let binding = Binding {
            authority: hex_encode(&scope.authority),
            owner: hex_encode(&scope.owner),
            agent_id: scope.agent_id.to_string(),
            source_id: config.source_id.clone(),
        };
        // Inbox's existing local-source binding also pins this Agent's public root
        // across reopen; changing root cannot relabel a surviving source database.
        let local_source = serde_json::to_string(&(
            hex_encode(&scope.root_verifying_key),
            config.local_identity()?,
        ))
        .map_err(|_| Error::Binding)?;
        let inbox = Inbox::open(path, binding.clone(), &local_source, device.clone())?;
        Ok(Arc::new(Self {
            inbox: Mutex::new(inbox),
            config,
            binding,
            scope,
            device: device.device_id(),
            key: *device.ed25519_public_key(),
            active: AtomicBool::new(false),
            progress: Mutex::new(Progress::default()),
        }))
    }
    fn inbox(&self) -> Result<MutexGuard<'_, Inbox>> {
        self.inbox.try_lock().map_err(|_| Error::Busy)
    }
    fn access(&self, access: &AccountAccess) -> Result<()> {
        if access.authority() != self.scope.authority || access.subject_hash() != self.scope.owner {
            return Err(Error::Binding);
        }
        Ok(())
    }
    fn metadata_scope(&self) -> metadata::ingress::IngressScope {
        metadata::ingress::IngressScope {
            authority_digest: self.scope.authority,
            subject_hash: self.scope.owner,
            agent_id: self.scope.agent_id.to_string(),
            source_id: self.config.source_id.clone(),
        }
    }
    pub fn status(&self) -> Result<Status> {
        Ok(self.inbox()?.status()?)
    }
    pub fn progress(&self) -> Result<Progress> {
        self.progress
            .lock()
            .map(|p| p.clone())
            .map_err(|_| Error::Storage)
    }
    fn ack_progress(&self, outcome: AckOutcome) -> Result<()> {
        self.progress.lock().map_err(|_| Error::Storage)?.last_ack = Some(outcome);
        Ok(())
    }
    pub fn pending_acks(&self, after: Option<&AckId>, limit: usize) -> Result<Vec<PreparedAck>> {
        Ok(self.inbox()?.pending_acks_after(after, limit)?)
    }
    pub fn ack_state(&self, id: &AckId) -> Result<AckState> {
        Ok(self.inbox()?.ack_state(id)?)
    }

    /// One physical Session, ending on loss/expiry, account error or source failure.
    /// Renew via the watch with `verify_lease` output; None is a priority stop.
    /// No reconnect or POST retry is hidden here. Actor may explicitly start again
    /// only after obtaining a fresh lease/state and supplying local credentials.
    pub async fn serve(
        &self,
        account: &AccountSession,
        client: &MetadataClient,
        leases: watch::Receiver<Option<Lease>>,
        credentials: Option<Credentials>,
        transport: Option<connectors::TransportConfig>,
    ) -> Result<()> {
        let _active = self.enter()?;
        let initial = self.current(&leases)?;
        if account.profile().config.authority_binding_digest() != self.scope.authority
            || account.status().map_err(|_| Error::Account)?.subject_hash != Some(self.scope.owner)
        {
            return Err(Error::Binding);
        }
        let credentials = credentials.ok_or(Error::WaitingCredentials)?;
        let source = self.config.source(credentials)?;
        let transport = match transport {
            Some(transport) => transport,
            None => source.official_transport()?,
        };
        self.start_run(&initial)?;
        let mut session = connectors::Session::start(
            source,
            transport,
            self.binding.clone(),
            initial.run.clone(),
        )?;
        self.progress
            .lock()
            .map_err(|_| Error::Storage)?
            .source_task_running = true;
        let result = tokio::select! { biased;
            result = self.fence(leases.clone(), &initial) => result,
            result = self.work(account, client, &leases, &mut session) => result,
        };
        // Cancellation before join, then and only then consume its physical closure fact.
        session.cancel();
        let closed = session.close().await;
        self.progress
            .lock()
            .map_err(|_| Error::Storage)?
            .source_task_running = false;
        let closed = closed?;
        if let Some(closed_ws) = closed.closed_websocket {
            let mut after = None;
            loop {
                let pending = self.inbox()?.pending_acks_after(after.as_ref(), 128)?;
                if pending.is_empty() {
                    break;
                }
                for ack in pending {
                    after = Some(ack.id.clone());
                    if ack.id.run_id == closed_ws.run_id
                        && matches!(&ack.target, AckTarget::WebSocket { connection_id, .. } if *connection_id == closed_ws.connection_id)
                    {
                        self.inbox()?
                            .retire_closed_websocket_ack(&ack.id, &closed_ws)?;
                        self.ack_progress(AckOutcome::Retired(ack.id))?;
                    }
                }
            }
        }
        result.and(closed.outcome.map_err(Error::Source))
    }
    async fn work(
        &self,
        account: &AccountSession,
        client: &MetadataClient,
        leases: &watch::Receiver<Option<Lease>>,
        session: &mut connectors::Session,
    ) -> Result<()> {
        // A restarted Telegram session can send only exact read-back authorized old
        // targets. Old WS targets never belong to this new physical connection.
        if matches!(self.config.identity, SourceIdentity::Telegram { .. }) {
            let mut after = None;
            loop {
                let pending = self.inbox()?.pending_acks_after(after.as_ref(), 128)?;
                if pending.is_empty() {
                    break;
                }
                for ack in pending {
                    after = Some(ack.id.clone());
                    if ack.id.run_id == self.current(leases)?.run.run_id {
                        self.confirm(account, client, session, ack, false).await?;
                    }
                }
            }
            let lease = self.current(leases)?;
            self.start_run(&lease)?;
            if matches!(self.status()?.cursor, Some(Cursor::Telegram { .. })) {
                let ack = self.inbox()?.prepare_telegram_ack(&lease.run)?;
                self.confirm(account, client, session, ack, true).await?;
            }
        }
        loop {
            let Some(batch) = session.next_batch().await? else {
                return Ok(());
            };
            let lease = self.current(leases)?;
            self.start_run(&lease)?;
            let ack = self.inbox()?.receive(&lease.run, batch)?;
            self.confirm(account, client, session, ack, true).await?;
        }
    }
    async fn confirm(
        &self,
        account: &AccountSession,
        client: &MetadataClient,
        session: &connectors::Session,
        ack: PreparedAck,
        publish: bool,
    ) -> Result<()> {
        self.ack_progress(AckOutcome::Unknown(ack.id.clone()))?;
        let access = account.access().await.map_err(|_| Error::Account)?;
        self.access(&access)?;
        let access = borrowed(&access);
        // Inbox stores this fixed DTO/nonce/signature. No re-signing/re-sealing occurs.
        let bytes = serde_json::to_vec(&ack.publication).map_err(|_| Error::Storage)?;
        let scope = self.metadata_scope();
        let receipt = if publish {
            match client
                .publish_ingress(&access, &scope, &self.key, &bytes)
                .await
            {
                Ok(receipt) => receipt,
                Err(metadata::MetadataError::Transport | metadata::MetadataError::Unavailable) => {
                    client
                        .ingress_receipt(&access, &scope, &self.key, &bytes)
                        .await?
                }
                Err(e) => return Err(e.into()),
            }
        } else {
            client
                .ingress_receipt(&access, &scope, &self.key, &bytes)
                .await?
        };
        let receipt: Receipt =
            serde_json::from_value(serde_json::to_value(receipt).map_err(|_| Error::Storage)?)
                .map_err(|_| Error::Storage)?;
        let authorized = {
            let mut inbox = self.inbox()?;
            inbox.authorize(&receipt)?;
            inbox.authorized_ack(&ack.id)?
        };
        session.acknowledge(authorized).await?;
        self.inbox()?.mark_ack_sent(&ack.id)?;
        self.ack_progress(AckOutcome::Sent(ack.id))
    }
}
pub(crate) fn borrowed(access: &AccountAccess) -> metadata::AccountAccess<'_> {
    metadata::AccountAccess::from_verified(access.metadata(), access.access_token())
}
