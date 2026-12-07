//! ACK authorization metadata only. The caller persists the exact publication,
//! checks complete local checkpoint installation, and owns ACK/fence decisions.
use super::{
    AccountAccess, MetadataClient, MetadataError as E, MetadataResult as R, dto::hex, wire::*,
};
use gleanit_crypto::{DeviceIdentity, hex_encode};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(remote = "Self", deny_unknown_fields)]
pub struct IngressScope {
    pub authority_digest: [u8; 32],
    pub subject_hash: [u8; 32],
    pub agent_id: String,
    /// Persisted random identifier, never a platform ID/content digest.
    pub source_id: String,
}
impl IngressScope {
    fn validate(&self) -> R<()> {
        uuid(&self.agent_id)?;
        hex::<32>(&self.source_id)?;
        Ok(())
    }
    fn check(&self, access: &AccountAccess<'_>) -> R<()> {
        self.validate()?;
        account(access, &self.authority_digest, &self.subject_hash)
    }
    fn path(&self) -> String {
        format!("/api/agents/{}/ingress/{}", self.agent_id, self.source_id)
    }
}
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(remote = "Self", deny_unknown_fields)]
pub struct IngressCheckpointRef {
    pub run_id: u64,
    pub seq: u64,
    pub commitment: String,
}
impl IngressCheckpointRef {
    fn validate(&self) -> R<()> {
        positive(self.run_id)?;
        positive(self.seq)?;
        hex::<32>(&self.commitment)?;
        Ok(())
    }
    fn projection(&self) -> Value {
        json!([self.run_id, self.seq, self.commitment])
    }
}
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(remote = "Self", deny_unknown_fields)]
pub struct IngressPublication {
    pub device_id: String,
    pub tip: String,
    pub run_id: u64,
    pub witness_epoch: u64,
    pub seq: u64,
    pub commitment: String,
    #[serde(deserialize_with = "required_option")]
    pub inherits: Option<IngressCheckpointRef>,
    pub signature: String,
}
/// Fixed unsigned fields; no raw/cursor/nonce/manifest slot exists.
#[derive(Clone, PartialEq, Eq)]
pub struct IngressCheckpoint {
    pub tip: String,
    pub run_id: u64,
    pub witness_epoch: u64,
    pub seq: u64,
    pub commitment: String,
    pub inherits: Option<IngressCheckpointRef>,
}
impl IngressPublication {
    pub fn sign(
        scope: &IngressScope,
        device: &DeviceIdentity,
        checkpoint: IngressCheckpoint,
    ) -> R<Self> {
        let mut p = Self {
            device_id: device.public_record().device_id.to_string(),
            tip: checkpoint.tip,
            run_id: checkpoint.run_id,
            witness_epoch: checkpoint.witness_epoch,
            seq: checkpoint.seq,
            commitment: checkpoint.commitment,
            inherits: checkpoint.inherits,
            signature: String::new(),
        };
        p.validate(scope)?;
        p.signature = sign(device, p.projection(scope))?;
        Ok(p)
    }
    fn validate(&self, scope: &IngressScope) -> R<()> {
        scope.validate()?;
        uuid(&self.device_id)?;
        hex::<32>(&self.tip)?;
        positive(self.run_id)?;
        positive(self.witness_epoch)?;
        positive(self.seq)?;
        hex::<32>(&self.commitment)?;
        if let Some(i) = &self.inherits {
            i.validate()?;
        }
        Ok(())
    }
    fn projection(&self, s: &IngressScope) -> Value {
        json!([
            "gleanit/ingress/v1",
            hex_encode(&s.authority_digest),
            hex_encode(&s.subject_hash),
            s.agent_id,
            s.source_id,
            self.device_id,
            self.tip,
            self.run_id,
            self.witness_epoch,
            self.seq,
            self.commitment,
            self.inherits.as_ref().map(|i| i.projection())
        ])
    }
    /// Signature only; caller must authenticate this key's device/roster binding.
    pub fn verify(&self, scope: &IngressScope, expected_device_key: &[u8; 32]) -> R<()> {
        self.validate(scope)?;
        verify(
            &hex_encode(expected_device_key),
            &self.signature,
            self.projection(scope),
        )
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
pub struct IngressReceipt {
    pub authority: String,
    pub owner: String,
    pub agent_id: String,
    pub source_id: String,
    pub publication: IngressPublication,
    pub accepted_at: u64,
}
impl IngressReceipt {
    pub fn verify(
        &self,
        scope: &IngressScope,
        expected: &IngressPublication,
        expected_device_key: &[u8; 32],
    ) -> R<()> {
        expected.verify(scope, expected_device_key)?;
        uint(self.accepted_at)?;
        if self.authority != hex_encode(&scope.authority_digest)
            || self.owner != hex_encode(&scope.subject_hash)
            || self.agent_id != scope.agent_id
            || self.source_id != scope.source_id
            || self.publication != *expected
        {
            return Err(E::Integrity);
        }
        Ok(())
    }
}
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(remote = "Self", deny_unknown_fields)]
pub struct IngressLease {
    pub device_id: String,
    pub witness_epoch: u64,
    pub expires_at: u64,
    pub run_id: u64,
}
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(remote = "Self", deny_unknown_fields)]
pub struct IngressState {
    #[serde(deserialize_with = "required_option")]
    pub run_id: Option<u64>,
    #[serde(deserialize_with = "required_option")]
    pub lease: Option<IngressLease>,
    pub lease_active: bool,
    #[serde(deserialize_with = "required_option")]
    pub floor: Option<IngressCheckpointRef>,
    #[serde(deserialize_with = "required_option")]
    pub latest: Option<IngressCheckpointRef>,
}
impl IngressState {
    fn validate(&self) -> R<()> {
        if let Some(n) = self.run_id {
            positive(n)?;
        }
        if let Some(l) = &self.lease {
            uuid(&l.device_id)?;
            positive(l.run_id)?;
            positive(l.witness_epoch)?;
            uint(l.expires_at)?;
            if self.run_id != Some(l.run_id) || l.witness_epoch < l.run_id {
                return Err(E::Integrity);
            }
        } else if self.lease_active || self.run_id.is_some() {
            return Err(E::Integrity);
        }
        if let Some(f) = &self.floor {
            f.validate()?;
            if self.run_id.is_none_or(|n| f.run_id >= n) {
                return Err(E::Integrity);
            }
        }
        if let Some(l) = &self.latest {
            l.validate()?;
            if Some(l.run_id) != self.run_id {
                return Err(E::Integrity);
            }
        }
        Ok(())
    }
}
impl MetadataClient {
    pub async fn ingress_state(
        &self,
        access: &AccountAccess<'_>,
        scope: &IngressScope,
    ) -> R<IngressState> {
        access.check(&self.config, false)?;
        scope.check(access)?;
        let state: IngressState = self.request(access, &scope.path(), None).await?;
        state.validate()?;
        Ok(state)
    }
    /// No retries. Persist exact_body BEFORE calling; unknown outcome remains unknown.
    pub async fn publish_ingress(
        &self,
        access: &AccountAccess<'_>,
        scope: &IngressScope,
        expected_device_key: &[u8; 32],
        exact_body: &[u8],
    ) -> R<IngressReceipt> {
        access.check(&self.config, true)?;
        scope.check(access)?;
        let p: IngressPublication = decode(exact_body)?;
        p.verify(scope, expected_device_key)?;
        let r: IngressReceipt = self
            .request(access, &scope.path(), Some(exact_body))
            .await?;
        r.verify(scope, &p, expected_device_key)?;
        Ok(r)
    }
    /// Exact lookup AND complete request echo check; a higher seq is never success.
    pub async fn ingress_receipt(
        &self,
        access: &AccountAccess<'_>,
        scope: &IngressScope,
        expected_device_key: &[u8; 32],
        exact_body: &[u8],
    ) -> R<IngressReceipt> {
        access.check(&self.config, false)?;
        scope.check(access)?;
        let p: IngressPublication = decode(exact_body)?;
        p.verify(scope, expected_device_key)?;
        let path = format!("{}?run_id={}&seq={}", scope.path(), p.run_id, p.seq);
        let r: IngressReceipt = self.request(access, &path, None).await?;
        r.verify(scope, &p, expected_device_key)?;
        Ok(r)
    }
}
canonical_wire!(
    IngressScope,
    IngressCheckpointRef,
    IngressPublication,
    IngressReceipt,
    IngressLease,
    IngressState
);
redacted!(
    IngressScope,
    IngressCheckpointRef,
    IngressPublication,
    IngressCheckpoint,
    IngressReceipt,
    IngressLease,
    IngressState
);
