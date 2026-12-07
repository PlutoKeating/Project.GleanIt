use std::collections::BTreeMap;

use ed25519_dalek::{Signer, SigningKey};
use gleanit_crypto::roster::{Checkpoint, RosterEntry, VerifiedRosterPrefix, verify_prefix};
use gleanit_crypto::{
    AccountRootKey, DeviceIdentity, EpochKey, MemberOperation, hex_decode_fixed, hex_encode,
};
use gleanit_types::{AgentId, DeviceId, Epoch};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;
const MAX_SAFE: u64 = 9_007_199_254_740_991;

// Public, synthetic demonstration seeds ONLY; never runtime key material.
fn seed(label: &str) -> [u8; 32] {
    Sha256::digest(format!("gleanit roster v2 synthetic test only: {label}")).into()
}

fn device(n: u8) -> TestResult<DeviceIdentity> {
    Ok(DeviceIdentity::from_seeds(
        DeviceId::from_bytes([n; 16]),
        seed(&format!("ed25519/{n}")),
        seed(&format!("xwing/{n}")),
    )?)
}

struct Fixture {
    root: AccountRootKey,
    sub: [u8; 32],
    agent: AgentId,
    devices: [DeviceIdentity; 3],
    keys: [EpochKey; 2],
}

impl Fixture {
    fn new() -> TestResult<Self> {
        Ok(Self {
            root: AccountRootKey::from_bytes(seed("root")),
            sub: seed("owner"),
            agent: AgentId::from_bytes([42; 16]),
            devices: [device(1)?, device(2)?, device(3)?],
            keys: [
                EpochKey::from_bytes(seed("epoch/1")),
                EpochKey::from_bytes(seed("epoch/2")),
            ],
        })
    }

    fn verify(
        &self,
        entries: &[RosterEntry],
        floor: &Checkpoint,
    ) -> TestResult<VerifiedRosterPrefix> {
        Ok(verify_prefix(
            &self.sub,
            self.agent,
            &self.root.verifying_key_bytes()?,
            floor,
            entries,
        )?)
    }

    fn entry(
        &self,
        chain: &[RosterEntry],
        writer: usize,
        target: usize,
        epoch: u64,
        op: MemberOperation,
        key: usize,
    ) -> TestResult<RosterEntry> {
        let previous = chain.last().map(head).transpose()?.unwrap_or_default();
        let change = self.root.sign_membership_change(
            self.agent,
            Epoch::new(epoch),
            op,
            &self.devices[target].public_record(),
        )?;
        Ok(RosterEntry::sign(
            &self.root,
            &self.devices[writer],
            &self.keys[key],
            &self.sub,
            &previous,
            change,
        )?)
    }

    fn chain(&self) -> TestResult<Vec<RosterEntry>> {
        let mut entries = Vec::new();
        for (writer, target, epoch, op, key) in [
            (0, 0, 1, MemberOperation::AddDevice, 0),
            (0, 1, 1, MemberOperation::AddDevice, 0),
            (1, 0, 2, MemberOperation::RevokeDevice, 1),
            (1, 2, 2, MemberOperation::AddDevice, 1),
        ] {
            entries.push(self.entry(&entries, writer, target, epoch, op, key)?);
        }
        Ok(entries)
    }
}

fn head(entry: &RosterEntry) -> TestResult<Checkpoint> {
    Ok(Checkpoint {
        height: entry.height,
        tip: hex_encode(&Sha256::digest(hex_decode_fixed::<64>(
            "signature",
            &entry.signature,
        )?)),
    })
}

// Independent contract projection: also signs malicious but well-formed transitions,
// so tests exercise replay authorization rather than relying on sign() to reject them.
fn root_message(entry: &RosterEntry, sub: &[u8; 32]) -> String {
    format!(
        "gleanit/roster/v2:{}:{}:{}:{}:{}:{}:{}",
        hex_encode(sub),
        entry.change.agent_id,
        entry.height,
        entry.parent,
        hex_encode(&entry.change.root_signature),
        entry.writer_device_id,
        entry.epoch_key_commitment
    )
}

fn writer_message(entry: &RosterEntry, sub: &[u8; 32]) -> String {
    json!([
        "gleanit/roster-writer/v1",
        hex_encode(sub),
        entry.change.agent_id,
        entry.height,
        entry.parent,
        entry.signature
    ])
    .to_string()
}

fn resign(entry: &mut RosterEntry, f: &Fixture, writer: &DeviceIdentity) -> TestResult {
    entry.signature = hex_encode(
        &SigningKey::from_bytes(f.root.as_bytes())
            .sign(root_message(entry, &f.sub).as_bytes())
            .to_bytes(),
    );
    entry.writer_signature =
        hex_encode(&writer.sign_bytes(writer_message(entry, &f.sub).as_bytes())?);
    Ok(())
}

#[test]
fn revoked_peer_cannot_reenter_with_retained_root() -> TestResult {
    let f = Fixture::new()?;
    let mut chain = f.chain()?;
    chain.truncate(3);
    let retained = f.verify(&chain, &Checkpoint::default())?.checkpoint;
    // The revoked peer has the root, its own signing key, and even the current
    // epoch key here. Neither fresh target identity nor root possession grants authority.
    chain.push(f.entry(&chain, 0, 2, 2, MemberOperation::AddDevice, 1)?);
    assert!(f.verify(&chain, &retained).is_err());
    Ok(())
}

#[test]
fn genesis_add_revoke_and_continue_add_preserve_history() -> TestResult {
    let f = Fixture::new()?;
    let chain = f.chain()?;
    let mut retained = Checkpoint::default();
    for (i, (epoch, active)) in [(1, 1), (1, 2), (2, 1), (2, 2)].into_iter().enumerate() {
        let state = f.verify(&chain[..=i], &retained)?;
        assert_eq!(state.epoch.get(), epoch);
        assert_eq!(state.active.len(), active);
        assert_eq!(state.epoch_key_commitments.len(), epoch as usize);
        for (index, key) in f.keys.iter().take(epoch as usize).enumerate() {
            assert_eq!(
                state.epoch_key_commitments[&Epoch::new(index as u64 + 1)],
                <[u8; 32]>::from(Sha256::digest(key.as_bytes()))
            );
        }
        retained = state.checkpoint;
    }
    assert!(
        !f.verify(&chain, &retained)?
            .active
            .contains_key(&f.devices[0].device_id())
    );
    Ok(())
}

#[test]
fn only_root_forged_writer_and_substituted_writer_key_are_rejected() -> TestResult {
    let f = Fixture::new()?;
    let good = f.chain()?;
    for attack in 0..4 {
        let mut chain = good[..2].to_vec();
        let entry = &mut chain[1];
        match attack {
            0 => entry.writer_signature = "00".repeat(64), // root-only authorization
            1 => {
                entry.writer_device_id = f.devices[1].device_id();
                resign(entry, &f, &f.devices[1])?;
            } // target not active yet
            2 => {
                resign(entry, &f, &f.devices[2])?;
            } // claimed active writer, wrong signing key
            _ => {
                entry.writer_signature = good[0].writer_signature.clone();
            } // replay another entry's proof
        }
        assert!(
            f.verify(&chain, &Checkpoint::default()).is_err(),
            "attack {attack}"
        );
    }
    let impostor = DeviceIdentity::from_seeds(
        f.devices[0].device_id(),
        seed("impostor"),
        seed("impostor xwing"),
    )?;
    let mut chain = good[..2].to_vec();
    resign(&mut chain[1], &f, &impostor)?;
    assert!(f.verify(&chain, &Checkpoint::default()).is_err());
    Ok(())
}

#[test]
fn genesis_requires_its_first_device_as_writer() -> TestResult {
    let f = Fixture::new()?;
    let entry = f.entry(&[], 1, 0, 1, MemberOperation::AddDevice, 0)?;
    assert!(f.verify(&[entry], &Checkpoint::default()).is_err());
    Ok(())
}

#[test]
fn self_revoke_last_device_and_revoke_key_substitution_are_rejected() -> TestResult {
    let f = Fixture::new()?;
    let good = f.chain()?;
    for length in [1, 2] {
        let mut chain = good[..length].to_vec();
        chain.push(f.entry(&chain, 0, 0, 2, MemberOperation::RevokeDevice, 1)?);
        assert!(f.verify(&chain, &Checkpoint::default()).is_err());
    }
    let mut chain = good[..2].to_vec();
    let mut entry = good[2].clone();
    let mut replacement = f.devices[0].public_record();
    replacement.ed25519_pubkey = *f.devices[2].ed25519_public_key();
    entry.change = f.root.sign_membership_change(
        f.agent,
        Epoch::new(2),
        MemberOperation::RevokeDevice,
        &replacement,
    )?;
    resign(&mut entry, &f, &f.devices[1])?;
    chain.push(entry);
    assert!(f.verify(&chain, &Checkpoint::default()).is_err());
    Ok(())
}

#[test]
fn add_cannot_change_key_and_revoke_must_rotate_key() -> TestResult {
    let f = Fixture::new()?;
    let good = f.chain()?;
    for (length, writer, target, epoch, op, key) in [
        (1, 0, 1, 1, MemberOperation::AddDevice, 1),
        (2, 1, 0, 2, MemberOperation::RevokeDevice, 0),
        (3, 1, 2, 2, MemberOperation::AddDevice, 0),
    ] {
        let mut chain = good[..length].to_vec();
        chain.push(f.entry(&chain, writer, target, epoch, op, key)?);
        assert!(f.verify(&chain, &Checkpoint::default()).is_err());
    }
    Ok(())
}

#[test]
fn revoke_cannot_reuse_an_older_epoch_key_known_to_revoked_peers() -> TestResult {
    let f = Fixture::new()?;
    let mut chain = f.chain()?;
    chain.push(f.entry(&chain, 2, 1, 3, MemberOperation::RevokeDevice, 0)?);
    assert!(f.verify(&chain, &Checkpoint::default()).is_err());
    Ok(())
}

#[test]
fn both_root_signatures_and_writer_domain_are_required() -> TestResult {
    let f = Fixture::new()?;
    let good = f.chain()?;
    for attack in 0..4 {
        let mut entry = good[0].clone();
        match attack {
            0 => {
                entry.signature = "00".repeat(64);
                entry.writer_signature = hex_encode(
                    &f.devices[0].sign_bytes(writer_message(&entry, &f.sub).as_bytes())?,
                );
            }
            1 => {
                entry.change.root_signature[0] ^= 1;
                resign(&mut entry, &f, &f.devices[0])?;
            }
            2 => {
                let legacy = format!(
                    "gleanit/roster/v1:{}:{}:{}:{}:{}",
                    hex_encode(&f.sub),
                    f.agent,
                    entry.height,
                    entry.parent,
                    hex_encode(&entry.change.root_signature)
                );
                entry.signature = hex_encode(
                    &SigningKey::from_bytes(f.root.as_bytes())
                        .sign(legacy.as_bytes())
                        .to_bytes(),
                );
                entry.writer_signature = hex_encode(
                    &f.devices[0].sign_bytes(writer_message(&entry, &f.sub).as_bytes())?,
                );
            }
            _ => {
                let wrong_domain = writer_message(&entry, &f.sub)
                    .replace("gleanit/roster-writer/v1", "gleanit/roster/v2");
                entry.writer_signature =
                    hex_encode(&f.devices[0].sign_bytes(wrong_domain.as_bytes())?);
            }
        }
        assert!(
            f.verify(&[entry], &Checkpoint::default()).is_err(),
            "attack {attack}"
        );
    }
    Ok(())
}

#[test]
fn commitment_tampering_and_noncanonical_hex_are_rejected() -> TestResult {
    let f = Fixture::new()?;
    let good = f.chain()?;
    for field in [
        "signature",
        "writer_signature",
        "epoch_key_commitment",
        "parent",
    ] {
        let mut value = serde_json::to_value(&good[1])?;
        let original = value[field].as_str().ok_or("missing hex")?.to_owned();
        for bad in [
            original.to_uppercase(),
            "00".into(),
            "gg".repeat(original.len() / 2),
        ] {
            value[field] = json!(bad);
            let mut chain = good[..1].to_vec();
            chain.push(serde_json::from_value(value.clone())?);
            assert!(
                f.verify(&chain, &Checkpoint::default()).is_err(),
                "field {field}"
            );
        }
    }
    let mut chain = good.clone();
    chain[0].epoch_key_commitment = "ff".repeat(32);
    assert!(f.verify(&chain, &Checkpoint::default()).is_err());
    // Even a root+writer-signed malformed commitment must not enter the mapping.
    let mut entry = good[0].clone();
    entry.epoch_key_commitment = "AA".repeat(32);
    resign(&mut entry, &f, &f.devices[0])?;
    assert!(f.verify(&[entry], &Checkpoint::default()).is_err());
    Ok(())
}

#[test]
fn epoch_jumps_rollbacks_and_zero_are_rejected() -> TestResult {
    let f = Fixture::new()?;
    let good = f.chain()?;
    for epoch in [0, 1, 3, MAX_SAFE] {
        let mut chain = good[..2].to_vec();
        chain.push(f.entry(&chain, 1, 0, epoch, MemberOperation::RevokeDevice, 1)?);
        assert!(f.verify(&chain, &Checkpoint::default()).is_err());
    }
    for epoch in [0, 2, MAX_SAFE] {
        let entry = f.entry(&[], 0, 0, epoch, MemberOperation::AddDevice, 0)?;
        assert!(f.verify(&[entry], &Checkpoint::default()).is_err());
    }
    let mut chain = good[..3].to_vec();
    chain.push(f.entry(&chain, 1, 2, 1, MemberOperation::AddDevice, 1)?);
    assert!(f.verify(&chain, &Checkpoint::default()).is_err());
    Ok(())
}

#[test]
fn unsafe_integers_fail_sign_and_replay_without_overflow() -> TestResult {
    let f = Fixture::new()?;
    let good = f.chain()?;
    for height in [MAX_SAFE, MAX_SAFE + 1, u64::MAX] {
        let previous = Checkpoint {
            height,
            tip: "00".repeat(32),
        };
        assert!(
            RosterEntry::sign(
                &f.root,
                &f.devices[0],
                &f.keys[0],
                &f.sub,
                &previous,
                good[0].change.clone()
            )
            .is_err()
        );
        let mut entry = good[0].clone();
        entry.height = height;
        resign(&mut entry, &f, &f.devices[0])?;
        assert!(f.verify(&[entry], &Checkpoint::default()).is_err());
        assert!(f.verify(&good, &previous).is_err());
    }
    for epoch in [MAX_SAFE + 1, u64::MAX] {
        let mut entry = good[0].clone();
        entry.change = f.root.sign_membership_change(
            f.agent,
            Epoch::new(epoch),
            MemberOperation::AddDevice,
            &f.devices[0].public_record(),
        )?;
        assert!(
            RosterEntry::sign(
                &f.root,
                &f.devices[0],
                &f.keys[0],
                &f.sub,
                &Checkpoint::default(),
                entry.change.clone()
            )
            .is_err()
        );
        resign(&mut entry, &f, &f.devices[0])?;
        assert!(f.verify(&[entry], &Checkpoint::default()).is_err());
    }
    let value = serde_json::to_string(&good[0])?;
    for bad in ["-1", "1.5", "1e0", "\"1\""] {
        assert!(
            serde_json::from_str::<RosterEntry>(&value.replacen(
                "\"height\":1",
                &format!("\"height\":{bad}"),
                1
            ))
            .is_err()
        );
    }
    Ok(())
}

#[test]
fn revoked_ids_and_ed25519_keys_cannot_be_reused() -> TestResult {
    let f = Fixture::new()?;
    let good = f.chain()?;
    for reuse_id in [true, false] {
        let mut target = f.devices[2].public_record();
        if reuse_id {
            target.device_id = f.devices[0].device_id();
        } else {
            target.ed25519_pubkey = *f.devices[0].ed25519_public_key();
        }
        let mut chain = good[..3].to_vec();
        let change = f.root.sign_membership_change(
            f.agent,
            Epoch::new(2),
            MemberOperation::AddDevice,
            &target,
        )?;
        chain.push(RosterEntry::sign(
            &f.root,
            &f.devices[1],
            &f.keys[1],
            &f.sub,
            &head(&chain[2])?,
            change,
        )?);
        assert!(f.verify(&chain, &Checkpoint::default()).is_err());
    }
    Ok(())
}

#[test]
fn cap_remains_sixteen_active_devices() -> TestResult {
    let f = Fixture::new()?;
    let mut chain = f.chain()?[..1].to_vec();
    for n in 2..=17 {
        let target = device(n)?;
        let previous = head(chain.last().ok_or("empty chain")?)?;
        let change = f.root.sign_membership_change(
            f.agent,
            Epoch::new(1),
            MemberOperation::AddDevice,
            &target.public_record(),
        )?;
        chain.push(RosterEntry::sign(
            &f.root,
            &f.devices[0],
            &f.keys[0],
            &f.sub,
            &previous,
            change,
        )?);
        assert_eq!(f.verify(&chain, &Checkpoint::default()).is_ok(), n <= 16);
    }
    Ok(())
}

#[test]
fn retained_checkpoint_rejects_rollback_and_valid_forks() -> TestResult {
    let f = Fixture::new()?;
    let chain = f.chain()?;
    let floor = f.verify(&chain, &Checkpoint::default())?.checkpoint;
    assert!(f.verify(&chain[..3], &floor).is_err());
    let first = head(&chain[0])?;
    let fork = f.entry(&[], 1, 1, 1, MemberOperation::AddDevice, 0)?;
    assert!(
        f.verify(std::slice::from_ref(&fork), &Checkpoint::default())
            .is_ok()
    );
    assert!(f.verify(&[fork], &first).is_err());
    let mut broken = chain.clone();
    broken[1].parent = "ff".repeat(32);
    resign(&mut broken[1], &f, &f.devices[0])?;
    assert!(f.verify(&broken, &Checkpoint::default()).is_err());
    assert!(f.verify(&[], &Checkpoint::default()).is_err());
    Ok(())
}

#[test]
fn owner_agent_and_root_are_independently_bound() -> TestResult {
    let f = Fixture::new()?;
    let chain = f.chain()?;
    let floor = Checkpoint::default();
    assert!(
        verify_prefix(
            &seed("other owner"),
            f.agent,
            &f.root.verifying_key_bytes()?,
            &floor,
            &chain
        )
        .is_err()
    );
    assert!(
        verify_prefix(
            &f.sub,
            AgentId::from_bytes([43; 16]),
            &f.root.verifying_key_bytes()?,
            &floor,
            &chain
        )
        .is_err()
    );
    assert!(
        verify_prefix(
            &f.sub,
            f.agent,
            &AccountRootKey::from_bytes(seed("other root")).verifying_key_bytes()?,
            &floor,
            &chain
        )
        .is_err()
    );
    Ok(())
}

#[test]
fn v1_and_missing_v2_fields_have_no_fallback() -> TestResult {
    let old: Value = serde_json::from_str(include_str!("../../../spec/vectors/roster_v1.json"))?;
    assert!(serde_json::from_value::<Vec<RosterEntry>>(old["entries"].clone()).is_err());
    let f = Fixture::new()?;
    for field in [
        "writer_device_id",
        "epoch_key_commitment",
        "writer_signature",
    ] {
        let mut value = serde_json::to_value(&f.chain()?[0])?;
        value.as_object_mut().ok_or("not object")?.remove(field);
        assert!(
            serde_json::from_value::<RosterEntry>(value).is_err(),
            "field {field}"
        );
    }
    Ok(())
}

#[test]
fn synthetic_cross_language_vector_matches_contract_and_replays() -> TestResult {
    let f = Fixture::new()?;
    let entries = f.chain()?;
    let mut expected_prefixes = Vec::new();
    for n in 1..=entries.len() {
        let state = f.verify(&entries[..n], &Checkpoint::default())?;
        let commitments: BTreeMap<_, _> = state
            .epoch_key_commitments
            .iter()
            .map(|(e, c)| (e.get().to_string(), hex_encode(c)))
            .collect();
        expected_prefixes.push(json!({"checkpoint": state.checkpoint, "epoch": state.epoch, "active_device_ids": state.active.keys().collect::<Vec<_>>(), "epoch_key_commitments": commitments}));
    }
    let generated = json!({
        "description": "Synthetic public roster v2 interoperability vector; no runtime secrets. Seed derivation exists only in crates/gleanit-crypto/tests/roster.rs.",
        "sub_hash": hex_encode(&f.sub), "agent_id": f.agent, "root": hex_encode(&f.root.verifying_key_bytes()?),
        "entries": entries, "expected_prefixes": expected_prefixes,
        "root_messages": entries.iter().map(|e| root_message(e, &f.sub)).collect::<Vec<_>>(),
        "writer_messages": entries.iter().map(|e| writer_message(e, &f.sub)).collect::<Vec<_>>()
    });
    let vector: Value = serde_json::from_str(include_str!("../../../spec/vectors/roster_v2.json"))?;
    assert_eq!(generated, vector);
    let decoded: Vec<RosterEntry> = serde_json::from_value(vector["entries"].clone())?;
    assert_eq!(
        f.verify(&decoded, &Checkpoint::default())?.checkpoint,
        head(&entries[3])?
    );
    for entry in &entries {
        let mut independently_signed = entry.clone();
        let writer = if entry.height <= 2 {
            &f.devices[0]
        } else {
            &f.devices[1]
        };
        resign(&mut independently_signed, &f, writer)?;
        assert_eq!(*entry, independently_signed);
    }
    Ok(())
}
