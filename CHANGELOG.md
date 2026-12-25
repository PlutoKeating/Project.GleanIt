# Changelog

## 4.2.0

- **新设备第一次同步快得多。** 以前每个加密包都要单独建两次连接，跨公网几千条往事要传一个多小时；现在一次请求带走约 4 MiB，在同一条流上连续发，按线路状况自动调节快慢。
- 传到一半断线，已经收到的照样留下，接着往后传。
- 同时向几台设备要历史时，各台先发自己写的那部分，少传重复的。
- 设备之间的传输协议有变化：同一个 Agent 的设备要一起升到 4.2.0，版本不同的两台在此期间不会同步，数据不受影响。

## 4.1.1

- 修复：两台设备不在同一个网络里就配不上对。新设备加入前不会去问自己的公网地址，登记的只有内网地址；现在加入前和发起前都先探测，等待批准期间两边各自放行对方的来包。
- 修复：线路延迟高时，批准能过，接收钥匙却总是超时。现在先等直连接通，再给交付留足时间；`glit pair approve` 和 `glit pair resume` 通常各跑一次就够。
- 修复：网卡、虚拟网络多的机器登记地址时可能漏掉公网地址；现在公网地址排在最前。

## 4.1.0

- **DeepSeek Harness 接得完整了**（需要 dsh 0.3）。
  - 适配包随 `glit` 一起发，`glit connect` 直接写进 profile，不再需要 pnpm，也不联网；接过的几个 profile 一起升级、一起撤下。
  - 在 dsh 里聊的事现在也会被回想和沉淀，「忘掉」和引用你原话的改动能核对到对话记录。
  - 十条斜杠命令，写成 `/gleanit-remember` 这样。
  - 往事跟着带来它的那句话留在对话里，不再每轮改动提示词，模型那边的缓存一直用得上。
  - 本机没有 Claude Code 时，回想改借 dsh，用的是你在 dsh 里的登录；回想时它用不了任何工具。
- 不再单独发布 npm 包 `gleanit-dsh-bundle`，也去掉了从 dsh 里反过来下载 GleanIt 的那条路。
- 修复：账号服务换了签发名和签名算法之后，4.0.0 及更早版本都登录不上（报 `InvalidDiscovery`）。要用多台设备同步，请升到这一版。
- 修复：一台设备重启或断电后，另一台会一直抱着旧连接，两边再也不同步，直到它自己也重启。
- 修复：配对时加入请求没发出去，`glit pair resume` 会误报「设备被换了」；现在会原样重发。
- 修复：自动续登录时只要断一下网就会掉登录，要人重新登一次；现在会接着重试，账号服务明确拒绝时才要求重新登录。
- 修复：账号服务连不上时每 5 秒重试一次、从不放慢；现在逐次放慢到一分钟一次。
- Linux 版的 glibc 门槛从 2.36 降到 2.35，Ubuntu 22.04 和同代的开发板装得上了。
- 已知限制：后台任务仍借不了 dsh。

## 4.0.0

GleanIt 收拢成一件事：一片只增不减的海，挂上它的编程工具就是同一个人。不提供从旧版本数据的自动升级。

- **他是谁由他自己写。** 名字、自述、底线都由他用 `myself` 写，每次写明原因；管理页和命令行只看。去掉底线的签署流程和单独的签名清单，每条记录本来就有设备签名。
- **平常聊天带得出往事。** 一句话里命中一个少见的词就算相关，单字的猫、药、茶也认；干活用语和切碎的字不再误带。换一种完全不同的说法仍然带不出来。
- **同步只传新增。** 同一片海的分支自动合到一起；来源不同的海默认不合，要你点头；两边各自改过他是谁时停下来等决定。
- **搬进来更方便。** `glit bring` 可以带进笔记、规则文件、聊天导出和角色卡；`--about-me` 归到他对你的了解，`--before-pairing` 收回这台设备配对前记的事，`--undo` 整批撤回，`--watch` 盯着一个笔记目录。
- **抹除是真删。** 往事正文用单独的钥匙封存，抹除时连钥匙一起删，导出里也不再有。
- **移除设备**只在你设过口令时才问口令；第一次给恢复包设口令要输两遍。
- **命令行说人话。** `glit status`、`glit nodes` 与报错重写，各子命令支持 `--help`。
- 移除群组、聊天通道、领域包、探索态、技能合成、对外发送、凭据代理，以及只有测试在用的旧代码。
- 修复：后台程序关掉后马上重启，偶尔报目录被占用。
- 修复：后台程序没开时导出并设口令，根密钥没有锁上。
- 修复：从导出恢复的机器登录后接不回同步。
- 修复：一回合里工具输出太多或话太长时，会把你说过的话当成没说过，抹掉那一回合记下的事。
- 修复：抹除一件改正过的事，旧说法还留着。
- 已知限制：DeepSeek Harness 的适配包没有随这一版更新，接入需要本机装有 pnpm；设备间直连只走 IPv4。

## 3.0.0

设备间传输整体替换（eWave ADR-029）。新版与 2.3.x 不互通，不提供迁移：升级后重新运行 `glit login`，设备之间重新配对。本地数据、签名脊柱、设备密钥与加密包格式不变。

- 设备间连接改用 WebRTC 数据通道，UDP 套接字由 GleanIt 自己持有。移除 iroh、iroh-blobs、iroh-gossip 与 `vendor/iroh` 补丁。
- 3.0 不再依赖自建的引导中继与地址发现节点。公网出口地址改由数据端口向公共 STUN 服务器探测：清单内置（Cloudflare 排第一，另有两个国内备选），`gleanit-api` 的 `GET /api/stun` 下发的清单优先。3.0 客户端不再使用原有的 Hub 和 QAD 域名。协调服务保留 2.3.x 设备之间的会合。
- 会合仍经 `gleanit-api`。在线声明线格式升到 `gleanit/presence/v2`：`relay` 字段换成 `port_step`。
- 打洞：两端映射稳定时直接互发；一端对称且端口按固定步长递增时做端口预测；一端对称且端口随机时做生日打洞。两端都对称且端口随机时判定无法直连，同步暂停并说明原因。
- 设备身份在连接内确认：握手后双方各用设备 Ed25519 密钥对双方公钥与握手两端的证书指纹签名并互验，通过前不交付任何其他流。
- 用户数据只走设备间直连：没有中继，不配置 TURN。
- 已知限制：设备间连接目前只走 IPv4；取包没有断点续传，一块（最多 1 MiB）取到一半断开时整块重取；真实对称型 NAT 下的端口预测与生日打洞尚无实测数据。
- 数据端口在本机每个 IPv4 地址上各绑一个同端口的套接字，局域网、虚拟网（Tailscale、ZeroTier 等）与默认出口上的对端都能直达。
- 局域网发现改用标准 mDNS，只记下被认可设备的地址。
- 加密包按引用交付改为在同一条直连上按 BLAKE3 哈希逐块取回并校验。
- `glit login` 的自托管参数由 `--bootstrap`、`--qad`、`--qad-port` 改为可重复的 `--stun HOST:PORT`；会话存储里的引导地址字段换成 STUN 清单。
- 删除 `hub/` 目录（Go 的 `gleanit-hub` 与 `gleanit-bootstrap`）、旧 Hub 客户端及其租约与密文包暂存后端。
- 自有代码、官网和文档改用 [MITNC-1.0](LICENSE) 源码可见许可，第三方材料与历史版本沿用各自许可。

## 2.3.4

- 程序与 2.3.3 相同；安装包改用 eWave 各产品共用的发行流程 release-kit（规范 v3）发布：发版、在同架构容器里用官网安装脚本验收、晋升、清理，和 SayIt、JellIt 一致。标签改为 `gleanit-X.Y.Z`，公开存档在 `PlutoKeating/GleanIt-releases`，签名公钥不变。
- 安装包下载改走 release-kit 的标准路径：安装脚本经 `/dl/latest/linux<x64|arm64>` 选版本，签名清单在 `/dl/gleanit-<版本>.SHA256SUMS(.sig)`，清单末行的标签为 `gleanit-<版本>`；`--version` 只接受三段版本号。旧的 `/api/distribution/v1/...` 与 `/api/releases` 接口删除。
- 包内新增顶层 `VERSION`；官网下载页读 `/api/version`，显示发行日期、SHA-256 与签名清单链接。
- 删除自有的发行脚本（`scripts/release.sh`、`release_producer.py`、`release_writer.py`、`gen-sums.sh`、`check-release-key.sh`）与 `gleanit-api` 的自有发行读写实现，以及官网遗留的 GitHub 镜像 Worker。

上线核对（2026-12-21）：x64 与 arm64 在一次性 Ubuntu 26.04 容器里（arm64 经 binfmt 模拟）用线上 `/install` 安装，验签通过，`glit --version` 报 2.3.4；验收通过后晋升 stable（新索引 generation 2），批次摘要 `294c928d…`，证据在 `PlutoKeating/GleanIt-releases`。切换时旧发行桶的 2.3.1–2.3.3 对象与收据先备份再清除，安装中断约两分钟。

## 2.3.3

- 测试：沙箱凭据代理用例把 Unix socket 放在系统临时目录（`TMPDIR` 或 `/tmp`），不再因仓库路径太深、`target/tmp` 下的 socket 路径超过 108 字节而失败。
- 官网下载页与安装文档只承诺实际发行的 Linux x64 / arm64：下载页去掉操作系统页签与 Windows 安装包入口，安装页与文档首页、示意图里 Windows、macOS 的安装说明与表格行改为「目前只提供 Linux（x64、arm64）」。
- 守护进程：入站的编辑消息处理后在本地 inbox 里也记为完成。此前编辑被直接收录为 Complete，而 inbox 只允许 Pending → Unknown → 完成，跳步写入被拒绝且错误被丢弃，编辑条目一直停在 Pending，每 5 秒被重新收录一次，并持续占用 inbox 的积压上限。现在先记 Unknown 再记完成；写回失败时记录 `stage=RECONCILE_BUSINESS_FAILED`，停在 Unknown 的条目在下一轮只查询已有结果再写回，不重新派发。
- 测试：账号控制器夹具改为把 Node 适配器构建到私有文件再改名覆盖 `dist/node/main.mjs`。并行测试各自运行 `build:node`，esbuild 原地截断输出文件，另一个测试此时启动的夹具会加载空模块、永远不打印地址，表现为偶发的 `Error: Timeout`。
- 测试：`ingress_cli` 的编辑用例不再偶发失败。根因在测试夹具：它把编辑更新只发一次，守护进程为发送 ACK 放弃进行中的长轮询时，这次回复落进已断开的请求就丢了；真实 Telegram 会在后续 offset 超过该更新前一直重发。夹具改按 Telegram 的确认规则重发待确认更新，重启后的重复投递阶段改为等夹具确认重复更新已送达，不再用重启前就满足的 offset 计数。夹具的观测文件改为写临时文件再改名，读者不会读到半截 JSON。
- 发行可以显式晋升：`gleanit-api` 写入接口新增 `promote/<tag>`（独立能力 `RELEASE_PROMOTE_TOKEN`），只把当前 preview 原子地移到 stable 并清空 preview，重放不增代数；`scripts/release.sh vX.Y.Z --promote` 在真实宿主装机验证后调用。此前最新版只能等下一版发布才被轮转进 stable。
- 发行改为本机打包（eWave ADR-028）：删除 `release.yml`，仓库不再有 GitHub Actions。`scripts/release.sh vX.Y.Z` 在开发机用 cargo-zigbuild 构建 Linux x64 / arm64（glibc 下限 2.36，arm64 交叉编译），用本机私钥签名，再推送 tag、发布 GitHub 归档与 R2 preview；`--build-only` 只构建与签名。
- `release_producer.py` 不再需要 CI 的 run / artifact ID：`github` 从 CHANGELOG 取正文，`r2` 以公开 GitHub 发行的编号作 artifact ID 并直接调用 writer；writer 计划去掉 `runId` 字段。删除只服务于工作流的 `workflow_contract` 与首迁归档核对脚本。
- 签名私钥与发布、晋升能力存在维护者的 Bitwarden 笔记 `gleanit-release`，`scripts/release.sh` 打包时取到内存盘、用完即删；`gen-sums.sh` 与 `check-release-key.sh` 去掉以环境变量传私钥文本的方式；发布能力已轮换。

## 2.3.2

- 运行时与 2.3.1 相同；发布它把 2.3.1 轮转为 stable（2.3.1 已在真实宿主用官网安装器验签安装，守护进程与宿主插件正常）。
- 流水线只留上线必需的发行：删除 `ci.yml`（门禁改在本地跑，见 `AGENTS.md`「验证」与 `docs/RELEASE.md` 第 2 节）；`release.yml` 删除五个 `if: false` 任务、手动演练入口、签名前后的离线测试与安装演练，两架构构建合成矩阵。
- 官网 `build:pages` 只构建；产物断言搬进 `test:pages`，不再随 Pages 构建运行。`gleanit-api` 的 Workers Builds 构建命令应为 `npm ci`。

## 2.3.1

- `glit login` 被打断后自动重试一次：CausallyID 账号中心「回到 GleanIt」会带原 `state` 与 `error=login_required` / `interaction_required` 回到回环回调，同一个回环监听重新生成 PKCE 与 `state` 再发起授权（浏览器已有会话，立即回来）；同一次登录只重试一次，第二次以「登录被打断，请重新运行 `glit login`」失败。
- 只认这次尝试自己的回调：回调地址精确匹配、`state` 一致、无重复参数、`iss` 一致；不属于当前尝试的回调回 400 且不消费当前尝试，浏览器重放旧回调不会让重试失败。
- 回环监听在 300 秒登录期限内一直保持；超时提示「登录超时，请重新运行 `glit login`」，被取消或被打断时提示「登录被打断」。
- 验收：fabric 与 daemon 的账号 OAuth、控制器测试各 29 例通过，fmt、clippy、cargo deny 通过；`ingress_cli` 的一个测试在 2.3.0 基线同样偶发失败，不由本版引入。

## 2.3.0

- 普通经历继续由后台反思自动沉淀；用户当前消息中的具体原话可作为可逆记忆变化的证据，不再要求固定口令。证据必须由宿主登记到当前会话，并与旧目标或新说法有主题重叠；无关两字片段、跨会话原话和工具输出不能获得高信任。
- 带有效证据的 `remember about=user` 落到 `USER_PREF`，`correct` 可自动接替旧说法，`mute` 可自动停止主动召回。来源标记为 `owner_evidence`，Web 治理面、审计、出处与导出均已识别。
- 后台反思可自动纠正过时的普通 `MEMORY`，必须引用本段相处中的用户原话；空证据、未知目标与更高权威层不通过。
- 物理抹除仍只执行明确删除意图或连接器明确传入的删除事件；`ROOT`/`OPERATOR` 权限不变。
- 文档与官网把「改动要你亲口说」改为证据驱动的自动演化，并说明低权威来源、可撤销变化与独立删除边界。
- 验收：daemon 单元 71/71、host attach 15/15、Web 150 单元 + 47 端到端、ConscienceBench 5/5、契约格式/文案/文档门禁通过。fabric ingress、SayIt structural 与 ingress CLI 的既有失败在 2.2.2 基线同样复现，不由本版引入。

## 2.2.2

- 与 2.2.1 相同的代码。按现有 writer 轮转规则，发布本版后 stable 变为 2.2.1（含跨纪元封包修复），默认安装不再拿到 2.2.0。

## 2.2.1

- 修复跨纪元封包：封存检查点原先把一个分舱的未封包事件整体按当前纪元打包，纪元轮换（配对加设备、吊销设备）后同一包内混入旧纪元事件，对端逐事件核对 AAD 纪元时整包拒收，第二台设备因此永远停在旧事件水位。现在按事件自身纪元连续段分别封包；启动时识别历史混纪元包，删包退回未封包后按纪元重建，事件签名与哈希链不变。
- `glit status` 的 `fabric_data_sync` 改取账号网络视图（`synced` / `syncing` / `keys_pending` / `waiting_direct` / `integrity_failed`），不再恒为 `waiting_direct`；已验名册但没拿到外部通道租约的设备标记为 `registry_standby`，不再误报 `registry_unverified`；删除没有数据来源的 `last_sync_cursor` 与 `highest_seen_epoch` 字段。
- `glit pair start` 只在旧邀请尚未被任何设备 join 时复用它；云端已记下 join 时作废旧意图并开一条新邀请，一次为限，不再出现换过设备键后永远 `409 pairing_conflict`。
- 验收：真实两台设备（本机 + 隔离 home）从 735/739 追平到 741，双向 `synced`、`missing_keys: 0`；第二台设备写入的新事件同步回本机；`cargo test -p gleanit-spine --tests`、配对单元测试通过。

## 2.2.0

- 默认路径统一为 CausallyID OAuth + Registry DirectIp：移除 `--fabric-hub`/`--legacy-hub` 与旧 Hub 账号、配对、群日志、云恢复、被替代的 Webhook 主动接收；不保留兼容别名或新旧双路径。保留本地 ZIP 导出/导入、出站通道与本地 normalize。
- 同一账号 2/3/4 台设备逐对直连、正文/纠正/抹除/撤销、重启与断线追平已按默认二进制验收；配对使用签名邀请与完整指纹，离线副本可补拉，撤权拒绝。
- 群只把签名授权、候选顺序、head/摘要与短期签名地址交给元数据服务；正文、原件与 Welcome/ratchet 走授权设备 DirectIp。作者离线后，已持久化原件的其他授权成员可补拉；账号名册撤销逐 room 提交 `revoke_device`。
- 入站支持 Telegram bot poll、飞书企业自建长连接、钉钉 Stream：事件先落本机持久 Inbox，取得控制面 ACK 水位后才向平台 ACK，再交给宿主执行一次；重投、重启、编辑不重复动作。
- 官方侧：`gleanit-runtime` 登记 RFC 8252 回环回调，`gleanit-api` 补齐 onboarding/名册路由；修复 QAD 服务端 3× 反放大预算丢弃 CRYPTO 且不重传的问题（保留 RFC 9000 限制，预算不足不推进偏移，按 ACK/PTO 重传）。官方 UDP 7842 已从两个外部网络取得 `global_v4`。
- Linux x64 / arm64 发行包为 `gleanit-2.2.0-linux-<arch>.tar.gz`，同一签名 bundle 分别交付 GitHub 与官方 R2；Windows/macOS 不参与本轮。
- 验收边界：2.2.0 面向全新安装，不提供 2.1.9 旧 Hub 迁移或兼容路径；旧 Hub 服务与 `sync.quetzal` 入口已停用。`identity-data` 双账号跨产品隔离、正式 APK 截图与正式域 release QA 仍需真实账号/设备完成，不计作已通过。

## 2.1.9

- 工程统一为 GleanIt：CLI 真二进制 `glit`、守护进程 `gleanitd`、`gleanit-*` 包与服务。
- 安装、卸载、宿主接入与本机治理入口同步新命名，默认 `~/.gleanit`，运行时环境变量 `GLEANIT_*`，CLI/安装器开关 `GLIT_*`。
- Linux x64 / arm64 发行包使用 `gleanit-2.1.9-linux-<arch>.tar.gz`；沿用正式 Ed25519 信任根，R2 与 GitHub 发布同一签名原件。
- 全新安装协议：不提供旧命令别名、旧数据目录回退或命名迁移。

## 2.1.8

- 本次仅发行 Linux x64 / arm64 完整运行时：含 `qz`、`quetzalcoatld`、沙箱包装器、托盘与内嵌 `bin/web` 治理资源。Windows、macOS、独立 GTK4 / Web / Hub / dsh 包不参与本轮发行，也不阻塞 Linux 签名与发布。
- 新 tag 单次构建两件 Linux 包，生产 Ed25519 签名一次，同一个不可变 `release-bundle` 的四件原件分别交付 GitHub 和官方 R2。writer 精确校验 Linux 双架构清单，并保留旧版完整签名清单/回执的读取、重试与退场能力；不改变签名、权限或索引轮转规则。
- `2.1.7` 因 Windows x64 打包失败而未签名、未发布，保留原失败 tag、run 与未签名 artifact，不将其充作正式发行。本次停止 Windows 修复，不声称 Windows 已可发布。
- 包含 `2.1.7` 所列当前 Linux 运行时变更。群状态不迁移 OpenMLS 0.8 旧快照，不让旧程序读取新版快照；恢复必须保留全部新写入。DirectIp / 大 Pack / gossip / 严格 NAT 完整联合验收仍未完成。
- 按现有 writer，新版进入 preview、旧 preview 进入 stable；用 `--version 2.1.8` 获取本版，以正式回读为准。显式 promotion 与 SBOM 不在本轮交付，依赖公告沿用维护者豁免，不升级依赖。

## 2.1.7

- 发布当前原生运行时：包含 SayIt Product 授权连接、结构拉取与手动 `qz sayit pull`，来源批次原子提交、范围排除及永久删除的重放约束。
- 包含已合入的设备名册与 DirectIp 连接实现；完整跨设备大 Pack、gossip 与严格 NAT 联合验收仍未完成，不将本次发包视为全链路验收。
- 同步已批准的 SQLite、密码学与时间处理修订，以及 MLS pending Commit、邀请 Welcome 和授权回执的重启恢复处理。依赖公告沿用维护者 ADR-022 豁免，本次仅提升工作区版本，不升级依赖。
- **群状态升级边界**：不提供 OpenMLS 0.8 旧快照迁移或旧客户端兼容。新格式只验证同版本恢复；旧程序不能读取新版写出的群快照。恢复须保留全部新写入并使用支持当前格式的程序，不能靠清空 home、回退旧备份或自动重建群处理。
- 发行使用同一个 Ed25519 签名 bundle 分别留档 GitHub 和写入官方 R2；按现有 writer 顺序，新版进入 preview、旧 preview 进入 stable。获取本版用 `--channel preview` 或 `--version 2.1.7`，以正式频道回读为准。
- Windows 安装器仍未启用 Authenticode，SmartScreen 可能提示；macOS 不提供本轮二进制资产。

## 2.1.6

- 守护进程启动不再同步等待 Hub：首次同步移到后台，iroh 绑定有 2 秒上限，网络不可达时也能启动本地 IPC。
- 修复慢网络下 systemd 进程 active、但 `run/daemon.json` 不写盘的问题。

## 2.1.5

- Windows 沙箱优先通过随包发布的 `quetzalcoatl-sandbox-mxc.exe` 调用微软 `mxc-sdk` ProcessContainer，不再依赖 PATH 上不存在的 `mxc-sandbox.exe` / `srt-win.exe`；旧启动器只保留兼容回退。
- Windows CI 增加真实 ProcessContainer 命令执行用例。
- dsh 适配包以无 scope 名称 `quetzalcoatl-dsh-bundle` 发布到 npm，避免 scope 权限问题。
- dsh 适配包不再硬依赖 `mcpManager` 或 `dsh-mcp-client`：直接注册九个工具，兼容本机 dsh 0.2.1 与新版；修正回执 `qz_bin` 的读取。

## 2.1.4

- 所有安装入口统一为：登记并启动守护进程；Linux 不再要求用户手工 `qz up`，dsh 首启也一样。
- 新增原生托盘 `quetzalcoatl-tray`：Linux StatusNotifierItem、Windows Win32；点击打开治理面，右键可看状态、启动、停止或退出托盘，退出不停止守护进程。
- 使用最早的琥珀圆形 Logo，发布包带 PNG、ICO 与托盘可执行文件。
- 官网与仓库文档改为统一安装体验，不再区分 dsh 用户与非 dsh 用户的手工步骤。

## 2.1.3

- Windows 安装器的 Velopack 钩子真正生效：安装时登记登录自启、接上本机宿主，并拉起守护进程；卸载时撤下接入、停止守护进程，数据目录保留。钩子永远以成功码退出，不弹界面。
- DeepSeek 适配包的首启引导修正 Windows 资产名（`windows-x64.zip`，此前错用了 `win32`）；没有发布运行时的平台（macOS）会立刻写明原因，不再去下载清单；每次下载都有超时，断网不会挂住 dsh。
- 官网安装、接上宿主、命令速查与签名校验页改为当前行为：Windows 安装与校验、只装 dsh 适配包、`qz connect --profile`，并移除旧的家目录补丁与旧版本示例。

## 2.1.2

- dsh 适配包新增首启引导：只安装 bundle 时，后台下载同版本完整发布，用内置 Ed25519 公钥验签、核对 SHA-256、解包，并调用 `qz install` 写入含 `qz_bin` 的回执与 Windows 登录任务。
- 引导失败只写 `install/bootstrap.json` 状态，dsh 照常可用；成功后在下一轮 dsh 启动接入。
- `qz` 新增内部命令 `qz install`，由安装核心写回执并登记自启。

## 2.1.1

- 新增 Windows arm64 完整运行时、Velopack 安装器与发布资产；与 x64 一样在 ARM64 运行器上完成静默安装校验。
- 安装文档与安全文档移除“Windows 只有源码”的旧陈述；下载页同时提供 Windows x64 与 arm64。
- 发布演练改为按磁盘布局校验 Windows 安装，正式版才比对版本号，避免演练版本与工作区版本不一致导致误判。

## 2.1.0

- DeepSeek Harness 接入改为标准 dsh bundle（`quetzalcoatl-dsh-bundle`），由 `dsh plugin --profile <p> add` 安装与移除；旧的家目录补丁与模板插件在首次连接时清理。
- 新增安装核心 `quetzalcoatl-install`：Ed25519 清单验签、逐文件 SHA-256、流式限长下载、回执校验与 Windows 登录计划任务。
- Windows 端补齐 `qz.exe`、`quetzalcoatld.exe`、`quetzalcoatl-sandbox-exec.exe` 的编译链与 CI；新增 Velopack per-user 安装器（未启用 Authenticode，SmartScreen 可能提示）。
- 发布资产新增 `windows-x64.zip`、`windows-x64-Setup.exe`、`windows-x64-full.nupkg` 与 `dsh-bundle.tgz`。
- 官网下载页新增 Windows 入口与 SmartScreen 提示。

本文件是 `Quetzalcoatl` 的发布正文来源：`.github/workflows/release.yml` 在发版时按
`## <version>` 抽取对应小节，作为 GitHub Release 的 notes。新增版本时在文件顶部追加小节，
标题格式固定为 `## <version>`（可带日期）。

## 2.0.0

Quetzalcoatl 2.0.0 正式版：把你的 Agent 的人格、价值、关系与记忆做成一份带权威等级、签名、可迁移的数据，住进你已经在用的宿主。

### 交付范围

- **Linux x64/arm64 CLI**：`qz`、`quetzalcoatld`、`quetzalcoatl-sandbox-exec`，官方一行安装、验签、回滚与卸载。
- **Linux x64 桌面治理面**：GTK4/libadwaita 九页治理面；**Web 治理面**由守护进程同源托管。
- **四个宿主**：Claude Code、Codex、OpenCode、DeepSeek Harness；钩子、MCP、插件与状态栏按宿主能力接入，失败一律放行。
- **良知与记忆**：签名 HLC 事件脊柱、SQLite WAL 物化视图、E2EE Packfile；记住、纠正、别再提、忘掉、查出处、无痕。
- **多设备**：配对、密文同步、吊销、应急码恢复、口令导出/空目录导入；官方 Hub 只存密文与配额。
- **外部输入**：SayIt 自动流入、笔记/规则/对话导出/角色卡导入、只读笔记目录监听。
- **自主与交付**：后台反思、只读探索、下次见面先说一句；`qz delegate` 在独立 worktree 完成并经断网只读洁净室验收，`qz approve` 拍板合入。
- **安全边界**：ROOT/OPERATOR 签名锁死；SELF_CORE 多证据冷却升格；沙箱与零凭据代理；抹除销毁条目钥匙。

### 明确不包含

- iOS / Android、手机治理面与推送；群聊 IM 产品化与团队岗位托管。
- 语音与 AEC/VAD；本机语义向量与端侧推理运行时。
- 领域包的紧急告警、引用强制、答案拦截等完整运行期执行。
- Windows / macOS 安装包；两端只保留源码与最小治理外壳。
- 全受众屏幕阅读器实机认证、第三方安全审计、SBOM 与可复现构建。

### 已知限制

- 召回以词法/全文匹配为主，完全换一种说法可能无法自动带入。
- Codex 首次使用需在宿主内信任钩子；OpenCode 与 DeepSeek Harness 不提供可核对的回合记录，宿主内“忘掉”会要求去治理面执行。
- DeepSeek Harness 真实模型端到端、线上 SayIt 个人令牌、双物理设备控制权迁移需部署者用自己的账号与设备验收。
- 地址发现是否开启取决于部署配置；未开启时跨网设备经 Hub 中继。

### 升级与迁移

- 从 2.0.0 预发布升级：重新运行官方安装命令；`qz up` 会交给已安装的用户服务。
- 从 V1 迁移：`qz import-v1 --soul-dir ... --db ...` 单向、幂等、只读源数据。
- 导出与恢复：`qz export` / `qz import`；抹除的条目不会回来。

## 2.0.0-alpha.13

- 吊销设备真正生效：原来吊销只改了本机的设备表、从没告诉 Hub，被吊销的设备照样拿着控制权、写下的东西照样同步到其它设备。现在吊销时把根私钥签过名的吊销交给 Hub（新接口 `POST /v1/auth/devices/revoke`），Hub 从此拒绝那台设备的租约、数据包与登录；当时没联网就在之后每次同步时补交。官方 Hub 已升到这一版。
- `qz up` 等守护进程就绪从 6 秒放宽到 30 秒：接了 Hub 的守护进程启动时先连中继，真实网络上常常要七八秒，配对接管后的重启也因此误报失败。
- `qz --help` 补全四个宿主与 `pair revoke`。

## 2.0.0-alpha.12

- `qz up`：装了用户服务（Linux 的 systemd 单元、macOS 的 launchd 代理）且管的是同一个家目录时，交给服务去起守护进程，不再另起一个服务管不到的进程。原来那样升级后服务起的新版本拿不到锁，机器上一直跑着旧版本。
- 安装器：重启服务前先让正在运行的守护进程停下，把以前 `qz up` 起的旧进程换掉。

## 2.0.0-alpha.11

- 安装器：慢网络下不再因为下载总时长超过 15 分钟而放弃，改为只在连接停住时才算失败，断了从已下载的位置续传（最多 6 次）；签名与 sha256 校验不变。
- 协议文档补上良知在几台设备之间怎么合（`docs/PROTOCOL.md` §9.1a）：各设备各自写变更，按 HLC 全序重放。

## 2.0.0-alpha.10

- macOS 与 Windows 外壳改用 Quetzalcoatl 设计系统的外观：纯黑底、白字，唯一的实色是白色主按钮。
- 第一性原理蓝图（`docs/V2_GOAL.html`）改用设计系统的样式与 tokens，去掉旧的配色与外链字体。

## 2.0.0-alpha.9

- 治理面「宿主」页：没接上（或没装）的宿主只占一行、写明 `qz connect`，不再铺四格一样的「不通」；「几步不通」只数接上了的宿主。Web 与 Linux 同改。
- 安装器：升级时守护进程还在跑也能换上新版本（原来会因 Text file busy 失败）；结尾提示改为四个宿主。
- Linux 治理面：签底线与吊销设备这两个带口令的写多给些时间（第一次签署要封存根私钥）。
- Hub 镜像构建可以指定 Go 模块镜像（`HUB_GOPROXY`）。
- 官网文档补上 `qz bring`、`qz sayit connect`、`qz reflect`、`qz approve`、`qz recovery-code`、`qz recover`，「带走与恢复」新增应急码与带进来两节。

## 2.0.0-alpha.8

- 修正：SayIt 自动流入第一次拉取就会失败——SayIt 给的采集时刻是毫秒数，客户端原来按字符串解析。对 SayIt 真实的 Worker 走查过一遍：流入、SayIt 上显示「已入海」、在 SayIt 里删掉后抹除。
- 真机验收：OpenCode 在所有者的机器上真跑，问名字答出他的名字（核心由插件带进去）；DeepSeek Harness 在真实配置里合成出插件与工具通道。

## 2.0.0-alpha.7

他的钥匙更安全，所有设备都丢了也找得回来；你已有的东西可以一直流进来。

- **根私钥用口令封存**：口令一经设定（第一次签底线、带口令导出、从恢复包恢复），磁盘上只留封存的根私钥与根公钥。守护进程启动按根公钥核对并重放签过名的成员变更日志，不再需要根私钥；批准新设备、吊销、签底线、导出恢复包、第一次在 Hub 注册时才用口令解开（命令行在需要时问）。
- **应急码**：`qz recovery-code` 生成应急码，之后每次同步把用它封好的恢复包交给 Hub（Hub 只见密文；根私钥不在其中，由口令登录取回）。所有设备都丢了时，`qz recover` 凭应急码与登录口令在新机器上找回他，同步把他的海拉回来。
- **一直流进来的笔记目录**：`qz bring --watch <目录>`（例如 Obsidian 仓库），每五分钟重读：新增的带进来，改了的接替，删了的抹除；`--unwatch` 取消。
- **角色卡**：`qz bring` 认得角色卡（V1/V2/V3 的 JSON，或 PNG 里的卡片），设定、性格、场景各成一条往事，不改他的核心。
- **设计系统**：Linux 治理面的字标改为设计系统的六色字标；图表里写死的两个值进了 tokens；带回设计系统的硬规则文件。
- 修正：同步不再跳过本设备写过的密文包（已有的按包编号去重）。
- 已知限制：OpenCode 与 DeepSeek Harness 的对话记录不交给回合结束的挂点，以你名义的改动按「核对不了」处理（不撤回），仍只能写到「关于我」。

## 2.0.0-alpha.6

他住进更多宿主，也接上了你已有的东西；他闲下来时会自己去读；他的海跨设备。

- **四个宿主**：`qz connect` 一次接上本机的 Claude Code、Codex、OpenCode 与 DeepSeek Harness。OpenCode 的插件放进它的配置目录由它自己加载，插件自己登记工具通道，不改你的配置文件；DeepSeek Harness 在它的用户层补丁末尾加一段带标记的插入，撤下时你自己写的部分一字不动。治理面「宿主」页列出四个宿主。
- **他的海跨设备**：新设备 `qz pair join`，旧设备 `qz pair approve`，新设备等齐钥匙后成为同一个他。条目钥匙经 Hub 上可删除的封存通道到达；抹除一条，每台设备都销毁它的钥匙。接了 Hub 而同步失败或很久没走完时，状态栏显示「同步中断」，治理面总览显示上次同步时间。
- **SayIt 自动流入**：`qz sayit connect` 用 SayIt 的个人令牌接上，之后每五分钟增量拉取：一条记录一条往事，改了接替、删了抹除；落盘之后才上报游标，SayIt 上显示「已入海」。
- **把已有的东西带进来**：`qz bring <文件或目录>` 带进笔记、宿主的规则与记忆文件、ChatGPT 与 Claude 的对话导出（只取你自己说的话）；一批一个编号，`qz bring --undo <批次>` 整批撤回。
- **他闲时自己去读**：回想时他会记下一件好奇的事；空闲时一天至多一次，借你的宿主只读地查（只许搜索与读网页，不许命令与写文件），读到的要点带出处，作为只作参考的往事。`qz reflect --explore` 立即去读，`qz reflect --quiet-hours 23-8` 设不打扰的时段。治理面「他」页新增「他独处时」：他读到什么、好奇什么、想先提什么，节律写成两句话来选。
- **交办做完先等你拍板**：验收通过的改动先停在它自己的工作树里，桌面通知上「合进去 / 不要」，或终端里 `qz approve`；状态栏与总览显示几件事等你。
- **移除**：受管运行的四个 node 钩子脚本、只为它们存在的两个守护进程方法与按运行签发的钩子令牌；沙箱里不再有任何通往守护进程的令牌与地址。
- 已知限制：根私钥仍未用口令包裹（良知每次写入都要它签名，包裹前需要先改成由设备子钥签名）；OpenCode 与 DeepSeek Harness 的对话记录不交给回合结束的挂点，以你名义的改动按「核对不了」处理（不撤回），仍只能写到「关于我」。

## 2.0.0-alpha.5

方向转变：Quetzalcoatl 不再做自己的对话客户端，而是住进你已经在用的宿主里。对话和推理永远在宿主里（目前是 Claude Code 与 Codex），我们只负责他的「海」：人格、价值、关系与记忆。

- **接上 Claude Code 与 Codex**：安装的最后一步自动执行 `qz connect`，本机装了哪个宿主就接哪个：装入插件（钩子、工具通道、斜杠命令），Claude Code 还写好状态栏。Codex 第一次要在 `/hooks` 里信任一次钩子。会话开始送入他的核心，每次提交带上相关的往事，压缩对话后重新送入；守护进程不在时宿主照常工作。`qz doctor` 逐项核对，`qz connect --undo` 一步撤下。
- **在对话里记住、纠正、别再提、忘掉**：说一句话就行，也有 `/quetzalcoatl:remember` 等斜杠命令。改动要你亲口说才算数，回合结束时与对话记录核对；模型自己想记的只作参考。「凭什么」列出带进来的条目与出处，「记了什么」列出这个会话留下的改动；回合结束显示「记下了 N 条」。
- **无痕**：说「这段无痕」或在目录里放 `.quetzalcoatl-off-record`，状态栏显示无痕，这一段什么都不留。
- **初见**：头几次会话里，他会在不打断你的前提下问两三件以后用得上的事。
- **他闲下来时会回想**：你离开宿主半小时以上时，守护进程借你自己的 Claude Code 非交互地回想最近的相处，提议经仲裁器才沉淀（往事即时写入，性情与核心价值要证据够）；守护进程自身不调用模型。回想时若有话想说，下次见面开场提一句，一天至多一次。`qz reflect` 立即回想，`qz reflect --quiet` 关掉先开口。
- **在宿主里交办**：`/quetzalcoatl:delegate` 把要做完的事交给后台，在独立工作树里做、在洁净室里验收，`/quetzalcoatl:delegate-status` 查进展。
- **治理面**（`qz open`）：只看和签。总览、他、我、我们、往事、底线、宿主、设备、记录九页；每条往事可改、不主动提、抹除；底线写几条短句，输口令即签。没有输入框。
- **抹除是真删**：每条往事一把钥匙，抹除即销毁钥匙；本机库、预写日志、全文索引与检索索引里都不留正文。
- **他记下的东西靠得住**：良知的每次变更写进签名的事件链，启动时重放；强杀进程后重启仍在。密钥与身份文件分开存放。
- **带走与恢复**：`qz export` 导出人能读的「海」与签名事件，给了口令时再带上恢复包；`qz import` 在新机器的空目录里原样恢复。
- **官方 Hub**：`qz login` 不带参数即登录官方 Hub，第一次登录自动注册；有新版时状态栏提示，低于 Hub 要求的最低版本时暂停同步。
- **新的设计系统**：官网、Web 治理面与 Linux 治理面统一改用 Quetzalcoatl 设计系统；Linux 桌面端从三档对话客户端改成与 Web 同构的九页治理面。
- **移除**：`qz chat`、各端的输入框与对话记录、Web 控制台的长连接通道、Hub 的模型代理、浏览器端的 WASM 客户端、共享客户端核心与 UniFFI 绑定。macOS 与 Windows 只剩打开治理面的外壳。语音冻结。手机对话端撤销。
- 安全：Hub 中继拒绝小阶点公钥（全零签名冒充端点）。

## 2.0.0-alpha.4

Linux 桌面端的真机验收修复：

- **密度页图标**：三个密度页改为带图标的标题页（对话 / 网格 / 搜索），不再在标题栏显示 `image-missing` 红叉。
- **可执行的离线指引**：联系不上本机助手时，提示改为「在终端运行 `qz up`」（安装器已写好 systemd 用户单元），而不是内部二进制名。
- 守护进程运行时窗口显示「已连接 · 助手在运行」，并渲染真实会话、共享产物与运行进展。

## 2.0.0-alpha.3

修掉 alpha.2 在真实新人验收与 CI 里暴露的问题：

- **`qz open` 不再挂住调用方**：浏览器启动器过去继承 stdout/stderr，`qz open | tail`、CI 与脚本调用会一直等到启动器退出；现在子进程标准流全部置空并回收。
- **控制台不再「发送后毫无反应」**：守护进程用 `200 + {"kind":"error"}` 与 WebSocket `response` 帧表达拒绝（例如未配置模型），客户端现在把它显示成带标题的错误卡（本机登录 Claude Code / `codex login` / 显式 Bearer 三条真实路径），并保留重试。
- **WinUI 无障碍契约修正**：容器（标签页/列表）的键盘可达性由子项承载，禁用控件不再被误判为不可聚焦；审批行「批准 / 拒绝」显式 32px 触点。Windows runner 的真实 UI Automation 冒烟已全绿。
- **上游连接按解析顺序逐个尝试地址**：`localhost` 先解析到 `[::1]` 时，只绑 `127.0.0.1` 的本地网关不再被判为不可达。
- **CI 可重复性**：macOS 跑点迁到 `macos-15`（`macos-14` 已于 2026-11-02 退役）；新手用例改用短临时目录以免越过 `SUN_LEN`；安装器测试与宿主 `XDG_*` 解耦并新增「尊重 XDG_CONFIG_HOME」用例；Go Hub 集成用例串行化，消除并行抢端口导致的偶发红。
- **安装器**：PowerShell 健康检查改为精确版本令牌（预发布不得冒充正式版），并补对应用例。

## 2.0.0-alpha.2

修复首个预发布的新手安装缺口：

- **Web 控制台随包安装**：Linux CLI 包里现在带 `bin/web/`，安装器会就位/卸载它；装完 `qz up` 即可在打印的地址打开控制台。
- **`qz open` 可用**：有桌面时打开默认浏览器，没有桌面时打印地址；`qz up` 成功时也会打印控制台地址。
- **未配置模型时的提示**：`qz chat` 现在返回单一的 `MODEL_NOT_CONFIGURED` 并提示去「控制台 → 模型」填 Key，不再发起上游请求，也不再出现重复的凭据代理前缀。
- 发版门禁：签名前对照安装器内嵌公钥校验、标签版本不一致直接失败、自动把含 `-` 的版本标为预发布、断言六个资产齐全；官网 `/api/releases/latest` 只选本品牌且已签名的发布，V1 排除，稳定版缺失时回退到最新预发布并带标记。

## 2.0.0-alpha.1

首个可安装的 `Quetzalcoatl` V2 预发布，用于验证签名发版流水线与 Linux/Web 端到端安装。

**本版包含**：签名 HLC 状态脊柱、盲微内核、`quetzalcoatl-ewave` 良知核、无容器沙箱与零凭据代理、
`iroh 1.5` 组网与 Go `quetzalcoatl-hub`（认证/Packfile/CAS 租约/中继/QAD/零日志模型网关）、`openmls`
群组协同、通道族与 SayIt 吸纳、五个领域包、`qz` CLI、Linux GTK4 桌面端、Web 控制台、macOS/Windows
原生端源码与单元测试、官网与签名安装器。

**尚未包含**（阻塞项，待虚拟机恢复后补齐）：iOS 与 Android 原生客户端（Tasks 5.1/5.2）；
macOS `swift test`、Windows WinUI 完整构建与 UIA 冒烟、Windows/macOS 的签名二进制产物的原生运行验收；
`v2.0.0` 正式版将在移动端与三平台原生运行验收完成后发布。

**安装**：Linux / macOS 用 `curl -fsSL https://quetzal.plutokeating.beer/install | bash`；网页控制台
随安装启动；Windows 与 macOS 原生端在本版为源码 + 构建说明。
