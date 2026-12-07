use super::{material, storage, types::*};
use gleanit_crypto::{DeviceIdentity, hex_decode_fixed, hex_encode, verify_ed25519_signature};
use rusqlite::Connection;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use sha2::{Digest, Sha256};

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Object {
    pub name: String,
    pub data: String,
}
impl Object {
    pub fn kind(&self) -> InboxResult<usize> {
        if self.name == "cursor" {
            return Ok(1);
        }
        let (kind, key) = self.name.split_once('/').ok_or(InboxError::Integrity)?;
        if !valid_id(key) {
            return Err(InboxError::Integrity);
        }
        match kind {
            "acks" => Ok(0),
            "events" => Ok(2),
            "queue" => Ok(3),
            _ => Err(InboxError::Integrity),
        }
    }
    pub fn decode<T: DeserializeOwned + Serialize>(&self) -> InboxResult<T> {
        let value: T = decode(self.data.as_bytes())?;
        if encode(&value)? != self.data.as_bytes() {
            return Err(InboxError::Integrity);
        }
        Ok(value)
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Manifest {
    version: String,
    pub binding: Binding,
    pub device_id: String,
    pub run: Run,
    pub seq: u64,
    nonce: String,
    pub inherits: Option<CheckpointRef>,
    inventory: [u64; 4],
    root: String,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Checkpoint {
    pub manifest: Manifest,
    signature: String,
    pub objects: Vec<Object>,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Bundle {
    pub checkpoints: Vec<Checkpoint>,
}

/// Ordered object inventory: length-prefixed canonical [name, byte length, SHA256(data)].
/// The signed root and four counts cover the whole stream without an unbounded manifest.
fn inventory(db: &Connection, scope: &str) -> InboxResult<([u64; 4], String)> {
    let mut counts = [0; 4];
    let mut root = Sha256::new();
    root.update(b"gleanit/inbox/inventory/v2");
    storage::visit(db, scope, |object| {
        counts[object.kind()?] += 1;
        let entry = encode(&(
            &object.name,
            object.data.len(),
            digest(object.data.as_bytes()),
        ))?;
        root.update((entry.len() as u64).to_be_bytes());
        root.update(entry);
        Ok(())
    })?;
    Ok((counts, hex_encode(&root.finalize())))
}
impl Checkpoint {
    pub fn create(
        db: &Connection,
        binding: &Binding,
        run: &Run,
        seq: u64,
        inherits: Option<CheckpointRef>,
        device: &DeviceIdentity,
    ) -> InboxResult<Self> {
        let (inventory, root) = inventory(db, storage::LIVE)?;
        let manifest = Manifest {
            version: "gleanit/inbox/v2".into(),
            binding: binding.clone(),
            device_id: device.device_id().to_string(),
            run: run.clone(),
            seq,
            nonce: random_hex()?,
            inherits,
            inventory,
            root,
        };
        let signature = hex_encode(
            &device
                .sign_bytes(&encode(&manifest)?)
                .map_err(|_| InboxError::Integrity)?,
        );
        Ok(Self {
            manifest,
            signature,
            objects: Vec::new(),
        })
    }
    pub fn reference(&self) -> InboxResult<CheckpointRef> {
        Ok(CheckpointRef {
            run_id: self.manifest.run.run_id,
            seq: self.manifest.seq,
            commitment: digest(&encode(&(&self.manifest, &self.signature))?),
        })
    }
    pub fn verify(&self, binding: &Binding, signers: &TrustedSigners) -> InboxResult<()> {
        let m = &self.manifest;
        if &m.binding != binding {
            return Err(InboxError::BindingMismatch);
        }
        m.run.validate()?;
        if m.version != "gleanit/inbox/v2"
            || !positive(m.seq)
            || !valid_hex(&m.nonce)
            || !valid_uuid(&m.device_id)
            || m.inventory[1] != 1
        {
            return Err(InboxError::Integrity);
        }
        let key = signers.get(&m.device_id).ok_or(InboxError::Unauthorized)?;
        let signature =
            hex_decode_fixed::<64>("inbox", &self.signature).map_err(|_| InboxError::Integrity)?;
        verify_ed25519_signature(key, &encode(m)?, &signature).map_err(|_| InboxError::Integrity)
    }
    pub fn verify_objects(&self, db: &Connection, scope: &str) -> InboxResult<()> {
        let (counts, root) = inventory(db, scope)?;
        if counts != self.manifest.inventory || root != self.manifest.root {
            return Err(InboxError::Integrity);
        }
        material::validate(db, scope, &self.manifest.binding)
    }
    pub fn store_objects(&self, db: &Connection, trusted: bool) -> InboxResult<()> {
        let scope = self.reference()?.commitment;
        let mut previous = None;
        db.execute("DELETE FROM inbox_objects WHERE scope=?1", [&scope])?;
        for object in &self.objects {
            if previous.is_some_and(|key| key >= object.name.as_str()) {
                return Err(InboxError::Integrity);
            }
            storage::put_object(db, &scope, object)?;
            previous = Some(object.name.as_str());
        }
        self.verify_objects(db, &scope)?;
        storage::save_checkpoint(db, self, trusted)
    }
}

impl Bundle {
    pub fn bytes(&self) -> InboxResult<Vec<u8>> {
        if self.checkpoints.is_empty() || self.checkpoints.len() > MAX_PROOF_DEPTH {
            return Err(InboxError::Limit);
        }
        let bytes = encode(self)?;
        if bytes.len() > MAX_CHECKPOINT_BYTES {
            return Err(InboxError::Limit);
        }
        Ok(bytes)
    }
    pub fn parse(bytes: &[u8]) -> InboxResult<Self> {
        if bytes.len() > MAX_CHECKPOINT_BYTES {
            return Err(InboxError::Limit);
        }
        let bundle: Self = decode(bytes)?;
        if bundle.bytes()? != bytes {
            return Err(InboxError::Integrity);
        }
        Ok(bundle)
    }
    pub fn last(&self) -> InboxResult<&Checkpoint> {
        self.checkpoints.last().ok_or(InboxError::Integrity)
    }

    /// The externally authenticated expected reference is the trust anchor. Earlier
    /// included objects are checked for consistency, but do not become trusted floors.
    pub fn verify_store(
        &self,
        db: &Connection,
        binding: &Binding,
        expected: &CheckpointRef,
        signers: &TrustedSigners,
    ) -> InboxResult<()> {
        expected.validate()?;
        let mut anchor = None;
        for (index, cp) in self.checkpoints.iter().enumerate() {
            if &cp.reference()? == expected {
                anchor = Some(index);
            }
        }
        let anchor = anchor.ok_or(InboxError::NeedsCheckpoint)?;
        let mut previous: Option<CheckpointRef> = None;
        for (index, cp) in self.checkpoints.iter().enumerate() {
            cp.verify(binding, signers)?;
            cp.store_objects(db, index >= anchor)?;
            if let Some(parent) = &previous {
                if cp.manifest.inherits.as_ref() != Some(parent)
                    || cp.manifest.run.run_id <= parent.run_id
                {
                    return Err(InboxError::Integrity);
                }
                material::covers(db, &cp.reference()?.commitment, &parent.commitment, true)?;
            }
            previous = Some(cp.reference()?);
        }
        Ok(())
    }
}

pub(super) fn export(db: &Connection, reference: &CheckpointRef) -> InboxResult<Vec<u8>> {
    let checkpoint = storage::checkpoint(db, reference)?;
    let mut checkpoints = Vec::new();
    // At most the immediate parent. Never copy the run history back to genesis.
    if let Some(parent) = &checkpoint.manifest.inherits {
        match storage::checkpoint(db, parent) {
            Ok(parent) => checkpoints.push(parent),
            Err(InboxError::NeedsCheckpoint) => (),
            Err(error) => return Err(error),
        }
    }
    checkpoints.push(checkpoint);
    let mut total = 0;
    for cp in &mut checkpoints {
        total += encode(cp)?.len();
        storage::visit(db, &cp.reference()?.commitment, |object| {
            total += encode(&object)?.len() + 1;
            if total > MAX_CHECKPOINT_BYTES {
                return Err(InboxError::Limit);
            }
            cp.objects.push(object);
            Ok(())
        })?;
    }
    Bundle { checkpoints }.bytes()
}
