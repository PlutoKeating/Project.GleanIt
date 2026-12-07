//! Device-sealed, monotonic installation journal outside both replaced directories.
//! All entry points require the daemon owner's exclusive process-level HOME lock,
//! located outside identity/spine. This module never creates a second lock scheme.
//! Online adoption stops the original writer and node before advancing/committing;
//! the same home lock remains held through recovery and target initialization.
use super::{
    ADOPTING_MARKER, ConfirmedPair, PairApproval, PairMaterials, candidate::invalid,
    validate_pair_materials,
};
use crate::{
    account_session::{AccountSession, SessionState},
    daemon::{
        now_unix_ms, read_peer_identity, write_peer_adopted_identity, write_private_file_atomic,
    },
};
use gleanit_crypto::{
    DeviceIdentity, DevicePublicRecord, hex_decode_fixed, hex_encode, open_for_device,
    seal_for_device,
};
use gleanit_fabric::{
    peer_keys::{KeyPage, PeerKeyChannel, SealedSecret},
    registry_witness::RegistryPinStore,
};
use gleanit_types::{AgentId, Result};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    path::{Path, PathBuf},
};
use zeroize::Zeroizing;

const JOURNAL: &str = "fabric/peer_adoption.json";
#[path = "ack_extension.rs"]
mod ack_extension;
pub use ack_extension::acknowledge_adoption_with_history;
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum AdoptionPhase {
    Prepared,
    OriginalMembershipSaved,
    IdentityMoved,
    SpineMoved,
    MarkerWritten,
    MembershipWritten,
    AwaitingPin,
    Committed,
    Acked,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AdoptionStatus {
    pub agent_id: AgentId,
    pub pairing_id: String,
    pub phase: AdoptionPhase,
}
/// The durable journal, never the presence of an account pin, controls ordinary
/// network admission. Caller retains this gate through startup/Actor recovery.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AdoptionGate {
    NoAdoption,
    Pending(AdoptionStatus),
    Committed(AdoptionStatus),
}
impl AdoptionGate {
    pub fn permits_normal_network(&self) -> bool {
        matches!(self, Self::NoAdoption | Self::Committed(_))
    }
}
/// Read-only checked admission decision. Corruption is an error, not NoAdoption.
/// Holds no network/session resource and requires the caller's existing home lock.
pub fn adoption_gate(home: &Path) -> Result<AdoptionGate> {
    Ok(match load(home)? {
        None => AdoptionGate::NoAdoption,
        Some((journal, _))
            if matches!(
                journal.phase,
                AdoptionPhase::Committed | AdoptionPhase::Acked
            ) =>
        {
            AdoptionGate::Committed(journal.status())
        }
        Some((journal, _)) => AdoptionGate::Pending(journal.status()),
    })
}
/// Recover the pin -> journal commit window under the same home lock/session.
/// The Actor must keep ordinary RPC/objects/lease disabled until this succeeds.
/// Pin confirmation is idempotent; an existing pin cannot bypass durable commit.
pub fn recover_adoption_commit(home: &Path, account: &AccountSession) -> Result<AdoptionGate> {
    match adoption_gate(home)? {
        AdoptionGate::Pending(status) if status.phase == AdoptionPhase::AwaitingPin => {
            commit_adoption(home, account)?;
            adoption_gate(home)
        }
        gate => Ok(gate),
    }
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Envelope {
    source_agent: AgentId,
    pairing_id: String,
    sealed: SealedSecret,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Journal {
    version: u32,
    source_agent: AgentId,
    source_device: DevicePublicRecord,
    source_root: [u8; 32],
    approval: PairApproval,
    approved_at: u64,
    pages: PairMaterials,
    phase: AdoptionPhase,
    /// Original approval/materials above never change. This records only a
    /// successfully delivered, durably saved ACK and its complete verified chain.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    ack: Option<ack_extension::AckEvidence>,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct SignedJournal {
    journal: Journal,
    signature: String,
}
impl Journal {
    fn status(&self) -> AdoptionStatus {
        AdoptionStatus {
            agent_id: self.approval.scope.agent_id,
            pairing_id: self.approval.scope.pairing_id.clone(),
            phase: self.phase,
        }
    }
    fn pair(&self) -> Result<ConfirmedPair> {
        ConfirmedPair::verify(
            self.approval.clone(),
            self.approval.scope.authority_digest,
            self.approval.scope.subject_hash,
            self.approved_at,
        )
    }
}
fn backup(home: &Path, pairing: &str) -> Result<PathBuf> {
    if hex_encode(&hex_decode_fixed::<32>("pairing", pairing)?) != pairing {
        return Err(invalid("invalid pairing path"));
    }
    Ok(home.join(format!("before-pairing-{pairing}")))
}
fn name(pairing: &str) -> String {
    format!("peer/adoption/{pairing}")
}
fn io<T>(r: std::io::Result<T>) -> Result<T> {
    r.map_err(|_| invalid("durable filesystem operation failed"))
}
fn sync(path: &Path) -> Result<()> {
    io(io(fs::File::open(path))?.sync_all())
}
fn save(home: &Path, journal: &Journal, device: &DeviceIdentity) -> Result<()> {
    let bytes =
        Zeroizing::new(serde_json::to_vec(journal).map_err(|_| invalid("journal encoding"))?);
    let pairing = &journal.approval.scope.pairing_id;
    let signature = hex_encode(&device.sign_bytes(&bytes)?);
    let signed = Zeroizing::new(
        serde_json::to_vec(&serde_json::json!({"journal": journal, "signature": signature}))
            .map_err(|_| invalid("journal encoding"))?,
    );
    let sealed = seal_for_device(
        journal.source_agent,
        &device.public_record(),
        &name(pairing),
        &signed,
    )?
    .into();
    let envelope = Envelope {
        source_agent: journal.source_agent,
        pairing_id: pairing.clone(),
        sealed,
    };
    write_private_file_atomic(
        &home.join(JOURNAL),
        &serde_json::to_vec(&envelope).map_err(|_| invalid("journal envelope encoding"))?,
    )?;
    sync(&home.join("fabric"))?;
    sync(home)
}
fn load(home: &Path) -> Result<Option<(Journal, DeviceIdentity)>> {
    let bytes = match fs::read(home.join(JOURNAL)) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(invalid("journal read failed")),
    };
    let envelope: Envelope =
        serde_json::from_slice(&bytes).map_err(|_| invalid("journal envelope corrupt"))?;
    let aside = backup(home, &envelope.pairing_id)?;
    let source = if io(aside.join("identity").try_exists())? {
        &aside
    } else {
        home
    };
    let (agent, device, root) = read_peer_identity(source)?;
    if agent != envelope.source_agent {
        return Err(invalid("original source Agent changed"));
    }
    let raw = Zeroizing::new(open_for_device(
        agent,
        &device,
        &name(&envelope.pairing_id),
        &envelope.sealed.into(),
    )?);
    let signed: SignedJournal =
        serde_json::from_slice(&raw).map_err(|_| invalid("journal corrupt"))?;
    let encoded = Zeroizing::new(
        serde_json::to_vec(&signed.journal).map_err(|_| invalid("journal encoding"))?,
    );
    gleanit_crypto::verify_ed25519_signature(
        device.ed25519_public_key(),
        &encoded,
        &hex_decode_fixed::<64>("journal signature", &signed.signature)?,
    )?;
    let journal = signed.journal;
    if journal.version != 1
        || journal.source_agent != agent
        || journal.source_root != root
        || journal.source_device != device.public_record()
        || journal.approval.scope.pairing_id != envelope.pairing_id
    {
        return Err(invalid("original source binding changed"));
    }
    validate_pair_materials(&journal.pair()?, &device, &journal.pages)?;
    if let Some(ack) = &journal.ack {
        if journal.phase != AdoptionPhase::Acked {
            return Err(invalid("ACK evidence without completed ACK"));
        }
        ack.verify(&journal, &device)?;
    }
    Ok(Some((journal, device)))
}
/// Persist intent before the Actor stops the original writer and endpoint. A
/// rejected or incomplete candidate never moves a file. No OAuth material enters
/// this journal; device seeds remain only in the original identity files.
pub fn prepare_adoption(
    home: &Path,
    pair: &ConfirmedPair,
    pages: PairMaterials,
) -> Result<AdoptionStatus> {
    if io(home.join(JOURNAL).try_exists())? {
        return Err(invalid("adoption already pending; resume original intent"));
    }
    let checked = ConfirmedPair::verify(
        pair.approval.clone(),
        pair.approval.scope.authority_digest,
        pair.approval.scope.subject_hash,
        now_unix_ms(),
    )?;
    let (source_agent, device, source_root) = read_peer_identity(home)?;
    if source_agent == checked.approval.scope.agent_id {
        return Err(invalid("already in target Agent"));
    }
    validate_pair_materials(&checked, &device, &pages)?;
    if io(backup(home, &checked.approval.scope.pairing_id)?.try_exists())? {
        return Err(invalid("original backup already exists without journal"));
    }
    let journal = Journal {
        version: 1,
        source_agent,
        source_device: device.public_record(),
        source_root,
        approval: checked.approval,
        approved_at: checked.approved_at,
        pages,
        phase: AdoptionPhase::Prepared,
        ack: None,
    };
    save(home, &journal, &device)?;
    Ok(journal.status())
}
fn move_original(home: &Path, aside: &Path, relative: &str) -> Result<()> {
    let from = home.join(relative);
    let to = aside.join(relative);
    // A rename may have completed before the next phase commit. Never rename a
    // newly installed target over the fixed original backup.
    if io(to.try_exists())? {
        if io(from.try_exists())? {
            return Err(invalid("both original and backup exist during move"));
        }
    } else {
        io(fs::rename(&from, &to))?;
    }
    sync(aside)?;
    sync(home)
}
/// Advance one durable boundary. Call only after stopping the old endpoint and
/// releasing its SQLite writer, including WAL handles. Safe to retry after I/O failure.
pub fn advance_adoption(home: &Path) -> Result<Option<AdoptionStatus>> {
    let Some((mut journal, device)) = load(home)? else {
        return Ok(None);
    };
    let aside = backup(home, &journal.approval.scope.pairing_id)?;
    let candidate = validate_pair_materials(&journal.pair()?, &device, &journal.pages)?;
    journal.phase = match journal.phase {
        AdoptionPhase::Prepared => {
            let bytes = io(fs::read(home.join("fabric/membership_state.json")))?;
            write_private_file_atomic(&aside.join("fabric/membership_state.json"), &bytes)?;
            sync(&aside.join("fabric"))?;
            sync(&aside)?;
            sync(home)?;
            AdoptionPhase::OriginalMembershipSaved
        }
        AdoptionPhase::OriginalMembershipSaved => {
            move_original(home, &aside, "identity")?;
            AdoptionPhase::IdentityMoved
        }
        AdoptionPhase::IdentityMoved => {
            move_original(home, &aside, "spine")?;
            AdoptionPhase::SpineMoved
        }
        AdoptionPhase::SpineMoved => {
            write_private_file_atomic(&home.join(ADOPTING_MARKER), b"peer-adoption-v1")?;
            sync(&home.join("identity"))?;
            sync(home)?;
            AdoptionPhase::MarkerWritten
        }
        AdoptionPhase::MarkerWritten => {
            crate::fabric::persist_membership(home, &candidate.ring, device.device_id())?;
            sync(&home.join("fabric"))?;
            AdoptionPhase::MembershipWritten
        }
        AdoptionPhase::MembershipWritten => {
            write_peer_adopted_identity(home, &candidate.root, &device, &candidate.ring)?;
            sync(&home.join("identity"))?;
            AdoptionPhase::AwaitingPin
        }
        AdoptionPhase::AwaitingPin | AdoptionPhase::Committed | AdoptionPhase::Acked => {
            return Ok(Some(journal.status()));
        }
    };
    save(home, &journal, &device)?;
    Ok(Some(journal.status()))
}
/// Offline startup recovery; must precede normal identity/spine initialization.
pub fn resume_adoption(home: &Path) -> Result<Option<AdoptionStatus>> {
    loop {
        match advance_adoption(home)? {
            Some(status)
                if matches!(
                    status.phase,
                    AdoptionPhase::AwaitingPin | AdoptionPhase::Committed | AdoptionPhase::Acked
                ) =>
            {
                return Ok(Some(status));
            }
            Some(_) => (),
            None => return Ok(None),
        }
    }
}
/// The existing Actor calls this with its original session, after reloading the
/// target identity. Pin failure leaves AwaitingPin, and no ACK is permitted.
pub fn commit_adoption(home: &Path, account: &AccountSession) -> Result<AdoptionStatus> {
    let (mut journal, device) = load(home)?.ok_or_else(|| invalid("adoption missing"))?;
    if !matches!(
        journal.phase,
        AdoptionPhase::AwaitingPin | AdoptionPhase::Committed | AdoptionPhase::Acked
    ) {
        return Err(invalid("installation incomplete"));
    }
    let status = account
        .status()
        .map_err(|_| invalid("account unavailable"))?;
    if status.state != SessionState::Ready
        || status.subject_hash != Some(journal.approval.scope.subject_hash)
        || account.profile().config.authority_binding_digest()
            != journal.approval.scope.authority_digest
    {
        return Err(invalid("account binding mismatch"));
    }
    let pair = journal.pair()?;
    let (agent, installed, root) = read_peer_identity(home)?;
    if agent != pair.scope().agent_id
        || installed.public_record() != device.public_record()
        || root != pair.root
    {
        return Err(invalid("installed identity mismatch"));
    }
    let ring = crate::fabric::restore_ring_from_log_optional(
        home,
        agent,
        root,
        installed.public_record(),
        None,
    )?;
    if ring.membership_log()
        != pair
            .approval
            .entries
            .iter()
            .map(|e| e.change.clone())
            .collect::<Vec<_>>()
        || ring.current_epoch_key().is_none()
    {
        return Err(invalid("installed membership incomplete"));
    }
    account
        .confirm_pin(agent, root, pair.approval.checkpoint.clone())
        .map_err(|_| invalid("account pin commit rejected"))?;
    let pins = account
        .pin_store()
        .map_err(|_| invalid("account pin unavailable"))?;
    if pins.load(&pair.scope().subject, agent)? != (root, pair.approval.checkpoint.clone()) {
        return Err(invalid("account pin not committed"));
    }
    if journal.phase == AdoptionPhase::AwaitingPin {
        journal.phase = AdoptionPhase::Committed;
        save(home, &journal, &device)?;
    }
    Ok(journal.status())
}
/// A reconnect must fetch root again on a fresh, unexpired permit channel. The
/// same recipient ciphertext is required; no second Add or permit extension.
pub async fn acknowledge_adoption(
    home: &Path,
    account: &AccountSession,
    channel: &mut PeerKeyChannel,
    root_page: &KeyPage,
) -> Result<AdoptionStatus> {
    let (journal, _) = load(home)?.ok_or_else(|| invalid("adoption missing"))?;
    if journal.phase == AdoptionPhase::AwaitingPin {
        commit_adoption(home, account)?;
    }
    let entries = journal
        .ack
        .as_ref()
        .map_or(&journal.approval.entries, |ack| &ack.entries);
    acknowledge_adoption_with_history(home, account, channel, root_page, entries).await
}
