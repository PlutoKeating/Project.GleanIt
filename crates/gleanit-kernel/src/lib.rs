#![forbid(unsafe_code)]
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::todo)]

//! `gleanit-kernel` — 盲微内核。
//!
//! 只管状态脊柱、权限、运行记录与客观校验，不认识具体的模型供应商和业务工具。

mod commit_run;
pub mod grant;
pub mod registry;
pub mod run_machine;
pub mod verifier;

pub use grant::{
    CapabilityInvocation, CapabilitySet, GrantContext, GrantEngine, GrantedInvocation,
    MovementLedger, MovementOutcome, MovementRecord, PrincipalRole, ScopeChain,
};
pub use registry::{
    ArtifactEntry, ArtifactEntryKind, ArtifactManifest, ArtifactRef, CapabilityDescriptor,
    ExecutionSurface, InterfaceRegistry, SinkClass, compute_workspace_tree_blake3,
    compute_workspace_tree_manifest,
};
pub use run_machine::{
    CheckpointLock, CommitCompletionReport, RunRecord, RunStateMachine, RunStatus,
};
pub use verifier::{
    CleanRoomVerifierDag, CleanRoomVerifierEngine, ParsedTestCounts, VerificationMark,
    VerifiedCandidateReceipt, VerifierNode, parse_verifier_test_counts,
};

use std::collections::BTreeSet;
use std::path::PathBuf;

use gleanit_crypto::PackCompartment;
use gleanit_sandbox::SandboxManager;
use gleanit_spine::{MaterializedStore, SpineEngine};
use gleanit_types::{GleanItError, HlcTimestamp, Result, RunId};

use crate::run_machine::{KernelSpineEnvelope, KernelSpinePayload};

/// 统一盲微内核门面。
pub struct BlindKernel<S: MaterializedStore> {
    spine: SpineEngine<S>,
    sandbox: SandboxManager,
    registry: InterfaceRegistry,
    grant_engine: GrantEngine,
    ledger: MovementLedger,
    runs: RunStateMachine,
    verifier: CleanRoomVerifierEngine,
}

impl<S: MaterializedStore> BlindKernel<S> {
    #[must_use]
    pub fn new(spine: SpineEngine<S>, sandbox: SandboxManager) -> Self {
        Self {
            spine,
            sandbox,
            registry: InterfaceRegistry::new(),
            grant_engine: GrantEngine::new(),
            ledger: MovementLedger::new(),
            runs: RunStateMachine::new(),
            verifier: CleanRoomVerifierEngine::new(),
        }
    }

    #[must_use]
    pub const fn spine(&self) -> &SpineEngine<S> {
        &self.spine
    }

    pub fn spine_mut(&mut self) -> &mut SpineEngine<S> {
        &mut self.spine
    }

    #[must_use]
    pub const fn sandbox(&self) -> &SandboxManager {
        &self.sandbox
    }

    #[must_use]
    pub const fn registry(&self) -> &InterfaceRegistry {
        &self.registry
    }

    #[must_use]
    pub const fn ledger(&self) -> &MovementLedger {
        &self.ledger
    }

    #[must_use]
    pub const fn runs(&self) -> &RunStateMachine {
        &self.runs
    }

    #[must_use]
    pub const fn total_verifier_runs(&self) -> u64 {
        self.verifier.total_verifier_runs()
    }

    fn append_kernel_payload(
        &mut self,
        payload: KernelSpinePayload,
        local_wall_ms: u64,
    ) -> Result<HlcTimestamp> {
        let encoded = KernelSpineEnvelope::encode(payload)?;
        let ev = self
            .spine
            .append_event(PackCompartment::Core, &encoded, local_wall_ms)?;
        Ok(ev.header.hlc)
    }

    fn persist_run_record(&mut self, record: RunRecord, local_wall_ms: u64) -> Result<RunRecord> {
        let mut updated = record;
        let predicted_hlc = self.spine.local_hlc().tick(
            local_wall_ms,
            self.spine.local_device().device_id().hlc_node_tag(),
        )?;
        updated.updated_hlc = predicted_hlc;
        let event_hlc = self.append_kernel_payload(
            KernelSpinePayload::RunUpserted {
                run: Box::new(updated.clone()),
            },
            local_wall_ms,
        )?;
        updated.updated_hlc = event_hlc;
        let materialized = updated.to_materialized()?;
        self.spine.store_mut().upsert_run(&materialized)?;
        self.runs.put_run(updated.clone());
        Ok(updated)
    }

    fn lock_spine_checkpoint_with_hash(
        &mut self,
        run_id: RunId,
        workspace_tree_blake3: Option<gleanit_types::ArtifactId>,
        local_wall_ms: u64,
    ) -> Result<CheckpointLock> {
        let _ = self.spine.seal_checkpoint(Some(run_id), local_wall_ms)?;
        let latest_cp =
            self.spine
                .store()
                .latest_checkpoint()?
                .ok_or_else(|| GleanItError::StorageError {
                    detail: String::from("封存 Commit Run 检查点后未能读取最新 SpineCheckpoint"),
                })?;
        Ok(CheckpointLock {
            checkpoint_id: latest_cp.checkpoint_id,
            locked_hlc: latest_cp.hlc,
            workspace_tree_blake3,
        })
    }

    pub fn register_capability(&mut self, descriptor: CapabilityDescriptor) -> Result<()> {
        self.registry.register_host_capability(descriptor)
    }

    /// 启动任务承诺态 `Commit Run` 并立即在状态脊柱上锁定 `Checkpoint`。
    pub fn spawn_commit_run(
        &mut self,
        title: impl Into<String>,
        workspace_dir: Option<PathBuf>,
        local_wall_ms: u64,
    ) -> Result<RunRecord> {
        self.ensure_commit_run(RunId::new_v4(), title, workspace_dir, local_wall_ms)
    }

    /// 每次能力调用到达时在模型外确定性重算 `Grant` 并记录动作账本。
    #[allow(clippy::too_many_arguments)]
    pub fn authorize_capability(
        &mut self,
        principal: PrincipalRole,
        run_id: Option<RunId>,
        worker_ceiling: CapabilitySet,
        scope_chain: ScopeChain,
        authored_bindings: BTreeSet<String>,
        invocation: &CapabilityInvocation,
        local_wall_ms: u64,
    ) -> Result<GrantedInvocation> {
        if let Some(rid) = run_id {
            let rec = self
                .runs
                .get_run(rid)
                .ok_or_else(|| GleanItError::invalid_id("RunId", format!("未知的 Run `{rid}`")))?;
            if rec.status != RunStatus::Active && rec.status != RunStatus::VerifiedPendingMark {
                return Err(GleanItError::PermissionDenied {
                    detail: format!("Run `{rid}` 已处于终态 {:?}，禁止继续执行能力", rec.status),
                });
            }
        }

        let eval_hlc = self.spine.local_hlc().tick(
            local_wall_ms,
            self.spine.local_device().device_id().hlc_node_tag(),
        )?;

        let ctx = GrantContext {
            principal,
            run_id,
            worker_ceiling,
            scope_chain,
            authored_bindings,
        };

        let eval_res = self.grant_engine.evaluate(
            &self.registry,
            &ctx,
            invocation,
            eval_hlc,
            &mut self.ledger,
        );

        if let Some(latest_movement) = self.ledger.records().last().cloned() {
            let _ = self.append_kernel_payload(
                KernelSpinePayload::MovementLogged {
                    movement: latest_movement,
                },
                local_wall_ms,
            )?;
        }
        let granted = eval_res?;

        // 将内核权威判定的 SinkClass 记入对应 Run 的触达汇点集合（未发生状态变更时绝不在内存单独篡改 updated_hlc）
        if let Some(rid) = run_id {
            self.record_run_touched_sink(rid, granted.resolved_sink, local_wall_ms)?;
        }

        Ok(granted)
    }

    fn record_run_touched_sink(
        &mut self,
        run_id: RunId,
        sink: SinkClass,
        local_wall_ms: u64,
    ) -> Result<()> {
        if let Some(mut rec) = self.runs.get_run(run_id).cloned() {
            let sink_inserted = rec.touched_sinks.insert(sink);
            let invalidated_pending =
                rec.status == RunStatus::VerifiedPendingMark && sink.requires_clean_room_verifier();
            if invalidated_pending {
                rec.status = RunStatus::Active;
            }
            if sink_inserted || invalidated_pending {
                let _ = self.persist_run_record(rec, local_wall_ms)?;
            }
        }
        Ok(())
    }

    /// 没改过代码的 `Commit Run` 免检结项；改过代码的必须走洁净室。
    pub fn complete_commit_run_without_verifier(
        &mut self,
        run_id: RunId,
        local_wall_ms: u64,
    ) -> Result<CommitCompletionReport> {
        let mut run =
            self.runs.get_run(run_id).cloned().ok_or_else(|| {
                GleanItError::invalid_id("RunId", format!("未知的 Run `{run_id}`"))
            })?;
        if run.requires_clean_room_verifier() {
            return Err(GleanItError::VerificationFailed {
                detail: format!(
                    "Commit Run `{run_id}` 触及了高危/代码变更汇点 ({:?})，强制要求通过断网洁净室 CleanRoomVerifierDag 验收",
                    run.touched_sinks
                ),
            });
        }

        run.status = RunStatus::Completed;
        let saved = self.persist_run_record(run, local_wall_ms)?;
        Ok(CommitCompletionReport {
            run_id,
            verifier_runs: 0,
            verification_mark: None,
            final_status: saved.status,
        })
    }

    /// 第一阶段客观验收：在断网只读洁净室沙箱中运行 `CleanRoomVerifierDag` 并生成候选收据。
    pub fn verify_commit_candidate(
        &mut self,
        run_id: RunId,
        dag: &CleanRoomVerifierDag,
        local_wall_ms: u64,
    ) -> Result<VerifiedCandidateReceipt> {
        let mut run =
            self.runs.get_run(run_id).cloned().ok_or_else(|| {
                GleanItError::invalid_id("RunId", format!("未知的 Run `{run_id}`"))
            })?;
        if run.status == RunStatus::Completed || run.status == RunStatus::Aborted {
            return Err(GleanItError::VerificationFailed {
                detail: format!("Run `{run_id}` 已处于终态 {:?}", run.status),
            });
        }
        let candidate_ws =
            run.workspace_dir
                .clone()
                .ok_or_else(|| GleanItError::VerificationFailed {
                    detail: format!("Commit Run `{run_id}` 缺少候选工作区路径"),
                })?;

        let receipt = self
            .verifier
            .execute_dag(&self.sandbox, run_id, &candidate_ws, dag)?;

        run.status = RunStatus::VerifiedPendingMark;
        let _ = self.persist_run_record(run, local_wall_ms)?;
        Ok(receipt)
    }

    /// 第二阶段签发凭证并结项：复核候选工作区树 `BLAKE3` 未发生漂移后签发 `VerificationMark` 并封存脊柱检查点。
    pub fn finalize_commit_with_receipt(
        &mut self,
        receipt: &VerifiedCandidateReceipt,
        local_wall_ms: u64,
    ) -> Result<CommitCompletionReport> {
        let mut run = self.runs.get_run(receipt.run_id).cloned().ok_or_else(|| {
            GleanItError::invalid_id("RunId", format!("未知的 Run `{}`", receipt.run_id))
        })?;
        if run.status != RunStatus::VerifiedPendingMark {
            return Err(GleanItError::VerificationFailed {
                detail: format!(
                    "Commit Run `{}` 当前状态为 {:?}，必须先通过最新候选校验进入 VerifiedPendingMark",
                    receipt.run_id, run.status
                ),
            });
        }
        if run.workspace_dir.as_deref() != Some(receipt.candidate_workspace.as_path()) {
            return Err(GleanItError::IntegrityViolation {
                detail: String::from("候选校验收据绑定的工作区路径与目标 Commit Run 不一致"),
            });
        }

        let mark_hlc = self.spine.local_hlc().tick(
            local_wall_ms,
            self.spine.local_device().device_id().hlc_node_tag(),
        )?;
        let mark = self.verifier.mint_mark_for_receipt(receipt, mark_hlc)?;
        mark.verify_integrity()?;

        run.status = RunStatus::Completed;
        run.verification_mark = Some(mark.clone());
        let saved = self.persist_run_record(run, local_wall_ms)?;
        let _ = self
            .spine
            .seal_checkpoint(Some(receipt.run_id), local_wall_ms)?;

        Ok(CommitCompletionReport {
            run_id: receipt.run_id,
            verifier_runs: receipt.verifier_runs,
            verification_mark: Some(mark),
            final_status: saved.status,
        })
    }

    /// 按汇点自动路由 `Commit Run` 结项：普通问答免检零延迟秒结；代码/高危汇点强制执行洁净室 `CleanRoomVerifierDag`。
    pub fn complete_commit_run(
        &mut self,
        run_id: RunId,
        dag: Option<&CleanRoomVerifierDag>,
        local_wall_ms: u64,
    ) -> Result<CommitCompletionReport> {
        let requires_verifier = self
            .runs
            .get_run(run_id)
            .map(RunRecord::requires_clean_room_verifier)
            .unwrap_or(false);

        match (requires_verifier, dag) {
            (false, None) => self.complete_commit_run_without_verifier(run_id, local_wall_ms),
            (_, Some(verifier_dag)) => {
                let receipt = self.verify_commit_candidate(run_id, verifier_dag, local_wall_ms)?;
                self.finalize_commit_with_receipt(&receipt, local_wall_ms)
            }
            (true, None) => Err(GleanItError::VerificationFailed {
                detail: format!(
                    "Commit Run `{run_id}` 触及了高危/代码变更汇点，必须提供 CleanRoomVerifierDag"
                ),
            }),
        }
    }

    /// 从状态脊柱重放出 `Run` 与动作账本，全部事件只读一遍。
    pub fn rehydrate_from_spine(&mut self) -> Result<usize> {
        let mut movements = Vec::new();
        let applied = self
            .runs
            .rehydrate_from_spine(&self.spine, &mut movements)?;
        self.ledger.clear_for_rehydrate();
        for movement in movements {
            self.ledger.record_movement(movement);
        }
        Ok(applied)
    }

    /// 中止未结项的 `Run`（状态持久化为 `Aborted`）。
    pub fn abort_run(
        &mut self,
        run_id: RunId,
        reason: impl Into<String>,
        local_wall_ms: u64,
    ) -> Result<RunRecord> {
        let mut run =
            self.runs.get_run(run_id).cloned().ok_or_else(|| {
                GleanItError::invalid_id("RunId", format!("未知的 Run `{run_id}`"))
            })?;
        if run.status == RunStatus::Completed {
            return Err(GleanItError::PermissionDenied {
                detail: format!("已结项 Completed 的 Run `{run_id}` 无法逆向中止"),
            });
        }
        run.status = RunStatus::Aborted;
        run.title = format!("{} [aborted: {}]", run.title, reason.into());
        self.persist_run_record(run, local_wall_ms)
    }
}

fn cp_lock_hlc_fallback<S: MaterializedStore>(spine: &SpineEngine<S>) -> HlcTimestamp {
    spine.local_hlc()
}
