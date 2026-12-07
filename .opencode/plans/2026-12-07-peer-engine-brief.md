# Task：受限 peer 材料引擎与可重入配对接管

## 背景和范围

服务同一账号的独立设备；解决签名配对确认后的直连材料交付、持久接管及持续钥匙同步。
典型路径：B 保留自己的真实 DeviceId/Ed25519/X-Wing seed，加入 A 所在 Agent；重启后仍从同一账号会话继续。
协议与方向已批准，正本为 `2026-12-07-peer-onboarding-contract.md`。不新增依赖、不重新设计协议、不扩灾难恢复。

本任务交付可被唯一账号 controller 调用的实现及真实模块集成测试；公开 CLI 合龙归账号 controller owner。
模块测试通过不能写成产品完成。

## Owned Files

- `crates/gleanit-daemon/src/fabric.rs` 及新建 `src/fabric/**`
- `crates/gleanit-daemon/src/pair_adopt.rs` 及新建 `src/pair_adopt/**`
- 新建 `crates/gleanit-daemon/tests/peer_onboarding.rs`、`tests/peer_onboarding/**`
- `crates/gleanit-fabric/src/lib.rs` 仅窄重导出已有公开API使用的 `iroh::EndpointAddr`；daemon不新增iroh依赖，也不能靠dev-dependency通过默认构建。
- `crates/gleanit-daemon/src/sea_sync.rs` 仅生产墓碑重放的幂等清理修复与必要测试接点；防止删key成功但删正文失败后重试跳过明文/FTS。

不修改 `daemon.rs`、`registry_lease.rs`、`local_ipc.rs`、`bin/*`、`network_account*`、`lib.rs`、账号测试夹具、底层库、Cargo。
账号 owner 为 `ses_db2bfe5d5ffenno8Lse1qN850S`，其实现正在独立 review，当前冻结；需要接口变更时给主会话精确签名和调用位置。
禁止子代理、提交、生产访问、真实home实验；共享target，`CARGO_INCREMENTAL=0 TMPDIR=/tmp/opencode`。

## 接口边界

- 复用唯一 Actor 的 AccountSession、最新 access、RegistryWitness；不得另开会话或拿旧Hub token认证。
- 网络动作 async，供当前 Runtime/LocalSet调用；核心state锁仅用于材料快照/原子发布，不跨网络await。
- 提供明确入口：安装/撤销受限handler与permit、配对材料接收、一次peer同步、停止/关闭；提供持久adoption准备、恢复、提交及ACK状态。
- `fabric.rs` 现有恢复原语已通过review：缺失现有成员文件拒绝、成员日志严格恢复。保留这些行为。
- epoch1当前被identity/恢复签名强制要求，这是实际接线缺口。新的adoption readiness只要求完整活跃D、已验v2链、带外根匹配、本机当前epoch key。
  不伪造epoch1、不重签目标genesis、不把原spine改标签；向主会话提交所需startup/identity最小接口变更，由daemon owner实现。
- `PreparedPairRoot` 暂无持久恢复接口；不要复制其私有实现。先定义需要的受检持久接口，由主会话交原helper owner补齐。

## 行为

1. 真正的材料源绑定：从实际spine取得Agent/root，与会话A/U、已验checkpoint一起构造SourceBinding/VerifiedMaterial。
   adoption前原spine只能保持原scope；新设备可从临时配对scope接收目标材料，不能从原Agent导出秘密。
2. 使用PeerKeyHandler强制`revalidate_cached_page`接PageBuilder复核；exact retry发送原签名/原密文，抹除或授权变化返回snapshot_expired。
   Root只来源于独立确认和显式解锁，不让请求本身成为批准。每种kind及每轮新建channel。
3. 配对控制面Start/Join/完整指纹与Add原件由唯一Actor协调；本模块在DirectIp/TLS持钥就绪后才提供可用于Add的结果。
   Add提交未知时不重生请求；已提交Add后核对完整v2链，再交Root/Members/Epoch。普通RPC/objects/worker不能被permit顺带授权。
4. 接管先持久保存：pairing意图、目标pin来源、原source Agent/真实Device公钥、v2链/checkpoint、完整成员、当前epoch、根密文/受保护材料、固定备份位置、阶段。
   受检构造拒绝错根/公钥替换/异A或U/过期/fork/缺当前key/不完整活跃D。Debug和错误不输出秘密。
5. 写盘使用现有私密文件约定、原子替换与fsync保证恢复顺序。先有阶段日志，再停原写入/节点、移动原identity/spine到固定位置，逐步安装目标。
   `fabric/account.sqlite`、设备seal key及其原Agent AAD上下文保持；每次重启从阶段日志推进，不重复搬走目标海。
   受控失败不得把半安装当新home初始化；旧原件保留，不删除真实数据。
6. adoption marker在目标空spine可能被正常启动之前就落盘，完整membership原签名日志先落盘；不要写新的出厂baseline盖过目标历史。
   已落盘根/成员/当前epoch与接管状态可恢复，且pin提交成功后才允许ACK。ACK丢失同pairing幂等补发，不再Add、不延长permit。
   停旧endpoint、重新绑定目标Agent，禁止热切跨Agent/root。启动调用由daemon owner接入，明确返回生命周期要求。
7. 持续同步顺序：名册/撤销→成员candidate持久发布→epochs candidate持久发布→历史packs→墓碑→entry_keys→replay。
   Members/Epochs不等历史；entry_keys必须历史覆盖heads；候选失败不部分安装。
   keys到达即使event count不变也replay。终页不是全图keys齐备，按实际有效引用检测missing并继续其它peer。
8. 同一设备逻辑遍历所有其它活跃peer，不以lease holder为同步条件，不创建第三设备透明网络转发；auth/approval/waiting_direct/keys_pending/revoked等状态诚实。
   用户后续选择允许授权副本补拉：同Agent当前活跃peer可提供已持久化且验证的他人历史pack，保留每个pack真实作者/epoch校验；不同Agent及无内容授权仍拒绝。
   原作者离线、另一授权peer持副本时第三设备可补拉；不可继续只服务actual-origin的过滤。跨Agent群授权不在本引擎自动开放。

## 验收

- TDD：两独立Agent/真实Device的源绑定反例；配对checkpoint后真实QUIC受限Root/Members/Epoch，原Agent秘密不能反向流出。
- 实际文件/SQLite的可重入adoption：在每个持久边界注入失败，再重新打开推进；固定原备份不再移动、真实Device/两个seed/account.sqlite字节保持。
- 根错/缺成员/缺当前key/错commitment/撤销/过期拒绝；epoch>1且不持epoch1的合法候选不能被强加假钥匙。
- 真实QUIC＋真实SQLite/pack：先epoch再历史，然后entry keys解正文；双方分别新增条目能互读；迟到keys在event数不变时触发replay；抹除先于迟到key。
- 集合分页、钥匙互补、终页仍keys_pending、snapshot过期重开；断线/重启时不会误报synced。
- 默认对象feature门控及CLI尚在后续入口合龙；本模块测试若使用显式feature必须如实标注，不能借dev feature掩盖正式构建。
- 跑owned测试、daemon check/clippy/fmt；记录具体命令、退出码、测试数。其他owner源码导致失败时报告，不越界修。

## 交接

报告落在 `.opencode/plans/2026-12-07-peer-engine-report.md`（允许写此文件）。
给实际API签名、生命周期顺序、持久格式/崩溃恢复点、必须由controller调用的钩子、红绿证据及未接线项。
不能只交接口声明或内存mock；如daemon最小接点阻塞编译，先给精确请求，主会话协调后继续。
