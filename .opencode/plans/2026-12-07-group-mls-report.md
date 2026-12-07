# Task2：受检 MLS 与 PendingJoin 交接

实现范围：`crates/gleanit-group/src/mls_room.rs`、新 `src/mls_room/{checked,pending_join}.rs`、新 `tests/{authorized_transitions,pending_join}.rs`。未改 daemon、fabric、服务、Cargo、旧测试或其他群算法；未提交。OpenMLS 保持 `=0.10.0-rc.1`，密码套件保持原值。

状态（fix1）：本单元新增的 11 个测试通过，crate 全测 29/29、clippy/fmt 通过。旧向量名称断言已由主会话修正并关闭，向量原件未改。独立 reviewer 的唯一 P2（未知 MLS 版本错误分类）已修复，待同 reviewer 复审；不代表群迁接完成。

## 公共 API

类型均从 `gleanit_group::mls_room` 导入；没有改变 crate 根的既有重导出。

```rust
impl GroupRoomEngine {
    pub fn process_commit_checked<F>(
        &mut self, bytes: &[u8], approve: F,
    ) -> std::result::Result<CommitChanges, CheckedCommitError>
    where F: FnOnce(&CommitChanges) -> gleanit_types::Result<()>;

    pub fn commit_pending_checked<F>(
        &mut self, approve: F,
    ) -> std::result::Result<CommitChanges, CheckedCommitError>
    where F: FnOnce(&CommitChanges) -> gleanit_types::Result<()>;

    pub fn member_leaves(&self) -> gleanit_types::Result<Vec<MemberLeaf>>;
    pub fn remove_leaves(&mut self, indices: &[u32])
        -> gleanit_types::Result<RemovalHandoff>;
}

pub struct MemberLeaf {
    pub index: u32,
    pub identity: Vec<u8>,
    pub signature_key: Vec<u8>,
    pub leaf_node: Vec<u8>, // 完整公开 LeafNode TLS 编码
}
pub struct AddedMember {
    pub identity: Vec<u8>,
    pub signature_key: Vec<u8>,
    pub key_package: Vec<u8>, // 实际 Add 中已通过 MLS 校验的完整 TLS 编码
    pub key_package_ref: Vec<u8>, // OpenMLS KeyPackageRef 原字节
}
pub struct UpdatedMember {
    pub before: MemberLeaf,
    pub after: MemberLeaf,
    pub is_commit_path: bool,
}
pub struct CommitChanges {
    pub room_id: String,
    pub base_epoch: u64,
    pub next_epoch: u64,
    pub commit_digest: [u8; 32], // BLAKE3(精确 Commit wire bytes)
    pub sender: MemberLeaf,    // 基础 epoch 中的已认证发送 leaf
    pub adds: Vec<AddedMember>,
    pub removes: Vec<MemberLeaf>,
    pub updates: Vec<UpdatedMember>,
    pub self_removed: bool,
}

impl PendingJoin {
    pub fn export_private_state(&self) -> gleanit_types::Result<PrivateJoinState>;
    pub fn import_private_state(
        room_id: &str, identity: &MlsIdentity,
        key_package: &[u8], bytes: &[u8],
    ) -> gleanit_types::Result<Self>;
    pub fn accept_welcome(&mut self, welcome: &[u8], tree: &[u8])
        -> gleanit_types::Result<JoinAcceptance>;
    pub fn restore_joined_room(&self)
        -> gleanit_types::Result<Option<GroupRoomEngine>>;
}
pub enum JoinAcceptance {
    Joined(Box<GroupRoomEngine>),
    AlreadyJoined { epoch: u64 },
}
// PrivateJoinState: Deref<Target = [u8]>，内部 Zeroizing<Vec<u8>>；无 Debug/Serialize。
```

### 受检事务语义

- 复用 `RoomProvider::snapshot_entries/restore_from` 与 `MlsGroup::load` 建隔离副本，未复制 provider 内部存储格式。OpenMLS 处理私密握手时可能消耗接收棘轮，因而不能直接在原 room 上 process 后再拒绝。
- 从 `StagedCommit::queued_proposals()` 检查全部实际 Add/Remove/Update/SelfRemove；从 `update_path_leaf_node()` 额外公开 Commit 自带的更新。回调在任何 merge 之前执行，拥有独立摘要值，不将跨借用的 staged 对象交给调用者。
- Add 暴露身份、签名公钥、完整 KeyPackage 和引用；Remove 暴露具体 leaf；Update 暴露原/新 leaf、原/新身份和公钥。上层逐项核验签名授权；本层不推断 owner/steward，不把同名身份视作授权。
- 任一失败均不替换原引擎；原 provider、epoch、棘轮、pending、publication、邀请回执保留。接受竞争远端 Commit 才丢弃自己的 pending 并取消其邀请回执，清掉旧 publication。
- 本地 `commit_pending_checked` 无 pending 时返回错误；重复候选的幂等判定由上层持久回执负责。回调必须核对精确摘要与获胜候选，不能只比较 epoch。
- `remove_member(identity)` 现在收集该 BasicCredential 身份的所有 leaf；`remove_leaves` 用于精确设备撤销。两者拒绝包含提交者自身 leaf 的操作。Agent 自己离群要授权其他剩余成员提交全部 leaf 的 Remove；既有 `leave_proposal` 仍只代表自身 leaf。最后 leaf 由上层关闭房间，不造 Commit、不增新 owner。
- `process_incoming`、`commit_pending`、`join` 等旧入口保留既有调用语义，不自动接入 permissive 回调。新 runtime 必须显式使用受检入口。

### 错误分类（不按字符串猜测）

`CheckedCommitError` 的公开变体：

- `Local(GleanItError)`：快照/加载/merge/本机状态失败；停止，不按非法候选跳过。
- `InvalidMessage(GleanItError)`：版本字段残缺、已支持版本的精确 TLS 解析失败或输入不是 Commit。
- `Unsupported(&'static str)`：本接口不支持的 protocol version、proposal kind 或 external sender；停止，不冒充协议非法。当前只支持 MLS 1.0 与上述四种提案。
- `Authorization(GleanItError)`：原样保留回调失败；上层区分明确拒绝与其授权材料缺失。
- `Mls(openmls::prelude::ProcessMessageError<openmls_memory_storage::MemoryStorageError>)`：保留锁定库的结构化错误。

已用真实引用 Proposal 验证：`Mls(ProcessMessageError::InvalidCommit(StageCommitError::MissingProposal))` 可补材料后用相同 Commit 重试。其他 MLS 状态/缺 key/库能力错误也不能一律认作 REJECTED；上层只对可确定非法的具体错误分类，其余停止并报告。

## daemon 调用顺序

### 本地发起 / 已有成员接收

1. 沿用 `prepare_invitation` 或移除/提案准备入口，持久化原 Commit、pending 与原意图，之后才发布候选摘要。
2. 消费完整连续候选前缀。自己的候选用既有 `publication_matches(epoch, parent_seq, bytes)` 核精确原件，再在 `commit_pending_checked` 回调检查 `commit_digest` 与所有实际变化；远端使用 `process_commit_checked(bytes, callback)`。这两个入口只处理 Commit。
3. 引用 Proposal 仍经既有 `process_incoming` 验 MLS 后入队，后续 Commit 的实际效果必须再过回调；不要用该旧入口接受 Commit。缺提案停在缺材料状态。
4. 回调中用共同日志位置的授权版本核验 Agent/root/device/角色、KeyPackage 和全 leaf 目标，包含 Commit 的隐式更新，任何一项未授权返回错误。
5. 成功后仍须持久化 MLS 状态与候选处理结果/游标，再 ACK 或交付对应 Welcome。当前 `persist_to` 只保存 room 快照；跨游标/归档的原子提交尚未接线，不能把内存 merge 成功直接标为持久 ACCEPTED。持久化失败停止 I/O，重试原状态写入或恢复最后已持久状态。

### 入群设备

1. `GroupRoomEngine::prepare_join(room_id, &identity)` 创建一次性 PendingJoin。保存/恢复原 MLS identity，不能重启后为同名身份另生成 signer。
2. `pending.export_private_state()?` 得到包含 signer 种子、KeyPackage、完整 provider entries 的 opaque 字节。用已有 `seal_for_device(agent_id, &device.public_record(), name, &state)` 加密；`name` 必须稳定绑定 room、join operation 与 KeyPackage 摘要，调用者使用无歧义编码。封存的 AAD 已额外绑定 Agent 和设备。
3. 将 `DeviceSealedSecret` 的序列化结果写本机私有表，写成功才向授权交付方返回 `key_package_bytes()`；provider 不复制给其他设备，密封内容也不上传云。
4. 重启：读取同一封存记录，`open_for_device(agent_id, &device, name, &sealed)` 后调用 `PendingJoin::import_private_state(room_id, &identity, exact_key_package, &opened)`。原件/预期绑定来自本机已授权操作记录，不从不受信 Welcome 临时推断。解封明文字节由调用者用 `Zeroizing` 管理。
5. 先核获胜 candidate/receipt/permit/Welcome 摘要/epoch 绑定，再调用 `accept_welcome`。它在隔离 provider 验 Welcome，并核实际 GroupId 和加入的完整 own leaf 等于原 KeyPackage leaf；错误不消费 pending。
6. `Joined(engine)` 后再次 export、设备 seal，**原子覆盖同一个 PendingJoin 私有记录**。新记录同时包含已加入群的 provider 与消费回执（Welcome/tree 摘要、epoch），KeyPackage bundle 已消费；保存成功前不能使用 engine 发业务或 ACK。
7. 落盘后安装 `*engine`，再执行后续 room 状态持久化。此间崩溃时，重新 import 并 `restore_joined_room()` 恢复加入时的引擎；只在尚无已安装 room 时使用，绝不覆盖已推进的 room。相同 Welcome 返回 `AlreadyJoined { epoch }`，不会返回可重置棘轮的引擎；不同 Welcome 拒绝。
8. 单记录写失败则保留内存已接受状态重试同一封存写，或加载最后已持久 PendingJoin 再处理原 Welcome；消费与成功记录不会拆成两个数据库写。不要在失败后发布成功回执。

导入边界：总状态 16 MiB、KeyPackage 64 KiB、room 1024 字节，快照条目有序无重复且最多 65536；Welcome 与 tree 各 4 MiB。Pending 导入检查签名、有效期、身份公钥、精确 KP 和私有 bundle；已消费回执恢复仍验签和绑定，但不重新套用邀请有效期。无新加密算法/依赖。

## 实际验证

命令工作目录为仓库根；所有 cargo 运行使用共享默认 `target`，`TMPDIR=/tmp/opencode CARGO_INCREMENTAL=0`。

| 命令 | 结果 |
|---|---|
| `cargo test -p gleanit-group --test authorized_transitions`（首次，只有全设备移除测试） | 红：残留第二个 `bob-agent` leaf，exit 101 |
| `cargo test -p gleanit-group --test authorized_transitions --test pending_join`（接口实现前） | 缺新 API 编译失败，exit 101；实现后 7/7 通过 |
| `cargo test -p gleanit-group --lib accepted_recovery_checks_signatures_without_reapplying_invitation_expiry`（修正前） | 红：已接受恢复被 KP 有效期拒绝，exit 101；最终全测中已绿 |
| `cargo test -p gleanit-group --test authorized_transitions`（增加结构化 MissingProposal 验收后） | 缺类型时编译红；最终 5/5 通过 |
| `cargo test -p gleanit-group` | exit 101：旧 `anp_p9_floor_control_golden_vector_cases_match_exactly` 失败 |
| `cargo test -p gleanit-group --no-fail-fast` | 26 通过、1 失败；新增 9 个全过，doc tests 0；exit 101 |
| `cargo test -p gleanit-group --test pending_join` | 3/3 通过，exit 0 |
| `cargo clippy -p gleanit-group --all-targets -- -D warnings` | exit 0 |
| `cargo fmt -p gleanit-group -- --check` | exit 0（此前执行本 crate fmt） |
| `git diff --check -- crates/gleanit-group` | exit 0 |

真实测试覆盖：隔离拒绝后 provider 快照字节不变、自己的 pending/原 publication 经 SQLite 重启仍可用、同一私密 Commit 拒绝后再接受、Add 夹带 Remove、真实 Update proposal 与 Commit path 新旧凭据、缺 Proposal 补齐重试、同 Agent 两设备全移与新 epoch 不可读、单 leaf 撤销/self-remove 边界、KeyPackage 发出前设备封存到真实 SQLite 后 drop/restore、同一 KP 的错误房间 Welcome 后正确重试、消费成功单记录落盘和重放幂等、导入绑定/体积限制。

初次全测失败依据：`tests/mamu_collaboration_bench.rs:205` 期待 `GleanIt-ANP-P9-FloorGate-v1`，`spec/vectors/anp_p9_mentions.json` 为 `Quetzalcoatl-ANP-P9-FloorGate-v1`。主会话已按历史原件不改原则将测试期待名称修正为 `Quetzalcoatl-ANP-P9-FloorGate-v1`；本 worker 未修改该文件或向量。fix1 全测确认该项通过，未删除、放宽或 ignore。

### fix1：未知 MLS 版本分类

Review：`ses_db07b2c97ffeQSmXLyQHZjg0oZ` 唯一 P2。增量仅 `src/mls_room/checked.rs`、`tests/authorized_transitions.rs` 与本报告。

- 在创建隔离副本前，用锁定 OpenMLS 的 `ProtocolVersion::tls_deserialize_bytes` 解码 envelope 版本。非 `Mls10` 返回 `CheckedCommitError::Unsupported("protocol version")`，不解释其 body；`Mls10` 继续原有 `MlsMessageIn` 精确解码。
- 版本字段缺字节或 MLS 1.0 body 损坏仍返回 `InvalidMessage`。没有匹配错误字符串、升级库、第二协议解析器或 runtime fallback；公共 API 签名不变。
- 两个新增反例使用真实 Commit 和真实 SQLite：仅把 envelope `0001` 改为 `0002`；保留 MLS 1.0 版本但截断 body（同时检查版本字段截断）。均断言授权回调不执行、epoch/pending/publication 不变、完整 provider 快照字节不变，之后原始有效 Commit 仍可被接受。

实际命令均使用 `TMPDIR=/tmp/opencode CARGO_INCREMENTAL=0`（fmt/git 除外）：

| 命令 | fix1 结果 |
|---|---|
| `cargo test -p gleanit-group --test authorized_transitions checked_wire_`（修复前） | 1 失败、1 通过，exit 101；未知版本实际误报 `InvalidMessage(DecodingError)` |
| 同命令（修复后） | 2/2 通过，exit 0 |
| `cargo test -p gleanit-group` | 29/29 通过，doc tests 0，exit 0 |
| `cargo clippy -p gleanit-group --all-targets -- -D warnings` | exit 0 |
| `cargo fmt -p gleanit-group -- --check` | exit 0 |
| `git diff --check -- crates/gleanit-group .opencode/plans/2026-12-07-group-mls-report.md` | exit 0 |

## 未接线与下一步

主会话将 fix1 交同 reviewer 复审；旧向量断言已关闭，crate 门禁已绿。Task4 按以上 API 接管理授权、候选顺序/回执、设备加密的 PendingJoin 存储、MLS/游标/归档原子提交和 DirectIp 交付；本任务没有接上述 runtime、云协调或传输，也未进行生产/真实 home 验收。

本次 5 个源/测试文件和本报告保留未提交，新增文件待主会话统一加入提交；工作区其他改动来自并行任务，未回滚或纳入本次范围。
