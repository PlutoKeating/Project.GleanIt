//! Preserve the production field order while mutating untrusted wire bytes. Tests must
//! reach signature/material checks rather than only fail noncanonical JSON parsing.
use gleanit_channels::inbox::CheckpointRef;
use gleanit_crypto::{DeviceIdentity, hex_encode};
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;
use sha2::{Digest, Sha256};

#[derive(Serialize, Deserialize)]
pub struct Bundle {
    pub checkpoints: Vec<Checkpoint>,
}
#[derive(Serialize, Deserialize)]
pub struct Checkpoint {
    pub manifest: Box<RawValue>,
    pub signature: String,
    pub objects: Vec<Object>,
}
#[derive(Serialize, Deserialize)]
pub struct Object {
    pub name: String,
    pub data: String,
}

impl Checkpoint {
    pub fn replace(&mut self, old: &str, new: &str) -> Result<(), Box<dyn std::error::Error>> {
        let raw = self.manifest.get();
        assert!(raw.contains(old));
        self.manifest = RawValue::from_string(raw.replacen(old, new, 1))?;
        Ok(())
    }
    pub fn sign(
        &mut self,
        device: &DeviceIdentity,
    ) -> Result<CheckpointRef, Box<dyn std::error::Error>> {
        self.signature = hex_encode(&device.sign_bytes(self.manifest.get().as_bytes())?);
        let parsed: serde_json::Value = serde_json::from_str(self.manifest.get())?;
        Ok(CheckpointRef {
            run_id: parsed["run"]["run_id"].as_u64().ok_or("run")?,
            seq: parsed["seq"].as_u64().ok_or("seq")?,
            commitment: hex_encode(&Sha256::digest(serde_json::to_vec(&(
                &self.manifest,
                &self.signature,
            ))?)),
        })
    }
}
