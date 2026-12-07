# Task：默认账号与首次登记 controller

## 范围

先接通默认 `glit up → glit login → 账号会话持久化 → 默认 Agent 登记/需要配对 → Registry 独立刷新`。
此任务不宣称完整配对或同步完成；下一任务在同一 controller 上接配对、adoption 和持续钥匙。
所有设备使用同一代码，不存在设备角色；不读取或修改任何真实用户 home/设备。

## Owned Files

- `crates/gleanit-daemon/src/daemon.rs`
- `crates/gleanit-daemon/src/registry_lease.rs`
- `crates/gleanit-daemon/src/local_ipc.rs`
- `crates/gleanit-daemon/src/bin/glit.rs`
- `crates/gleanit-daemon/src/bin/gleanitd.rs`
- 新增 `crates/gleanit-daemon/src/network_account.rs` 及同名子目录
- 新增 `crates/gleanit-daemon/tests/account_controller.rs` 及专用合成夹具
- `crates/gleanit-daemon/src/lib.rs` 仅新模块注册/需要的重导出

不要改 `fabric.rs`、`pair_adopt.rs`、底层 account/metadata/RegistryWitness/peer_keys、Cargo 或 services。
已有其它 owner 对 `daemon.rs` 的 epoch1 构造机械修正已完成；保留它们。
禁止子代理、提交、生产访问、安装到用户设备；共用 target，`CARGO_INCREMENTAL=0 TMPDIR=/tmp/opencode`。

## 已有接口（以实际源码为准）

- `AccountSession::open(home,agent,device,config,revision,ca_der)`；
  `reopen(home,current_agent,device)->Result<Option<Self>>` 离线读回完整设备封存 profile。
- `session.begin(loopback_port).await -> (authorization_url, SessionAuthorization)`；
  `finish(attempt, callback)`、`resume()`、`access()`、`refresh_rejected(opaque_generation)`；
  `profile/status/confirm_pin/pin_store`。网络 future 当前需要持久 Runtime/LocalSet；不能每次丢掉 runtime。
- Session Access 提供借用 token、AccountMetadata、opaque generation；pending 绝不作为已验证会话。
- `MetadataClient::new(config,ca)`；borrowed `metadata::AccountAccess::from_verified(metadata,token)`；
  `default_agent`、`enroll(exact_body)`，请求工厂和 `to_bytes()` 已有。
- `RegistryWitness::{new,with_ca}`；`update_access(metadata,token)`、`refresh_roster()`，
  Snapshot 包含完整 entries、verified prefix、witness、本机 Active/NotMember/Revoked；
  `append_exact` 与现有 LeaseWitnessBackend。独立刷新不以拿到 lease 为前提。
- crypto roster v2、`new_genesis_with_key` 和受限 epoch key 安装已存在。

## 行为与安全约束

1. 新 home 启动不强制联网/登录，原本机宿主记忆仍能用。未配置账号显示 auth_required；不能先创建官方 profile 锁死后续自托管。
2. 重启有 account.sqlite 时仅从 `reopen` 恢复，不能依赖用户重传参数，不能读旧 hub session/token 文件或 sub 环境变量来认证新路径。
3. 新账号 controller 在 SharedDaemonCore State 锁之外持有 AccountSession。用一个持久 current-thread Runtime+LocalSet/专用线程承载网络操作；status 不等待长 HTTP；退出要终止并回收本任务线程/任务。
4. 增加 master-only IPC 的账号状态、开始/完成/取消登录及必要首次登记动作。不得进入宿主 MCP/Web allowlist；Debug/错误/终端不含 code/state/verifier/access/refresh。
5. CLI `login` 使用发行程序自身的正常路径，不再 PIN/OPAQUE/Hub-token 登录或“失败就补 --fabric-hub 重启”绕路。
   默认官方配置；自托管显式使用同一 ControlPlaneConfig（origin/issuer/client/bootstrap/QAD/额外 CA），无旧后端枚举。
6. CLI 建立 literal loopback 临时 HTTP 回调 listener，路径必须使用 issuer_callback_path。外部浏览器只收到不含授权参数的本地 `/start` 地址；由本地302送授权URL，PKCE verifier只在daemon内。
   回调只收精确路径/Host、有限长度的GET，转给已认证IPC，响应no-store/no-referrer，不打印query。无桌面时可输出这个非秘密本地入口及端口转发提示，不提供旧登录回退。
7. `SessionAuthorization` 不序列化入库；controller以不可猜operation ID持有至完成/取消，单次消费，有界且过期释放。已落盘pending按AccountSession恢复。
   取消必须能抢占正在等待的网络操作；取消时尚未发送的登记，之后释放网络或后台tick不得补发，须用户新的明确登录/重试意图。
   已经发送的mutation不能声称撤回，保持原件及未知结果状态。回调完整HTTP请求有绝对期限，滴字节不得重置期限或阻止取消检查。
8. 登录后 GET default：absent时用本机现有身份/根/epoch1生成genesis v2，先原子保存完整签名请求原件再POST；相同意图重试不重生身份/根/钥匙。
   root已封存则通过私密stdin/IPC明确请求解锁，不从账号响应替代根。只有本机生成/已有真实根可确认本机pin。
9. registered若本机Agent/root/Device与已验名册匹配，接入Registry；若是别的Agent的新设备，返回pairing_required，不自动pin服务器根、不改本机身份/seed/spine。
10. enrolled response不是全局同步证明；读回完整v2链确认原genesis，才advance pin/启用成员权限。NotMember和Revoked分别处理，不变空成功。
11. Registry每轮取Session当前access后update_access；401仅用该轮opaque generation刷新，403/撤销/冲突不能被刷新掩盖。无隐式mutation重试；需要exact intent的原件持久保留。
12. 所有peer独立刷新名册；外部副作用仍由Registry lease围栏约束，但读名册/后续同步不能只在lease holder运行。
13. 不删除无关group/host/Product功能；旧配对和数据 runtime 的最终清退由下一 controller 集成任务完成，不把本阶段发行给用户。

## 验收

- TDD真实合成HTTPS issuer＋持久Node元数据服务（可以用生产adapter和TLS薄代理），严格不读生产凭据。
- 正式默认feature构建的独立glit/daemon进程，从公开CLI执行：空home up/login，fixture浏览器模拟正常授权/callback，default注册、root/Device不变、pin来自本机、状态准确。
- 自托管profile停止重启后不带参数仍使用相同部署；错误issuer/CA/回调/重复callback/取消不得创建注册或泄密。
- 首次登记响应丢失后重试同genesis，不能换根或第二次创建；已有default的新home只进入pairing_required，原identity/spine字节不动。
- 慢网络期间status仍返回；并发401只刷新一次；role/legacy配置不作为成功条件。
- token成功但default GET挂起时取消，及时返回且enroll POST0；释放网络并经过后台tick仍POST0。新明确重试才可继续。
- 回调连接持续滴字节且保持打开时取消，CLI与listener须在规定上限内关闭；无取消时完整请求也受绝对deadline限制。
- CLI帮助及Debug/输出canary检查；真实浏览器不能被测试拉起，fixture PATH中的opener只接本地非秘密URL。
- 跑新集成测试、daemon check/clippy/fmt；精确记录其它旧测试待下一步迁移，不靠ignore放行。

## 交接

返回实际IPC/CLI字段、controller生命周期与接口、测试命令/退出码/计数。
完整peer配对、持续钥匙、adoption、2/3/4全连接仍是下一步，不能据此标记产品上线。
