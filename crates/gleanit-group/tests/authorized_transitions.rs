#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use gleanit_group::mls_room::{CheckedCommitError, GroupRoomEngine, MlsIdentity};
use gleanit_spine::{MaterializedStore, RusqliteWalStore};
use gleanit_types::GleanItError;

fn denied() -> gleanit_types::Result<()> {
    Err(GleanItError::PermissionDenied {
        detail: "unsigned change".into(),
    })
}

fn snapshot(room: &GroupRoomEngine, store: &mut RusqliteWalStore) -> String {
    room.persist_to(store).unwrap();
    store
        .get_private_blob(&format!("groups/mls/{}", room.room_id()))
        .unwrap()
        .unwrap()
}

fn identity(name: &str, seed: u8) -> MlsIdentity {
    MlsIdentity::from_seed(name, [seed; 32]).unwrap()
}

fn add(owner: &mut GroupRoomEngine, who: &MlsIdentity) -> (GroupRoomEngine, Vec<u8>) {
    let pending = GroupRoomEngine::prepare_join(owner.room_id(), who).unwrap();
    let handoff = owner.add_member(pending.key_package_bytes()).unwrap();
    let joined = GroupRoomEngine::join(pending, &handoff.welcome, &handoff.ratchet_tree).unwrap();
    owner.commit_pending().unwrap();
    (joined, handoff.commit)
}

fn rejected_wire_preserves_room(
    change_wire: impl FnOnce(Vec<u8>) -> Vec<u8>,
) -> CheckedCommitError {
    let path = std::env::temp_dir().join(format!("checked-wire-{}.sqlite", uuid::Uuid::new_v4()));
    let mut store = RusqliteWalStore::open(&path).unwrap();
    let mut alice = GroupRoomEngine::create("wire-version", &identity("alice", 1)).unwrap();
    let (mut bob, _) = add(&mut alice, &identity("bob", 2));
    let waiting = GroupRoomEngine::prepare_join("wire-version", &identity("ours", 3)).unwrap();
    let ours = alice.add_member(waiting.key_package_bytes()).unwrap();
    alice.publication_parent_seq(7, false).unwrap();
    let before = snapshot(&alice, &mut store);
    let epoch = alice.mls_epoch();
    let valid = bob.commit_pending_proposals().unwrap();
    assert_eq!(&valid[..2], &[0, 1]);
    let bad = change_wire(valid.clone());
    let mut called = false;
    let error = alice
        .process_commit_checked(&bad, |_| {
            called = true;
            Ok(())
        })
        .unwrap_err();
    assert!(!called);
    assert_eq!(alice.mls_epoch(), epoch);
    assert!(alice.has_pending_commit());
    assert!(alice.publication_matches(epoch + 1, 7, &ours.commit));
    assert_eq!(snapshot(&alice, &mut store), before);
    // The original is a real valid Commit and rejection has not consumed its ratchet.
    alice.process_commit_checked(&valid, |_| Ok(())).unwrap();
    assert_eq!(alice.mls_epoch(), epoch + 1);
    drop(store);
    std::fs::remove_file(path).unwrap();
    error
}

#[test]
fn checked_wire_unknown_protocol_version_is_unsupported_without_state_changes() {
    let error = rejected_wire_preserves_room(|mut bytes| {
        bytes[..2].copy_from_slice(&[0, 2]);
        bytes
    });
    assert!(
        matches!(error, CheckedCommitError::Unsupported(_)),
        "{error:?}"
    );
}

#[test]
fn checked_wire_damaged_supported_encoding_is_invalid_without_state_changes() {
    // Both a truncated MLS 1.0 body and an incomplete version field are malformed.
    for len in [1, 2] {
        let error = rejected_wire_preserves_room(|mut bytes| {
            bytes.truncate(len);
            bytes
        });
        assert!(
            matches!(error, CheckedCommitError::InvalidMessage(_)),
            "{error:?}"
        );
    }
}

#[test]
fn agent_removal_covers_every_device_leaf() {
    let mut alice = GroupRoomEngine::create("all-devices", &identity("alice", 1)).unwrap();
    let (mut first, _) = add(&mut alice, &identity("bob-agent", 2));
    let (mut second, commit) = add(&mut alice, &identity("bob-agent", 3));
    first.process_incoming(&commit).unwrap();
    assert_eq!(alice.members(), ["alice", "bob-agent", "bob-agent"]);
    alice.remove_member("bob-agent").unwrap();
    alice.commit_pending().unwrap();
    assert_eq!(alice.members(), ["alice"]);
    let ciphertext = alice.encrypt_application(b"new epoch").unwrap();
    assert!(first.decrypt_application(&ciphertext).is_err());
    assert!(second.decrypt_application(&ciphertext).is_err());
}

#[test]
fn rejected_commit_preserves_provider_pending_and_publication_across_restart() {
    let path = std::env::temp_dir().join(format!("checked-{}.sqlite", uuid::Uuid::new_v4()));
    let mut store = RusqliteWalStore::open(&path).unwrap();
    let alice_id = identity("alice", 1);
    let mut alice = GroupRoomEngine::create("checked", &alice_id).unwrap();
    let (mut bob, _) = add(&mut alice, &identity("bob", 2));
    let waiting = GroupRoomEngine::prepare_join("checked", &identity("ours", 3)).unwrap();
    let ours = alice.add_member(waiting.key_package_bytes()).unwrap();
    alice.publication_parent_seq(7, false).unwrap();
    let before = snapshot(&alice, &mut store);
    let stranger = GroupRoomEngine::prepare_join("checked", &identity("stranger", 4)).unwrap();
    let competing = bob.add_member(stranger.key_package_bytes()).unwrap();
    let mut called = false;
    assert!(
        alice
            .process_commit_checked(&competing.commit, |change| {
                called = true;
                assert_eq!(change.room_id, "checked");
                assert_eq!(change.base_epoch, 1);
                assert_eq!(change.sender.identity, b"bob");
                assert_eq!(change.adds.len(), 1);
                assert_eq!(change.adds[0].identity, b"stranger");
                assert_eq!(change.adds[0].key_package, stranger.key_package_bytes());
                assert_eq!(
                    change.adds[0].signature_key,
                    identity("stranger", 4)
                        .signing_key()
                        .verifying_key()
                        .to_bytes()
                );
                assert!(!change.adds[0].key_package_ref.is_empty());
                denied()
            })
            .is_err()
    );
    assert!(called);
    assert_eq!(snapshot(&alice, &mut store), before);
    assert!(alice.publication_matches(2, 7, &ours.commit));
    assert!(alice.has_pending_commit());
    drop(alice);
    let mut alice = GroupRoomEngine::restore("checked", &alice_id, &store).unwrap();
    assert!(alice.commit_pending_checked(|_| denied()).is_err());
    assert_eq!(snapshot(&alice, &mut store), before);
    // The identical private message is still processable: rejection did not consume a ratchet.
    alice
        .process_commit_checked(&competing.commit, |_| Ok(()))
        .unwrap();
    bob.commit_pending().unwrap();
    assert!(!alice.has_pending_commit());
    assert!(!alice.has_publication());
    assert_eq!(alice.epoch_secret().unwrap(), bob.epoch_secret().unwrap());
    assert_eq!(alice.members(), ["alice", "bob", "stranger"]);
    std::fs::remove_file(path).unwrap();
}

#[test]
fn add_with_piggyback_remove_is_checked_before_either_change_merges() {
    let mut alice = GroupRoomEngine::create("piggyback", &identity("alice", 1)).unwrap();
    let (mut bob, _) = add(&mut alice, &identity("bob", 2));
    let (mut observer, commit) = add(&mut alice, &identity("observer", 3));
    bob.process_incoming(&commit).unwrap();
    let leave = bob.leave_proposal().unwrap();
    alice.process_incoming(&leave).unwrap();
    observer.process_incoming(&leave).unwrap();
    let pending = GroupRoomEngine::prepare_join("piggyback", &identity("new", 4)).unwrap();
    let handoff = alice.add_member(pending.key_package_bytes()).unwrap();
    let epoch = observer.mls_epoch();
    assert!(
        observer
            .process_commit_checked(&handoff.commit, |change| {
                assert_eq!(change.adds.len(), 1);
                assert_eq!(change.removes.len(), 1);
                assert_eq!(change.removes[0].identity, b"bob");
                assert_eq!(change.removes[0].index, 1);
                assert!(
                    !change.updates.is_empty(),
                    "commit update path is also inspected"
                );
                denied()
            })
            .is_err()
    );
    assert_eq!(observer.mls_epoch(), epoch);
    assert!(observer.has_staged_proposals());
    alice
        .commit_pending_checked(|change| {
            assert_eq!(change.adds[0].key_package, pending.key_package_bytes());
            assert_eq!(change.removes[0].index, 1);
            Ok(())
        })
        .unwrap();
    observer
        .process_commit_checked(&handoff.commit, |_| Ok(()))
        .unwrap();
    assert_eq!(observer.members(), ["alice", "new", "observer"]);
}

#[test]
fn exact_leaf_removal_and_self_removal_have_explicit_boundaries() {
    let mut alice = GroupRoomEngine::create("leaves", &identity("alice", 1)).unwrap();
    assert!(alice.remove_member("alice").is_err());
    assert!(!alice.has_pending_commit());
    let (_, _) = add(&mut alice, &identity("bob", 2));
    let (_, _) = add(&mut alice, &identity("bob", 3));
    let leaves = alice.member_leaves().unwrap();
    let bob = leaves.iter().find(|leaf| leaf.identity == b"bob").unwrap();
    alice.remove_leaves(&[bob.index]).unwrap();
    alice
        .commit_pending_checked(|changes| {
            assert_eq!(changes.removes, vec![bob.clone()]);
            Ok(())
        })
        .unwrap();
    assert_eq!(alice.members(), ["alice", "bob"]);
    assert!(alice.remove_leaves(&[0]).is_err());
}

#[test]
fn real_update_proposal_and_commit_path_expose_old_and_new_leaf_bindings() {
    use ed25519_dalek::Signer as _;
    use gleanit_group::mls_room::RoomProvider;
    use openmls::prelude::tls_codec::Serialize as _;
    use openmls::prelude::*;
    use openmls_traits::{
        OpenMlsProvider,
        signatures::{Signer, SignerError},
    };

    struct TestSigner(MlsIdentity);
    impl Signer for TestSigner {
        fn sign(&self, bytes: &[u8]) -> Result<Vec<u8>, SignerError> {
            Ok(self.0.signing_key().sign(bytes).to_bytes().to_vec())
        }
        fn signature_scheme(&self) -> openmls_traits::types::SignatureScheme {
            openmls_traits::types::SignatureScheme::ED25519
        }
    }
    let signer = TestSigner(identity("alice", 1));
    let provider = RoomProvider::default();
    let credential = CredentialWithKey {
        credential: BasicCredential::new(b"alice".to_vec()).into(),
        signature_key: signer
            .0
            .signing_key()
            .verifying_key()
            .to_bytes()
            .to_vec()
            .into(),
    };
    let config = MlsGroupCreateConfig::builder()
        .ciphersuite(Ciphersuite::MLS_128_DHKEMX25519_AES128GCM_SHA256_Ed25519)
        .use_ratchet_tree_extension(true)
        .build();
    let mut alice = MlsGroup::new_with_group_id(
        &provider,
        &signer,
        &config,
        GroupId::from_slice(b"updates"),
        credential.clone(),
    )
    .unwrap();
    let bob_pending = GroupRoomEngine::prepare_join("updates", &identity("bob", 2)).unwrap();
    let observer_pending =
        GroupRoomEngine::prepare_join("updates", &identity("observer", 3)).unwrap();
    let packages: Vec<_> = [&bob_pending, &observer_pending]
        .iter()
        .map(|pending| {
            KeyPackageIn::tls_deserialize_exact_bytes(pending.key_package_bytes())
                .unwrap()
                .validate(provider.crypto(), ProtocolVersion::Mls10)
                .unwrap()
        })
        .collect();
    let (_, welcome, _) = alice.add_members(&provider, &signer, &packages).unwrap();
    let welcome = welcome.tls_serialize_detached().unwrap();
    let mut bob = GroupRoomEngine::join(bob_pending, &welcome, &[]).unwrap();
    let mut observer = GroupRoomEngine::join(observer_pending, &welcome, &[]).unwrap();
    alice.merge_pending_commit(&provider).unwrap();
    let params = LeafNodeParameters::builder()
        .with_credential_with_key(CredentialWithKey {
            credential: BasicCredential::new(b"changed-alice".to_vec()).into(),
            signature_key: credential.signature_key,
        })
        .build();
    let (proposal, _) = alice
        .propose_self_update(&provider, &signer, params)
        .unwrap();
    let proposal = proposal.tls_serialize_detached().unwrap();
    bob.process_incoming(&proposal).unwrap();
    let commit = bob.commit_pending_proposals().unwrap();
    // Missing referenced material must remain distinguishable from a rejected candidate.
    let error = observer
        .process_commit_checked(&commit, |_| {
            panic!("missing proposal must not reach approval")
        })
        .unwrap_err();
    assert!(matches!(
        error,
        gleanit_group::mls_room::CheckedCommitError::Mls(ProcessMessageError::InvalidCommit(
            StageCommitError::MissingProposal
        ))
    ));
    observer.process_incoming(&proposal).unwrap();
    let before = observer.member_leaves().unwrap();
    assert!(
        observer
            .process_commit_checked(&commit, |changes| {
                let update = changes
                    .updates
                    .iter()
                    .find(|update| !update.is_commit_path)
                    .unwrap();
                assert_eq!(update.before.identity, b"alice");
                assert_eq!(update.after.identity, b"changed-alice");
                assert_eq!(update.before.index, 0);
                assert_eq!(update.after.index, 0);
                assert_ne!(update.before.leaf_node, update.after.leaf_node);
                let path = changes
                    .updates
                    .iter()
                    .find(|update| update.is_commit_path)
                    .unwrap();
                assert_eq!(path.before.identity, b"bob");
                denied()
            })
            .is_err()
    );
    assert_eq!(observer.member_leaves().unwrap(), before);
    let local = bob
        .commit_pending_checked(|changes| {
            assert_eq!(changes.updates.len(), 2);
            Ok(())
        })
        .unwrap();
    let remote = observer
        .process_commit_checked(&commit, |_| Ok(()))
        .unwrap();
    assert_eq!(local, remote);
    assert_eq!(observer.members(), ["bob", "changed-alice", "observer"]);
}
