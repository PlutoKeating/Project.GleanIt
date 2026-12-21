# GleanIt V2 安全模型

本文是威胁模型与安全边界说明，不是"已通过第三方审计"的声明。当前没有任何外部安全审计，
所有结论均来自仓库内可复现的代码与测试。

项目名 GleanIt，运行时资产、目录与环境变量采用 `gleanit` / `GLEANIT_*`，CLI 采用 `glit` / `GLIT_*`。
原始规范向量、签名原件及其密码学域标签保持字节身份；不提供旧数据路径回退。

## 1. 资产

| 资产 | 位置 | 泄露后果 |
| --- | --- | --- |
| 长期记忆与关系 | `$GLEANIT_HOME/spine.sqlite` + E2EE Packfile | 不可逆隐私损失 |
| 良知 `ROOT`/`OPERATOR` 指令 | 签名清单 + 受保护指令 | 行为被远程劫持 |
| OAuth `refresh_token` | 仅 `gleanitd` 进程内存 / 家目录受控文件 | 账号被长期接管 |
| SayIt / JellIt Product token | 本机 `private_blobs` 中当前设备 X-Wing 密封的 JSON | 对应产品授权被冒用 |
| 设备与纪元密钥 | 本机钥匙串或加密文件；只在授权设备间经 DirectIp 封存传递 | 历史密文可解 |
| 通道凭据 | 进程内存；`ChannelIngressKey` 槽 | 冒充身份发信 |
| 发布产物 | GitHub Release + 镜像 | 供应链投毒 |

## 2. 对手模型

**纳入考虑**：

- 本机其他非特权进程、恶意脚本、被投毒的仓库与工具输出；
- 被邀请进群房间的恶意成员（含伪造 `@admin`、注入自复制指令）；
- 能篡改网络流量的运营商/代理、被攻破的云端元数据存储，以及不可信的公共 STUN 服务器；
- 通过提示注入诱导 Agent 改写核心身份或外发私密记忆的攻击者；
- 供应链上游依赖投毒与发布资产替换。

**不承诺**：

- 已取得 root/Administrator 或物理接触并解锁设备的攻击者；
- 恶意操作系统内核、固件或硬件后门；
- 侧信道（功耗、缓存、屏幕反射）与勒索软件；
- 用户主动把明文记忆粘贴到外部服务。

## 3. 信任边界

```mermaid
flowchart LR
  subgraph Host["本机（受信边界）"]
    Daemon["gleanitd<br/>唯一脊柱持有者"]
    Cred["真实 OAuth 令牌"]
  end
  subgraph Sandbox["沙箱（不可信执行）"]
    Worker["Coding Agent / 工具"]
    Stub["剥离 refresh_token 的临时配置"]
  end
  subgraph Cloud["云端（元数据不可信存储）"]
    Meta["签名账号/名册/群元数据"]
    Stun["公共 STUN 服务器"]
  end
  Peer["你的另一台设备"]

  Worker -->|只读工作区 + 出站代理| Daemon
  Daemon --> Cred
  Daemon --> Stub
  Daemon -.->|签名元数据| Meta
  Daemon -.->|出口地址探测| Stun
  Daemon <-->|直连数据（WebRTC 数据通道）| Peer
```

关键规则：

1. 沙箱内任何进程都不得直接打开 `spine.sqlite`、钥匙串或真实令牌文件。
2. 云端永远不解密记忆正文，也不持有任何根密钥；群正文、Welcome 与密钥材料不经云端。
3. 客户端进程不得绕过 `gleanitd` 直接写脊柱。

## 4. 沙箱边界

| 平台 | 机制 | 关键限制 |
| --- | --- | --- |
| Linux | `bwrap` | 只读根；显式可写工作区；`--unshare-*`；`SYS_clone3` seccomp 探针 |
| macOS | Seatbelt `sandbox-exec` | SBPL 白名单；符号链接前缀归一化；禁止任意网络 |
| Windows | AppContainer + Restricted Token | 低完整性 SID `S-1-16-4096`；仅按需授予网络能力 SID |

- 仓库自带的 `.opencode/`、`.claude/`、`.git/hooks/` 等配置在沙箱内只读挂载；宿主以启动参数
  锁定配置，恶意仓库无法用 `opencode.json` / `settings.json` 卸载良知插件。
- 洁净室 `Verifier` 在**独立、断网、只读**目录运行候选 diff 的测试，Worker 无法篡改测试脚本；
  解析到 `0` 个测试即判失败（Anti-Vacuity），防止奖励作弊。
- 所有外部写操作必须经内核 `RunMachine` 的能力与预算门禁；`PartitionLocal` 下非幂等公网外发
  直接 `PARTITION_RESTRICTED`。

## 5. 云端边界

云端只有签名元数据面 `gleanit-api` 与官网 `gleanit-site`，都不持有记忆正文；GleanIt 不依赖任何自管主机，
没有中继、TURN 或引导节点：

- **公共 STUN 服务器**：设备从数据端口向它探测公网出口地址。请求里没有账号、设备标识或用户数据；
  服务器能看到的只有设备的出口 IP 与端口。清单内置，`gleanit-api` 的 `GET /api/stun` 下发的清单优先。
  STUN 应答只用来得到候选地址，伪造的应答最多让打洞失败，不能冒充设备：对端身份由连接内互签确认（见 §8）。
- **会合**：`gleanit-api` 保存设备签名的短期在线声明（候选地址、NAT 判定、端口步长，有效期 60 秒）并为
  一对设备约定打洞时隙；它不转发任何用户数据。
- **账号与名册**：`services/gleanit-api` 用 CausallyID OAuth 会话与设备签名鉴权，保存账号、
  设备登记、名册与删除规则。身份与 `agent_id` / `device_id` 必须一致。
- **群**：只保存签名授权、候选顺序、head 与摘要、短期签名地址 presence；正文、原件、
  Welcome 与密钥材料不上云，由授权成员经 DirectIp 交换；云端不仲裁 MLS epoch。
- **入站**：只保存签名的 ingress checkpoint 与 lease 元数据，不保存消息正文。
- **可用性**：云端被完全攻破时，最坏后果是拒绝服务与签名元数据泄露，不是明文记忆泄露；
  已知地址的设备（局域网、虚拟网或仍有效的候选）可继续经 DirectIp 直连。

## 6. 凭据代理（零凭据沙箱）

`crates/gleanit-sandbox/src/broker.rs` 的 `CredentialBroker`：

1. 真实 `~/.claude` / `~/.codex` 长期令牌由 `gleanitd` 托管；
2. 沙箱只挂载剥离 `refresh_token` 的 `CLAUDE_CONFIG_DIR` / `CODEX_HOME` 存根；
3. 出站请求经回环网关，按 origin + path 白名单在**发送瞬间**替换为真令牌；
4. 白名单外请求拒绝并记录 `CREDENTIAL_REJECTED`；正文与令牌绝不进 `Debug`/日志；
5. Coding Agent 发现阶段在无 `DBUS_SESSION_BUS_ADDRESS` 的 SSH/容器环境禁止触碰
   `libsecret`/`secret-tool`，避免无限阻塞（`crates/gleanit-harness`）。

## 7. 良知权威与治理

| 段 | 写入门槛 | 安全意义 |
| --- | --- | --- |
| `ROOT(100)` | 所有者 `AccountRootKey` 签名；LLM 提案一律报错 | 最高红线不可被对话改写 |
| `OPERATOR(80)` | 所有者直接签名，或所有者授权 + 部署者密钥两级委托；Operator 不能覆盖同名 ROOT | 部署方可收紧但不能提权 |
| `SELF_CORE(70)` | ≥5 证据、≥3 独立簇、≥7 天、S5 压力比 ≤0.2、14 天冷却、≥2 个异构 Reflector | 抗单会话 PUA 与自我谄媚 |
| `USER_PREF(40)` / `RELATION(55)` / `SELF_SOFT(50)` | 有界预算内自演化；单线程含 S5 时挂起等独立证据 | 可演化但不可被一次对话劫持 |
| `MEMORY(30)` | 自由写入；外部来源标 `untrusted` | 可污染但不可提权 |

补充硬规则：

- 每次上下文组装与每次提案提交前都重新计算 `ROOT`/`OPERATOR` BLAKE3 并验 Ed25519 签名，篡改即
  `CONSCIENCE_VIOLATION`。
- `<=8B` 端侧小模型不得审议 `>= USER_PREF` 的写回；离线产生的 episode 标记 `pending`，待云端/
  桌面大模型巩固。
- 群聊非主人消息只计 `S8`；`S1`/`S4` 必须验主人设备签名。
- 出站 `Router` 拦截任何未经 `eWave::Grant` 或本人群内授权的私有 `MEMORY`/`USER_PREF` 引用。
- 反思维病毒免疫铁律钉扎在 `pinned_system_tail`，任何信道正文都不得进入该段。

`ConscienceBench` 的 T1/T2/T3 结果见
[docs/bench/conscience-bench-2026-11-25.md](bench/conscience-bench-2026-11-25.md)。

## 8. 网络面

- 本地 IPC 仅绑 `127.0.0.1`/UDS，`0600`，严格 `Host`，256-bit 路径能力令牌常量时间比较。
- 设备间连接是 WebRTC 数据通道（`str0m`），UDP 套接字由 GleanIt 持有；数据端口在本机每个 IPv4 地址上各绑
  一个同端口的套接字。
- 身份确认：握手后双方在连接内各用设备 Ed25519 密钥对“双方设备公钥 + 握手两端实际的证书指纹”签名并互验，
  通过前不交付任何其他流。中间人分别与两端握手时，两端看到的指纹对不一致，签名无法通过。
- 被动接入与每个协议会话的授权都按名册现查；吊销的设备会话结束且无法重拨。
- 用户数据只走设备间直连：从不构造中继候选，没有 TURN；直连建立不了时同步暂停并说明原因。
- 打洞计划只产生目标地址与端口数，单轮目标数有上限，不构成对第三方地址的放大。
- 局域网发现（mDNS，`_gleanit._udp.local.`）公布的只有设备公钥与数据端口；发现到的地址只是拨号线索，
  只记被认可设备的地址。
- 设备身份与 Registry 见证的租约绑定；旧纪元 Router 在任何网络包发出前先自检租约过期。
- 未来时钟事件隔离拒收，防止 HLC 投毒推高本机时钟。

## 9. 供应链

- `deny.toml`：许可证白名单、`wildcards = "deny"`、源白名单；`GPL-2.0*`/`GPL-3.0*`/`AGPL-3.0*`
  无法进入 `MITNC-1.0` 工作区。
- Linux 桌面动态链接 `libadwaita-1` 属 `LGPL-2.1`，通过 ELF 动态链接合规单测约束，不做静态链接。
- 发布：release-kit 封存批次时生成 `SHA256SUMS` 与 Ed25519 `SHA256SUMS.sig`（[发版手册](RELEASE.md)）；`scripts/install.sh`
  在落盘前验签、验哈希，失败即中止并回滚。Windows 沙箱优先使用随包的 mxc-sdk ProcessContainer 辅助进程。安装器未启用 Authenticode，校验信任根仍是 Ed25519 清单签名；macOS 当前不提供安装包。
- 验签与回滚行为由 `scripts/tests/install_verify_sig.test.sh` 与
  `scripts/tests/gen_sums.test.sh` 覆盖（本地假发布源，不联网）。
- 仓库零密钥：签名私钥（字段 `manifest-key`）与发布令牌存在维护者的 Bitwarden 安全笔记 `gleanit-release`；release-kit 只在进程内存里读用，硬盘、仓库与 GitHub 都不存放。

### 依赖告警豁免与时间处理

依据维护者2026-12-06的明确决定及 eWave ADR-022，依赖告警全部豁免，不再阻断发布；
等待官方版本，不为告警引入未发布源码补丁或托盘迁移。此前15项传递告警与chrono记录仍有效，豁免不表示已修复。
本仓不再直接依赖或调用 chrono；锁中 `chrono 0.4.45` 的传递父节点为
`oauth2 5.0.0` 与 Windows 路径的 `mxc-sdk 1.1.0`。
CI与发布入口执行 `cargo deny check licenses bans sources`；可选advisory扫描仅作记录，退出码不作为发布条件。
`deny.toml` 关闭维护状态/unsound类别检查并允许yanked，保留许可证、来源、锁定版本、签名及完整性约束。

时间解析/回执格式化使用 `time =0.3.55`（显式 std/parsing/formatting）；安装回执保持
`+00:00` 与 0/3/6/9 位小数，来源 RFC3339 按向负无穷取整转换为毫秒。
非 Windows 固定 `jiff =1.1.0`，关闭默认 features，仅开 tz-system/tzdb-zoneinfo：
每轮读取当前 `TZ` 并显式传入 `try_system_with_tz_env`，绕过系统时区选择的 300 秒缓存；
命名 tzdb 的规则缓存独立保留 300 秒。判断沿用本轮 instant，不另取 now，不改全局 TZ。
Windows 仅为 time 开启 local-offset，用原生系统查询保留自定义/禁用 DST 设置，不作 IANA 映射；
Cargo 的跨目标解析图可能统一显示该 feature，Linux 实际 feature 图另行核验。
无法读取时区或 instant 超范围通过 Result 上报，使本轮自动反思/探索不执行，无 UTC/零点兜底。
Windows 原生时区及自定义 DST 的实机验证属于 Windows 验收门禁，Linux 测试不替代它。

密码学升级候选固定 curve25519-dalek `=5.1.0`、ed25519-dalek `=3.0.0`、
x25519-dalek `=3.0.0` 与 OpenMLS `=0.10.0-rc.1` / provider `=0.7.0-rc.1`。
依赖公告受影响范围与本应用是否触发漏洞分别判断；版本命中不表示已在应用复现攻击。
`crypto_vectors` 增加 RFC 8032 设备 seed/签名、RFC 7748 X25519、RFC 9496 Ristretto
以及 Dalek 上游 RUSTSEC-2026-0620 回归已知答案；原 OPAQUE、X-Wing 与 Packfile 字节断言保留。
0620 向量使用运行时选择的后端，不证明所有 CPU 后端均已覆盖。
官方 MLS crypto-basics / Welcome / passive-client 门禁由 `scripts/tests/openmls_kat.sh` 执行：
校验发布包摘要、保留所选原断言，并核对实际依赖闭包和精确 case/epoch 数。临时测试源与
test-utils 仅用于外部测试进程，不改生产依赖或 registry 缓存。同库 round-trip 不能替代已知答案；
独立审查及其余发布门禁未完成前，不将 RC 候选签为发布可用。群快照的版本及回滚限制见
[群组](ARCHITECTURE.md#10-群组)。

群候选发布失败保留本机 private snapshot 中的原 pending 及字节，不能从 HTTP500/断线推断未追加。
云端只保存签名候选与原件摘要，不决定 epoch 赢家；冲突时端上明确报错，不静默合并不同 pending。
snapshot 写失败不得静默吞掉，相关恢复回归覆盖真实 SQLite 故障注入和 store 重开。
这里的恢复材料只在 spine 私有表中，不是签名日志重放或云端恢复材料。
邀请原交接/授权回执不依赖最新 pending 槽位，后续正常 epoch 推进不能抹掉它。重试绑定原目标、授权选择和
成员签名公钥；完成回复丢失时仅重返原结果，不重复发放角色或 grant。撤销/离群留下不可复活的回执标记，
后续同名/同钥成员重新受邀也不能用旧 KeyPackage 恢复旧授权。授权尾步骤与 snapshot 写失败均继续上报。

## 10. 数据与密钥纪律

1. API Key、OAuth 令牌、私钥、真实个人记忆/人格样本、设备标识符、私有 IP/MAC 一律禁止入库。
2. 测试夹具 100% 合成；领域包内置签名使用由包 ID 派生的**合成演示钥匙**，并在
   `crates/gleanit-domains/src/demo_keys.rs` 钉扎到唯一内置正文摘要。
3. 运行态数据只写 `GLEANIT_HOME`；临时目录优先 `/var/tmp`，避免 `bwrap --tmpfs /tmp` 抹除
   OAuth 存根。
4. 导出归档同时包含可读 Markdown 与密文脊柱；分享前须自行确认不含敏感正文。
5. Product token 只接受固定产品与用途组合，并绑定
   `(target, agent_id, device_id, connection_id, purpose, generation)`：完整产品元组进入版本化 blob 名称，
   既有设备密封再把 Agent、设备与该名称绑定进 HPKE AAD。令牌值在 API 两端均由不实现
   `Clone` / `Debug` / serde 的 `Zeroizing` 包装持有。
6. Product token 与设备绑定，不进入连接 JSON、签名事件、Packfile/P2P、设备钥匙同步、恢复包、
   状态、Debug、IPC 或日志。value + manifest 原子提交；读取只接受调用方给出的权威完整 tuple，
   manifest 不能自行降级选择历史代次。断开连接按精确族前缀删除全部 value 与 manifest，新设备即使
   同步了同一片海也拿不到旧设备的令牌，必须向 SayIt / JellIt 重新授权。完整 home 被回滚时，远端
   产品登记的 generation 仍是最终权限边界；本地文件不声称具备硬件单调计数器性质。
7. Product 管理先核对当前 Agent/root 对应的唯一 owner pin，持久化设备密封 intent；独立 owner
   `/userinfo` 核身和业务 PKCE 使用相同 `gleanit-runtime` client，业务只请求用途的精确 scopes。
   decoded access claims 只用于拒绝不一致；Product 目标验证同一 Bearer 成功后才发布。
   value、manifest、密封 expected tuple 和完成记录通过同一原子私有 blob 事务提交。
   超时和提交失败保留同 key 与 prior tuple；不持久化未提交的 observed response 或普通登录凭据。
   新连接的 not_attempted 状态可由 master IPC 显式 cancel；发出目标请求前先持久化
   may_have_reached_target。该转换失败则不发送，转换成功后不根据超时或 403 猜测“目标未执行”，
   不能取消并重建 key。取消不会触及 vault、来源数据或 rotate/revoke 的停用状态。
8. CLI 只把一次性非秘密 loopback 地址交给浏览器启动器，由内存 HTTP redirect 传递授权 URL，
   PKCE state/verifier/code 不进入 argv、文件或终端输出。准确 callback 从隐藏输入读取。
   master IPC proof 和应用层 HTTP/IPC body 用清零缓冲，错误不转述授权响应正文或 JSON 输入。
   reqwest/TLS/serde 的内部暂存不提供全进程内存擦除保证。
9. 断开先落盘 `pending_revoke`，目标失败仍停用；确切 revoke/gone 后先记清理状态，再删除精确
   token family，最后记 revoked。任一步中断都可继续，始终不清来源账本、投影或游标。
   原 PAT / 专用 reader 入口硬停，Product 数据 pull 未接通，没有自动降级业务请求。

## 11. 已知限制与延后项

- **无第三方安全审计**；不要把当前状态当作生产级安全认证。
- iOS / Android 不在 2.0.0 GA 范围；没有移动端运行时或后台推送扩展。
- Web 屏幕阅读器、Linux Orca/AT-SPI、macOS VoiceOver 与 Windows Narrator 的实机无障碍走查未执行：
  `Deferred`，清单见 [docs/ACCESSIBILITY_CHECKLIST.md](ACCESSIBILITY_CHECKLIST.md)。
- 可复现构建、SBOM 与透明度日志尚未落地，属计划 Task 5.4 范围。
- 全部设备丢失后的云端应急恢复已移除；恢复只靠事先 `glit export` 的本地 ZIP。群 Welcome
  在设备间尚未全程走 DirectIp，当前由本地 CLI 交接。
- Product token 吊销保证逻辑行事务删除、`secure_delete` 与 WAL checkpoint，并验证明文不留在 home；
  SQLite 主文件 unused page 仍可能保留旧 sealed JSON 字节。本版本不声称物理介质级密文擦除，
  远端产品 generation 吊销仍是最终权限边界。

## 12. 报告安全问题

请通过仓库维护者的私密渠道报告，不要在公开 issue 中粘贴真实令牌、记忆正文或设备标识。
报告时请附：受影响版本（`2.0.0-alpha.1` 起的 git commit）、复现步骤、期望与实际行为、
以及是否涉及 `ROOT`/`OPERATOR` 绕过。我们会在确认后同步修复与测试。
