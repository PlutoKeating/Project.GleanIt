//! Schema v1: one immutable device/profile binding, one lifecycle row, scoped pins.
//! Only public metadata and device-sealed ciphertext enter SQLite/WAL. There is no
//! spine/private_blob attachment or export API. The OS file lock prevents two
//! independently opened controllers from rotating the same grant concurrently.
use super::{
    AccessGeneration, AccountAccess, SessionError, SessionProfile, SessionResult, SessionState,
    SessionStatus,
};
use gleanit_crypto::{
    DeviceIdentity, DevicePublicRecord, DeviceSealedSecret, hex_encode, open_for_device,
    seal_for_device,
};
use gleanit_fabric::{
    ControlPlaneConfig,
    account::{AccountMetadata, AccountRefreshToken, AccountTokens, PendingAccountTokens},
};
use gleanit_types::AgentId;
use rusqlite::{Connection, OpenFlags, OptionalExtension, params};
use serde::{Deserialize, Deserializer, Serialize, Serializer, de::DeserializeOwned};
use std::{
    fs::{self, File, OpenOptions},
    path::Path,
    time::SystemTime,
};
use zeroize::Zeroizing;

pub(super) struct Store {
    pub(super) db: Connection,
    pub(super) profile: Binding,
    device: DeviceIdentity,
    seal_agent: AgentId,
    _lock: File,
}

/// The sealed binding also covers the STUN configuration and revision, so
/// identical issuer, client and origin do not make profiles interchangeable.
#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct Binding {
    version: u8,
    pub(super) authority: [u8; 32],
    pub(super) revision: u64,
    origin: String,
    issuer: String,
    client: String,
    stun_servers: Vec<String>,
    custom_ca_der: Option<Vec<u8>>,
}
impl From<&SessionProfile> for Binding {
    fn from(p: &SessionProfile) -> Self {
        Self {
            version: 2,
            authority: p.config.authority_binding_digest(),
            revision: p.revision,
            origin: p.config.control_origin().into(),
            issuer: p.config.issuer().into(),
            client: p.config.client_id().into(),
            stun_servers: p.config.stun_servers().to_vec(),
            custom_ca_der: p.custom_ca_der.clone(),
        }
    }
}
impl Binding {
    fn session_profile(&self) -> SessionResult<SessionProfile> {
        if self.revision == 0 || self.revision > i64::MAX as u64 {
            return Err(SessionError::ProfileMismatch);
        }
        let config = ControlPlaneConfig::custom(
            &self.origin,
            &self.issuer,
            &self.client,
            &self.stun_servers,
        )
        .map_err(|_| SessionError::ProfileMismatch)?;
        let profile = SessionProfile {
            config,
            revision: self.revision,
            custom_ca_der: self.custom_ca_der.clone(),
        };
        // Recompute A and all canonical public fields; never trust a stored digest
        // or parser repair. CA bytes are authenticated by the sealed config record.
        if Self::from(&profile) != *self {
            return Err(SessionError::ProfileMismatch);
        }
        Ok(profile)
    }
}

// Explicit private serde adapters: dropped parsed/encoded secret buffers are cleared.
// As with the OAuth transport, serde/library temporary allocations are not guaranteed.
pub(super) struct Secret(Zeroizing<String>);
impl Serialize for Secret {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&self.0)
    }
}
impl<'de> Deserialize<'de> for Secret {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        Ok(Self(Zeroizing::new(String::deserialize(d)?)))
    }
}
struct SecretBytes(Zeroizing<Vec<u8>>);
impl Serialize for SecretBytes {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        self.0.serialize(s)
    }
}
impl<'de> Deserialize<'de> for SecretBytes {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        Ok(Self(Zeroizing::new(Vec::deserialize(d)?)))
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Current {
    profile: Binding,
    pub(super) generation: u64,
    pub(super) subject: [u8; 32],
    access: Secret,
    refresh: Option<Secret>,
    pub(super) expires_at: Option<SystemTime>,
    scopes: Vec<String>,
}
impl Current {
    pub(super) fn from_verified(
        profile: &SessionProfile,
        generation: u64,
        verified: &AccountTokens,
    ) -> Self {
        Self {
            profile: profile.into(),
            generation,
            subject: verified.metadata().subject_hash,
            access: Secret(Zeroizing::new(verified.access_token().into())),
            refresh: verified
                .refresh_token()
                .map(|v| Secret(Zeroizing::new(v.into()))),
            expires_at: verified.metadata().expires_at,
            scopes: verified.metadata().granted_scopes.clone(),
        }
    }
    pub(super) fn access(&self) -> AccountAccess {
        AccountAccess {
            access: self.access.0.clone(),
            generation: AccessGeneration {
                authority: self.profile.authority,
                subject: self.subject,
                revision: self.profile.revision,
                generation: self.generation,
            },
            metadata: AccountMetadata {
                authority: self.profile.authority,
                subject_hash: self.subject,
                issuer: self.profile.issuer.clone(),
                client_id: self.profile.client.clone(),
                granted_scopes: self.scopes.clone(),
                expires_at: self.expires_at,
            },
        }
    }
    pub(super) fn refresh_credential(
        &self,
        config: &ControlPlaneConfig,
    ) -> SessionResult<AccountRefreshToken> {
        Ok(AccountRefreshToken::from_stored(
            config,
            self.profile.authority,
            self.subject,
            self.refresh
                .as_ref()
                .ok_or(SessionError::AuthRequired)?
                .0
                .clone(),
            self.scopes.clone(),
        )?)
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Staged {
    profile: Binding,
    pub(super) generation: u64,
    operation: String,
    kind: String,
    expected_subject: Option<[u8; 32]>,
    // Existing verified owner for both relogin and rotation. Login pending itself
    // has no expected subject; userinfo still cannot silently replace this owner.
    pub(super) owner: Option<[u8; 32]>,
    encoded: SecretBytes,
}
impl Staged {
    pub(super) fn decode(
        &self,
        config: &ControlPlaneConfig,
    ) -> SessionResult<PendingAccountTokens> {
        Ok(PendingAccountTokens::decode_from_storage(
            config,
            self.expected_subject,
            self.encoded.0.clone(),
        )?)
    }
}

struct Row {
    state: i64,
    generation: u64,
    owner: Option<[u8; 32]>,
    current: Option<String>,
    pending: Option<String>,
    operation: Option<String>,
}
type RawRow = (
    i64,
    i64,
    Option<Vec<u8>>,
    Option<String>,
    Option<String>,
    Option<String>,
);

fn private_file(path: &Path) -> SessionResult<File> {
    if fs::symlink_metadata(path).is_ok_and(|m| !m.is_file() || m.file_type().is_symlink()) {
        return Err(SessionError::Storage);
    }
    let mut options = OpenOptions::new();
    options.read(true).write(true).create(true).truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let file = options.open(path).map_err(|_| SessionError::Storage)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        file.set_permissions(fs::Permissions::from_mode(0o600))
            .map_err(|_| SessionError::Storage)?;
    }
    Ok(file)
}

/// 4.4.0 之前官方服务的地址。那个服务已经不在了，登录凭证和设备名册都要在新地址上重新办。
const RETIRED_ORIGIN: &str = "https://gleanit.plutokeating.beer";

/// 登录还指着已经不在的官方地址时，把它收掉，这样下一次 `glit login` 去的是新地址。
fn drop_retired_login(path: &Path) -> SessionResult<()> {
    if !fs::symlink_metadata(path).is_ok_and(|m| m.is_file()) {
        return Ok(());
    }
    let origin: Option<String> = {
        let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
        db.query_row(
            "SELECT json_extract(profile,'$.origin') FROM config WHERE id=1",
            [],
            |r| r.get(0),
        )
        .unwrap_or_default()
    };
    if origin.as_deref() != Some(RETIRED_ORIGIN) {
        return Ok(());
    }
    for suffix in ["-wal", "-shm", ""] {
        let mut name = path.as_os_str().to_owned();
        name.push(suffix);
        match fs::remove_file(&name) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                return Err(SessionError::Storage);
            }
            _ => (),
        }
    }
    Ok(())
}

impl Store {
    pub(super) fn open(
        home: &Path,
        agent: AgentId,
        device: DeviceIdentity,
        profile: &SessionProfile,
    ) -> SessionResult<Self> {
        Self::load(home, agent, device, Some(profile))?.ok_or(SessionError::Storage)
    }
    pub(super) fn reopen(
        home: &Path,
        agent: AgentId,
        device: DeviceIdentity,
    ) -> SessionResult<Option<Self>> {
        Self::load(home, agent, device, None)
    }
    pub(super) fn session_profile(&self) -> SessionResult<SessionProfile> {
        self.profile.session_profile()
    }
    fn load(
        home: &Path,
        agent: AgentId,
        device: DeviceIdentity,
        requested: Option<&SessionProfile>,
    ) -> SessionResult<Option<Self>> {
        if let Some(profile) = requested {
            Binding::from(profile).session_profile()?;
        }
        let dir = home.join("fabric");
        match fs::symlink_metadata(&dir) {
            Ok(m) if !m.is_dir() || m.file_type().is_symlink() => {
                return Err(SessionError::Storage);
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound && requested.is_none() => {
                return Ok(None);
            }
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                return Err(SessionError::Storage);
            }
            _ => (),
        }
        fs::create_dir_all(&dir).map_err(|_| SessionError::Storage)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&dir, fs::Permissions::from_mode(0o700))
                .map_err(|_| SessionError::Storage)?;
        }
        let lock = private_file(&dir.join("account.lock"))?;
        lock.try_lock().map_err(|_| SessionError::Busy)?;
        // WebRTC uses a different sealed profile. Keep v1 sessions and their
        // pins intact for rollback, but require a new login under the same lock.
        let path = dir.join("account-v2.sqlite");
        drop_retired_login(&path)?;
        let exists = match fs::symlink_metadata(&path) {
            Ok(m) if m.is_file() && !m.file_type().is_symlink() => true,
            Ok(_) => return Err(SessionError::Storage),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
            Err(_) => return Err(SessionError::Storage),
        };
        if !exists && requested.is_none() {
            return Ok(None);
        }
        let file = private_file(&path)?;
        file.sync_all().map_err(|_| SessionError::Storage)?;
        let mut db = Connection::open_with_flags(&path, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
        db.busy_timeout(std::time::Duration::from_secs(2))?;
        db.execute_batch("PRAGMA journal_mode=WAL; PRAGMA synchronous=FULL; PRAGMA secure_delete=ON;
            CREATE TABLE IF NOT EXISTS config (id INTEGER PRIMARY KEY CHECK(id=1), profile TEXT NOT NULL, seal_agent_id TEXT NOT NULL, device TEXT NOT NULL, sealed_profile TEXT NOT NULL);
            CREATE TABLE IF NOT EXISTS session (id INTEGER PRIMARY KEY CHECK(id=1), state INTEGER NOT NULL CHECK(state BETWEEN 0 AND 3), generation INTEGER NOT NULL, owner BLOB, current TEXT, pending TEXT, operation TEXT);
            CREATE TABLE IF NOT EXISTS pins (authority BLOB NOT NULL, owner BLOB NOT NULL, agent TEXT NOT NULL, sealed TEXT NOT NULL, PRIMARY KEY(authority,owner,agent));")?;
        let public: DevicePublicRecord = device.public_record();
        let tx = db.transaction()?;
        let persisted: Option<(String, String, String, String)> = tx
            .query_row(
                "SELECT profile,seal_agent_id,device,sealed_profile FROM config WHERE id=1",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()?;
        let (seal_agent, binding, sealed_profile) = if let Some((p, a, d, sealed)) = persisted {
            let binding = decode::<Binding>(p.as_bytes())?;
            binding.session_profile()?;
            if requested.is_some_and(|profile| Binding::from(profile) != binding) {
                return Err(SessionError::ProfileMismatch);
            }
            if decode::<DevicePublicRecord>(d.as_bytes())? != public {
                return Err(SessionError::DeviceMismatch);
            }
            (
                a.parse().map_err(|_| SessionError::Integrity)?,
                binding,
                sealed,
            )
        } else {
            // Only an explicit first selection may initialize an empty database.
            let Some(profile) = requested else {
                return Ok(None);
            };
            let binding = Binding::from(profile);
            let sealed = seal_for_device(
                agent,
                &public,
                &format!(
                    "account.profile/v1/{}",
                    hex_encode(device.ed25519_public_key())
                ),
                encode_public(&binding)?.as_bytes(),
            )
            .map_err(|_| SessionError::Integrity)?;
            let sealed = encode_public(&sealed)?;
            tx.execute(
                "INSERT INTO config VALUES(1,?1,?2,?3,?4)",
                params![
                    encode_public(&binding)?,
                    agent.to_string(),
                    encode_public(&public)?,
                    sealed,
                ],
            )?;
            tx.execute("INSERT INTO session VALUES(1,0,0,NULL,NULL,NULL,NULL)", [])?;
            (agent, binding, sealed)
        };
        tx.commit()?;
        #[cfg(unix)]
        File::open(&dir)
            .and_then(|f| f.sync_all())
            .map_err(|_| SessionError::Storage)?;
        let store = Self {
            db,
            profile: binding,
            device,
            seal_agent,
            _lock: lock,
        };
        let authenticated: Binding = store.unseal("account.profile/v1", &sealed_profile)?;
        if authenticated != store.profile {
            return Err(SessionError::Integrity);
        }
        store.current()?;
        if store.row()?.state == 3 {
            store.pending()?;
        }
        // Authenticate the selected profile even with no account tokens, then
        // settle an operation the previous process left unfinished.
        store.keep_grant()?;
        store
            .db
            .execute("UPDATE session SET state=0 WHERE state=2", [])?;
        Ok(Some(store))
    }

    fn row(&self) -> SessionResult<Row> {
        let (state, generation, owner, current, pending, operation): RawRow = self.db.query_row(
            "SELECT state,generation,owner,current,pending,operation FROM session WHERE id=1",
            [],
            |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                ))
            },
        )?;
        let generation = generation.try_into().map_err(|_| SessionError::Integrity)?;
        let owner = owner
            .map(|o| o.try_into().map_err(|_| SessionError::Integrity))
            .transpose()?;
        Ok(Row {
            state,
            generation,
            owner,
            current,
            pending,
            operation,
        })
    }

    fn name(&self, generation: u64, purpose: &str) -> String {
        format!(
            "account.session/{}/{}/{generation}/{purpose}",
            hex_encode(&self.profile.authority),
            self.profile.revision
        )
    }
    pub(super) fn seal<T: Serialize>(&self, name: &str, value: &T) -> SessionResult<String> {
        let mut bytes = Zeroizing::new(Vec::new());
        serde_json::to_writer(&mut *bytes, value).map_err(|_| SessionError::Integrity)?;
        let sealed = seal_for_device(
            self.seal_agent,
            &self.device.public_record(),
            &self.device_bound_name(name),
            &bytes,
        )
        .map_err(|_| SessionError::Integrity)?;
        encode_public(&sealed)
    }
    pub(super) fn unseal<T: DeserializeOwned>(
        &self,
        name: &str,
        encoded: &str,
    ) -> SessionResult<T> {
        let sealed: DeviceSealedSecret = decode(encoded.as_bytes())?;
        let bytes = Zeroizing::new(
            open_for_device(
                self.seal_agent,
                &self.device,
                &self.device_bound_name(name),
                &sealed,
            )
            .map_err(|_| SessionError::Integrity)?,
        );
        decode(&bytes)
    }
    fn device_bound_name(&self, name: &str) -> String {
        // The seal already binds DeviceId and the X-Wing key. Bind the signing
        // key too: changing only Ed25519 + the public config must not relabel an
        // otherwise decryptable record on the same X-Wing seed.
        format!("{name}/{}", hex_encode(self.device.ed25519_public_key()))
    }

    pub(super) fn current(&self) -> SessionResult<Option<Current>> {
        let row = self.row()?;
        let Some(encoded) = row.current else {
            if row.owner.is_some() || row.generation != 0 {
                return Err(SessionError::Integrity);
            }
            return Ok(None);
        };
        let current: Current = self.unseal(&self.name(row.generation, "current"), &encoded)?;
        if current.profile != self.profile
            || current.generation != row.generation
            || Some(current.subject) != row.owner
        {
            return Err(SessionError::Integrity);
        }
        Ok(Some(current))
    }
    pub(super) fn status(&self) -> SessionResult<SessionStatus> {
        let row = self.row()?;
        let current = self.current()?;
        let state = match row.state {
            0 => SessionState::AuthRequired,
            1 => SessionState::Ready,
            2 => SessionState::RefreshInFlight,
            3 => SessionState::PendingVerification,
            _ => return Err(SessionError::Integrity),
        };
        Ok(SessionStatus {
            state,
            generation: row.generation,
            subject_hash: current.as_ref().map(|c| c.subject),
            expires_at: current.and_then(|c| c.expires_at),
            revision: self.profile.revision,
            seal_agent_id: self.seal_agent,
        })
    }
    pub(super) fn start_login(&mut self) -> SessionResult<String> {
        self.start_operation(uuid::Uuid::new_v4().to_string())
    }
    pub(super) fn start_refresh(&mut self) -> SessionResult<String> {
        self.start_operation(format!("refresh-{}", uuid::Uuid::new_v4()))
    }
    /// 换新令牌没有得到明确答复（断网、超时、进程退出）：手里的授权照旧，之后再试。
    /// 账号服务在轮换后的短时间内接受旧令牌并给出同一组新令牌；真失效时它会明确拒绝。
    pub(super) fn keep_grant(&self) -> SessionResult<()> {
        self.db.execute(
            "UPDATE session SET state=1 WHERE state=2 AND current IS NOT NULL AND operation LIKE 'refresh-%'",
            [],
        )?;
        Ok(())
    }
    fn start_operation(&mut self, op: String) -> SessionResult<String> {
        let tx = self.db.transaction()?;
        tx.execute(
            "UPDATE session SET state=2,operation=?1,pending=NULL WHERE id=1",
            [&op],
        )?;
        tx.commit()?;
        Ok(op)
    }
    pub(super) fn require_auth(&self) -> SessionResult<()> {
        self.db
            .execute("UPDATE session SET state=0 WHERE id=1", [])?;
        Ok(())
    }
    pub(super) fn stage(
        &mut self,
        pending: &PendingAccountTokens,
        operation: &str,
        kind: &str,
        expected_subject: Option<[u8; 32]>,
        owner: Option<[u8; 32]>,
    ) -> SessionResult<()> {
        let row = self.row()?;
        if row.state != 2 || row.operation.as_deref() != Some(operation) || row.owner != owner {
            return Err(SessionError::Integrity);
        }
        let generation = row
            .generation
            .checked_add(1)
            .filter(|n| *n <= i64::MAX as u64)
            .ok_or(SessionError::Integrity)?;
        let staged = Staged {
            profile: self.profile.clone(),
            generation,
            operation: operation.into(),
            kind: kind.into(),
            expected_subject,
            owner,
            encoded: SecretBytes(pending.encode_for_storage()?),
        };
        let encoded = self.seal(&self.name(generation, "pending"), &staged)?;
        let tx = self.db.transaction()?;
        tx.execute(
            "UPDATE session SET state=3,pending=?1 WHERE id=1",
            [encoded],
        )?;
        tx.commit()?;
        Ok(())
    }
    pub(super) fn pending(&self) -> SessionResult<Staged> {
        let row = self.row()?;
        if row.state != 3 {
            return Err(SessionError::AuthRequired);
        }
        let generation = row
            .generation
            .checked_add(1)
            .ok_or(SessionError::Integrity)?;
        let staged: Staged = self.unseal(
            &self.name(generation, "pending"),
            row.pending.as_deref().ok_or(SessionError::Integrity)?,
        )?;
        if staged.profile != self.profile
            || staged.generation != generation
            || row.operation.as_deref() != Some(staged.operation.as_str())
            || staged.owner != row.owner
            || !matches!(staged.kind.as_str(), "login" | "refresh")
            || (staged.kind == "refresh"
                && (staged.owner.is_none() || staged.expected_subject != staged.owner))
            || (staged.kind == "login" && staged.expected_subject.is_some())
        {
            return Err(SessionError::Integrity);
        }
        Ok(staged)
    }
    pub(super) fn promote(&mut self, staged: &Staged, current: &Current) -> SessionResult<()> {
        let encoded = self.seal(&self.name(current.generation, "current"), current)?;
        let generation = i64::try_from(current.generation).map_err(|_| SessionError::Integrity)?;
        let tx = self.db.transaction()?;
        let changed = tx.execute("UPDATE session SET state=1,generation=?1,owner=?2,current=?3,pending=NULL,operation=NULL WHERE id=1 AND state=3 AND operation=?4 AND generation=?5",
            params![generation,current.subject.as_slice(),encoded,staged.operation,generation-1])?;
        if changed != 1 {
            return Err(SessionError::StaleGeneration);
        }
        tx.commit()?;
        Ok(())
    }
}

pub(super) fn decode<T: DeserializeOwned>(bytes: &[u8]) -> SessionResult<T> {
    if bytes.len() > 2 * 1024 * 1024 {
        return Err(SessionError::Integrity);
    }
    serde_json::from_slice(bytes).map_err(|_| SessionError::Integrity)
}
fn encode_public<T: Serialize>(value: &T) -> SessionResult<String> {
    serde_json::to_string(value).map_err(|_| SessionError::Integrity)
}
