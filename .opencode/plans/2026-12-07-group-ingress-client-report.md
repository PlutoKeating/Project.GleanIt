# Task3b/4b 前置：Rust 元数据 HTTP 客户端交接

范围：只实现 `gleanit-fabric::metadata` 的 Ingress / Group HTTP 接线与固定投影验签。没有来源连接器、平台 ACK、Inbox 安装、MLS、群运行态、DirectIp 原件传输、daemon 调度或上线行为。无新依赖、无提交、无真人账号或生产调用。

## 文件与复用

仓库根：`/home/pluto/Project.eWave/20-engineering/apps/GleanIt`。

- `crates/gleanit-fabric/src/metadata.rs`：注册 `pub mod ingress/groups` 和私有 wire helpers；现有公有方法签名不变。
- `crates/gleanit-fabric/src/metadata/transport.rs`：原请求方法委托到同一私有 `request_with`，允许群签名 GET headers 和群分页的独立响应上限；原方法语义/32KiB 上限不变。
- 新 `src/metadata/ingress.rs`、`src/metadata/ingress/wire.rs`、`src/metadata/groups.rs`、`src/metadata/groups/{contract,reads,transport}.rs`。
- 新 `crates/gleanit-fabric/tests/ingress_metadata.rs`、`tests/group_metadata.rs`、`tests/group_metadata/{support,node}.rs`。
- 本报告。其它改动均为开工前/并行 owner 的工作，不修改、不暂存、不回滚。

继续复用 `ControlPlaneConfig`、借用的 `AccountAccess`、现有 native/custom CA 与 SAN 校验、HTTPS-only、禁 proxy/redirect/retry、固定错误分类、递归重复键 JSON 检查。新 POST 原件限制 4096 字节；Ingress 响应仍限 32KiB；群响应限 256KiB（实际 64 条候选回执可超过旧 32KiB）。所有新类型的 Debug 固定脱敏；公有解析/HTTP 方法只返回 `MetadataError`，不保存响应正文、reqwest 错误、URL、Bearer。

## 共同约定

下面方法均在现有 `MetadataClient` 上；`R<T>` 为 `MetadataResult<T>`。省略展示的生命周期由 Rust 推导。所有 ID 字符串必须是小写规范 UUID；所有 hex 为小写；计数为 JS safe integer。数值时间均 Unix **毫秒**。

`AccountAccess` 只能来自已验证账号会话，每次调用借用；不缓存 Token、不刷新、不读取环境变量 sub 或旧 Hub 登录。401→`AuthRequired`、403→`Forbidden`、409→`Conflict`、410→`AccountDeleted`、404→`NotFound`；刷新/撤权决定归唯一 Actor。

固定 DTO 的 `from_bytes` 检查大小、重复/未知字段与结构；签名、身份和数值语义由 `verify`/HTTP 方法检查。`to_bytes` 是持久化原件用的编码器，不是授权判断。caller **先持久化原件，再 POST**。HTTP 方法严格解析、验签后发送传入的原始字节，保留空白；不重编码、不重签、不变更 operation_id、不自动 POST 重试。

## Ingress API

导入 `gleanit_fabric::metadata::ingress::*`。

```rust
IngressScope {
    authority_digest: [u8; 32], subject_hash: [u8; 32],
    agent_id: String, source_id: String,
}
IngressCheckpointRef { run_id: u64, seq: u64, commitment: String }
IngressCheckpoint {
    tip: String, run_id: u64, witness_epoch: u64, seq: u64,
    commitment: String, inherits: Option<IngressCheckpointRef>,
}
IngressPublication {
    device_id: String, tip: String, run_id: u64, witness_epoch: u64,
    seq: u64, commitment: String, inherits: Option<IngressCheckpointRef>,
    signature: String,
}
IngressReceipt {
    authority: String, owner: String, agent_id: String, source_id: String,
    publication: IngressPublication, accepted_at: u64,
}
IngressLease { device_id: String, witness_epoch: u64, expires_at: u64, run_id: u64 }
IngressState {
    run_id: Option<u64>, lease: Option<IngressLease>, lease_active: bool,
    floor: Option<IngressCheckpointRef>, latest: Option<IngressCheckpointRef>,
}
```

`source_id` 是持久随机 32 字节 hex；`tip/commitment` 是 32 字节 hex；signature 是 64 字节 hex。`run_id/witness_epoch/seq` 必须正数。所有可空线字段须显式 null，缺字段拒绝。

```rust
IngressPublication::sign(&IngressScope, &DeviceIdentity, IngressCheckpoint) -> R<IngressPublication>
IngressPublication::from_bytes(&[u8]) -> R<IngressPublication>
publication.to_bytes() -> R<Vec<u8>>
publication.verify(&IngressScope, expected_device_key: &[u8; 32]) -> R<()>
receipt.verify(&IngressScope, &IngressPublication, expected_device_key: &[u8; 32]) -> R<()>

client.ingress_state(&AccountAccess, &IngressScope) -> R<IngressState>
client.publish_ingress(&AccountAccess, &IngressScope, expected_device_key: &[u8; 32], exact_body: &[u8]) -> R<IngressReceipt>
client.ingress_receipt(&AccountAccess, &IngressScope, expected_device_key: &[u8; 32], exact_body: &[u8]) -> R<IngressReceipt>
```

三个 client 方法为 async。精确查询从持久原件提取 run_id/seq，回执必须匹配 A/U/Agent/source 和整个 publication，不能以更高 seq 代替成功。设备公钥由 caller 从已验证设备名册取得；本层只验签，不授设备权限。不改变 RegistryWitness 的六字段 lease 合同；run_id 只从新 state 取得。

caller 仍须证明完整检查点/继承材料已安装、commitment 用持久随机 nonce 构造，并将精确回执关联到原持久 ACK 操作；本层没有 ACK 或 manifest 参数。

## Group 输入与信任

导入 `gleanit_fabric::metadata::groups::*`。

```rust
GroupScope { authority_digest: [u8; 32], room: String }
GroupAuthor { owner: String, root: String, agent: String, device: String, key: String }
GroupKey { authority: String, room: String, algorithm: GroupKeyAlgorithm, public_key: String }
GroupKeyAlgorithm::Ed25519
GroupRead<'a> {
    scope: &'a GroupScope, author: &'a GroupAuthor,
    device: &'a DeviceIdentity, issued_at: u64,
}
GroupLogHead { seq: u64, head: String }
GroupAuthorizationRef { version: u64, intent_id: Option<String> }
```

- A/owner/root/key/head 都是 32 字节 hex；`GroupRead` 不保存账号 Token，设备 ID/公钥必须匹配实际 DeviceIdentity。GET 投影按合同数组，query 由窄方法生成，按键排序，不接收任意资源或任意 query。
- `GroupAuthor` **不是已授权设备证书**。本机签发使用已确认 U/root/device 绑定；候选回读传入作者历史绑定。caller 必须验证根锚、设备名册、群权限和相应历史位置。候选 HTTP 回执没有 owner/root/key，不能从当前请求者推断这些字段。
- `GroupKey` 的来源信任来自固定 HTTPS；自签回执不能自举信任。`group_key` 和 `group_invitation_key` 只取得并检查 A/room/algorithm/公钥，不写 pin。caller 首次确认并持久化 `(A,room,key)` 后，才把它作为 `expected_key` 传给验签方法；以后新取得的 key 必须调用 `matches_pin`，不能替换旧 pin。
- `key.validate(&GroupScope)`、`key.matches_pin(&GroupScope, &GroupKey)` 返回 `R<()>`；`GroupLogHead::genesis()` 返回 seq=0/全零 head。

### 管理原件

```rust
GroupIntent {
    room: String, operation_id: String, author_agent: String, author_device: String,
    authorization_ref: u64, action: GroupAction, signature: String,
}
GroupTarget { owner: String, agent: String, root: String, device: String, key: String, keypackage_digest: String }
GroupAction::Create { keypackage_digest: String }
GroupAction::Invite { target: GroupTarget, role: InviteRole, expires_at: u64 }
GroupAction::Activate { invite_id: String, admission_seq: u64 }
GroupAction::AddDevice { keypackage_digest: String }
GroupAction::RemoveAgent { target_agent: String }
GroupAction::RevokeSteward { target_agent: String }
GroupAction::Leave
GroupAction::RevokeDevice { target_device: String }
GroupAction::CancelInvite { invite_id: String }
InviteRole::{Member, Steward}

GroupIntent::sign(&GroupScope, &GroupAuthor, &DeviceIdentity, operation_id: String,
                  authorization_ref: u64, GroupAction) -> R<GroupIntent>
GroupIntent::from_bytes(&[u8]) -> R<GroupIntent>
intent.to_bytes() -> R<Vec<u8>>
intent.verify(&GroupScope, &GroupAuthor) -> R<()>
```

action 在 JSON 中按已审合同扁平化，固定 variant 严格限制额外字段；不提供通用 JSON args。Create/Activate 的 ref 为0；admission_seq 正数。九种管理动作已与独立 Node crypto 投影逐项对比。邀请有效期/权限和 activation 安装前提仍归 caller/服务的相应边界，本层不伪称已安装 MLS。

### 候选原件

```rust
GroupCandidateInput {
    operation_id: String, observed_log_head: GroupLogHead, claimed_base_epoch: u64,
    original_digest: String, authorization_ref: GroupAuthorizationRef,
}
GroupCandidate {
    room: String, operation_id: String, author_agent: String, author_device: String,
    observed_log_head: GroupLogHead, claimed_base_epoch: u64, original_digest: String,
    authorization_ref: GroupAuthorizationRef, signature: String,
}
GroupCandidate::sign(&GroupScope, &GroupAuthor, &DeviceIdentity, GroupCandidateInput) -> R<GroupCandidate>
GroupCandidate::from_bytes(&[u8]) -> R<GroupCandidate>
candidate.to_bytes() -> R<Vec<u8>>
candidate.verify(&GroupScope, &GroupAuthor) -> R<()>
```

original_digest/keypackage_digest 为32字节 hex，只允许随机化加密原件/公开 KeyPackage 的约定摘要；不存在正文、私密原件或上传 URL 字段。

## Group HTTP 方法（均 async）

```rust
client.group_key(&AccountAccess, &GroupRead) -> R<GroupKey>
client.group_invitation_key(&AccountAccess, &GroupRead, invite_id: &str) -> R<GroupKey>
client.create_group(&AccountAccess, &GroupScope, &GroupAuthor, exact_body: &[u8]) -> R<UnverifiedGroupCreate>
client.submit_group_intent(&AccountAccess, &GroupScope, &GroupAuthor, expected_key: &GroupKey, exact_body: &[u8]) -> R<GroupAuthorization>
client.submit_group_candidate(&AccountAccess, &GroupScope, &GroupAuthor, expected_key: &GroupKey, exact_body: &[u8]) -> R<GroupReceipt>
client.group_candidate(&AccountAccess, &GroupRead, expected_key: &GroupKey, author: &GroupAuthor, exact_body: &[u8]) -> R<GroupReceipt>
client.group_members(&AccountAccess, &GroupRead, after: Option<&str>) -> R<GroupMembers>
client.group_intents(&AccountAccess, &GroupRead, expected_key: &GroupKey, after: u64) -> R<GroupIntents>
client.group_candidates(&AccountAccess, &GroupRead, expected_key: &GroupKey, after: &GroupLogHead,
                        authorization_ref: u64, authors: &[GroupAuthor]) -> R<GroupCandidates>
client.group_invitation(&AccountAccess, &GroupRead, expected_key: &GroupKey, invite_id: &str,
                        after: u64, authors: &[GroupAuthor]) -> R<GroupInvitation>
```

Create 首次尚无服务 key，因此返回不公开字段、不可直接当授权的 `UnverifiedGroupCreate`。顺序为：持久 create 原件→create→固定 HTTPS `group_key`→caller 确认/保存 pin→`unverified.verify(&scope, &expected_key) -> R<GroupAuthorization>`。未知结果可精确重试原件，或读 intents 查同 operation_id；不会自动重试。

受邀设备尚不能 GET /key，先通过 `group_invitation_key` 的有限邀请 HTTPS 响应只取 key descriptor，caller 确认/pin 后再用 `group_invitation` 受检读取原件。不会把响应中自带 key 用于自动信任。

`authors` 按 `(agent,device)` 精确匹配；缺失或歧义拒绝。请提供该页所需的历史绑定，不把任意 claimed key 标成已授权。分页回执中的授权引用不替 caller 重放群管理历史。

## Group 回执字段和离线复验

```rust
GroupActorProjection { owner: String, root: String, key: String, roster_tip: String }
GroupAuthorization {
    authority: String, room: String, version: u64, at_seq: u64,
    intent: GroupIntent, actor: GroupActorProjection, signature: String,
}
GroupReceipt {
    authority: String, room: String, candidate: GroupCandidate, candidate_digest: String,
    seq: u64, previous_head: String, head: String, signature: String,
}
GroupMember {
    agent: String, owner: String, root: String, role: GroupRole, active: bool,
    authorization_ref: u64, joined_seq: u64, ended_seq: Option<u64>, revoked_version: u64,
}
GroupRole::{Owner, Steward, Member}
GroupMembers { entries: Vec<GroupMember>, next: Option<String> }
GroupIntents { authority: String, room: String, version: u64, entries: Vec<GroupAuthorization>, next: u64 }
GroupCandidates {
    authority: String, room: String, entries: Vec<GroupReceipt>, next: u64,
    head: GroupLogHead, authorization_ref: u64, through: u64,
}
GroupInvitation { invitation: GroupAuthorization, entries: Vec<GroupReceipt>, next: u64, key: GroupKey }

authorization.verify(&GroupScope, expected_key: &GroupKey) -> R<()>
receipt.verify(&GroupScope, expected_key: &GroupKey, &GroupAuthor) -> R<()>
receipt.log_head() -> GroupLogHead
intents.verify(&GroupScope, expected_key: &GroupKey, after: u64) -> R<()>
candidates.verify(&GroupScope, expected_key: &GroupKey, expected_after: &GroupLogHead,
                  authorization_ref: u64, authors: &[GroupAuthor]) -> R<()>
invitation.verify(&GroupScope, expected_key: &GroupKey, invite_id: &str, after: u64,
                  authors: &[GroupAuthor]) -> R<()>
```

授权记录核设备投影签名、投影摘要、服务签名；actor 是服务签名覆盖的历史声明，不取代 caller 名册验证。候选回执核设备签名、候选摘要、前后 head 公式、seq/observed-head 约束、服务签名；单条验签不证明完整历史连续。

普通候选分页必须从 caller 的已验 `expected_after` 接续，核连续 seq/前后 head、区间/授权回显、next/through/记录数量和可见 observed-prefix；不会推进本地游标。`page.head` 若仍超出取得前缀，只是 HTTPS 报告的上界，不是已验证/已应用位置。有限邀请是稀疏索引，验同 invite_id 和递增 seq，不把它当连续日志。

members 合同没有服务签名，只验证 HTTPS 来源、严格字段、排序和分页边界。不能把 members 快照冒充签名授权链。群候选“已入列”不表示 MLS 接受、已拿到原件、全群送达；后续 runtime 仍负责 WAIT_MATERIAL/处理结果和原子游标。

## 验证证据

全部 Cargo 命令使用共享 target，`CARGO_INCREMENTAL=0 TMPDIR=/tmp/opencode`。

- 首次 `cargo test -p gleanit-fabric --test ingress_metadata --test group_metadata`：预期失败，两个新模块尚未实现。
- `cargo test -p gleanit-fabric --test ingress_metadata --test group_metadata --test metadata`：通过；Ingress 4、Group 6、原 metadata 15，总25个。
- `cargo test -p gleanit-fabric --lib metadata::json::tests`：通过，复用 strict JSON 的2个单测；合计27个相关测试。
- `cargo check -p gleanit-fabric`：通过。
- `cargo clippy -p gleanit-fabric --all-targets -- -D warnings`：通过。
- `cargo fmt -p gleanit-fabric -- --check`：通过；格式化仅作用于 Owned 文件。

覆盖：两个服务合同的冻结合成签名向量；A/U/root/room/source/device/key及回执字段篡改；九种管理数组与独立 Node crypto 一致；真实 CA/SAN 正反例；redirect拒绝、账号过期/缺scope出站前拒绝、401/403/409/410分类、503及丢响应只发一次、超限 fixed/chunked 响应、重复/未知字段、原字节发送、精确回执/换key拒绝、分页完整性。

`node::production_node_enrollment_lease_ingress_and_group_signed_roundtrips` 在隔离 `/tmp/opencode/metadata-client-*` 启动合成 issuer/TLS proxy，**只读调用** `crates/gleanit-daemon/tests/account_controller/fixture.mjs <service-dir> <home>`；执行该服务的 `npm run build:node` 并运行生产 `dist/node/main.mjs`，没有复制业务处理器。测试经过 PKCE+userinfo、登记、原六字段 lease、state、签名 publish/精确查询/重试；群 create、HTTPS key、授权/成员读取、65条签名候选（64+1分页，超过32KiB）、精确候选查询/重试、邀请签名/有限候选查询/取消后409。断言 refresh=0，enroll=1，lease=1；home/子进程结束清理。没有改该 fixture，当前没有要求 controller owner 改参数。

## 未接线与下一步

交 controller/runtime owner 集成：从唯一账号 Actor 借用 access；保存随机 source、原件和服务 key pin；提供已验证设备/群历史绑定；在 Inbox/MLS 边界原子安装和推进游标。请求结果未知保持原件，不改操作 ID 掩盖冲突。HTTP 客户端完成不能称来源接入或群上线。

本轮不跑服务267全测、workspace/发行/真人平台检查；未派子代理，独立 review 由上游安排。新源码/测试/本报告仍为未提交文件，符合任务“无提交”；工作区其余脏文件属于并行 owner。下一步对这些 Owned 文件做独立 review，然后由后续 Task3b/4b 使用以上 API。

## fix1：收紧新 DTO 线格式（review ses_db2ec0d36ffeurGf6S6NHc3NY7）

唯一 P2：serde 的 struct derive 接受按声明字段顺序排列的数组，unit enum 接受 `{"Ed25519":null}` 等对象形式。`deny_unknown_fields` 不阻断这两类替代编码。此前合法签名在替代编码下仍能通过类型解析/验签并出网，错误 key 响应也可被接受。

修复只涉及本轮新增类型：

- `src/metadata/ingress/wire.rs` 新增私有 `canonical_wire!`，先用既有 `UniqueValue` 递归检查重复键，再经生成的 serde 字段解码器得到 DTO，最后比较解析值与固定序列化投影；不同形状拒绝，错误只含固定文本。
- `src/metadata/ingress.rs`、`groups.rs`、`groups/{contract,reads}.rs` 的新增派生 DTO 用 `serde(remote="Self")` 把生成 codec 放到该边界之后。struct 只接受 object，unit enum 只接受 string；嵌套 DTO 和直接 `serde_json::from_*` 同样受约束。原已有自定义解析的 `GroupIntent` 继续执行原严格投影比较。
- 不改变字段/签名数组/算法/API；不修改 `metadata.rs`、`metadata/transport.rs`、旧 `dto.rs/json.rs`、pairing、服务或 controller 夹具。比较投影不用于重建 HTTP body；合法请求仍发送 caller 的原字节。
- 新增6个 `fix1_` 测试及一个测试用 positional-array 构造 helper，均在原 Owned 测试文件内。

### 新反例与 TDD 证据

修复前实跑：

```text
CARGO_INCREMENTAL=0 TMPDIR=/tmp/opencode cargo test -p gleanit-fabric --test ingress_metadata --test group_metadata fix1_ -- --nocapture
=> exit 101：Group 3个新反例测试均失败，错误数组/对象枚举得到成功结果。
CARGO_INCREMENTAL=0 TMPDIR=/tmp/opencode cargo test -p gleanit-fabric --test ingress_metadata fix1_ -- --nocapture
=> exit 101：Ingress 2个新反例测试均失败，错误请求/响应数组得到成功结果。
```

修复后同一组5个反例通过；另补管理请求的已有拒绝路径回归，共6个 fix1 测试：

| 测试 | 断言 |
|---|---|
| `fix1_ingress_object_only_requests_fail_before_https` | 合法签名 publication 顶层数组、inherits 数组：publish/精确查询/公开 from_bytes 均 `InvalidRequest`，HTTPS 记录0；两次合法带空白原件逐字节相等 |
| `fix1_ingress_object_only_responses_fail_as_invalid_response` | receipt/publication/state/lease/floor/latest 的顶层或嵌套数组均 `InvalidResponse` |
| `fix1_group_object_only_requests_fail_before_https` | candidate 顶层数组、observed_log_head/authorization_ref 数组：提交/精确查询/from_bytes 均 `InvalidRequest`，HTTPS 记录0；两次合法带空白原件逐字节相等 |
| `fix1_group_object_only_and_string_enum_responses` | key 顶层数组或对象式 algorithm、members/entry 数组或对象式 role、receipt/candidate/head/ref 数组均 `InvalidResponse` |
| `fix1_unit_enums_are_strings_even_without_http` | 直接 serde 解析 GroupKeyAlgorithm/GroupRole/InviteRole 均拒绝对象式枚举，字符串正常 |
| `fix1_management_arrays_and_object_roles_never_leave_device` | 管理顶层数组、target 数组、对象式 invite role：`InvalidRequest` 且 HTTPS 记录0 |

最终复跑使用 `CARGO_INCREMENTAL=0 TMPDIR=/tmp/opencode`：

- `cargo test -p gleanit-fabric --test ingress_metadata --test group_metadata --test metadata`：Group 10、Ingress 6、旧 metadata 15，共31通过。
- `cargo test -p gleanit-fabric --lib metadata::json::tests`：2通过；总33个相关测试。包含原固定向量、重复键、原字节重试和生产 Node adapter 测试，无服务全测。
- `cargo check -p gleanit-fabric`、`cargo clippy -p gleanit-fabric --all-targets -- -D warnings`、`cargo fmt -p gleanit-fabric -- --check`：通过。

精确 fix1 差分：`/tmp/opencode/group-ingress-client-fix1.patch`，相对本次 review 收到时的 Owned 文件快照生成，包含上述5个生产文件、3个测试文件及本报告。无提交。下一步由上游交同一 reviewer 复核，未将自测结果替代复核批准。
