#![forbid(unsafe_code)]

use gleanit_crypto::{
    AccountRootKey, DeviceIdentity, EntryKey, EpochKey, EpochKeyRing, PackCompartment, open_entry,
    roster::{Checkpoint, RosterEntry, verify_prefix},
    seal_entry,
};
use gleanit_daemon::peer_key_material::{PageBuilder, SourceBinding, VerifiedMaterial, apply_page};
use gleanit_ewave::journal::{self, SEA_CHANGE_KIND, SeaChangeEvent, SeaDelta, SeaLayer};
use gleanit_fabric::peer_keys::{KeyKind, KeyRequest, KeyScope};
use gleanit_spine::{MaterializedStore, RusqliteWalStore, SpineEngine};
use gleanit_types::{AgentId, DeviceId, HlcTimestamp};
use std::{error::Error, fs, path::PathBuf};

type TestResult = Result<(), Box<dyn Error>>;
type Spine = SpineEngine<RusqliteWalStore>;
struct Fixture {
    dir: PathBuf,
    a: Spine,
    b: Spine,
    material: VerifiedMaterial,
    scope: KeyScope,
    entries: Vec<RosterEntry>,
}

#[test]
fn cached_retry_is_read_only_and_rejects_erasure_key_change_and_forged_page() -> TestResult {
    use gleanit_crypto::hex_encode;
    let mut f = fixture()?;
    put(&mut f.a, "a")?;
    put(&mut f.a, "b")?;
    let mut builder = PageBuilder::default();
    let mut req = request(&f, KeyKind::EntryKeys);
    req.limit = 1;
    let mut cached = builder.build(&f.a, &f.material, &f.scope, &req, None)?;
    cached.sign(&f.scope, f.a.local_device())?;
    let bytes = serde_json::to_vec(&cached)?;
    // The first request has snapshot=None. Revalidation must use the reply's
    // snapshot, never allocate exchanges or reseal while checking an exact retry.
    for _ in 0..40 {
        builder.revalidate_cached(&f.a, &f.material, &f.scope, &req, &cached, None)?;
    }
    assert_eq!(bytes, serde_json::to_vec(&cached)?);
    let mut forged = cached.clone();
    forged.heads.clear();
    assert!(
        builder
            .revalidate_cached(&f.a, &f.material, &f.scope, &req, &forged, None)
            .is_err()
    );
    let mut wrong = req.clone();
    wrong.limit = 2;
    assert!(
        builder
            .revalidate_cached(&f.a, &f.material, &f.scope, &wrong, &cached, None)
            .is_err()
    );
    let next = KeyRequest {
        snapshot_id: Some(cached.snapshot_id.clone()),
        cursor: cached.next_cursor.clone(),
        page_index: 1,
        ..req.clone()
    };
    let second = builder.build(&f.a, &f.material, &f.scope, &next, None)?;
    assert_eq!(second.items.len(), 1);
    builder.revalidate_cached(&f.a, &f.material, &f.scope, &next, &second, None)?;
    assert!(
        builder
            .revalidate_cached(&f.a, &f.material, &f.scope, &req, &cached, None)
            .is_err()
    );
    let key =
        f.a.store()
            .get_private_blob("sea.entry-key/memory/b")?
            .ok_or("key")?;
    f.a.store_mut()
        .put_private_blob("sea.entry-key/memory/b", &hex_encode(&[99; 32]))?;
    let error = builder
        .revalidate_cached(&f.a, &f.material, &f.scope, &next, &second, None)
        .err()
        .ok_or("key expiry")?;
    assert!(error.to_string().contains("snapshot_expired"));
    f.a.store_mut()
        .put_private_blob("sea.entry-key/memory/b", &key)?;
    append(
        &mut f.a,
        vec![SeaDelta::EntryRemove {
            layer: SeaLayer::Memory,
            id: "a".into(),
        }],
    )?;
    let error = builder
        .revalidate_cached(&f.a, &f.material, &f.scope, &next, &second, None)
        .err()
        .ok_or("erase expiry")?;
    assert!(error.to_string().contains("snapshot_expired"));
    Ok(())
}

fn install_roster(f: &mut Fixture, ring: EpochKeyRing, entries: Vec<RosterEntry>) -> TestResult {
    let root = *ring.root_verifying_key();
    let cp = verify_prefix(
        &f.scope.subject,
        f.scope.agent_id,
        &root,
        &Checkpoint::default(),
        &entries,
    )?
    .checkpoint;
    f.material = VerifiedMaterial::new(
        SourceBinding {
            authority: f.scope.authority,
            subject: f.scope.subject,
            agent_id: f.scope.agent_id,
            root,
        },
        cp.clone(),
        entries.clone(),
    )?;
    f.scope.checkpoint = cp;
    f.entries = entries;
    *f.a.epoch_ring_mut() = ring;
    Ok(())
}

fn add_peer(f: &mut Fixture) -> TestResult {
    let root = AccountRootKey::from_bytes([1; 32]);
    let device = DeviceIdentity::from_seeds(DeviceId::new_v4(), [50; 32], [51; 32])?;
    let mut ring = f.a.epoch_ring().clone();
    let change = ring.add_device(&root, device.public_record())?;
    let mut entries = f.entries.clone();
    entries.push(RosterEntry::sign(
        &root,
        f.a.local_device(),
        ring.current_epoch_key().ok_or("key")?,
        &f.scope.subject,
        &f.scope.checkpoint,
        change,
    )?);
    install_roster(f, ring, entries)
}

#[test]
fn cached_retry_rejects_authorization_change_and_stale_material() -> TestResult {
    let mut f = fixture()?;
    put(&mut f.a, "a")?;
    let req = request(&f, KeyKind::EntryKeys);
    let mut builder = PageBuilder::default();
    let cached = builder.build(&f.a, &f.material, &f.scope, &req, None)?;
    let old_scope = f.scope.clone();
    add_peer(&mut f)?;
    for scope in [&old_scope, &f.scope] {
        let err = builder
            .revalidate_cached(&f.a, &f.material, scope, &req, &cached, None)
            .err()
            .ok_or("authorization expiry")?;
        assert!(err.to_string().contains("snapshot_expired"));
    }
    Ok(())
}

fn prepared_root(
    f: &Fixture,
) -> Result<gleanit_daemon::peer_key_material::PreparedPairRoot, Box<dyn Error>> {
    use gleanit_daemon::peer_key_material::prepare_pair_root;
    Ok(prepare_pair_root(
        &f.a,
        &f.material,
        approved_pair(f),
        &AccountRootKey::from_bytes([1; 32]),
    )?)
}

fn approved_pair(f: &Fixture) -> gleanit_daemon::peer_key_material::ApprovedPair {
    gleanit_daemon::peer_key_material::ApprovedPair {
        scope: f.scope.clone(),
        pairing_id: "aa".repeat(32),
        sender: f.a.local_device().device_id(),
        recipient: f.b.local_device().public_record(),
    }
}

#[test]
fn prepared_root_local_roundtrip_restarts_from_sender_seeds_without_root_unlock() -> TestResult {
    use gleanit_daemon::peer_key_material::{PreparedPairRoot, open_pair_root, prepare_pair_root};
    let f = fixture()?;
    let root = AccountRootKey::from_bytes([1; 32]);
    let pin = root.verifying_key_bytes()?;
    let prepared = prepare_pair_root(&f.a, &f.material, approved_pair(&f), &root)?;
    let mut req = request(&f, KeyKind::PairRoot);
    req.pairing_id = Some("aa".repeat(32));
    let original =
        PageBuilder::default().build(&f.a, &f.material, &f.scope, &req, Some(&prepared))?;
    let bytes = prepared.export_local(&f.a, &f.material, &f.scope)?;
    assert!(!bytes.windows(32).any(|w| w == root.as_bytes()));
    assert!(
        !String::from_utf8_lossy(&bytes).contains(&gleanit_crypto::hex_encode(root.as_bytes()))
    );
    drop(prepared);
    drop(root);
    let device = DeviceIdentity::from_seeds(f.a.local_device().device_id(), [2; 32], [3; 32])?;
    let records: Vec<_> =
        f.a.epoch_ring()
            .active_devices()
            .values()
            .cloned()
            .collect();
    let ring = f
        .material
        .restore_candidate(&records, std::collections::BTreeMap::new())?;
    let resumed = SpineEngine::new(
        f.scope.agent_id,
        device,
        ring,
        HlcTimestamp::from_parts(100, 0, 1),
        RusqliteWalStore::open(&f.dir.join("resumed.sqlite"))?,
    )?;
    let restored = PreparedPairRoot::restore_local(
        &resumed,
        &f.material,
        &f.scope,
        approved_pair(&f),
        &bytes,
    )?;
    let page =
        PageBuilder::default().build(&resumed, &f.material, &f.scope, &req, Some(&restored))?;
    assert_eq!(original.items, page.items);
    assert_eq!(
        open_pair_root(
            &page,
            &f.scope,
            &pin,
            &"aa".repeat(32),
            resumed.local_device().device_id(),
            f.b.local_device()
        )?
        .verifying_key_bytes()?,
        pin
    );
    Ok(())
}

#[test]
fn local_root_restore_requires_original_approval_scope_and_sender_identity() -> TestResult {
    use gleanit_daemon::peer_key_material::PreparedPairRoot;
    let f = fixture()?;
    let prepared = prepared_root(&f)?;
    let bytes = prepared.export_local(&f.a, &f.material, &f.scope)?;
    for which in 0..8 {
        let mut approval = approved_pair(&f);
        match which {
            0 => approval.pairing_id = "bb".repeat(32),
            1 => approval.recipient = f.a.local_device().public_record(),
            2 => approval.sender = f.b.local_device().device_id(),
            3 => approval.scope.authority = [99; 32],
            4 => approval.scope.subject = [99; 32],
            5 => approval.scope.checkpoint = Checkpoint::default(),
            6 => approval.recipient.ed25519_pubkey[0] ^= 1,
            _ => approval.recipient.xwing_pubkey[0] ^= 1,
        }
        let error = PreparedPairRoot::restore_local(&f.a, &f.material, &f.scope, approval, &bytes)
            .err()
            .ok_or("approval must match")?;
        assert_eq!(
            format!("{error:?}"),
            "IntegrityViolation { detail: \"prepared pair root local restore rejected\" }"
        );
    }
    for (index, (ed, xwing)) in [([99; 32], [3; 32]), ([2; 32], [99; 32])]
        .into_iter()
        .enumerate()
    {
        let wrong = DeviceIdentity::from_seeds(f.a.local_device().device_id(), ed, xwing)?;
        let source = SpineEngine::new(
            f.scope.agent_id,
            wrong,
            f.a.epoch_ring().clone(),
            HlcTimestamp::from_parts(100, 0, 1),
            RusqliteWalStore::open(&f.dir.join(format!("wrong-{index}.sqlite")))?,
        )?;
        assert!(
            PreparedPairRoot::restore_local(
                &source,
                &f.material,
                &f.scope,
                approved_pair(&f),
                &bytes
            )
            .is_err()
        );
    }
    for scope in [
        KeyScope {
            agent_id: AgentId::new_v4(),
            ..f.scope.clone()
        },
        KeyScope {
            authority: [99; 32],
            ..f.scope.clone()
        },
        KeyScope {
            subject: [99; 32],
            ..f.scope.clone()
        },
    ] {
        assert!(
            PreparedPairRoot::restore_local(&f.a, &f.material, &scope, approved_pair(&f), &bytes)
                .is_err()
        );
    }
    assert!(
        PreparedPairRoot::restore_local(&f.b, &f.material, &f.scope, approved_pair(&f), &bytes)
            .is_err()
    );
    let deployment = KeyScope {
        authority: [90; 32],
        ..f.scope.clone()
    };
    let material = VerifiedMaterial::new(
        SourceBinding {
            authority: deployment.authority,
            subject: deployment.subject,
            agent_id: deployment.agent_id,
            root: *f.a.epoch_ring().root_verifying_key(),
        },
        deployment.checkpoint.clone(),
        f.entries.clone(),
    )?;
    let mut approval = approved_pair(&f);
    approval.scope = deployment.clone();
    assert!(
        PreparedPairRoot::restore_local(&f.a, &material, &deployment, approval, &bytes).is_err()
    );
    let wrong_ring = EpochKeyRing::new_genesis(
        f.scope.agent_id,
        &AccountRootKey::from_bytes([99; 32]),
        f.a.local_device().public_record(),
    )?;
    let source = SpineEngine::new(
        f.scope.agent_id,
        f.a.local_device().clone(),
        wrong_ring,
        HlcTimestamp::from_parts(100, 0, 1),
        RusqliteWalStore::open(&f.dir.join("wrong-root.sqlite"))?,
    )?;
    assert!(
        PreparedPairRoot::restore_local(&source, &f.material, &f.scope, approved_pair(&f), &bytes)
            .is_err()
    );
    Ok(())
}

#[test]
fn local_root_restores_on_advanced_chain_preserving_original_approval_and_ciphertext() -> TestResult
{
    use gleanit_daemon::peer_key_material::PreparedPairRoot;
    let mut f = fixture()?;
    let prepared = prepared_root(&f)?;
    let original_scope = f.scope.clone();
    let mut req = request(&f, KeyKind::PairRoot);
    req.pairing_id = Some("aa".repeat(32));
    let original =
        PageBuilder::default().build(&f.a, &f.material, &f.scope, &req, Some(&prepared))?;
    let bytes = prepared.export_local(&f.a, &f.material, &f.scope)?;
    drop(prepared);
    add_peer(&mut f)?;
    let mut approval = approved_pair(&f);
    approval.scope = original_scope.clone();
    let restored = PreparedPairRoot::restore_local(&f.a, &f.material, &f.scope, approval, &bytes)?;
    req.checkpoint = f.scope.checkpoint.clone();
    let page = PageBuilder::default().build(&f.a, &f.material, &f.scope, &req, Some(&restored))?;
    assert_eq!(original.items, page.items);
    let advanced = restored.export_local(&f.a, &f.material, &f.scope)?;
    drop(restored);
    let mut approval = approved_pair(&f);
    approval.scope = original_scope;
    let again = PreparedPairRoot::restore_local(&f.a, &f.material, &f.scope, approval, &advanced)?;
    assert_eq!(
        original.items,
        PageBuilder::default()
            .build(&f.a, &f.material, &f.scope, &req, Some(&again))?
            .items
    );
    assert!(
        PreparedPairRoot::restore_local(&f.a, &f.material, &f.scope, approved_pair(&f), &advanced)
            .is_err()
    );
    Ok(())
}

#[test]
fn local_root_rejects_ciphertext_tampering_and_unauthenticated_public_key_resealing() -> TestResult
{
    use gleanit_crypto::{DeviceSealedSecret, open_for_device, seal_for_device};
    use gleanit_daemon::peer_key_material::PreparedPairRoot;
    let f = fixture()?;
    let prepared = prepared_root(&f)?;
    let bytes = prepared.export_local(&f.a, &f.material, &f.scope)?;
    let mut envelope: DeviceSealedSecret = serde_json::from_slice(&bytes)?;
    let name = "pair/".to_owned() + &"aa".repeat(32) + "/prepared-root-local-v1";
    let plaintext = open_for_device(f.scope.agent_id, f.a.local_device(), &name, &envelope)?;
    assert!(!String::from_utf8_lossy(&plaintext).contains(&gleanit_crypto::hex_encode(&[1; 32])));
    let mut forged: serde_json::Value = serde_json::from_slice(&plaintext)?;
    forged["payload"]["item"]["sealed"]["ciphertext_hex"] =
        serde_json::Value::String("00".repeat(48));
    let forged = seal_for_device(
        f.scope.agent_id,
        &f.a.local_device().public_record(),
        &name,
        &serde_json::to_vec(&forged)?,
    )?;
    assert!(
        PreparedPairRoot::restore_local(
            &f.a,
            &f.material,
            &f.scope,
            approved_pair(&f),
            &serde_json::to_vec(&forged)?
        )
        .is_err()
    );
    let replacement = if envelope.ciphertext_hex.starts_with('0') {
        "1"
    } else {
        "0"
    };
    envelope.ciphertext_hex.replace_range(..1, replacement);
    assert!(
        PreparedPairRoot::restore_local(
            &f.a,
            &f.material,
            &f.scope,
            approved_pair(&f),
            &serde_json::to_vec(&envelope)?
        )
        .is_err()
    );
    assert!(
        PreparedPairRoot::restore_local(
            &f.a,
            &f.material,
            &f.scope,
            approved_pair(&f),
            &bytes[..bytes.len() / 2]
        )
        .is_err()
    );
    let error = PreparedPairRoot::restore_local(
        &f.a,
        &f.material,
        &f.scope,
        approved_pair(&f),
        b"SENSITIVE_PARSE_SENTINEL",
    )
    .err()
    .ok_or("invalid packet")?;
    assert!(!format!("{error:?}").contains("SENSITIVE_PARSE_SENTINEL"));
    Ok(())
}

#[test]
fn prepared_root_rebind_advances_checkpoint_without_unlocking_or_resealing() -> TestResult {
    let mut f = fixture()?;
    let mut prepared = prepared_root(&f)?;
    let mut req = request(&f, KeyKind::PairRoot);
    req.pairing_id = Some("aa".repeat(32));
    let mut builder = PageBuilder::default();
    let mut original = builder.build(&f.a, &f.material, &f.scope, &req, Some(&prepared))?;
    original.sign(&f.scope, f.a.local_device())?;
    let original_bytes = serde_json::to_vec(&original)?;
    for _ in 0..40 {
        builder.revalidate_cached(
            &f.a,
            &f.material,
            &f.scope,
            &req,
            &original,
            Some(&prepared),
        )?;
    }
    assert_eq!(original_bytes, serde_json::to_vec(&original)?);
    assert!(
        builder
            .revalidate_cached(&f.a, &f.material, &f.scope, &req, &original, None)
            .is_err()
    );
    let other_seal = prepared_root(&f)?;
    assert!(
        builder
            .revalidate_cached(
                &f.a,
                &f.material,
                &f.scope,
                &req,
                &original,
                Some(&other_seal)
            )
            .is_err()
    );
    let mut altered = original.clone();
    altered.snapshot_id = "invented".into();
    assert!(
        builder
            .revalidate_cached(&f.a, &f.material, &f.scope, &req, &altered, Some(&prepared))
            .is_err()
    );
    add_peer(&mut f)?;
    prepared.rebind(&f.a, &f.material, &f.scope)?;
    assert!(
        builder
            .revalidate_cached(
                &f.a,
                &f.material,
                &f.scope,
                &req,
                &original,
                Some(&prepared)
            )
            .is_err()
    );
    req.checkpoint = f.scope.checkpoint.clone();
    let advanced = builder.build(&f.a, &f.material, &f.scope, &req, Some(&prepared))?;
    assert_eq!(original.items, advanced.items);
    assert_ne!(original.checkpoint, advanced.checkpoint);
    builder.revalidate_cached(
        &f.a,
        &f.material,
        &f.scope,
        &req,
        &advanced,
        Some(&prepared),
    )?;
    // Idempotent rebind does not need or accept a root private key.
    prepared.rebind(&f.a, &f.material, &f.scope)?;
    Ok(())
}

#[test]
fn prepared_root_rebind_rejects_revoked_sender_or_recipient() -> TestResult {
    use gleanit_daemon::peer_key_material::PreparedPairRoot;
    for revoke_sender in [false, true] {
        let mut f = fixture()?;
        let mut prepared = prepared_root(&f)?;
        let local = prepared.export_local(&f.a, &f.material, &f.scope)?;
        let original_approval = approved_pair(&f);
        let mut req = request(&f, KeyKind::PairRoot);
        req.pairing_id = Some("aa".repeat(32));
        let mut builder = PageBuilder::default();
        let cached = builder.build(&f.a, &f.material, &f.scope, &req, Some(&prepared))?;
        let root = AccountRootKey::from_bytes([1; 32]);
        let mut ring = f.a.epoch_ring().clone();
        let target = if revoke_sender {
            f.a.local_device().device_id()
        } else {
            f.b.local_device().device_id()
        };
        let (_, change) = ring.revoke_device(&root, target)?;
        let writer = if revoke_sender {
            f.b.local_device()
        } else {
            f.a.local_device()
        };
        let mut entries = f.entries.clone();
        entries.push(RosterEntry::sign(
            &root,
            writer,
            ring.current_epoch_key().ok_or("key")?,
            &f.scope.subject,
            &f.scope.checkpoint,
            change,
        )?);
        install_roster(&mut f, ring, entries)?;
        assert!(prepared.rebind(&f.a, &f.material, &f.scope).is_err());
        assert!(
            PreparedPairRoot::restore_local(&f.a, &f.material, &f.scope, original_approval, &local)
                .is_err()
        );
        assert!(
            builder
                .revalidate_cached(&f.a, &f.material, &f.scope, &req, &cached, Some(&prepared))
                .err()
                .ok_or("revoked cache")?
                .to_string()
                .contains("snapshot_expired")
        );
    }
    Ok(())
}

#[test]
fn prepared_root_rebind_rejects_valid_fork_and_preserves_original_approval() -> TestResult {
    use gleanit_daemon::peer_key_material::PreparedPairRoot;
    let mut f = fixture()?;
    let mut prepared = prepared_root(&f)?;
    let local = prepared.export_local(&f.a, &f.material, &f.scope)?;
    let original_approval = approved_pair(&f);
    let original_ring = f.a.epoch_ring().clone();
    let original_entries = f.entries.clone();
    let root = AccountRootKey::from_bytes([1; 32]);
    let key = EpochKey::from_bytes([6; 32]);
    let c = DeviceIdentity::from_seeds(DeviceId::new_v4(), [70; 32], [71; 32])?;
    let mut ring = EpochKeyRing::new_genesis_with_key(
        f.scope.agent_id,
        &root,
        f.a.local_device().public_record(),
        key.clone(),
    )?;
    let mut entries = vec![f.entries[0].clone()];
    // Same root, both original devices active, but C precedes B: the old Add-B
    // checkpoint is absent from this otherwise valid v2 chain.
    for record in [c.public_record(), f.b.local_device().public_record()] {
        let cp = verify_prefix(
            &f.scope.subject,
            f.scope.agent_id,
            &root.verifying_key_bytes()?,
            &Checkpoint::default(),
            &entries,
        )?
        .checkpoint;
        let change = ring.add_device(&root, record)?;
        entries.push(RosterEntry::sign(
            &root,
            f.a.local_device(),
            &key,
            &f.scope.subject,
            &cp,
            change,
        )?);
    }
    install_roster(&mut f, ring, entries)?;
    assert!(prepared.rebind(&f.a, &f.material, &f.scope).is_err());
    assert!(
        PreparedPairRoot::restore_local(&f.a, &f.material, &f.scope, original_approval, &local)
            .is_err()
    );
    install_roster(&mut f, original_ring, original_entries)?;
    prepared.rebind(&f.a, &f.material, &f.scope)?;
    let mut req = request(&f, KeyKind::PairRoot);
    req.pairing_id = Some("aa".repeat(32));
    assert_eq!(
        PageBuilder::default()
            .build(&f.a, &f.material, &f.scope, &req, Some(&prepared))?
            .items
            .len(),
        1
    );
    Ok(())
}

#[test]
fn cached_source_and_rebind_deployment_cannot_be_relabelled() -> TestResult {
    let mut f = fixture()?;
    put(&mut f.a, "a")?;
    let mut prepared = prepared_root(&f)?;
    let mut builder = PageBuilder::default();
    let req = request(&f, KeyKind::EntryKeys);
    let cached = builder.build(&f.a, &f.material, &f.scope, &req, None)?;
    let alternate = KeyScope {
        authority: [99; 32],
        ..f.scope.clone()
    };
    let material = VerifiedMaterial::new(
        SourceBinding {
            authority: alternate.authority,
            subject: alternate.subject,
            agent_id: alternate.agent_id,
            root: *f.a.epoch_ring().root_verifying_key(),
        },
        alternate.checkpoint.clone(),
        f.entries.clone(),
    )?;
    assert!(prepared.rebind(&f.a, &material, &alternate).is_err());
    assert!(
        builder
            .revalidate_cached(&f.a, &material, &alternate, &req, &cached, None)
            .is_err()
    );
    let wrong_ring = EpochKeyRing::new_genesis(
        f.scope.agent_id,
        &AccountRootKey::from_bytes([90; 32]),
        f.a.local_device().public_record(),
    )?;
    *f.a.epoch_ring_mut() = wrong_ring;
    assert!(
        builder
            .revalidate_cached(&f.a, &f.material, &f.scope, &req, &cached, None)
            .is_err()
    );
    assert!(prepared.rebind(&f.a, &f.material, &f.scope).is_err());
    Ok(())
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}
fn fixture() -> Result<Fixture, Box<dyn Error>> {
    fixture_with_receiver_keys(true)
}
fn fixture_with_receiver_keys(receiver_has_keys: bool) -> Result<Fixture, Box<dyn Error>> {
    let dir = std::env::temp_dir().join(format!("peer-material-{}", AgentId::new_v4()));
    let agent = AgentId::new_v4();
    let root = AccountRootKey::from_bytes([1; 32]);
    let a = DeviceIdentity::from_seeds(DeviceId::new_v4(), [2; 32], [3; 32])?;
    let b = DeviceIdentity::from_seeds(DeviceId::new_v4(), [4; 32], [5; 32])?;
    let key = EpochKey::from_bytes([6; 32]);
    let mut ring =
        EpochKeyRing::new_genesis_with_key(agent, &root, a.public_record(), key.clone())?;
    let first = RosterEntry::sign(
        &root,
        &a,
        &key,
        &[8; 32],
        &Checkpoint::default(),
        ring.membership_log()[0].clone(),
    )?;
    let cp = verify_prefix(
        &[8; 32],
        agent,
        &root.verifying_key_bytes()?,
        &Checkpoint::default(),
        std::slice::from_ref(&first),
    )?
    .checkpoint;
    ring.add_device(&root, b.public_record())?;
    let second = RosterEntry::sign(
        &root,
        &a,
        &key,
        &[8; 32],
        &cp,
        ring.membership_log()[1].clone(),
    )?;
    let entries = vec![first, second];
    let cp =
        verify_prefix(&[8; 32], agent, &root.verifying_key_bytes()?, &cp, &entries)?.checkpoint;
    let scope = KeyScope {
        authority: [7; 32],
        subject: [8; 32],
        agent_id: agent,
        checkpoint: cp.clone(),
    };
    let material = VerifiedMaterial::new(
        SourceBinding {
            authority: scope.authority,
            subject: scope.subject,
            agent_id: agent,
            root: root.verifying_key_bytes()?,
        },
        cp,
        entries.clone(),
    )?;
    let mut sa = SpineEngine::new(
        agent,
        a,
        ring.clone(),
        HlcTimestamp::from_parts(100, 0, 1),
        RusqliteWalStore::open(&dir.join("a.sqlite"))?,
    )?;
    let receiver_ring = if receiver_has_keys {
        ring
    } else {
        // The receiver starts with verified public membership only. No epoch or
        // entry key is copied from A, and its SQLite history starts empty.
        let records: Vec<_> = ring.active_devices().values().cloned().collect();
        material.restore_candidate(&records, std::collections::BTreeMap::new())?
    };
    let mut sb = SpineEngine::new(
        agent,
        b,
        receiver_ring,
        HlcTimestamp::from_parts(100, 0, 2),
        RusqliteWalStore::open(&dir.join("b.sqlite"))?,
    )?;
    sa.set_auto_pack_threshold(10000);
    sb.set_auto_pack_threshold(10000);
    Ok(Fixture {
        dir,
        a: sa,
        b: sb,
        material,
        scope,
        entries,
    })
}

#[test]
fn roster_keys_bootstrap_empty_history_then_sealed_pack_unlocks_entry_keys() -> TestResult {
    let mut f = fixture_with_receiver_keys(false)?;
    put(&mut f.a, "bootstrap")?;
    let packs = f.a.seal_checkpoint(None, 201)?;
    assert_eq!(packs.len(), 1);
    assert!(f.b.epoch_ring().current_epoch_key().is_none());
    assert_eq!(f.b.store().spine_event_count_and_heads(0)?.0, 0);
    let name = "sea.entry-key/memory/bootstrap";
    assert!(f.b.store().get_private_blob(name)?.is_none());

    let mut builder = PageBuilder::default();
    let members = builder.build(
        &f.a,
        &f.material,
        &f.scope,
        &request(&f, KeyKind::Members),
        None,
    )?;
    let epochs = builder.build(
        &f.a,
        &f.material,
        &f.scope,
        &request(&f, KeyKind::Epochs),
        None,
    )?;
    let entries = builder.build(
        &f.a,
        &f.material,
        &f.scope,
        &request(&f, KeyKind::EntryKeys),
        None,
    )?;
    assert!(!members.heads.is_empty());
    assert_eq!(members.heads, epochs.heads);
    assert_eq!(epochs.heads, entries.heads);
    let pending = apply_page(&mut f.b, &f.material, &f.scope, &entries)
        .err()
        .ok_or("history must gate entry keys")?;
    assert!(pending.to_string().contains("history_pending"));
    assert!(f.b.store().get_private_blob(name)?.is_none());

    // Run both before asserting so the regression identifies both bootstrap gates.
    let member_result = apply_page(&mut f.b, &f.material, &f.scope, &members);
    let epoch_result = apply_page(&mut f.b, &f.material, &f.scope, &epochs);
    assert!(
        member_result.is_ok() && epoch_result.is_ok(),
        "roster bootstrap must not wait for history: members={:?}, epochs={:?}",
        member_result.as_ref().err(),
        epoch_result.as_ref().err()
    );
    let member_report = member_result?;
    assert_eq!(member_report.members.len(), 2);
    let epoch_report = epoch_result?;
    assert_eq!(epoch_report.installed, 1);
    assert!(f.b.epoch_ring().current_epoch_key().is_none());
    *f.b.epoch_ring_mut() = epoch_report.candidate_ring.ok_or("epoch candidate")?;
    assert_eq!(f.b.store().spine_event_count_and_heads(0)?.0, 0);
    let pending = apply_page(&mut f.b, &f.material, &f.scope, &entries)
        .err()
        .ok_or("epoch key alone is not history")?;
    assert!(pending.to_string().contains("history_pending"));
    assert!(f.b.store().get_private_blob(name)?.is_none());

    // Only the received epoch page provides this key. Import A's real encrypted
    // pack through signature/hash-chain verification, never copy event rows.
    let key =
        f.b.epoch_ring()
            .current_epoch_key()
            .ok_or("received epoch key")?
            .clone();
    let sender = member_report
        .members
        .iter()
        .find(|d| d.device_id == f.a.local_device().device_id())
        .ok_or("sender public record")?;
    assert_eq!(
        f.b.ingest_remote_packfiles(&packs, &key, &sender.ed25519_pubkey, 300)?
            .len(),
        1
    );
    assert_eq!(f.b.store().spine_event_count_and_heads(0)?.0, 1);
    assert!(f.b.store().get_private_blob(name)?.is_none());
    let report = apply_page(&mut f.b, &f.material, &f.scope, &entries)?;
    assert_eq!(report.installed, 1);
    assert_eq!(report.missing, 0);
    assert!(report.needs_replay);
    readable(&f.b)?;
    Ok(())
}
fn append(spine: &mut Spine, deltas: Vec<SeaDelta>) -> TestResult {
    let event = SeaChangeEvent {
        core_from: None,
        kind: SEA_CHANGE_KIND.into(),
        schema_version: "ewave-conscience/v1".into(),
        actor: "system".into(),
        at_ms: 200,
        summary: "synthetic".into(),
        deltas,
    };
    spine.append_event(PackCompartment::Core, &serde_json::to_string(&event)?, 200)?;
    Ok(())
}

#[test]
fn authorization_change_expires_old_checkpoint_before_any_cached_reply() -> TestResult {
    let mut f = fixture()?;
    put(&mut f.a, "a")?;
    put(&mut f.a, "b")?;
    let mut builder = PageBuilder::default();
    let mut req = request(&f, KeyKind::EntryKeys);
    req.limit = 1;
    let page = builder.build(&f.a, &f.material, &f.scope, &req, None)?;
    req.snapshot_id = Some(page.snapshot_id);
    req.cursor = page.next_cursor;
    req.page_index = 1;
    let root = AccountRootKey::from_bytes([1; 32]);
    let (_, change) =
        f.a.epoch_ring_mut()
            .revoke_device(&root, f.b.local_device().device_id())?;
    let key = f.a.epoch_ring().current_epoch_key().ok_or("epoch key")?;
    f.entries.push(RosterEntry::sign(
        &root,
        f.a.local_device(),
        key,
        &f.scope.subject,
        &f.scope.checkpoint,
        change,
    )?);
    let cp = verify_prefix(
        &f.scope.subject,
        f.scope.agent_id,
        &root.verifying_key_bytes()?,
        &f.scope.checkpoint,
        &f.entries,
    )?
    .checkpoint;
    f.scope.checkpoint = cp.clone();
    f.material = VerifiedMaterial::new(
        SourceBinding {
            authority: f.scope.authority,
            subject: f.scope.subject,
            agent_id: f.scope.agent_id,
            root: root.verifying_key_bytes()?,
        },
        cp,
        f.entries.clone(),
    )?;
    assert!(
        builder
            .build(&f.a, &f.material, &f.scope, &req, None)
            .err()
            .ok_or("expiry")?
            .to_string()
            .contains("snapshot_expired")
    );
    Ok(())
}

#[test]
fn signed_v2_chain_and_retained_checkpoint_are_not_caller_assertions() -> TestResult {
    let f = fixture()?;
    let binding = SourceBinding {
        authority: f.scope.authority,
        subject: f.scope.subject,
        agent_id: f.scope.agent_id,
        root: *f.a.epoch_ring().root_verifying_key(),
    };
    let mut bad = f.entries.clone();
    bad[1].writer_signature = "00".repeat(64);
    assert!(VerifiedMaterial::new(binding.clone(), f.scope.checkpoint.clone(), bad).is_err());
    assert!(
        VerifiedMaterial::new(binding.clone(), Checkpoint::default(), f.entries.clone()).is_err()
    );
    assert!(
        VerifiedMaterial::new(
            SourceBinding {
                root: [99; 32],
                ..binding
            },
            f.scope.checkpoint.clone(),
            f.entries.clone()
        )
        .is_err()
    );
    Ok(())
}
fn put(spine: &mut Spine, id: &str) -> TestResult {
    let key = EntryKey::generate();
    spine.store_mut().put_private_blob(
        &journal::entry_key_blob_name(SeaLayer::Memory, id),
        &key.to_hex(),
    )?;
    append(
        spine,
        vec![SeaDelta::EntryPut {
            layer: SeaLayer::Memory,
            id: id.into(),
            sealed: seal_entry(&key, id, br#"{"synthetic":"body"}"#)?,
        }],
    )
}
fn exchange_events(a: &mut Spine, b: &mut Spine) -> TestResult {
    for (event, compartment) in a.store().list_all_events()? {
        let key = a
            .epoch_ring()
            .active_device_pubkey(event.header.device_id)
            .ok_or("missing member")?;
        b.ingest_remote_event(event, compartment, key, 300)?;
    }
    Ok(())
}
fn request(f: &Fixture, kind: KeyKind) -> KeyRequest {
    KeyRequest {
        kind,
        pairing_id: None,
        agent_id: f.scope.agent_id,
        sender_device_id: f.b.local_device().device_id(),
        recipient_device_id: f.a.local_device().device_id(),
        checkpoint: f.scope.checkpoint.clone(),
        snapshot_id: None,
        page_index: 0,
        cursor: None,
        limit: 64,
    }
}
fn readable(spine: &Spine) -> TestResult {
    for (event, _) in spine.store().list_all_events()? {
        let event: SeaChangeEvent = serde_json::from_str(&event.payload_utf8)?;
        for delta in event.deltas {
            if let SeaDelta::EntryPut { layer, id, sealed } = delta {
                let raw = spine
                    .store()
                    .get_private_blob(&journal::entry_key_blob_name(layer, &id))?
                    .ok_or("missing key")?;
                assert_eq!(
                    open_entry(&EntryKey::from_hex(&raw)?, &id, &sealed)?,
                    br#"{"synthetic":"body"}"#
                );
            }
        }
    }
    Ok(())
}

#[test]
fn complementary_keys_paginate_without_waiting_and_replay_without_new_events() -> TestResult {
    let mut f = fixture()?;
    for n in 0..70 {
        put(&mut f.a, &format!("a{n:03}"))?;
    }
    put(&mut f.b, "b000")?;
    exchange_events(&mut f.a, &mut f.b)?;
    exchange_events(&mut f.b, &mut f.a)?;
    for name in [
        "account/session",
        "product/token",
        "sea.entry-key/memory/unreferenced",
    ] {
        f.a.store_mut().put_private_blob(name, "SENTINEL")?;
    }
    let count = f.b.store().spine_event_count_and_heads(0)?.0;
    let mut builder = PageBuilder::default();
    let mut req = request(&f, KeyKind::EntryKeys);
    let mut reverse = request(&f, KeyKind::EntryKeys);
    std::mem::swap(
        &mut reverse.sender_device_id,
        &mut reverse.recipient_device_id,
    );
    let complementary = builder.build(&f.b, &f.material, &f.scope, &reverse, None)?;
    assert_eq!(complementary.items.len(), 1);
    assert!(complementary.next_cursor.is_none());
    let first = builder.build(&f.a, &f.material, &f.scope, &req, None)?;
    assert_eq!(first.items.len(), 64);
    assert!(!serde_json::to_string(&first)?.contains("SENTINEL"));
    let report = apply_page(&mut f.b, &f.material, &f.scope, &first)?;
    assert_eq!(report.installed, 64);
    assert_eq!(report.missing, 6);
    assert!(report.needs_replay);
    req.snapshot_id = Some(first.snapshot_id);
    req.cursor = first.next_cursor;
    req.page_index = 1;
    let second = builder.build(&f.a, &f.material, &f.scope, &req, None)?;
    assert_eq!(second.items.len(), 6);
    assert!(second.next_cursor.is_none());
    assert_eq!(
        apply_page(&mut f.b, &f.material, &f.scope, &second)?.missing,
        0
    );
    assert_eq!(count, f.b.store().spine_event_count_and_heads(0)?.0);
    assert_eq!(
        apply_page(&mut f.a, &f.material, &f.scope, &complementary)?.installed,
        1
    );
    readable(&f.a)?;
    readable(&f.b)?;
    Ok(())
}

#[test]
fn terminal_page_still_reports_local_missing_and_late_key_is_new_snapshot() -> TestResult {
    let mut f = fixture()?;
    put(&mut f.a, "a")?;
    put(&mut f.b, "b")?;
    exchange_events(&mut f.a, &mut f.b)?;
    exchange_events(&mut f.b, &mut f.a)?;
    let key =
        f.b.store()
            .get_private_blob("sea.entry-key/memory/b")?
            .ok_or("key")?;
    f.b.store_mut()
        .delete_private_blob("sea.entry-key/memory/b")?;
    let mut builder = PageBuilder::default();
    let req = request(&f, KeyKind::EntryKeys);
    let first = builder.build(&f.a, &f.material, &f.scope, &req, None)?;
    assert!(first.next_cursor.is_none());
    assert_eq!(
        apply_page(&mut f.b, &f.material, &f.scope, &first)?.missing,
        1
    );
    let count = f.a.store().spine_event_count_and_heads(0)?.0;
    f.a.store_mut()
        .put_private_blob("sea.entry-key/memory/b", &key)?;
    let second = builder.build(&f.a, &f.material, &f.scope, &req, None)?;
    assert_eq!(second.items.len(), 2);
    assert_ne!(first.snapshot_id, second.snapshot_id);
    let report = apply_page(&mut f.b, &f.material, &f.scope, &second)?;
    assert_eq!(report.installed, 1);
    assert_eq!(report.missing, 0);
    assert!(report.needs_replay);
    assert_eq!(count, f.a.store().spine_event_count_and_heads(0)?.0);
    Ok(())
}

#[test]
fn strict_cursors_scope_and_bounded_eviction() -> TestResult {
    let mut f = fixture()?;
    put(&mut f.a, "a")?;
    put(&mut f.a, "b")?;
    let mut builder = PageBuilder::default();
    let mut first = request(&f, KeyKind::EntryKeys);
    first.limit = 1;
    let page = builder.build(&f.a, &f.material, &f.scope, &first, None)?;
    let mut next = first.clone();
    next.snapshot_id = Some(page.snapshot_id);
    next.cursor = page.next_cursor;
    next.page_index = 1;
    let mut bad = next.clone();
    bad.page_index = 2;
    assert!(
        builder
            .build(&f.a, &f.material, &f.scope, &bad, None)
            .is_err()
    );
    bad = next.clone();
    bad.cursor = Some("invented".into());
    assert!(
        builder
            .build(&f.a, &f.material, &f.scope, &bad, None)
            .is_err()
    );
    bad = next.clone();
    bad.kind = KeyKind::Epochs;
    assert!(
        builder
            .build(&f.a, &f.material, &f.scope, &bad, None)
            .is_err()
    );
    // Thirty-two exchanges share the same metadata generation, but the oldest
    // cursor is explicitly expired when the fixed session cache evicts it.
    for _ in 0..32 {
        let page = builder.build(&f.a, &f.material, &f.scope, &first, None)?;
        assert!(
            serde_json::to_vec(&page)?.len() + 128 <= gleanit_fabric::peer_keys::MAX_PAGE_BYTES
        );
    }
    assert!(
        builder
            .build(&f.a, &f.material, &f.scope, &next, None)
            .err()
            .ok_or("expiry")?
            .to_string()
            .contains("snapshot_expired")
    );
    Ok(())
}

#[test]
fn invalid_length_and_wrong_sealing_recipient_are_atomic() -> TestResult {
    use gleanit_crypto::seal_for_device;
    use gleanit_fabric::peer_keys::KeyItem;
    let mut f = fixture()?;
    put(&mut f.a, "a")?;
    put(&mut f.a, "b")?;
    exchange_events(&mut f.a, &mut f.b)?;
    let page = PageBuilder::default().build(
        &f.a,
        &f.material,
        &f.scope,
        &request(&f, KeyKind::EntryKeys),
        None,
    )?;
    for (recipient, len) in [
        (f.b.local_device().public_record(), 31),
        (f.a.local_device().public_record(), 32),
    ] {
        let mut bad = page.clone();
        if let KeyItem::Secret(item) = &mut bad.items[1] {
            item.sealed =
                seal_for_device(f.scope.agent_id, &recipient, &item.name, &vec![5; len])?.into();
        }
        assert!(apply_page(&mut f.b, &f.material, &f.scope, &bad).is_err());
        assert!(
            f.b.store()
                .get_private_blob("sea.entry-key/memory/a")?
                .is_none()
        );
    }
    Ok(())
}

#[test]
fn unknown_name_and_sqlite_failure_never_install_half_page() -> TestResult {
    use gleanit_crypto::seal_for_device;
    use gleanit_fabric::peer_keys::KeyItem;
    let mut f = fixture()?;
    put(&mut f.a, "a")?;
    put(&mut f.a, "b")?;
    exchange_events(&mut f.a, &mut f.b)?;
    let page = PageBuilder::default().build(
        &f.a,
        &f.material,
        &f.scope,
        &request(&f, KeyKind::EntryKeys),
        None,
    )?;
    for name in ["account/session", "sea.entry-key/memory/unknown"] {
        let mut bad = page.clone();
        if let KeyItem::Secret(item) = &mut bad.items[1] {
            item.name = name.into();
            item.sealed = seal_for_device(
                f.scope.agent_id,
                &f.b.local_device().public_record(),
                name,
                &[9; 32],
            )?
            .into();
        }
        assert!(apply_page(&mut f.b, &f.material, &f.scope, &bad).is_err());
        assert!(
            f.b.store()
                .get_private_blob("sea.entry-key/memory/a")?
                .is_none()
        );
    }
    let connection = rusqlite::Connection::open(f.dir.join("b.sqlite"))?;
    connection.execute_batch("CREATE TRIGGER fail_key BEFORE INSERT ON private_blobs WHEN NEW.blob_key = 'sea.entry-key/memory/b' BEGIN SELECT RAISE(ABORT, 'synthetic fault'); END;")?;
    assert!(apply_page(&mut f.b, &f.material, &f.scope, &page).is_err());
    assert!(
        f.b.store()
            .get_private_blob("sea.entry-key/memory/a")?
            .is_none()
    );
    connection.execute_batch("DROP TRIGGER fail_key;")?;
    assert_eq!(
        apply_page(&mut f.b, &f.material, &f.scope, &page)?.installed,
        2
    );
    Ok(())
}

/// 两台设备在互不相见时各写了同一编号的条目：合流后两边各持两把钥匙，读到同一份。
#[test]
fn the_same_entry_written_apart_is_readable_on_both_after_meeting() -> TestResult {
    let mut f = fixture()?;
    put(&mut f.a, "name")?;
    put(&mut f.b, "name")?;
    exchange_events(&mut f.a, &mut f.b)?;
    exchange_events(&mut f.b, &mut f.a)?;
    let name = "sea.entry-key/memory/name";
    let page = PageBuilder::default().build(
        &f.a,
        &f.material,
        &f.scope,
        &request(&f, KeyKind::EntryKeys),
        None,
    )?;
    let first = apply_page(&mut f.b, &f.material, &f.scope, &page)?;
    assert_eq!((first.installed, first.missing), (1, 0));
    let again = apply_page(&mut f.b, &f.material, &f.scope, &page)?;
    assert_eq!((again.installed, again.needs_replay), (0, false));
    let mut ours = EntryKey::from_hex(&f.a.store().get_private_blob(name)?.ok_or("a")?)?;
    let both = EntryKey::from_hex(&f.b.store().get_private_blob(name)?.ok_or("b")?)?;
    assert_eq!(both.to_bytes().len(), 64);
    assert!(ours.merge(&both));
    f.a.store_mut().put_private_blob(name, &ours.to_hex())?;
    readable(&f.a)?;
    readable(&f.b)?;
    Ok(())
}

#[test]
fn history_pending_and_late_erased_keys_do_not_resurrect() -> TestResult {
    let mut f = fixture()?;
    put(&mut f.a, "a")?;
    let page = PageBuilder::default().build(
        &f.a,
        &f.material,
        &f.scope,
        &request(&f, KeyKind::EntryKeys),
        None,
    )?;
    let err = apply_page(&mut f.b, &f.material, &f.scope, &page)
        .err()
        .ok_or("expected history_pending")?;
    assert!(err.to_string().contains("history_pending"));
    exchange_events(&mut f.a, &mut f.b)?;
    append(
        &mut f.b,
        vec![SeaDelta::EntryRemove {
            layer: SeaLayer::Memory,
            id: "a".into(),
        }],
    )?;
    let report = apply_page(&mut f.b, &f.material, &f.scope, &page)?;
    assert_eq!(report.skipped_erased, 1);
    assert_eq!(report.installed, 0);
    assert!(
        f.b.store()
            .get_private_blob("sea.entry-key/memory/a")?
            .is_none()
    );
    Ok(())
}

#[test]
fn erase_between_pages_expires_snapshot_but_append_does_not() -> TestResult {
    let mut f = fixture()?;
    put(&mut f.a, "a")?;
    put(&mut f.a, "b")?;
    let mut req = request(&f, KeyKind::EntryKeys);
    req.limit = 1;
    let mut builder = PageBuilder::default();
    let page = builder.build(&f.a, &f.material, &f.scope, &req, None)?;
    req.snapshot_id = Some(page.snapshot_id);
    req.cursor = page.next_cursor;
    req.page_index = 1;
    put(&mut f.a, "c")?;
    let second = builder.build(&f.a, &f.material, &f.scope, &req, None)?;
    assert_eq!(second.items.len(), 1);
    assert_eq!(
        second,
        builder.build(&f.a, &f.material, &f.scope, &req, None)?
    );
    append(
        &mut f.a,
        vec![SeaDelta::EntryRemove {
            layer: SeaLayer::Memory,
            id: "a".into(),
        }],
    )?;
    assert!(
        builder
            .build(&f.a, &f.material, &f.scope, &req, None)
            .err()
            .ok_or("expected expiry")?
            .to_string()
            .contains("snapshot_expired")
    );
    Ok(())
}

#[test]
fn source_agent_root_scope_and_recipient_cannot_be_relabelled() -> TestResult {
    let mut f = fixture()?;
    put(&mut f.a, "a")?;
    for scope in [
        KeyScope {
            agent_id: AgentId::new_v4(),
            ..f.scope.clone()
        },
        KeyScope {
            authority: [55; 32],
            ..f.scope.clone()
        },
        KeyScope {
            subject: [55; 32],
            ..f.scope.clone()
        },
    ] {
        let mut req = request(&f, KeyKind::EntryKeys);
        req.agent_id = scope.agent_id;
        assert!(
            PageBuilder::default()
                .build(&f.a, &f.material, &scope, &req, None)
                .is_err()
        );
    }
    let mut page = PageBuilder::default().build(
        &f.a,
        &f.material,
        &f.scope,
        &request(&f, KeyKind::EntryKeys),
        None,
    )?;
    exchange_events(&mut f.a, &mut f.b)?;
    page.recipient_device_id = DeviceId::new_v4();
    assert!(apply_page(&mut f.b, &f.material, &f.scope, &page).is_err());
    let wrongroot = AccountRootKey::from_bytes([91; 32]);
    let ring = EpochKeyRing::new_genesis(
        f.scope.agent_id,
        &wrongroot,
        f.a.local_device().public_record(),
    )?;
    *f.a.epoch_ring_mut() = ring;
    assert!(
        PageBuilder::default()
            .build(
                &f.a,
                &f.material,
                &f.scope,
                &request(&f, KeyKind::EntryKeys),
                None
            )
            .is_err()
    );
    Ok(())
}

#[test]
fn epochs_check_commitments_and_only_return_unpublished_candidate() -> TestResult {
    use gleanit_crypto::seal_for_device;
    use gleanit_fabric::peer_keys::KeyItem;
    use std::collections::BTreeMap;
    let mut f = fixture()?;
    let records: Vec<_> =
        f.a.epoch_ring()
            .active_devices()
            .values()
            .cloned()
            .collect();
    *f.b.epoch_ring_mut() = f.material.restore_candidate(&records, BTreeMap::new())?;
    let mut page = PageBuilder::default().build(
        &f.a,
        &f.material,
        &f.scope,
        &request(&f, KeyKind::Epochs),
        None,
    )?;
    let good = page.clone();
    if let KeyItem::Epoch { sealed, .. } = &mut page.items[0] {
        *sealed = seal_for_device(
            f.scope.agent_id,
            &f.b.local_device().public_record(),
            "epoch-key/1",
            &[90; 32],
        )?
        .into();
    }
    assert!(apply_page(&mut f.b, &f.material, &f.scope, &page).is_err());
    assert!(f.b.epoch_ring().current_epoch_key().is_none());
    let report = apply_page(&mut f.b, &f.material, &f.scope, &good)?;
    assert_eq!(report.installed, 1);
    assert!(report.needs_replay);
    assert_eq!(report.missing, 0);
    assert!(
        report
            .candidate_ring
            .ok_or("candidate missing")?
            .current_epoch_key()
            .is_some()
    );
    assert!(f.b.epoch_ring().current_epoch_key().is_none());
    assert_eq!(f.b.epoch_ring().current_epoch().get(), 1);
    Ok(())
}

#[test]
fn members_require_complete_verified_public_records_and_root_explicit_approval() -> TestResult {
    use gleanit_daemon::peer_key_material::{ApprovedPair, open_pair_root, prepare_pair_root};
    use gleanit_fabric::peer_keys::KeyItem;
    use std::collections::BTreeMap;
    let mut f = fixture()?;
    let mut page = PageBuilder::default().build(
        &f.a,
        &f.material,
        &f.scope,
        &request(&f, KeyKind::Members),
        None,
    )?;
    let report = apply_page(&mut f.b, &f.material, &f.scope, &page)?;
    assert_eq!(report.members.len(), 2);
    assert!(
        f.material
            .restore_candidate(&report.members[..1], BTreeMap::new())
            .is_err()
    );
    assert_eq!(
        f.material
            .restore_candidate(&report.members, BTreeMap::new())?
            .active_devices()
            .len(),
        2
    );
    if let KeyItem::Member { xwing_pubkey, .. } = &mut page.items[0] {
        xwing_pubkey[0] ^= 1;
    }
    assert!(apply_page(&mut f.b, &f.material, &f.scope, &page).is_err());
    let root = AccountRootKey::from_bytes([1; 32]);
    let pairing = "aa".repeat(32);
    let mut req = request(&f, KeyKind::PairRoot);
    req.pairing_id = Some(pairing.clone());
    assert!(
        PageBuilder::default()
            .build(&f.a, &f.material, &f.scope, &req, None)
            .is_err()
    );
    let approved = ApprovedPair {
        scope: f.scope.clone(),
        pairing_id: pairing.clone(),
        sender: f.a.local_device().device_id(),
        recipient: f.b.local_device().public_record(),
    };
    let prepared = prepare_pair_root(&f.a, &f.material, approved, &root)?;
    let page = PageBuilder::default().build(&f.a, &f.material, &f.scope, &req, Some(&prepared))?;
    assert!(page.next_cursor.is_none());
    assert_eq!(page.items.len(), 1);
    assert_eq!(
        open_pair_root(
            &page,
            &f.scope,
            &root.verifying_key_bytes()?,
            &pairing,
            f.a.local_device().device_id(),
            f.b.local_device()
        )?
        .as_bytes(),
        root.as_bytes()
    );
    assert!(
        open_pair_root(
            &page,
            &f.scope,
            &[99; 32],
            &pairing,
            f.a.local_device().device_id(),
            f.b.local_device()
        )
        .is_err()
    );
    assert!(
        open_pair_root(
            &page,
            &f.scope,
            &root.verifying_key_bytes()?,
            &pairing,
            f.a.local_device().device_id(),
            f.a.local_device()
        )
        .is_err()
    );
    req.pairing_id = Some("bb".repeat(32));
    assert!(
        PageBuilder::default()
            .build(&f.a, &f.material, &f.scope, &req, Some(&prepared))
            .is_err()
    );
    Ok(())
}
