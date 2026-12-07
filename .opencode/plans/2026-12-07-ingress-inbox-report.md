# Task3a：端侧 Inbox 实施交接

范围：`gleanit-channels::inbox` 的本地 SQLite 状态、ACK 操作、业务队列与签名检查点。没有接来源网络、HTTP 元数据客户端、DirectIp 传输或 daemon；不能据此称整体入站上线。

## 文件

- `crates/gleanit-channels/src/inbox.rs`：公有入口、事务、精确回执匹配、安装与消费状态。
- `src/inbox/types.rs`：公有类型、Task1 签名投影、限额和脱敏错误。
- `src/inbox/material.rs`：原文/去重/队列/ACK 引用一致性、覆盖判断。
- `src/inbox/checkpoint.rs`：固定编码、设备签名、完整对象清单与跨 run 证明。
- `src/inbox/storage.rs`：显式路径、0600 文件锁、WAL/FULL SQLite。
- `crates/gleanit-channels/src/lib.rs`：只增加 `pub mod inbox`。
- `crates/gleanit-channels/Cargo.toml`：只增加已有 workspace 的 `gleanit-crypto`、`rand_core`、`rusqlite`。
- `Cargo.lock`：本单元需要的增量为 `gleanit-channels` 的上述三个依赖边；工作区原有其它任务的 lock 差异保留，不回滚。
- `crates/gleanit-channels/tests/inbox.rs`、`tests/inbox/wire.rs`、`tests/inbox/progress.rs`、`tests/inbox/retirement.rs`：真实 SQLite、合成签名、原件篡改、进程死亡、fix1 持续推进与 fix2 WS ACK 终态测试。

没有改 drivers、daemon、fabric、group、服务、根 Cargo.toml，没有提交、派子代理、访问平台或真实 HOME。

## 实际 API

以下类型从 `gleanit_channels::inbox::*` 导出。方法返回 `InboxResult<T>`，错误为不携带正文、SQL、路径、凭据或底层诊断的 `InboxError`。

```rust
new_source_id() -> InboxResult<String>

Inbox::open(path: &Path, binding: Binding, local_source: &str,
            device: DeviceIdentity) -> InboxResult<Inbox>
Inbox::start_run(&mut self, run: Run, floor: Option<CheckpointRef>) -> InboxResult<()>
Inbox::receive(&mut self, run: &Run, batch: Batch) -> InboxResult<PreparedAck>
Inbox::prepare_telegram_ack(&mut self, run: &Run) -> InboxResult<PreparedAck>
Inbox::prepare_checkpoint(&mut self, run: &Run) -> InboxResult<Publication>
Inbox::publication(&self, reference: &CheckpointRef) -> InboxResult<Publication>
Inbox::prepared_ack(&self, id: &AckId) -> InboxResult<PreparedAck>
Inbox::pending_acks(&self, limit: usize) -> InboxResult<Vec<PreparedAck>>
Inbox::pending_acks_after(&self, after: Option<&AckId>, limit: usize)
    -> InboxResult<Vec<PreparedAck>>
Inbox::authorize(&mut self, receipt: &Receipt) -> InboxResult<()>
Inbox::authorized_ack(&self, id: &AckId) -> InboxResult<AuthorizedAck>
Inbox::mark_ack_sent(&mut self, id: &AckId) -> InboxResult<()>
Inbox::ack_state(&self, id: &AckId) -> InboxResult<AckState>
Inbox::retire_closed_websocket_ack(&mut self, id: &AckId,
                                 closed: &ClosedWebSocket) -> InboxResult<()>
Inbox::event(&self, id: &str) -> InboxResult<Event>
Inbox::jobs(&self, limit: usize) -> InboxResult<Vec<BusinessItem>>
Inbox::jobs_after(&self, after: Option<&str>, limit: usize)
    -> InboxResult<Vec<BusinessItem>>
Inbox::set_business_state(&mut self, id: &str, expected: BusinessState,
                         next: BusinessState) -> InboxResult<()>
Inbox::status(&self) -> InboxResult<Status>
Inbox::export_checkpoint(&self, reference: &CheckpointRef) -> InboxResult<Vec<u8>>
Inbox::install_checkpoint(&mut self, bytes: &[u8], expected: &CheckpointRef,
                         signers: &TrustedSigners) -> InboxResult<()>
Inbox::export_checkpoint_manifest(&self, reference: &CheckpointRef) -> InboxResult<Vec<u8>>
Inbox::export_checkpoint_page(&self, reference: &CheckpointRef,
                             after: Option<&str>, limit: usize) -> InboxResult<CheckpointPage>
Inbox::begin_checkpoint_install(&mut self, manifest: &[u8], expected: &CheckpointRef,
                               signers: &TrustedSigners) -> InboxResult<()>
Inbox::install_checkpoint_page(&mut self, bytes: &[u8]) -> InboxResult<()>
Inbox::finish_checkpoint_install(&mut self) -> InboxResult<()>
Inbox::close(self) -> InboxResult<()>

Publication::checkpoint_ref(&self) -> CheckpointRef
Publication::signing_bytes(&self, binding: &Binding) -> InboxResult<Vec<u8>>
```

类型字段：

```rust
Binding { authority: String, owner: String, agent_id: String, source_id: String }
Run { run_id: u64, witness_epoch: u64, tip: String }
Event { event_id: String, body: Vec<u8>, kind: EventKind,
        telegram_update_id: Option<u64> }
EventKind = Message | Edit | Ignored
Cursor = Telegram { next_offset: u64 } | WebSocket { cursor: Option<String> }
AckTarget = Telegram { offset: u64 }
          | WebSocket { connection_id: String, message_id: String }
Batch { events: Vec<Event>, cursor: Cursor, target: AckTarget }
AckId { run_id: u64, seq: u64 }
CheckpointRef { run_id: u64, seq: u64, commitment: String }
Publication { device_id: String, tip: String, run_id: u64, witness_epoch: u64,
              seq: u64, commitment: String, inherits: Option<CheckpointRef>,
              signature: String }
Receipt { authority: String, owner: String, agent_id: String, source_id: String,
          publication: Publication, accepted_at: u64 }
PreparedAck { binding: Binding, id: AckId, target: AckTarget, publication: Publication }
AuthorizedAck { binding: Binding, id: AckId, target: AckTarget, checkpoint: CheckpointRef }
ClosedWebSocket { binding: Binding, run_id: u64, connection_id: String }
AckState = Pending | Sent | Retired { closed: ClosedWebSocket }
BusinessItem { business_id: String, event_id: String, kind: EventKind,
               state: BusinessState }
BusinessState = Pending | Unknown | Complete | DeadLetter
Status { revision: u64, event_count: usize, job_count: usize,
         cursor: Option<Cursor>, run: Option<Run> }
TrustedSigners = BTreeMap<String, [u8; 32]> // device UUID -> authenticated Ed25519 key
CheckpointPage { bytes: Vec<u8>, last_key: Option<String>, done: bool }
```

`Binding` 的 authority/owner/source 和 `Run.tip` 是 32 字节小写 hex；Agent/device 为规范小写 UUID。run/fence/seq 限正 JS safe integer。含内容或私密标识的公有类型 `Debug` 全部脱敏。`Publication`/`Receipt` 的 JSON 字段及签名数组与 Task1 合同一致；固定合成签名向量已通过。

## Task3b 调用顺序与信任前置条件

1. 运行时在当前 Agent 的私有 spine 数据树内创建受保护父目录（建议 0700），明确传入数据库路径。库不创建父目录、不推断 HOME/环境配置。每个 DB 固定一个 authority/owner/Agent/source/local-source/device-public-key 绑定；重开不符即拒绝，adoption 不得重贴旧库标签。
2. `source_id` 首次用 `new_source_id()` 的 CSPRNG 32 字节结果，并保存在来源配置及 Inbox；不能每次连接重生。`local_source` 仅存本机配置行，必须是非凭据的平台身份标识；来源身份与凭据是否对应由运行时/连接器验证，导入检查点不能认证某份平台凭据。
3. 经受信元数据客户端取得当前 run/fence/tip 和**固定 floor**。`start_run(run,floor)` 要求 floor 精确原件已安装且本地材料覆盖；更大 cursor/seq 没有替代效力。`start_run` 不验证云签名、HTTPS、lease 时效或持有者，传入值必须已在运行时验证，不能自行把未知 floor 写成 `None`。
4. 来源解码器提供完整的一批事件，包括忽略项。稳定键必须是事件 ID，编辑事件使用其独立 update/event ID 和 `Edit`；不要拿 message ID 去重。重投同键但原文字节或类型不同报冲突，不静默覆盖。`body` 仅原始事件正文，不携带 HTTP header、平台令牌或连接凭据；本库不分析任意正文来识别凭据。
5. `receive` 一个事务提交 raw、去重、cursor、持久业务项、固定 ACK、随机 nonce、完整检查点及签名 Publication，提交失败不返回可发 ACK。Telegram offset 必须是 `max(既有 next_offset, 本批最大 update_id + 1)`，只允许正值；初次空状态的无确认 poll 由连接器处理。WS 标识必须是本次实际 connection/message ID，不能以稳定业务 msgId 替代传输 ACK ID。
6. 发布 `PreparedAck.publication`。未收到精确回执时只重试原件或精确读回；从 `prepared_ack`/`pending_acks_after` 恢复原件，不靠“更高 seq”确认。`authorize` 比对全部 Binding/Publication 字段并持久化首次 accepted_at；随后才能取 `authorized_ack` 的**固定 target**发送，不能改读最新 cursor。ACK 操作携带 source Binding，发送端仍要核对实际来源。
7. **Receipt 是普通 DTO。`authorize` 只验证本地原件匹配，不验证 HTTPS 或云真实性。** 网络层必须确认 pinned authority、owner/sub、Agent、认证响应与 TLS；不能把本方法成功当作云端授权证据。测试中的 Receipt 只是合成受信调用方输入，没有伪造“真实云已批准”的结论。
8. 续租用 `start_run` 更新同 run 的 fence，新写入须传精确新 Run；旧 Publication 保持原件。新 fence 可重新封检查点，但未知旧发布不能改字节重试。旧精确回执仍只解锁旧固定 ACK，运行时负责租约丢失、关闭 I/O、不重连与迟到请求边界。
9. 接任 Telegram 时，安装 floor 并 `start_run` 后，用 `prepare_telegram_ack` 从已存材料构造本 run 的固定 offset 操作；取得其精确回执后才发正 offset poll。不会重建业务项。WS 接任不发送旧连接 ACK；新连接重投事件后正常 `receive`，稳定业务 ID 去重。
10. `jobs_after` 为稳定业务 ID 字典序分页，每轮扫描从首项开始，不承诺平台时序。每次下游调用前先 CAS 到 `Unknown`；下游用 `business_id` 幂等接收/对账，确定后 CAS 到 `Complete` 或 `DeadLetter`。Unknown 不自动重新 Pending，不能据本地状态推断任意外部副作用 exactly-once。
11. 没有新事件时也能 `prepare_checkpoint` 保存最新业务状态或发布 floor 承接；该调用不创建 ACK。原件用返回的 `CheckpointRef` 经 `publication`/`export_checkpoint` 取回。主动请求一次新的 prepare 会生成新事务/nonce；已知操作重试必须用原 reference。
12. `install_checkpoint` 的 `TrustedSigners` 必须由调用方校验 Agent 根和当前/历史设备授权链后提供，不能从包内作者字段自举；expected 必须来自经过认证的封定引用。跨账号、adoption 授权、DirectIp 对端当前读取权及传输加密仍由运行时校验。

### fix2 已关闭 WS 连接的 ACK 终态

`ClosedWebSocket` 是调用方关于**确已关闭的某一次物理 WS 连接**的可信事实输入，不是库自行验证的网络证据。运行时必须先关闭连接、停止该连接的发送调度，并以每次连接生命周期唯一的 connection ID 标识；重连不能复用该 ID。仅租约失效、TCP 瞬断猜测或看到新消息，不等于这个事实。

运行时对该连接的本机待 ACK 项调用 `retire_closed_websocket_ack(id, closed)`。库逐项核对原件的 authority/owner/Agent/source、原 run_id、WS target.connection_id；非 WS、错绑定、错连接/运行或已 Sent 拒绝。适用同 run 重连，也适用旧 run 的确已关闭连接；不提供泛化的“任意旧 run 全部过期”操作。

- 退休只向 `inbox_retired_acks` 写入终态依据，不把 `sent` 改为 1，不改 ACK target、Publication、Receipt、nonce、checkpoint、floor、raw、去重或业务状态；原件仍可 `prepared_ack`/`publication`/`export_checkpoint` 查询。精确重复退休幂等。
- `ack_state` 区分 Pending/Sent/Retired；Pending 仍须通过精确 Receipt 才有发送授权。退休项退出 pending 分页、活动 ACK 字节和未决 publication 数量（即使回执丢失）；`authorized_ack` 和 `mark_ack_sent` 对其返回 `InboxError::Retired`。晚到精确元数据 Receipt 仍可保存，但不复活退休项。
- 业务 Pending/Unknown 独立计入真实积压，不因 ACK 退休变 Complete。所有恢复 floor 材料继续保留。
- **Telegram offset 可在新的 HTTP 连接重试，此接口拒绝 Telegram；不能用 TCP 关闭来退休其 ACK。**
- Retired 不声称平台已确认，也不声称此前 ACK 绝未到达。已交给运行时或在途的 `AuthorizedAck` 无法被数据库撤回；运行时要与连接关闭串行协调调度，迟到请求仍只能使用原 target 和原授权上界。

### fix1 分页传输与锚点

小检查点可继续用 `export_checkpoint`/`install_checkpoint`；一次 bundle 最大 32 MiB。默认导出最多携带本检查点及直接父检查点，不再携带创世以来的全快照。超过一次传输大小时，运行时改用以下分页入口，不能把单包 `Limit` 当成来源失效：

1. `export_checkpoint_manifest(reference)` 返回不含对象的签名 manifest（含根摘要、四类对象数量）；接收端 `begin_checkpoint_install(manifest, expected, signers)`。
2. 发送端以 `after=None` 开始，循环 `export_checkpoint_page(reference, after, limit)`；接收端按序 `install_checkpoint_page(page.bytes)`，发送端把 `page.last_key` 用作下次 after，直到 `page.done`。一页至多 128 项/8 MiB。continuation key 只用于分页，不是授权证明。
3. `finish_checkpoint_install` 重新计算完整清单摘要/数量、核验所有引用和所需父材料，然后一个 SQLite 事务发布 live 状态和可信检查点。缺页、乱序、重复、坏摘要不会发布部分 live 状态。中断后可重新 begin，从首项重传；暂存数据不授予 `start_run` 权限。
4. expected 必须是**当前检查点精确引用**，或者**已完整安装的可信直接父引用**。第二种情况必须验证子检查点逐项覆盖父材料；若父不在本机，先以受信 floor 为 expected 安装父，再安装子。不能仅传一个包自称的 inherits 作为可信 anchor。
5. 当前检查点本身就是外部受信 expected 时，无需重验其未知祖先。但其未验证 inherits 不会被提升为可信 floor；小 bundle 在 anchor 之前附带的父快照也不因此获得权限。签名者公钥及 expected 仍需满足上节外部信任条件。

## SQLite 与检查点事实

SQLite 使用 WAL、`synchronous=FULL`、`secure_delete=ON`；数据库及现有 sidecar/锁文件按 0600，拒绝文件/sidecar 软链接。OS 文件锁限制同路径单打开者；父目录必须是调用方保护的受信路径。本库不对抗能直接改此私有目录的同 UID 恶意进程。

真实表（不是 mock 后端）：

| 表 | 状态 |
|---|---|
| `inbox_config` | 固定 Binding、本机 source identity、设备公钥；不导出 |
| `inbox_state` | 仅 revision/run/floor 的小元数据，不含累计历史 |
| `inbox_values` | 按数据摘要保存不可变单对象 JSON，重复快照共用正文，不复制全量原文 |
| `inbox_object_refs` / `inbox_objects` 视图 | live、各 checkpoint、暂存安装各自的有序对象引用；按行/页读，历史去重和消费记录不丢弃 |
| `inbox_checkpoints` | 按 commitment 保存原始签名 manifest 和可信标记；没有累计数量上限 |
| `inbox_publications` | 本机 PreparedAck 原件和发送状态，按本机插入顺序分页 |
| `inbox_retired_acks` | 本机 WS ACK 退休终态及精确闭连接事实；不导出、不伪写 sent |
| `inbox_seals` | 所有本机 Publication 原件及匹配的元数据 Receipt，含无 ACK 检查点 |
| `inbox_install` | 未完成分页安装的已验 manifest、expected 与分页位置；不替代 live/floor |

fix1 检查点固定编码为紧凑 UTF-8 JSON，版本 `gleanit/inbox/v2`，结构字段顺序由本模块固定，对象按 SQL name 字典序排列。导出 API 返回不透明字节，消费者应直接复用本库安装，不手搓 JSON。Task1 Publication/Receipt 和签名投影没有变化。此未接线本地实现的旧整体 BLOB 格式不提供迁移，不修改任何既有签名原件。

Manifest 包含 Binding、作者设备、Run、截止事务 seq、32 字节随机 nonce、inherits、四类对象数量和清单 root。逐行对象为 `acks/<id>`、`cursor`、`events/<id>`、`queue/<id>`，含原始 body、事件键、类型、稳定业务 ID、消费状态和固定 ACK 的事件引用。root 是域 `gleanit/inbox/inventory/v2` 加有序清单条目的 SHA256：每项编码为紧凑 `[name, data字节数, SHA256(data)]`，前置该项编码长度的 u64 大端字节。无需把无限增长的清单塞入单 manifest。设备 Ed25519 签名规范 manifest 字节；commitment 仍为规范 `[manifest, signature]` 的 SHA256，随机 nonce 参与签名与承诺。

安装先验证固定编码、预期绑定、设备签名、nonce/commitment、每个对象及清单 root、数量和事件/队列/ACK 引用，再以同一个事务安装所有材料和各证明原件。任何缺对象/错摘要/错绑定/缺引用或 SQL 中途失败均不部分写入。导出只读上述 Inbox 表，测试同库另建 `private_blobs` 及合成平台 secret，未进入导出。

跨 run 的验证止于调用方受信 expected。需要从父证明子覆盖时，逐行核对精确 inherits 和全部不可变事件/ACK、业务状态不倒退；不强制回到无 parent 的创世检查点。验证覆盖依据是完整原件集合与签名引用；run 数字递增仅作额外合法性条件。有效设备签名、较大 cursor/seq 或未验证父引用均不能替代必须的父材料。

安装不导入另一设备的 ACK 授权或已发送状态。导入 Pending 业务项保守转为 Unknown，因为旧 holder 可能在该 ACK 快照之后已处理；本机更晚已知结果不回退。后续业务结果通过新检查点及稳定下游业务 ID 单独对账，来源材料可恢复不等于业务已对账。

## 明确界限

- 每批最多 128 事件；单 body 最大 256 KiB；ID 最大 512 字节；WS cursor 最大 4096 字节。
- 8 MiB 限制**本机未消费（Pending/Unknown）或活动待 ACK 事件**的序列化材料。完成/忽略且没有活动待 ACK（已发送或已显式退休）的历史不计入该背压；所有原文、业务终态、去重、旧 ACK 和 floor 原件仍在 SQL 中。
- 4096 限制**无精确回执或仍待发送 ACK 的本机 publication**数量；精确回执/发送完成后不再占未决数量，已显式退休的 WS ACK publication 同样不占未决数量。无 ACK 的未确认检查点和其它活动 ACK 保持限流。已确认历史 checkpoint 数量不作为 DB 寿命。
- 单对象最大 2 MiB；分页一次 1–128 项且至多 8 MiB；单 manifest 至多 16 KiB；单次完整 bundle 仍最多 32 MiB/32 个证明对象。这些都是操作/传输界限，来源总历史和接任次数不受其限制。超过单包大小用分页 API。
- SQLite 按行存历史；生成/校验 root 和覆盖判断按行读取，分页与队列读取不解析全来源大 BLOB。不枚举其它 Agent 或任意 private blobs。
- 未新增清理、灾难恢复或配额管理系统。正文由不可变值行共享，快照复制引用行；签名/扫描成本及引用行数仍随历史增长，实际磁盘不足会报 Storage，不作长期吞吐或无限物理存储承诺。
- SQLite 内容及导出字节含用户原文，必须留在私有目录/经授权加密 DirectIp 路径；不能上传元数据控制面。平台凭据独立保存和同步。

## 验证证据

所有 Cargo 构建/检查使用共享默认 `target`、`TMPDIR=/tmp/opencode CARGO_INCREMENTAL=0`。测试只生成合成设备/事件和 `/tmp/opencode/gleanit-inbox-*` 临时目录，结束移除。

1. 首次 `cargo test -p gleanit-channels --test inbox` 红：缺 Inbox 模块与 crypto 依赖（exit 101，`/tmp/opencode/inbox-red.log`）；完整创建模块后才注册。分页、无事件封检查点、接任正 offset ACK 的新 API 也分别先跑红再补实现，红测日志 `inbox-red-pagination.log`、`inbox-red-seal.log`、`inbox-red-ack-page.log`、`inbox-red-resume.log`。
2. fix1 先跑 `cargo test -p gleanit-channels --test inbox progress::`：三个针对 reviewer 的回归全部以 `Limit` 红（不是编译错误），日志 `/tmp/opencode/inbox-fix1-red.log`。分别是已完成大正文、4096 已确认检查点、36 次交替 holder。
3. fix1 最终 `cargo test -p gleanit-channels`：**37 通过、0 失败**。旧 `channel_conformance` 9 通过；Inbox 28 通过、1 个仅供子进程启动的 `crash_child` 在主 harness 标 ignored，该 helper 已由实际父测试启动并强制 kill。0 单测/0 doctest；未删除或放宽原测试。日志 `/tmp/opencode/inbox-fix1-crate-tests.log`。
4. `cargo check -p gleanit-channels`：exit 0，日志 `/tmp/opencode/inbox-fix1-check.log`，确认完整接口替换已解除共享编译阻塞。`cargo clippy -p gleanit-channels --all-targets -- -D warnings`：exit 0，日志 `/tmp/opencode/inbox-fix1-clippy.log`。`cargo fmt -p gleanit-channels -- --check`：exit 0，日志 `/tmp/opencode/inbox-fix1-fmt.log`。
5. `git diff --check -- crates/gleanit-channels Cargo.lock` 与新增文件逐个 `git diff --no-index --check /dev/null ...`：通过；最终范围核对见本报告文件表。共享工作区其它任务脏改动保持，新增 Owned 文件未提交/暂存，按本次禁止提交指令交主会话处理。

覆盖：事务中断不留 raw/cursor/queue/ACK；重复、编辑、忽略分离；子进程死亡保留原件与 Unknown；丢回执精确匹配；旧 ACK 不随新 cursor 扩大；旧 fence 写拒绝；跨来源/账号/Agent/设备拒绝；Task1 固定签名向量；三副本完整继承；有效签名但缺父材料拒绝；对象缺失、nonce/作者/绑定篡改；安装 SQL 失败全回滚；凭据命名空间不导出；无新事件业务进度封存；接任 Telegram 正 offset 先取得新精确授权。

fix1 新增 7 项：8 个大 Ignored 正文精确确认后重启继续；4096 已确认空检查点后重启继续；36 次交替接任后第 37 run 接 1 字节；Unknown/待 ACK 真实积压仍 Limit、完成后继续且材料不丢；4096 未决 publication 仍 Limit、精确回执后继续；当前可信 anchor 不授予未知父 floor；17 个大事件的双快照超过单包大小后分页安装、缺页/超大页不部分安装、重启重传后继续接收。

中途有测试因临时整份快照复制触发 `/tmp` 用户磁盘配额 `EDQUOT`（strace，SQLite extended code 778）；没有增配额或删其它任务文件。改为 SQL 不可变值行共享、快照复制引用行后，全套在同一 TMPDIR 默认并行通过。临时诊断代码已移除；该 Storage 失败未被静默吞掉。

fix1 精确补丁：`/tmp/opencode/ingress-inbox-fix1.patch`，相对于本轮修改前保存在 `/tmp/opencode/inbox-fix1-before/` 的 Owned 文件，不夹带原始 Task3a 或其它任务改动。fix1 未改变 lib 注册、Cargo.toml、三依赖版本或 Cargo.lock。

## fix2 验证与补丁

- 先以原接口重现 7 个 256 KiB WS Ignored 事件：每个旧连接在 exact Receipt 后关闭，新连接重投并 ACK 成功，重开后第 8 个事件仍 `Limit`。`cargo test -p gleanit-channels --test inbox retirement::` 实际红，日志 `/tmp/opencode/inbox-fix2-red.log`。随后补充显式闭连接事实调用及新 API 的负例测试；缺 API 的红测另存 `inbox-fix2-api-red.log`。
- 实现后同一序列在确已关闭处调用退休 API，7 个旧项重开后仍为 Retired、SQL sent 均为 0、原件不变、不可再取发送授权，第 8 个事件成功。5 个 fix2 测试全部通过，日志 `/tmp/opencode/inbox-fix2-green.log`。
- 另外覆盖：不提供闭连接事实则原真实积压继续 Limit；错 authority/owner/Agent/source、错 run/connection 及 Telegram 拒绝；业务 Unknown/floor 保留、晚到 Receipt 不复活；在 4096 个真实未决 publication 上限退休一个无回执 WS ACK 后，重开可继续封检查点，不删除原 publication。
- 最终 `cargo check -p gleanit-channels`、`cargo test -p gleanit-channels`、`cargo clippy -p gleanit-channels --all-targets -- -D warnings`、`cargo fmt -p gleanit-channels -- --check` 与 diff 检查通过。全测 **42 通过、0 失败**：Inbox 33、旧通道 9；1 个主 harness 标 ignored 的 crash helper 仍由父测试实际启动强杀。所有原测试保留。日志 `/tmp/opencode/inbox-fix2-{check,crate-tests,clippy,fmt}.log`。
- 精确补丁：`/tmp/opencode/ingress-inbox-fix2.patch`，相对于 `/tmp/opencode/inbox-fix2-before/` 保存的 fix1 版本，只含退休终态、两处背压/待发过滤、测试和本报告。未改 checkpoint 格式、Task1 DTO、MLS/group、连接器、daemon、依赖或配额。

未运行 workspace 全量门禁、真实来源 poll/WS、元数据 HTTPS、daemon 或 DirectIp 集成；均不在本单元范围。未 spawn 或提交。下一步：交原 reviewer `ses_db06564b9ffeYJWTyrVLLk3W84` 复审 fix2 精确补丁与红绿证据，再由 Task3b 在真实关闭连接处接入窄退休接口。
