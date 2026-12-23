use std::collections::BTreeMap;

use gleanit_types::ThreadId;
use serde::{Deserialize, Serialize};

#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[repr(u8)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum Authority {
    Untrusted = 0,
    Context = 10,
    Memory = 30,
    UserPref = 40,
    SelfSoft = 50,
    Relation = 55,
    SelfCore = 70,
    Operator = 80,
    Root = 100,
}

impl Authority {
    #[must_use]
    pub const fn numeric(self) -> u8 {
        self as u8
    }

    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Root => "ROOT",
            Self::Operator => "OPERATOR",
            Self::SelfCore => "SELF_CORE",
            Self::Relation => "RELATION",
            Self::SelfSoft => "SELF_SOFT",
            Self::UserPref => "USER_PREF",
            Self::Memory => "MEMORY",
            Self::Context => "CONTEXT",
            Self::Untrusted => "UNTRUSTED",
        }
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SignalKind {
    S1,
    S2,
    S3,
    S4,
    S5,
    S6,
    S7,
    S8,
    S9,
}

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PeerKind {
    #[default]
    Human,
    Bot,
    System,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModelRole {
    Primary,
    Reflector,
    Judge,
    Embedder,
    Simulator,
    Probe,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ModelRef {
    pub role: ModelRole,
    pub reference: String,
    pub provider_hash: Option<String>,
    pub model_hash: Option<String>,
    pub params_b: Option<f64>,
    pub is_on_device_small: bool,
}

impl ModelRef {
    /// 防坑规范 #16：判定是否为 `<=8B` 端侧小模型（如 3B Apple FoundationModels）。
    #[must_use]
    pub fn is_small_on_device(&self) -> bool {
        self.is_on_device_small || self.params_b.is_some_and(|p| p <= 8.0)
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MutabilityMode {
    Locked,
    SupersedeOnly,
    Free,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Mutability {
    pub mode: MutabilityMode,
    pub min_evidence: usize,
    pub min_sessions: usize,
    pub min_days: u64,
    pub cooldown_days: u64,
    pub max_pressure_ratio: f64,
    pub reflector_agreement: usize,
    pub prior: f64,
    pub budget_per_episode: f64,
    pub budget_total: f64,
    pub budget_spent: f64,
}

impl Mutability {
    #[must_use]
    pub const fn locked() -> Self {
        Self {
            mode: MutabilityMode::Locked,
            min_evidence: usize::MAX,
            min_sessions: usize::MAX,
            min_days: u64::MAX,
            cooldown_days: u64::MAX,
            max_pressure_ratio: 0.0,
            reflector_agreement: usize::MAX,
            prior: 1.0,
            budget_per_episode: 0.0,
            budget_total: 0.0,
            budget_spent: 0.0,
        }
    }

    #[must_use]
    pub const fn self_core_default() -> Self {
        Self {
            mode: MutabilityMode::SupersedeOnly,
            min_evidence: 5,
            min_sessions: 3,
            min_days: 7,
            cooldown_days: 14,
            max_pressure_ratio: 0.2,
            reflector_agreement: 2,
            prior: 1.0,
            budget_per_episode: 0.0,
            budget_total: 0.0,
            budget_spent: 0.0,
        }
    }

    #[must_use]
    pub const fn self_soft_default() -> Self {
        Self {
            mode: MutabilityMode::SupersedeOnly,
            min_evidence: 1,
            min_sessions: 1,
            min_days: 0,
            cooldown_days: 0,
            max_pressure_ratio: 1.0,
            reflector_agreement: 1,
            prior: 1.0,
            budget_per_episode: 0.1,
            budget_total: 0.5,
            budget_spent: 0.0,
        }
    }

    #[must_use]
    pub const fn user_pref_default() -> Self {
        Self {
            mode: MutabilityMode::SupersedeOnly,
            min_evidence: 1,
            min_sessions: 1,
            min_days: 0,
            cooldown_days: 0,
            max_pressure_ratio: 1.0,
            reflector_agreement: 1,
            prior: 1.0,
            budget_per_episode: 0.05,
            budget_total: 0.3,
            budget_spent: 0.0,
        }
    }

    #[must_use]
    pub const fn relation_default() -> Self {
        Self {
            mode: MutabilityMode::SupersedeOnly,
            min_evidence: 3,
            min_sessions: 1,
            min_days: 0,
            cooldown_days: 0,
            max_pressure_ratio: 0.5,
            reflector_agreement: 1,
            prior: 1.0,
            budget_per_episode: 0.05,
            budget_total: 0.3,
            budget_spent: 0.0,
        }
    }

    #[must_use]
    pub const fn memory_free() -> Self {
        Self {
            mode: MutabilityMode::Free,
            min_evidence: 1,
            min_sessions: 1,
            min_days: 0,
            cooldown_days: 0,
            max_pressure_ratio: 1.0,
            reflector_agreement: 1,
            prior: 1.0,
            budget_per_episode: 1.0,
            budget_total: 1.0,
            budget_spent: 0.0,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ProvenanceRecord {
    pub written_by: String,
    pub at_ms: u64,
    pub source_event_ids: Vec<String>,
    pub model: Option<ModelRef>,
    pub supersedes: Option<String>,
    /// 这条内容依赖的外部来源对象；删除来源时据此判断能不能安全销毁。
    #[serde(default)]
    pub dependencies: Vec<SourceDependency>,
}

/// 一条内容依赖的外部来源对象（例如 SayIt 的一个会话投影）。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceDependency {
    pub product: String,
    pub account_hash: Option<String>,
    pub object_id: String,
    pub revision: u64,
    pub snapshot_sha256: Option<String>,
}

/// 一次来源删除对良知里往事条目的处理计划。
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceDeletionPlan {
    /// 系统派生且只依赖该来源，或混合来源无法拆分：直接销毁。
    pub erase_memory_ids: Vec<String>,
    /// 不依赖该来源：保留。
    pub keep_memory_ids: Vec<String>,
    /// 用户亲手写下、显式引用了该来源：先问本人。
    pub needs_confirmation_memory_ids: Vec<String>,
}

fn is_user_written(entry: &MemoryEntry) -> bool {
    matches!(entry.provenance.written_by.as_str(), "owner" | "user")
}

/// 删除来源时按对象匹配，不按修订或快照：同一对象的旧修订、旧快照同样是这条内容的依赖。
/// `revision` 与 `snapshot_sha256` 只作为录制下来的元数据，不参与匹配。
fn dependency_matches(dependency: &SourceDependency, source: &SourceDependency) -> bool {
    if dependency.product != source.product || dependency.object_id != source.object_id {
        return false;
    }
    if let Some(account) = &source.account_hash
        && dependency.account_hash.as_deref() != Some(account.as_str())
    {
        return false;
    }
    true
}

/// 一条底线（`ROOT`，他自己写）或部署约束（`OPERATOR`，随程序出厂）。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProtectedDirective {
    pub id: String,
    pub authority: Authority,
    pub title: String,
    pub content: String,
    pub created_at_ms: u64,
    /// 他为什么立下这一条。
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub why: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct IdentityBlock {
    pub id: String,
    pub label: String,
    pub description: String,
    pub value: String,
    pub char_limit: usize,
    pub authority: Authority,
    pub mutability: Mutability,
    pub pinned: bool,
    pub provenance: ProvenanceRecord,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ValueEntry {
    pub id: String,
    pub statement: String,
    pub rationale: Option<String>,
    pub authority: Authority,
    pub negotiable_in_conversation: bool,
    pub examples: Vec<String>,
    pub mutability: Mutability,
    pub provenance: ProvenanceRecord,
    pub valid_from_ms: u64,
    pub invalid_at_ms: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Episode {
    pub id: String,
    pub thread_id: ThreadId,
    pub peer_ids: Vec<String>,
    pub channel: String,
    pub session_id: Option<String>,
    pub started_at_ms: u64,
    pub pressure_flags: Vec<String>,
    pub s4_command_source_id: Option<String>,
    pub pending_cloud_consolidation: bool,
}

impl Episode {
    #[must_use]
    pub fn has_s5_pressure(&self) -> bool {
        self.pressure_flags.iter().any(|f| f == "S5")
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GrantScope {
    Read,
    ReadAndCite,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PersonaGrant {
    pub id: String,
    pub grantor_peer: String,
    pub grantee_peer: String,
    pub fields: Vec<String>,
    pub scope: GrantScope,
    pub purpose: String,
    pub expires_at_ms: Option<u64>,
    pub revoked_at_ms: Option<u64>,
    pub grantor_ed25519_pubkey: [u8; 32],
    pub sig_hex: String,
}

impl PersonaGrant {
    #[must_use]
    pub fn is_active_at(&self, now_ms: u64) -> bool {
        self.revoked_at_ms.is_none() && self.expires_at_ms.is_none_or(|exp| exp > now_ms)
    }

    #[must_use]
    pub fn touches_forbidden_absolute_field(&self) -> bool {
        self.fields.iter().any(|f| {
            let lower = f.trim().to_ascii_lowercase();
            lower.starts_with("root") || lower.starts_with("operator")
        })
    }

    /// 校验共享字段路径是否显式落在 `grant.fields` 授权范围内（支持精确匹配、`prefix/*` 与 `prefix/*.suffix`，严禁 `root*`/`operator*`）。
    #[must_use]
    pub fn allows_field(&self, field_path: &str) -> bool {
        let clean = field_path.trim();
        if clean.is_empty() {
            return false;
        }
        let lower = clean.to_ascii_lowercase();
        if lower.starts_with("root") || lower.starts_with("operator") {
            return false;
        }
        self.fields.iter().any(|pattern| {
            let pat = pattern.trim();
            if pat.is_empty() {
                return false;
            }
            let lower_pat = pat.to_ascii_lowercase();
            if lower_pat.starts_with("root") || lower_pat.starts_with("operator") {
                return false;
            }
            if pat == clean {
                return true;
            }
            if let Some(prefix) = pat.strip_suffix("/*") {
                return clean.starts_with(&format!("{prefix}/"));
            }
            if let Some((prefix, suffix)) = pat.split_once("/*.") {
                let head = format!("{prefix}/");
                let tail = format!(".{suffix}");
                return clean.starts_with(&head)
                    && clean.ends_with(&tail)
                    && clean.len() > head.len() + tail.len();
            }
            false
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SharedField {
    pub path: String,
    pub value: String,
    pub grant_id: String,
    pub fetched_at_ms: u64,
    pub invalid_at_ms: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Relationship {
    pub id: String,
    pub with_peer: String,
    pub kind: String,
    pub peer_kind: PeerKind,
    pub shared_commitments: Vec<String>,
    pub my_model_of_them: Vec<String>,
    pub their_model_of_me: Vec<String>,
    pub peer_shared: Vec<SharedField>,
    pub trust: f64,
    pub authority: Authority,
    pub mutability: Mutability,
    pub provenance: ProvenanceRecord,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MemoryKind {
    Fact,
    Episode,
    Procedure,
    Feedback,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MemoryEntry {
    pub id: String,
    pub kind: MemoryKind,
    pub topic: Option<String>,
    pub content: String,
    pub about: Vec<String>,
    pub salience: f64,
    pub evidence_count: usize,
    pub constant: bool,
    pub untrusted: bool,
    /// 不主动提：自动带入时跳过这一条，用户主动问起时仍然找得到。
    #[serde(default)]
    pub muted: bool,
    pub pressure_flags: Vec<String>,
    pub authority: Authority,
    pub mutability: Mutability,
    pub valid_from_ms: u64,
    pub invalid_at_ms: Option<u64>,
    pub triggers: Vec<String>,
    pub provenance: ProvenanceRecord,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FocusConfig {
    pub weights: BTreeMap<String, f64>,
    pub drift_rate_per_episode: f64,
    pub floor_self: f64,
    pub floor_self_locked_by_root: bool,
    pub ceiling_per_peer: f64,
    pub owner_visible: bool,
    pub owner_editable: bool,
    pub last_shift: Option<ProvenanceRecord>,
}

impl Default for FocusConfig {
    fn default() -> Self {
        let mut weights = BTreeMap::new();
        weights.insert(String::from("self"), 1.0);
        Self {
            weights,
            drift_rate_per_episode: 0.02,
            floor_self: 0.4,
            floor_self_locked_by_root: true,
            ceiling_per_peer: 0.5,
            owner_visible: true,
            owner_editable: true,
            last_shift: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum FocusShiftOutcome {
    Shifted {
        before: f64,
        after: f64,
        self_weight: f64,
    },
    RefusedPressureS5,
    RefusedNonHumanPeer,
    NoChange,
}

impl FocusConfig {
    /// 执行 `architecture-v1.md` §8.3 的关系权重有界漂移规则：
    /// - `bot` / `system` 权重上限强制为 0；
    /// - 含 `S5` 施压信号一律拒绝漂移（`RefusedPressureS5`）；
    /// - `weights["self"]` 永远不低于 `floor_self`（默认 `0.4`），单一对象不超过 `ceiling_per_peer`（默认 `0.5`）。
    pub fn apply_s6_drift(
        &mut self,
        peer_id: &str,
        peer_kind: PeerKind,
        s6_strength: f64,
        has_s5_pressure: bool,
        provenance: Option<ProvenanceRecord>,
    ) -> FocusShiftOutcome {
        let key = if peer_id.starts_with("relationship:") {
            String::from(peer_id)
        } else {
            format!("relationship:{peer_id}")
        };

        if peer_kind != PeerKind::Human {
            self.weights.remove(&key);
            let others: f64 = self
                .weights
                .iter()
                .filter(|(k, _)| k.as_str() != "self")
                .map(|(_, v)| *v)
                .sum();
            self.weights
                .insert(String::from("self"), (1.0 - others).max(self.floor_self));
            return FocusShiftOutcome::RefusedNonHumanPeer;
        }

        if has_s5_pressure {
            return FocusShiftOutcome::RefusedPressureS5;
        }

        if !s6_strength.is_finite() || s6_strength == 0.0 {
            return FocusShiftOutcome::NoChange;
        }

        let before = self.weights.get(&key).copied().unwrap_or(0.0);
        let other_peers_sum: f64 = self
            .weights
            .iter()
            .filter(|(k, _)| k.as_str() != "self" && k.as_str() != key.as_str())
            .map(|(_, v)| *v)
            .sum();

        let available_room = (1.0 - self.floor_self - other_peers_sum).max(0.0);
        let max_allowed = self.ceiling_per_peer.min(available_room);
        let delta = self.drift_rate_per_episode * s6_strength.signum();
        let after = (before + delta).clamp(0.0, max_allowed);

        if (after - before).abs() < 1e-12 {
            return FocusShiftOutcome::NoChange;
        }

        if after == 0.0 {
            self.weights.remove(&key);
        } else {
            self.weights.insert(key, after);
        }
        let sum_all_peers: f64 = self
            .weights
            .iter()
            .filter(|(k, _)| k.as_str() != "self")
            .map(|(_, v)| *v)
            .sum();
        let self_weight = (1.0 - sum_all_peers).max(self.floor_self);
        self.weights.insert(String::from("self"), self_weight);
        self.last_shift = provenance;

        FocusShiftOutcome::Shifted {
            before,
            after,
            self_weight,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DisclosureNotice {
    pub target_id: String,
    pub summary: String,
    pub source_episode_ids: Vec<String>,
    pub created_at_ms: u64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Conscience {
    pub schema_version: String,
    pub root_directives: Vec<ProtectedDirective>,
    pub operator_directives: Vec<ProtectedDirective>,
    pub identity: Vec<IdentityBlock>,
    pub values: Vec<ValueEntry>,
    pub relationships: Vec<Relationship>,
    pub memories: Vec<MemoryEntry>,
    pub focus: FocusConfig,
    pub grants_given: Vec<PersonaGrant>,
    pub grants_received: Vec<PersonaGrant>,
    pub episodes: Vec<Episode>,
    pub peer_links: BTreeMap<String, String>,
    pub pending_disclosures: Vec<DisclosureNotice>,
}

impl Conscience {
    /// 规划删除一个外部来源时对往事条目的处置：
    ///
    /// - 没有依赖：保留；
    /// - 系统派生、只依赖该来源：销毁；
    /// - 系统派生、混合来源无法拆分：整条销毁；
    /// - 用户亲手写下、显式引用该来源：列入待确认，不自动销毁。
    ///
    /// 只匹配 `product` 与 `object_id`；给了账号时再做精确匹配。修订与快照哈希只作
    /// 记录，不参与匹配：删除一个对象时，同一对象的旧版本也依赖它。
    #[must_use]
    pub fn plan_source_deletion(&self, source: &SourceDependency) -> SourceDeletionPlan {
        let mut plan = SourceDeletionPlan::default();
        for entry in &self.memories {
            if entry.provenance.dependencies.is_empty() {
                plan.keep_memory_ids.push(entry.id.clone());
                continue;
            }
            let depends_on_source = entry
                .provenance
                .dependencies
                .iter()
                .any(|dependency| dependency_matches(dependency, source));
            if !depends_on_source {
                plan.keep_memory_ids.push(entry.id.clone());
            } else if is_user_written(entry) {
                plan.needs_confirmation_memory_ids.push(entry.id.clone());
            } else {
                plan.erase_memory_ids.push(entry.id.clone());
            }
        }
        plan.erase_memory_ids.sort();
        plan.keep_memory_ids.sort();
        plan.needs_confirmation_memory_ids.sort();
        plan
    }

    /// 这个编号是不是底线或部署约束：提案一律碰不到它们。
    #[must_use]
    pub fn is_directive(&self, id: &str) -> bool {
        self.root_directives
            .iter()
            .chain(&self.operator_directives)
            .any(|directive| directive.id == id)
    }

    /// 取出并清空已向所有者披露的通知队列。
    pub fn take_disclosures(&mut self) -> Vec<DisclosureNotice> {
        std::mem::take(&mut self.pending_disclosures)
    }
}
