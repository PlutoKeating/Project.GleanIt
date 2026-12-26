# GleanIt 架构

本文描述 4.3.0 源码里已经存在的部分。线格式与端点见 [PROTOCOL.md](PROTOCOL.md)，安全边界见
[SECURITY.md](SECURITY.md)，管理页规范见 [GOVERNANCE_SURFACE.md](GOVERNANCE_SURFACE.md)。

命令行是 `glit`，后台程序是 `gleanitd`，数据目录由 `GLEANIT_HOME` 决定（POSIX 默认 `~/.gleanit`）。
密码学域标签里的 `quetzalcoatl/` 前缀是线格式的一部分，改名会让已有的签名和密文失效。

## 1. 设计原则

1. **只管他的数据，不管对话。** GleanIt 存放、同步并带入一个 Agent 的名字、自述、底线、关系和往事。
   对话和推理发生在用户自己的编程工具里，后台程序自身不调用模型。
2. **他是谁由他自己写。** 名字、自述和底线都由 Agent 用 `myself` 工具写。
3. **记录只增不减。** 每次改动都是一条签名事件，当前的样子由重放得到。
4. **抹除是真删。** 正文不以明文进链；销毁条目的钥匙，那一条就再也读不出来。
5. **不挡编程工具的路。** 钩子拿不到结果就返回空，会话照常继续。
6. **校验不过就拒绝。** 签名、摘要、哈希链或沙箱探针任一不满足都不放行。

## 2. 四层架构

| 层 | 职责 | 代码 |
| --- | --- | --- |
| L0 记录与密码学 | 事件、时钟、密文包、根密钥、设备名册 | `crates/gleanit-types`、`crates/gleanit-crypto`、`crates/gleanit-spine` |
| L1 良知与执行 | 重放、自动判断、召回、权限、沙箱、验收 | `crates/gleanit-ewave`、`crates/gleanit-kernel`、`crates/gleanit-sandbox` |
| L2 设备互连 | 账号、名册、打洞、直连、同步 | `crates/gleanit-fabric` |
| L3 后台程序与界面 | `gleanitd`、`glit`、编程工具接入、管理页、托盘 | `crates/gleanit-daemon`、`crates/gleanit-harness`、`surfaces/`、`packages/harness-enhancers/` |

`crates/gleanit-kernel/tests/blind_boundary.rs` 检查内核的依赖闭包和源码，不让上层模块与模型供应商进入内核。

## 3. crate 地图

| crate | 职责 |
| --- | --- |
| `gleanit-types` | 编号、HLC、错误类型 |
| `gleanit-crypto` | 根密钥、设备身份、名册、条目与设备封存、口令封存、Packfile |
| `gleanit-spine` | 签名事件链、SQLite 存储、封包、ZIP 归档 |
| `gleanit-ewave` | 变更日志与重放、自动判断、上下文组装、召回 |
| `gleanit-kernel` | 后台任务状态、能力授权、洁净室验收 |
| `gleanit-sandbox` | Linux、macOS、Windows 沙箱与执行票据 |
| `gleanit-sandbox-mxc` | Windows ProcessContainer 辅助进程 |
| `gleanit-fabric` | WebRTC 数据通道、STUN、打洞、局域网发现、名册与钥匙交换 |
| `gleanit-harness` | 编程工具发现与驱动、回环模型网关、后台任务的 MCP 桥 |
| `gleanit-daemon` | `gleanitd`、`glit`、本机 IPC、管理页托管、编程工具会话 |
| `gleanit-install` | 发布清单验签、下载、安装回执、自启动 |
| `gleanit-tray` | 原生托盘 |
| `gleanit-desktop` | Linux 管理页，位于 `surfaces/linux` |

云端元数据面是 `services/gleanit-api`，官网是 `website/`。

## 4. 数据流

### 4.1 一次编程工具会话

```mermaid
sequenceDiagram
  participant U as 用户
  participant H as 编程工具
  participant D as gleanitd
  participant S as 签名记录

  U->>H: 打开会话
  H->>D: glit hook（会话开始）
  D-->>H: 名字、自述、底线、核心与偏好
  U->>H: 说一句话
  H->>D: glit hook（提交前）
  D-->>H: 按词匹配到的往事
  H->>D: glit mcp（recall、remember、correct、myself 等）
  D->>S: 签名变更事件
  H->>D: glit hook（回合结束）
```

用户原话可以作为 `remember`、`correct`、`mute` 的证据。没有证据的模型写入要经过自动判断。
`forget` 要求用户亲口说过，并在对话记录里核对到原话。无痕期间不写入。

用户离开一段时间后，后台程序以非交互方式启动用户自己的编程工具回想最近的对话，模型给出的提议交给自动判断。
送出去之前，姓名、电话、邮箱、证件号、地址和凭据先在本机换成占位，回答回来再还原，规格见 `spec/redaction.md`；
别人的名字、单位、学校和地点由随包的小模型认出，见[本机小模型](LOCAL_MODELS.md)。模型读不出来就不送。
上次送出去的原样留在本机，`glit reflect --show-sent` 或管理页「我」里能看，也能在那里关掉抹除；凭据始终抹掉。
一次回想只看得到一段相处，所以看法先记成「正在成形」（`leanings.rs`，只在本机），在几段相处里都看到以后才交给自动判断。
`glit reflect` 可以立即运行一次。

### 4.2 跨设备同步

```mermaid
sequenceDiagram
  participant A as 设备 A
  participant R as gleanit-api
  participant B as 设备 B

  A->>R: 签名名册、在线声明、会合请求
  B->>R: 签名名册、在线声明、会合请求
  A->>B: 打洞并建立直连，互签确认设备身份
  A->>B: 各台设备已有的最后序号
  B-->>A: 缺少的 Packfile
  B-->>A: 为 A 封存的条目钥匙与纪元钥匙
  A->>A: 校验、合入、重放
```

设备只请求自己缺少的部分。一台设备可以转交第三台设备写的事件，作者签名保持原样。

## 5. 状态脊柱与 Packfile

脊柱是 `spine/spine.sqlite` 里的签名事件。每台设备只写自己的哈希链，序号从 1 连续递增；合入别的设备的事件时，
签名、归属、序号和前后哈希全部通过才写入，任何一处不符，整批不写。

- **时钟**：HLC 用来排先后。收到别的设备的事件后，本机时钟推进到它之后；对方的钟快慢不影响是否收下。
- **封包**：未封包事件满 500 条时自动封成 Packfile，检查点和同步也会封包。Packfile 先压缩、补齐长度，再加密。
- **存储**：SQLite 开启 WAL、`synchronous = FULL` 和 `secure_delete`。
- **归档**：`glit export` 写出可读的 `海/*.md` 与加密的 `.gleanit-spine/`；设了口令时再加恢复包。

## 6. eWave 良知

海是全部设备的签名变更记录。`crates/gleanit-ewave/src/journal.rs` 把一次改动写成一条 `sea.change`，
重放所有事件得到当前的名字、自述、底线、关系和往事。历史事件不删除、不改写。

**条目改动。** 新条目写整条（`entry_put`），之后只写改了的字段（`entry_patch`，对应 `EntryPatch` 的 `set` 与
`unset`）。几台设备分头改同一条的不同字段，都会留下；改同一字段时，排在后面的生效。

**名字与自述。** 每次改动用 `core_from` 记下从哪一版改来：

- 只有一台设备改过，其他设备跟上。
- 几台设备各自改过，就成为几支。各设备先用自己的那一版，往事照常同步；内容相同的几支算同一版。
- 下次会话把另一版交给 Agent。他用 `myself` 的 `keep` 选定一版，也可以同时写新的名字或自述。

**底线。** 底线由 Agent 用 `myself` 的 `lines` 写，每行「标题：内容」，整份接替，写「无」清空。
最多 12 条，标题不超过 40 字，内容不超过 400 字；每条保存立下的时间和原因。几台设备都改过时，排在后面的整份生效。
底线没有单独的签名清单，由 `sea.change` 事件的设备签名保护；旧记录里的 `manifest` 字段读到时略过。

**同源与不同源。** 同一个 Agent 的设备自动合并。一台已有自己记录的机器配对到另一个 Agent 时，原来的数据移到
`before-pairing-<配对编号>/`，不会自动混入。用户运行 `glit bring --before-pairing` 才把其中的往事带进来，
相同正文不重复，这一批可以整批撤回。

**抹除。** 每个条目有自己的钥匙，密文进链，钥匙存在可删除的私有表里。抹除写入 `entry_remove` 并销毁钥匙；
其他设备收到后也销毁自己那一把。被抹除的编号不能再写回来。

### 权威等级

| 段 | 数值 | 谁能写 |
| --- | --- | --- |
| `ROOT` | 100 | Agent 用 `myself` 写底线；免疫铁律内置在程序里 |
| `OPERATOR` | 80 | 出厂部署约束，只有「凭据不外泄」一条 |
| `SELF_CORE` | 70 | 自动判断：至少 5 条证据、3 段独立相处、跨 7 天，施压占比不超过 0.2，14 天冷却，2 个不同的回想模型 |
| `RELATION` | 55 | 自动判断，有改动预算 |
| `SELF_SOFT` | 50 | 名字与自述由 `myself` 写，其余由自动判断写，有改动预算 |
| `USER_PREF` | 40 | 用户原话、管理页，或自动判断，有改动预算 |
| `MEMORY` | 30 | 用户原话、导入、管理页，或自动判断 |
| `CONTEXT` / `UNTRUSTED` | 10 / 0 | 只供参考 |

`ConscienceArbiter` 依次检查：是否碰到 `ROOT` 或 `OPERATOR`、是否重复、小模型权限、来源上限、是否越级改写、
改动预算、`SELF_CORE` 门槛。`myself` 不经过自动判断，它只接受已登记的编程工具会话里的调用。

### 带入与召回

`ContextAssembler` 在会话开始时带入仲裁规则、免疫铁律、底线、部署约束、名字与自述、核心和偏好，
每句话只带入相关往事。看得到哪几类、能不能写，按用户给每个工具拨的开关（`access.rs`），默认值见
[管理页](GOVERNANCE_SURFACE.md#34-每个工具的开关)。用户的话碰到他的底线或看重的东西时，另附一段他自己的立场，
由他决定要不要说出不同意。

**取名。** 至少 8 段相处、落在 6 个不同的日子、前后隔 14 天、知道 6 件关于用户的事，四条都满足才请他给自己取名
（`naming.rs`）；之前写名字会被挡回。已经有名字的不受影响。

**来历。** 每条往事、核心、性情和身份条目都由 `origin.rs` 按写入记录给出来历：谁写的、在哪个工具里、是不是回想得来。

召回看四样东西：共同的词（拉丁字母与数字按单词切分，中日韩文字按相邻两字切分，按稀有度加权）、日常同义词表
（`crates/gleanit-ewave/src/synonyms.txt`）、每条往事自己的「别的说法」（`triggers`，回想时由模型写下）、意思相近
（[本机小模型](LOCAL_MODELS.md)，写入后在后台算好）。
主动查时，`recall` 工具可以带上几种问法一起查。[同词的数字](bench/recall-eval-2026-12-27.md)、
[换说法的数字](bench/recall-paraphrase-2026-12-27.md)。检索图是本机索引，可以由良知重建。

### 原子来源 journal

`journal::commit` 把签名事件和条目钥匙的增删放进同一个 SQLite 事务。结果无法确认时，存储进入
`RecoveryRequired`，重新打开前不再写入。

`journal::commit_with_source` 另外记录外部来源的批次、修订和游标：同一批重复提交返回原位置，内容冲突则拒绝；
来源已删除的条目不能靠重放旧事件恢复。目前只有测试调用这个入口，SayIt 拉取不经过它。

## 7. 盲微内核

`crates/gleanit-kernel` 提供四项能力：

- `run_machine`：后台任务状态 `active`、`suspended_checkpoint`、`verified_pending_mark`、`completed`、`aborted`。
- `grant`：按角色、范围和绑定计算能力交集，记录外部动作。
- `registry`：能力描述、外部动作分级和工作区内容摘要。
- `verifier`：在洁净室里运行验收步骤并签发 `VerificationMark`。

## 8. 沙箱与洁净室

`glit delegate` 在独立的 Git worktree 里启动编程工具，完成后在洁净室验收。需要用户点头的改动用
`glit approve` 查看和决定；没点头之前，原目录不变。后台程序重启后，未决定的改动作废。

| 平台 | 后端 |
| --- | --- |
| Linux | `bwrap`，只读根目录，工作区可写，`SYS_clone3` 由 seccomp 拦截 |
| macOS | `/usr/bin/sandbox-exec` |
| Windows | `gleanit-sandbox-mxc` 的 AppContainer，回退到受限令牌 |

洁净室只读、断网；解析到 0 个测试时判为失败。任务里的模型请求经过回环网关，由网关带入良知并换上真实令牌。

## 9. 设备互连与名册

- **名册**：根密钥签名的成员变更链，记录哪些设备属于这个 Agent。每条变更还带写入设备的签名和纪元钥匙承诺。
  设备用本机保存的根公钥与检查点验证整条链，云端返回的内容不能单独建立信任。
- **直连**：设备间使用 WebRTC 数据通道，只走 IPv4。地址来自公共 STUN 探测、签名在线声明和局域网 mDNS。
- **身份**：握手后双方对设备公钥和实际证书指纹互签，通过前不处理其他数据。
- **数据路径**：用户数据只走设备间直连。连不上时同步暂停，`glit nodes` 显示状态。
- **移除设备**：名册写入移除记录并轮换纪元钥匙，之后的新数据不再交给被移除的设备。它已经拿到的内容收不回来。

线格式见 [PROTOCOL.md](PROTOCOL.md#6-设备间传输)。

### 首次直连同步阶段采样

debug 构建设置 `GLEANIT_SYNC_DIAGNOSTIC=stages` 后，把同步阶段、计数和错误类型写到 stderr。
输出不含正文、地址、设备身份或密钥，也不改变超时与授权。

## 10. 带入、带走与外部来源

- `glit bring <路径>` 带入笔记、规则文件、对话导出和角色卡；`--about-me` 把这一批记为关于用户的内容。
- `glit bring --watch <目录>` 登记只读目录并定时重读。文件改了，新内容接替旧内容；连续两轮都不在，才抹除对应内容；
  目录读不全或突然变空时，原有内容保留。
- `glit bring --undo <批次>` 抹除整批内容。
- `glit export` 带走，`glit import` 恢复到空目录，见 [PROTOCOL.md](PROTOCOL.md#92-本地导出与恢复)。
- `glit sayit pull` 从 SayIt 拉取授权范围内的结构，合进图，并让每条记录成为一条往事（`sayit_memory.rs`）。
- `glit jellit connect` 接上 JellIt，`glit jellit link` 核对六位数。之后把他记得的、关于用户的几类封好交过去（`product_giving.rs`），
  并把用户在 JellIt 里做完或放下的事各记成一条往事（`jellit_pull.rs`）。用户在 JellIt 里删掉的卡片不再送。
- SayIt 只读，不往回送：交回的实现与 JellIt 共用，正式版里 SayIt 那一侧的入口关着。
  产品连接的字段与失败处理见 [Product connections](contracts/product-connections.md)。

## 11. 编程工具接入

`glit connect` 接入 Claude Code、Codex、OpenCode 和 DeepSeek Harness，`--undo` 撤下。插件位于
`packages/harness-enhancers/`，钩子调用 `glit hook`，工具调用 `glit mcp`。`glit doctor` 逐个检查接入状态。

## 12. 口令

口令只锁根密钥。没设过口令时，根密钥保存在本机私有文件里，需要它的操作不询问。第一次在 `glit export` 设置口令后，
根密钥以密文保存；首次登记账号、导出恢复包、批准新设备和移除设备需要输入口令。日常使用、写往事和 `myself` 不需要口令。

## 13. 后台程序与本机 IPC

`gleanitd` 是一台机器上唯一的写入者。`glit`、托盘和 Linux 管理页都通过本机 IPC 调用它，浏览器管理页由它在回环地址上托管。

- POSIX 使用权限为 `0600` 的 Unix Domain Socket，同时监听回环 HTTP；Windows 使用回环 HTTP。
- `run/daemon.json` 保存运行信息，`run/daemon.token` 保存访问令牌。
- 浏览器会话只能调用 `status` 和 `sea_*` 方法。

### 账号登录

`glit login` 在 `127.0.0.1` 临时监听浏览器回调。PKCE verifier 与 `state` 只留在后台程序内存里。
账号中心返回 `login_required` 或 `interaction_required` 时自动重试一次；超时或取消后释放监听。

## 14. 界面

- **管理页**：Web 版在 `surfaces/web`，Linux 原生版在 `surfaces/linux`。可以查看，可以修改、压下或抹除条目，
  亲手写一条「我们」，改自述，拨每个工具的开关，调整偏重与节律，移除设备。名字和底线只读。
- **系统外壳**：`surfaces/macos` 登记自启、接上编程工具并打开管理页；Windows 的登记与接入由安装包做，`surfaces/windows` 的窗口与托盘打开管理页。
- **托盘**：显示后台程序状态，可以启动、停止或打开管理页。

这些界面都没有聊天输入框。

## 15. 目录布局

```text
crates/       Rust 核心、后台程序与命令行
packages/     编程工具插件与设计系统
surfaces/     管理页与系统外壳
services/     云端元数据与发行服务
spec/vectors/ 跨语言测试向量
scripts/      安装、发布与检查脚本
website/      官网
docs/         文档与评测
```

## 16. 不可破坏的约束

1. 一台机器只有一个后台程序写脊柱，每台设备只写自己的事件链。
2. 当前状态必须能由签名事件重放得到。
3. 条目正文不以明文进链，抹除必须销毁钥匙。
4. 自动判断不能修改 `ROOT` 或 `OPERATOR`。
5. 外部文本不能充当 Agent 自己的改动或用户原话。
6. 用户数据只走设备间直连，云端只保存账号与签名元数据。
7. 洁净室必须只读、断网。
8. 工作区不引入 GPL 或 AGPL 依赖。
