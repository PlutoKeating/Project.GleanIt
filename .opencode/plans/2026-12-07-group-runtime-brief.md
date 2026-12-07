# Task4 端侧群 runtime 与 DirectIp 材料交付 brief

状态：按已批准 `2026-12-07-group-ingress-design.md` §群架构（32–98）与实施计划 Task4 实现；本轮先完整实现，后由主会话统一验证。未找到此前的 group-runtime brief/report，按当前源码新建。

## 服务谁、解决什么、典型用例

服务已登录且已验设备/群授权的 Agent：移除旧 Hub 群 payload 链路，在云仅协调签名元数据的前提下完成 MLS 定序、原件交付与可读历史。典型流程是两个合成 Agent 建群、邀请并交付 Welcome、发送消息、同 Agent 新设备从授权持久副本读取历史并正常重开。

## Owned Files

- `crates/gleanit-daemon/src/group.rs`、`src/group/**`
- daemon 群专属 tests、`tests/group_runtime.rs`、`tests/group_runtime/**`
- `crates/gleanit-fabric/src/group_peer.rs`、`src/group_peer/**`
- `crates/gleanit-fabric/src/endpoint.rs` 仅群 ALPN、授权装配和生命周期窄接点
- `crates/gleanit-fabric/src/lib.rs` 仅注册 `group_peer`
- `crates/gleanit-fabric/tests/group_peer.rs`、`tests/group_peer/**`
- 本 brief 与同日期 report

不改 controller、daemon.rs、local_ipc、daemon bin/lib、network_account、kernel/spine、Cargo/vendor、服务端、MLS crate 或其他 transport。

## 实现合同

1. `GroupRoomRuntime` 持有当前 `DeviceIdentity` 和 root pin；每个联网操作由唯一 Account Actor 注入 `AccountSession` 与 `MetadataClient`。A/U 来自本次已验 `AccountAccess`，不使用旧 Hub token、base URL 或 `/v1/groups`。
2. 云只接收 `metadata::groups` 的签名 intent/candidate 原件。原件、操作 ID、服务 key pin、连续 `GroupLogHead`、accepted epoch、每 epoch winner、pending publication、逐候选处理结果均持久化；缺材料停在 `WAIT_MATERIAL`，不按超时跳过。
3. 本地 prepare 后先落 MLS pending 和原 candidate，再 POST。完整前缀内按日志顺序裁决 `ACCEPTED/REJECTED/SUPERSEDED/WAIT_MATERIAL`；自己的获胜 pending 才 `commit_pending_checked`，远端用 `process_commit_checked`。回调逐项核对实际 Add/Remove/Update 与共同日志位置的管理授权。败者 Welcome 不可交付。
4. `Content/Original/Archive` 使用固定 JSON 编码。作者设备签名绑定 room/message_id、Agent/device、授权引用、Content digest 和 MLS ciphertext digest；candidate digest 为 SHA256(Original)。Archive 另含 receipt 与历史公开授权链。应用消息须实际解密并比对 Content 后才归档。
5. PendingJoin 的私有状态用现有 `seal_for_device` 绑定 Agent/device/room/operation/KeyPackage digest；公开 KeyPackage 前落盘。Welcome 必须绑定获胜 candidate/receipt/permit，`accept_welcome` 成功后原子保存已消费状态，再安装 room 和 activate。
6. `gleanit-fabric::group_peer` 在现有 relay-disabled data endpoint 注册独立 `/gleanit/fabric/group/1` ALPN。TLS 公钥只定位设备，handler 逐项复核当前群权限和 Agent 历史区间；普通同 Agent peer permit 不授跨 Agent 群权限。DirectIp 仅交付持久 KeyPackage、获胜加入证明/Welcome、指定 digest 原件和有权 Archive，不提供透明中继、任意路径/blob、云 payload 或 provider 导出。
7. 存储使用 `AtomicPrivateBlobStore`：通过私有块缓冲捕获 `GroupRoomEngine::persist_to` 的精确快照，再把 MLS snapshot、runtime registry/候选状态、archive 同事务提交。新 leaf 只保存独立可读归档，不复制他人 provider。
8. 保留 ANP-P9、语义水位、成员视图、发送、消息解密与本地历史 API；删除 `HubClient/GroupHubBinding`、云 publish/fetch/history、旧 epoch 重加密双模式和旧 token 分支。

## 统一验收夹具（本轮不执行）

- Fabric：两个独立 Agent 的真实 QUIC DirectIp 节点，成功交换指定原件、受限入群材料和归档页。
- daemon：真实共享 metadata + SQLite/OpenMLS + DirectIp，两 Agent 建群→邀请/Welcome→消息→同 Agent 新设备从持久副本读历史→drop/reopen。
- 只准备正常成功流程；不新增故障注入、异常网络、崩溃竞争或负例。
- 后续命令：`cargo test -p gleanit-fabric --test group_peer`、`cargo test -p gleanit-daemon --test group_runtime`，再接 controller 后跑相关 workspace 门禁和独立 review。

## Controller 最小接线预告

用 `GroupRoomRuntime::new(home, agent, device, root)` 替换旧 seed/token 构造；restore 需要 `AtomicPrivateBlobStore`。网络操作改为 async 并传唯一 `AccountSession`、`MetadataClient`；DirectIp 操作传现有 `FabricNode` 和已验 peer 地址。以 `Arc<Mutex<GroupRoomRuntime>>` 安装 `GroupRoomPeer::install(node)`，先刷新群授权再开放副本读取。旧 `sync_plan/fetch_sync/push_prepared_to_hub/history_plan/fetch_history/with_hub` 删除，不在本 Owned 外造兼容 shim。精确签名以源码和 report 为准。
