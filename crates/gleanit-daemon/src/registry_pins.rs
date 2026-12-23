//! 本机确认过的账号与签名根：不从网络响应里建立信任。
use gleanit_crypto::{hex_decode_fixed, hex_encode, roster::Checkpoint};
use gleanit_fabric::registry_witness::RegistryPinStore;
use gleanit_types::{AgentId, GleanItError, Result};
use rusqlite::{Connection, OpenFlags, params};
use std::{
    fs,
    path::{Path, PathBuf},
};

fn denied(s: &str) -> GleanItError {
    GleanItError::PermissionDenied { detail: s.into() }
}
fn db_err(_: rusqlite::Error) -> GleanItError {
    denied("registry trust database unavailable or binding already exists")
}
fn sql_height(height: u64) -> Result<i64> {
    i64::try_from(height).map_err(|_| denied("checkpoint height exceeds SQLite INTEGER range"))
}

pub struct LocalPins(PathBuf);
impl LocalPins {
    pub fn at(home: &Path) -> Self {
        Self(home.join("fabric/registry-trust.sqlite3"))
    }

    /// Read the unique offline-confirmed owner for this local agent and signing root.
    /// No trust on first use and no registry network or token access.
    pub(crate) fn owner_hash(&self, agent: AgentId, root: &[u8; 32]) -> Result<String> {
        Connection::open_with_flags(&self.0, OpenFlags::SQLITE_OPEN_READ_ONLY)
            .and_then(|db| {
                db.query_row(
                    "SELECT min(sub) FROM pins WHERE agent=? AND root=? HAVING count(*)=1",
                    params![agent.to_string(), hex_encode(root)],
                    |row| row.get(0),
                )
            })
            .map_err(|_| denied("本机没有此 Agent 与签名根唯一确认的账号；拒绝 JellIt 授权"))
    }
    /// Offline only. Reconfirming, replacing, or resetting an existing row is not supported.
    pub fn confirm(
        &self,
        sub: &[u8; 32],
        agent: AgentId,
        root: &[u8; 32],
        floor: &Checkpoint,
    ) -> Result<()> {
        let digest = hex_decode_fixed::<32>("checkpoint", &floor.tip)?;
        if hex_encode(&digest) != floor.tip || (floor.height == 0 && digest != [0; 32]) {
            return Err(denied("invalid confirmed checkpoint"));
        }
        let dir = self
            .0
            .parent()
            .ok_or_else(|| denied("no trust directory"))?;
        fs::create_dir_all(dir).map_err(|_| denied("cannot create trust directory"))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(dir, fs::Permissions::from_mode(0o700))
                .map_err(|_| denied("cannot protect trust directory"))?;
        }
        let db = Connection::open(&self.0).map_err(db_err)?;
        db.execute_batch("CREATE TABLE IF NOT EXISTS pins(sub TEXT NOT NULL, agent TEXT NOT NULL, root TEXT NOT NULL, height INTEGER NOT NULL, tip TEXT NOT NULL, PRIMARY KEY(sub,agent));").map_err(db_err)?;
        db.execute(
            "INSERT INTO pins VALUES(?,?,?,?,?)",
            params![
                hex_encode(sub),
                agent.to_string(),
                hex_encode(root),
                sql_height(floor.height)?,
                floor.tip
            ],
        )
        .map_err(db_err)?;
        Ok(())
    }
    fn open(&self) -> Result<Connection> {
        Connection::open_with_flags(&self.0, OpenFlags::SQLITE_OPEN_READ_WRITE).map_err(db_err)
    }
}
impl RegistryPinStore for LocalPins {
    fn load(&self, sub: &[u8; 32], agent: AgentId) -> Result<([u8; 32], Checkpoint)> {
        let (key, height, tip): (String, i64, String) = self
            .open()?
            .query_row(
                "SELECT root,height,tip FROM pins WHERE sub=? AND agent=?",
                params![hex_encode(sub), agent.to_string()],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .map_err(db_err)?;
        let height = u64::try_from(height).map_err(|_| denied("negative checkpoint height"))?;
        Ok((
            hex_decode_fixed("registry root", &key)?,
            Checkpoint { height, tip },
        ))
    }
    fn advance(
        &self,
        sub: &[u8; 32],
        agent: AgentId,
        root: &[u8; 32],
        old: &Checkpoint,
        new: &Checkpoint,
    ) -> Result<()> {
        if new.height < old.height || (new.height == old.height && new != old) {
            return Err(denied("registry rollback or fork"));
        }
        let n = self.open()?.execute(
            "UPDATE pins SET height=?, tip=? WHERE sub=? AND agent=? AND root=? AND height=? AND tip=?",
            params![sql_height(new.height)?, new.tip, hex_encode(sub), agent.to_string(), hex_encode(root), sql_height(old.height)?, old.tip],
        ).map_err(db_err)?;
        if n != 1 {
            return Err(denied("registry checkpoint changed"));
        }
        Ok(())
    }
}
