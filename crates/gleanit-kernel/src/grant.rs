#![forbid(unsafe_code)]
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::todo)]

//! 确定性能力授权交集引擎（`Grant = WorkerCeiling ∩ ScopeChain ∩ AuthoredBindings`）与动作审计账本。

use std::collections::BTreeSet;

use gleanit_types::{GleanItError, HlcTimestamp, Result, RunId};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::registry::{ExecutionSurface, InterfaceRegistry, SinkClass};

/// 执行主体逻辑角色。
#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PrincipalRole {
    Router,
    Worker,
}

/// 能力集合抽象（支持全集单位元与显式有限集合交集运算）。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "items", rename_all = "snake_case")]
pub enum CapabilitySet {
    All,
    Explicit(BTreeSet<String>),
}

impl CapabilitySet {
    #[must_use]
    pub fn explicit<I, S>(iter: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        Self::Explicit(iter.into_iter().map(Into::into).collect())
    }

    #[must_use]
    pub fn contains(&self, capability_id: &str) -> bool {
        match self {
            Self::All => true,
            Self::Explicit(set) => set.contains(capability_id),
        }
    }

    #[must_use]
    pub fn intersect(&self, other: &Self) -> Self {
        match (self, other) {
            (Self::All, rhs) => rhs.clone(),
            (lhs, Self::All) => lhs.clone(),
            (Self::Explicit(a), Self::Explicit(b)) => {
                Self::Explicit(a.intersection(b).cloned().collect())
            }
        }
    }
}

/// 多跳衰减授权范围链（每增加一跳只能单调收窄权限交集，绝不可越跳扩权）。
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScopeChain {
    hops: Vec<BTreeSet<String>>,
}

impl ScopeChain {
    #[must_use]
    pub fn unrestricted() -> Self {
        Self { hops: Vec::new() }
    }

    #[must_use]
    pub fn attenuate<I, S>(&self, hop_ceiling: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        let mut next = self.hops.clone();
        next.push(hop_ceiling.into_iter().map(Into::into).collect());
        Self { hops: next }
    }

    #[must_use]
    pub fn hops(&self) -> &[BTreeSet<String>] {
        &self.hops
    }

    /// 计算整条委派链的单调衰减交集：$\bigcap_{i=0}^{k-1} \text{hop}_i$。
    #[must_use]
    pub fn effective_ceiling(&self) -> CapabilitySet {
        let mut iter = self.hops.iter();
        let Some(first) = iter.next() else {
            return CapabilitySet::All;
        };
        let mut acc = first.clone();
        for hop in iter {
            acc = acc.intersection(hop).cloned().collect();
        }
        CapabilitySet::Explicit(acc)
    }
}

/// 单次能力求值上下文。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GrantContext {
    pub principal: PrincipalRole,
    pub run_id: Option<RunId>,
    pub worker_ceiling: CapabilitySet,
    pub scope_chain: ScopeChain,
    pub authored_bindings: BTreeSet<String>,
}

/// 能力调用请求。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CapabilityInvocation {
    pub capability_id: String,
    pub arguments_json: String,
}

impl CapabilityInvocation {
    #[must_use]
    pub fn new(capability_id: impl Into<String>, arguments_json: impl Into<String>) -> Self {
        Self {
            capability_id: capability_id.into(),
            arguments_json: arguments_json.into(),
        }
    }
}

/// 动作账本裁决结果。
#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MovementOutcome {
    Granted,
    PermissionDenied,
}

/// 不可变动作审计记录（含被拒绝的动作）。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MovementRecord {
    pub movement_id: Uuid,
    pub run_id: Option<RunId>,
    pub principal: PrincipalRole,
    pub capability_id: String,
    pub resolved_sink: Option<SinkClass>,
    pub outcome: MovementOutcome,
    pub detail: String,
    pub hlc: HlcTimestamp,
}

/// 通过全部门禁核准的能力调用凭证。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GrantedInvocation {
    pub capability_id: String,
    pub resolved_sink: SinkClass,
    pub surface: ExecutionSurface,
    pub movement_id: Uuid,
}

/// 内核动作账本。
#[derive(Clone, Debug, Default)]
pub struct MovementLedger {
    records: Vec<MovementRecord>,
}

impl MovementLedger {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    #[must_use]
    pub fn records(&self) -> &[MovementRecord] {
        &self.records
    }

    pub fn record_movement(&mut self, record: MovementRecord) {
        self.records.push(record);
    }

    pub(crate) fn clear_for_rehydrate(&mut self) {
        self.records.clear();
    }
}

/// 模型外确定性能力授权重算引擎。
#[derive(Clone, Debug, Default)]
pub struct GrantEngine;

impl GrantEngine {
    #[must_use]
    pub fn new() -> Self {
        Self
    }

    /// 每次请求到达时在模型外确定性重算 `Grant = WorkerCeiling ∩ ScopeChain ∩ AuthoredBindings`。
    #[must_use]
    pub fn compute_effective_grant(
        registry: &InterfaceRegistry,
        ctx: &GrantContext,
    ) -> BTreeSet<String> {
        let ceiling = ctx
            .worker_ceiling
            .intersect(&ctx.scope_chain.effective_ceiling());

        let mut granted = BTreeSet::<String>::new();
        for bound_cap in &ctx.authored_bindings {
            if ceiling.contains(bound_cap) && registry.get_capability(bound_cap).is_some() {
                granted.insert(bound_cap.clone());
            }
        }

        // 架构级硬剥夺 `Router` 的终端、文件改写与代码库变更能力
        if ctx.principal == PrincipalRole::Router {
            granted.retain(|cap_id| {
                registry
                    .get_capability(cap_id)
                    .map(|desc| {
                        !matches!(
                            desc.surface,
                            ExecutionSurface::SandboxShell | ExecutionSurface::SandboxFileWrite
                        ) && desc.sink_class != SinkClass::CodeRepositoryMutation
                    })
                    .unwrap_or(false)
            });
        }

        granted
    }

    pub fn evaluate(
        &self,
        registry: &InterfaceRegistry,
        ctx: &GrantContext,
        invocation: &CapabilityInvocation,
        hlc: HlcTimestamp,
        ledger: &mut MovementLedger,
    ) -> Result<GrantedInvocation> {
        // 严格从内核注册表解析汇点分类，不听模型自己的说法
        let Some(desc) = registry.get_capability(&invocation.capability_id) else {
            let detail = format!("拒绝未在盲内核注册的能力 `{}`", invocation.capability_id);
            ledger.record_movement(MovementRecord {
                movement_id: Uuid::new_v4(),
                run_id: ctx.run_id,
                principal: ctx.principal,
                capability_id: invocation.capability_id.clone(),
                resolved_sink: None,
                outcome: MovementOutcome::PermissionDenied,
                detail: detail.clone(),
                hlc,
            });
            return Err(GleanItError::PermissionDenied { detail });
        };

        let resolved_sink = desc.sink_class;
        let surface = desc.surface;

        // 1. 架构级能力剥夺：Router 严禁触碰终端、文件写或代码仓库变更
        if ctx.principal == PrincipalRole::Router
            && (matches!(
                surface,
                ExecutionSurface::SandboxShell | ExecutionSurface::SandboxFileWrite
            ) || resolved_sink == SinkClass::CodeRepositoryMutation)
        {
            let detail = format!(
                "架构级能力剥夺：Router 角色禁止调用终端/改文件/代码变更能力 `{}`",
                invocation.capability_id
            );
            ledger.record_movement(MovementRecord {
                movement_id: Uuid::new_v4(),
                run_id: ctx.run_id,
                principal: ctx.principal,
                capability_id: invocation.capability_id.clone(),
                resolved_sink: Some(resolved_sink),
                outcome: MovementOutcome::PermissionDenied,
                detail: detail.clone(),
                hlc,
            });
            return Err(GleanItError::PermissionDenied { detail });
        }

        // 2. 确定性交集求值：Grant = WorkerCeiling ∩ ScopeChain ∩ AuthoredBindings
        let effective = Self::compute_effective_grant(registry, ctx);
        if !effective.contains(&invocation.capability_id) {
            let detail = format!(
                "能力 `{}` 不在有效授权交集 (WorkerCeiling ∩ ScopeChain ∩ AuthoredBindings) 内",
                invocation.capability_id
            );
            ledger.record_movement(MovementRecord {
                movement_id: Uuid::new_v4(),
                run_id: ctx.run_id,
                principal: ctx.principal,
                capability_id: invocation.capability_id.clone(),
                resolved_sink: Some(resolved_sink),
                outcome: MovementOutcome::PermissionDenied,
                detail: detail.clone(),
                hlc,
            });
            return Err(GleanItError::PermissionDenied { detail });
        }

        let movement_id = Uuid::new_v4();
        ledger.record_movement(MovementRecord {
            movement_id,
            run_id: ctx.run_id,
            principal: ctx.principal,
            capability_id: invocation.capability_id.clone(),
            resolved_sink: Some(resolved_sink),
            outcome: MovementOutcome::Granted,
            detail: String::from("ok"),
            hlc,
        });

        Ok(GrantedInvocation {
            capability_id: invocation.capability_id.clone(),
            resolved_sink,
            surface,
            movement_id,
        })
    }
}
