# Task3 入站协调层交接

## 结论与边界

新增可运行的 `gleanit_daemon::ingress_runtime`：在已有 Tokio/Account Actor 内组合三来源 Session、单句柄 Inbox、真实认证元数据回执和 DirectIp 分页安装。5 个新组合测试通过，daemon check 通过。**Task3/Task5 未整体完成：controller/CLI 尚未安装本模块，脊柱/宿主缺稳定业务 ID 接收接口。** 未提交、未推送、未生产调用、未派子代理。

原限定 clippy 被旧 `collect_device_bootstrap_secrets` 的 dead_code 阻断。该 helper 清除后，主会话实跑 `CARGO_INCREMENTAL=0 TMPDIR=/tmp/opencode cargo clippy --locked -p gleanit-daemon --lib --test ingress_runtime -- -D warnings`，退出 0；未添加 lint 豁免。独立 reviewer 已批准组合层 Spec、未发现新增阻塞性代码缺陷，其唯一 Quality 阻塞由此次实跑关闭。controller/CLI 和真实业务接收端仍未接完。

## Owned 文件

- `crates/gleanit-daemon/src/ingress_runtime.rs`：单来源生命周期、receive→publish/精确 GET→authorize→原 ACK、close/join/退休、状态。
- `src/ingress_runtime/lease.rs`：实际 Registry grant、当前已验 roster、认证 ingress state 的交叉核对；续租 watch 与单调时钟失租围栏。
- `src/ingress_runtime/peer.rs`：多来源 handler 路由、同一 Inbox 导出、封定 floor 与根锚历史 signer 的 QUIC 分页安装。
- `src/ingress_runtime/source.rs`：独立入站身份、稳定 opaque ID 配置、非序列化本地凭据输入。
- `src/ingress_runtime/business.rs`：既有 normalize 调用、持久 Pending→Unknown 与显式结果对账。没有伪造接收端或自动调模型。
- `src/lib.rs`：仅 `pub mod ingress_runtime;` 一行。
- `crates/gleanit-daemon/tests/ingress_runtime.rs`、`tests/ingress_runtime/{support.rs,fixture.mjs}`：真实组合验收。
- 本报告及 `2026-12-07-ingress-runtime-brief.md`。

没有改 Cargo、既有 channels/fabric/metadata/group、controller、daemon、IPC、bin 或旧测试。其它 dirty/untracked 来自开工前及并行 owner；本任务新增文件按“不得提交”留给主会话统一处理。

## 已实现行为

1. **单 writer 和绑定**：`IngressRuntime::open` 一次打开 Inbox，私有 `Mutex<Inbox>` 同时给运行链与 handler 使用，无法换成另一句柄。绑定 A/U/Agent/source/device；既有 `local_source` 持久字段增加 public root＋来源身份的规范编码，重开错 root/身份会被原 Inbox 绑定检查拒绝。父目录必须是 Actor 已保护的 Agent 数据目录。
2. **来源分离**：配置仅 Telegram bot ID、飞书 app ID 或钉钉 client ID，以及一次生成并保存的 `inbox::new_source_id()`。凭据是 move-only、无 Serialize/Debug 的本地输入，不继承出站凭据、不读环境、不进 checkpoint。传 `transport=None` 复用连接器既有官方配置；测试传显式合成 HTTPS/WSS CA。
3. **启动门**：`verify_lease` 使用 Actor 已验证 access、RegistrySnapshot、真实 grant，向同一 MetadataClient 读 ingress state，核 holder/fence/run/expiry 与当前活跃设备 key。`serve` 核账号身份、当前 lease、凭据及 `Inbox.start_run` 的 floor 完整覆盖后才启动 Session。缺凭据返回 `WaitingCredentials`，缺完整材料返回 `WaitingMaterial`，没有空 floor 降级。
4. **落盘与 ACK**：完整 `next_batch` 交 `Inbox.receive` 事务，返回的 Publication 原件直接序列化发送，不改 nonce/签名/seq。只有真实 MetadataClient 返回的精确 Receipt 才转换为 Inbox DTO、调用 authorize、取出原 AuthorizedAck 发送。成功标 Sent；发出前/失败保持持久 Pending（公开进度为 Unknown），不把在途失败说成绝未送达。
5. **未知发布**：Transport/Unavailable 后只精确 GET 原 run/seq；不自动重发 POST、更改操作或用更大水位代替。GET 未找到则终止本次 Session，保留原件。Telegram 同运行重启先精确 GET 待 ACK 原件；新运行从已安装 cursor 用既有 prepare_telegram_ack 生成本运行授权，不重入业务队列。旧 WS target 不发给新连接。
6. **失租/续租**：watch 内 None、发送者消失、到期、运行/固定 floor 改变均停止。未过期续租保留 Session/run/floor，新 receive 用新 fence。停止优先取消 I/O，再 await close，之后仅对 CloseReport 证明的那条实际连接退休 pending ACK；业务 Unknown 保留。不会自动重连。`source_task_running` 仅表示任务存在，不声称握手成功。
7. **恢复**：先从认证 state 取精确 floor；根锚与 caller 已验 checkpoint 重放历史 roster，取历史授权 signer。复用已有 node 的 IngressChannel，先 manifest 再有界 pages，再 finish 原子安装。传输成功本身不授启动权；仍需新鲜 Lease 与 start_run。可由当前授权、非原作者副本提供原字节。接收/安装互斥，不另开 writer。
8. **业务状态**：稳定 business_id 与原 EventKind 保留；begin_business 先持久 Unknown，重复 begin 拒绝，Unknown 仅对账后变 Complete/DeadLetter；不自动退回 Pending。normalize_business 委托已有 ChannelRuntime::normalize。测试证明本地不重复入队和 Unknown 持久性，**没有声称实际脊柱/宿主接收端幂等已验收**。

## Controller 最小挂接合同

全部从 `gleanit_daemon::ingress_runtime` 导入；返回 `Result<T, Error>`，错误不携带 URL、正文或凭据。

```rust
IngressRuntime::open(path, &account_access, ingress_scope, device.clone(), source_config)
    -> Result<Arc<IngressRuntime>>
runtime.verify_lease(&access, &metadata, &registry_snapshot, &grant, requested_at)
    .await -> Result<Lease>
runtime.serve(&existing_account_session, &metadata, lease_watch_receiver,
              Option<Credentials>, Option<TransportConfig>)
    .await -> Result<()>
runtime.recover_floor(&access, &metadata, &registry_snapshot, &existing_node,
                      authorized_direct_endpoint_addr).await -> Result<()>
```

1. 在当前 Actor 已注册/配对且 adoption gate 允许正常网络后，读取各来源配置。首次配置 source 时调用 `new_source_id()` 并由现有受保护配置写路径持久保存；不要每次登录/连接重生。由 Actor 的 access.authority/subject、agent、已确认 root 构造 `ingress_peer::IngressScope`，传实际本地 DeviceIdentity。凭据缺失显示等待，不自行补出站 token。
2. 每来源保留一个 `Arc<IngressRuntime>`。构造一个 `IngressRouter::new(scope)`，逐项 `add(runtime.clone())`，最后 `Arc::new(router).install(&network.direct.node)`；该 node 必须就是用同一个 RegistryWitness::verified_peers 创建的节点。配置变化先停止来源再重建 router，不能装第二节点/账号。
3. Actor acquire_lease 前记录 `std::time::Instant`，保留实际返回的 grant（可在放入既有 RegistryView 前 clone）。用同次已验证 access/snapshot 调 verify_lease，将结果送入每来源的 `watch::Sender<Option<Lease>>`。verify_lease 不申请租约、不自行登录或信任新根。
4. 在现有 LocalSet 运行 serve future；若用 spawn_local，使任务持有**同一** AccountSession 的 Arc（必要时只把 Actor 的现有字段包进 Arc）及现有 MetadataClient/来源 Arc。不要 reopen AccountSession 或创建 Tokio runtime。lease watch 保持独立于 serve 的网络 await，Actor 才能持续续租/撤权。
5. 普通未过期续租发送新 Lease，保留运行/floor；不要把刷新过程中暂时的 `RegistryView.clear()` 当作一次确定失租。实际获租失败/撤权/退出/账号改变时发送 None，并 **await serve 完成**，然后才能移除 handler、adopt/rebind 或执行 Network::stop。不得用 JoinHandle::abort/Drop 代替 close/join；abort 不提供物理闭连接证明。
6. WaitingMaterial 时不启动来源，用现有已验证 DirectIp candidates 与当前 RegistrySnapshot 调 recover_floor；完成后重新核对 lease/state，再由 Actor 明确启动。缺 peer/manifest/pages 保持等待；不请求云 payload 或旧 holder final，不补造 signer。
7. 返回 `Metadata(AuthRequired/Forbidden/AccountDeleted)` 等错误时交现有 Actor 账号生命周期处理。模块不隐藏 POST 重试、再认证或无限重连。未被服务接受的原 POST 若需显式人工/Actor 重试，用 `pending_acks(after,limit)` 中原 Publication 与既有 MetadataClient 精确提交；不要重新 receive/重签掩盖原操作。再启动仍精确读回授权。
8. 治理状态用 `status()/progress()/ack_state()`；业务分页用 `jobs(after,limit)`。按 EventKind 区分新消息/编辑；编辑不得当作原消息的第二次动作。只在接收端具备下一节合同后接业务调度。

## 唯一业务接线阻塞：既有接收端没有稳定 ID 接口

当前 `webhook::decrypt_and_persist` 直接追加 `channel.message`；`SharedDaemonCore::handle_delegate_run(DelegateRunRequest)` 每次创建宿主运行，`DelegateRunRequest` 无 business_id，亦无按 business_id 查询结果的方法。本任务不能改这些只读文件，也没有复制脊柱/宿主循环。

向 controller/core owner 请求最小接口（名称可按现有习惯落地，语义不能删）：

```rust
// 仍使用既有 core/spine writer；稳定 ID 在接收端持久唯一。
accept_ingress(business_id: &str, kind: EventKind, envelope: &ChannelEnvelope)
    -> Result<IngressAdmission>;
lookup_ingress(business_id: &str) -> Result<Option<IngressAdmission>>;
// IngressAdmission 携带已保存的现有 spine 位置/宿主 RunId 与
// Accepted(待完成)/Complete/DeadLetter，不凭一次返回宣称外部副作用 exactly-once。
```

接收端必须在首次调用已有追加/调度前保存唯一 business_id；重复接收返回原位置/RunId，不能二次追加或二次发宿主。运行失败/断点用 lookup 对账，不依据 Inbox Pending/Unknown 自动重做。runtime 已提供 begin_business、normalize_business、reconcile_business，尚未调用真实宿主；因此不能删除旧入站业务路径并宣布替代完成。

## 真实验收证据

所有 cargo 命令使用共享默认 target 与 `CARGO_INCREMENTAL=0 TMPDIR=/tmp/opencode`；无 target/cache 复制、新依赖或测试 feature。测试临时目录 `/tmp/opencode/ingress-runtime-*`，全部身份/消息/凭据合成；子进程使用合成 HOME。每个测试只读调用既有 `tests/account_controller/fixture.mjs` 的 issuer/生产 Node adapter，执行 `npm run build:node`，测试层仅附加来源协议与响应丢失/挂起，不替代元数据服务。飞书帧直接读取已审 connectors 的 `feishu-official.base64`；WSS server 使用服务 lock 内已有 ws 测试依赖。

| 命令 | 实际结果 |
|---|---|
| `cargo test -p gleanit-daemon --test ingress_runtime`（实现前） | exit 101，缺 ingress_runtime 模块；`/tmp/opencode/ingress-runtime-red.log` |
| 同上（组合构建过程） | alias/SQLite 整数测试代码编译红；随后合成 CA、续租不能缩短有效期及 HTTP body hold 夹具断言红，均修在 Owned 测试；未删/放宽断言。一次 fixture 失败清理等待由终止本任务自己的 fixture 子进程解除，已补 stdin 关闭所有测试 sockets |
| `cargo test -p gleanit-daemon --test ingress_runtime`（最终） | exit 0，**5 passed / 0 failed / 0 ignored**；`/tmp/opencode/ingress-runtime-final-tests.log` |
| `cargo check -p gleanit-daemon` | exit 0；`/tmp/opencode/ingress-runtime-final-check.log`；存在上述非 Owned dead_code 警告 |
| `cargo clippy -p gleanit-daemon --lib --test ingress_runtime -- -D warnings` | exit 101，非 Owned `sea_archive.rs:158` dead_code；`/tmp/opencode/ingress-runtime-final-clippy.log`；未绕过警告，测试目标 clippy 尚未完整验证 |
| `rustfmt --edition 2024 --check crates/gleanit-daemon/src/ingress_runtime.rs crates/gleanit-daemon/tests/ingress_runtime.rs` | exit 0，包含其 Owned 子模块；`/tmp/opencode/ingress-runtime-fmt.log` |
| `node --check crates/gleanit-daemon/tests/ingress_runtime/fixture.mjs` | exit 0；`/tmp/opencode/ingress-runtime-node-check.log` |
| `git apply --reverse --check /tmp/opencode/ingress-runtime.patch`、lib `git diff --check`、`sha256sum --check /tmp/opencode/ingress-runtime.sha256` | exit 0；补丁可逆、SHA 一致 |
| 各新增 Owned 文件 `git diff --no-index --check /dev/null FILE` | 各 exit 1（新增文件有差异），全部 0 字节 whitespace 诊断；没有把差异退出码当作 lint 通过码 |
| `git status -s` | exit 0，完整共享状态保存于 `/tmp/opencode/ingress-runtime-final-status.log`；本任务新增文件未提交/暂存 |

组合断言：

- 每个实际来源 ACK/正 offset 到达测试平台时，以 SQLite 独立只读连接检查 raw 已存在，**该精确 target 对应的 Receipt 已落盘且整个 Publication 相等**；没有测试构造可信 Receipt/AuthorizedAck。
- 钉钉丢 POST 响应但生产服务已接受：一个原 POST＋精确 run/seq GET，随后 ACK；不同传输 messageId 重投同业务 ID 不重入队。
- 挂起真实已接受的 POST 响应时失租：cancel→await close 后服务端观察 WS 关闭；未决 ACK 为 Retired 且 SQL sent=0，没有新连接；业务 Unknown 保留。
- A 停源、B 获真实租约但缺 floor 时拒启动；C 从 A 的既有节点完整安装，A 节点关闭后 B 从 C 经 QUIC 安装原作者签名材料并接任。业务 ID 不变、Unknown 不回 Pending。B 的实际后续 Publication 声明原 floor，续租后 run/floor 不变且 fence 增加。
- Telegram 从首次无 offset poll 到精确回执后的 offset=11；飞书官方 protobuf 真 WSS 与精确回执链，租约自然到期关闭且不重连。
- 未被元数据服务接受的 Publication：重开 SQLite 后原签名/nonce/seq、业务 ID/Unknown 不变；再启动只重复原精确 GET、不增 POST、不发正 offset。错 root 重开拒绝。

未跑组件全套、workspace 全量、真实平台账号、生产部署、宿主执行或公开 CLI 入站。本任务不派独立 reviewer；由主会话做一次独立 review 与最终接线。

## before→after 与交付包

lib 开工前快照：`/tmp/opencode/ingress-runtime-before/lib.rs`，SHA-256 `8f09675edb409e609b132b217219fd420f3855f79d1ba96be7d564257bf44aa1`。本任务其余 Owned 文件 before 均不存在。

窄补丁 `/tmp/opencode/ingress-runtime.patch`：lib 只计算上述快照插入一行的差分，不包含并行 owner 后续修改；其它 Owned 文件为完整新增。SHA 清单 `/tmp/opencode/ingress-runtime.sha256` 保存补丁、全部 Owned after 文件及 lib 单行投影的实际散列；报告本身亦在清单中，避免自引用散列。`git apply --reverse --check` 用当前工作区验证可逆，新增文件逐个 whitespace 检查；完整状态保存 `/tmp/opencode/ingress-runtime-final-status.log`。

独立 review 已实跑组合测试 5/5、check、格式和补丁核对；唯一 lint 阻塞随后由主会话复跑关闭。下一步：controller 按上述 hook 安装，同一 core 补稳定 ID 接收/对账接口。未完成这些前不称 CLI 已可用、不删除尚未替代的业务入口。
