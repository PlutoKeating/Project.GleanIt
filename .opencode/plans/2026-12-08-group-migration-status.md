# 群与入站迁移状态 2026-12-08

分支 `fix/peer-connectivity-20261207`，未推送。以下只记录已验证事实与剩余动作。

## 已完成并验证

- 默认直连：固定 vendored iroh 1.5.0 + 社区 Draft PR #4717 补丁 + 本地 fix1；独立默认二进制 2/3/4 端矩阵、正文互读、纠正、抹除、重启重连通过。
- 配对与离线副本：旧 start/join/approve 已删；原作者离线、持久副本重启补正文、撤权拒绝通过。
- 原生入站：Telegram bot poll、飞书企业自建长连接、钉钉 Stream 文本；真实事件 → 脊柱 → 受管宿主一次 → 重投/重启/编辑不重复。证据：`cargo test -p gleanit-daemon --test ingress_runtime` 5/5、`--test ingress_cli` 3/3。
- 稳定 RunId：`ensure_commit_run` 3/3。
- 群新链路：
  - 云端只存签名授权、候选顺序、head/摘要、短期签名地址 presence；正文与原件只存本地，经授权成员 DirectIp 交付。
  - 建群、邀请为 member/steward、入群、发送、历史、解密、协管撤销在真实 Node 元数据服务 + 两个不同账号上通过：`cargo test -p gleanit-daemon --test group_metadata_e2e`。
  - 撤销后被撤成员无法读取新候选（测试内断言）。
  - 离群 proposal 在成员刚离群、presence 已隐藏时仍可被授权成员补取；群主自动 Remove 使成员数与 epoch 推进。
  - 发行顺序：`submit_original` 先原子落盘原件，再发布候选摘要；单候选缺原件时只推进到等待位置并暴露 `waiting_material_group_seq`，不伪报成功。
  - 设备授权视图按 `req.scope.room` 查设备，并按当前 intent 状态（create/invite/activate/add_device/remove_agent/leave/revoke_device/revoke_steward）只保留 active 设备。
  - 建群冲突重试只在当前 Agent 是 active owner 时接管；普通成员不能靠重试自封群主。
  - 账号名册撤销会 best-effort 向每个已加入群提交 `revoke_device` intent，封住该设备的 DirectIp 取件；MLS leaf 移除/epoch 轮换仍待联动。
- 文档已按新架构重写：`README.md`、`docs/PROTOCOL.md`、`docs/SECURITY.md`、`docs/ARCHITECTURE.md`、`docs/USER_SCENARIOS.md`、`hub/deploy/README.md`、`hub/deploy/hub.env.example`、`website` 文档页。`bash scripts/tests/docs_links.test.sh` 6/6；`website npm test` 98/98。
- `services/gleanit-api` 测试 269/269；`cargo check --workspace --all-targets` 通过；`cargo deny check licenses bans sources` 通过；daemon 库 69/69，account_controller 26/26，fabric group_peer 3/3，group_metadata 10/10。
- 全量 `cargo test -p gleanit-daemon --tests --test-threads=1`：36 个测试二进制全部 `test result: ok`，无失败（证据 `/tmp/opencode/daemon-tests.log`）。
- 合并旧 Hub 运行时删除（GleanIt `2b1e0095`）后复跑：34 个测试二进制全部 ok（`/tmp/opencode/daemon-tests-hub-removal.log`）。
- 群 Welcome 授权 DirectIp 已合并（GleanIt `f9522d4f`）：交接包只含邀请元数据/摘要/发起端公钥与地址；加入方凭一次性 permit 取回 Join 材料并验证签名回执；篡改 `candidate_digest` 被拒且不破坏 PendingJoin；群 E2E 4.7s 通过、`group_peer` 4/4。修复 `fetch_join` 在 current-thread runtime 造成 B 端 `Endpoint::close` 永久等待的问题，改用常驻单 worker 多线程 runtime。
- 合并 Welcome 后最终 `cargo test -p gleanit-daemon --tests --test-threads=1`：34 个测试二进制全部 ok（`/tmp/opencode/daemon-tests-welcome.log`）。
- 合并 Welcome 后最终 `xvfb-run -a cargo test --locked --workspace --exclude gleanit-daemon`：95 个测试二进制/文档测试全部 ok，无失败（`/tmp/opencode/workspace-nondaemon-welcome.log`）。
- 版本已提升到 `2.2.0`；`Cargo.lock`、README 发行说明、`docs/RELEASE.md` 已同步。
- 安装/验签脚本：`gen_sums.test.sh` 11/11、`install_verify_sig.test.sh` 148/148、`install_network.test.sh` 148/148（138 次连接全部 loopback）。
- 独立 reviewer 第二轮确认：P0-1 原件先落盘、P0-4 按房间查设备、P0-5 仅 active owner 可接管、账号名册撤销逐 room 提交 `revoke_device` 均已修；剩余项为原件原子写/名册撤销覆盖/MLS leaf 轮换，均已记录。原子写已改为 `write_private_file_atomic`。
- `glit --version` 报 `2.2.0`；桌面 Linux 测试中两处自相矛盾断言已修正，`gleanit-desktop --test dynamic_link_and_ui` 17/17。
- 账号名册撤销 fanout 后 `account_controller` 仍 26/26。
- `xvfb-run -a cargo test --locked --workspace --exclude gleanit-daemon`：95 个测试二进制/文档测试 `test result: ok`，无失败（`/tmp/opencode/workspace-nondaemon-final2.log`）。其中 `chaos_partition` 100 种子 418s 通过；`ingress_peer` 的顺序相关偶发在单独/整文件重跑通过。沙箱测试已修正长 socket 路径与重复品牌断言。
- 最终代码 `cargo test -p gleanit-daemon --tests --test-threads=1`：34 个测试二进制全部 `test result: ok`，无失败（`/tmp/opencode/daemon-tests-final.log`）。
- 独立 reviewer 首轮 P0 已修：原件先落盘再发布候选；单候选缺原件只推进到等待位置并暴露；设备授权按房间、按当前 intent（含 revoke_device/remove_agent/leave/revoke_steward）收紧；入群安全等级随 Welcome 交接；`GroupSync` 错误不再吞掉；撤销后负例断言通过。
- 旧 Hub CLI 启动参数已删；Hub Webhook 拉取/公钥登记 IPC、`webhook.rs`、`ingress_key.rs` 及对应测试已删；文档已改为 bootstrap relay/QAD/health + Registry 元数据 + DirectIp。

## 最近提交

- `078dcaf4` 清理群迁移调试代码并删除被替代的 Hub 群与恢复测试
- `c215c681` 跑通群协管撤销与离群原件传播
- `421dc44a` 先落原件再发布候选并收紧群设备授权与等待状态
- `2a962fb1` 移除 glit 与 gleanitd 的旧 Hub 启动参数
- `59709c2b` 在群列表显示缺原件等待位置
- `cb15c081` 移除旧 Hub 启动提示
- `d60d2316` 按 DirectIp、群签名元数据与原生入站重写用户文档
- `4b13c676` 删除被原生入站替代的 Hub Webhook 拉取路径

## 已知剩余（按优先级）

1. 群 Welcome/KeyPackage 的授权 DirectIp 交付已实现：`glit group invite` 输出只含邀请元数据、摘要与发起端设备公钥/直连地址的交接包，`glit group join --handoff` 读入后由加入方凭 Invite 目标设备的一次性许可向发起端取回 Welcome、ratchet tree 与签名回执并验证后入群。手工交接不再携带 MLS 密钥材料。
2. 旧 `DaemonFabricRuntime`/`start_runtime`/`DaemonConfig.fabric`/`PersistedFabricSession`/旧登录配对类型已删除，daemon 不再依赖 `HubClient`；`FabricNodes` 只走 Registry/Direct。`crates/gleanit-fabric` 库内仍保留 `HubClient` 供 `sync_actor`/`lease_router` 适配与 relay/QAD 互操作测试，是否删除需单独评估。
3. `create`/`add_member`/`join`/`leave`/`revoke_steward` 仍在守护进程 `state` 锁内做 HTTP；网络黑洞会拖慢 status/chat。发送路径已三段式，其余入口需同样改造。
4. 账号名册撤销已逐 room 提交 `revoke_device` intent，但尚未联动 MLS leaf 移除与 epoch 轮换；被撤设备仍可能持有当前 epoch 密钥，需剩余 leaf 执行 Remove。fanout 只覆盖撤销设备本机已加入的房间，且为 best-effort。
5. 作者离线补拉已实现并验证：`original_for` 先问作者，再按当前授权成员 presence 逐个尝试持有同一 operation 原件的成员；新增三成员 E2E `offline_author_original_is_served_by_another_member`，A 下线后 C 从 B 取回原件并解密。
6. 全量 `cargo test --workspace`（含 `xvfb-run`）仍在最终代码上跑；`cargo deny`、`cargo fmt --check` 已通过；安装/验签脚本已通过，真实 2.1.9 升级到 2.2.0 与签名发行包仍需最终演练。
7. 官方生产阻塞：`gleanit-runtime` OAuth literal-loopback 回调登记、公网 UDP 7842 QAD 实际可达性仍需真实权限验证。

## 下一步

1. 在真实跨机网络复核 Welcome 交接包里的直连地址可达性（本地 DirectIp E2E 已通过）。
2. 把建群/邀请/入群/离群/撤销改成“短锁准备 → 零锁 HTTP → 短锁应用”。
3. 账号撤销联动 MLS Remove 与 epoch 轮换。
4. 评估删除 `crates/gleanit-fabric` 内仍保留的 `HubClient`。
5. 最终门禁、安装升级与发行确认。
