//! Device-local account credentials, independent of the Agent spine and archives.
//!
//! Open once per daemon/home and share this controller (or an Arc) on a persistent
//! Tokio runtime/LocalSet (the OAuth exchange future is currently !Send). Network
//! operations take only the account operation lock; neither
//! a SQLite transaction nor the daemon core lock may surround these calls.
//! `open` refuses a different profile/revision/device; it never migrates credentials.
//! The first real AgentId remains only the device-seal AAD context after adoption.
//!
//! A token response is sealed and staged before userinfo. Promotion is one SQLite
//! transaction. An interrupted refresh without a staged response requires login:
//! neither process restart nor cancellation can safely retry that old credential.
//! No API exposes refresh tokens, raw sub, pending plaintext, or pin auto-trust.

mod pins;
mod storage;

use gleanit_crypto::{DeviceIdentity, roster::Checkpoint};
use gleanit_fabric::{
    ControlPlaneConfig,
    account::{AccountClient, AccountError, AccountMetadata, PendingAuthorization},
};
use gleanit_types::AgentId;
pub use pins::AccountPinStore;
use std::{
    fmt,
    path::Path,
    sync::{Arc, Mutex, MutexGuard},
    time::SystemTime,
};
use storage::{Current, Store};
use tokio::sync::Mutex as AsyncMutex;
use zeroize::Zeroizing;

pub type SessionResult<T> = Result<T, SessionError>;

/// Fixed, secret-free categories. Upstream/SQLite/parser error strings never escape.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SessionError {
    Storage,
    Integrity,
    DeviceMismatch,
    ProfileMismatch,
    OwnerMismatch,
    Busy,
    StaleGeneration,
    AuthRequired,
    PendingVerification,
    PinConflict,
    OAuth(AccountError),
}
impl fmt::Display for SessionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "account session {self:?}")
    }
}
impl std::error::Error for SessionError {}
impl From<AccountError> for SessionError {
    fn from(value: AccountError) -> Self {
        match value {
            AccountError::AuthRequired => Self::AuthRequired,
            other => Self::OAuth(other),
        }
    }
}
impl From<rusqlite::Error> for SessionError {
    fn from(_: rusqlite::Error) -> Self {
        Self::Storage
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionProfile {
    pub config: ControlPlaneConfig,
    pub revision: u64,
    /// Public trust anchor, persisted and device-authenticated with the profile.
    pub custom_ca_der: Option<Vec<u8>>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SessionState {
    AuthRequired,
    Ready,
    RefreshInFlight,
    PendingVerification,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionStatus {
    pub state: SessionState,
    pub generation: u64,
    pub subject_hash: Option<[u8; 32]>,
    pub expires_at: Option<SystemTime>,
    pub revision: u64,
    /// Historical sealing context, not an authorization identity.
    pub seal_agent_id: AgentId,
}

/// Opaque request stamp: a 401 can reject only the generation actually used.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AccessGeneration {
    authority: [u8; 32],
    subject: [u8; 32],
    revision: u64,
    generation: u64,
}
pub struct AccountAccess {
    access: Zeroizing<String>,
    generation: AccessGeneration,
    metadata: AccountMetadata,
}
impl AccountAccess {
    pub fn access_token(&self) -> &str {
        &self.access
    }
    pub fn generation(&self) -> AccessGeneration {
        self.generation
    }
    pub fn subject_hash(&self) -> [u8; 32] {
        self.generation.subject
    }
    pub fn authority(&self) -> [u8; 32] {
        self.generation.authority
    }
    pub fn expires_at(&self) -> Option<SystemTime> {
        self.metadata.expires_at
    }
    /// Verified A/U/issuer/client/scopes/expiry, for borrowed metadata HTTP context.
    pub fn metadata(&self) -> &AccountMetadata {
        &self.metadata
    }
}

/// In-memory, one-use PKCE attempt. Never serialize or send it to other devices.
pub struct SessionAuthorization {
    pending: PendingAuthorization,
    generation: u64,
    profile: SessionProfile,
    owner: Option<[u8; 32]>,
}
pub struct AccountSession {
    inner: Arc<Inner>,
    // This guard serializes discovery, login, verification and rotation, not status/pins.
    operation: AsyncMutex<Option<AccountClient>>,
}
struct Inner {
    store: Mutex<Store>,
    profile: SessionProfile,
}
impl Inner {
    fn store(&self) -> SessionResult<MutexGuard<'_, Store>> {
        self.store.lock().map_err(|_| SessionError::Storage)
    }
}
macro_rules! redacted {
    ($($t:ty),+ $(,)?) => {$(impl fmt::Debug for $t {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result { f.write_str(concat!(stringify!($t), " { [REDACTED] }")) }
    })+};
}
impl SessionAuthorization {
    /// Well-formed callback carrying this attempt's `state`.
    pub fn owns_callback(&self, callback: &str) -> bool {
        self.pending.owns_callback(callback)
    }
    /// This attempt's own `login_required`/`interaction_required` callback.
    pub fn is_login_interrupted(&self, callback: &str) -> bool {
        self.pending.is_login_interrupted(callback)
    }
}
redacted!(AccountSession, AccountAccess, SessionAuthorization);

impl AccountSession {
    /// Offline open. `home` must be the already resolved GLEANIT_HOME, never a
    /// repository or inferred environment path. Pass the existing device identity;
    /// no seeds are created here. CA DER selects verified self-hosted HTTPS roots.
    pub fn open(
        home: &Path,
        current_agent: AgentId,
        device: DeviceIdentity,
        config: ControlPlaneConfig,
        revision: u64,
        custom_ca_der: Option<Vec<u8>>,
    ) -> SessionResult<Self> {
        let profile = SessionProfile {
            config,
            revision,
            custom_ca_der,
        };
        let store = Store::open(home, current_agent, device, &profile)?;
        Self::from_store(store)
    }

    /// Offline restart using only the existing device and selected on-disk profile.
    /// None means unconfigured; no official profile, old Hub or environment fallback
    /// is created. The historical seal Agent stays unchanged after adoption.
    pub fn reopen(
        home: &Path,
        current_agent: AgentId,
        device: DeviceIdentity,
    ) -> SessionResult<Option<Self>> {
        Store::reopen(home, current_agent, device)?
            .map(Self::from_store)
            .transpose()
    }

    fn from_store(store: Store) -> SessionResult<Self> {
        let profile = store.session_profile()?;
        Ok(Self {
            inner: Arc::new(Inner {
                store: Mutex::new(store),
                profile,
            }),
            operation: AsyncMutex::new(None),
        })
    }

    pub fn profile(&self) -> SessionProfile {
        self.inner.profile.clone()
    }
    /// Only a short local database read; never takes the account operation lock.
    pub fn status(&self) -> SessionResult<SessionStatus> {
        self.inner.store()?.status()
    }

    async fn client<'a>(
        &self,
        slot: &'a mut Option<AccountClient>,
    ) -> SessionResult<&'a AccountClient> {
        match slot {
            Some(client) => Ok(client),
            None => Ok(slot.insert(
                AccountClient::new(
                    &self.inner.profile.config,
                    self.inner.profile.custom_ca_der.as_deref(),
                )
                .await?,
            )),
        }
    }

    /// Returns a sensitive browser URL and a move-only local attempt. No disk state
    /// or tokens leave the controller. The callback path is bound to the exact issuer.
    pub async fn begin(&self, loopback_port: u16) -> SessionResult<(String, SessionAuthorization)> {
        let mut operation = self.operation.lock().await;
        let status = self.status()?;
        if status.state == SessionState::PendingVerification {
            return Err(SessionError::PendingVerification);
        }
        let client = self.client(&mut operation).await?;
        let redirect = client.loopback_redirect_uri(loopback_port)?;
        let (url, pending) = client.begin(redirect.as_str())?;
        Ok((
            url.to_string(),
            SessionAuthorization {
                pending,
                generation: status.generation,
                profile: self.profile(),
                owner: status.subject_hash,
            },
        ))
    }

    pub async fn finish(
        &self,
        attempt: SessionAuthorization,
        callback: &str,
    ) -> SessionResult<AccountAccess> {
        let mut operation = self.operation.lock().await;
        if attempt.profile != self.inner.profile {
            return Err(SessionError::ProfileMismatch);
        }
        let status = self.status()?;
        if status.generation != attempt.generation || status.subject_hash != attempt.owner {
            return Err(SessionError::StaleGeneration);
        }
        if status.state == SessionState::PendingVerification {
            return Err(SessionError::PendingVerification);
        }
        let client = self.client(&mut operation).await?;
        // Also fence a cancelled code exchange: a prior session is not silently reused.
        let op = self.inner.store()?.start_login()?;
        let pending = match client.finish(attempt.pending, callback).await {
            Ok(p) => p,
            Err(e) => {
                self.inner.store()?.require_auth()?;
                return Err(e.into());
            }
        };
        self.inner
            .store()?
            .stage(&pending, &op, "login", None, attempt.owner)?;
        self.verify(client).await
    }

    /// Recover only the staged response, without redeeming an old refresh token.
    /// With no pending response this uses the ordinary current/expiry check.
    pub async fn resume(&self) -> SessionResult<AccountAccess> {
        self.access().await
    }

    /// Missing expiry is not infinite: it requires refresh before reuse.
    pub async fn access(&self) -> SessionResult<AccountAccess> {
        self.access_inner(None).await
    }

    /// All concurrent 401s must pass their original stamp. Waiting callers reload
    /// persisted generation/expiry after acquiring the lock, so rotation is single-flight.
    pub async fn refresh_rejected(
        &self,
        rejected: AccessGeneration,
    ) -> SessionResult<AccountAccess> {
        self.access_inner(Some(rejected)).await
    }

    async fn access_inner(
        &self,
        rejected: Option<AccessGeneration>,
    ) -> SessionResult<AccountAccess> {
        let mut operation = self.operation.lock().await;
        let (state, current) = {
            let store = self.inner.store()?;
            // 独占着操作锁还看到“进行中”，只能是上一次被中途取消了。
            store.keep_grant()?;
            (store.status()?.state, store.current()?)
        };
        if let Some(stamp) = rejected {
            let current = current.as_ref().ok_or(SessionError::AuthRequired)?;
            if stamp.authority != self.inner.profile.config.authority_binding_digest()
                || stamp.revision != self.inner.profile.revision
            {
                return Err(SessionError::ProfileMismatch);
            }
            if stamp.subject != current.subject {
                return Err(SessionError::OwnerMismatch);
            }
            if stamp.generation > current.generation {
                return Err(SessionError::StaleGeneration);
            }
        }
        if state == SessionState::PendingVerification {
            let client = self.client(&mut operation).await?;
            return self.verify(client).await;
        }
        if state != SessionState::Ready {
            self.inner.store()?.require_auth()?;
            return Err(SessionError::AuthRequired);
        }
        let current = current.ok_or(SessionError::AuthRequired)?;
        let fresh = current.expires_at.is_some_and(|e| e > SystemTime::now());
        // A rejected request speaks only about the generation it actually used.
        // An old rejection may share a newer result with unknown expiry, but
        // never a result known to have expired. Ordinary access requires freshness.
        if (rejected.is_some_and(|stamp| stamp.generation < current.generation)
            && (fresh || current.expires_at.is_none()))
            || (rejected.is_none() && fresh)
        {
            return Ok(current.access());
        }
        let credential = match current.refresh_credential(&self.inner.profile.config) {
            Ok(c) => c,
            Err(e) => {
                self.inner.store()?.require_auth()?;
                return Err(e);
            }
        };
        let client = self.client(&mut operation).await?;
        // Committed before the request, including when this future gets cancelled.
        let op = self.inner.store()?.start_refresh()?;
        let pending = match client.refresh(&credential).await {
            Ok(p) => p,
            Err(e) => {
                let store = self.inner.store()?;
                match e {
                    AccountError::Transport | AccountError::TokenRejected => store.keep_grant()?,
                    _ => store.require_auth()?,
                }
                return Err(e.into());
            }
        };
        self.inner.store()?.stage(
            &pending,
            &op,
            "refresh",
            Some(current.subject),
            Some(current.subject),
        )?;
        self.verify(client).await
    }

    async fn verify(&self, client: &AccountClient) -> SessionResult<AccountAccess> {
        let staged = self.inner.store()?.pending()?;
        let pending = staged.decode(&self.inner.profile.config)?;
        let verified = match client.verify_pending(&pending).await {
            Ok(verified) => verified,
            Err(error) => {
                if matches!(
                    error,
                    AccountError::AuthRequired
                        | AccountError::ScopeMissing
                        | AccountError::SubjectMismatch
                ) {
                    // Keep ciphertext for atomic replacement, but never reuse the
                    // previous grant or publish the rejected pending response.
                    self.inner.store()?.require_auth()?;
                }
                return Err(error.into());
            }
        };
        if staged
            .owner
            .is_some_and(|owner| owner != verified.metadata().subject_hash)
        {
            self.inner.store()?.require_auth()?;
            return Err(SessionError::OwnerMismatch);
        }
        let current = Current::from_verified(&self.inner.profile, staged.generation, &verified);
        self.inner.store()?.promote(&staged, &current)?;
        Ok(current.access())
    }

    /// Caller must have locally generated or independently confirmed this root and
    /// checkpoint. GET default locator responses are never evidence for this call.
    pub fn confirm_pin(
        &self,
        agent: AgentId,
        root: [u8; 32],
        checkpoint: Checkpoint,
    ) -> SessionResult<()> {
        self.inner.store()?.confirm_pin(agent, root, checkpoint)
    }
    /// Captures authority + verified owner; request `sub` can never choose an owner.
    pub fn pin_store(&self) -> SessionResult<AccountPinStore> {
        let owner = self.inner.store()?.pin_owner()?;
        Ok(AccountPinStore {
            inner: self.inner.clone(),
            owner,
            authority: self.inner.profile.config.authority_binding_digest(),
        })
    }
}
