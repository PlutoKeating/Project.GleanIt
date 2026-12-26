// 管理页与守护进程之间的载荷（docs/GOVERNANCE_SURFACE.md 第 3 节）。时间一律是毫秒时间戳。

export type SyncState = "local-only" | "synced" | "behind";

export interface OverviewHost {
  host: string;
  name: string;
  connected: boolean;
  last_seen_ms: number | null;
}

export interface SeaOverview {
  agent: { name: string; since_ms: number };
  counts: { core_values: number; about_user: number; memories: number; muted: number };
  pending: { disclosures: number; approvals: number };
  hosts: OverviewHost[];
  sync: { state: SyncState; cloud_url: string | null; devices: number; last_synced_ms: number | null };
}

export interface IdentityItem {
  id: string;
  label: string;
  text: string;
  layer: string;
  since_ms: number;
  source: MemorySource;
}

export interface CoreValue {
  id: string;
  statement: string;
  rationale: string | null;
  since_ms: number;
  evidence_count: number;
  source: MemorySource;
}

export interface TemperamentItem {
  id: string;
  statement: string;
  since_ms: number;
  source: MemorySource;
}

export interface ChangeEvidence {
  episode_id: string;
  host: string;
  at_ms: number;
}

export interface SelfChange {
  id: string;
  target_id: string;
  summary: string;
  at_ms: number;
  acknowledged: boolean;
  evidence: ChangeEvidence[];
}

export interface SeaSelf {
  identity: IdentityItem[];
  core_values: CoreValue[];
  temperament: TemperamentItem[];
  changes: SelfChange[];
  lately: SelfLately;
}

/** 他独处时：回想、出去读、想先提的事，和你给他定的节律。 */
export interface SelfLately {
  last_reflected_ms: number | null;
  last_explored_ms: number | null;
  curious: string[];
  bring_up: string | null;
  read: LatelyRead[];
  speak_first: boolean;
  /** 不打扰的时段：[开始的钟点, 结束的钟点]，本地时间，含头不含尾。 */
  quiet_hours: number[] | null;
}

export interface LatelyRead {
  id: string;
  text: string;
  at_ms: number;
}

export interface Preference {
  id: string;
  statement: string;
  since_ms: number;
  by_owner: boolean;
}

export const MEMORY_SOURCE_KINDS = [
  "owner",
  "owner_evidence",
  "self",
  "host",
  "reflection",
  "explore",
  "sayit",
  "jellit",
  "import",
  "system",
] as const;

export type MemorySourceKind = (typeof MEMORY_SOURCE_KINDS)[number];

export interface MemorySource {
  kind: MemorySourceKind;
  /** 一句人话：谁、在哪里、怎么留下的。 */
  label: string;
}

export interface MemoryItem {
  id: string;
  text: string;
  layer: string;
  topic: string | null;
  since_ms: number;
  valid_until_ms: number | null;
  muted: boolean;
  untrusted: boolean;
  by_owner: boolean;
  source: MemorySource;
}

export type MemoryHistoryAction = "created" | "corrected" | "muted" | "unmuted" | "expired";

export interface MemoryHistoryEntry {
  at_ms: number;
  action: MemoryHistoryAction;
  by: string;
}

export interface MemoryDetail extends MemoryItem {
  supersedes: string | null;
  history: MemoryHistoryEntry[];
}

export interface SeaUser {
  preferences: Preference[];
  facts: MemoryItem[];
}

export interface Relation {
  id: string;
  peer: string;
  commitments: string[];
  their_model: string[];
  trust: number;
}

export interface Focus {
  self_weight: number;
  us_weight: number;
  floor_self: number;
  floor_locked: boolean;
}

export interface SeaUs {
  /** 约定、共同经历与默契，最近的在前。 */
  moments: MemoryItem[];
  relations: Relation[];
  focus: Focus;
}

export interface Directive {
  id: string;
  title: string;
  text: string;
  since_ms: number;
  /** 他为什么立下这一条；自带的约束是空的。 */
  why: string;
}

export interface Baseline {
  directives: Directive[];
  deployment: Directive[];
}

export type HostCheckKey = "core" | "recall" | "signal" | "compaction";

export interface HostCheck {
  key: HostCheckKey;
  ok: boolean;
  detail: string;
}

export const ACCESS_CATEGORIES = ["myself", "about_you", "us", "past", "products", "write"] as const;

export type AccessCategory = (typeof ACCESS_CATEGORIES)[number];

/** 一个工具的六个开关，和这份范围是怎么来的。 */
export type HostAccess = Record<AccessCategory, boolean> & {
  origin: "default" | "carried_over" | "chosen";
};

export interface HostView {
  host: string;
  name: string;
  installed: boolean;
  version: string | null;
  connected: boolean;
  checks: HostCheck[];
  access: HostAccess;
  /** 只有产品才有：会交回去的是哪几条、用户同意到哪一步。 */
  giving: Giving | null;
}

export interface Giving {
  product: string;
  allowed: boolean;
  paired: boolean;
  stopped: boolean;
  paused: boolean;
  last_given_ms: number | null;
  items: { kind: string; text: string; refused: boolean }[];
  refused: number;
}

export interface HostsView {
  hosts: HostView[];
}

export interface DeviceSummary {
  id: string;
  name: string;
  added_ms: number;
}

export interface Device extends DeviceSummary {
  last_seen_ms: number | null;
}

export interface DevicesView {
  this_device: DeviceSummary;
  devices: Device[];
  hub: { url: string | null; connected: boolean };
  /** 根密钥用口令锁着：移除设备要输口令。 */
  needs_passphrase: boolean;
}

export type AuditActor = "self" | "owner" | "owner_evidence" | "arbiter" | "import" | "system";

export interface AuditItem {
  seq: number;
  at_ms: number;
  kind: string;
  summary: string;
  actor: AuditActor;
  entry_id: string | null;
}

export type MemoryState = "active" | "muted" | "expired";

export interface MemoriesQuery {
  query?: string;
  state?: MemoryState;
  cursor?: string;
  limit?: number;
}

export interface MemoriesPage {
  items: MemoryItem[];
  next_cursor: string | null;
  total: number;
}

export interface AuditQuery {
  cursor?: string;
  limit?: number;
}

export interface AuditPage {
  items: AuditItem[];
  next_cursor: string | null;
}

export interface EntryWrite {
  id: string;
  audit_seq: number;
}

/** 他回想时送给云端模型的一次，原样。 */
export interface Sent {
  at_ms: number;
  hidden: boolean;
  text: string;
}

export interface SentView {
  /** 送之前抹不抹身份；密码一类始终抹掉。 */
  hide: boolean;
  last: Sent | null;
}

export interface PrivateTerms {
  terms: string[];
}

/** 各个工具的担保与评分。 */
export interface StandingView {
  /** 上一次取评分的时间；没取过为空。 */
  fetched_ms: number | null;
  /** 满多少份才公布。 */
  enough: number;
  reasons: { id: string; good: boolean; text: string }[];
  agents: AgentStanding[];
}

export interface AgentStanding {
  id: string;
  name: string;
  /** 我们还担不担保；`on` 是从哪天起，`why` 是凭什么或为什么撤下。 */
  vouched: boolean;
  on: string;
  why: string[];
  /** 现在还不能打分的原因；能打就为空。 */
  barrier: string | null;
  rated: {
    total: number;
    /** 1 分到 5 分各有几份。 */
    scores: number[];
    score: number;
    reasons: { text: string; good: boolean; count: number }[];
  } | null;
  mine: {
    score: number;
    reasons: string[];
    send_by_ms: number | null;
    sent: boolean;
    problem: string | null;
  } | null;
}

export type ProductAct =
  | "login"
  | "connect"
  | "renew"
  | "link"
  | "same"
  | "different"
  | "pause"
  | "resume"
  | "disconnect"
  | "cancel"
  | "forget"
  | "open";

/** 能接的一款产品。现状和按钮都由后台程序写好，照着画。 */
export interface ProductRow {
  product: string;
  name: string;
  state: string;
  connected: boolean;
  note: string;
  /** 要核对的六位数。 */
  code: string | null;
  problem: string | null;
  buttons: { act: ProductAct; label: string; url: string | null }[];
  /** 在等：隔两秒再问一次。 */
  waiting: boolean;
}

export interface ProductsView {
  products: ProductRow[];
  /** 刚按下的按钮要在浏览器里打开的地址。 */
  open: string | null;
}

export type EntryAbout = "user" | "us" | "world";

/** 十四个读，其余是写。`params: null` 表示这个方法没有参数，请求体不带 `params`。 */
export interface SeaMethods {
  sea_overview: { params: null; result: SeaOverview };
  sea_self: { params: null; result: SeaSelf };
  sea_user: { params: null; result: SeaUser };
  sea_us: { params: null; result: SeaUs };
  sea_memories: { params: MemoriesQuery; result: MemoriesPage };
  sea_memory: { params: { id: string }; result: MemoryDetail };
  sea_baseline: { params: null; result: Baseline };
  sea_hosts: { params: null; result: HostsView };
  sea_devices: { params: null; result: DevicesView };
  sea_audit: { params: AuditQuery; result: AuditPage };
  sea_private_terms: { params: null; result: PrivateTerms };
  sea_products: { params: null; result: ProductsView };
  sea_product_act: { params: { product: string; act: ProductAct }; result: ProductsView };
  sea_standing: { params: { refresh: boolean }; result: StandingView };
  sea_agent_rate: { params: { agent: string; score: number; reasons: string[] }; result: StandingView };
  sea_agent_rate_withhold: { params: { agent: string }; result: StandingView };
  sea_entry_add: { params: { about: EntryAbout; text: string }; result: EntryWrite };
  sea_self_write: { params: { about: string }; result: SeaSelf };
  sea_host_access_set: {
    params: { host: string; category?: AccessCategory; allowed: boolean };
    result: HostsView;
  };
  sea_sent: { params: null; result: SentView };
  sea_sent_hide_set: { params: { hide: boolean }; result: SentView };
  sea_private_term_set: { params: { text: string; keep: boolean }; result: PrivateTerms };
  sea_entry_update: { params: { id: string; text: string }; result: EntryWrite };
  sea_entry_mute: { params: { id: string; muted: boolean }; result: EntryWrite };
  sea_entry_erase: { params: { id: string }; result: EntryWrite };
  sea_focus_set: { params: { self_weight: number }; result: SeaUs };
  sea_rhythm_set: {
    params: { speak_first: boolean; quiet_hours: number[] | null };
    result: SeaSelf;
  };
  sea_device_revoke: { params: { device_id: string; passphrase: string }; result: DevicesView };
}

export type SeaMethod = keyof SeaMethods;

export const SEA_READ_METHODS = [
  "sea_overview",
  "sea_self",
  "sea_user",
  "sea_us",
  "sea_memories",
  "sea_memory",
  "sea_baseline",
  "sea_hosts",
  "sea_devices",
  "sea_audit",
  "sea_private_terms",
  "sea_products",
  "sea_sent",
  "sea_standing",
] as const satisfies readonly SeaMethod[];

export const SEA_WRITE_METHODS = [
  "sea_product_act",
  "sea_agent_rate",
  "sea_agent_rate_withhold",
  "sea_entry_add",
  "sea_self_write",
  "sea_host_access_set",
  "sea_private_term_set",
  "sea_sent_hide_set",
  "sea_entry_update",
  "sea_entry_mute",
  "sea_entry_erase",
  "sea_focus_set",
  "sea_rhythm_set",
  "sea_device_revoke",
] as const satisfies readonly SeaMethod[];
