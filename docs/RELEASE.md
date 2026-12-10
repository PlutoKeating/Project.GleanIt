# 发版手册（Release）

本文是 `GleanIt` 的唯一发版操作手册：如何打 tag、需要哪个 Secret、每个资产是什么、
如何独立验证签名，以及出问题时如何回滚。仓库没有 GitHub Actions：
发行在维护者本机打包、签名与发布（第 3 节），测试、门禁与演练也在本地（第 2、6 节）。`gleanit-api` 与官网由 Cloudflare 跟随 `main` 自动构建部署。

仓库 `Project.GleanIt`，项目 GleanIt，CLI `glit`。2.1.9 起包名与运行时采用 `gleanit`，
默认 `~/.gleanit`，不提供旧命令别名或目录回退。历史 tag 和签名原件保持原身份。

## 2.3.3 入站编辑消息不再卡在待处理

- 入站的编辑消息处理后在 inbox 记为完成；此前永远停在 Pending、每 5 秒被重新收录并占入站积压上限。写回失败不再被吞，会记日志并在下一轮只查询不重派。
- 发行在本机打包、签名，签名私钥与发布、晋升能力存在 Bitwarden；`scripts/release.sh vX.Y.Z --promote` 在真实宿主装机验证后把 preview 晋升 stable。官网只承诺 Linux x64 / arm64。

## 2.3.2 流水线只留发行

- 运行时与 2.3.1 相同。`release.yml` 只剩构建、签名、两端发布；测试与演练在本地（第 2、6 节）。发布后按 writer 轮转：stable=`v2.3.1`、preview=`v2.3.2`。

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
> 本地门禁已全过；发行脚本只推送 tag，不推送分支。

## 1. 信任根与所需 Secret

| 项目 | 值 / 位置 |
| --- | --- |
| 签名算法 | Ed25519（PKCS#8 PEM 私钥，`openssl pkeyutl -sign -rawin`） |
| 签名私钥 | Bitwarden 安全笔记 `gleanit-release` 的正文（PKCS#8 PEM）；打包时取到 `/dev/shm`，签完即删 |
| 发布能力 | 同一笔记的隐藏字段 `publish-token`，与 Worker secret `RELEASE_PUBLISH_TOKEN` 同值 |
| 晋升能力 | 同一笔记的隐藏字段 `promote-token`，与 Worker secret `RELEASE_PROMOTE_TOKEN` 同值 |
| 内置公钥（安装器） | `QbWLzC1yhOWroLTHtHiAAvVWq1UtWDiQP--D9wHaLU8`（raw 32 字节 base64url） |
| 公钥落点 | `scripts/install.sh`、官网 release-signing 文档 |

- 私钥只在本机文件里，`scripts/gen-sums.sh` 读文件签名，不打印私钥；发布脚本不读私钥。
- **发版前的信任根硬门禁**：`scripts/release.sh` 先运行 `scripts/check-release-key.sh`，把私钥派生
  的 raw-32 公钥与 `scripts/install.sh` 内置的生产公钥逐字比较，不一致立即失败。`gen-sums.sh --check` 只能证明签名没坏，这一步
  才能证明「用户机器上的安装器认得这把钥匙」。
- 一个版本在 preview 期间，维护者在真实宿主上用官网安装器（未做任何 test-pubkey 覆盖）安装它并确认
  `glit --version` 精确等于发布版本；有了这份证据才运行 `scripts/release.sh vX.Y.Z --promote` 把它晋升 stable。
- **轮换密钥**必须同一次变更内同步：Bitwarden 笔记 `gleanit-release` 里的私钥、`scripts/install.sh`、官网文档，以及已发布
  Release 的说明。旧公钥无法验证新签名，混用会让所有安装失败。
- 私钥绝不入库；本地演练必须用一次性的 throwaway key（第 6 节）。

## 2. 发版前检查

1. 本地门禁全过（第 5 项）。
2. `CHANGELOG.md` 顶部有 `## <version>` 小节；`release_producer.py github` 把它作为 Release 正文，
   缺失或为空时拒绝发布。
3. 版本一致性：`Cargo.toml` 的 `[workspace.package] version` 必须与待发版本**完全相等**。
   - 若不相等，`scripts/release.sh` 直接失败，绝不把 `2.0.0-alpha.1` 的二进制标成 `v2.0.0`。
   - 安装器的健康检查同样按 `v?` 锚定的完整版本令牌比较：`glit 2.0.0-alpha.1` 不能满足 `2.0.0`。
4. Rust 工具链由 `rust-toolchain.toml` 固定（`1.99.1`，含 clippy/rustfmt），本地与发行构建读同一文件。
   `Cargo.toml` 的 `rust-version` 是 MSRV 下限。
5. 本地门禁（提交与打 tag 前必跑；Go Hub、Web 治理面与官网各自的命令见 `AGENTS.md`「验证」）：

   ```bash
   cargo deny check licenses bans sources
   cargo fmt --all -- --check
   cargo clippy --workspace --all-targets -- -D warnings
   xvfb-run -a cargo test --workspace
   K=$(mktemp -d) && bash scripts/tests/openmls_kat.sh prepare "$K" && bash scripts/tests/openmls_kat.sh test "$K"
   python3 -B scripts/tests/release_producer_test.py -v
   bash scripts/tests/windows_installer_hooks.test.sh
   bash scripts/tests/install_verify_sig.test.sh
   bash scripts/tests/gen_sums.test.sh
   bash scripts/tests/docs_links.test.sh
   ```

## 3. 本机打包与发布

```bash
git checkout main && git pull --ff-only
git tag v2.0.0                                    # 需维护者显式授权；无 GPG 时用轻量 tag
scripts/release.sh v2.0.0                         # 构建、签名、推送 tag、发布 GitHub 归档与 R2 preview
scripts/release.sh v2.0.0 --build-only            # 演练：只构建并签名到 ~/.cache/gleanit-release/v2.0.0
# 在真实宿主上用官网安装器装 preview（--channel preview 或 --version 2.0.0），确认 glit --version 后：
scripts/release.sh v2.0.0 --promote               # preview -> stable，preview 清空
```

- `release.sh` 只在 HEAD 等于该 tag 的干净 checkout 上运行；用 `git archive` 取出 tag 的源码，在宿主机以 `cargo zigbuild --target <triple>.2.36` 构建 x64 与 arm64（arm64 交叉编译），glibc 下限钉在 2.36，不随开发机升高。锁版本的 zig（PyPI `ziglang`）与 `cargo-zigbuild` 第一次运行时装进 `~/.cache/gleanit-release/tools`，编译缓存在同目录 `target/`。产物先过 `inventory`，再用本机私钥生成 `SHA256SUMS` 与 `SHA256SUMS.sig`，然后推送 tag 并依次运行下面两步。中途失败时修好原因，对同一目录单独重跑失败的那一步：`python3 scripts/release_producer.py github|r2 ~/.cache/gleanit-release/vX.Y.Z --tag vX.Y.Z`。
- `github` 在消费前按安装器公钥、tag 的提交、清单与实际文件再验证；建草稿、逐件上传并核对服务端摘要，再公开。同名对象只有大小与 SHA-256 全部相符才复用，冲突时停止，不删除或覆盖资产。GitHub 的 prerelease 标记按版本后缀确定，不参与 R2 渠道选择。
- `r2` 只接受已公开的 GitHub 发行，artifact ID 即该发行的数字 ID；生成 writer 输入后调用 `scripts/release_writer.py publish`，令牌取环境变量 `GLEANIT_PUBLISH_TOKEN`（`release.sh` 从 Bitwarden 取出后设置）。单独重跑时先 `export GLEANIT_PUBLISH_TOKEN=$(bw get item gleanit-release | jq -r '.fields[] | select(.name == "publish-token") | .value')`。失败只重跑失败的那一步，用同一目录；目录丢失则停止，由维护者决定后续版本，不移动 tag。
- Writer 输入：`schemaVersion:1`、`product:gleanit`、`version`（含 v）、`sourceCommit`、`artifactId`、`manifestSha256`（原始 `SHA256SUMS` 字节）、`files`。四个 file 各有 `name`、`key=files/<tag>/<name>`、`size` 和小写十六进制 `sha256`。只接受精确的 Linux 双架构集合，拒绝旧包名、缺件、额外文件与重复。原签名文本不转码，plan 不作为发布对象。artifact ID 作追踪，不是凭据或发布序号。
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

`scripts/release.sh` 每次产出下表四件资产。

`arch` 取值固定为 `x64` / `arm64`（与 `scripts/install.sh` 的架构识别一致；
`x64` 对应 Go 的 `amd64`）。

| 资产 | 内容 | 消费者 |
| --- | --- | --- |
| `gleanit-<version>-linux-x64.tar.gz` | `bin/glit`、`bin/gleanitd`、`bin/gleanit-sandbox-exec`、`bin/gleanit-tray` | `scripts/install.sh`（Linux x86_64） |
| `gleanit-<version>-linux-arm64.tar.gz` | 同上，aarch64 构建 | `scripts/install.sh`（Linux arm64） |
| `SHA256SUMS` | 每个资产一行 `<sha256>  <文件名>`，外加 `commit <40-hex> <tag>` | 安装器、镜像 Worker、人工复核 |
| `SHA256SUMS.sig` | `SHA256SUMS` 的 Ed25519 签名（base64 文本） | 安装器、人工复核 |

- Windows、macOS、Linux 桌面包、Hub、自托管 Web 包与 dsh 适配包不发行（第 7 节）。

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

`--cn`、`--no-cn` 和 `--mirror` 保留为不改源的兼容开关。`--mirror` 可不带值，也可带官网 HTTPS origin（`gleanit.plutokeating.beer`，可用等号）；自定义 URL 在发请求前拒绝。`GLIT_SITE`、`GLIT_CN_MIRROR`、`GLEANIT_CN` 不能改源。本地演练的 `GLIT_RELEASE_BASE` 仅允许显式版本和单个 `http://127.0.0.1:端口[/目录]`；清单 tag、内置公钥和摘要校验不变。测试公钥还须双重显式开关，只能用于回环夹具。

并发安装可以分别下载和验签。写入同一 prefix 前，安装器用 Linux `flock`（util-linux）独占锁定该目录，在锁内重新核对已装版本。备份、替换、健康检查、失败回滚及成功写入版本收据都在锁内完成；取锁失败不替换程序。

安装后自动接入会调用第三方宿主 CLI（dsh 可尝试按包名取插件）。仅在隔离外网的 Linux 用户/网络命名空间内执行这个可选步骤；隔离不可用或宿主缺插件时可稍后单独运行 `glit connect`，后者可能访问网络。已启动守护进程的正常运行流量不属于发行下载协议。

后端可复用 `scripts/tests/install_resolution.fixture.sh` 中的响应与请求序列；从仓库根运行 `bash scripts/tests/install_verify_sig.test.sh`。更严格的 Linux 验收运行 `bash scripts/tests/install_network.test.sh`：只启用 loopback，并记录和检查整棵进程树的 IP 目的地（需 unshare、ip、strace）。成功须验签并执行本地安全包的版本检查；索引/传输/验签/摘要错误不得改装、换源或换频道。

### 发行联合验收

从最终集成提交执行，当前未验。记录最终 commit、writer commit、两版签名清单的 commit 行和摘要、索引 generation/sequence、实测架构与退出码；不要用以前分支的结果代替。

本地集成基线 `a647eadb` 已含 reader、installer、主题和发行生产者；本次合入 writer `35115de9` 并接入独立的 R2 job。未合入并行的设备、行为或传输分支。集中验收按[逐面主题清单](../packages/design-system/THEME-QA.md)补录深色与晨光偏好、官网安装命令及断开公网后的本机治理面；GitHub 留档不作为运行时下载源。

1. **离线夹具与构建入口**：Linux、Node 24/npm、Bash、curl 和 GNU wget、Python 3、tar、OpenSSL（Ed25519）、Perl、sha256sum、util-linux（flock/unshare）、iproute2、strace；需要允许用户及网络命名空间，能运行本地 workerd。先准备锁定依赖，从最终提交的仓库根执行（均不部署）：

   ```bash
   bash scripts/tests/official_release_final.sh
   ```

   `build:pages` 只构建，产物测试是 `test:pages`；`build:worker` 含 workerd/R2 安装夹具及打包 dry-run。网络门禁包住整个安装器套件；退出 77 表示环境阻塞，不能算通过。夹具使用临时测试钥及安全桩 `glit`，不能证明真实发行包可装。


2. **从用户入口验收**：GET `/install` 须为 200 明文、逐字节等于源码。分别在 x64、arm64 的一次性 Linux 环境中，用该响应安装，禁止对外网出站，不设置测试公钥、`GLIT_RELEASE_BASE` 或伪造架构；用隔离 HOME、`GLIT_SKIP_SERVICE=1 GLIT_SKIP_CONNECT=1`。对照原始清单，在下载页和终端核对默认 stable、显式 preview、当前槽内 tag 钉版，记录实际 `glit --version`。只有清单确认该架构缺包或空槽才允许默认补位，并须报实际版本和原因；无相应实包的架构不得记为安装通过。核对响应字节摘要、Ed25519 签名、Range 续传、每次请求的目标；不允许 GitHub/npm/旧域回源或跳转。撤回一个槽后该 tag 应返回 404；在隔离桶中模拟缺件应返回 503，不补位、不修改已安装版本。实包、原生执行环境、writer 或绑定未就绪时保留未验项；只在全部完成后申请生产切换。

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
`publish-github` 与 `publish-r2` 在消费签名包前按安装器公钥、源提交、tag、清单和实际文件再验证；
任何不一致都会让 job 失败。

## 6. 本地演练（不推送、不建 Release）

只验发布者适配层：`python3 -B scripts/tests/release_producer_test.py -v`（Python ≥ 3.11、OpenSSL）。合成 13 件资产经真实 `gen-sums.sh` 签名，验证 15 件 writer 输入；以本地 GitHub 替身演练上传中断及冲突。它不运行跨平台构建，也不写云端。

演练使用与 `scripts/release.sh` 相同的命令，只把签名密钥换成一次性密钥，产物落在仓库外的临时目录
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

# 2) CLI 包（与 release.sh 相同的步骤，只构建本机架构）
cargo build --release --locked -p gleanit-daemon --bins \
  -p gleanit-sandbox --bin gleanit-sandbox-exec -p gleanit-tray
STAGE="$WORK/stage/gleanit-$VERSION-linux-x64"
mkdir -p "$STAGE/bin"
(cd surfaces/web && npm ci && npm run build) && cp -r surfaces/web/dist "$STAGE/bin/web"
for b in gleanitd gleanit-sandbox-exec gleanit-tray glit; do install -m 0755 "target/release/$b" "$STAGE/bin/$b"; done
tar -czf "$DIST/gleanit-$VERSION-linux-x64.tar.gz" -C "$STAGE" .

# 3) 签名 + 自校验
bash scripts/gen-sums.sh "$DIST" --tag "v$VERSION" --key "$WORK/release.pem"
bash scripts/gen-sums.sh "$DIST" --tag "v$VERSION" --check --key "$WORK/release.pem"

# 4) 用本地 HTTP 假发布源证明发布布局可安装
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

## 7. 已知限制

- **只发 Linux 运行时**：`release.sh` 只构建 Linux x64 / arm64 CLI 包（含 `bin/web`）。Windows、macOS、
  Linux 桌面包、Hub 与 dsh 适配包不在发行范围里；它们的源码在本地构建与测试，要发行时再加进 `release.sh`。
- **arm64 CLI 包是交叉编译**（zig 链接），构建机不执行它；发布后在 arm64 宿主上
  用官网安装器安装验证前，arm64 只算已构建、未实测。
- **`cargo-deny` 未固定版本**：本地安装当前最新版；规则由 `deny.toml` 固定。

## 8. 回滚

1. **安装器自动回滚**：`scripts/install.sh` 在新版本 `glit --version` 健康检查失败时，会用
   `$GLEANIT_HOME/backup/` 恢复上一个版本的 `bin/` 并退出非零；`--uninstall --purge`
   会删除二进制、服务与状态目录。
2. **内容有误**：停止发布，由维护者批准修正版新 tag。保留 GitHub 已发布资产，不在失败恢复中删除、覆盖或重签。R2 撤回属于 writer 的独立授权动作。
3. **密钥疑似泄露**：立即停止发版，按第 1 节同步轮换公钥与 Secret，发布安全公告；旧版本
   仍可用旧公钥验证，但不再接受新签名。
4. **两端独立**：GitHub 留档成功或失败均不代表 R2 渠道已切换、已撤回或已清理缓存。按目标分别取得回读证据。
5. **正式域撤回**：由 writer 发布下一代 `channels.json`，清空或替换对应槽。reader 每次按当前索引授权，已不在任一槽的版本（包括直接钉版、Range 和条件请求）返回 404；已经下载的字节无法追回。不要覆盖已签版本的原件。
