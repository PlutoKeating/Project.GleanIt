#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use gleanit_crypto::{
    DeviceIdentity,
    device_seal::{DeviceSealedSecret, open_for_device, seal_for_device},
};
use gleanit_group::mls_room::{GroupRoomEngine, JoinAcceptance, MlsIdentity, PendingJoin};
use gleanit_spine::{MaterializedStore, RusqliteWalStore};
use gleanit_types::{AgentId, DeviceId};

#[test]
fn keypackage_survives_device_sealed_sqlite_restart_and_join_consumption_is_idempotent() {
    let path = std::env::temp_dir().join(format!("pending-{}.sqlite", uuid::Uuid::new_v4()));
    let identity = MlsIdentity::from_seed("bob", [2; 32]).unwrap();
    let device = DeviceIdentity::generate(DeviceId::new_v4()).unwrap();
    let agent = AgentId::new_v4();
    let name = "group/pending/operation-1";
    let pending = GroupRoomEngine::prepare_join("room", &identity).unwrap();
    // No KeyPackage is sent until the full pending state has been sealed and persisted.
    let sealed = seal_for_device(
        agent,
        &device.public_record(),
        name,
        &pending.export_private_state().unwrap(),
    )
    .unwrap();
    let mut store = RusqliteWalStore::open(&path).unwrap();
    store
        .put_private_blob(name, &serde_json::to_string(&sealed).unwrap())
        .unwrap();
    let kp = pending.key_package_bytes().to_vec();
    drop(pending);
    drop(store);
    let mut store = RusqliteWalStore::open(&path).unwrap();
    let sealed: DeviceSealedSecret =
        serde_json::from_str(&store.get_private_blob(name).unwrap().unwrap()).unwrap();
    let bytes = open_for_device(agent, &device, name, &sealed).unwrap();
    let mut pending = PendingJoin::import_private_state("room", &identity, &kp, &bytes).unwrap();
    let mut alice =
        GroupRoomEngine::create("room", &MlsIdentity::from_seed("alice", [1; 32]).unwrap())
            .unwrap();
    let handoff = alice.add_member(&kp).unwrap();
    alice.commit_pending().unwrap();
    let JoinAcceptance::Joined(mut bob) = pending
        .accept_welcome(&handoff.welcome, &handoff.ratchet_tree)
        .unwrap()
    else {
        panic!("first join")
    };
    let sealed = seal_for_device(
        agent,
        &device.public_record(),
        name,
        &pending.export_private_state().unwrap(),
    )
    .unwrap();
    store
        .put_private_blob(name, &serde_json::to_string(&sealed).unwrap())
        .unwrap();
    let ciphertext = alice.encrypt_application(b"joined after restart").unwrap();
    assert_eq!(
        bob.decrypt_application(&ciphertext).unwrap(),
        b"joined after restart"
    );
    drop(pending);
    drop(store);
    let store = RusqliteWalStore::open(&path).unwrap();
    let sealed: DeviceSealedSecret =
        serde_json::from_str(&store.get_private_blob(name).unwrap().unwrap()).unwrap();
    let bytes = open_for_device(agent, &device, name, &sealed).unwrap();
    let mut pending = PendingJoin::import_private_state("room", &identity, &kp, &bytes).unwrap();
    assert!(matches!(
        pending
            .accept_welcome(&handoff.welcome, &handoff.ratchet_tree)
            .unwrap(),
        JoinAcceptance::AlreadyJoined { epoch: 1 }
    ));
    let recovered = pending.restore_joined_room().unwrap().unwrap();
    assert_eq!(
        recovered.epoch_secret().unwrap(),
        alice.epoch_secret().unwrap()
    );
    assert!(pending.accept_welcome(b"different", &[]).is_err());
    assert!(store.list_markdown_docs().unwrap().is_empty());
    std::fs::remove_file(path).unwrap();
}

#[test]
fn wrong_room_welcome_does_not_consume_pending_even_with_the_correct_keypackage() {
    let bob = MlsIdentity::from_seed("bob", [2; 32]).unwrap();
    let alice = MlsIdentity::from_seed("alice", [1; 32]).unwrap();
    let mut pending = GroupRoomEngine::prepare_join("right-room", &bob).unwrap();
    let before = pending.export_private_state().unwrap();
    let mut wrong = GroupRoomEngine::create("wrong-room", &alice).unwrap();
    let handoff = wrong.add_member(pending.key_package_bytes()).unwrap();
    assert!(
        pending
            .accept_welcome(&handoff.welcome, &handoff.ratchet_tree)
            .is_err()
    );
    assert_eq!(*pending.export_private_state().unwrap(), *before);
    assert!(pending.accept_welcome(b"bad welcome", &[]).is_err());
    assert_eq!(*pending.export_private_state().unwrap(), *before);
    let mut right = GroupRoomEngine::create("right-room", &alice).unwrap();
    let handoff = right.add_member(pending.key_package_bytes()).unwrap();
    assert!(matches!(
        pending
            .accept_welcome(&handoff.welcome, &handoff.ratchet_tree)
            .unwrap(),
        JoinAcceptance::Joined(_)
    ));
}

#[test]
fn imports_bind_room_identity_signing_key_and_exact_keypackage_with_size_limits() {
    let bob = MlsIdentity::from_seed("bob", [2; 32]).unwrap();
    let pending = GroupRoomEngine::prepare_join("room", &bob).unwrap();
    let bytes = pending.export_private_state().unwrap();
    let kp = pending.key_package_bytes();
    assert!(PendingJoin::import_private_state("other", &bob, kp, &bytes).is_err());
    assert!(
        PendingJoin::import_private_state(
            "room",
            &MlsIdentity::from_seed("bob", [3; 32]).unwrap(),
            kp,
            &bytes
        )
        .is_err()
    );
    assert!(
        PendingJoin::import_private_state(
            "room",
            &MlsIdentity::from_seed("other", [2; 32]).unwrap(),
            kp,
            &bytes
        )
        .is_err()
    );
    let other = GroupRoomEngine::prepare_join("room", &bob).unwrap();
    assert!(
        PendingJoin::import_private_state("room", &bob, other.key_package_bytes(), &bytes).is_err()
    );
    assert!(
        PendingJoin::import_private_state("room", &bob, kp, &vec![0; 16 * 1024 * 1024 + 1])
            .is_err()
    );
    assert!(GroupRoomEngine::prepare_join("", &bob).is_err());
}
