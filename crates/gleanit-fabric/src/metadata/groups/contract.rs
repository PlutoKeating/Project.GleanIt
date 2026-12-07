use super::*;

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(remote = "Self", deny_unknown_fields)]
pub struct GroupTarget {
    pub owner: String,
    pub agent: String,
    pub root: String,
    pub device: String,
    pub key: String,
    pub keypackage_digest: String,
}
impl GroupTarget {
    fn validate(&self) -> R<()> {
        GroupAuthor {
            owner: self.owner.clone(),
            agent: self.agent.clone(),
            root: self.root.clone(),
            device: self.device.clone(),
            key: self.key.clone(),
        }
        .validate()?;
        hex::<32>(&self.keypackage_digest)?;
        Ok(())
    }
}
#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(remote = "Self", rename_all = "snake_case")]
pub enum InviteRole {
    Member,
    Steward,
}
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    remote = "Self",
    tag = "action",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum GroupAction {
    Create {
        keypackage_digest: String,
    },
    Invite {
        target: GroupTarget,
        role: InviteRole,
        expires_at: u64,
    },
    Activate {
        invite_id: String,
        admission_seq: u64,
    },
    AddDevice {
        keypackage_digest: String,
    },
    RemoveAgent {
        target_agent: String,
    },
    RevokeSteward {
        target_agent: String,
    },
    Leave,
    RevokeDevice {
        target_device: String,
    },
    CancelInvite {
        invite_id: String,
    },
}
impl GroupAction {
    fn validate(&self) -> R<()> {
        match self {
            Self::Create { keypackage_digest } | Self::AddDevice { keypackage_digest } => {
                hex::<32>(keypackage_digest)?;
            }
            Self::Invite {
                target, expires_at, ..
            } => {
                target.validate()?;
                uint(*expires_at)?;
            }
            Self::Activate {
                invite_id,
                admission_seq,
            } => {
                uuid(invite_id)?;
                positive(*admission_seq)?;
            }
            Self::RemoveAgent { target_agent } | Self::RevokeSteward { target_agent } => {
                uuid(target_agent)?
            }
            Self::RevokeDevice { target_device } => uuid(target_device)?,
            Self::CancelInvite { invite_id } => uuid(invite_id)?,
            Self::Leave => (),
        }
        Ok(())
    }
    fn projection(&self) -> (&'static str, Value) {
        match self {
            Self::Create { keypackage_digest } => ("create", json!([keypackage_digest])),
            Self::AddDevice { keypackage_digest } => ("add_device", json!([keypackage_digest])),
            Self::Invite {
                target: t,
                role,
                expires_at,
            } => (
                "invite",
                json!([
                    [
                        t.owner,
                        t.agent,
                        t.root,
                        t.device,
                        t.key,
                        t.keypackage_digest
                    ],
                    role,
                    expires_at
                ]),
            ),
            Self::Activate {
                invite_id,
                admission_seq,
            } => ("activate", json!([invite_id, admission_seq])),
            Self::RemoveAgent { target_agent } => ("remove_agent", json!([target_agent])),
            Self::RevokeSteward { target_agent } => ("revoke_steward", json!([target_agent])),
            Self::Leave => ("leave", json!([])),
            Self::RevokeDevice { target_device } => ("revoke_device", json!([target_device])),
            Self::CancelInvite { invite_id } => ("cancel_invite", json!([invite_id])),
        }
    }
}
#[derive(Clone, PartialEq, Eq, Serialize)]
pub struct GroupIntent {
    pub room: String,
    pub operation_id: String,
    pub author_agent: String,
    pub author_device: String,
    pub authorization_ref: u64,
    #[serde(flatten)]
    pub action: GroupAction,
    pub signature: String,
}
// A closed union on the flat HTTP object. Roundtrip equality also rejects extra
// fields buffered by serde's flatten, without retaining diagnostic input.
impl<'de> Deserialize<'de> for GroupIntent {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        use serde::de::Error;
        #[derive(Deserialize)]
        struct Wire {
            room: String,
            operation_id: String,
            author_agent: String,
            author_device: String,
            authorization_ref: u64,
            #[serde(flatten)]
            action: GroupAction,
            signature: String,
        }
        let v = super::super::json::UniqueValue::deserialize(d)?.0;
        let w: Wire = serde_json::from_value(v.clone())
            .map_err(|_| D::Error::custom("invalid group intent"))?;
        let p = Self {
            room: w.room,
            operation_id: w.operation_id,
            author_agent: w.author_agent,
            author_device: w.author_device,
            authorization_ref: w.authorization_ref,
            action: w.action,
            signature: w.signature,
        };
        if serde_json::to_value(&p).map_err(|_| D::Error::custom("invalid group intent"))? != v {
            return Err(D::Error::custom("invalid group intent"));
        }
        Ok(p)
    }
}
impl GroupIntent {
    pub fn sign(
        scope: &GroupScope,
        author: &GroupAuthor,
        device: &DeviceIdentity,
        operation_id: String,
        authorization_ref: u64,
        action: GroupAction,
    ) -> R<Self> {
        author.device(device)?;
        let mut p = Self {
            room: scope.room.clone(),
            operation_id,
            author_agent: author.agent.clone(),
            author_device: author.device.clone(),
            authorization_ref,
            action,
            signature: String::new(),
        };
        p.validate(scope, author)?;
        p.signature = sign(device, p.projection(scope, author))?;
        Ok(p)
    }
    fn validate(&self, scope: &GroupScope, author: &GroupAuthor) -> R<()> {
        scope.validate()?;
        author.validate()?;
        uuid(&self.operation_id)?;
        uint(self.authorization_ref)?;
        self.action.validate()?;
        if self.room != scope.room
            || self.author_agent != author.agent
            || self.author_device != author.device
        {
            return Err(E::Integrity);
        }
        if matches!(
            self.action,
            GroupAction::Create { .. } | GroupAction::Activate { .. }
        ) && self.authorization_ref != 0
        {
            return Err(E::InvalidRequest);
        }
        Ok(())
    }
    fn projection(&self, s: &GroupScope, a: &GroupAuthor) -> Value {
        let (action, args) = self.action.projection();
        json!([
            "gleanit/group-intent/v1",
            hex_encode(&s.authority_digest),
            a.owner,
            a.root,
            self.room,
            self.operation_id,
            self.author_agent,
            self.author_device,
            self.authorization_ref,
            action,
            args
        ])
    }
    pub fn verify(&self, scope: &GroupScope, author: &GroupAuthor) -> R<()> {
        self.validate(scope, author)?;
        verify(&author.key, &self.signature, self.projection(scope, author))
    }
    pub fn to_bytes(&self) -> R<Vec<u8>> {
        encode(self)
    }
    pub fn from_bytes(bytes: &[u8]) -> R<Self> {
        decode(bytes)
    }
}
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(remote = "Self", deny_unknown_fields)]
pub struct GroupLogHead {
    pub seq: u64,
    pub head: String,
}
impl GroupLogHead {
    pub fn genesis() -> Self {
        Self {
            seq: 0,
            head: "00".repeat(32),
        }
    }
    pub(super) fn validate(&self) -> R<()> {
        uint(self.seq)?;
        hex::<32>(&self.head)?;
        if self.seq == 0 && self.head != "00".repeat(32) {
            return Err(E::Integrity);
        }
        Ok(())
    }
}
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(remote = "Self", deny_unknown_fields)]
pub struct GroupAuthorizationRef {
    pub version: u64,
    #[serde(deserialize_with = "required_option")]
    pub intent_id: Option<String>,
}
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(remote = "Self", deny_unknown_fields)]
pub struct GroupCandidate {
    pub room: String,
    pub operation_id: String,
    pub author_agent: String,
    pub author_device: String,
    pub observed_log_head: GroupLogHead,
    pub claimed_base_epoch: u64,
    pub original_digest: String,
    pub authorization_ref: GroupAuthorizationRef,
    pub signature: String,
}
#[derive(Clone, PartialEq, Eq)]
pub struct GroupCandidateInput {
    pub operation_id: String,
    pub observed_log_head: GroupLogHead,
    pub claimed_base_epoch: u64,
    /// Digest of randomized encrypted original, never plaintext or a private manifest.
    pub original_digest: String,
    pub authorization_ref: GroupAuthorizationRef,
}
impl GroupCandidate {
    pub fn sign(
        scope: &GroupScope,
        author: &GroupAuthor,
        device: &DeviceIdentity,
        input: GroupCandidateInput,
    ) -> R<Self> {
        author.device(device)?;
        let mut p = Self {
            room: scope.room.clone(),
            operation_id: input.operation_id,
            author_agent: author.agent.clone(),
            author_device: author.device.clone(),
            observed_log_head: input.observed_log_head,
            claimed_base_epoch: input.claimed_base_epoch,
            original_digest: input.original_digest,
            authorization_ref: input.authorization_ref,
            signature: String::new(),
        };
        p.validate(scope, author)?;
        p.signature = sign(device, p.projection(scope, author))?;
        Ok(p)
    }
    fn validate(&self, s: &GroupScope, a: &GroupAuthor) -> R<()> {
        s.validate()?;
        a.validate()?;
        uuid(&self.operation_id)?;
        self.observed_log_head.validate()?;
        uint(self.claimed_base_epoch)?;
        hex::<32>(&self.original_digest)?;
        uint(self.authorization_ref.version)?;
        if let Some(id) = &self.authorization_ref.intent_id {
            uuid(id)?;
        }
        if self.room != s.room || self.author_agent != a.agent || self.author_device != a.device {
            return Err(E::Integrity);
        }
        Ok(())
    }
    fn projection(&self, s: &GroupScope, a: &GroupAuthor) -> Value {
        json!([
            "gleanit/group-candidate/v1",
            hex_encode(&s.authority_digest),
            a.owner,
            a.root,
            self.room,
            self.operation_id,
            self.author_agent,
            self.author_device,
            self.observed_log_head.seq,
            self.observed_log_head.head,
            self.claimed_base_epoch,
            self.original_digest,
            self.authorization_ref.version,
            self.authorization_ref.intent_id
        ])
    }
    pub fn verify(&self, scope: &GroupScope, author: &GroupAuthor) -> R<()> {
        self.validate(scope, author)?;
        verify(&author.key, &self.signature, self.projection(scope, author))
    }
    pub fn to_bytes(&self) -> R<Vec<u8>> {
        encode(self)
    }
    pub fn from_bytes(bytes: &[u8]) -> R<Self> {
        decode(bytes)
    }
}
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(remote = "Self", deny_unknown_fields)]
pub struct GroupActorProjection {
    pub owner: String,
    pub root: String,
    pub key: String,
    pub roster_tip: String,
}
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(remote = "Self", deny_unknown_fields)]
pub struct GroupAuthorization {
    pub authority: String,
    pub room: String,
    pub version: u64,
    pub at_seq: u64,
    pub intent: GroupIntent,
    pub actor: GroupActorProjection,
    pub signature: String,
}
impl GroupAuthorization {
    /// Verifies the service and embedded device projection. The embedded actor is
    /// service-attested historical evidence, NOT locally verified roster permission.
    pub fn verify(&self, scope: &GroupScope, expected_key: &GroupKey) -> R<()> {
        scope.binding(&self.authority, &self.room)?;
        positive(self.version)?;
        uint(self.at_seq)?;
        hex::<32>(&self.actor.roster_tip)?;
        let a = GroupAuthor {
            owner: self.actor.owner.clone(),
            root: self.actor.root.clone(),
            key: self.actor.key.clone(),
            agent: self.intent.author_agent.clone(),
            device: self.intent.author_device.clone(),
        };
        self.intent.verify(scope, &a)?;
        let hash = digest(json!([
            self.intent.projection(scope, &a),
            self.intent.signature
        ]));
        expected_key.verify(
            scope,
            &self.signature,
            json!([
                "gleanit/group-authorization/v1",
                self.authority,
                self.room,
                self.version,
                self.at_seq,
                hash,
                self.actor.owner,
                self.actor.root,
                self.actor.key,
                self.actor.roster_tip
            ]),
        )
    }
    pub(super) fn echo(&self, scope: &GroupScope, author: &GroupAuthor, p: &GroupIntent) -> R<()> {
        scope.binding(&self.authority, &self.room)?;
        positive(self.version)?;
        uint(self.at_seq)?;
        hex::<32>(&self.actor.roster_tip)?;
        hex::<64>(&self.signature)?;
        if self.intent != *p
            || self.actor.owner != author.owner
            || self.actor.root != author.root
            || self.actor.key != author.key
        {
            return Err(E::Integrity);
        }
        Ok(())
    }
}
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(remote = "Self", deny_unknown_fields)]
pub struct GroupReceipt {
    pub authority: String,
    pub room: String,
    pub candidate: GroupCandidate,
    pub candidate_digest: String,
    pub seq: u64,
    pub previous_head: String,
    pub head: String,
    pub signature: String,
}
impl GroupReceipt {
    pub fn verify(
        &self,
        scope: &GroupScope,
        expected_key: &GroupKey,
        author: &GroupAuthor,
    ) -> R<()> {
        scope.binding(&self.authority, &self.room)?;
        positive(self.seq)?;
        hex::<32>(&self.previous_head)?;
        hex::<32>(&self.head)?;
        self.candidate.verify(scope, author)?;
        let d = digest(json!([
            self.candidate.projection(scope, author),
            self.candidate.signature
        ]));
        if self.candidate_digest != d
            || self.head
                != digest(json!([
                    "gleanit/group-log/v1",
                    self.authority,
                    self.room,
                    self.seq,
                    self.previous_head,
                    d
                ]))
            || self.candidate.observed_log_head.seq >= self.seq
            || (self.seq == 1 && self.previous_head != "00".repeat(32))
            || (self.candidate.observed_log_head.seq == self.seq - 1
                && self.candidate.observed_log_head.head != self.previous_head)
        {
            return Err(E::Integrity);
        }
        expected_key.verify(
            scope,
            &self.signature,
            json!([
                "gleanit/group-receipt/v1",
                self.authority,
                self.room,
                self.candidate_digest,
                self.seq,
                self.previous_head,
                self.head
            ]),
        )
    }
    pub fn log_head(&self) -> GroupLogHead {
        GroupLogHead {
            seq: self.seq,
            head: self.head.clone(),
        }
    }
}
/// A device's short-lived direct-address advertisement. It contains no payload and
/// is reused only by currently active devices of an active member.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(remote = "Self", deny_unknown_fields)]
pub struct GroupPresence {
    pub room: String,
    pub agent: String,
    pub device: String,
    pub candidates: Vec<String>,
    pub issued_at: u64,
    pub nonce: String,
    pub signature: String,
}
#[derive(Clone, PartialEq, Eq)]
pub struct GroupPresenceInput {
    pub issued_at: u64,
    pub nonce: String,
}
impl GroupPresence {
    pub fn sign(
        scope: &GroupScope,
        author: &GroupAuthor,
        device: &DeviceIdentity,
        input: GroupPresenceInput,
        candidates: Vec<String>,
    ) -> R<Self> {
        author.device(device)?;
        let mut p = Self {
            room: scope.room.clone(),
            agent: author.agent.clone(),
            device: author.device.clone(),
            candidates,
            issued_at: input.issued_at,
            nonce: input.nonce,
            signature: String::new(),
        };
        p.validate(scope, author)?;
        super::super::dto::candidates(&p.candidates)?;
        p.signature = sign(device, p.projection(scope, author))?;
        Ok(p)
    }
    fn validate(&self, scope: &GroupScope, author: &GroupAuthor) -> R<()> {
        scope.validate()?;
        author.validate()?;
        uint(self.issued_at)?;
        uuid(&self.nonce)?;
        if self.room != scope.room
            || self.agent != author.agent
            || self.device != author.device
        {
            return Err(E::Integrity);
        }
        super::super::dto::candidates(&self.candidates)
    }
    fn projection(&self, scope: &GroupScope, _author: &GroupAuthor) -> Value {
        json!([
            "gleanit/group-presence/v1",
            hex_encode(&scope.authority_digest),
            self.room,
            self.agent,
            self.device,
            self.candidates,
            self.issued_at,
            self.nonce
        ])
    }
    pub fn verify(&self, scope: &GroupScope, author: &GroupAuthor) -> R<()> {
        self.validate(scope, author)?;
        verify(
            &author.key,
            &self.signature,
            self.projection(scope, author),
        )
    }
    pub fn to_bytes(&self) -> R<Vec<u8>> {
        encode(self)
    }
    pub fn from_bytes(bytes: &[u8]) -> R<Self> {
        decode(bytes)
    }
}
/// A create response cannot authenticate its own service key. Keep it separate
/// until group_key() returns through configured HTTPS and caller confirms its pin.
pub struct UnverifiedGroupCreate(pub(super) GroupAuthorization);
impl UnverifiedGroupCreate {
    pub fn verify(self, scope: &GroupScope, expected_key: &GroupKey) -> R<GroupAuthorization> {
        self.0.verify(scope, expected_key)?;
        Ok(self.0)
    }
}
canonical_wire!(
    GroupTarget,
    InviteRole,
    GroupAction,
    GroupLogHead,
    GroupAuthorizationRef,
    GroupCandidate,
    GroupActorProjection,
    GroupAuthorization,
    GroupReceipt,
    GroupPresence
);
redacted!(
    GroupTarget,
    InviteRole,
    GroupAction,
    GroupIntent,
    GroupLogHead,
    GroupAuthorizationRef,
    GroupCandidate,
    GroupCandidateInput,
    GroupActorProjection,
    GroupAuthorization,
    GroupReceipt,
    GroupPresence,
    GroupPresenceInput,
    UnverifiedGroupCreate
);

#[cfg(test)]
mod presence_tests {
    use super::*;
    use gleanit_types::DeviceId;

    #[test]
    fn presence_signature_binds_candidates_and_rejects_tampering() -> R<()> {
        let device = DeviceIdentity::generate(DeviceId::new_v4())
            .map_err(|_| E::InvalidConfiguration)?;
        let record = device.public_record();
        let scope = GroupScope {
            authority_digest: [1; 32],
            room: "11111111-1111-4111-8111-111111111111".into(),
        };
        let author = GroupAuthor {
            owner: hex_encode(&[2; 32]),
            root: hex_encode(&[3; 32]),
            agent: "22222222-2222-4222-8222-222222222222".into(),
            device: record.device_id.to_string(),
            key: hex_encode(&record.ed25519_pubkey),
        };
        let signed = GroupPresence::sign(
            &scope,
            &author,
            &device,
            GroupPresenceInput {
                issued_at: 1_700_000_000_000,
                nonce: "33333333-3333-4333-8333-333333333333".into(),
            },
            vec!["203.0.113.5:5000".into()],
        )?;
        signed.verify(&scope, &author)?;
        let mut changed = signed.clone();
        changed.candidates = vec!["203.0.113.6:5000".into()];
        if changed.verify(&scope, &author).is_ok() {
            return Err(E::Integrity);
        }
        let bytes = signed.to_bytes()?;
        if GroupPresence::from_bytes(&bytes)? != signed {
            return Err(E::Integrity);
        }
        Ok(())
    }
}
