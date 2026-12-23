#![forbid(unsafe_code)]
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::todo)]

//! 持久化 `Run` 状态机与 `Checkpoint` 锁定。

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use gleanit_spine::{MaterializedRun, MaterializedStore, SpineEngine};
use gleanit_types::{ArtifactId, GleanItError, HlcTimestamp, Result, RunId};
use serde::{Deserialize, Serialize};

use crate::grant::MovementRecord;
use crate::registry::SinkClass;
use crate::verifier::VerificationMark;

pub(crate) const KERNEL_SPINE_SCHEMA: &str = "gleanit.kernel.v1";
/// 持久化 `Run` 生命周期状态。
#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunStatus {
    Active,
    SuspendedCheckpoint,
    VerifiedPendingMark,
    Completed,
    Aborted,
}

impl RunStatus {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::SuspendedCheckpoint => "suspended_checkpoint",
            Self::VerifiedPendingMark => "verified_pending_mark",
            Self::Completed => "completed",
            Self::Aborted => "aborted",
        }
    }
}

/// `Commit Run` 认领后锁定的状态脊柱断点元数据。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckpointLock {
    pub checkpoint_id: ArtifactId,
    pub locked_hlc: HlcTimestamp,
    pub workspace_tree_blake3: Option<ArtifactId>,
}

/// 物化在状态脊柱中的完整 `Run` 数据记录（非临时内存进程句柄）。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunRecord {
    pub run_id: RunId,
    pub status: RunStatus,
    pub title: String,
    pub workspace_dir: Option<PathBuf>,
    pub checkpoint_lock: Option<CheckpointLock>,
    pub touched_sinks: BTreeSet<SinkClass>,
    pub verification_mark: Option<VerificationMark>,
    pub updated_hlc: HlcTimestamp,
}

impl RunRecord {
    /// 是否触及必须经洁净室校验器验收的高危/代码变更汇点。
    #[must_use]
    pub fn requires_clean_room_verifier(&self) -> bool {
        self.touched_sinks
            .iter()
            .copied()
            .any(SinkClass::requires_clean_room_verifier)
    }

    pub(crate) fn to_materialized(&self) -> Result<MaterializedRun> {
        let detail = serde_json::to_string(self).map_err(|e| GleanItError::SerializationError {
            detail: format!("序列化 RunRecord 物化详情失败: {e}"),
        })?;
        Ok(MaterializedRun {
            run_id: self.run_id,
            status: String::from(self.status.as_str()),
            title: self.title.clone(),
            detail,
            updated_hlc: self.updated_hlc,
        })
    }
}

/// `Commit Run` 结项回执。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommitCompletionReport {
    pub run_id: RunId,
    pub verifier_runs: u64,
    pub verification_mark: Option<VerificationMark>,
    pub final_status: RunStatus,
}

/// 写入状态脊柱事件链的盲内核结构化审计载荷。
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct KernelSpineEnvelope {
    pub schema: String,
    pub event: KernelSpinePayload,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(crate) enum KernelSpinePayload {
    RunUpserted { run: Box<RunRecord> },
    MovementLogged { movement: MovementRecord },
}

impl KernelSpineEnvelope {
    pub(crate) fn encode(event: KernelSpinePayload) -> Result<String> {
        serde_json::to_string(&Self {
            schema: String::from(KERNEL_SPINE_SCHEMA),
            event,
        })
        .map_err(|e| GleanItError::SerializationError {
            detail: format!("编码内核脊柱事件载荷失败: {e}"),
        })
    }
}

/// `Run` 持久化状态机。
#[derive(Clone, Debug, Default)]
pub struct RunStateMachine {
    runs: BTreeMap<RunId, RunRecord>,
}

impl RunStateMachine {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    #[must_use]
    pub fn get_run(&self, run_id: RunId) -> Option<&RunRecord> {
        self.runs.get(&run_id)
    }

    pub(crate) fn put_run(&mut self, record: RunRecord) {
        self.runs.insert(record.run_id, record);
    }

    #[must_use]
    pub fn list_runs(&self) -> Vec<&RunRecord> {
        self.runs.values().collect()
    }

    /// 从签名事件脊柱重放出 `Run` 记录，同一遍里把动作记录交给 `movements`。可以反复重放。
    pub fn rehydrate_from_spine<S: MaterializedStore>(
        &mut self,
        spine: &SpineEngine<S>,
        movements: &mut Vec<MovementRecord>,
    ) -> Result<usize> {
        self.runs.clear();
        let all_events = spine.store().list_all_events()?;
        let mut applied = 0usize;

        for (ev, _) in all_events {
            let Ok(envelope) = serde_json::from_str::<KernelSpineEnvelope>(&ev.payload_utf8) else {
                continue;
            };
            if envelope.schema != KERNEL_SPINE_SCHEMA {
                continue;
            }
            match envelope.event {
                KernelSpinePayload::RunUpserted { run } => {
                    let run = *run;
                    if let Some(mark) = &run.verification_mark {
                        mark.verify_integrity()?;
                    }
                    self.runs.insert(run.run_id, run);
                    applied = applied.saturating_add(1);
                }
                KernelSpinePayload::MovementLogged { movement } => movements.push(movement),
            }
        }

        Ok(applied)
    }
}
