//! Public signed invitations and exact, device-signed local pairing intentions.
//! Root/key payloads live exclusively in the reviewed peer engine/journal.
use super::*;
use gleanit_crypto::{
    DevicePublicRecord, hex_decode_fixed, roster::RosterEntry, verify_ed25519_signature,
};
use gleanit_fabric::{
    metadata::{PairJoin, PairStart, PairingResponse, PairingScope, verify_invitation},
    peer_keys::KeyScope,
};
use serde::{Deserialize, Serialize};

#[derive(Clone, Serialize, Deserialize)]
#[serde(tag = "operation", rename_all = "snake_case", deny_unknown_fields)]
pub enum PairCommand {
    Start,
    Join {
        invitation: Box<Invitation>,
    },
    Status,
    Approve {
        fingerprint: String,
        passphrase: Option<String>,
    },
    Resume {
        passphrase: Option<String>,
    },
    Cancel,
    Revoke {
        device: gleanit_types::DeviceId,
        passphrase: Option<String>,
    },
}
impl std::fmt::Debug for PairCommand {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("PairCommand { [REDACTED] }")
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Invitation {
    pub deployment: Deployment,
    pub scope: PairingScope,
    pub start: PairStart,
    pub signature: String,
}

/// 未作废、未完成、未过期的发起意图可以复用，以便重复 `pair start` 只重印同一份邀请、
/// `pair approve` 仍能对上已记录在云端的 join。
fn reusable_offer(state: &str, direction: &Direction, expires_at: u64, now_ms: u64) -> bool {
    state != "cancelled"
        && state != "paired"
        && *direction == Direction::Offer
        && expires_at > now_ms
}

#[cfg(test)]
mod reuse_tests {
    use super::{Direction, reusable_offer};

    #[test]
    fn pending_offer_is_reused() {
        for state in ["invitation_ready", "approval_pending"] {
            assert!(
                reusable_offer(state, &Direction::Offer, 2_000, 1_000),
                "state={state}"
            );
        }
    }

    #[test]
    fn expired_finished_or_cancelled_offer_is_not_reused() {
        assert!(!reusable_offer(
            "invitation_ready",
            &Direction::Offer,
            1_000,
            1_000
        ));
        assert!(!reusable_offer(
            "cancelled",
            &Direction::Offer,
            2_000,
            1_000
        ));
        assert!(!reusable_offer("paired", &Direction::Offer, 2_000, 1_000));
        assert!(!reusable_offer(
            "join_pending",
            &Direction::Join,
            2_000,
            1_000
        ));
    }
}

impl Invitation {
    fn message(&self) -> Vec<u8> {
        serde_json::json!([
            "gleanit/pair-invitation/v1",
            self.deployment,
            self.scope,
            self.start
        ])
        .to_string()
        .into_bytes()
    }
    pub fn verify(&self) -> Result<()> {
        let config = self.deployment.config()?;
        if self.scope.authority_digest != config.authority_binding_digest() {
            return Err(error("invitation authority mismatch"));
        }
        let response = PairingResponse {
            start: self.start.clone(),
            join: None,
        };
        verify_invitation(
            &self.scope,
            &self.start,
            &response,
            crate::daemon::now_unix_ms(),
        )
        .map_err(metadata_error)?;
        verify_ed25519_signature(
            &self.start.device.ed25519_pubkey,
            &self.message(),
            &hex_decode_fixed::<64>("invitation signature", &self.signature)?,
        )
        .map_err(|_| error("invalid invitation signature"))
    }
    pub fn from_bytes(bytes: &[u8]) -> Result<Self> {
        if bytes.len() > 64 * 1024 {
            return Err(error("invitation too large"));
        }
        let invitation: Self =
            serde_json::from_slice(bytes).map_err(|_| error("invalid invitation"))?;
        invitation.verify()?;
        Ok(invitation)
    }
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairStatus {
    pub state: String,
    pub pairing_id: Option<String>,
    pub agent_id: Option<AgentId>,
    pub fingerprint: Option<String>,
    pub expires_at: Option<u64>,
    pub invitation: Option<Invitation>,
}
impl PairStatus {
    pub(crate) fn idle() -> Self {
        Self {
            state: "idle".into(),
            pairing_id: None,
            agent_id: None,
            fingerprint: None,
            expires_at: None,
            invitation: None,
        }
    }
}
#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum Direction {
    Offer,
    Join,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Intent {
    local_agent: AgentId,
    device: DevicePublicRecord,
    direction: Direction,
    invitation: Invitation,
    start_body: Vec<u8>,
    join_body: Option<Vec<u8>>,
    response: PairingResponse,
    independent_fingerprint: Option<String>,
    add: Option<RosterEntry>,
    add_body: Option<Vec<u8>>,
    approved_checkpoint: Option<Checkpoint>,
    approved_entries: Vec<RosterEntry>,
    state: String,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Saved {
    intent: Intent,
    signature: String,
}
impl Intent {
    fn delivered(&self, home: &std::path::Path) -> Result<bool> {
        let path = home.join(format!(
            "fabric/peer_deliveries/{}.json",
            self.invitation.scope.pairing_id
        ));
        let bytes = match fs::read(path) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
            Err(_) => return Err(error("delivery receipt unavailable")),
        };
        let ack: gleanit_fabric::peer_keys::PairAck =
            serde_json::from_slice(&bytes).map_err(|_| error("invalid delivery receipt"))?;
        let join = self
            .response
            .join
            .as_ref()
            .ok_or_else(|| error("delivery without join"))?;
        let scope = KeyScope {
            authority: self.invitation.scope.authority_digest,
            subject: self.invitation.scope.subject_hash,
            agent_id: self.invitation.scope.agent_id,
            checkpoint: self
                .approved_checkpoint
                .clone()
                .ok_or_else(|| error("delivery without approval"))?,
        };
        if ack.pairing_id != self.invitation.scope.pairing_id
            || ack.sender_device_id != join.device.device_id
            || ack.recipient_device_id != self.device.device_id
        {
            return Err(error("delivery device mismatch"));
        }
        ack.verify(&scope, &join.device.ed25519_pubkey)?;
        Ok(true)
    }
    fn view(&self) -> PairStatus {
        PairStatus {
            state: self.state.clone(),
            pairing_id: Some(self.invitation.scope.pairing_id.clone()),
            agent_id: Some(self.invitation.scope.agent_id),
            fingerprint: self
                .response
                .confirmation_fingerprint(&self.invitation.scope, crate::daemon::now_unix_ms())
                .ok(),
            expires_at: Some(self.invitation.start.expires_at),
            invitation: (self.direction == Direction::Offer).then(|| self.invitation.clone()),
        }
    }
    fn approved(&self) -> Result<crate::pair_adopt::ConfirmedPair> {
        crate::pair_adopt::ConfirmedPair::verify(
            crate::pair_adopt::PairApproval {
                scope: self.invitation.scope.clone(),
                invitation: self.invitation.start.clone(),
                response: self.response.clone(),
                fingerprint: self
                    .independent_fingerprint
                    .clone()
                    .ok_or_else(|| error("approval_required"))?,
                checkpoint: self
                    .approved_checkpoint
                    .clone()
                    .ok_or_else(|| error("approval_pending"))?,
                entries: self.approved_entries.clone(),
            },
            self.invitation.scope.authority_digest,
            self.invitation.scope.subject_hash,
            crate::daemon::now_unix_ms(),
        )
    }
}
impl Actor {
    pub(super) fn refresh_pair_view(&self) -> Result<()> {
        let pair = match self.load_intent()? {
            Some(intent) => {
                let mut view = intent.view();
                // The full transferable envelope is returned by Start, not by
                // every ordinary status probe.
                view.invitation = None;
                if intent.state != "paired"
                    && intent.state != "cancelled"
                    && intent.invitation.start.expires_at <= crate::daemon::now_unix_ms()
                {
                    view.state = "expired".into();
                }
                if !self.adoption.permits_normal_network() && self.agent != intent.local_agent {
                    view.state = "adoption_awaiting_pin".into();
                }
                Some(Box::new(view))
            }
            None => None,
        };
        self.status
            .lock()
            .map_err(|_| error("status unavailable"))?
            .pair = pair;
        Ok(())
    }
    fn intent_path(&self) -> PathBuf {
        self.home.join("fabric/pairing-operation.json")
    }
    fn load_intent(&self) -> Result<Option<Intent>> {
        let bytes = match fs::read(self.intent_path()) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(_) => return Err(error("pair state unavailable")),
        };
        self.decode_intent(&bytes).map(Some)
    }
    fn decode_intent(&self, bytes: &[u8]) -> Result<Intent> {
        let saved: Saved =
            serde_json::from_slice(bytes).map_err(|_| error("invalid pair state"))?;
        let message = serde_json::to_vec(&saved.intent).map_err(|_| error("invalid pair state"))?;
        verify_ed25519_signature(
            self.device.ed25519_public_key(),
            &message,
            &hex_decode_fixed::<64>("pair state signature", &saved.signature)?,
        )
        .map_err(|_| error("pair state integrity"))?;
        if saved.intent.device != self.device.public_record()
            || (saved.intent.local_agent != self.agent
                && saved.intent.invitation.scope.agent_id != self.agent)
        {
            return Err(error("pair identity changed"));
        }
        Ok(saved.intent)
    }
    fn save_intent(&self, intent: &Intent) -> Result<()> {
        let bytes = serde_json::to_vec(intent).map_err(|_| error("pair state encoding"))?;
        let saved = Saved {
            intent: intent.clone(),
            signature: hex_encode(&self.device.sign_bytes(&bytes)?),
        };
        let encoded = serde_json::to_vec(&saved).map_err(|_| error("pair state encoding"))?;
        crate::daemon::write_private_file_atomic(
            &self.home.join(format!(
                "fabric/pairings/{}.json",
                intent.invitation.scope.pairing_id
            )),
            &encoded,
        )?;
        crate::daemon::write_private_file_atomic(&self.intent_path(), &encoded)?;
        self.refresh_pair_view()
    }
    async fn pair_access(
        &self,
        invitation: Option<&Invitation>,
    ) -> Result<crate::account_session::AccountAccess> {
        let session = self
            .session
            .as_ref()
            .ok_or_else(|| error("auth_required"))?;
        if let Some(invitation) = invitation {
            invitation.verify()?;
            let profile = session.profile();
            if profile.config != invitation.deployment.config()?
                || profile.custom_ca_der != invitation.deployment.ca_der
            {
                return Err(error(
                    "invitation deployment differs from the selected profile",
                ));
            }
        }
        let access = session.access().await.map_err(session_error)?;
        if invitation.is_some_and(|i| {
            i.scope.authority_digest != access.authority()
                || i.scope.subject_hash != access.subject_hash()
        }) {
            return Err(error("pair authority or owner mismatch"));
        }
        Ok(access)
    }
    fn pair_client(&self) -> Result<MetadataClient> {
        let profile = self
            .session
            .as_ref()
            .ok_or_else(|| error("auth_required"))?
            .profile();
        MetadataClient::new(&profile.config, profile.custom_ca_der.as_deref())
            .map_err(metadata_error)
    }
    async fn pair_response(&self, intent: &Intent) -> Result<PairingResponse> {
        let mut access = self.pair_access(Some(&intent.invitation)).await?;
        let client = self.pair_client()?;
        let result = client
            .pairing(
                &borrowed(&access),
                &intent.invitation.scope,
                crate::daemon::now_unix_ms(),
            )
            .await;
        let response = match result {
            Err(MetadataError::AuthRequired) => {
                access = self
                    .session
                    .as_ref()
                    .ok_or_else(|| error("auth_required"))?
                    .refresh_rejected(access.generation())
                    .await
                    .map_err(session_error)?;
                client
                    .pairing(
                        &borrowed(&access),
                        &intent.invitation.scope,
                        crate::daemon::now_unix_ms(),
                    )
                    .await
                    .map_err(metadata_error)?
            }
            other => other.map_err(metadata_error)?,
        };
        verify_invitation(
            &intent.invitation.scope,
            &intent.invitation.start,
            &response,
            crate::daemon::now_unix_ms(),
        )
        .map_err(metadata_error)?;
        if let Some(body) = &intent.join_body {
            let join: PairJoin =
                serde_json::from_slice(body).map_err(|_| error("join intent integrity"))?;
            if response.join.as_ref() != Some(&join) {
                return Err(error("submitted device was replaced"));
            }
        }
        Ok(response)
    }
    pub(super) async fn pair_command(&mut self, command: PairCommand) -> Result<Reply> {
        match command {
            PairCommand::Start => Box::pin(self.pair_start()).await,
            PairCommand::Join { invitation } => Box::pin(self.pair_join(*invitation)).await,
            PairCommand::Status => Box::pin(self.pair_status()).await,
            PairCommand::Approve {
                fingerprint,
                passphrase,
            } => Box::pin(self.pair_approve(fingerprint, passphrase)).await,
            PairCommand::Resume { passphrase } => Box::pin(self.pair_resume(passphrase)).await,
            PairCommand::Revoke { device, passphrase } => {
                Box::pin(self.revoke_peer(device, passphrase)).await
            }
            PairCommand::Cancel => {
                let mut intent = self.load_intent()?.ok_or_else(|| error("no pairing"))?;
                if let Some(network) = &mut self.network {
                    network.stop_pairing();
                    if let Some(engine) = &network.engine {
                        engine.revoke_pairing(
                            &network.direct.node,
                            &intent.invitation.scope.pairing_id,
                        )?;
                    } else {
                        network
                            .direct
                            .node
                            .revoke_pairing_permit(&intent.invitation.scope.pairing_id)?;
                    }
                }
                intent.state = "cancelled".into();
                self.save_intent(&intent)?;
                Ok(Reply::Pair(Box::new(intent.view())))
            }
        }
    }
    async fn pair_start(&mut self) -> Result<Reply> {
        Box::pin(self.pair_start_with(true)).await
    }

    async fn pair_start_with(&mut self, reuse: bool) -> Result<Reply> {
        self.reconcile(None, false).await?;
        let access = self.pair_access(None).await?;
        let registry = self
            .registry
            .as_ref()
            .ok_or_else(|| error("pairing_required"))?;
        registry.update_access(access.metadata(), access.access_token())?;
        let snapshot = registry.refresh_roster().await?;
        if snapshot.membership != LocalMembership::Active {
            return Err(error("not an active member"));
        }
        let mut intent = if reuse
            && let Some(saved) = self.load_intent()?
            && reusable_offer(
                &saved.state,
                &saved.direction,
                saved.invitation.start.expires_at,
                crate::daemon::now_unix_ms(),
            )
            && !saved.delivered(&self.home)?
        {
            saved
        } else {
            let profile = self
                .session
                .as_ref()
                .ok_or_else(|| error("auth_required"))?
                .profile();
            let mut nonce = [0; 32];
            OsRng.fill_bytes(&mut nonce);
            let scope = PairingScope::new(
                access.authority(),
                access.subject_hash(),
                self.agent,
                hex_encode(&nonce),
            )
            .map_err(metadata_error)?;
            let network = self
                .network
                .as_ref()
                .ok_or_else(|| error("waiting_direct"))?;
            // 后台程序刚启动时，协调任务的首次探测可能还没有结果。
            network
                .direct
                .node
                .probe_public(profile.config.stun_servers())
                .await;
            let now = crate::daemon::now_unix_ms();
            let start = PairStart::new(
                &scope,
                &self.device,
                &self.root,
                &snapshot.verified.checkpoint,
                &snapshot.entries,
                now,
                now + 600_000,
                network.candidates(),
                now,
            )
            .map_err(metadata_error)?;
            let mut invitation = Invitation {
                deployment: Deployment::from_profile(&profile),
                scope,
                start: start.clone(),
                signature: String::new(),
            };
            invitation.signature = hex_encode(&self.device.sign_bytes(&invitation.message())?);
            Intent {
                local_agent: self.agent,
                device: self.device.public_record(),
                direction: Direction::Offer,
                start_body: start.to_bytes().map_err(metadata_error)?,
                invitation,
                join_body: None,
                response: PairingResponse { start, join: None },
                independent_fingerprint: None,
                add: None,
                add_body: None,
                approved_checkpoint: None,
                approved_entries: vec![],
                state: "invitation_pending".into(),
            }
        };
        self.save_intent(&intent)?;
        let client = self.pair_client()?;
        let response = match client
            .start_pairing(
                &borrowed(&access),
                &intent.invitation.scope,
                &intent.start_body,
                crate::daemon::now_unix_ms(),
            )
            .await
        {
            Ok(response) => response,
            // 云端为同一条邀请记下了不同的 start，本机旧邀请再也对不上。作废旧意图后
            // 开一条全新邀请，一次为限；复用路径之外再冲突就直接报给用户。
            Err(MetadataError::Conflict) if reuse => {
                intent.state = "cancelled".into();
                self.save_intent(&intent)?;
                return Box::pin(self.pair_start_with(false)).await;
            }
            Err(e) => return Err(metadata_error(e)),
        };
        verify_invitation(
            &intent.invitation.scope,
            &intent.invitation.start,
            &response,
            crate::daemon::now_unix_ms(),
        )
        .map_err(metadata_error)?;
        intent.response = response;
        intent.state = "invitation_ready".into();
        self.save_intent(&intent)?;
        Ok(Reply::Pair(Box::new(intent.view())))
    }
    async fn pair_join(&mut self, invitation: Invitation) -> Result<Reply> {
        invitation.verify()?;
        let access = self.pair_access(Some(&invitation)).await?;
        if self.agent == invitation.scope.agent_id {
            return Err(error("already using this Agent"));
        }
        if self.network.is_none() {
            self.network = Some(node::Network::bind(self, None).await?);
        }
        let mut intent = if let Some(saved) = self.load_intent()?
            && saved.state != "cancelled"
        {
            if saved.direction != Direction::Join || saved.invitation != invitation {
                return Err(error("different pairing already pending"));
            }
            saved
        } else {
            // 还没入册的设备没有协调任务替它探测，公网地址要在登记前自己问到。
            let network = self
                .network
                .as_ref()
                .ok_or_else(|| error("waiting_direct"))?;
            network
                .direct
                .node
                .probe_public(&invitation.deployment.stun_servers)
                .await;
            let join = PairJoin::new(
                &invitation.scope,
                &self.device,
                &invitation.start,
                crate::daemon::now_unix_ms(),
                network.candidates(),
                crate::daemon::now_unix_ms(),
            )
            .map_err(metadata_error)?;
            Intent {
                local_agent: self.agent,
                device: self.device.public_record(),
                direction: Direction::Join,
                start_body: invitation.start.to_bytes().map_err(metadata_error)?,
                join_body: Some(join.to_bytes().map_err(metadata_error)?),
                response: PairingResponse {
                    start: invitation.start.clone(),
                    join: Some(join),
                },
                invitation,
                independent_fingerprint: None,
                add: None,
                add_body: None,
                approved_checkpoint: None,
                approved_entries: vec![],
                state: "join_pending".into(),
            }
        };
        self.save_intent(&intent)?;
        let response = self
            .pair_client()?
            .join_pairing(
                &borrowed(&access),
                &intent.invitation.scope,
                intent
                    .join_body
                    .as_deref()
                    .ok_or_else(|| error("join intent missing"))?,
                crate::daemon::now_unix_ms(),
            )
            .await
            .map_err(|e| match e {
                MetadataError::Conflict => error(
                    "这条邀请无法接受这台设备（已被其它设备 join、已过期，或两台设备时钟相差超过 2 秒）；\
                     请发起端执行 glit pair cancel 后重新 glit pair start，确认两台设备时间准确，\
                     再把新邀请文件交给这台设备",
                ),
                other => metadata_error(other),
            })?;
        verify_invitation(
            &intent.invitation.scope,
            &intent.invitation.start,
            &response,
            crate::daemon::now_unix_ms(),
        )
        .map_err(metadata_error)?;
        if response.join != intent.response.join {
            return Err(error("joined device changed"));
        }
        intent.response = response;
        intent.state = "approval_pending".into();
        self.save_intent(&intent)?;
        self.install_receiver(&intent, intent.invitation.start.checkpoint.clone(), None)?;
        Ok(Reply::Pair(Box::new(intent.view())))
    }
    fn install_receiver(
        &mut self,
        intent: &Intent,
        checkpoint: Checkpoint,
        entries: Option<&[RosterEntry]>,
    ) -> Result<()> {
        let network = self
            .network
            .as_mut()
            .ok_or_else(|| error("waiting_direct"))?;
        network.keep_open_for_pairing(
            node::address(
                &hex_encode(&intent.invitation.start.device.ed25519_pubkey),
                &intent.invitation.start.candidates,
            )?,
            intent.invitation.start.expires_at,
        );
        let scope = KeyScope {
            authority: intent.invitation.scope.authority_digest,
            subject: intent.invitation.scope.subject_hash,
            agent_id: intent.invitation.scope.agent_id,
            checkpoint,
        };
        crate::fabric::peer_engine::install_pair_receiver(&network.direct.node, scope.clone())?;
        crate::fabric::peer_engine::PeerEngine::permit(
            &network.direct.node,
            &scope,
            &intent.invitation.scope.pairing_id,
            intent.invitation.start.device.clone(),
            intent.invitation.start.expires_at,
        )?;
        if let Some(entries) = entries {
            network.direct.node.install_pairing_checkpoint(
                &intent.invitation.scope.pairing_id,
                hex_decode_fixed("root", &intent.invitation.start.root_key_hex)?,
                &intent.invitation.start.checkpoint,
                entries,
            )?;
        }
        Ok(())
    }
    async fn pair_status(&mut self) -> Result<Reply> {
        let Some(mut intent) = self.load_intent()? else {
            return Ok(Reply::Pair(Box::new(PairStatus {
                state: "idle".into(),
                pairing_id: None,
                agent_id: None,
                fingerprint: None,
                expires_at: None,
                invitation: None,
            })));
        };
        if intent.state != "cancelled"
            && intent.invitation.start.expires_at > crate::daemon::now_unix_ms()
        {
            intent.response = self.pair_response(&intent).await?;
            if intent.response.join.is_some() && intent.state == "invitation_ready" {
                intent.state = "approval_pending".into();
            }
            if intent.direction == Direction::Offer && intent.delivered(&self.home)? {
                intent.state = "paired".into();
            }
            self.save_intent(&intent)?;
        } else if intent.state != "cancelled" {
            intent.state = "expired".into();
        }
        Ok(Reply::Pair(Box::new(intent.view())))
    }

    async fn pair_approve(
        &mut self,
        fingerprint: String,
        passphrase: Option<String>,
    ) -> Result<Reply> {
        let mut intent = self.load_intent()?.ok_or_else(|| error("no pairing"))?;
        if intent.direction != Direction::Offer || intent.state == "cancelled" {
            return Err(error("not an offered pairing"));
        }
        intent.response = self.pair_response(&intent).await?;
        intent
            .response
            .verify_confirmation(
                &intent.invitation.scope,
                &fingerprint,
                crate::daemon::now_unix_ms(),
            )
            .map_err(metadata_error)?;
        if intent
            .independent_fingerprint
            .as_ref()
            .is_some_and(|old| old != &fingerprint)
        {
            return Err(error("approval fingerprint changed"));
        }
        intent.independent_fingerprint = Some(fingerprint);
        self.save_intent(&intent)?;
        self.reconcile(None, false).await?;
        let access = self.pair_access(Some(&intent.invitation)).await?;
        let registry = self
            .registry
            .clone()
            .ok_or_else(|| error("registry unavailable"))?;
        registry.update_access(access.metadata(), access.access_token())?;
        let mut snapshot = registry.refresh_roster().await?;
        let join = intent
            .response
            .join
            .as_ref()
            .ok_or_else(|| error("approval_pending"))?
            .clone();
        let peer = node::address(&hex_encode(&join.device.ed25519_pubkey), &join.candidates)?;
        self.network
            .as_mut()
            .ok_or_else(|| error("waiting_direct"))?
            .keep_open_for_pairing(peer.clone(), intent.invitation.start.expires_at);
        if intent.add.is_none() {
            if snapshot.verified.checkpoint != intent.invitation.start.checkpoint {
                return Err(error("checkpoint_conflict"));
            }
            let network = self
                .network
                .as_ref()
                .ok_or_else(|| error("waiting_direct"))?;
            let scope = KeyScope {
                authority: access.authority(),
                subject: access.subject_hash(),
                agent_id: self.agent,
                checkpoint: snapshot.verified.checkpoint.clone(),
            };
            network
                .direct
                .node
                .revoke_pairing_permit(&intent.invitation.scope.pairing_id)?;
            crate::fabric::peer_engine::PeerEngine::permit(
                &network.direct.node,
                &scope,
                &intent.invitation.scope.pairing_id,
                join.device.clone(),
                intent.invitation.start.expires_at,
            )?;
            if !reach(&network.direct.node, &peer, &join.device).await {
                intent.state = "waiting_direct".into();
                self.save_intent(&intent)?;
                return Ok(Reply::Pair(Box::new(intent.view())));
            }
            // 名册快照只有 20 秒有效，等直连可能已经用完；写入前重新读一次。
            snapshot = registry.refresh_roster().await?;
            if snapshot.verified.checkpoint != intent.invitation.start.checkpoint {
                return Err(error("checkpoint_conflict"));
            }
            let core = self.core.upgrade().ok_or_else(|| error("stopped"))?;
            let root = core.account_root(passphrase.as_deref())?;
            let add = core.sign_account_add(&access, &snapshot, &join.device, &root)?;
            intent.add_body = Some(serde_json::to_vec(&add).map_err(|_| error("Add encoding"))?);
            intent.add = Some(add);
            intent.state = "add_pending".into();
            self.save_intent(&intent)?;
        }
        let add = intent
            .add
            .as_ref()
            .ok_or_else(|| error("Add intent missing"))?;
        let index = usize::try_from(add.height.saturating_sub(1))
            .map_err(|_| error("invalid Add height"))?;
        if snapshot.entries.get(index) != Some(add) {
            if snapshot.verified.checkpoint.height + 1 != add.height
                || snapshot.verified.checkpoint.tip != add.parent
            {
                return Err(error("checkpoint_conflict"));
            }
            // Original body only. A 401 rotates this request's generation but
            // never implicitly retries this mutation.
            let sent = registry
                .append_exact(
                    intent
                        .add_body
                        .as_deref()
                        .ok_or_else(|| error("Add intent missing"))?,
                )
                .await;
            if matches!(&sent, Err(GleanItError::CredentialRejected { .. })) {
                let _ = self
                    .session
                    .as_ref()
                    .ok_or_else(|| error("auth_required"))?
                    .refresh_rejected(access.generation())
                    .await
                    .map_err(session_error)?;
            }
            sent?;
            snapshot = registry.refresh_roster().await?;
            if snapshot.entries.get(index) != Some(add) {
                return Err(error("Add not confirmed in complete chain"));
            }
        }
        let core = self.core.upgrade().ok_or_else(|| error("stopped"))?;
        core.install_account_roster(&access, &snapshot, Some(&join.device), None)?;
        if intent.approved_checkpoint.is_none() {
            intent.approved_checkpoint = Some(snapshot.verified.checkpoint.clone());
            intent.approved_entries = snapshot.entries.to_vec();
        }
        intent.state = "add_confirmed".into();
        self.save_intent(&intent)?;
        let mut network = self.network.take().ok_or_else(|| error("waiting_direct"))?;
        let scope = self.scope(access.authority(), access.subject_hash(), &snapshot);
        let refreshed = network.refresh(self, scope, registry, &snapshot);
        self.network = Some(network);
        refreshed?;
        let network = self
            .network
            .as_ref()
            .ok_or_else(|| error("waiting_direct"))?;
        let engine = network
            .engine
            .as_ref()
            .ok_or_else(|| error("peer engine unavailable"))?;
        let installed = (
            intent.invitation.scope.pairing_id.clone(),
            snapshot.verified.checkpoint.clone(),
        );
        if self.pair_installed.get(&installed.0) != Some(&installed.1) {
            let saved_root = self.home.join(format!(
                "fabric/prepared_peer_roots/{}.json",
                intent.invitation.scope.pairing_id
            ));
            if saved_root
                .try_exists()
                .map_err(|_| error("root state unavailable"))?
            {
                engine.restore_root(
                    &intent.invitation.scope.pairing_id,
                    join.device.clone(),
                    intent
                        .approved_checkpoint
                        .clone()
                        .ok_or_else(|| error("approval missing"))?,
                )?;
            } else {
                let root = core.account_root(passphrase.as_deref())?;
                engine.prepare_root(
                    &intent.invitation.scope.pairing_id,
                    join.device.clone(),
                    intent.invitation.start.expires_at,
                    &root,
                )?;
            }
            let scope = KeyScope {
                authority: access.authority(),
                subject: access.subject_hash(),
                agent_id: self.agent,
                checkpoint: snapshot.verified.checkpoint.clone(),
            };
            network
                .direct
                .node
                .revoke_pairing_permit(&intent.invitation.scope.pairing_id)?;
            crate::fabric::peer_engine::PeerEngine::permit(
                &network.direct.node,
                &scope,
                &intent.invitation.scope.pairing_id,
                join.device,
                intent.invitation.start.expires_at,
            )?;
            network.direct.node.install_pairing_checkpoint(
                &intent.invitation.scope.pairing_id,
                self.root,
                &intent.invitation.start.checkpoint,
                &snapshot.entries,
            )?;
            self.pair_installed.insert(installed.0, installed.1);
        }
        intent.state = "approved".into();
        self.save_intent(&intent)?;
        Ok(Reply::Pair(Box::new(intent.view())))
    }

    pub(super) async fn restore_receiver(&mut self) -> Result<()> {
        let Some(intent) = self.load_intent()? else {
            return Ok(());
        };
        if intent.direction != Direction::Join
            || intent.state == "cancelled"
            || intent.invitation.start.expires_at <= crate::daemon::now_unix_ms()
            || self.agent != intent.local_agent
        {
            return Ok(());
        }
        let _ = self.pair_access(Some(&intent.invitation)).await?;
        if self.network.is_none() {
            self.network = Some(node::Network::bind(self, None).await?);
        }
        let checkpoint = intent
            .approved_checkpoint
            .clone()
            .unwrap_or_else(|| intent.invitation.start.checkpoint.clone());
        let installed = (
            intent.invitation.scope.pairing_id.clone(),
            checkpoint.clone(),
        );
        if self.pair_installed.get(&installed.0) != Some(&installed.1) {
            self.install_receiver(
                &intent,
                checkpoint,
                intent
                    .approved_checkpoint
                    .as_ref()
                    .map(|_| intent.approved_entries.as_slice()),
            )?;
            self.pair_installed.insert(installed.0, installed.1);
        }
        Ok(())
    }
    pub(super) async fn restore_offer(
        &mut self,
        snapshot: &gleanit_fabric::registry_witness::RegistrySnapshot,
    ) -> Result<()> {
        let entries = match fs::read_dir(self.home.join("fabric/pairings")) {
            Ok(entries) => entries,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(_) => return Err(error("pair archive unavailable")),
        };
        for entry in entries {
            let entry = entry.map_err(|_| error("pair archive unavailable"))?;
            let bytes = fs::read(entry.path()).map_err(|_| error("pair archive unavailable"))?;
            let intent = self.decode_intent(&bytes)?;
            self.restore_one_offer(&intent, snapshot)?;
        }
        Ok(())
    }
    fn restore_one_offer(
        &mut self,
        intent: &Intent,
        snapshot: &gleanit_fabric::registry_witness::RegistrySnapshot,
    ) -> Result<()> {
        if intent.direction != Direction::Offer
            || intent.state == "cancelled"
            || intent.invitation.start.expires_at <= crate::daemon::now_unix_ms()
        {
            return Ok(());
        }
        let Some(original) = intent.approved_checkpoint.clone() else {
            return Ok(());
        };
        let installed = (
            intent.invitation.scope.pairing_id.clone(),
            snapshot.verified.checkpoint.clone(),
        );
        if self.pair_installed.get(&installed.0) == Some(&installed.1) {
            return Ok(());
        }
        let path = self.home.join(format!(
            "fabric/prepared_peer_roots/{}.json",
            intent.invitation.scope.pairing_id
        ));
        if !path
            .try_exists()
            .map_err(|_| error("root state unavailable"))?
        {
            return Ok(());
        }
        let join = intent
            .response
            .join
            .as_ref()
            .ok_or_else(|| error("approval join missing"))?;
        if !snapshot
            .verified
            .active
            .get(&join.device.device_id)
            .is_some_and(|member| {
                member.ed25519_pubkey == join.device.ed25519_pubkey
                    && member.xwing_pubkey_blake3.as_bytes()
                        == blake3::hash(&join.device.xwing_pubkey).as_bytes()
            })
        {
            self.pair_installed
                .remove(&intent.invitation.scope.pairing_id);
            return Ok(());
        }
        let network = self
            .network
            .as_ref()
            .ok_or_else(|| error("waiting_direct"))?;
        let engine = network
            .engine
            .as_ref()
            .ok_or_else(|| error("peer engine unavailable"))?;
        engine.restore_root(
            &intent.invitation.scope.pairing_id,
            join.device.clone(),
            original,
        )?;
        let scope = KeyScope {
            authority: intent.invitation.scope.authority_digest,
            subject: intent.invitation.scope.subject_hash,
            agent_id: self.agent,
            checkpoint: snapshot.verified.checkpoint.clone(),
        };
        network
            .direct
            .node
            .revoke_pairing_permit(&intent.invitation.scope.pairing_id)?;
        crate::fabric::peer_engine::PeerEngine::permit(
            &network.direct.node,
            &scope,
            &intent.invitation.scope.pairing_id,
            join.device.clone(),
            intent.invitation.start.expires_at,
        )?;
        network.direct.node.install_pairing_checkpoint(
            &intent.invitation.scope.pairing_id,
            self.root,
            &intent.invitation.start.checkpoint,
            &snapshot.entries,
        )?;
        self.pair_installed.insert(installed.0, installed.1);
        Ok(())
    }

    async fn pair_resume(&mut self, passphrase: Option<String>) -> Result<Reply> {
        let mut intent = self.load_intent()?.ok_or_else(|| error("no pairing"))?;
        if intent.state == "cancelled" {
            return Err(error("pairing cancelled"));
        }
        if intent.state == "paired"
            && intent.direction == Direction::Join
            && matches!(crate::pair_adopt::adoption_gate(&self.home)?, crate::pair_adopt::AdoptionGate::Committed(status) if status.phase == crate::pair_adopt::AdoptionPhase::Acked)
        {
            return Ok(Reply::Pair(Box::new(intent.view())));
        }
        if intent.direction == Direction::Offer {
            return self
                .pair_approve(
                    intent
                        .independent_fingerprint
                        .clone()
                        .ok_or_else(|| error("approval_required"))?,
                    passphrase,
                )
                .await;
        }
        self.operation.resume()?;
        if self.agent != intent.local_agent {
            Box::pin(self.reconcile(None, true)).await?;
            return self.ack_pair(intent).await;
        }
        if !matches!(
            crate::pair_adopt::adoption_gate(&self.home)?,
            crate::pair_adopt::AdoptionGate::NoAdoption
        ) {
            intent.state = "adoption_prepared".into();
            self.save_intent(&intent)?;
            return Ok(Reply::Pair(Box::new(intent.view())));
        }
        // 加入请求还没送到云端：原样再发一次。
        if intent.state == "join_pending" {
            return self.pair_join(intent.invitation).await;
        }
        intent.response = self.pair_response(&intent).await?;
        let access = self.pair_access(Some(&intent.invitation)).await?;
        let profile = self
            .session
            .as_ref()
            .ok_or_else(|| error("auth_required"))?
            .profile();
        let root =
            hex_decode_fixed::<32>("invitation root", &intent.invitation.start.root_key_hex)?;
        let witness = RegistryWitness::with_ca(
            &profile.config,
            access.subject_hash(),
            intent.invitation.scope.agent_id,
            self.device.clone(),
            root,
            1,
            Some(access.access_token().into()),
            Arc::new(PairPins {
                subject: access.subject_hash(),
                agent: intent.invitation.scope.agent_id,
                root,
                checkpoint: Mutex::new(
                    intent
                        .approved_checkpoint
                        .clone()
                        .unwrap_or_else(|| intent.invitation.start.checkpoint.clone()),
                ),
            }),
            profile.custom_ca_der.as_deref(),
        )?;
        witness.update_access(access.metadata(), access.access_token())?;
        let snapshot = witness.refresh_roster().await?;
        if snapshot.membership != LocalMembership::Active {
            intent.state = if snapshot.membership == LocalMembership::Revoked {
                "revoked"
            } else {
                "approval_pending"
            }
            .into();
            self.save_intent(&intent)?;
            return Ok(Reply::Pair(Box::new(intent.view())));
        }
        // The receiver knows the independently delivered signed Start and its
        // own exact signed Join; the other device explicitly approves this F.
        intent.independent_fingerprint = Some(
            intent
                .response
                .confirmation_fingerprint(&intent.invitation.scope, crate::daemon::now_unix_ms())
                .map_err(metadata_error)?,
        );
        intent.approved_checkpoint = Some(snapshot.verified.checkpoint.clone());
        intent.approved_entries = snapshot.entries.to_vec();
        intent.state = "waiting_direct".into();
        self.save_intent(&intent)?;
        self.restore_receiver().await?;
        let pair = intent.approved()?;
        let network = self
            .network
            .as_ref()
            .ok_or_else(|| error("waiting_direct"))?;
        let peer = node::address(
            &hex_encode(&intent.invitation.start.device.ed25519_pubkey),
            &intent.invitation.start.candidates,
        )?;
        if !reach(&network.direct.node, &peer, &intent.invitation.start.device).await {
            return Ok(Reply::Pair(Box::new(intent.view())));
        }
        let received = match tokio::time::timeout(
            TRANSFER_WAIT,
            Box::pin(crate::fabric::peer_engine::receive_pair(
                &network.direct.node,
                peer,
                &pair,
            )),
        )
        .await
        {
            Ok(Ok(received)) => received,
            Ok(Err(e)) => return Err(e),
            Err(_) => return Ok(Reply::Pair(Box::new(intent.view()))),
        };
        crate::pair_adopt::prepare_adoption(&self.home, &pair, received.materials)?;
        drop(received.root_channel);
        intent.state = "adoption_prepared".into();
        self.save_intent(&intent)?;
        Ok(Reply::Pair(Box::new(intent.view())))
    }
    async fn ack_pair(&mut self, mut intent: Intent) -> Result<Reply> {
        use gleanit_fabric::peer_keys::{KeyKind, KeyRequest};
        if !self.adoption.permits_normal_network() {
            return Err(error("adoption_awaiting_pin"));
        }
        let pair = intent.approved()?;
        // Reconcile has reopened the account's checked Registry. Use its full
        // current history for the reconnect scope; keep the original approval,
        // recipient ciphertext and expiry unchanged for the ACK-only helper.
        let snapshot = self
            .registry
            .as_ref()
            .ok_or_else(|| error("registry unavailable"))?
            .refresh_roster()
            .await?;
        let mut scope = pair.scope();
        scope.checkpoint = snapshot.verified.checkpoint.clone();
        let network = self
            .network
            .as_ref()
            .ok_or_else(|| error("waiting_direct"))?;
        network
            .direct
            .node
            .revoke_pairing_permit(&intent.invitation.scope.pairing_id)?;
        crate::fabric::peer_engine::PeerEngine::permit(
            &network.direct.node,
            &scope,
            pair.pairing_id(),
            pair.sender().clone(),
            pair.expires_at_ms(),
        )?;
        network.direct.node.install_pairing_checkpoint(
            pair.pairing_id(),
            self.root,
            &intent.invitation.start.checkpoint,
            &snapshot.entries,
        )?;
        let peer = node::address(
            &hex_encode(&pair.sender().ed25519_pubkey),
            &intent.invitation.start.candidates,
        )?;
        if !reach(&network.direct.node, &peer, pair.sender()).await {
            intent.state = "ack_pending".into();
            self.save_intent(&intent)?;
            return Ok(Reply::Pair(Box::new(intent.view())));
        }
        let future = async {
            let mut channel = network.direct.node.open_peer_keys(peer).await?;
            let root = channel
                .request(KeyRequest {
                    kind: KeyKind::PairRoot,
                    pairing_id: Some(pair.pairing_id().into()),
                    agent_id: self.agent,
                    sender_device_id: self.device.device_id(),
                    recipient_device_id: pair.sender().device_id,
                    checkpoint: scope.checkpoint,
                    snapshot_id: None,
                    page_index: 0,
                    cursor: None,
                    limit: 1,
                })
                .await?;
            crate::pair_adopt::acknowledge_adoption_with_history(
                &self.home,
                self.session
                    .as_ref()
                    .ok_or_else(|| error("auth_required"))?,
                &mut channel,
                &root,
                &snapshot.entries,
            )
            .await?;
            Ok::<(), GleanItError>(())
        };
        match tokio::time::timeout(TRANSFER_WAIT, future).await {
            Ok(Ok(())) => intent.state = "paired".into(),
            Ok(Err(e)) => return Err(e),
            Err(_) => intent.state = "ack_pending".into(),
        }
        self.save_intent(&intent)?;
        Ok(Reply::Pair(Box::new(intent.view())))
    }
}

/// 等直连接通的时限：够走完一轮会合（10 秒时隙）和握手。
const REACH_WAIT: Duration = Duration::from_secs(20);
/// 接通之后交付钥匙的时限。要来回二十趟左右，跨洲线路上一趟就要几百毫秒。
const TRANSFER_WAIT: Duration = Duration::from_secs(30);

/// 反复拨到直连接通为止；时限内没接通返回 `false`。两端打通的先后不一，第一次拨不通很常见。
async fn reach(
    node: &gleanit_fabric::FabricNode,
    peer: &gleanit_fabric::EndpointAddr,
    device: &DevicePublicRecord,
) -> bool {
    tokio::time::timeout(REACH_WAIT, async {
        while crate::fabric::peer_engine::prove_pair_direct(node, peer.clone(), device)
            .await
            .is_err()
        {
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
    })
    .await
    .is_ok()
}

/// Pending out-of-band trust exists only for the restricted pairing read. It is
/// never installed in AccountPinStore and cannot authorize ordinary data.
struct PairPins {
    subject: [u8; 32],
    agent: AgentId,
    root: [u8; 32],
    checkpoint: Mutex<Checkpoint>,
}
impl RegistryPinStore for PairPins {
    fn load(&self, subject: &[u8; 32], agent: AgentId) -> Result<([u8; 32], Checkpoint)> {
        if subject != &self.subject || agent != self.agent {
            return Err(error("pair pin binding"));
        }
        Ok((
            self.root,
            self.checkpoint
                .lock()
                .map_err(|_| error("pair pin unavailable"))?
                .clone(),
        ))
    }
    fn advance(
        &self,
        subject: &[u8; 32],
        agent: AgentId,
        root: &[u8; 32],
        old: &Checkpoint,
        new: &Checkpoint,
    ) -> Result<()> {
        if self.load(subject, agent)?.0 != *root
            || new.height < old.height
            || (new.height == old.height && new != old)
        {
            return Err(error("pair pin rollback"));
        }
        let mut current = self
            .checkpoint
            .lock()
            .map_err(|_| error("pair pin unavailable"))?;
        if *current != *old {
            return Err(error("pair pin changed"));
        }
        *current = new.clone();
        Ok(())
    }
}
