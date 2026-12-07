use gleanit_crypto::{
    AccountRootKey, DeviceIdentity, EpochKey, EpochKeyRing,
    roster::{Checkpoint, RosterEntry, verify_prefix},
};
use gleanit_daemon::fabric::peer_engine::BoundMaterial;
use gleanit_fabric::peer_keys::KeyScope;
use gleanit_spine::{RusqliteWalStore, SpineEngine};
use gleanit_types::{AgentId, DeviceId, HlcTimestamp};
use std::{error::Error, fs, path::PathBuf};

type TestResult = Result<(), Box<dyn Error>>;
type Spine = SpineEngine<RusqliteWalStore>;
type Source = (Spine, AccountRootKey, KeyScope, Vec<RosterEntry>);

struct Home(PathBuf);
impl Home {
    fn new() -> Result<Self, Box<dyn Error>> {
        let path = std::env::temp_dir().join(format!("peer-engine-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&path)?;
        Ok(Self(path))
    }
}
impl Drop for Home {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn source(home: &Home) -> Result<Source, Box<dyn Error>> {
    source_device(home, DeviceIdentity::generate(DeviceId::new_v4())?)
}
fn source_device(home: &Home, device: DeviceIdentity) -> Result<Source, Box<dyn Error>> {
    source_device_subject(home, device, [2; 32])
}
fn source_device_subject(
    home: &Home,
    device: DeviceIdentity,
    subject: [u8; 32],
) -> Result<Source, Box<dyn Error>> {
    let agent = AgentId::new_v4();
    let root = AccountRootKey::generate()?;
    let key = EpochKey::from_bytes([7; 32]);
    let ring =
        EpochKeyRing::new_genesis_with_key(agent, &root, device.public_record(), key.clone())?;
    let entries = vec![RosterEntry::sign(
        &root,
        &device,
        &key,
        &subject,
        &Checkpoint::default(),
        ring.membership_log()[0].clone(),
    )?];
    let checkpoint = verify_prefix(
        &subject,
        agent,
        &root.verifying_key_bytes()?,
        &Checkpoint::default(),
        &entries,
    )?
    .checkpoint;
    let spine = SpineEngine::new(
        agent,
        device.clone(),
        ring,
        HlcTimestamp::from_parts(1, 0, device.device_id().hlc_node_tag()),
        RusqliteWalStore::open(&home.0.join("spine.sqlite"))?,
    )?;
    Ok((
        spine,
        root,
        KeyScope {
            authority: [1; 32],
            subject,
            agent_id: agent,
            checkpoint,
        },
        entries,
    ))
}

#[test]
fn binding_comes_from_actual_sqlite_spine_not_target_scope() -> TestResult {
    let a_home = Home::new()?;
    let b_home = Home::new()?;
    let (a, _, scope, entries) = source(&a_home)?;
    let (b, _, _, _) = source(&b_home)?;
    assert!(BoundMaterial::from_spine(&a, scope.clone(), entries.clone()).is_ok());
    assert!(BoundMaterial::from_spine(&b, scope, entries).is_err());
    Ok(())
}

mod adoption;
mod registry;
mod replicas;
mod transport;
