use super::{
    checkpoint::{Checkpoint, Object},
    types::*,
};
use gleanit_crypto::DeviceIdentity;
use rusqlite::{Connection, OpenFlags, OptionalExtension, params};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{
    fs::{self, File, OpenOptions},
    path::Path,
};

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    binding: Binding,
    local_source: String,
    device_id: String,
    public_key: [u8; 32],
}

#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct State {
    pub revision: u64,
    pub run: Option<Run>,
    pub floor: Option<CheckpointRef>,
}
impl State {
    pub fn advance(&mut self) -> InboxResult<u64> {
        if self.revision >= SAFE_INTEGER {
            return Err(InboxError::Limit);
        }
        self.revision += 1;
        Ok(self.revision)
    }
}

pub(super) fn private_file(path: &Path) -> InboxResult<File> {
    if fs::symlink_metadata(path).is_ok_and(|m| !m.is_file() || m.file_type().is_symlink()) {
        return Err(InboxError::Storage);
    }
    let mut options = OpenOptions::new();
    options.read(true).write(true).create(true).truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let file = options.open(path).map_err(|_| InboxError::Storage)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        file.set_permissions(fs::Permissions::from_mode(0o600))
            .map_err(|_| InboxError::Storage)?;
    }
    Ok(file)
}

pub(super) fn open(
    path: &Path,
    binding: &Binding,
    local_source: &str,
    device: &DeviceIdentity,
) -> InboxResult<(Connection, File)> {
    binding.validate()?;
    if !valid_id(local_source) {
        return Err(InboxError::Invalid);
    }
    // Parent is explicitly provided and already owned/protected by the Agent runtime.
    let mut lock_path = path.as_os_str().to_os_string();
    lock_path.push(".lock");
    let lock = private_file(Path::new(&lock_path))?;
    lock.try_lock().map_err(|_| InboxError::Busy)?;
    let file = private_file(path)?;
    file.sync_all().map_err(|_| InboxError::Storage)?;
    // Reject pre-existing symlink sidecars before SQLite can follow them.
    for suffix in ["-wal", "-shm", "-journal"] {
        let mut sidecar = path.as_os_str().to_os_string();
        sidecar.push(suffix);
        if fs::symlink_metadata(&sidecar).is_ok() {
            private_file(Path::new(&sidecar))?;
        }
    }
    let mut db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    db.busy_timeout(std::time::Duration::from_secs(2))?;
    db.execute_batch("PRAGMA journal_mode=WAL; PRAGMA synchronous=FULL; PRAGMA secure_delete=ON;
        CREATE TABLE IF NOT EXISTS inbox_config(id INTEGER PRIMARY KEY CHECK(id=1), data BLOB NOT NULL);
        CREATE TABLE IF NOT EXISTS inbox_state(id INTEGER PRIMARY KEY CHECK(id=1), data BLOB NOT NULL);
        CREATE TABLE IF NOT EXISTS inbox_checkpoints(commitment TEXT PRIMARY KEY, data BLOB NOT NULL, trusted INTEGER NOT NULL);
        CREATE TABLE IF NOT EXISTS inbox_values(hash TEXT PRIMARY KEY, data TEXT NOT NULL);
        CREATE TABLE IF NOT EXISTS inbox_object_refs(scope TEXT NOT NULL, name TEXT NOT NULL, hash TEXT NOT NULL REFERENCES inbox_values(hash), PRIMARY KEY(scope,name));
        CREATE VIEW IF NOT EXISTS inbox_objects AS SELECT r.scope,r.name,v.data FROM inbox_object_refs r JOIN inbox_values v ON v.hash=r.hash;
        CREATE TRIGGER IF NOT EXISTS inbox_objects_delete INSTEAD OF DELETE ON inbox_objects BEGIN DELETE FROM inbox_object_refs WHERE scope=old.scope AND name=old.name; END;
        CREATE TABLE IF NOT EXISTS inbox_install(id INTEGER PRIMARY KEY CHECK(id=1), data BLOB NOT NULL, expected BLOB NOT NULL, after_key TEXT);
        CREATE TABLE IF NOT EXISTS inbox_publications(id TEXT PRIMARY KEY, data BLOB NOT NULL, sent INTEGER NOT NULL DEFAULT 0);
        CREATE TABLE IF NOT EXISTS inbox_retired_acks(id TEXT PRIMARY KEY REFERENCES inbox_publications(id), closed BLOB NOT NULL);
        CREATE TABLE IF NOT EXISTS inbox_seals(id TEXT PRIMARY KEY, data BLOB NOT NULL, receipt BLOB);")?;
    let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let config = Config {
        binding: binding.clone(),
        local_source: local_source.into(),
        device_id: device.device_id().to_string(),
        public_key: *device.ed25519_public_key(),
    };
    let bytes = encode(&config)?;
    let existing: Option<Vec<u8>> = tx
        .query_row("SELECT data FROM inbox_config WHERE id=1", [], |r| r.get(0))
        .optional()?;
    match existing {
        Some(old) if old != bytes => return Err(InboxError::BindingMismatch),
        Some(_) => (),
        None => {
            tx.execute("INSERT INTO inbox_config VALUES(1,?1)", [bytes])?;
            tx.execute(
                "INSERT INTO inbox_state VALUES(1,?1)",
                [encode(&State::default())?],
            )?;
            put(&tx, LIVE, "cursor", &Option::<Cursor>::None)?;
        }
    }
    tx.commit()?;
    Ok((db, lock))
}

pub(super) fn load(db: &Connection) -> InboxResult<State> {
    let len: i64 = db.query_row("SELECT length(data) FROM inbox_state WHERE id=1", [], |r| {
        r.get(0)
    })?;
    if len > 16384 {
        return Err(InboxError::Limit);
    }
    let bytes: Vec<u8> =
        db.query_row("SELECT data FROM inbox_state WHERE id=1", [], |r| r.get(0))?;
    decode(&bytes)
}
pub(super) fn save(db: &Connection, state: &State) -> InboxResult<()> {
    let bytes = encode(state)?;
    if bytes.len() > 16384 {
        return Err(InboxError::Limit);
    }
    db.execute("UPDATE inbox_state SET data=?1 WHERE id=1", [bytes])?;
    Ok(())
}
pub(super) fn checkpoint(db: &Connection, reference: &CheckpointRef) -> InboxResult<Checkpoint> {
    reference.validate()?;
    let len: Option<i64> = db
        .query_row(
            "SELECT length(data) FROM inbox_checkpoints WHERE commitment=?1 AND trusted=1",
            [&reference.commitment],
            |r| r.get(0),
        )
        .optional()?;
    if len.ok_or(InboxError::NeedsCheckpoint)? > 16384 {
        return Err(InboxError::Limit);
    }
    let bytes: Vec<u8> = db.query_row(
        "SELECT data FROM inbox_checkpoints WHERE commitment=?1 AND trusted=1",
        [&reference.commitment],
        |r| r.get(0),
    )?;
    let checkpoint: Checkpoint = decode(&bytes)?;
    if checkpoint.reference()? != *reference {
        return Err(InboxError::Integrity);
    }
    Ok(checkpoint)
}
pub(super) fn save_checkpoint(
    db: &Connection,
    checkpoint: &Checkpoint,
    trusted: bool,
) -> InboxResult<()> {
    let reference = checkpoint.reference()?;
    let mut header = checkpoint.clone();
    header.objects.clear();
    let bytes = encode(&header)?;
    let existing: Option<Vec<u8>> = db
        .query_row(
            "SELECT data FROM inbox_checkpoints WHERE commitment=?1",
            [&reference.commitment],
            |r| r.get(0),
        )
        .optional()?;
    if let Some(old) = existing {
        if old != bytes {
            return Err(InboxError::Conflict);
        }
        if trusted {
            db.execute(
                "UPDATE inbox_checkpoints SET trusted=1 WHERE commitment=?1",
                [&reference.commitment],
            )?;
        }
        return Ok(());
    }
    db.execute(
        "INSERT INTO inbox_checkpoints VALUES(?1,?2,?3)",
        params![reference.commitment, bytes, trusted],
    )?;
    Ok(())
}
pub(super) fn prepared(db: &Connection, id: &AckId) -> InboxResult<PreparedAck> {
    let bytes: Vec<u8> = db
        .query_row(
            "SELECT data FROM inbox_publications WHERE id=?1",
            [id.key()],
            |r| r.get(0),
        )
        .optional()?
        .ok_or(InboxError::Missing)?;
    if bytes.len() > 16384 {
        return Err(InboxError::Limit);
    }
    decode(&bytes)
}

pub(super) const LIVE: &str = "";
pub(super) const STAGING: &str = "!install";

pub(super) fn put<T: Serialize>(
    db: &Connection,
    scope: &str,
    name: &str,
    value: &T,
) -> InboxResult<()> {
    let data = serde_json::to_string(value).map_err(|_| InboxError::Invalid)?;
    put_object(
        db,
        scope,
        &Object {
            name: name.into(),
            data,
        },
    )
}
pub(super) fn put_object(db: &Connection, scope: &str, object: &Object) -> InboxResult<()> {
    if object.data.len() > MAX_OBJECT_BYTES || object.name.len() > 1024 {
        return Err(InboxError::Limit);
    }
    object.kind()?;
    let hash = digest(object.data.as_bytes());
    db.execute(
        "INSERT OR IGNORE INTO inbox_values VALUES(?1,?2)",
        params![hash, object.data],
    )?;
    db.execute("INSERT INTO inbox_object_refs VALUES(?1,?2,?3) ON CONFLICT(scope,name) DO UPDATE SET hash=excluded.hash",params![scope,object.name,hash])?;
    Ok(())
}
pub(super) fn object(db: &Connection, scope: &str, name: &str) -> InboxResult<Option<Object>> {
    let data: Option<String> = db
        .query_row(
            "SELECT data FROM inbox_objects WHERE scope=?1 AND name=?2",
            params![scope, name],
            |r| r.get(0),
        )
        .optional()?;
    data.map(|data| {
        if data.len() > MAX_OBJECT_BYTES {
            return Err(InboxError::Limit);
        }
        Ok(Object {
            name: name.into(),
            data,
        })
    })
    .transpose()
}
pub(super) fn get<T: DeserializeOwned>(
    db: &Connection,
    scope: &str,
    name: &str,
) -> InboxResult<Option<T>> {
    object(db, scope, name)?
        .map(|object| decode(object.data.as_bytes()))
        .transpose()
}
pub(super) fn visit(
    db: &Connection,
    scope: &str,
    mut visitor: impl FnMut(Object) -> InboxResult<()>,
) -> InboxResult<()> {
    let mut query =
        db.prepare("SELECT name,data FROM inbox_objects WHERE scope=?1 ORDER BY name")?;
    let mut rows = query.query([scope])?;
    while let Some(row) = rows.next()? {
        let object = Object {
            name: row.get(0)?,
            data: row.get(1)?,
        };
        if object.data.len() > MAX_OBJECT_BYTES {
            return Err(InboxError::Limit);
        }
        visitor(object)?;
    }
    Ok(())
}
pub(super) fn copy_objects(db: &Connection, source: &str, target: &str) -> InboxResult<()> {
    db.execute("DELETE FROM inbox_objects WHERE scope=?1", [target])?;
    db.execute(
        "INSERT INTO inbox_object_refs SELECT ?1,name,hash FROM inbox_object_refs WHERE scope=?2",
        params![target, source],
    )?;
    Ok(())
}
pub(super) fn page(
    db: &Connection,
    scope: &str,
    after: Option<&str>,
    limit: usize,
) -> InboxResult<CheckpointPage> {
    if limit == 0 || limit > MAX_BATCH_EVENTS {
        return Err(InboxError::Limit);
    }
    let mut query = db.prepare(
        "SELECT name,data FROM inbox_objects WHERE scope=?1 AND name>?2 ORDER BY name LIMIT ?3",
    )?;
    let mut rows = query.query(params![scope, after.unwrap_or(""), (limit + 1) as i64])?;
    let mut objects = Vec::new();
    let mut bytes = 2usize;
    let mut done = true;
    while let Some(row) = rows.next()? {
        let object = Object {
            name: row.get(0)?,
            data: row.get(1)?,
        };
        let length = encode(&object)?.len();
        if object.data.len() > MAX_OBJECT_BYTES {
            return Err(InboxError::Limit);
        }
        if objects.len() == limit || bytes + length + 1 > MAX_PAGE_BYTES {
            done = false;
            break;
        }
        bytes += length + 1;
        objects.push(object);
    }
    Ok(CheckpointPage {
        last_key: objects.last().map(|o| o.name.clone()),
        bytes: encode(&objects)?,
        done,
    })
}

pub(super) fn pending_limit(db: &Connection) -> InboxResult<()> {
    let count:i64=db.query_row("SELECT count(*) FROM inbox_seals s LEFT JOIN inbox_publications p ON p.id=s.id LEFT JOIN inbox_retired_acks r ON r.id=s.id WHERE r.id IS NULL AND (s.receipt IS NULL OR p.sent=0)",[],|r|r.get(0))?;
    if count >= MAX_CHECKPOINTS as i64 {
        return Err(InboxError::Limit);
    }
    Ok(())
}

pub(super) fn ack_state(db: &Connection, id: &AckId) -> InboxResult<AckState> {
    let (sent,closed):(bool,Option<Vec<u8>>)=db.query_row(
        "SELECT p.sent,r.closed FROM inbox_publications p LEFT JOIN inbox_retired_acks r ON r.id=p.id WHERE p.id=?1",
        [id.key()],|r|Ok((r.get(0)?,r.get(1)?))).optional()?.ok_or(InboxError::Missing)?;
    if let Some(closed) = closed {
        return Ok(AckState::Retired {
            closed: decode(&closed)?,
        });
    }
    Ok(if sent {
        AckState::Sent
    } else {
        AckState::Pending
    })
}

pub(super) fn publication(db: &Connection, id: &AckId) -> InboxResult<Publication> {
    let bytes: Vec<u8> = db
        .query_row(
            "SELECT data FROM inbox_seals WHERE id=?1",
            [id.key()],
            |r| r.get(0),
        )
        .optional()?
        .ok_or(InboxError::Missing)?;
    if bytes.len() > 4096 {
        return Err(InboxError::Limit);
    }
    decode(&bytes)
}
