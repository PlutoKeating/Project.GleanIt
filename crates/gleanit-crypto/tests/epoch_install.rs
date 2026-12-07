#![forbid(unsafe_code)]

use std::{collections::BTreeMap, error::Error};

use gleanit_crypto::{AccountRootKey, DeviceIdentity, EpochKey, EpochKeyRing, MemberOperation};
use gleanit_types::{AgentId, DeviceId, Epoch};

type TestResult = Result<(), Box<dyn Error>>;

fn fixture() -> Result<(AccountRootKey, DeviceIdentity, EpochKeyRing), Box<dyn Error>> {
    let root = AccountRootKey::from_bytes([1; 32]);
    let device = DeviceIdentity::from_seeds(DeviceId::new_v4(), [2; 32], [3; 32])?;
    let ring = EpochKeyRing::new_genesis(AgentId::new_v4(), &root, device.public_record())?;
    Ok((root, device, ring))
}

#[test]
fn future_key_cannot_advance_membership_epoch() -> TestResult {
    let (_, device, mut ring) = fixture()?;
    let wrapped = ring
        .wrapped_entry_for(Epoch::new(1), device.device_id())
        .cloned();
    assert!(
        ring.insert_epoch_key(Epoch::new(2), EpochKey::from_bytes([4; 32]))
            .is_err()
    );
    assert_eq!(ring.current_epoch(), Epoch::new(1));
    assert!(ring.epoch_key(Epoch::new(2)).is_none());
    assert_eq!(
        ring.wrapped_entry_for(Epoch::new(1), device.device_id()),
        wrapped.as_ref()
    );
    Ok(())
}

#[test]
fn conflicting_key_cannot_replace_an_installed_key() -> TestResult {
    let (_, device, mut ring) = fixture()?;
    let original = ring
        .current_epoch_key()
        .ok_or("missing genesis key")?
        .clone();
    let wrapped = ring
        .wrapped_entry_for(Epoch::new(1), device.device_id())
        .cloned();
    assert!(
        ring.insert_epoch_key(Epoch::new(1), EpochKey::from_bytes([4; 32]))
            .is_err()
    );
    assert!(ring.current_epoch_key() == Some(&original));
    assert_eq!(
        ring.wrapped_entry_for(Epoch::new(1), device.device_id()),
        wrapped.as_ref()
    );
    Ok(())
}

#[test]
fn restore_rejects_keys_beyond_signed_membership_history() -> TestResult {
    let (root, device, ring) = fixture()?;
    let keys = BTreeMap::from([(Epoch::new(2), EpochKey::from_bytes([4; 32]))]);
    assert!(
        EpochKeyRing::restore_verified(
            ring.agent_id(),
            root.verifying_key_bytes()?,
            &[device.public_record()],
            ring.membership_log().to_vec(),
            keys,
        )
        .is_err()
    );
    Ok(())
}

#[test]
fn supplied_genesis_key_matches_wrapper_and_repeat_is_a_noop() -> TestResult {
    let (root, device, _) = fixture()?;
    let key = EpochKey::from_bytes([5; 32]);
    let mut ring = EpochKeyRing::new_genesis_with_key(
        AgentId::new_v4(),
        &root,
        device.public_record(),
        key.clone(),
    )?;
    let wrapped = ring
        .wrapped_entry_for(Epoch::new(1), device.device_id())
        .ok_or("missing wrapper")?
        .clone();
    assert!(EpochKeyRing::unwrap_for_device(&device, &wrapped)? == key);
    assert!(ring.current_epoch_key() == Some(&key));
    let history = ring.membership_log().to_vec();
    ring.insert_epoch_key(Epoch::new(1), key)?;
    assert_eq!(ring.current_epoch(), Epoch::new(1));
    assert_eq!(ring.membership_log(), history);
    assert_eq!(
        ring.wrapped_entry_for(Epoch::new(1), device.device_id()),
        Some(&wrapped)
    );
    Ok(())
}

#[test]
fn authorized_missing_current_key_wraps_only_active_devices() -> TestResult {
    let (root, a, mut original) = fixture()?;
    let b = DeviceIdentity::from_seeds(DeviceId::new_v4(), [6; 32], [7; 32])?;
    let c = DeviceIdentity::from_seeds(DeviceId::new_v4(), [8; 32], [9; 32])?;
    original.add_device(&root, b.public_record())?;
    original.add_device(&root, c.public_record())?;
    original.revoke_device(&root, c.device_id())?;
    let history = original.membership_log().to_vec();
    let mut restored = EpochKeyRing::restore_verified(
        original.agent_id(),
        root.verifying_key_bytes()?,
        &[a.public_record(), b.public_record()],
        history.clone(),
        BTreeMap::new(),
    )?;
    assert_eq!(restored.current_epoch(), Epoch::new(2));
    assert!(restored.current_epoch_key().is_none());
    assert!(
        restored
            .wrapped_entry_for(Epoch::new(2), a.device_id())
            .is_none()
    );
    let key = original
        .current_epoch_key()
        .ok_or("missing epoch 2")?
        .clone();
    restored.insert_epoch_key(Epoch::new(2), key.clone())?;
    for device in [&a, &b] {
        let wrapped = restored
            .wrapped_entry_for(Epoch::new(2), device.device_id())
            .ok_or("missing installed wrapper")?
            .clone();
        assert!(EpochKeyRing::unwrap_for_device(device, &wrapped)? == key);
        restored.insert_epoch_key(Epoch::new(2), key.clone())?;
        assert_eq!(
            restored.wrapped_entry_for(Epoch::new(2), device.device_id()),
            Some(&wrapped)
        );
    }
    assert!(
        restored
            .wrapped_entry_for(Epoch::new(2), c.device_id())
            .is_none()
    );
    let old_key = original
        .epoch_key(Epoch::new(1))
        .ok_or("missing epoch 1")?
        .clone();
    restored.insert_epoch_key(Epoch::new(1), old_key.clone())?;
    restored.insert_epoch_key(Epoch::new(1), old_key.clone())?;
    assert!(restored.epoch_key(Epoch::new(1)) == Some(&old_key));
    assert_eq!(restored.current_epoch(), Epoch::new(2));
    assert_eq!(restored.membership_log(), history);
    assert!(
        restored
            .insert_epoch_key(Epoch::new(1), EpochKey::from_bytes([10; 32]))
            .is_err()
    );
    Ok(())
}

#[test]
fn replayed_signed_add_cannot_revive_a_revoked_device_or_wrap_epoch_two() -> TestResult {
    let (root, a, mut ring) = fixture()?;
    let b = DeviceIdentity::from_seeds(DeviceId::new_v4(), [11; 32], [12; 32])?;
    let old_add = ring.add_device(&root, b.public_record())?;
    ring.revoke_device(&root, b.device_id())?;
    let mut replayed = ring.membership_log().to_vec();
    replayed.push(old_add);
    let keys = BTreeMap::from([(
        Epoch::new(2),
        ring.current_epoch_key().ok_or("missing epoch 2")?.clone(),
    )]);
    assert!(
        EpochKeyRing::restore_verified(
            ring.agent_id(),
            root.verifying_key_bytes()?,
            &[a.public_record(), b.public_record()],
            replayed,
            keys,
        )
        .is_err(),
        "old signed Add must not reauthorize B or produce a current-key wrapper"
    );
    Ok(())
}

#[test]
fn signed_membership_transitions_require_genesis_current_add_and_next_revoke() -> TestResult {
    let (root, a, ring) = fixture()?;
    let agent = ring.agent_id();
    let b = DeviceIdentity::from_seeds(DeviceId::new_v4(), [13; 32], [14; 32])?;
    let genesis = ring
        .membership_log()
        .first()
        .ok_or("missing genesis")?
        .clone();
    let sign = |epoch, op, device: &DeviceIdentity| {
        root.sign_membership_change(agent, Epoch::new(epoch), op, &device.public_record())
    };
    let add_b = sign(1, MemberOperation::AddDevice, &b)?;
    let revoke_b = sign(2, MemberOperation::RevokeDevice, &b)?;
    let cases = [
        (
            "non-genesis add",
            vec![sign(2, MemberOperation::AddDevice, &a)?],
        ),
        (
            "revoke first",
            vec![sign(2, MemberOperation::RevokeDevice, &b)?, genesis.clone()],
        ),
        (
            "add advances epoch",
            vec![genesis.clone(), sign(2, MemberOperation::AddDevice, &b)?],
        ),
        (
            "revoke same epoch",
            vec![
                genesis.clone(),
                add_b.clone(),
                sign(1, MemberOperation::RevokeDevice, &b)?,
            ],
        ),
        (
            "revoke skips epoch",
            vec![
                genesis.clone(),
                add_b.clone(),
                sign(3, MemberOperation::RevokeDevice, &b)?,
            ],
        ),
        ("revoke unknown", vec![genesis.clone(), revoke_b.clone()]),
        (
            "duplicate active add",
            vec![genesis.clone(), add_b.clone(), add_b.clone()],
        ),
        (
            "readd revoked id at current epoch",
            vec![
                genesis.clone(),
                add_b.clone(),
                revoke_b.clone(),
                sign(2, MemberOperation::AddDevice, &b)?,
            ],
        ),
        (
            "revoke last device",
            vec![
                genesis.clone(),
                sign(2, MemberOperation::RevokeDevice, &a)?,
                sign(2, MemberOperation::AddDevice, &b)?,
            ],
        ),
    ];
    for (name, log) in cases {
        assert!(
            EpochKeyRing::restore_verified(
                agent,
                root.verifying_key_bytes()?,
                &[a.public_record(), b.public_record()],
                log,
                BTreeMap::new()
            )
            .is_err(),
            "{name}"
        );
    }
    let impostor = DeviceIdentity::from_seeds(b.device_id(), [15; 32], [16; 32])?;
    assert!(
        EpochKeyRing::restore_verified(
            agent,
            root.verifying_key_bytes()?,
            &[a.public_record()],
            vec![
                genesis,
                add_b,
                sign(2, MemberOperation::RevokeDevice, &impostor)?
            ],
            BTreeMap::new()
        )
        .is_err(),
        "revoke must match the original signed public keys even if its record is omitted"
    );
    Ok(())
}

#[test]
fn restore_rejects_reused_signing_keys_and_more_than_sixteen_active_members() -> TestResult {
    let (root, a, mut ring) = fixture()?;
    let b = DeviceIdentity::from_seeds(DeviceId::new_v4(), [17; 32], [18; 32])?;
    ring.add_device(&root, b.public_record())?;
    ring.revoke_device(&root, b.device_id())?;
    let reused = DeviceIdentity::from_seeds(DeviceId::new_v4(), [17; 32], [19; 32])?;
    let mut log = ring.membership_log().to_vec();
    log.push(root.sign_membership_change(
        ring.agent_id(),
        Epoch::new(2),
        MemberOperation::AddDevice,
        &reused.public_record(),
    )?);
    assert!(
        EpochKeyRing::restore_verified(
            ring.agent_id(),
            root.verifying_key_bytes()?,
            &[a.public_record(), reused.public_record()],
            log,
            BTreeMap::new()
        )
        .is_err()
    );

    let mut records = vec![a.public_record()];
    let mut log = vec![
        ring.membership_log()
            .first()
            .ok_or("missing genesis")?
            .clone(),
    ];
    for seed in 30..46 {
        let device = DeviceIdentity::from_seeds(DeviceId::new_v4(), [seed; 32], [seed + 1; 32])?;
        let record = device.public_record();
        log.push(root.sign_membership_change(
            ring.agent_id(),
            Epoch::new(1),
            MemberOperation::AddDevice,
            &record,
        )?);
        records.push(record);
        let restored = EpochKeyRing::restore_verified(
            ring.agent_id(),
            root.verifying_key_bytes()?,
            &records,
            log.clone(),
            BTreeMap::new(),
        );
        assert_eq!(
            restored.is_ok(),
            records.len() <= 16,
            "active count {}",
            records.len()
        );
    }
    Ok(())
}
