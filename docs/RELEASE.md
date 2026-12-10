# 发版手册（Release）

本文是 `GleanIt` 的唯一发版操作手册：如何打 tag、需要哪个 Secret、每个资产是什么、
如何独立验证签名，以及出问题时如何回滚。自动化定义在
`.github/workflows/release.yml`，本地可先按第 6 节完整演练。

仓库 `Project.GleanIt`，项目 GleanIt，CLI `glit`。2.1.9 起包名与运行时采用 `gleanit`，
默认 `~/.gleanit`，不提供旧命令别名或目录回退。历史 tag 和签名原件保持原身份。

## 2.3.1 登录被打断后自动重试

- `glit login` 在 CausallyID 以 `login_required` 带原 `state` 回调时，同一回环监听自动重新发起一次授权；不属于当前尝试的回调不消费尝试。依据 eWave `20-engineering/docs/causallyid-login-handoff.md`。
- 发行仍为 Linux x64 / arm64；本版使用轻量 tag（本机没有签名 tag 用的 GPG 密钥），资产签名照常由 `RELEASE_SIGNING_KEY` 完成。

## 2.3.0 证据驱动的自动记忆演化

- 普通经历继续自动沉淀；用户当前消息中的具体原话可作为可逆变化证据，必须由宿主登记到当前会话，并与目标或新内容主题重叠。
- 偏好与普通记忆可自动形成、接替和停止主动召回，来源标记为 `owner_evidence`；后台反思可纠正过时普通记忆，但不能使用空证据或修改更高权威层。
- 物理抹除、`ROOT`/`OPERATOR` 签名与跨产品授权边界不变。
- 发行仍为 Linux x64 / arm64；签名 tag 与正式发布由维护者确认。

## 2.2.2 把修复推进到 stable

- 与 2.2.1 相同的代码；本版只为让 stable 轮转到含跨纪元封包修复的 2.2.1。

## 2.2.1 跨纪元封包与同步状态修复

- 封存检查点按事件自身纪元分段封包；启动时识别并退回历史混纪元包再按纪元重建。事件签名、序号与哈希链不变。旧版产物会让对端整包拒收，第二台设备永久停在旧水位。
- `glit status` 的 `fabric_data_sync` 改取账号网络视图，`registry_standby` 表示已验成员但没有外部通道租约；移除无来源的 `last_sync_cursor` 与 `highest_seen_epoch`。
- `glit pair start` 只在旧邀请尚未被 join 时复用；云端冲突时作废旧意图并开新邀请一次。
- 发行按现有 writer 轮转：新版进 preview，旧 preview（`2.2.0`）进 stable，默认安装从此拿到 `2.2.0` 或更高。

## 2.2.0 默认直连、群签名候选与原生入站

- 默认路径改为账号 OAuth + Registry DirectIp；旧 Hub 账号/Pack/群定序/云恢复/Webhook 拉取
  不再默认启用，`glit up`/`gleanitd` 不再接受 `--fabric-hub` 等旧参数。
- 群只把签名授权、候选顺序、head/摘要与短期签名地址 presence 交给元数据服务；正文与原件
  经授权成员 DirectIp 交付，云端不仲裁 MLS epoch。手工交接只含邀请元数据/摘要/发起端公钥与地址；
  Welcome/ratchet 由加入方凭一次性 permit 经 DirectIp 向发起端取回。作者离线后，已持久化原件的
  其他授权成员可补拉。
- 入站支持 Telegram bot poll、飞书企业自建长连接、钉钉 Stream；通用 push Webhook/企微 XML/IMAP
  不在本版联网入站范围。
- 官方侧：`gleanit-runtime` 登记 RFC 8252 回环回调；`gleanit-api` 补齐 onboarding/名册路由；
  QAD 服务端修复 3× 反放大预算丢弃 CRYPTO 且不重传的问题（保留 RFC 9000 限制，预算不足不推进
  偏移，按 ACK/PTO 重传）。官方 UDP 7842 已从两个外部网络取得 `global_v4`，证据见
  `docs/deploy/evidence/2026-12-08-official-oauth-login-and-api.md`。
- 2.2.0 面向全新安装，不提供 2.1.9 旧 Hub 的迁移或兼容路径；旧 Hub 服务与 `sync.quetzal`
  入口已停用。维护者本机开发环境的历史数据通过一次性手工操作保留，不是产品支持的升级流程。
- 发行文件为 `gleanit-2.2.0-linux-{x64,arm64}.tar.gz`；旧发行原件与 tag 不重标。
- 验收证据与剩余项见 `.opencode/plans/2026-12-08-group-migration-status.md`。

## 2.1.9 全新命名切换

- 构建一次 Linux x64 / arm64；签名一次；两发布 job 下载同一个 `release-bundle` artifact。
- 包内必须是 `bin/glit`、`bin/gleanitd`、`bin/gleanit-sandbox-exec`、`bin/gleanit-tray` 与 `bin/web/`。
- 新 reader/writer 只接收 `gleanit-*` 包。先准备并验签新原件，再由管理员通过既有受控路径撤回旧两槽；保留 generation、lastSequence、回执和禁发记录，不重置索引。
- 部署 reader、放行新包 writer 和发布正式 `/install` 在同一切换阶段完成。新 reader 不得指向旧包；切换前不发布新安装脚本。
- 本机验收仅在私有 HOME、无 DISPLAY/WAYLAND、独立或禁用 DBus 下运行，设置 `GLIT_NO_BROWSER=1`、`GLIT_NO_USER_SERVICE=1`；不打开用户桌面窗口。
- 当前验收证据与未完成项记录在 `docs/deploy/evidence/2026-12-06-gleanit-glit-rename.md`。

> 红线：维护者确认并推送新 tag 后，原 run 才获准自动留档。任何自动化都不得代替人工确认
> `main` 已通过 CI；`release.yml` 本身不做 `git push`。

## 1. 信任根与所需 Secret

| 项目 | 值 / 位置 |
| --- | --- |
| 签名算法 | Ed25519（PKCS#8 PEM 私钥，`openssl pkeyutl -sign -rawin`） |
| GitHub Secret | `RELEASE_SIGNING_KEY`（仓库 Settings → Secrets and variables → Actions） |
| 内置公钥（安装器） | `QbWLzC1yhOWroLTHtHiAAvVWq1UtWDiQP--D9wHaLU8`（raw 32 字节 base64url） |
| 公钥落点 | `scripts/install.sh`、官网 release-signing 文档 |

- Secret 只注入 `sign` job。只有 `publish-github` 获得 `contents: write`；两个发布 job 均不持签名私钥。
- `scripts/gen-sums.sh` 把 `RELEASE_SIGNING_KEY` 写入 `0600` 临时文件后使用，不打印私钥。
- **发版前的信任根硬门禁**：`sign` job 先运行 `scripts/check-release-key.sh`，把 Secret 派生
  的 raw-32 公钥与 `scripts/install.sh` 内置的生产公钥逐字比较，不一致立即失败。`gen-sums.sh --check` 只能证明签名没坏，这一步
  才能证明「用户机器上的安装器认得这把钥匙」。
- 签名完成后、上传前，`sign` job 还会用**未做任何 test-pubkey 覆盖**的
  `scripts/install.sh` 从本地静态服务安装 `dist/` 里的真实 `linux-x64` 包，并断言
  `glit --version` 精确等于发布版本。信任根分叉或资产布局漂移都会在这一步失败。
- **轮换密钥**必须同一次变更内同步：Secret、`scripts/install.sh`、官网文档，以及已发布
  Release 的说明。旧公钥无法验证新签名，混用会让所有安装失败。
- 私钥绝不入库；本地演练必须用一次性的 throwaway key（第 6 节）。

## 2. 发版前检查

1. `main` 的 CI 全绿（见第 7 节矩阵）。
2. `CHANGELOG.md` 顶部有 `## <version>` 小节；`release.yml` 会把它作为 Release 正文，
   缺失或为空时 `publish-github` 失败，不阻塞 R2 目标。
3. 版本一致性：`Cargo.toml` 的 `[workspace.package] version` 必须与待发版本**完全相等**。
   - 推 tag 时若不相等，`sign` job 直接失败，绝不把 `2.0.0-alpha.1` 的二进制标成 `v2.0.0`。
   - `workflow_dispatch` 演练只告警，并跳过「从 dist 安装」那一步（版本号不同无法通过精确版本检查）。
   - 安装器的健康检查同样按 `v?` 锚定的完整版本令牌比较：`glit 2.0.0-alpha.1` 不能满足 `2.0.0`。
4. Rust 工具链由 `rust-toolchain.toml` 固定（`1.99.1`，含 clippy/rustfmt）；CI 的
   `rustup show` 会读取该文件，本地与 CI 使用同一版本，避免 clippy 漂移。`Cargo.toml` 的
   `rust-version = "1.99"` 是 MSRV 下限，不是 CI 使用的版本。
5. 本机可复现的宿主门禁（与 CI 的 `rust` job 等价）：

   ```bash
   cargo deny check licenses bans sources
   cargo fmt --all -- --check
   cargo clippy --workspace --all-targets -- -D warnings
   cargo test --workspace
   bash scripts/tests/install_verify_sig.test.sh
   bash scripts/tests/gen_sums.test.sh
   bash scripts/tests/docs_links.test.sh
   ```

## 3. 打 tag 与触发

```bash
git checkout main
git pull --ff-only
git tag -s v2.0.0 -m "GleanIt 2.0.0"   # 签名 tag；无 GPG 时由维护者决定是否用轻量 tag
git push origin v2.0.0                       # 需维护者显式授权
```

- 仅对新建、不移动的 `v*` tag 构建。维护者应限制 tag 创建者、禁止覆盖和删除。当前 Linux-only 发行在首个 attempt 构建两件运行时包，验签后将两件包与两件签名元数据上传为不可覆盖的 `release-bundle`。`publish-github` 和 `publish-r2` 各自只依赖 `sign`，从原 run 按同一个数字 artifact ID 下载；archive digest 不符即失败。两端在消费前均按安装器公钥、源提交、tag、清单和实际文件再验证。GitHub 的 prerelease 标记按版本后缀确定，不参与 R2 渠道选择。
- `workflow_dispatch`（输入 `version`，例如 `2.0.0`）：同一套构建与签名，**不创建 Release**，
  资产以 `release-bundle` workflow artifact 形式保留 30 天，用于演练。
- 演练同样需要 `RELEASE_SIGNING_KEY`；没有 Secret 时 `sign` job 会以明确错误失败，
  绝不产出未签名资产。

### 发布失败：只重试原 run 的目标 job

在 Actions 中打开原 run 的失败发布 job，选择 **Re-run this job**（或 `gh run rerun <run-id> --job <job-id>`）。核对 tag、commit、run ID、`sign` 输出的 artifact ID；不新派发 workflow、不重跑所有 job、不从另一个目的地取包。签名包过期（保留 30 天）、签名前失败或无法确认 ID 即停止，由维护者决定后续版本，不移动原 tag。

- GitHub：先建 draft；同名对象只有状态为 uploaded、大小与服务端 SHA-256 全部相符才复用。只补缺失文件，回读确认四件原件后再公开。冲突、starter、摘要缺失或应答中断时停止；检查该 release 的资产与原 artifact 后，仅重试 GitHub。脚本不删除或覆盖资产，R2 状态不变。
- **v2.1.8 已完成生产 R2/GitHub 发布及 Linux x64 正式域安装、验签、daemon 与记忆写读验证**，见[发行 run 47639185819](https://github.com/PlutoKeating/Project.GleanIt/actions/runs/47639185819)。两端消费同一 artifact `15983392486`，四件正式原件已逐字节核对；本次频道为 stable=2.1.6、preview=2.1.8。`publish-r2` 在同一个 job 内生成 plan，再调用 `python3 scripts/release_writer.py publish "$RUNNER_TEMP/gleanit-release.json" dist`。仅该步骤取得现有受保护 `gleanit-official-release` environment 的 `GLEANIT_PUBLISH_TOKEN`，经正式域写入 `gleanit-api`；保持现有逐批审批、私有 `RELEASES` 绑定与发行窄路由。仅重试原 run 的失败目标；旧 run 不会获得新 workflow。arm64 原生运行、systemd 自动启动与真实宿主安装未验。
- Writer 输入：`schemaVersion:1`、`product:gleanit`、`version`（含 v）、`sourceCommit`、`runId`、`artifactId`、`manifestSha256`（原始 `SHA256SUMS` 字节）、`files`。四个 file 各有 `name`、`key=files/<tag>/<name>`、`size` 和小写十六进制 `sha256`。只接受精确的 Linux 双架构集合，拒绝旧包名、缺件、额外文件与重复。原签名文本不转码，plan 不作为发布对象。run / artifact ID 作追踪，不是凭据或发布序号。
- writer 只能写 GleanIt **独立私有发行桶**。写入必须传 R2 原生 SHA-256；复用对象前核对原生摘要与大小，异字节拒绝覆盖，完整回读核验后才条件更新 `channels.json`。由 writer 分配序号、处理代数竞争和幂等重试，不从 tag 后缀推导槽位。初始化、发布/撤回/清理的凭据隔离与故障恢复见[写入合同](../services/gleanit-api/RELEASE_WRITER.md)。

## 4. 资产清单（名称稳定，安装器依赖）

### 2.1.8 历史发行边界

2.1.8 的发行使用当时的源码、包名与命令，不以本页的新示例重标历史原件；原操作手册见 [2.1.8 标签版本](https://github.com/PlutoKeating/Project.GleanIt/blob/v2.1.8/docs/RELEASE.md)。以下记录保留其实际范围。
`2.1.7` Windows x64 打包失败，未签名也未发布，原 tag、run 与未签名 artifact 保留。
当前工作流只将 Linux 双架构包列入签名依赖；`bin/web` 作为运行时必需资源构建并内嵌，不产出独立 Web 包。
Windows/macOS、独立 GTK4、Hub 和 dsh 包均不参与本次发行；不修复或验证 Windows 安装器。
GitHub 与 R2 消费同一 run 的 `release-bundle`，只有各目标实际回读成功才算对应发布完成。
按现有 writer 轮转，若发布前仍为 stable=`v2.1.5`、preview=`v2.1.6`，成功后是
stable=`v2.1.6`、preview=`v2.1.8`；默认安装不会因此选择 `2.1.8`。新版本可显式安装：

```bash
curl -fsSL https://gleanit.plutokeating.beer/install | bash -s -- --version 2.1.8
```

群状态不提供 OpenMLS 0.8 旧快照迁移或旧客户端兼容，新格式只验证同版本恢复。
旧程序不能读取新版写出的群快照；恢复须保留全部新写入并使用支持当前格式的程序，
不能通过清空 home、回退旧备份或自动重建群处理。细则见 [群组存储边界](ARCHITECTURE.md#10-群组)。
完整跨设备 DirectIp 大 Pack、gossip、严格 NAT 联合验收仍未完成；本次发包不改变该边界。

下表描述新命名下的打包位置；本轮仅产出 Linux 两个 CLI bundle、`SHA256SUMS` 和 `SHA256SUMS.sig`。其他平台行仅供源码接线，不表示本次已发行。

`arch` 取值固定为 `x64` / `arm64`（与 `scripts/install.sh` 的架构识别一致；
`x64` 对应 Go 的 `amd64`）。

| 资产 | 内容 | 消费者 |
| --- | --- | --- |
| `gleanit-<version>-linux-x64.tar.gz` | `bin/glit`、`bin/gleanitd`、`bin/gleanit-sandbox-exec`、`bin/gleanit-tray` | `scripts/install.sh`（Linux x86_64） |
| `gleanit-<version>-linux-arm64.tar.gz` | 同上，aarch64 构建 | `scripts/install.sh`（Linux arm64） |
| `gleanit-<version>-hub-linux-x64` | `CGO_ENABLED=0` 静态 `gleanit-hub` | Hub 运维手工部署 |
| `gleanit-<version>-hub-linux-arm64` | 同上，arm64 | Hub 运维手工部署 |
| `gleanit-<version>-linux-desktop-x64.tar.gz` | `bin/gleanit-desktop`、`share/applications/*.desktop`、`share/icons/...` | Linux 桌面用户手工安装 |
| `gleanit-<version>-web.tar.gz` | `surfaces/web` 的 `npm run build` 输出全部静态文件（根为 `index.html`） | 自托管 Web 控制台 |
| `gleanit-<version>-windows-x64.zip` | Windows 完整运行时（`GleanIt.App.exe` 治理外壳、`glit.exe`、`gleanitd.exe`、沙箱包装器、Web 治理面） | Windows 便携使用 |
| `gleanit-<version>-windows-x64-Setup.exe` | Velopack per-user 安装器 | Windows 双击安装 |
| `gleanit-<version>-windows-x64-full.nupkg` | Velopack 更新包 | 自动更新 |
| `gleanit-<version>-windows-arm64.zip` | Windows arm64 便携 CLI 与 tray | Windows arm64 用户 |
| `gleanit-<version>-windows-arm64-Setup.exe` | arm64 安装器 | Windows arm64 安装 |
| `gleanit-<version>-windows-arm64-full.nupkg` | arm64 更新包 | 自动更新 |
| `gleanit-<version>-dsh-bundle.tgz` | 标准 dsh 适配包 | `dsh plugin add` |
| `SHA256SUMS` | 每个资产一行 `<sha256>  <文件名>`，外加 `commit <40-hex> <tag>` | 安装器、镜像 Worker、人工复核 |
| `SHA256SUMS.sig` | `SHA256SUMS` 的 Ed25519 签名（base64 文本） | 安装器、人工复核 |

- **Windows 发布完整运行时与安装器**：x64 与 arm64 都产出便携 zip、Velopack `Setup.exe` 与
  `full.nupkg`；x64 的 `Setup.exe` 以 `GleanIt.App.exe`（GleanIt 窗口）为主入口，
  arm64 的 WinUI 外壳仍待验证机。未启用 Authenticode，下载页与 Release 正文写明 SmartScreen 可能提示。
- **macOS 本轮也不发二进制资产**：SwiftPM 构建由 `macos-15` CI 验证，但 Developer ID 签名
  与公证未接入；Release 只有 Linux/Web/Hub/Windows 资产。
- **Web 资产是治理面**：`gleanit-<version>-web.tar.gz` 是守护进程同源托管的治理面静态资源（`glit open` 打开）。
- **不发布 npm**：`release.yml` 只把 dsh 适配包打成 `gleanit-<version>-dsh-bundle.tgz`
  挂在 Release；npm 发布需要凭据，未包含在流水线里。
  正式域读取发行不查询 npm，也不使用 npm 版本封顶。

### Linux 桌面包的安装方式

```bash
tar -xzf gleanit-<version>-linux-desktop-x64.tar.gz -C "$HOME/.local"
# 得到 ~/.local/bin/gleanit-desktop 与 share/applications、share/icons
export PATH="$HOME/.local/bin:$PATH"
gleanit-desktop --self-test --demo-rows   # 无头自检；正常启动直接运行 gleanit-desktop
```

桌面端依赖目标发行版的 `libadwaita-1 >= 1.9`（见第 7 节系统库下限）。

### 官网 `/api/releases/latest` 的选择规则

`gleanit-api` 从私有 `RELEASES` 桶的 `channels.json` 取 stable，槽为空才取 preview，两槽都空返回 404；损坏的槽返回 503。`/api/releases` 给下载页列出已授权的完整版本与同域 `/dl/` 地址。Linux 安装器单独使用下面的架构级查询，不解析 latest。索引、对象路径和校验字段见 [R2 合同](../services/gleanit-api/README.md#绑定与资源)。

### Linux 安装脚本的候选只读合同

**状态：reader 与 installer 已合入本地候选，联合验收待执行；不要部署。** 下列端点及实际 Pages `/install` 须在同一候选上验收，之后另行申请切换。
唯一正式前缀为 `https://gleanit.plutokeating.beer/api/distribution/v1`。Worker 必须从自己的已发布快照和对象读取；不得请求时回源 GitHub/npm，不返回跳转、HTML、临时外链或客户端可指定的下载 URL。

| GET 路径（前缀之后） | 成功响应 |
|---|---|
| `/channels/{stable或preview}/linux-{x64或arm64}` | 200 `text/plain`；严格一行 ASCII：`v1 <channel> linux-<arch> <tag或none>` 加一个 LF，各字段一个空格。例如 `v1 stable linux-arm64 none`。字段须与路径一致。 |
| `/releases/<tag>/SHA256SUMS` 及同目录 `SHA256SUMS.sig` | 200；同一不可变 tag 的原始签名清单及其 Ed25519 base64 签名。 |
| `/releases/<tag>/gleanit-<去v版本>-linux-<arch>.tar.gz` | 200；允许对同一文件续传（206）。返回签名清单中同名文件的原始字节。 |

curl 和 wget 都要求索引、清单、签名的最终 HTTP 状态为 200。即使 206 的正文恰好是完整的 `none` 记录，也必须停止；只有包下载接受 206 续传。

频道由维护者按发行顺序在索引中指定。首迁分配 stable=`v2.1.5`、preview=`v2.1.6`。`tag` 是 `v` 加三段 SemVer，可带预发布标识，不含 `+` 构建元数据；后缀不决定频道。`none` 仅表示完整发布快照确认该频道当前无本架构包；存储故障、签名/对象不完整或无法读取索引一律返回错误。更新顺序：先发布验签完成的不可变对象，再切换索引。错误（含 404）不能翻译为 `none`。

默认查询 stable，仅在匹配的 `none` 时查询同架构 preview，并在安装前向 stderr 报实际 tag 与原因。`--channel preview` 不尝试 stable。`--version [v]X.Y.Z[-预发布]` 跳过索引，严格按 tag 取三个文件；命令行优先于 `GLEANIT_VERSION`。自动选版不会覆盖已登记的较高版本；要降级须显式钉住目标版本。旧收据跨 prefix 共用，所以升级前会隔离运行目标 `glit --version` 核对收据。缺少 `timeout`、无法创建网络命名空间或收据不符时也须显式钉住。

`--cn`、`--no-cn` 和 `--mirror` 保留为不改源的兼容开关。`--mirror` 可不带值，也可带官网 HTTPS origin（`gleanit.plutokeating.beer`，可用等号）；自定义 URL 在发请求前拒绝。`GLIT_SITE`、`GLIT_CN_MIRROR`、`GLEANIT_CN` 不能改源。打包 CI 的 `GLIT_RELEASE_BASE` 仅允许显式版本和单个 `http://127.0.0.1:端口[/目录]`；清单 tag、内置公钥和摘要校验不变。测试公钥还须双重显式开关，只能用于回环夹具。

并发安装可以分别下载和验签。写入同一 prefix 前，安装器用 Linux `flock`（util-linux）独占锁定该目录，在锁内重新核对已装版本。备份、替换、健康检查、失败回滚及成功写入版本收据都在锁内完成；取锁失败不替换程序。

安装后自动接入会调用第三方宿主 CLI（dsh 可尝试按包名取插件）。仅在隔离外网的 Linux 用户/网络命名空间内执行这个可选步骤；隔离不可用或宿主缺插件时可稍后单独运行 `glit connect`，后者可能访问网络。已启动守护进程的正常运行流量不属于发行下载协议。

后端可复用 `scripts/tests/install_resolution.fixture.sh` 中的响应与请求序列；从仓库根运行 `bash scripts/tests/install_verify_sig.test.sh`。更严格的 Linux 验收运行 `bash scripts/tests/install_network.test.sh`：只启用 loopback，并记录和检查整棵进程树的 IP 目的地（需 unshare、ip、strace）。成功须验签并执行本地安全包的版本检查；索引/传输/验签/摘要错误不得改装、换源或换频道。

### 发行联合验收

从最终集成提交执行，当前未验。记录最终 commit、writer commit、两版签名清单的 commit 行和摘要、索引 generation/sequence、实测架构与退出码；不要用以前分支的结果代替。

本地集成基线 `a647eadb` 已含 reader、installer、主题和发行生产者；本次合入 writer `35115de9` 并接入独立的 R2 job。未合入并行的设备、行为或传输分支。集中验收按[逐面主题清单](../packages/design-system/THEME-QA.md)补录深色与晨光偏好、官网安装命令及断开公网后的本机治理面；GitHub 留档不作为运行时下载源。

1. **离线夹具与构建入口**：Linux、Node 24/npm、Bash、curl 和 GNU wget、Python 3、tar、OpenSSL（Ed25519）、Perl、sha256sum、util-linux（flock/unshare）、iproute2、strace；需要允许用户及网络命名空间，能运行本地 workerd。先准备锁定依赖，从最终提交的仓库根执行（均不部署）：

   ```bash
   bash scripts/tests/official_release_final.sh fixtures
   ```

   `build:pages` 含产物检查；`build:worker` 含 workerd/R2 安装夹具及打包 dry-run。网络门禁包住整个安装器套件；退出 77 表示环境阻塞，不能算通过。夹具使用临时测试钥及安全桩 `glit`，不能证明真实发行包可装。

2. **实包联通**：从公开 GitHub Release 取得首迁 `v2.1.5`、`v2.1.6` 的原始 `SHA256SUMS`、`.sig` 及清单内**全部**原件，不能只取 Linux 包。此项只需内置公钥，无需生产签名私钥或 GitHub token。下面的入口会核对两个普通 tag、原始成功 workflow run、未过期的 `release-bundle` artifact ID、15 件 GitHub 摘要、Ed25519 清单与 commit 行，并在目标目录生成两份 writer plan；目标目录在仓库外且可断点复用已核对的原件：

   ```bash
   bash scripts/tests/official_release_final.sh public "$WORK/public-releases"
   ```

   随后用最终 writer 导入独立本地 R2 或获准的隔离测试桶，按原件 SHA-256 上传，校验全部对象后发布两槽索引。不要指向生产桶。将隔离测试机的正式主机名解析到测试 TLS 入口，证书须受该机信任；`/install`、下载页接 Pages 产物，发行路径接绑定该桶的 reader。不改公网 DNS、Pages Git 设置或生产 Route。

   按[写入合同](../services/gleanit-api/RELEASE_WRITER.md)准备空的本地绑定、回环 origin 与临时发布令牌，再运行 `bash scripts/tests/official_release_final.sh archives "$WORK/public-releases/v2.1.5.json" "$WORK/public-releases/v2.1.5" "$WORK/public-releases/v2.1.6.json" "$WORK/public-releases/v2.1.6"`。此入口经真实 runner 导入并逐件核对 30 个对象，拒绝指向生产。

3. **从用户入口验收**：GET `/install` 须为 200 明文、逐字节等于源码。分别在 x64、arm64 的一次性 Linux 环境中，用该响应安装，禁止对外网出站，不设置测试公钥、`GLIT_RELEASE_BASE` 或伪造架构；用隔离 HOME、`GLIT_SKIP_SERVICE=1 GLIT_SKIP_CONNECT=1`。对照原始清单，在下载页和终端核对默认 stable、显式 preview、当前槽内 tag 钉版，记录实际 `glit --version`。只有清单确认该架构缺包或空槽才允许默认补位，并须报实际版本和原因；无相应实包的架构不得记为安装通过。核对响应字节摘要、Ed25519 签名、Range 续传、每次请求的目标；不允许 GitHub/npm/旧域回源或跳转。撤回一个槽后该 tag 应返回 404；在隔离桶中模拟缺件应返回 503，不补位、不修改已安装版本。实包、原生执行环境、writer 或绑定未就绪时保留未验项；只在全部完成后申请生产切换。

## 5. 验证签名（任何人、不依赖 GitHub 账号）

```bash
TAG=v2.2.0   # 示例：须已发布并在授权槽中，且签名清单包含该架构
ASSET="gleanit-${TAG#v}-linux-x64.tar.gz"
BASE="https://gleanit.plutokeating.beer/api/distribution/v1/releases/$TAG"

curl -fsSLO "$BASE/SHA256SUMS"
curl -fsSLO "$BASE/SHA256SUMS.sig"
curl -fsSLO "$BASE/$ASSET"

# 内置公钥 -> SPKI PEM（raw 32 字节前加 302a300506032b6570032100）
PUB=QbWLzC1yhOWroLTHtHiAAvVWq1UtWDiQP--D9wHaLU8
python3 - "$PUB" > release.pub <<'PY'
import base64, sys
raw = base64.urlsafe_b64decode(sys.argv[1] + "=" * (-len(sys.argv[1]) % 4))
der = bytes.fromhex("302a300506032b6570032100") + raw
print("-----BEGIN PUBLIC KEY-----")
print(base64.b64encode(der).decode())
print("-----END PUBLIC KEY-----")
PY

openssl base64 -d -A -in SHA256SUMS.sig -out SHA256SUMS.sig.bin
openssl pkeyutl -verify -pubin -inkey release.pub -rawin \
  -in SHA256SUMS -sigfile SHA256SUMS.sig.bin

grep "  $ASSET\$" SHA256SUMS > "$ASSET.sha256"
sha256sum -c "$ASSET.sha256"      # macOS: shasum -a 256 -c "$ASSET.sha256"
```

顺序必须是**先验签、再核哈希**：反过来的话，不可信的清单就能定义「什么算正确」。
`release.yml` 在上传前执行 `scripts/gen-sums.sh --check`，对签名、commit 行与逐文件哈希
做同一套校验；任何不一致都会让 job 失败。

## 6. 本地演练（不推送、不建 Release）

只验发布者适配层：`python3 -B scripts/tests/release_producer_test.py -v`（Python ≥ 3.11、OpenSSL）。合成 13 件资产经真实 `gen-sums.sh` 签名，验证 15 件 writer 输入；以本地 GitHub 替身演练上传中断及冲突。它不运行跨平台构建、GitHub Actions 或云端写入。

演练使用与 CI 相同的命令，只把签名密钥换成一次性密钥，产物落在仓库外的临时目录
（避免 `dist/` 变成脏文件）。

```bash
set -euo pipefail
mkdir -p /tmp/opencode
WORK=$(mktemp -d /tmp/opencode/glit-release-dryrun.XXXXXX)
VERSION=2.0.0
DIST="$WORK/dist"
mkdir -p "$DIST"

# 1) 一次性 Ed25519 密钥
openssl genpkey -algorithm ed25519 -out "$WORK/release.pem"
PUB=$(openssl pkey -in "$WORK/release.pem" -pubout -outform DER \
  | tail -c 32 | openssl base64 -A | tr '+/' '-_' | tr -d '=')

# 2) CLI 包（与 release.yml 的 linux-x64 job 相同）
cargo build --release -p gleanit-daemon --bins \
  -p gleanit-sandbox --bin gleanit-sandbox-exec
STAGE="$WORK/stage/gleanit-$VERSION-linux-x64"
mkdir -p "$STAGE/bin"
cp target/release/glit \
   target/release/gleanitd \
   target/release/gleanit-sandbox-exec "$STAGE/bin/"
chmod 0755 "$STAGE/bin/"*
tar -czf "$DIST/gleanit-$VERSION-linux-x64.tar.gz" -C "$STAGE" .

# 3) Hub / 桌面 / Web 资产（glibc 目标机才需要 GTK 开发包）
(cd hub && CGO_ENABLED=0 go build -trimpath -ldflags "-s -w" \
  -o "$DIST/gleanit-$VERSION-hub-linux-x64" ./cmd/gleanit-hub)
cargo build -p gleanit-desktop --release
DS="$WORK/stage/gleanit-$VERSION-linux-desktop-x64"
mkdir -p "$DS/bin" "$DS/share/applications" "$DS/share/icons/hicolor/scalable/apps"
cp target/release/gleanit-desktop "$DS/bin/"
cp surfaces/linux/resources/org.gleanit.Desktop.desktop "$DS/share/applications/"
cp surfaces/linux/resources/org.gleanit.Desktop.svg \
  "$DS/share/icons/hicolor/scalable/apps/"
tar -czf "$DIST/gleanit-$VERSION-linux-desktop-x64.tar.gz" -C "$DS" .
(cd surfaces/web && npm ci && npm run build && tar -czf \
  "$DIST/gleanit-$VERSION-web.tar.gz" -C dist .)

# 4) 签名 + 自校验
bash scripts/gen-sums.sh "$DIST" --tag "v$VERSION" --key "$WORK/release.pem"
bash scripts/gen-sums.sh "$DIST" --tag "v$VERSION" --check --key "$WORK/release.pem"

# 5) 用本地 HTTP 假发布源证明发布布局可安装
mkdir -p "$WORK/srv/v$VERSION"
cp "$DIST"/* "$WORK/srv/v$VERSION/"
python3 -m http.server 18080 --bind 127.0.0.1 --directory "$WORK/srv" &
SERVER_PID=$!
trap 'kill "$SERVER_PID" 2>/dev/null || true' EXIT
BASE=http://127.0.0.1:18080/v$VERSION
H="$WORK/home"
HOME="$H" GLIT_PREFIX="$H/prefix" GLEANIT_HOME="$H/qzhome" \
  GLIT_RELEASE_BASE="$BASE" GLIT_TEST_RELEASE_PUBKEY="$PUB" GLIT_ALLOW_TEST_PUBKEY=1 \
  GLIT_SKIP_SERVICE=1 bash scripts/install.sh --version "$VERSION" --no-desktop
"$H/prefix/bin/glit" --version
```

预期：`gen-sums.sh` 打印公钥 sha256 指纹与资产数量；`--check` 打印
`every artifact matches SHA256SUMS`；安装器输出签名/sha256 已验证并安装成功；
`glit --version` 能正常返回。清理：`kill` 掉 HTTP server 后 `rm -rf "$WORK"`。

## 7. CI 矩阵与已知限制

| Job | Runner | 内容 | 门禁 |
| --- | --- | --- | --- |
| `rust` | ubuntu-26.04 | `cargo deny`、`fmt`、`clippy -D warnings`、`xvfb-run cargo test --workspace` | 阻断 |
| `go` | ubuntu-24.04 | `CGO_ENABLED=0 go build`、`go vet`、`CGO_ENABLED=1 go test -race`（race 需要 cgo） | 阻断 |
| `web` | ubuntu-24.04 | `surfaces/web`（typecheck + vitest + Playwright chromium）与 `website`（typecheck + vitest + prerender build）、文档链接、安装器与清单测试 | 阻断 |
| `linux-desktop` | ubuntu-26.04 | GTK4 release 构建 + `dynamic_link_and_ui`（ELF 动态链接 LGPL-2.1 + 无头 UI 契约） | 阻断 |
| `macos` | macos-15 | 最小治理外壳 `swift build` | 阻断 |
| `windows` | windows-2022 | 最小治理外壳 WinUI 3 App 构建；只容忍 runner 缺 Appx/PRI 任务这一已知缺口，C#/XAML/MSBuild 编译器错误一律阻断 | 阻断（窄例外） |

为什么 Rust 两个 job 用 ubuntu-26.04：`surfaces/linux` 的 `libadwaita` crate 开启了
`v1_9` 特性（`AGENTS.md` §4.1 要求 libadwaita >= 1.9），Ubuntu 24.04 软件源只有 1.5，
`pkg-config` 探测会直接失败。26.04 与仓库实际验证机一致（libadwaita 1.9.1 / GTK 4.22）。
Go / Web 等不依赖 GTK 的 job 仍固定在 ubuntu-24.04。

已知限制（诚实记录）：

- **Linux 桌面包的系统库下限**：`gleanit-<version>-linux-desktop-x64.tar.gz` 在
  ubuntu-26.04 上构建，要求目标发行版提供 `libadwaita-1 >= 1.9` 与兼容的 GTK 4 运行时
  （如 Ubuntu 26.04+、Fedora 42+）。CLI/Hub 包在 ubuntu-24.04 构建，保持更低的 glibc 下限。
- **移动端未交付**：iOS / Android 源码由计划 Task 5.1 / 5.2 落地；在源码出现前不存在
  可运行的移动端 job。`Deferred:` 到对应任务完成。
- **Windows App 的 Appx/PRI 依赖**：WinUI 3 App 需要 VS 2022 的
  `Microsoft.Build.AppxPackage.dll`。`windows-2022` 镜像通常自带 UniversalBuildTools，
  因此 CI 会真实构建；仅当失败日志**只**包含该缺失任务（无 `error CS####` / `XLS####` /
  `WMC####` / `XamlCompiler` / `error MSB####`）时才判定为已知环境缺口并给出警告，
  否则按真实编译错误失败。
- **Windows arm64 构建 `Deferred:`**：本仓库没有 Windows arm64 硬件/VM，WinUI 3 的
  arm64 交叉构建还依赖 arm64 MSIX 签名资产。当前只验证 x64 源码；恢复 arm64 验证机后
  再补 `Platform=ARM64` job（不改 `Platforms=x64` 的现有工程契约）。
- **arm64 CLI/Hub 构建**运行在 GitHub 托管的 `ubuntu-24.04-arm` 上；不再使用 qemu 交叉
  编译，因此没有交叉工具链漂移。若该 runner 标签在组织策略下不可用，需改为自托管 arm64
  runner 或启用 `cross`（会新增构建依赖，需单独评审）。
- **`cargo-deny` 未固定版本**：仓库没有 `cargo-deny` 的版本锁文件，CI 安装当前最新版。
  规则本身由 `deny.toml` 固定；若上游改变默认检查语义，按 PR 修复而不是放行。
- **Rust 工具链固定**：`rust-toolchain.toml` 固定 `1.99.1`（含 clippy/rustfmt），CI 的
  `rustup show` 读取同一文件。`Cargo.toml` 的 `rust-version = "1.91"` 只是 MSRV 下限；
  把 CI 钉到 1.91.0 需要独立 MSRV 验证（当前依赖图要求更高），`Deferred:` 到依赖图收敛后。
- **workflow 语法校验**：本机没有 `actionlint`；两个工作流已通过 YAML 解析与 SchemaStore
  `github-workflow.json` 的 JSON Schema 校验，首次推送后由 GitHub 实际执行复核。
- **Release 资产包含 Windows 安装器，不包含 macOS 安装包**：Windows 未启用 Authenticode（所有者 2026-12-01 决定）；沙箱优先使用随包的 mxc-sdk ProcessContainer 辅助进程；macOS 的 Developer ID 与公证仍未接入。

## 8. 回滚

1. **安装器自动回滚**：`scripts/install.sh` 在新版本 `glit --version` 健康检查失败时，会用
   `$GLEANIT_HOME/backup/` 恢复上一个版本的 `bin/` 并退出非零；`--uninstall --purge`
   会删除二进制、服务与状态目录。
2. **内容有误**：停止发布，由维护者批准修正版新 tag。保留 GitHub 已发布资产，不在失败恢复中删除、覆盖或重签。R2 撤回属于 writer 的独立授权动作。
3. **密钥疑似泄露**：立即停止发版，按第 1 节同步轮换公钥与 Secret，发布安全公告；旧版本
   仍可用旧公钥验证，但不再接受新签名。
4. **两端独立**：GitHub 留档成功或失败均不代表 R2 渠道已切换、已撤回或已清理缓存。按目标分别取得回读证据。
5. **正式域撤回**：由 writer 发布下一代 `channels.json`，清空或替换对应槽。reader 每次按当前索引授权，已不在任一槽的版本（包括直接钉版、Range 和条件请求）返回 404；已经下载的字节无法追回。不要覆盖已签版本的原件。
