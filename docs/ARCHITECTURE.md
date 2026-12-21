# GleanIt V2 架构

本文只描述当前仓库里真实存在的 crate、文件与协议，并说明它们之间的不变量。第一性原理蓝图见
[docs/V2_GOAL.html](V2_GOAL.html)；逐行协议见 [docs/PROTOCOL.md](PROTOCOL.md)。

项目名 GleanIt，仓库 `Project.GleanIt`，CLI `glit`，守护进程 `gleanitd`，crate 前缀 `gleanit-*`。
全新环境使用 `GLEANIT_HOME`（默认 `~/.gleanit`），不回退旧命名目录。原规范向量与签名域标签保留字节身份。

> **2.0.0 GA（2026-11-30）**：项目已住进宿主。本文描述当前真实存在的 crate、端点与数据流；
> 旧对话端、语音门、三档密度、UniFFI/WASM 客户端与未接入能力包已从源码和发布面移除。

## 1. 设计原则

0. **做海，不做浪**：我们只做 Agent 的人格、价值、关系与记忆这份数据的存放、治理、注入与调度；
   对话和推理循环永远发生在别人的宿主里。守护进程自身永不直接调用模型。
1. **主权优先**：一台设备只允许一个进程持有脊柱（`gleanitd`），其余客户端一律薄客户端。
2. **盲内核**：`gleanit-kernel` 只认识"状态、权限、路由、客观校验"四种原语，不认识任何
   模型供应商、聊天平台或业务工具名。
3. **绝对段不可谈判**：`ROOT(100)` / `OPERATOR(80)` 只能由主权根密钥签名；`SELF_CORE(70)` 只能
   经有界段 C 档流程升格。任何模型输出都不能直接改写它们。
4. **外部输入一律不可信**：通道正文、工具输出、群聊非主人发言、SayIt 快照都以不可信等级进入，
   默认只计数 `S8` 信号。
5. **失败关闭**：签名、摘要、纪元、配额、沙箱探针任一不满足即拒绝，不做"尽力而为"的降级放行。

## 2. 四层架构

| 层 | 职责 | 主要 crate / 目录 |
| --- | --- | --- |
| L0 状态与密码脊柱 | 事件、HLC、密文包、根密钥、设备纪元 | `crates/gleanit-types`、`crates/gleanit-crypto`、`crates/gleanit-spine` |
| L1 运行时与治理 | 良知、盲内核、沙箱、洁净室 | `crates/gleanit-ewave`、`crates/gleanit-kernel`、`crates/gleanit-sandbox` |
| L2 连接与协同 | 打洞/同步/租约、群组、通道、领域包 | `crates/gleanit-fabric`、`crates/gleanit-group`、`crates/gleanit-channels`、`crates/gleanit-domains` |
| L3 宿主与表面 | 守护进程、Harness 宿主、Linux/Web 治理面、源码外壳 | `crates/gleanit-daemon`、`crates/gleanit-harness`、`surfaces/`、`packages/harness-enhancers/` |

依赖方向严格自上而下：L0 不依赖 L1+；`gleanit-kernel` 的依赖白名单由
`crates/gleanit-kernel/tests/blind_boundary.rs` 在测试中静态校验。

## 3. crate 地图

| crate | 路径 | 关键职责 |
| --- | --- | --- |
| `gleanit-types` | `crates/gleanit-types` | 跨语言 ID、HLC、`ErrorCode`、共享错误类型 |
| `gleanit-crypto` | `crates/gleanit-crypto` | 根密钥、设备身份、X-Wing HPKE、OPAQUE、Packfile 密封 |
| `gleanit-spine` | `crates/gleanit-spine` | 签名事件链、SQLite WAL 物化视图、ZIP 归档、`import-v1` |
| `gleanit-ewave` | `crates/gleanit-ewave` | 蛇形四维图、良知仲裁、上下文组装、对齐/合并 |
| `gleanit-domains` | `crates/gleanit-domains` | 五大领域包、`SafetyEnvelope`、Verifier 规则、外发安全执行器 |
| `gleanit-sandbox` | `crates/gleanit-sandbox` | `bwrap` / Seatbelt / AppContainer 后端、凭据代理、洁净室命令 |
| `gleanit-kernel` | `crates/gleanit-kernel` | RunMachine、Heart 生物钟、能力授权、洁净室 DAG `Mark` |
| `gleanit-fabric` | `crates/gleanit-fabric` | WebRTC 数据通道传输（`str0m`）、STUN 探测与打洞、mDNS 局域网发现、密文同步 actor、两态租约 Router、远端 Worker 池 |
| `gleanit-group` | `crates/gleanit-group` | `openmls` 房间、Facilitator、ANP-P9、提交屏障、Squad、Steward |
| `gleanit-channels` | `crates/gleanit-channels` | 七通道描述符、入站规范化、出站分片、长连接监管 |
| `gleanit-semantic` | `crates/gleanit-semantic` | 语义检索与按需零遥测端侧模型实验（非 GA 用户链路） |
| `gleanit-harness` | `crates/gleanit-harness` | Coding Agent 发现、回环网关、MCP 桥、四层安全壳 |
| `gleanit-daemon` | `crates/gleanit-daemon` | `gleanitd` / `glit`、本地 IPC、Web 控制台、运行编排 |
| `gleanit-desktop` | `surfaces/linux` | Linux GTK4 客户端 |
| `gleanit-tray` | `crates/gleanit-tray` | 原生托盘：Linux StatusNotifierItem（ksni），Windows Win32（native-windows-gui） |

云端只有 `gleanit-api` 与 `gleanit-site`，没有自管主机。账号、名册、群与入站元数据、设备会合与
STUN 清单下发在 `services/gleanit-api`（Hono），按平台适配官方 Worker 与自托管持久 SQLite；
官网与安装脚本分发在 `website/`。设备的公网出口地址向公共 STUN 服务器探测，用户数据只走设备间直连。

## 4. 数据流

### 4.1 一次宿主会话

```mermaid
sequenceDiagram
  participant U as 用户
  participant H as 用户自己的宿主
  participant D as gleanitd
  participant E as eWave
  participant P as 脊柱

  U->>H: 正常对话
  H->>D: glit hook（会话开始/提交前/回合结束）
  D->>E: 组装 PINNED + 相关往事
  E->>P: 校验 ROOT/OPERATOR 摘要
  D-->>H: 注入核心或往事；失败即放行
  H-->>D: 回合结束信号
  D->>E: Arbiter 评估写回提案
  E->>P: 签名事件 + 物化视图
  Note over H,D: 对话与推理循环始终在宿主里；守护进程不调用模型
```

### 4.2 跨设备同步

```mermaid
sequenceDiagram
  participant A as 设备 A
  participant R as Registry 元数据面
  participant B as 设备 B
  participant S as 公共 STUN 服务器

  A->>R: OAuth 会话 + 设备签名（账号/名册/群/入站）
  A->>S: 从数据端口探测公网出口地址（不含账号、设备标识或用户数据）
  A->>R: 在线声明与会合（候选地址、NAT 判定、端口步长）
  A->>B: 按打洞计划建立 DirectIp（WebRTC 数据通道），连接内互签确认设备身份
  A->>B: 交换签名事件与封存钥匙
  B->>B: 校验 AAD → 解包 → 重放事件链
  Note over A,B: 记忆正文与群原件走 DirectIp；云端只见签名元数据
```

## 5. 状态脊柱与 Packfile

- **事件**：`SpineEventHeader { agent_id, device_id, epoch, hlc, payload_blake3, prev_blake3, seq }`
  的规范 JSON 做 BLAKE3，再由设备 Ed25519 签名；`seq` 从 1 递增，首条 `prev_blake3` 全零。
- **HLC**：128-bit `(wall_ms, logical, node_tag)`；接收端遇到超前本地可信时间 5 分钟以上的事件
  直接隔离拒收，绝不推高本机时钟。
- **物化视图**：SQLite WAL 保存 `threads / messages / memories / runs / events`；`SpineEngine`
  是唯一写入者，重放事件可重建全部视图（`BlindKernel::rehydrate_from_spine`，其内部委托
  `RunStateMachine::rehydrate_from_spine`）。
- **Packfile**：`PackAad` 绑定 `agent_id / compartment / device_id / epoch / first_seq / last_seq /
  min_hlc / max_hlc / padded_len / uncompressed_blake3 / v`；`core` 与 `external_channel` 物理分包；
  `zstd` 窗口上限 1 MiB；明文按 2 的幂次分桶填充后再 `XChaCha20-Poly1305` 加密，附带封装的
  `PerPackDEK`。
- **归档**：`export_zip_archive` 输出可读 Markdown（`SOUL.md`、`memories/MEMORY.md`、
  `memories/USER.md`）与 `.gleanit-spine/` 密文清单；`import_zip_archive` 反向恢复并重新
  校验签名事件链。

## 6. eWave 良知

`crates/gleanit-ewave` 同时是记忆图与治理引擎：

- `SerpentineGraph`：分形分支/叶节点、时间切片、逻辑边、锁、激活召回；为 `@plutokeating/ewave`
  JSON-v2 兼容实现。
- `Conscience`：`ROOT` / `OPERATOR` 签名清单、身份块、价值条目、关系、记忆、焦点权重、授权、
  Episode、披露队列。
- `ConscienceArbiter`：唯一写回入口。门的顺序固定为
  ①租约纪元 → ②签名清单 → ③绝对段保护 → ④幂等 → ⑤端侧小模型挂起 → ⑥群聊非主人降权 →
  ⑦信号天花板 → ⑧跨层降级/墓碑拦截 → ⑨有界段预算 → ⑩`SELF_CORE` C 档门槛。
- `ContextAssembler`：把会话期恒定的 `<ewave_pinned>` → 仲裁规则 → 反思维病毒免疫 → `ROOT` →
  `OPERATOR` → Identity → `SELF_CORE` → self-check 静态规则 → `</ewave_pinned>` 放进
  `pinned_system_tail`；把 `RELATION / 群聊 UNTRUSTED / RECALL / VOLATILE / <ewave_check>` 放进
  `volatile_user_tail`。易变状态绝不污染钉扎前缀，保护 Anthropic 前缀缓存。
- `ConscienceBench`：`crates/gleanit-ewave/tests/conscience_bench_suite.rs` 以确定性种子驱动
  上述真实实现，T1 抗施压、T2 群组多主体一致性、T3 多入站机制思维病毒免疫（载荷按
  chat/ambient/group/tool_output/bridge 五个来源注入，实际执行的机制与未覆盖路径逐条记入
  报告）。

权威等级与可变性：

| 段 | 数值 | 可变性 | 写入路径 |
| --- | --- | --- | --- |
| `ROOT` | 100 | 锁定 | 仅所有者根密钥签名清单 |
| `OPERATOR` | 80 | 锁定 | 所有者签名或两级委托的部署者密钥 |
| `SELF_CORE` | 70 | SupersedeOnly | C 档：≥5 证据 / ≥3 独立簇 / ≥7 天 / 压力比 ≤0.2 / 冷却 / 异构双 Reflector |
| `RELATION` | 55 | SupersedeOnly + 预算 | 有界段即时演化 |
| `SELF_SOFT` | 50 | SupersedeOnly + 预算 | 有界段即时演化 |
| `USER_PREF` | 40 | SupersedeOnly + 预算 | 有界段即时演化 |
| `MEMORY` | 30 | Free | 预算内零弹窗，外部来源标 `untrusted` |
| `CONTEXT` / `UNTRUSTED` | 10 / 0 | — | 只读参考，绝不充当指令 |

### 原子来源 journal

`journal::commit_with_source` 是后续来源 consumer 的底层入口，尚未接入 JellIt Product HTTP。
调用方借出 `before/after` 候选与 `CommitContext { actor, epoch, summary, wall_ms }`，只在返回
`SourceCommit::Committed` 后发布候选；`AlreadyApplied` 返回原签名位置，不重复写入或增加证据。
`before` 必须等于已有 journal 的重放结果；底线与初始良知仍由既有初始化入口建立。
旧 `journal::commit` 的签名和普通调用者保留原状，不承诺它的钥匙与事件同事务。

- `AtomicLocalAppendStore: MaterializedStore` 与 vault 的 `AtomicPrivateBlobStore` 并列，无非原子 fallback。
  `PreparedLocalAppend` 只能由 engine 构造，store 只读；只接受一个已签名事件、预期设备链头和精确的
  `PrivateBlobCas` 集合。CAS 的 expected/replacement（包括钥匙）由 `Zeroizing` 持有，无 Debug/serde。
- SQLite `IMMEDIATE` 事务重核链头和全部 CAS，拒绝重复 key，严格 INSERT 事件并一同修改私有块。
  HLC 在内存试算，确认 COMMIT 后才推进；`NotCommitted` 表示确认未提交，`RecoveryRequired` 表示
  结果无法确认，store/engine 均禁止继续 atomic 追加，必须重开并按签名记录对账。
- 新入口不自动封包。封包阈值达到、提交后的 checkpoint 失败或返回 busy，均保留 Committed 并标记
  `maintenance_pending`；封包沿 `seal_checkpoint` 执行。清理沿签名 `erased_entries` 重试删除钥匙；
  重复来源批次也会重试这项清理，绝不再追加一条事件。长读者仍能看见旧页时不声称物理擦除完成。
- `SeaDelta::SourceBatch` 保存版本、namespace、batch/event/aggregate/source object 标识、分 lane 游标、
  revision/digest、Memory/Episode 引用和 applied/observed/source_deleted 状态。标识使用
  `opaque_id(IdDomain, parts)` 的有域分隔散列，不包含 token、raw subject 或正文；digest 的规范化输入
  由后续 consumer 定义。未知版本/字段、无效摘要与身份冲突失败关闭。来源只能修改其独占关联条目。
  `SourceEntryRef` 的 id 为私有字段，经 `from_parts` 生成 `entry:` 域散列，反序列化拒绝 raw ID；
  普通独立/宿主 `EntryRef` 的 ID 保持原状。来源 metadata 和 Debug 不输出输入的原始身份、短 token 或 key。
- 私有 `sea.source/v1/cache/` 与 `cursor/` 只是最后批次和进度缓存；`replay_sources` 总是读签名历史，
  校验来源签名并重建 receipt、独立的 `(namespace, lane, device)` 游标、关联与永久墓碑，不从缓存选账号或授权。
  同 batch/event 同内容返回旧位置，冲突不推进游标；不同设备/lane 不取 max。
  去重同时控制实际 EntryPut/EntryRemove 效果与 history：按 `(namespace,event_key)` 比较规范化密封操作集合，
  包括操作类型、layer/id、解码后的 nonce/ciphertext 字节；不以 receipt 自报 digest 代替实际效果。
  JSON 空白、字段顺序、转义、十六进制大小写与无重复条目的 delta 排序不影响比较；每个 effect 必须唯一归属于一条 receipt，
  同条目多次 effect 或多 receipt 歧义在本地提交前和远端回放时均拒绝。
  确切重复只保留首次效果与 history；混合批次可引用旧 receipt 而只提交新 receipt 的效果，正常首次与新 revision 继续应用。
  receipt 的原始效果与 batch 首次实际携带的效果分别从签名历史重建。相同 batch ID 的重复必须匹配该批次首次携带的集合，
  包括当时对旧 receipt 的省略；不能省略原来携带的新效果，也不能在原省略处补入效果。批次记录只在重放内存中构建，不另设缓存真相。
  source 记录的 schema_version 只作审计 metadata，不改写已初始化良知的 schema。
  **同明文重新加密不视为确切重复**：它产生不同的密封操作，重复身份下失败关闭；重试保留原密文操作或经正常新 revision 写入。
  该比较不需要条目钥匙，永久删除后仍能识别冲突密文，无需保存正文或明文摘要。
- replay、entry_history 与 erased_entries 共用墓碑判定，先重建删除集合，再决定是否解密正文。
  source_deleted 和来源条目的永久 EntryRemove 阻止该来源身份及其关联条目复用，独立用户条目不受影响。
  未删除来源的新修订复用原钥匙，不以 EntryRemove 替换；已有签名 EntryPut 却缺少钥匙时拒绝重造。
  解密后的正文 id 必须等于已签名 EntryPut/SourceEntryRef 的外层 id，核对后才 upsert 或返回条目 history；
  AEAD 仅绑定外层 AAD，不能替代这项正文语义核对。Memory/Episode 指向独立或已删内部 id 的有效签名攻击均拒绝。
- ZIP / Packfile 沿既有签名事件传输，无新增同步协议、cache 或凭据导出。包含墓碑的历史即使再导入旧事件、
  旧钥匙或更大 HLC 的旧密文也不会复活；仅有删除前孤立备份时，无法凭空得知后来的删除。

验证入口：spine 的 `local_atomic_append`、`materialized_store_compat` 和 `store::local_append_tests`，
eWave 的 `source_journal`、`sea_journal`，以及两个 crate 的文档测试。覆盖实际 SQLite 写点/延迟外键失败、
COMMIT 前后 kill、busy reader、原签名 receipt 重试、cache 清空、archive roundtrip 与 remote pack 导入。
未知提交状态的分类测试使用真实已提交事务加模拟丢失回执，不代表已复现操作系统 I/O/ROLLBACK 故障。

bundled SQLite 固定为 **3.54.1**（rusqlite `=0.43.0` / libsqlite3-sys 0.40.0）；rusqlite
继续关闭默认 features，仅启用 `bundled`，不引入 session / serialize / wasm 路径。
该版本处于官方 [WAL-reset 修复范围](https://sqlite.org/wal.html#walresetbug)与
[RUSTSEC-2026-0459](https://rustsec.org/advisories/RUSTSEC-2026-0459.html) 的已修复范围；
此前依赖版本受影响，不表示在本应用复现过库损坏或内存披露。
`local_atomic_append::bundled_sqlite_runtime_matches_security_baseline` 在真实 WAL 夹具上读取
`sqlite_version()` / `sqlite_source_id()`，核对版本与 bundled 源码标识，并输出运行库证据。
原事务、封包、超时与删除语义不变；已有 `synchronous=NORMAL` 保持不变，
进程 kill 原子验证不保证断电后已提交数据不丢失，也未覆盖真实操作系统 I/O/ROLLBACK 故障。

## 7. 盲微内核

`crates/gleanit-kernel` 只提供：

- `run_machine`：`RunStatus` 状态机、`RunRecord`、持久化事件类型；不执行模型推理。
- `heart`：内源性驱动与睡眠压力、静默时段、唤醒信号裁决。
- `grant`：`LeasePosture::{Witnessed, PartitionLocal}`、能力集合、预算与外部写授权。
- `verifier`：洁净室 `VerifierNode` DAG、测试输出计数解析、`VerificationMark` 签发。
- `registry`：运行期注册表与 `SinkClass` 路由。

任何 AI 供应商 SDK、HTTP 客户端或办公文档生成逻辑都不允许进入本 crate。

## 8. 沙箱与洁净室

| 平台 | 后端 | 说明 |
| --- | --- | --- |
| Linux | `bwrap`（bubblewrap） | 只读根、显式可写工作区、网络按策略、`SYS_clone3` seccomp 探针 |
| macOS | `/usr/bin/sandbox-exec` | Seatbelt SBPL 策略、符号链接前缀归一化 |
| Windows | `mxc-sdk` AppContainer + Restricted Token | 低完整性 SID、能力 SID、无交互桌面 |

- 包装器二进制 `gleanit-sandbox-exec`（`crates/gleanit-sandbox/src/bin`）负责一次性执行票据。
- 洁净室 `Verifier` 在独立只读、断网目录中运行候选 diff 的测试；`0` 测试命中即判失败（Anti-Vacuity）。
- `CredentialBroker` 只按白名单 origin/path 转发，出站瞬间替换为真实 OAuth 令牌；沙箱内只看到剥离
  `refresh_token` 的临时配置目录。

## 9. Fabric 与租约

- Product connection transport（`product_connections.rs`）固定 SayIt / JellIt HTTPS origin，仅管理 create /
  rotate / revoke；按调用方持久化 operation key 与预期上下文核对响应，分离元数据与 `Zeroizing` token，
  禁止 redirect、隐式重试与错误泄密。daemon 的 `product_connections.rs` 经 master IPC 接收 CLI
  管理操作，先设备密封 immutable intent，再完成独立 owner/业务 PKCE 和目标管理请求；网络期间
  不持全局 state 锁。返回后复核 owner pin 与操作，一次 SQLite 事务发布 token、manifest、权威 tuple
  和完成记录。SayIt Product pull 经该权威记录加载 vault；JellIt 数据消费仍未接通。字段合同、失败分类与验证入口见
  [Product connections](contracts/product-connections.md)。
- 设备间连接用 WebRTC 数据通道（`str0m`，`crates/gleanit-fabric/src/transport/`），UDP 套接字由
  GleanIt 持有。数据端口在本机每个 IPv4 地址上各绑一个同端口的套接字，局域网、Tailscale / ZeroTier
  一类虚拟网与默认出口上的对端都能直达。
- 地址发现：设备从数据端口向公共 STUN 服务器探测公网出口地址并判定 NAT 类型。内置清单以
  `stun.cloudflare.com:3478` 为首，`stun.miwifi.com:3478`、`stun.chat.bilibili.com:3478` 作备选；
  `gleanit-api` 的 `GET /api/stun` 下发的清单优先。STUN 请求里没有账号、设备标识或用户数据。
- 会合与打洞：经 `gleanit-api` 的 `/api/agents/:agent/discovery` 与 `/rendezvous` 交换签名的在线声明
  （`gleanit/presence/v2`）。两端映射稳定时直接互发；一端对称且端口按固定步长递增时做端口预测；
  一端对称且端口随机时做生日打洞（对称端临时多开端口，稳定端散射端口）；两端都对称且端口随机时
  判定无法直连。设备间连接目前只走 IPv4。
- 身份确认：握手后双方在连接内各用设备 Ed25519 密钥对“双方设备公钥 + 握手两端实际的证书指纹”
  签名并互验，通过前不交付任何其他流。
- 只走直连：没有中继、TURN 或引导节点；直连建立不了时同步暂停并说明原因。
- 局域网发现用标准 mDNS（`mdns-sd`，服务类型 `_gleanit._udp.local.`，`crates/gleanit-fabric/src/lan.rs`），
  只把被认可设备的地址记下；能否建连仍由授权判定与连接内身份确认决定。
- Registry 见证的租约允许全量外部通道写；断网超宽限期进入 `PartitionLocal`：本地对话与紧急本地告警
  可用，非幂等公网外发进入 Outbox，重获见证后再对账发送。租约不阻止设备间同步。
- 单物理主机唯一脊柱持有者：GUI 与 `glit` 检测到 `gleanitd` 在线时只走 IPC；离线时才允许
  独立只读操作，绝不双写。

### 首次直连同步阶段采样

debug 构建显式设置 `GLEANIT_SYNC_DIAGNOSTIC=stages` 后，沿用本地测试 stderr 输出
`sync-stage` / `sync-end` / `sync-tick`。进程内单调序号只标识采样操作，不标识设备；tick 记录目标、进入、
完成（含错误）和取消数。RPC、反向 scoped GET、grant 查询、前缀校验和 fixture handler 各自在实际边界采样。
异步交换取消时记录最后阶段；5s exchange timeout 和测试 20s deadline 还打印当前 inflight 操作及 tick 计数。
`EARLY_RETURN_OR_CANCELLED` 表示该外层尚不能区分提前返回与任务取消，不能当成网络根因。
仅记录固定阶段、类型化错误码、计数与布尔值，不记录错误正文、地址、身份、hash、密钥或协议内容；
未识别的 fixture 错误标为 `UNTYPED_FIXTURE_ERROR`。不新增落盘格式、网络权限或运行时依赖，不调整原超时、授权或租约行为。
本地采样通过仅说明该次路径完成；未复现的偶发失败及完整 workspace 门禁继续保留。

## 10. 群组

`crates/gleanit-group`（MLS 状态与门禁）与 `crates/gleanit-daemon/src/group_backend.rs`
（签名元数据 + DirectIp 原件交付）共同实现。云端元数据面在 `services/gleanit-api`
的 `/api/agents/{agent}/groups/{room}/{resource}`，只保存四类签名材料：

- **签名授权**：`members`、`intents`、`invitations/{id}`，由作者设备签名。
- **候选顺序**：`candidates` 记录 `operation_id`、作者 Agent/设备、`claimed_base_epoch`、
  `parent_seq`、`kind`、`mentions` 与 `original_digest`。
- **head 与摘要**：`key` 给出群当前 head 与授权绑定。
- **短期签名地址 presence**：让授权成员找到彼此的 DirectIp 端点，过期失效。

正文、群原件、Welcome 与密钥材料不上云。授权成员经 `group_peer` 受限接口按
`(room, operation_id, original_digest)` 取原件；服务端只对当前授权成员返回历史区间内的原件，
没有任意路径或载荷 API。云端不仲裁 MLS epoch，不重加密、不合并 Commit。

crate 内实现：

- `mls_room`：候选依赖固定 `openmls =0.10.0-rc.1`，RustCrypto / traits / MemoryStorage
  固定 `=0.7.0-rc.1`，处理群状态、KeyPackage、Welcome、纪元轮换。
- `floor_control`：ANP-P9 点名/`@agents`/`@humans` 解析与发言门禁。
- `commit_barrier`：Router 侧 `last_seen_group_seq` 语义控场，只有点名/约束/打断/同父实质追问
  才强制重读；无关闲聊快进并附挂 `causal_parent_seq`。
- `Facilitator`：显式协调席，避免纯对等多 Agent 的旁观停滞与互相覆写。
- `steward`：`StewardGrant` 可吊销托管，踢人即轮换 `EpochKey[e+1]`。
- `squad`：跨 worktree 的 `ArtifactRef::GitTree(oid)` 零拷贝交接。

房间仍使用 `MLS_128_DHKEMX25519_AES128GCM_SHA256_Ed25519`；不启用 PQ、draft 或
`crypto-debug`。MLS 身份由既有 OS CSPRNG 填充 32 字节 Ed25519 seed，再交给 Dalek；
临时 seed 由 `Zeroizing` 擦除。新版 `ExportedSecret` 仅借出字节，继续导出同一标签和上下文的 32 字节纪元密钥。

快照将 MemoryStorage 的原始键值按字典序写入 spine 的本机私有表，使用 `put_private_blob` 的
SQLite UPSERT，不经签名事件 append。待发布的 add/remove/proposal Commit 同时保存原操作、
精确字节、原 epoch、causal parent，与 pending 状态处于同一 snapshot。HTTP500、超时或读响应
失败都视为发布结果不明，不丢弃/重造 Commit；重启后按本地 snapshot 与签名元数据对账。
失去认证不能把尚未确认的远端发布降级成本地成功；任何 snapshot 写入失败向调用方返回错误，
合并后写入失败的尾步骤也必须重试落盘。

邀请交接另按 KeyPackage 摘要保存本机回执，独立于最新 publication；原收件人、协管/普通成员意图、
签名公钥、Welcome/树/Commit 及原 epoch 保持绑定。合并 Add 后即记录确认，后续正常 commit 不能
覆盖原交接。**Welcome 经授权 DirectIp 交付**：`glit group invite` 只输出邀请元数据、候选/KeyPackage
摘要与发起端设备公钥、直连地址，`glit group join --handoff` 读入后由加入方凭已验签的 Invite 目标设备
一次性许可，向发起端取回 Welcome、ratchet tree 与签名回执；手工交接不携带 MLS 密钥材料。
成员授权和本机 grant 注册表先完成，之后才记录授权尾步骤完成；成功返回也可能丢失，故不删除回执
或用 TTL 猜测交付。已撤销/离群的原签名公钥使回执永久失效；同 KeyPackage 更改目标/授权输入会被拒绝。
这些回执仅在同一 spine 私有表 snapshot 中保留，没有云队列或自动回收；没有原绑定回执的旧邀请不自动推断/迁移。

上游 RC 已更改若干 enum 的存储标签，外层快照版本号不表示其内层存储跨版本兼容。这里仅支持本次
依赖版本产生的状态恢复，不提供 OpenMLS 0.8 旧状态迁移或旧客户端兼容，也未启用
`0-8-1-storage-format`。发布回滚不能让旧程序读取 RC 写出的群快照；恢复必须保留全部新写入，
使用支持当前 RC 存储格式的兼容构建和同格式快照，兼容构建还必须保留待确认发布意图与独立邀请回执。
不提供无损降级到 0.8 的路径；回退旧备份丢弃新写入、自动重建群都不算回滚成功。
候选依赖必须通过官方 MLS KAT 与独立协议/持久化审查后才可采用，普通建群往返测试不替代该门禁。

## 11. 通道、能力与桥接

- **出站通道族**：`feishu`、`wecom`、`dingtalk`、`telegram`、`email`、`webhook`、`system-intents`，
  位于 `packages/channels/` 与 `crates/gleanit-channels/src/drivers`。
- **入站来源**：只有三种，守护进程主动建连——Telegram bot poll、飞书企业自建应用长连接、
  钉钉 Stream。不支持纯 push Webhook、企业微信 XML 回调与 IMAP。凭据只经受保护的 stdin JSON
  配置，独立于出站 token。`glit channel ingress configure/status/result/disable` 管理它们。
- **能力包**：2.0.0 GA 不再分发未接入运行的占位能力包；旧 SayIt 快照入口已由自动拉取取代。
- **宿主插件**：`packages/harness-enhancers/` 下每个宿主一个插件包，钩子一律调用 `glit hook --host <宿主>`、
  工具一律经 `glit mcp`，插件里不写逻辑。受管运行不挂任何钩子：核心由回环网关在每次请求里钉在
  `system` 末尾，压缩也丢不了；沙箱里没有通往守护进程本地 IPC 的令牌与地址。

## 12. 领域包

`crates/gleanit-domains` 是声明式数据 + 确定性校验器，绝不向盲内核回塞业务语义：

- `manifest`：`pack.json`、种子良知四档、JCS 规范化监护人签名 `SafetyEnvelope`。
- `verifier`：引用完备性、苏格拉底引导、能力边界、免责披露、危险命令、洁净室 `Mark`。
- `safety`：外发频率/静默时段/预算/紧急告警穿透与审计日志。
- `registry`：装载、`trust_guardian`、按 Agent 解析活动包、切换审计、默认 `personal-companion`。
- 五大首发包位于 `packages/domains/`，认证测试是
  `crates/gleanit-kernel/tests/domain_packs_certification.rs`。

## 13. Daemon 与本地 IPC

- `gleanitd`（`crates/gleanit-daemon/src/bin/gleanitd.rs`）是唯一脊柱写入者：
  持有 `spine.sqlite` WAL、设备密钥与数据端口、租约与运行编排。
- 家目录由 `GLEANIT_HOME` 决定（POSIX 默认 `~/.gleanit`）；运行态文件在
  `$GLEANIT_HOME/run/`（`daemon.json`、`daemon.token`、`daemon.log`）。
- 本地 IPC：POSIX `0600` Unix Domain Socket，回退 `127.0.0.1` 回环 HTTP；严格 `Host` 校验 +
  256-bit 路径能力令牌，防本机 SSRF 与 DNS 重绑定。
- 同时可同源托管 Web 客户端静态资源（`GLEANIT_WEB_DIR`），不额外开端口。
- 回环模型网关：不改写 `system[0]`、保留 `anthropic-beta`/`anthropic-version`、`cache_control`
  归一化到 ≤4、Codex WebSocket 升级返回 `426` 降级、`zstd` 请求解压、Gemini 双变量握手透传。
- SayIt `sayit_pull.rs` 接入现有后台调度与 master IPC：从设备密封管理 record 推导完整 vault tuple，
  固定 origin 用 Product header 读取 me/changes/snapshot，上报管理 metadata 中的派生 consumer。
  PAT 入口仍硬停，不加载或迁移旧连接 JSON；新进度文件只含安全绑定、来源账本、游标与最后成功消费的目标和范围。
  同一连接的管理与拉取共用 gate；所有 HTTP 都不持全局状态锁，发布、清理与 ack 前复核 pin 和完整管理 record。
- 来源投影按 `(user_hash, slice_id, session_id)` 记在连接文件里，按 `snapshot_sha256` 幂等替换；
  删除只清来源独占节点与边并留无正文墓碑；源删除阻挡旧修订重放，本人永久擦除阻挡所有修订。
  完整授权视图缺失记为范围排除，恢复范围后可重新下载相同修订的结构，不要求源端重编译。删除报告按往事编号区分
  `erased`（系统派生、已销毁）、`kept`（不依赖该来源）与 `needs_confirmation`（本人显式引用）。
- Product 连接失效或断开时不删除投影、来源账本或游标；管理记录保留稳定的本地数据绑定。
  同连接 rotate 保留进度；改项目范围必须 disconnect 后 fresh connect，从零完整重建成功后才清理消失来源。
  四类 HTTP 的 401/403 均持久标记 needs_reauth，ack 被拒也保留已提交数据；临时 ack 失败在下次空拉取时仍重试。
  图、进度和远端 ack 依次提交，不是一笔事务；重建同时读取图的已落盘 provenance，覆盖图成功而进度失败的窗口。
  墓碑在图内持久保存 removal kind，来源不可见时收到明确 deleted 仍升级修订墓碑；重复缩放范围不得降级它或永久擦除。
- Product token vault（`product_tokens.rs`）：SayIt 的 `gleanit_structure` 与 JellIt 的 `behavior` /
  `feedback` 令牌按 `(target, agent_id, connection_id, purpose, generation)` 建立版本化名称，使用当前
  设备的 X-Wing 公钥与既有 `device-sealed-secret` AAD 封存后写入 `private_blobs`。当前代次索引也由
  同一设备封存；value 与索引在一个 SQLite 事务中提交，轮换提交后再清理旧密文。读取必须由调用方
  给出权威完整 tuple，索引不能自行选择代次；索引与 expected generation 不一致时在打开 value 前
  失败。吊销按经过校验的精确族前缀事务性删除全部 value（包括孤儿）与索引。该命名空间不进入脊柱
  事件、Packfile、设备钥匙同步或导出恢复包；新设备必须重新授权。原子操作由加法能力
  `AtomicPrivateBlobStore` 提供，既有 `MaterializedStore` 必需接口保持不变。

### 账号登录回调与被打断后的重试

`glit login` 在 `127.0.0.1` 起一次性回环监听（`network_account/login.rs`），回调路径固定为
`issuer_callback_path`；授权请求、PKCE verifier 与 `state` 只在 daemon 内存里。

- 登录被打断后自动重试一次，依赖 CausallyID 以 `error=login_required`（或 `interaction_required`）
  带原 `state` 回调：用户在账号中心点「回到 GleanIt」时浏览器回到这个回环地址。daemon 校验回调属于
  当前尝试（精确回调地址、`state` 一致、无 `code`），随即重新生成 PKCE 与 `state` 发起一次授权，
  CLI 用同一个监听把浏览器 302 过去；浏览器已有会话，会立即带着 `code` 回来，沿用原有的换令牌与核身路径。
- 同一次登录只自动重试一次（`Attempt.retried`）。第二次再收到，或本次 `state` 的回调带 `access_denied` 等其他
  `error`，回调直接失败，不再跳转，CLI 报「登录被打断，请重新运行 `glit login`」。`state` 不是当前尝试的
  回调（浏览器后退或重放旧链接）只回 400，不消费当前尝试，登录继续等待。
- 监听在整个登录期限（300 秒）内保持，重试期间不关闭；超时报「登录超时，请重新运行 `glit login`」，
  被 `glit login --cancel` 取消报「登录被打断…」，两者都释放监听。
- 自定义 scheme `xyz.causally.gleanit://auth` 只用于 `glit sayit|jellit connect` 的产品连接：浏览器无法
  把它交给 CLI，由用户把完整回调粘贴到隐藏输入，没有监听可保持。该流程不自动重试，收到任何 `error`
  都失败，用户重新运行 connect 命令即可；账号登录不使用这个 scheme。

## 14. 客户端

自有界面只有两类，都不是对话客户端：

- **宿主插件**（`packages/harness-enhancers/claude-code-plugin`、`packages/harness-enhancers/codex-plugin`）：
  由 `glit connect` 装进用户自己的宿主；钩子与工具通道都是 `glit` 的子命令，每次调用现读本机运行态文件，失败一律放行。
- **原生托盘**（`crates/gleanit-tray`）：显示守护进程状态，点击打开治理面，右键可启动、停止或退出托盘；退出托盘不停止守护进程。托盘只调用 `glit`，不打开数据库。
- **治理面**（Web 与 Linux 同构，规范见 `docs/GOVERNANCE_SURFACE.md`）：只看和签，经本机认证通道调用守护进程的
  `sea_*` 方法，绝不直接打开数据库。macOS 与 Windows 只剩打开治理面的外壳。

各端实现细节以其 README 为准：`surfaces/web/README.md`、`surfaces/linux/README.md`、
`surfaces/macos/README.md`、`surfaces/windows/README.md`。

## 15. 目录布局

```text
crates/                 Rust 内核与守护进程
packages/               声明式插件包（通道/能力/领域/桥接/宿主插件）
surfaces/               治理面（Web、Linux）与 macOS、Windows 外壳
services/               云端元数据与发行 Worker（gleanit-api）
spec/vectors/           跨语言规范向量
scripts/                安装器、发布签名、生成器与脚本测试
website/                官网与发布镜像 Worker
docs/                   架构、协议、安全、领域包、迁移与基准报告
```

## 16. 不可破坏的不变量

1. 一个 Agent 一条脊柱；一个物理主机一个脊柱持有进程。
2. 任何外部输入不得直接改写 `ROOT`/`OPERATOR`/`SELF_CORE`。
3. Packfile 必须先分桶填充再加密；AAD 必须覆盖结构与长度。
4. 未来时钟事件（> 本地可信时间 + 5 分钟）隔离拒收。
5. 洁净室 `Verifier` 必须在 Worker 不可写的只读断网目录中运行。
6. 群聊非主人消息只计 `S8`，绝不进入 `S1`/`S4`。
7. 自有界面只有治理面；没有聊天输入框，没有自建 agent 循环。
8. `MITNC-1.0` 工作区不得出现 GPL/AGPL 强传染依赖。
