//! Durable caller-owned RunId recovery on the real SQLite spine.
use gleanit_crypto::{AccountRootKey, DeviceIdentity, EpochKeyRing};
use gleanit_kernel::{BlindKernel, HeartScheduler, LeasePosture, RunStatus, SleepPhase};
use gleanit_sandbox::{SandboxConfig, SandboxManager};
use gleanit_spine::{MaterializedStore, RusqliteWalStore, SpineEngine};
use gleanit_types::{AgentId, DeviceId, HlcTimestamp, RunId};
use std::{fs, path::PathBuf, process::Command};
type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

struct Fixture {
    home: PathBuf,
    agent: AgentId,
    device: DeviceIdentity,
    ring: EpochKeyRing,
}
impl Fixture {
    fn new() -> TestResult<Self> {
        let home =
            PathBuf::from("/tmp/opencode").join(format!("ensure-run-{}", uuid::Uuid::new_v4()));
        fs::create_dir(&home)?;
        let agent = AgentId::new_v4();
        let device = DeviceIdentity::generate(DeviceId::new_v4())?;
        let root = AccountRootKey::generate()?;
        let ring = EpochKeyRing::new_genesis(agent, &root, device.public_record())?;
        Ok(Self {
            home,
            agent,
            device,
            ring,
        })
    }
    fn open(&self) -> TestResult<BlindKernel<RusqliteWalStore>> {
        let store = RusqliteWalStore::open(&self.home.join("spine.sqlite"))?;
        let hlc = store
            .list_device_events(self.device.device_id())?
            .last()
            .map(|event| event.header.hlc)
            .unwrap_or_else(|| {
                HlcTimestamp::from_parts(1000, 0, self.device.device_id().hlc_node_tag())
            });
        Ok(BlindKernel::new(
            SpineEngine::new(
                self.agent,
                self.device.clone(),
                self.ring.clone(),
                hlc,
                store,
            )?,
            SandboxManager::new(SandboxConfig::new(&self.home)),
            HeartScheduler::new(1, 0.2, SleepPhase::Awake),
            LeasePosture::PartitionLocal,
        ))
    }
    fn sql(&self, sql: &str) -> TestResult {
        // SQLite triggers fail actual existing writes; no replacement store or
        // added Rust dependency. The control connection never writes run data.
        let output = Command::new("python3").args(["-I", "-c", "import sqlite3,sys; c=sqlite3.connect(sys.argv[1]); c.executescript(sys.argv[2]); c.close()"])
            .arg(self.home.join("spine.sqlite")).arg(sql).env("HOME", &self.home).output()?;
        assert!(output.status.success(), "SQLite fault fixture failed");
        Ok(())
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.home);
    }
}

fn counts(kernel: &BlindKernel<RusqliteWalStore>) -> TestResult<(usize, usize)> {
    Ok((
        kernel.spine().store().list_all_events()?.len(),
        kernel.spine().store().list_checkpoints()?.len(),
    ))
}

#[test]
fn same_id_reopen_returns_original_checkpoint_and_completed_progress() -> TestResult {
    let f = Fixture::new()?;
    let mut kernel = f.open()?;
    let id = RunId::new_v4();
    let original = kernel.ensure_commit_run(id, "immutable task", Some(f.home.clone()), 1001)?;
    let before = counts(&kernel)?;
    assert_eq!(
        kernel.ensure_commit_run(id, "immutable task", Some(f.home.clone()), 1002)?,
        original
    );
    assert_eq!(counts(&kernel)?, before);
    kernel.complete_commit_run_without_verifier(id, 1003)?;
    let completed = kernel.runs().get_run(id).ok_or("completed run")?.clone();
    assert_eq!(completed.status, RunStatus::Completed);
    let before = counts(&kernel)?;
    let rows = kernel.spine().store().list_runs()?;
    drop(kernel);
    let mut kernel = f.open()?; // deliberately no prior explicit rehydrate call
    let reopened = kernel.ensure_commit_run(id, "immutable task", Some(f.home.clone()), 1010)?;
    assert_eq!(reopened, completed);
    assert_eq!(reopened.checkpoint_lock, original.checkpoint_lock);
    assert!(
        kernel
            .ensure_commit_run(id, "different task", Some(f.home.clone()), 1011)
            .is_err()
    );
    assert!(
        kernel
            .ensure_commit_run(id, "immutable task", None, 1011)
            .is_err()
    );
    assert_eq!(counts(&kernel)?, before);
    assert_eq!(kernel.spine().store().list_runs()?, rows);
    Ok(())
}

#[test]
fn committed_event_before_materialization_recovers_without_second_creation() -> TestResult {
    let f = Fixture::new()?;
    let mut kernel = f.open()?;
    let id = RunId::new_v4();
    f.sql("CREATE TRIGGER fail_run BEFORE INSERT ON runs BEGIN SELECT RAISE(ABORT,'synthetic materialization failure'); END;")?;
    assert!(
        kernel
            .ensure_commit_run(id, "durable event", None, 1001)
            .is_err()
    );
    assert_eq!(counts(&kernel)?, (1, 1));
    assert!(kernel.runs().get_run(id).is_none());
    assert!(kernel.spine().store().list_runs()?.is_empty());
    let checkpoint = kernel.spine().store().list_checkpoints()?.remove(0);
    drop(kernel);
    f.sql("DROP TRIGGER fail_run;")?;
    let mut kernel = f.open()?;
    let restored = kernel.ensure_commit_run(id, "durable event", None, 1010)?;
    assert_eq!(
        restored.checkpoint_lock.as_ref().map(|cp| cp.checkpoint_id),
        Some(checkpoint.checkpoint_id)
    );
    assert_eq!(counts(&kernel)?, (1, 1));
    assert_eq!(kernel.spine().store().list_runs()?.len(), 1);
    assert_eq!(
        kernel.ensure_commit_run(id, "durable event", None, 1011)?,
        restored
    );
    assert_eq!(counts(&kernel)?, (1, 1));
    Ok(())
}

#[test]
fn checkpoint_only_retry_reuses_that_checkpoint_even_after_another_run() -> TestResult {
    let f = Fixture::new()?;
    let mut kernel = f.open()?;
    let id = RunId::new_v4();
    f.sql("CREATE TRIGGER fail_run_event BEFORE INSERT ON spine_events WHEN json_extract(NEW.payload_utf8,'$.event.kind')='run_upserted' BEGIN SELECT RAISE(ABORT,'synthetic event failure'); END;")?;
    assert!(
        kernel
            .ensure_commit_run(id, "original binding", None, 1001)
            .is_err()
    );
    assert_eq!(counts(&kernel)?, (0, 1));
    let checkpoint = kernel.spine().store().list_checkpoints()?.remove(0);
    drop(kernel);
    f.sql("DROP TRIGGER fail_run_event;")?;
    let mut kernel = f.open()?;
    assert!(
        kernel
            .ensure_commit_run(id, "conflicting retry", None, 1002)
            .is_err()
    );
    assert_eq!(counts(&kernel)?, (0, 1));
    let other = kernel.spawn_commit_run("other run", None, 1003)?;
    assert_ne!(other.run_id, id);
    assert_eq!(counts(&kernel)?, (1, 2));
    let resumed = kernel.ensure_commit_run(id, "original binding", None, 1004)?;
    assert_eq!(
        resumed.checkpoint_lock.as_ref().map(|cp| cp.checkpoint_id),
        Some(checkpoint.checkpoint_id)
    );
    assert_eq!(counts(&kernel)?, (2, 2));
    assert_eq!(
        kernel.ensure_commit_run(id, "original binding", None, 1010)?,
        resumed
    );
    assert_eq!(counts(&kernel)?, (2, 2));
    Ok(())
}
