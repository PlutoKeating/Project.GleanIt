# GleanIt

**你的 Agent 的海：一份只属于你、跟着你的设备走的人格与记忆。**

GleanIt 不是聊天应用，也不是又一个 agent 框架。它把一个 Agent 的人格、价值、关系与记忆
存成一份带权威等级并签名的数据；在你已经在用的宿主（Claude Code、Codex、OpenCode 等）每次调用
模型之前把它送进去，调用之后把输出当作信号、经独立审查才写回。对话和推理循环永远是宿主的。
数据以单写者签名的 HLC 事件脊柱保存，端到端加密后才能离开设备，不托管给任何中心服务。

仓库名 `Project.GleanIt`，项目名 GleanIt，命令名 `glit`。运行时与 crate 使用 `gleanit-*`，
守护进程为 `gleanitd`，默认数据目录为 `~/.gleanit`（可用 `GLEANIT_HOME` 指定）。全新环境直接安装，不提供旧名称兼容入口。

逐场景的需求与现状以 [docs/USER_SCENARIOS.md](docs/USER_SCENARIOS.md) 为准；当前迁移状态与剩余动作是
[.opencode/plans/2026-12-08-group-migration-status.md](.opencode/plans/2026-12-08-group-migration-status.md)。

- 当前工作区版本：`2.3.0`（本轮仅发行 Linux x64 / arm64）

`2.2.1` 修复跨纪元封包导致第二台设备同步永久停在旧水位的问题，并让 `glit status`
的同步状态直接取自账号网络视图。`2.2.0` 完成默认账号 OAuth + Registry DirectIp 同步、
群签名元数据候选 + 成员 DirectIp 原件交付
（含 Welcome/ratchet 的授权 DirectIp 取回），以及 Telegram bot / 飞书企业自建 / 钉钉 Stream
三类原生入站；旧 Hub 账号、Pack、群定序、云恢复与 Webhook 拉取不再默认启用。
官方 `gleanit-runtime` 回环回调、`gleanit-api` onboarding 路由与 UDP 7842 QAD 已真实验证，
其中 QAD 服务端修复了反放大预算丢弃 CRYPTO 且不重传的问题。发行见
[GitHub v2.2.0](https://github.com/PlutoKeating/Project.GleanIt/releases/tag/v2.2.0)；当前状态与剩余项见
[群与入站迁移状态](.opencode/plans/2026-12-08-group-migration-status.md)和
[官方入口与 QAD 证据](docs/deploy/evidence/2026-12-08-official-oauth-login-and-api.md)。

2.2.0 面向全新安装：不提供 2.1.9 旧 Hub 的迁移路径，旧 Hub 服务与 `sync.quetzal` 入口已停用。
维护者本机开发环境的历史数据由一次性手工操作保留，不属于产品安装或升级合同；详见
[发版手册](docs/RELEASE.md#220-默认直连群签名候选与原生入站)。

本分支固定使用带逐连接选路补丁的 iroh 1.5.0；来源、校验与退出条件见 [依赖补丁说明](vendor/README.md)。

- 唯一终端简写：`glit`；其余二进制/服务/包名一律全拼 `gleanit-*`
- 许可证：核心与客户端 `Apache-2.0`；`hub/` 引导服 `AGPL-3.0-only`（见 [许可证](#许可证)）
- 已有自动化证据：`ConscienceBench` T1/T2/T3 认证报告
  [docs/bench/conscience-bench-2026-11-25.md](docs/bench/conscience-bench-2026-11-25.md)；召回评测基线
  [docs/bench/recall-eval-2026-11-28.md](docs/bench/recall-eval-2026-11-28.md)

> **诚实边界**：本 README 只描述仓库中可验证的代码与脚本。不做自己的对话客户端：iOS / Android 对话端已撤销，
> macOS 只剩打开治理面的外壳；Windows 提供完整运行时与安装器；本轮验证机暂停 VM，实机无障碍走查标记为
> `Deferred (VMs paused by owner)`，详见 [docs/ACCESSIBILITY_CHECKLIST.md](docs/ACCESSIBILITY_CHECKLIST.md)。

---

## 1. 它是什么

| 维度 | 设计选择 |
| --- | --- |
| 住在哪 | 用户已经在用的宿主里（目前 Claude Code、Codex、OpenCode 与 DeepSeek Harness）：经钩子、工具通道（MCP）、斜杠命令与状态栏挂上，任何失败都放行 |
| 送进去 | 会话开始送入他的核心（底线、部署约束、核心价值、性情、对你的了解），每次提交带上相关往事，压缩后重送 |
| 写回来 | 普通经历由后台反思自动沉淀；模型引用当前消息中与改动主题相关的原话作为证据时，可自动接替旧说法，不需要固定口令；来源未经本地验证的模型判断按低权威信息处理；物理抹除只执行你的明确授权或连接器明确传入的删除事件 |
| 记忆 | 单写者签名 HLC 事件脊柱 + SQLite WAL 物化视图；良知的每次变更是一条可重放的事件，条目正文各用一把钥匙封存，抹除即销毁钥匙 |
| 隐私 | 本机 `zstd` + 分桶填充 + `XChaCha20-Poly1305` 的 E2EE Packfile；账号、名册、群与入站只在云端保存签名元数据，记忆正文与原件经设备间 DirectIp 交付 |
| 良知 | `ROOT(100)` / `OPERATOR(80)` / `SELF_CORE(70)` 锁死；底线由你亲手签；有界段在预算内演化 |
| 运行时 | 盲微内核 + 无容器 OS 沙箱 + 洁净室 `Verifier`；守护进程自身不调用模型，不重造底层 Coding Agent |
| 组网 | `iroh 1.5` 打洞 + 设备间 DirectIp 直连同步；账号 OAuth 与名册走 Registry 元数据面；`gleanit-hub` bootstrap 只做中继、UDP 7842 QAD 与 health |
| 自有界面 | 治理面只看和签；原生托盘提供状态、打开治理面、启动/停止与退出 |

它**不是**：聊天应用、又一个 agent 框架、云端 RAG 记忆库，也不是一个把灵魂仓库同步到
Git 服务器的工具（V1 的 Git 灵魂仓库已彻底移除，见
[docs/MIGRATION_V1_TO_V2.md](docs/MIGRATION_V1_TO_V2.md)）。

## 2. 用起来

以下官网安装命令适用于 R2 发行路由与 Pages 一起切换之后；本地集成分支不改变线上服务。

```bash
curl -fsSL https://gleanit.plutokeating.beer/install | bash
glit doctor        # 逐个宿主核对：送核心、送往事、收信号、压缩后不丢
glit open          # 治理面：他、我、我们、往事、底线、宿主、设备、记录
glit login         # 用浏览器登录官方账号（第一次登录即注册）；自建时加 --origin/--issuer/--client-id/--bootstrap/--qad
glit export ./sea.zip   # 人能读的海 + 签名事件 + 口令封存的恢复包
glit import ./sea.zip   # 在新机器的空目录里原样恢复
glit pair start         # 生成签名邀请文件，交给新设备；新设备读指纹后由你完整核对
glit sayit connect --all-projects # 授权 SayIt Product 连接，后台按范围拉取结构记录
glit sayit pull          # 立即拉取；可用 --home DIR 指定已运行的 daemon，只输出计数摘要
glit channel ingress configure --config-stdin  # 配 Telegram bot / 飞书企业自建 / 钉钉 Stream 入站
glit bring ~/notes      # 把已有的笔记、对话导出与角色卡带进来；glit bring --undo <批次> 整批撤回
glit bring --watch ~/vault  # 让一个笔记目录一直流进来：改了接替、删了抹除
```

在宿主里说人话就行（也有 `/gleanit:remember`、`/gleanit:correct`、`/gleanit:hush`、
`/gleanit:forget`、`/gleanit:why`、`/gleanit:learned`、`/gleanit:off-record`、`/gleanit:delegate` 等命令）。

| 界面 | 实现 | 状态（本仓库） |
| --- | --- | --- |
| 宿主插件 | `packages/harness-enhancers/claude-code-plugin`、`packages/harness-enhancers/codex-plugin` | 已实现，由 `glit connect` 装入 |
| Web 治理面 | `surfaces/web`：TypeScript + 原生 DOM，由守护进程同源托管 | 已实现，含 vitest / Playwright |
| Linux 治理面 | `surfaces/linux`：`gtk4-rs` + 动态 `libadwaita-1` | 已实现，含无头冒烟 |
| macOS | `surfaces/macos`：SwiftUI 最小外壳（说明 + 打开 `glit open`） | 只剩外壳 |
| Windows | `surfaces/windows`：WinUI 3 最小外壳（说明 + 打开 `glit open`） | 外壳；完整运行时由 Velopack 安装器交付 |
| iOS / Android | — | 对话端已撤销；手机上的治理面与推送另行审批 |

## 3. 架构总览

```mermaid
flowchart TB
  subgraph Hosts["用户自己的宿主"]
    CC["Claude Code"]
    Codex["Codex"]
    OC["OpenCode"]
    DSH["DeepSeek Harness"]
  end

  subgraph Clients["治理面（只看和签）"]
    Web["Web 治理面 (TS)"]
    Linux["Linux 治理面 (GTK4/Adwaita)"]
  end

  subgraph Daemon["gleanitd（单主机唯一脊柱持有者）"]
    IPC["本地认证 IPC<br/>0600 UDS / 127.0.0.1 + 路径能力令牌"]
    GW["回环模型网关<br/>前缀缓存保护 / 凭据剥离"]
    Harness["HarnessHost<br/>纳管 OpenCode V2 等宿主"]
    Kernel["盲微内核<br/>RunMachine / Heart / Verifier"]
    Sandbox["无容器沙箱<br/>bwrap / Seatbelt / AppContainer"]
  end

  subgraph Core["状态与良知脊柱"]
    Spine["签名 HLC 事件脊柱<br/>SQLite WAL 物化视图"]
    Packs["E2EE Packfile<br/>zstd + 分桶 + AEAD"]
    Ewave["eWave 良知<br/>Arbiter / Assembler / Graph"]
    Domains["领域包<br/>SafetyEnvelope + Verifier"]
  end

  subgraph Fabric["协同与连接"]
    Hub["gleanit-hub bootstrap<br/>relay / UDP 7842 QAD / health"]
    Direct["设备间 DirectIp<br/>iroh 1.5 打洞 / 中继兜底"]
    Lease["两态围栏租约<br/>Registry 见证 / Partition-Local"]
    Group["openmls 群组<br/>签名元数据候选 / 原件 DirectIp"]
    Ingress["三路入站<br/>Telegram poll / 飞书长连接 / 钉钉 Stream"]
  end

  Hosts -- "钩子 / MCP（glit hook、glit mcp）" --> IPC
  Clients --> IPC
  IPC --> Kernel
  IPC --> Ewave
  Kernel --> Sandbox
  Kernel --> Spine
  Sandbox --> GW
  GW --> Harness
  Ewave --> Spine
  Spine --> Packs
  Domains --> Ewave
  Packs <--> Direct
  Direct <--> Hub
  Lease <--> Hub
  Group <--> Direct
  Group <--> Hub
  Ingress --> Group
```

四层划分、crate 映射、数据流与各子系统不变量见
[docs/ARCHITECTURE.md](docs/ARCHITECTURE.md)；线格式与端点见
[docs/PROTOCOL.md](docs/PROTOCOL.md)。

## 4. 安装

官方安装脚本（校验 `SHA256SUMS` 与 Ed25519 `SHA256SUMS.sig` 后才落盘）。安装结束后守护进程与原生托盘都已登记并启动，不需要再执行 `glit up`：

```bash
curl -fsSL https://gleanit.plutokeating.beer/install | bash
```

可选参数（完整列表见 `scripts/install.sh` 头部注释）：

```bash
curl -fsSL https://gleanit.plutokeating.beer/install | bash -s -- --prefix "$HOME/.local"
```

官方一行安装支持 Linux x64 / arm64。Windows x64 提供完整运行时、Velopack 安装器与便携 zip；安装器暂未启用 Authenticode，SmartScreen 可能提示。macOS 仍只有源码与最小治理外壳。

`2.2.0` 仅发布 Linux 双架构运行时（含内嵌 Web 治理资源），Windows/macOS 与独立配套包不参与本轮发行。
发行文件为 `gleanit-2.2.0-linux-{x64,arm64}.tar.gz`。旧发行原件与 tag 不重标；本次切换使用全新命名，
旧包从现行渠道撤回，新包、发行 reader 与 `/install` 在同一发布阶段切换。实际发布验收以 [发行说明](docs/RELEASE.md) 的证据为准。

从源码构建（Linux 需 GTK4 >= 4.14、libadwaita >= 1.9、xvfb）：

```bash
cargo build --workspace --release
cargo build -p gleanit-daemon --release   # gleanitd 与 glit
CGO_ENABLED=0 go build ./cmd/gleanit-hub  # 在 hub/ 目录
```

仓库中的候选安装脚本使用新发行端点；**端点上线并通过验收前不要替换线上 `/install`**。
候选脚本默认选 stable，仅在索引明确记录本架构无包时选 preview；`--channel preview` 直选预览，
`--version vX.Y.Z` 钉住版本，也允许显式降级。参数、接入限制和后端合同见 [发行说明](docs/RELEASE.md#linux-安装脚本的候选只读合同)。
验签、渠道选择、回滚、升级与卸载由 `scripts/tests/install_verify_sig.test.sh` 覆盖；签名工具是 `scripts/gen-sums.sh`。

### 2.0.0 的边界

- 2.1.0 安装范围是 Linux x64/arm64 CLI、Linux x64 桌面治理面、Windows x64 完整运行时与安装器、Web 治理面与 Linux x64/arm64 Hub。
- 四个宿主已接入，但验收深度不同：Claude Code 最完整，OpenCode 已真机跑通；Codex 首次需在宿主内信任钩子；DeepSeek Harness 的真实模型端到端需宿主登录后验收。
- 召回仍是词法/全文匹配；完全换一种说法可能找不回来。
- 群、通道、领域包是协议与审计底座，不是本次 GA 的完整用户产品。
- iOS/Android、手机治理面、语音、本机语义向量、macOS 安装包、全受众无障碍认证与第三方安全审计不在本次范围。Windows 安装器未做 Authenticode 签名；Windows 沙箱优先使用随包发布的 mxc-sdk ProcessContainer 辅助进程；旧外部启动器只作兼容回退。

## 5. `glit` 快速开始

```bash
glit up                 # 启动本机 gleanitd 并等待就绪
glit connect            # 把他接进本机的宿主（Claude Code、Codex、OpenCode、DeepSeek Harness）；--undo 撤下
glit doctor             # 按宿主体检：送核心、送往事、收信号、压缩后不丢
glit open               # 打开治理面（只有「看」和「签」）
glit status             # 守护进程 / 脊柱 / Heart / fabric 状态
glit agents             # 发现已安装的 Coding Agent（并行探测）
glit login              # 用浏览器登录官方账号（自建时加 --origin/--issuer/--client-id/--bootstrap/--qad）
glit reflect            # 让他现在就回想一次最近的相处
glit export ./backup.zip
glit import ./backup.zip
glit pair start         # 生成签名邀请文件，交给新设备
glit pair join --invitation FILE    # 新设备读取邀请文件并显示完整指纹
glit pair approve --fingerprint HEX # 已有设备完整核对指纹后批准
glit group list         # openmls 群协议底座（不是 GA 用户入口）
glit channel list       # 通道协议底座（不是 GA 用户入口）
glit channel ingress status   # 三路入站（Telegram / 飞书 / 钉钉）状态
glit domain list        # 五大领域包声明、校验与切换审计
glit sayit connect --all-projects # 授权 SayIt Product 连接（也可 --projects id,id）
```

全部子命令与参数以 `glit --help` 与 `crates/gleanit-daemon/src/bin/glit.rs` 为准；`glit up`
在守护进程已在线时会自动切换到本地 IPC 薄客户端，绝不重复打开 `spine.sqlite`。

### V1 迁移

```bash
glit import-v1 --soul-dir /path/to/v1-soul --db /path/to/v1-sessions.sqlite
```

单向、幂等、可重复执行；映射关系、导出/恢复与注意事项见
[docs/MIGRATION_V1_TO_V2.md](docs/MIGRATION_V1_TO_V2.md)。

## 6. 安全模型摘要

1. **主权根密钥**：`AccountRootKey` 签名 `ROOT`/`OPERATOR` 清单；每次上下文组装与提案提交
   前都做 BLAKE3 物理比对，篡改即 `CONSCIENCE_VIOLATION`。
2. **绝对段不可由模型改写**：任何触及 `ROOT(100)` / `OPERATOR(80)` 的 LLM 提案直接报错；
   `SELF_CORE(70)` 只能经多独立证据 + 冷却期 + 异构双 Reflector 的 C 档流程升格。
3. **本地攻击面收敛**：IPC 仅绑 `127.0.0.1`/UDS，`0600` 权限 + 256-bit 路径能力令牌 +
   Host 校验；外部网页无法凭 DNS 重绑定调用本地 RPC。
4. **凭据不进沙箱**：真实 OAuth `refresh_token` 由 `gleanitd` 托管，沙箱只拿到剥离后的
   临时配置目录；`CredentialBroker` 出站时才换上真令牌。
5. **记忆默认自动演化**：普通经历经后台反思自动沉淀；模型引用当前消息中与改动主题相关的逐字证据时，可让记住、纠正和不主动提自动生效，不需要固定口令。来源未经本地验证的模型判断按低权威信息处理；外部文本不能直接作为证据，只有通过当前消息与本地主题匹配的可逆变化才自动生效。物理抹除只执行你的明确授权或连接器明确传入的删除事件，并与当回合对话记录核对；对话里的改动最高只写到「关于我」，底线只能在治理面签。
6. **抹除是真删**：每个条目一把钥匙，抹除即销毁钥匙；本机库、预写日志、全文索引与检索索引里都不留正文。
7. **云端只见签名元数据**：账号、名册、群授权与入站元数据保存在 `services/gleanit-api`，
   Hub bootstrap 只做 relay / QAD / health，不存密文 Packfile、租约、群提交或 Webhook 队列；
   记忆正文、群原件与 Welcome 密钥材料不经云端存储。
8. **供应链**：`deny.toml` 硬阻断 GPL/AGPL 进入 `Apache-2.0` 工作区；发布产物经
   `scripts/gen-sums.sh` 生成 `SHA256SUMS` + Ed25519 签名；仓库零密钥、零真实个人数据。

完整威胁模型与边界见 [docs/SECURITY.md](docs/SECURITY.md)。

本地 SQLite 固定使用 `rusqlite =0.43.0`（关闭默认 features，启用 `bundled`），锁定
`libsqlite3-sys 0.40.0` / SQLite **3.54.1**，覆盖已知 WAL-reset 与 RUSTSEC-2026-0459 的修复范围。
`local_atomic_append` 测试读取实际 `sqlite_version()` / `sqlite_source_id()`，防止意外链接回旧运行库；
事务、删除规则与 `synchronous=NORMAL` 不变，版本检测不替代行为回归或断电耐久验证。

密码学依赖升级候选固定 Dalek 5.1 / Ed25519 3 / X25519 3 和 OpenMLS 0.10.0-rc.1，
保持既有经典 MLS suite、X-Wing 与签名线格式。官方 MLS 已知答案门禁由
`scripts/tests/openmls_kat.sh` 和 CI 独立执行；通过该门禁后仍需独立审查与发布验收。
群状态只验证同版本恢复，不迁移 OpenMLS 0.8 旧快照；
版本与回滚边界见 [架构](docs/ARCHITECTURE.md#10-群组)及 [安全模型](docs/SECURITY.md#9-供应链)。
云端只存群签名授权、候选顺序、head 与摘要、短期签名地址 presence；正文、Welcome 与树材料
不上云，由授权成员经 DirectIp 交换。云端不仲裁 MLS epoch。群 Commit 的未知发布结果通过
spine 私有表 snapshot 保留原 pending 与字节，不凭同设备身份或 HTTP 失败清理候选。
群邀请手工交接只传邀请元数据、候选/KeyPackage 摘要与发起端设备公钥、直连地址
（`glit group invite` 输出、`glit group join --handoff` 读入）；Welcome、ratchet tree 与授权回执
由加入方凭 Invite 目标设备的一次性许可经受限 DirectIp 取回并验证。授权回执独立保存，后续正常 epoch 不会覆盖未交付结果；
同 KeyPackage 只能恢复原收件人/授权意图，已撤销或离群的旧邀请不能重新授权。

本仓时间编解码固定使用 `time =0.3.55`，非 Windows 的安静时段使用
`jiff =1.1.0` 显式查询当前系统时区，Windows 使用原生 offset 查询；读取失败则停止本轮后台反思/探索。
维护者按 ADR-022 豁免依赖告警，等待官方发布，不维护未发布依赖补丁；
CI 的 Rust job 执行 licenses、bans、sources，advisories 不作为发布阻断项。风险记录见
[供应链](docs/SECURITY.md#9-供应链)。

## 7. 许可证

本项目采用严格物理隔离的双层许可：

- **`Apache-2.0`**（[LICENSE-APACHE](LICENSE-APACHE)）：`crates/`、`spec/`、`packages/`、
  `surfaces/`、`website/`、安装脚本与文档。
- **`AGPL-3.0-only`**（[LICENSE-AGPL](LICENSE-AGPL)）：仅 `hub/` 下的零算力零知识服务端
  `gleanit-hub`；可另行洽谈商业双许可。

向 `Apache-2.0` 工作区引入 `GPL-2.0*` / `GPL-3.0*` / `AGPL-3.0*` 强传染依赖会被
`cargo deny check licenses bans sources` 直接阻断。

## 8. 文档索引

| 文档 | 内容 |
| --- | --- |
| [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) | 四层架构、crate 地图、数据流、脊柱/Packfile、eWave、内核、沙箱、fabric、群组、通道、领域包、IPC、客户端 |
| [docs/PROTOCOL.md](docs/PROTOCOL.md) | 脊柱事件/HLC/Pack AAD、bootstrap relay/QAD、Registry 元数据与 DirectIp、群签名元数据、邀请配对、三路入站、错误码 |
| [docs/SECURITY.md](docs/SECURITY.md) | 威胁模型、沙箱边界、云端签名元数据边界、DirectIp、凭据代理、良知权威、供应链与密钥纪律 |
| [docs/DOMAIN_PACK_GUIDE.md](docs/DOMAIN_PACK_GUIDE.md) | 领域包 schema、监护人签名、`SafetyEnvelope`、Verifier 规则、编写与测试流程 |
| [docs/MIGRATION_V1_TO_V2.md](docs/MIGRATION_V1_TO_V2.md) | V1 移除项、`glit import-v1` 映射、导出/恢复、注意事项 |
| [docs/ACCESSIBILITY_CHECKLIST.md](docs/ACCESSIBILITY_CHECKLIST.md) | 五端无障碍检查清单与延后项 |
| [docs/RELEASE.md](docs/RELEASE.md) | 发版手册：tag/Secret、资产清单、验签、回滚、CI 矩阵与已知限制 |
| [docs/V2_GOAL.html](docs/V2_GOAL.html) | 第一性原理蓝图（不改动） |
| [docs/ORIGIN_GOAL.md](docs/ORIGIN_GOAL.md) | 目标用户人设与十个典型环境场景（项目的背景期待） |
| [docs/GOVERNANCE_SURFACE.md](docs/GOVERNANCE_SURFACE.md) | 治理面规范：用户来这里要什么、三栏版面、动作与状态、与守护进程的接口 |
| [docs/USER_SCENARIOS.md](docs/USER_SCENARIOS.md) | 用户场景与链路：34 类场景逐步写清原始需求、手边该有的控件与现状；与铁律冲突之处与依赖顺序 |
| [docs/bench/conscience-bench-2026-11-25.md](docs/bench/conscience-bench-2026-11-25.md) | `ConscienceBench` 认证报告 |
| [docs/bench/recall-eval-2026-11-28.md](docs/bench/recall-eval-2026-11-28.md) | 召回评测基线：按词匹配能带入什么、带不入什么 |

## 9. 验证门禁

提交前必须全部通过（Linux 主机；GTK 依赖见上文）：

```bash
cargo deny check licenses bans sources
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo test -p gleanit-daemon --features product-test-support --test sayit_pull --test sayit_structural_e2e --test product_connection_lifecycle
cargo test -p gleanit-fabric --features product-test-support --test sayit_read_contract
bash scripts/tests/docs_links.test.sh
```

官方 MLS KAT 是串行外部脚本，不嵌套在 Cargo 测试中；运行方式、固定来源、案例计数及
测试专用 feature 边界见 [向量门禁说明](crates/gleanit-group/tests/vectors/README.md)。

首次直连同步的本地阶段采样：在隔离测试环境设置 `GLEANIT_SYNC_DIAGNOSTIC=stages`，运行
`cargo test -p gleanit-daemon --test fabric_membership_and_shutdown graceful_shutdown_hands_lease_off_to_online_peer -- --exact --nocapture --test-threads=1`。
仅 debug 构建输出安全阶段与计数到测试 stderr，细节见 [Fabric 诊断边界](docs/ARCHITECTURE.md#首次直连同步阶段采样)。单次通过不替代完整 workspace 门禁。

Go Hub：

```bash
cd hub && CGO_ENABLED=0 go build ./cmd/gleanit-hub && go vet ./... && go test -race ./...
```

`ConscienceBench` 单独运行（默认零副作用；设置报告目录才会落盘）：

```bash
CONSCIENCE_BENCH_REPORT_DIR=docs/bench \
  cargo test -p gleanit-ewave --test conscience_bench_suite
```

召回评测（同样默认零副作用）：

```bash
RECALL_EVAL_REPORT_DIR=docs/bench \
  cargo test -p gleanit-ewave --test recall_eval -- --nocapture
```

GitHub Actions（`.github/workflows/ci.yml`）另在 macOS 构建外壳，并在 Windows 上编译守护进程、CLI 与沙箱包装器。
SayIt Product 拉取已接通 CLI、后台调度与 master IPC；JellIt Product 数据消费仍未接通。
底层 `journal::commit_with_source` 已提供一个签名来源批次、条目钥匙与本地 cache/cursor 的 SQLite 原子提交，
来源去重和永久删除由签名历史重建；旧 `journal::commit` 不具有这项联合事务保证。
新接口的 `maintenance_pending` 表示提交已成功但封包或 WAL 清理仍待做，不能据此重写同批事件。
来源条目 ID 使用不透明标识；重放核对正文 ID 与签名外层 ID，相同来源身份的冲突密封操作失败关闭，确切重复不增加正文效果或 history。
接口与故障边界见 [原子来源 journal](docs/ARCHITECTURE.md#原子来源-journal)。
SayIt 缩范围后再放宽，会重新下载仍有效的同修订结构；范围排除不能撤回已经观察到的源删除或本人永久擦除。
Product 接受测试的 loopback seam 只在显式 feature 集启用，CI 检查实跑计数；发布不得启用该 feature。

## 10. 参与开发

- 冷启动先读 `AGENTS.md`、`docs/ORIGIN_GOAL.md`、`docs/USER_SCENARIOS.md` 与当前执行计划
  `.opencode/plans/2026-11-28-quetzalcoatl-host-native-plan.md`；
- 提交信息使用中文说明真实工程意图，禁止 AI 署名 trailer；
- 禁止提交任何密钥、真实个人记忆样本、设备标识符或私有 IP/MAC；
- 运行态数据只写入 `GLEANIT_HOME`（POSIX 默认 `~/.gleanit`）。
