#![allow(dead_code)]
//! 配对接管材料与阶段日志：新设备完成账号配对后，凭签名候选与历史逐步接管旧设备的身份。
//!
//! 短码与 Hub 会话属于旧路径，已由账号 Registry 配对取代；这里只保留可重放的接管日志、
//! 签名候选校验与提交。

mod candidate;
pub use candidate::{
    AdoptionCandidate, ConfirmedPair, PairApproval, PairMaterials, validate_pair_materials,
};
mod journal;
pub use journal::{
    AdoptionGate, AdoptionPhase, AdoptionStatus, acknowledge_adoption,
    acknowledge_adoption_with_history, adoption_gate, advance_adoption, commit_adoption,
    prepare_adoption, recover_adoption_commit, resume_adoption,
};

/// 接管后、第一次重放出旧设备的海之前存在：这期间不收编任何出厂基线。
pub(crate) const ADOPTING_MARKER: &str = "identity/adopting_from_pairing";
