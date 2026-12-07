use super::*;

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(remote = "Self", rename_all = "snake_case")]
pub enum GroupRole {
    Owner,
    Steward,
    Member,
}
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(remote = "Self", deny_unknown_fields)]
pub struct GroupMember {
    pub agent: String,
    pub owner: String,
    pub root: String,
    pub role: GroupRole,
    pub active: bool,
    pub authorization_ref: u64,
    pub joined_seq: u64,
    #[serde(deserialize_with = "required_option")]
    pub ended_seq: Option<u64>,
    pub revoked_version: u64,
}
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(remote = "Self", deny_unknown_fields)]
pub struct GroupMembers {
    pub entries: Vec<GroupMember>,
    #[serde(deserialize_with = "required_option")]
    pub next: Option<String>,
}
impl GroupMembers {
    // This endpoint has HTTPS provenance only, no per-entry service signature.
    pub(super) fn validate(&self, after: Option<&str>) -> R<()> {
        if self.entries.len() > 32 {
            return Err(E::Integrity);
        }
        let mut previous = after.unwrap_or("");
        for m in &self.entries {
            uuid(&m.agent)?;
            hex::<32>(&m.owner)?;
            hex::<32>(&m.root)?;
            uint(m.authorization_ref)?;
            uint(m.joined_seq)?;
            uint(m.revoked_version)?;
            if let Some(n) = m.ended_seq {
                uint(n)?;
            }
            if m.agent.as_str() <= previous
                || (m.active
                    && (m.authorization_ref == 0 || m.joined_seq == 0 || m.ended_seq.is_some()))
            {
                return Err(E::Integrity);
            }
            previous = &m.agent;
        }
        let expected = if self.entries.len() == 32 {
            self.entries.last().map(|m| m.agent.clone())
        } else {
            None
        };
        if self.next != expected {
            return Err(E::Integrity);
        }
        Ok(())
    }
}
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(remote = "Self", deny_unknown_fields)]
pub struct GroupIntents {
    pub authority: String,
    pub room: String,
    pub version: u64,
    pub entries: Vec<GroupAuthorization>,
    pub next: u64,
}
impl GroupIntents {
    pub fn verify(&self, scope: &GroupScope, expected_key: &GroupKey, after: u64) -> R<()> {
        scope.binding(&self.authority, &self.room)?;
        expected_key.validate(scope)?;
        uint(after)?;
        positive(self.version)?;
        uint(self.next)?;
        if after > self.version || self.entries.len() as u64 != (self.version - after).min(32) {
            return Err(E::Integrity);
        }
        let mut version = after;
        let mut at_seq = 0;
        for r in &self.entries {
            r.verify(scope, expected_key)?;
            version += 1;
            if r.version != version || r.at_seq < at_seq {
                return Err(E::Integrity);
            }
            at_seq = r.at_seq;
        }
        if self.next != version {
            return Err(E::Integrity);
        }
        Ok(())
    }
}
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(remote = "Self", deny_unknown_fields)]
pub struct GroupCandidates {
    pub authority: String,
    pub room: String,
    pub entries: Vec<GroupReceipt>,
    pub next: u64,
    /// HTTPS-reported upper bound. Not a verified local cursor until the entire
    /// intervening chain is fetched/verified and its originals processed.
    pub head: GroupLogHead,
    pub authorization_ref: u64,
    pub through: u64,
}
pub(super) fn author_for<'a>(r: &GroupReceipt, authors: &'a [GroupAuthor]) -> R<&'a GroupAuthor> {
    let mut found = authors
        .iter()
        .filter(|a| a.agent == r.candidate.author_agent && a.device == r.candidate.author_device);
    let a = found.next().ok_or(E::Integrity)?;
    if found.next().is_some() {
        return Err(E::Integrity);
    }
    Ok(a)
}
impl GroupCandidates {
    /// expected_after is caller's verified chain head at the start of its legal
    /// interval. No installation/cursor advance or authorization inference occurs.
    pub fn verify(
        &self,
        scope: &GroupScope,
        expected_key: &GroupKey,
        expected_after: &GroupLogHead,
        authorization_ref: u64,
        authors: &[GroupAuthor],
    ) -> R<()> {
        scope.binding(&self.authority, &self.room)?;
        expected_key.validate(scope)?;
        expected_after.validate()?;
        self.head.validate()?;
        positive(authorization_ref)?;
        uint(self.through)?;
        uint(self.next)?;
        if self.authorization_ref != authorization_ref
            || expected_after.seq > self.through
            || self.through > self.head.seq
            || self.entries.len() as u64 != (self.through - expected_after.seq).min(64)
        {
            return Err(E::Integrity);
        }
        let mut previous = expected_after.clone();
        for r in &self.entries {
            r.verify(scope, expected_key, author_for(r, authors)?)?;
            if r.seq != previous.seq + 1 || r.previous_head != previous.head {
                return Err(E::Integrity);
            }
            // A locally visible observed prefix must match, not just be signed.
            if let Some(observed) = self
                .entries
                .iter()
                .find(|e| e.seq == r.candidate.observed_log_head.seq)
                && observed.head != r.candidate.observed_log_head.head
            {
                return Err(E::Integrity);
            }
            if r.candidate.observed_log_head.seq == expected_after.seq
                && r.candidate.observed_log_head.head != expected_after.head
            {
                return Err(E::Integrity);
            }
            previous = r.log_head();
        }
        if self.next != previous.seq || (self.head.seq == previous.seq && self.head != previous) {
            return Err(E::Integrity);
        }
        Ok(())
    }
}
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(remote = "Self", deny_unknown_fields)]
pub struct GroupPresences {
    pub entries: Vec<GroupPresence>,
    #[serde(deserialize_with = "required_option")]
    pub next: Option<u64>,
}
impl GroupPresences {
    /// HTTPS provenance only; each entry's device signature must be checked by the
    /// caller against a device key it independently derived from group intents.
    pub(super) fn validate(&self) -> R<()> {
        if self.entries.len() > 64 || self.next.is_some() {
            return Err(E::Integrity);
        }
        for e in &self.entries {
            uuid(&e.agent)?;
            uuid(&e.device)?;
            uuid(&e.nonce)?;
            uint(e.issued_at)?;
            super::super::dto::candidates(&e.candidates)?;
        }
        Ok(())
    }
}
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(remote = "Self", deny_unknown_fields)]
pub struct GroupInvitation {
    pub invitation: GroupAuthorization,
    pub entries: Vec<GroupReceipt>,
    pub next: u64,
    pub key: GroupKey,
}
impl GroupInvitation {
    pub(super) fn binding(&self, scope: &GroupScope, id: &str) -> R<()> {
        uuid(id)?;
        self.key.validate(scope)?;
        scope.binding(&self.invitation.authority, &self.invitation.room)?;
        if self.invitation.intent.operation_id != id
            || !matches!(self.invitation.intent.action, GroupAction::Invite { .. })
        {
            return Err(E::Integrity);
        }
        Ok(())
    }
    /// Invitation candidate pages are a sparse filtered index, not a continuous
    /// group-log prefix. Never use `next` to advance the ordinary group cursor.
    pub fn verify(
        &self,
        scope: &GroupScope,
        expected_key: &GroupKey,
        id: &str,
        after: u64,
        authors: &[GroupAuthor],
    ) -> R<()> {
        self.binding(scope, id)?;
        self.key.matches_pin(scope, expected_key)?;
        uint(after)?;
        uint(self.next)?;
        self.invitation.verify(scope, expected_key)?;
        if self.entries.len() > 64 {
            return Err(E::Integrity);
        }
        let mut previous = after;
        for r in &self.entries {
            r.verify(scope, expected_key, author_for(r, authors)?)?;
            if r.seq <= previous
                || r.seq <= self.invitation.at_seq
                || r.candidate.authorization_ref.intent_id.as_deref() != Some(id)
            {
                return Err(E::Integrity);
            }
            previous = r.seq;
        }
        if self.next != previous {
            return Err(E::Integrity);
        }
        Ok(())
    }
}
canonical_wire!(
    GroupRole,
    GroupMember,
    GroupMembers,
    GroupIntents,
    GroupCandidates,
    GroupPresences,
    GroupInvitation
);
redacted!(
    GroupRole,
    GroupMember,
    GroupMembers,
    GroupIntents,
    GroupCandidates,
    GroupPresences,
    GroupInvitation
);
