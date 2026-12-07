//! Agent-local, bounded SQLite Inbox. No platform networking, HTTP trust establishment,
//! credential store, arbitrary private-blob export or external exactly-once guarantee.
//!
//! A receive transaction persists event bytes, dedup keys, cursor, business outbox,
//! immutable ACK and the original signed checkpoint/publication together. A lost metadata
//! reply leaves the ACK unauthorized. Only exact receipt matching unlocks that ACK.
//! Callers authenticate account/run/floor/receipt and historical device keys outside this
//! library; publication signing and receipt equality cannot authenticate a server.

mod checkpoint;
mod material;
mod storage;
mod types;

use checkpoint::{Bundle, Checkpoint};
use gleanit_crypto::DeviceIdentity;
use material::state_advances;
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use std::{fs::File, path::Path};
pub use types::*;

/// The runtime supplies a path within this Agent's private spine tree. One handle per path;
/// an OS file lock prevents stale cached state and competing runtime writers.
pub struct Inbox {
    db: Connection,
    _lock: File,
    binding: Binding,
    device: DeviceIdentity,
}
types::redacted!(Inbox);

impl Inbox {
    pub fn open(
        path: &Path,
        binding: Binding,
        local_source: &str,
        device: DeviceIdentity,
    ) -> InboxResult<Self> {
        let (db, lock) = storage::open(path, &binding, local_source, &device)?;
        Ok(Self {
            db,
            _lock: lock,
            binding,
            device,
        })
    }

    /// Caller supplies the authenticated control-plane run and fixed floor. Lease expiry,
    /// credentials and platform I/O permission are checked by the runtime, not SQLite.
    pub fn start_run(&mut self, run: Run, floor: Option<CheckpointRef>) -> InboxResult<()> {
        run.validate()?;
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut state = storage::load(&tx)?;
        if let Some(old) = &state.run
            && (run.run_id < old.run_id
                || (run.run_id == old.run_id
                    && (run.witness_epoch < old.witness_epoch || floor != state.floor)))
        {
            return Err(InboxError::StaleRun);
        }
        if let Some(reference) = &floor {
            if reference.run_id >= run.run_id {
                return Err(InboxError::Invalid);
            }
            storage::checkpoint(&tx, reference)?;
            material::covers(&tx, storage::LIVE, &reference.commitment, true)?;
        }
        state.run = Some(run);
        state.floor = floor;
        state.advance()?;
        storage::save(&tx, &state)?;
        tx.commit()?;
        Ok(())
    }

    pub fn receive(&mut self, run: &Run, batch: Batch) -> InboxResult<PreparedAck> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut state = storage::load(&tx)?;
        if state.run.as_ref() != Some(run) {
            return Err(InboxError::StaleRun);
        }
        let seq = state.advance()?;
        let id = AckId {
            run_id: run.run_id,
            seq,
        };
        let target = batch.target.clone();
        material::receive(&tx, &self.binding, id.clone(), batch)?;
        storage::save(&tx, &state)?;
        let publication = seal(&tx, &self.binding, &self.device, &state)?;
        let ack = PreparedAck {
            binding: self.binding.clone(),
            id,
            target,
            publication,
        };
        tx.execute(
            "INSERT INTO inbox_publications(id,data) VALUES(?1,?2)",
            params![ack.id.key(), encode(&ack)?],
        )?;
        material::backlog_limit(&tx)?;
        tx.commit()?;
        Ok(ack)
    }

    /// After a full install (or an idle restart), prepare the existing positive Telegram
    /// offset under this run/fence. No new event is fabricated: the persisted last update
    /// is deduplicated in the normal receive transaction. Await this exact receipt before
    /// getUpdates(offset=N); a fresh empty source has no positive offset to authorize.
    pub fn prepare_telegram_ack(&mut self, run: &Run) -> InboxResult<PreparedAck> {
        let Some(Cursor::Telegram { next_offset }) = material::cursor(&self.db, storage::LIVE)?
        else {
            return Err(InboxError::Missing);
        };
        let data:String=self.db.query_row("SELECT data FROM inbox_objects WHERE scope='' AND name GLOB 'events/*' AND json_extract(data,'$.telegram_update_id')=?1",[(next_offset-1) as i64],|r|r.get(0)).optional()?.ok_or(InboxError::Integrity)?;
        let event: Event = decode(data.as_bytes())?;
        self.receive(
            run,
            Batch {
                events: vec![event],
                cursor: Cursor::Telegram { next_offset },
                target: AckTarget::Telegram {
                    offset: next_offset,
                },
            },
        )
    }

    /// Freeze current business progress or publish floor adoption without inventing a
    /// source delivery. This creates no ACK operation. Retry via publication(reference).
    pub fn prepare_checkpoint(&mut self, run: &Run) -> InboxResult<Publication> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut state = storage::load(&tx)?;
        if state.run.as_ref() != Some(run) {
            return Err(InboxError::StaleRun);
        }
        state.advance()?;
        storage::save(&tx, &state)?;
        let publication = seal(&tx, &self.binding, &self.device, &state)?;
        tx.commit()?;
        Ok(publication)
    }

    pub fn publication(&self, reference: &CheckpointRef) -> InboxResult<Publication> {
        reference.validate()?;
        let publication = storage::publication(
            &self.db,
            &AckId {
                run_id: reference.run_id,
                seq: reference.seq,
            },
        )?;
        if publication.checkpoint_ref() != *reference {
            return Err(InboxError::Conflict);
        }
        Ok(publication)
    }

    /// Original publication bytes/nonce survive restart. This is NOT permission to ACK.
    pub fn prepared_ack(&self, id: &AckId) -> InboxResult<PreparedAck> {
        storage::prepared(&self.db, id)
    }

    pub fn pending_acks(&self, limit: usize) -> InboxResult<Vec<PreparedAck>> {
        self.pending_acks_after(None, limit)
    }

    /// Local insertion-order pagination excludes sent and explicitly retired operations.
    /// A cursor may still identify a retired row; original operations are never deleted.
    pub fn pending_acks_after(
        &self,
        after: Option<&AckId>,
        limit: usize,
    ) -> InboxResult<Vec<PreparedAck>> {
        page_limit(limit)?;
        let after_row: i64 = match after {
            Some(id) => self
                .db
                .query_row(
                    "SELECT rowid FROM inbox_publications WHERE id=?1",
                    [id.key()],
                    |r| r.get(0),
                )
                .optional()?
                .ok_or(InboxError::Missing)?,
            None => 0,
        };
        let mut query = self.db.prepare(
            "SELECT p.data FROM inbox_publications p WHERE p.sent=0 AND NOT EXISTS(SELECT 1 FROM inbox_retired_acks r WHERE r.id=p.id) AND p.rowid>?1 ORDER BY p.rowid LIMIT ?2",
        )?;
        let rows = query.query_map([after_row, limit as i64], |r| r.get::<_, Vec<u8>>(0))?;
        rows.map(|r| decode(&r?)).collect()
    }

    /// Trust precondition: receipt was obtained from the pinned HTTPS metadata authority
    /// using the verified account, or exact authenticated historical readback. This method
    /// verifies only *local correspondence*, not the remote service's authenticity.
    pub fn authorize(&mut self, receipt: &Receipt) -> InboxResult<()> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        if receipt.authority != self.binding.authority
            || receipt.owner != self.binding.owner
            || receipt.agent_id != self.binding.agent_id
            || receipt.source_id != self.binding.source_id
            || receipt.accepted_at > SAFE_INTEGER
        {
            return Err(InboxError::BindingMismatch);
        }
        let id = AckId {
            run_id: receipt.publication.run_id,
            seq: receipt.publication.seq,
        };
        let publication = storage::publication(&tx, &id)?;
        if publication != receipt.publication {
            return Err(InboxError::Unauthorized);
        }
        let old: Option<Vec<u8>> = tx.query_row(
            "SELECT receipt FROM inbox_seals WHERE id=?1",
            [id.key()],
            |r| r.get(0),
        )?;
        let bytes = encode(receipt)?;
        if old.as_ref().is_some_and(|old| old != &bytes) {
            return Err(InboxError::Conflict);
        }
        tx.execute(
            "UPDATE inbox_seals SET receipt=?1 WHERE id=?2",
            params![bytes, id.key()],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn authorized_ack(&self, id: &AckId) -> InboxResult<AuthorizedAck> {
        if matches!(self.ack_state(id)?, AckState::Retired { .. }) {
            return Err(InboxError::Retired);
        }
        let ack = storage::prepared(&self.db, id)?;
        let receipt: Option<Vec<u8>> = self.db.query_row(
            "SELECT receipt FROM inbox_seals WHERE id=?1",
            [id.key()],
            |r| r.get(0),
        )?;
        let receipt: Receipt = decode(&receipt.ok_or(InboxError::Unauthorized)?)?;
        if receipt.publication != ack.publication {
            return Err(InboxError::Integrity);
        }
        Ok(AuthorizedAck {
            binding: ack.binding,
            id: id.clone(),
            target: ack.target,
            checkpoint: ack.publication.checkpoint_ref(),
        })
    }

    pub fn mark_ack_sent(&mut self, id: &AckId) -> InboxResult<()> {
        self.authorized_ack(id)?;
        self.db.execute(
            "UPDATE inbox_publications SET sent=1 WHERE id=?1",
            [id.key()],
        )?;
        Ok(())
    }

    pub fn ack_state(&self, id: &AckId) -> InboxResult<AckState> {
        storage::ack_state(&self.db, id)
    }

    /// Caller must have closed this exact physical WS connection and stopped its send
    /// scheduling. Check source/run/connection against the immutable operation, persist
    /// Retired separately from Sent, and preserve its publication/checkpoint/receipt.
    /// Telegram offsets remain retryable over new HTTP connections and are refused here.
    /// Already returned/in-flight AuthorizedAck values cannot be recalled by this method;
    /// the runtime must serialize closure with dispatch and keep the original ACK bound.
    pub fn retire_closed_websocket_ack(
        &mut self,
        id: &AckId,
        closed: &ClosedWebSocket,
    ) -> InboxResult<()> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let ack = storage::prepared(&tx, id)?;
        if closed.binding != self.binding || closed.binding != ack.binding {
            return Err(InboxError::BindingMismatch);
        }
        if closed.run_id != ack.id.run_id {
            return Err(InboxError::StaleRun);
        }
        match &ack.target {
            AckTarget::WebSocket { connection_id, .. }
                if connection_id == &closed.connection_id => {}
            _ => return Err(InboxError::Conflict),
        }
        match storage::ack_state(&tx, id)? {
            AckState::Sent => return Err(InboxError::Conflict),
            AckState::Retired { .. } => (),
            AckState::Pending => {
                tx.execute(
                    "INSERT INTO inbox_retired_acks VALUES(?1,?2)",
                    params![id.key(), encode(closed)?],
                )?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    pub fn event(&self, id: &str) -> InboxResult<Event> {
        storage::get(&self.db, storage::LIVE, &format!("events/{id}"))?.ok_or(InboxError::Missing)
    }
    pub fn jobs(&self, limit: usize) -> InboxResult<Vec<BusinessItem>> {
        self.jobs_after(None, limit)
    }
    /// Stable lexicographic business-ID pagination; revisit the first page on the next scan
    /// to observe newly inserted IDs. Complete and Unknown items remain visible for reconciliation.
    pub fn jobs_after(&self, after: Option<&str>, limit: usize) -> InboxResult<Vec<BusinessItem>> {
        page_limit(limit)?;
        let mut query=self.db.prepare("SELECT data FROM inbox_objects WHERE scope='' AND name GLOB 'queue/*' AND name>?1 ORDER BY name LIMIT ?2")?;
        let rows = query.query_map(
            params![format!("queue/{}", after.unwrap_or("")), limit as i64],
            |r| r.get::<_, String>(0),
        )?;
        rows.map(|row| decode(row?.as_bytes())).collect()
    }
    /// Persist Unknown *before* calling a downstream consumer, which must dedup using the
    /// stable business_id. Unknown never automatically returns to Pending after a crash.
    pub fn set_business_state(
        &mut self,
        id: &str,
        expected: BusinessState,
        next: BusinessState,
    ) -> InboxResult<()> {
        if !state_advances(expected, next)
            || (expected == BusinessState::Pending && next == BusinessState::Complete)
        {
            return Err(InboxError::Conflict);
        }
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut state = storage::load(&tx)?;
        let key = format!("queue/{id}");
        let mut item: BusinessItem =
            storage::get(&tx, storage::LIVE, &key)?.ok_or(InboxError::Missing)?;
        if item.state != expected {
            return Err(InboxError::Conflict);
        }
        item.state = next;
        storage::put(&tx, storage::LIVE, &key, &item)?;
        state.advance()?;
        storage::save(&tx, &state)?;
        tx.commit()?;
        Ok(())
    }

    pub fn status(&self) -> InboxResult<Status> {
        let state = storage::load(&self.db)?;
        Ok(Status {
            revision: state.revision,
            event_count: self.db.query_row(
                "SELECT count(*) FROM inbox_objects WHERE scope='' AND name GLOB 'events/*'",
                [],
                |r| r.get::<_, i64>(0),
            )? as usize,
            job_count: self.db.query_row(
                "SELECT count(*) FROM inbox_objects WHERE scope='' AND name GLOB 'queue/*'",
                [],
                |r| r.get::<_, i64>(0),
            )? as usize,
            cursor: material::cursor(&self.db, storage::LIVE)?,
            run: state.run,
        })
    }

    pub fn export_checkpoint(&self, reference: &CheckpointRef) -> InboxResult<Vec<u8>> {
        checkpoint::export(&self.db, reference)
    }

    /// Verifies complete material and explicit inheritance against caller-pinned binding,
    /// reference and authenticated device keys; then merges in one SQLite transaction.
    /// Imported Pending jobs become Unknown: an ACK checkpoint cannot prove that the
    /// former holder never dispatched them later. No remote ACK authorization is imported.
    pub fn install_checkpoint(
        &mut self,
        bytes: &[u8],
        expected: &CheckpointRef,
        signers: &TrustedSigners,
    ) -> InboxResult<()> {
        let bundle = Bundle::parse(bytes)?;
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        bundle.verify_store(&tx, &self.binding, expected, signers)?;
        apply_checkpoint(&tx, bundle.last()?)?;
        tx.commit()?;
        Ok(())
    }

    /// Small, signed manifest only. For histories exceeding the single-bundle limit, send
    /// this followed by export_checkpoint_page pages. No lifetime/history byte limit.
    pub fn export_checkpoint_manifest(&self, reference: &CheckpointRef) -> InboxResult<Vec<u8>> {
        encode(&storage::checkpoint(&self.db, reference)?)
    }
    pub fn export_checkpoint_page(
        &self,
        reference: &CheckpointRef,
        after: Option<&str>,
        limit: usize,
    ) -> InboxResult<CheckpointPage> {
        storage::checkpoint(&self.db, reference)?;
        storage::page(&self.db, &reference.commitment, after, limit)
    }

    /// Start/restart a staged transfer. expected is either this exact externally trusted
    /// reference, or an already fully installed trusted immediate parent. Inherits alone
    /// never grants trust to an absent ancestor. Live state is unchanged until finish.
    pub fn begin_checkpoint_install(
        &mut self,
        manifest: &[u8],
        expected: &CheckpointRef,
        signers: &TrustedSigners,
    ) -> InboxResult<()> {
        if manifest.len() > 16384 {
            return Err(InboxError::Limit);
        }
        let cp: Checkpoint = decode(manifest)?;
        if !cp.objects.is_empty() || encode(&cp)? != manifest {
            return Err(InboxError::Integrity);
        }
        cp.verify(&self.binding, signers)?;
        expected.validate()?;
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        check_anchor(&tx, &cp, expected)?;
        tx.execute(
            "DELETE FROM inbox_objects WHERE scope=?1",
            [storage::STAGING],
        )?;
        tx.execute("INSERT INTO inbox_install VALUES(1,?1,?2,NULL) ON CONFLICT(id) DO UPDATE SET data=excluded.data,expected=excluded.expected,after_key=NULL",params![manifest,encode(expected)?])?;
        tx.commit()?;
        Ok(())
    }
    pub fn install_checkpoint_page(&mut self, bytes: &[u8]) -> InboxResult<()> {
        if bytes.len() > MAX_PAGE_BYTES {
            return Err(InboxError::Limit);
        }
        let objects: Vec<checkpoint::Object> = decode(bytes)?;
        if objects.len() > MAX_BATCH_EVENTS {
            return Err(InboxError::Limit);
        }
        if encode(&objects)? != bytes {
            return Err(InboxError::Integrity);
        }
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut after: Option<String> = tx
            .query_row("SELECT after_key FROM inbox_install WHERE id=1", [], |r| {
                r.get(0)
            })
            .optional()?
            .ok_or(InboxError::Missing)?;
        for object in objects {
            if after.as_ref().is_some_and(|key| key >= &object.name) {
                return Err(InboxError::Integrity);
            }
            storage::put_object(&tx, storage::STAGING, &object)?;
            after = Some(object.name);
        }
        tx.execute("UPDATE inbox_install SET after_key=?1 WHERE id=1", [after])?;
        tx.commit()?;
        Ok(())
    }
    pub fn finish_checkpoint_install(&mut self) -> InboxResult<()> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let (manifest, expected): (Vec<u8>, Vec<u8>) = tx
            .query_row(
                "SELECT data,expected FROM inbox_install WHERE id=1",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?
            .ok_or(InboxError::Missing)?;
        let cp: Checkpoint = decode(&manifest)?;
        let expected: CheckpointRef = decode(&expected)?;
        check_anchor(&tx, &cp, &expected)?;
        cp.verify_objects(&tx, storage::STAGING)?;
        if cp.reference()? != expected {
            material::covers(&tx, storage::STAGING, &expected.commitment, true)?;
        }
        storage::copy_objects(&tx, storage::STAGING, &cp.reference()?.commitment)?;
        storage::save_checkpoint(&tx, &cp, true)?;
        apply_checkpoint(&tx, &cp)?;
        tx.execute(
            "DELETE FROM inbox_objects WHERE scope=?1",
            [storage::STAGING],
        )?;
        tx.execute("DELETE FROM inbox_install", [])?;
        tx.commit()?;
        Ok(())
    }

    pub fn close(self) -> InboxResult<()> {
        self.db.close().map_err(|_| InboxError::Storage)
    }
}

fn page_limit(limit: usize) -> InboxResult<()> {
    if limit == 0 || limit > MAX_BATCH_EVENTS {
        Err(InboxError::Limit)
    } else {
        Ok(())
    }
}

fn seal(
    db: &Connection,
    binding: &Binding,
    device: &DeviceIdentity,
    state: &storage::State,
) -> InboxResult<Publication> {
    let run = state.run.as_ref().ok_or(InboxError::StaleRun)?;
    storage::pending_limit(db)?;
    if let Some(parent) = &state.floor {
        storage::checkpoint(db, parent)?;
        material::covers(db, storage::LIVE, &parent.commitment, true)?;
    }
    let cp = Checkpoint::create(
        db,
        binding,
        run,
        state.revision,
        state.floor.clone(),
        device,
    )?;
    let reference = cp.reference()?;
    let mut publication = Publication {
        device_id: device.device_id().to_string(),
        tip: run.tip.clone(),
        run_id: run.run_id,
        witness_epoch: run.witness_epoch,
        seq: state.revision,
        commitment: reference.commitment.clone(),
        inherits: state.floor.clone(),
        signature: String::new(),
    };
    publication.sign(binding, device)?;
    storage::copy_objects(db, storage::LIVE, &reference.commitment)?;
    storage::save_checkpoint(db, &cp, true)?;
    db.execute(
        "INSERT INTO inbox_seals(id,data) VALUES(?1,?2)",
        params![
            AckId {
                run_id: run.run_id,
                seq: state.revision
            }
            .key(),
            encode(&publication)?
        ],
    )?;
    Ok(publication)
}

fn check_anchor(db: &Connection, cp: &Checkpoint, expected: &CheckpointRef) -> InboxResult<()> {
    if cp.reference()? != *expected {
        if cp.manifest.inherits.as_ref() != Some(expected)
            || cp.manifest.run.run_id <= expected.run_id
        {
            return Err(InboxError::NeedsCheckpoint);
        }
        storage::checkpoint(db, expected)?;
    }
    Ok(())
}

fn apply_checkpoint(db: &Connection, cp: &Checkpoint) -> InboxResult<()> {
    let scope = cp.reference()?.commitment;
    material::covers(db, &scope, storage::LIVE, false)?;
    storage::copy_objects(db, &scope, "!merge")?;
    storage::visit(db, &scope, |object| {
        if object.kind()? == 3 {
            let mut item: BusinessItem = object.decode()?;
            if let Some(local) = storage::get::<BusinessItem>(db, storage::LIVE, &object.name)? {
                if state_advances(item.state, local.state) {
                    item.state = local.state;
                } else if !state_advances(local.state, item.state) {
                    return Err(InboxError::Conflict);
                }
            }
            if item.state == BusinessState::Pending {
                item.state = BusinessState::Unknown;
            }
            storage::put(db, "!merge", &object.name, &item)?;
        }
        Ok(())
    })?;
    storage::copy_objects(db, "!merge", storage::LIVE)?;
    db.execute("DELETE FROM inbox_objects WHERE scope='!merge'", [])?;
    let mut state = storage::load(db)?;
    state.revision = state.revision.max(cp.manifest.seq);
    state.advance()?;
    storage::save(db, &state)
}
