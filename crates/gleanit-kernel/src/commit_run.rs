//! Caller-owned commit IDs: recover authoritative history before creating work.
use super::*;
use gleanit_types::ArtifactId;
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct CreationIntent {
    run_id: RunId,
    title: String,
    workspace_dir: Option<PathBuf>,
    workspace_tree_blake3: Option<ArtifactId>,
}
fn conflict() -> GleanItError {
    GleanItError::IntegrityViolation {
        detail: "commit run creation binding conflict".into(),
    }
}

impl<S: MaterializedStore> BlindKernel<S> {
    /// Same ID and immutable binding returns the committed run's current progress.
    /// No new checkpoint or RunUpserted is emitted when that event already exists,
    /// even if its subsequent materialization failed or this kernel was reopened.
    pub fn ensure_commit_run(
        &mut self,
        run_id: RunId,
        title: impl Into<String>,
        workspace_dir: Option<PathBuf>,
        local_wall_ms: u64,
    ) -> Result<RunRecord> {
        let title = title.into();
        // This reuses the existing signed-spine rehydrator on a temporary view.
        // A conflicting request cannot mutate the live cache or materialized rows.
        let mut committed = RunStateMachine::new();
        committed.rehydrate_from_spine(&self.spine)?;
        if let Some(run) = committed.get_run(run_id).cloned() {
            if run.mode != RunMode::Commit
                || run.title != title
                || run.workspace_dir != workspace_dir
            {
                return Err(conflict());
            }
            let row = run.to_materialized()?;
            if self
                .spine
                .store()
                .list_runs()?
                .iter()
                .find(|row| row.run_id == run_id)
                != Some(&row)
            {
                self.spine.store_mut().upsert_run(&row)?;
            }
            self.runs.put_run(run.clone());
            return Ok(run);
        }
        if self
            .spine
            .store()
            .list_runs()?
            .iter()
            .any(|run| run.run_id == run_id)
        {
            return Err(GleanItError::IntegrityViolation {
                detail: "run has no authoritative signed creation".into(),
            });
        }
        let checkpoints: Vec<_> = self
            .spine
            .store()
            .list_checkpoints()?
            .into_iter()
            .filter(|cp| {
                cp.run_id == Some(run_id)
                    && cp.agent_id == self.spine.agent_id()
                    && cp.device_id == self.spine.local_device().device_id()
            })
            .collect();
        let key = format!("kernel/commit-creation/v1/{run_id}");
        let intent = match self.spine.store().get_private_blob(&key)? {
            Some(bytes) => {
                let intent: CreationIntent =
                    serde_json::from_str(&bytes).map_err(|_| conflict())?;
                if intent.run_id != run_id
                    || intent.title != title
                    || intent.workspace_dir != workspace_dir
                {
                    return Err(conflict());
                }
                intent
            }
            None => {
                if !checkpoints.is_empty() {
                    return Err(conflict());
                }
                let workspace_tree_blake3 = workspace_dir
                    .as_ref()
                    .map(|dir| compute_workspace_tree_blake3(dir))
                    .transpose()?;
                let intent = CreationIntent {
                    run_id,
                    title,
                    workspace_dir,
                    workspace_tree_blake3,
                };
                let encoded = serde_json::to_string(&intent).map_err(|_| conflict())?;
                // Intent precedes checkpoint creation; retry cannot relabel a
                // checkpoint-only partial write with another title/workspace.
                self.spine.store_mut().put_private_blob(&key, &encoded)?;
                intent
            }
        };
        let checkpoint_lock = match checkpoints.as_slice() {
            [] => self.lock_spine_checkpoint_with_hash(
                run_id,
                intent.workspace_tree_blake3,
                local_wall_ms,
            )?,
            [cp] => CheckpointLock {
                checkpoint_id: cp.checkpoint_id,
                locked_hlc: cp.hlc,
                workspace_tree_blake3: intent.workspace_tree_blake3,
            },
            _ => return Err(conflict()),
        };
        let initial = RunRecord {
            run_id,
            mode: RunMode::Commit,
            status: RunStatus::Active,
            title: intent.title,
            workspace_dir: intent.workspace_dir,
            checkpoint_lock: Some(checkpoint_lock),
            touched_sinks: BTreeSet::new(),
            evolved_skills: Vec::new(),
            verification_mark: None,
            updated_hlc: cp_lock_hlc_fallback(&self.spine),
        };
        self.persist_run_record(initial, local_wall_ms)
    }
}
