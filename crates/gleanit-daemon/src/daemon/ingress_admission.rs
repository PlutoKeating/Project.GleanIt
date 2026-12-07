//! Protected ingress configuration and (subsequently) stable core admission.
//! All persistence uses the core's existing spine writer, never a second database.
use super::*;
use crate::network_account::{IngressResultView, SourceInput, StoredSource};
use gleanit_channels::{ChannelEnvelope, inbox::EventKind};
use gleanit_crypto::{DeviceSealedSecret, open_for_device, seal_for_device};
use gleanit_spine::{
    AtomicPrivateBlobStore, LocalAppendError, MaterializedMessage, MaterializedStore,
    PrivateBlobCas,
};
use serde::{Deserialize, Serialize};

const CONFIG_PREFIX: &str = "ingress-config/v1/";
const ADMISSION_PREFIX: &str = "ingress-admission/v1/";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum AdmissionPhase {
    Reserved,
    Ready,
    Unknown,
    Complete,
    DeadLetter,
}
impl AdmissionPhase {
    fn as_str(self) -> &'static str {
        match self {
            Self::Reserved => "reserved",
            Self::Ready => "ready",
            Self::Unknown => "unknown",
            Self::Complete => "complete",
            Self::DeadLetter => "dead_letter",
        }
    }
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct IngressPosition {
    pub device: DeviceId,
    pub seq: u64,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct IngressAdmission {
    pub business_id: String,
    pub source_id: String,
    pub phase: AdmissionPhase,
    pub position: Option<IngressPosition>,
    pub run_id: Option<RunId>,
    #[serde(default)]
    pub final_text: Option<String>,
}
#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct IngressTarget {
    pub source_id: String,
    pub workspace_dir: PathBuf,
    pub verifier_dag: Option<CleanRoomVerifierDag>,
}
#[derive(Clone, Serialize, Deserialize)]
struct AdmissionRecord {
    admission: IngressAdmission,
    kind: EventKind,
    envelope: ChannelEnvelope,
    target: IngressTarget,
    binding: String,
}
#[derive(Serialize, Deserialize)]
struct AdmissionEvent {
    kind: String,
    schema: String,
    business_id: String,
    source_id: String,
    event_kind: EventKind,
    payload: ChannelEnvelope,
    run_id: Option<RunId>,
}
fn admission_key(id: &str) -> Result<String> {
    gleanit_crypto::hex_decode_fixed::<32>("business id", id).map_err(|_| invalid())?;
    Ok(format!("{ADMISSION_PREFIX}{id}"))
}
fn binding(kind: EventKind, envelope: &ChannelEnvelope, target: &IngressTarget) -> Result<String> {
    let mut semantic = envelope.clone();
    // Local delivery observation time is not a new source message/version.
    semantic.received_at_ms = 0;
    let bytes = serde_json::to_vec(&(kind, semantic, target)).map_err(|_| invalid())?;
    Ok(blake3::hash(&bytes).to_hex().to_string())
}
fn record(state: &DaemonMutableState, id: &str) -> Result<Option<(String, AdmissionRecord)>> {
    state
        .kernel
        .spine()
        .store()
        .get_private_blob(&admission_key(id)?)?
        .map(|bytes| {
            let value = serde_json::from_str(&bytes).map_err(|_| invalid())?;
            Ok((bytes, value))
        })
        .transpose()
}
fn append_failure(state: &mut DaemonMutableState, error: LocalAppendError) -> GleanItError {
    match error {
        LocalAppendError::NotCommitted(error) => error,
        LocalAppendError::RecoveryRequired => {
            state.ingress_recovery_required = true;
            GleanItError::StorageError {
                detail: "ingress writer requires reopen and reconciliation".into(),
            }
        }
    }
}
fn materialize(state: &mut DaemonMutableState, event: &AdmissionEvent) -> Result<()> {
    if event.event_kind == EventKind::Ignored {
        return Ok(());
    }
    let id = format!("ingress/{}/{}", event.source_id, event.payload.external_id);
    let old = state
        .kernel
        .spine()
        .store()
        .list_messages(None)?
        .into_iter()
        .find(|message| message.message_id == id);
    // An initial Message arriving after its Edit must not erase the update.
    if event.event_kind == EventKind::Message && old.is_some() {
        return Ok(());
    }
    state
        .kernel
        .spine_mut()
        .store_mut()
        .upsert_message(&MaterializedMessage {
            message_id: id,
            thread_key: format!(
                "ingress/{}/{}",
                event.source_id,
                event
                    .payload
                    .thread_hint
                    .as_deref()
                    .unwrap_or(&event.payload.sender)
            ),
            role: "user".into(),
            channel: event.payload.channel.clone(),
            body_origin: format!("ingress/{}", event.source_id),
            content: event.payload.text.clone(),
            ts_ms: event.payload.received_at_ms,
        })
}
fn admit_reserved(
    state: &mut DaemonMutableState,
    old: String,
    mut saved: AdmissionRecord,
) -> Result<IngressAdmission> {
    if state.ingress_recovery_required {
        return Err(invalid());
    }
    let spine = state.kernel.spine();
    let device = spine.local_device().device_id();
    let seq = spine
        .store()
        .device_chain_head(device)?
        .map_or(Some(1), |(seq, _)| seq.checked_add(1))
        .ok_or_else(invalid)?;
    let event = admission_event(&saved);
    saved.admission.position = Some(IngressPosition { device, seq });
    saved.admission.phase = if saved.kind == EventKind::Message {
        AdmissionPhase::Ready
    } else {
        AdmissionPhase::Complete
    };
    let replacement = serde_json::to_string(&saved).map_err(|_| invalid())?;
    let payload = serde_json::to_string(&event).map_err(|_| invalid())?;
    let change = PrivateBlobCas::new(
        admission_key(&saved.admission.business_id)?,
        Some(old),
        Some(replacement),
    );
    if let Err(error) = state.kernel.spine_mut().append_event_atomic(
        gleanit_crypto::PackCompartment::ExternalChannel,
        &payload,
        vec![change],
        now_unix_ms(),
    ) {
        return Err(append_failure(state, error));
    }
    materialize(state, &event)?;
    Ok(saved.admission)
}

fn admission_event(saved: &AdmissionRecord) -> AdmissionEvent {
    AdmissionEvent {
        kind: match saved.kind {
            EventKind::Message => "channel.message",
            EventKind::Edit => "channel.message_edit",
            EventKind::Ignored => "channel.ignored",
        }
        .into(),
        schema: "gleanit.ingress-admission.v1".into(),
        business_id: saved.admission.business_id.clone(),
        source_id: saved.target.source_id.clone(),
        event_kind: saved.kind,
        payload: saved.envelope.clone(),
        run_id: saved.admission.run_id,
    }
}

fn signed_outcome(
    state: &DaemonMutableState,
    id: &str,
    position: Option<&IngressPosition>,
) -> Result<Option<(AdmissionPhase, Option<String>)>> {
    let Some(position) = position else {
        return Ok(None);
    };
    let mut found = None;
    for (event, _) in state.kernel.spine().store().list_all_events()? {
        let Ok(value) = serde_json::from_str::<serde_json::Value>(&event.payload_utf8) else {
            continue;
        };
        if value["schema"] != "gleanit.ingress-outcome.v1" || value["business_id"] != id {
            continue;
        }
        let origin: IngressPosition =
            serde_json::from_value(value["origin"].clone()).map_err(|_| invalid())?;
        if &origin != position || event.header.device_id != origin.device {
            continue;
        }
        let phase: AdmissionPhase =
            serde_json::from_value(value["phase"].clone()).map_err(|_| invalid())?;
        if !matches!(phase, AdmissionPhase::Complete | AdmissionPhase::DeadLetter) {
            return Err(invalid());
        }
        let final_text = value["final_text"].as_str().map(str::to_owned);
        if found.is_some() {
            return Err(invalid());
        }
        found = Some((phase, final_text));
    }
    Ok(found)
}

impl SharedDaemonCore {
    /// Receiver identity is durably registered before append or host invocation.
    pub(crate) fn accept_ingress(
        &self,
        id: &str,
        kind: EventKind,
        envelope: &ChannelEnvelope,
        target: &IngressTarget,
    ) -> Result<IngressAdmission> {
        let expected = binding(kind, envelope, target)?;
        {
            let state = self.state.lock().map_err(|_| invalid())?;
            if let Some((_, old)) = record(&state, id)?
                && old.binding != expected
            {
                return Err(invalid());
            }
        }
        if let Some(found) = self.lookup_ingress(id)? {
            return Ok(found);
        }
        let mut state = self.state.lock().map_err(|_| invalid())?;
        if state.ingress_recovery_required {
            return Err(invalid());
        }
        let saved = AdmissionRecord {
            admission: IngressAdmission {
                business_id: id.into(),
                source_id: target.source_id.clone(),
                phase: AdmissionPhase::Reserved,
                position: None,
                run_id: (kind == EventKind::Message).then(RunId::new_v4),
                final_text: None,
            },
            kind,
            envelope: envelope.clone(),
            target: target.clone(),
            binding: expected,
        };
        let encoded = serde_json::to_string(&saved).map_err(|_| invalid())?;
        state
            .kernel
            .spine_mut()
            .store_mut()
            .put_private_blob(&admission_key(id)?, &encoded)?;
        admit_reserved(&mut state, encoded, saved)
    }

    pub(crate) fn lookup_ingress(&self, id: &str) -> Result<Option<IngressAdmission>> {
        let mut state = self.state.lock().map_err(|_| invalid())?;
        if state.ingress_recovery_required {
            return Err(invalid());
        }
        if let Some((old, mut saved)) = record(&state, id)? {
            if saved.admission.phase == AdmissionPhase::Reserved {
                return admit_reserved(&mut state, old, saved).map(Some);
            }
            materialize(&mut state, &admission_event(&saved))?;
            if saved.admission.phase == AdmissionPhase::Unknown
                && let Some((phase, final_text)) =
                    signed_outcome(&state, id, saved.admission.position.as_ref())?
            {
                saved.admission.phase = phase;
                saved.admission.final_text = final_text;
                let replacement = serde_json::to_string(&saved).map_err(|_| invalid())?;
                state
                    .kernel
                    .spine_mut()
                    .store_mut()
                    .put_private_blob(&admission_key(id)?, &replacement)?;
            }
            return Ok(Some(saved.admission));
        }
        // A takeover may have the original signed admission via normal peer
        // history, without the original device's private dispatch journal.
        let mut found = None;
        for (event, _) in state.kernel.spine().store().list_all_events()? {
            let Ok(value) = serde_json::from_str::<serde_json::Value>(&event.payload_utf8) else {
                continue;
            };
            if value["schema"] != "gleanit.ingress-admission.v1" || value["business_id"] != id {
                continue;
            }
            let parsed: AdmissionEvent = serde_json::from_value(value).map_err(|_| invalid())?;
            if found.is_some() {
                return Err(invalid());
            }
            materialize(&mut state, &parsed)?;
            found = Some(IngressAdmission {
                business_id: id.into(),
                source_id: parsed.source_id.clone(),
                phase: if parsed.event_kind == EventKind::Message {
                    AdmissionPhase::Unknown
                } else {
                    AdmissionPhase::Complete
                },
                position: Some(IngressPosition {
                    device: event.header.device_id,
                    seq: event.header.seq,
                }),
                run_id: parsed.run_id,
                final_text: None,
            });
        }
        if let Some(admission) = &mut found
            && let Some((phase, final_text)) =
                signed_outcome(&state, id, admission.position.as_ref())?
        {
            admission.phase = phase;
            admission.final_text = final_text;
        }
        Ok(found)
    }

    pub(crate) fn ingress_result(&self, id: &str) -> Result<Option<IngressResultView>> {
        let Some(admission) = self.lookup_ingress(id)? else {
            return Ok(None);
        };
        let state = self.state.lock().map_err(|_| invalid())?;
        let run_status = admission
            .run_id
            .and_then(|run_id| state.kernel.runs().get_run(run_id))
            .map(|run| run.status.as_str().into());
        Ok(Some(IngressResultView {
            business_id: admission.business_id,
            source_id: admission.source_id,
            phase: admission.phase.as_str().into(),
            spine_device: admission.position.as_ref().map(|position| position.device),
            spine_seq: admission.position.as_ref().map(|position| position.seq),
            run_id: admission.run_id,
            run_status,
            final_text: admission.final_text,
        }))
    }

    pub(crate) fn ingress_dispatch_started(&self, id: &str, run_id: RunId) -> Result<()> {
        let mut state = self.state.lock().map_err(|_| invalid())?;
        if self
            .registry
            .as_ref()
            .and_then(|view| view.active())
            .is_none()
        {
            return Err(invalid());
        }
        let (_, mut saved) = record(&state, id)?.ok_or_else(invalid)?;
        if saved.admission.phase != AdmissionPhase::Ready || saved.admission.run_id != Some(run_id)
        {
            return Err(invalid());
        }
        saved.admission.phase = AdmissionPhase::Unknown;
        state.kernel.spine_mut().store_mut().put_private_blob(
            &admission_key(id)?,
            &serde_json::to_string(&saved).map_err(|_| invalid())?,
        )
    }

    pub(crate) fn dispatch_ingress(self: &Arc<Self>, id: &str) -> Result<IngressAdmission> {
        let saved = {
            let state = self.state.lock().map_err(|_| invalid())?;
            if state.ingress_recovery_required {
                return Err(invalid());
            }
            record(&state, id)?.ok_or_else(invalid)?.1
        };
        if saved.admission.phase != AdmissionPhase::Ready {
            return Ok(saved.admission);
        }
        let run_id = saved.admission.run_id.ok_or_else(invalid)?;
        let request = DelegateRunRequest {
            task: saved.envelope.text.clone(),
            peer_id: Some(saved.envelope.sender.clone()),
            workspace_dir: saved.target.workspace_dir.clone(),
            verifier_dag: saved.target.verifier_dag.clone(),
            router_attempted_forbidden_tools: vec![],
            hold_for_approval: false,
        };
        let outcome = self.execute_delegate_run(request, Some((id, run_id)));
        let mut state = self.state.lock().map_err(|_| invalid())?;
        let (old, mut current) = record(&state, id)?.ok_or_else(invalid)?;
        if current.admission.phase == AdmissionPhase::Unknown {
            current.admission.phase = if outcome.is_ok() {
                AdmissionPhase::Complete
            } else {
                AdmissionPhase::DeadLetter
            };
            current.admission.final_text = outcome
                .as_ref()
                .ok()
                .map(|response| response.final_text.clone());
            let payload = serde_json::json!({
                "kind": "channel.ingress_result",
                "schema": "gleanit.ingress-outcome.v1",
                "business_id": id,
                "run_id": run_id,
                "origin": current.admission.position,
                "phase": current.admission.phase,
                "final_text": current.admission.final_text,
            })
            .to_string();
            let replacement = serde_json::to_string(&current).map_err(|_| invalid())?;
            let change = PrivateBlobCas::new(admission_key(id)?, Some(old), Some(replacement));
            if let Err(error) = state.kernel.spine_mut().append_event_atomic(
                gleanit_crypto::PackCompartment::ExternalChannel,
                &payload,
                vec![change],
                now_unix_ms(),
            ) {
                return Err(append_failure(&mut state, error));
            }
        }
        outcome.map(|_| current.admission)
    }
}
fn invalid() -> GleanItError {
    GleanItError::PermissionDenied {
        detail: "invalid ingress source configuration".into(),
    }
}
fn name_key(name: &str) -> Result<String> {
    if name.is_empty()
        || name.len() > 64
        || !name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    {
        return Err(invalid());
    }
    Ok(format!("{CONFIG_PREFIX}{name}"))
}
fn decode(state: &DaemonMutableState, key: &str, bytes: &str) -> Result<StoredSource> {
    let sealed: DeviceSealedSecret = serde_json::from_str(bytes).map_err(|_| invalid())?;
    let spine = state.kernel.spine();
    let plain = zeroize::Zeroizing::new(
        open_for_device(spine.agent_id(), spine.local_device(), key, &sealed)
            .map_err(|_| invalid())?,
    );
    serde_json::from_slice(&plain).map_err(|_| invalid())
}
fn save(state: &mut DaemonMutableState, source: &StoredSource) -> Result<()> {
    let key = name_key(&source.name)?;
    let plain = zeroize::Zeroizing::new(serde_json::to_vec(source).map_err(|_| invalid())?);
    let spine = state.kernel.spine_mut();
    let sealed = seal_for_device(
        spine.agent_id(),
        &spine.local_device().public_record(),
        &key,
        &plain,
    )
    .map_err(|_| invalid())?;
    let bytes = serde_json::to_string(&sealed).map_err(|_| invalid())?;
    spine.store_mut().put_private_blob(&key, &bytes)
}
impl SharedDaemonCore {
    pub(crate) fn ingress_sources(&self) -> Result<Vec<StoredSource>> {
        let state = self.state.lock().map_err(|_| invalid())?;
        let store = state.kernel.spine().store();
        store
            .list_private_blob_keys_with_prefix(CONFIG_PREFIX)?
            .into_iter()
            .map(|key| {
                let bytes = store.get_private_blob(&key)?.ok_or_else(invalid)?;
                decode(&state, &key, &bytes)
            })
            .collect()
    }

    pub(crate) fn configure_ingress(&self, input: SourceInput) -> Result<StoredSource> {
        let key = name_key(&input.name)?;
        match &input.identity {
            crate::ingress_runtime::SourceIdentity::Telegram { bot_id } if *bot_id == 0 => {
                return Err(invalid());
            }
            crate::ingress_runtime::SourceIdentity::Feishu { app_id }
                if app_id.is_empty() || app_id.len() > 512 =>
            {
                return Err(invalid());
            }
            crate::ingress_runtime::SourceIdentity::DingTalk { client_id }
                if client_id.is_empty() || client_id.len() > 512 =>
            {
                return Err(invalid());
            }
            _ => (),
        }
        if let Some(transport) = &input.transport {
            transport.build()?;
        }
        let mut state = self.state.lock().map_err(|_| invalid())?;
        let existing = state
            .kernel
            .spine()
            .store()
            .get_private_blob(&key)?
            .map(|bytes| decode(&state, &key, &bytes))
            .transpose()?;
        let source_id = match &existing {
            Some(old) => {
                if old.config.identity != input.identity
                    || input
                        .source_id
                        .as_ref()
                        .is_some_and(|id| id != &old.config.source_id)
                {
                    return Err(invalid());
                }
                old.config.source_id.clone()
            }
            None => match input.source_id {
                Some(id) => {
                    gleanit_crypto::hex_decode_fixed::<32>("source id", &id)
                        .map_err(|_| invalid())?;
                    id
                }
                None => gleanit_channels::inbox::new_source_id().map_err(|_| invalid())?,
            },
        };
        for other_key in state
            .kernel
            .spine()
            .store()
            .list_private_blob_keys_with_prefix(CONFIG_PREFIX)?
        {
            if other_key != key {
                let bytes = state
                    .kernel
                    .spine()
                    .store()
                    .get_private_blob(&other_key)?
                    .ok_or_else(invalid)?;
                if decode(&state, &other_key, &bytes)?.config.source_id == source_id {
                    return Err(invalid());
                }
            }
        }
        let source = StoredSource {
            name: input.name,
            config: crate::ingress_runtime::SourceConfig {
                source_id,
                identity: input.identity,
            },
            workspace_dir: input.workspace_dir,
            verifier_dag: input.verifier_dag,
            enabled: true,
            credential: input
                .credential
                .or_else(|| existing.and_then(|old| old.credential)),
            transport: input.transport,
        };
        save(&mut state, &source)?;
        Ok(source)
    }

    pub(crate) fn disable_ingress(&self, name: &str) -> Result<StoredSource> {
        let key = name_key(name)?;
        let mut state = self.state.lock().map_err(|_| invalid())?;
        let bytes = state
            .kernel
            .spine()
            .store()
            .get_private_blob(&key)?
            .ok_or_else(invalid)?;
        let mut source = decode(&state, &key, &bytes)?;
        source.enabled = false;
        save(&mut state, &source)?;
        Ok(source)
    }
}
