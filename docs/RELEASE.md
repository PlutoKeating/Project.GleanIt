# 发版手册（Release）

GleanIt 的安装包用共用发行工具 `@plutokeating/release-kit`（规范 v3，见该包的发行规范 SPEC.md）发行，和 eWave 的其他产品走同一条流程：发版 → 验收 → 晋升 → 清理。安装包只从私有 R2 桶 `gleanit-releases` 经 `gleanit-api` 分发，公开存档在 `PlutoKeating/GleanIt-releases`。安装包的发版（本文）在开发机上执行；线上部署由 Cloudflare 连 Git 自动完成：官网与 `/install` 由 Pages 跟随 `main` 构建，`gleanit-api` 由 Workers Builds 跟随 `main` 部署（设置见 `services/gleanit-api/README.md`）。仓库不放 GitHub Actions。

各版本说明见 [CHANGELOG.md](../CHANGELOG.md)。

## 1. 发行配置

| 文件 | 内容 |
|---|---|
| [`release-kit.json`](../release-kit.json) | 产品 `gleanit`、正式域、源码仓与存档仓、两个平台 `linuxx64` / `linuxarm64`（`tar` 格式，主程序 `glit`，安装脚本 `/install`）、构建命令、SBOM 登记的锁文件、签名清单公钥 |
| [`release.json`](../release.json) | 本次发行：版本、`versionCode`（主×10000+次×100+修订）、日期与说明。不写包的大小与摘要 |
| [`scripts/releases/check.mjs`](../scripts/releases/check.mjs) | 发版前核对：版本等于 `Cargo.toml` 的 workspace 版本；`versionCode` 符合规则；`scripts/install.sh`、`crates/gleanit-install` 与 `release-kit.json` 的公钥相同 |
| [`scripts/releases/linux.sh`](../scripts/releases/linux.sh) | 一个架构的构建：cargo-zigbuild 以 glibc 2.35 为下限构建四个程序（arm64 交叉编译），连同 网页管理页、图标、`LICENSE` 与 `VERSION` 打成 `gleanit-<版本>-linux-<架构>.tar.gz`。固定版本的 zig 与 cargo-zigbuild 装在被忽略的 `target/release-tools` |
| [`scripts/releases/check-standing-keys.mjs`](../scripts/releases/check-standing-keys.mjs) | 发版前核对：[`spec/standing-keys.json`](../spec/standing-keys.json) 里从本季起四季都有每个工具的评分公钥。装好的程序只认自己带着的公钥 |

## 2. 信任根与凭据

| 项目 | 位置 |
|---|---|
| 签名算法 | Ed25519。每个批次附 `SHA256SUMS`（每包一行摘要，末行 `commit <源提交> gleanit-<版本>`）与 `SHA256SUMS.sig`（base64） |
| 公钥 | `QbWLzC1yhOWroLTHtHiAAvVWq1UtWDiQP--D9wHaLU8`（raw 32 字节 base64url）：`release-kit.json` 的 `signing.publicKey`、`scripts/install.sh` 的 `RELEASE_PUBKEY`、`crates/gleanit-install` 的 `RELEASE_PUBKEY_RAW` |
| 私钥 | Bitwarden 安全笔记 `gleanit-release` 的隐藏字段 `manifest-key`（PKCS#8 PEM）。release-kit 封存时读入进程内存签名，并先核对它的公钥等于 `signing.publicKey`，不落盘 |
| 写入令牌 | 同一笔记的 `publish-token`、`promote-token`，分别等于 `gleanit-api` 的 Worker secret `RELEASE_PUBLISH_TOKEN`、`RELEASE_PROMOTE_TOKEN` |

轮换密钥须在同一次变更里改上表三处公钥与笔记，旧公钥无法验证新签名。

## 3. 发版

在与标签一致的干净 checkout 上、仓库根执行（`npm ci` 装好 release-kit）。需要 `bw`、`gh`、Rust 工具链（`rust-toolchain.toml`）、Node、Docker（验收），以及发行机器上 `~/.config/release-kit/builders.json` 的 `linux` 镜像。

1. 改 `Cargo.toml` 的 workspace 版本（及 `Cargo.lock` 里的本仓库 crate）、`release.json`、`CHANGELOG.md`，提交，在该提交打标签 `gleanit-<版本>`；`gleanit-api` 有改动时先部署。
2. `npx release-kit release --dry-run`：不取密钥、不构建，校验配置与声明、运行检查、用一次性密钥演练签名与封存。
3. `npx release-kit release`：构建两个架构 → 封存并签名清单 → 推送标签 → 存档到 `PlutoKeating/GleanIt-releases` → 上传到 R2 preview。中途失败修好原因后 `npx release-kit github` 或 `npx release-kit r2` 只重跑失败的一步。
4. 用本次的安装包接上真实的 Claude Code、Codex、OpenCode 与 dsh，各走一遍[规范第 7 节](../spec/README.md)的第 1、3、7 条；不通过的先从担保名册撤下或修好。
5. `npx release-kit accept`：在与包同架构的一次性 Ubuntu 容器里（arm64 经 binfmt 模拟），以普通用户用线上 `/install` 先装 stable、再装本次，运行 `glit --version` 核对版本，证据写到批次旁。
6. `npx release-kit promote`：两个平台都有本批次的通过证据才把 preview 晋升 stable，证据附到存档。
7. **安装包能下载到以后才合并官网。** 官网跟随 `main` 自动上线，文案里写「X.Y.Z 起」的功能要等那一版在 `/dl/latest/` 里拿得到。先合并并发出安装包，确认 `https://gleanit.plutokeating.beer/dl/latest/linuxx64` 跳到新版本，再合并 `website/` 的改动。版本号是 `website/app/i18n/core.ts` 的 `NEXT`，要与发出的一致。
8. `npx release-kit cleanup`：删除退场对象。

`npx release-kit status` 显示写入端状态与验收情况。提交前的本地门禁见 `AGENTS.md`。

### Windows 与 macOS 安装包

两个安装包能构建，还没有列进 `release-kit.json`，所以 `release-kit release` 不会发它们。

| 平台 | 构建 | 产物 | 内容 |
|---|---|---|---|
| Windows x64 | `RELEASE_VERSION=<版本> RELEASE_RUN_DIR=<目录> scripts/releases/windows.sh`，在 Linux 上用 mingw-w64 交叉编译，Inno Setup（固定版本，核对摘要）在 wine 里封包 | `target/release-kit/gleanit-setup-<版本>.exe` | 四个程序与管理页，装进 `%LOCALAPPDATA%\GleanIt.App`，不需要管理员；登记登录自启、加进用户 PATH、接上编程工具。卸载时全部撤下，记忆留着 |
| macOS 14+ | 先在 `surfaces/web` 里 `npm ci && npm run build`，再在 Mac 上 `surfaces/macos/build.sh`（要 Xcode 与 rustup） | `target/release-kit/gleanit-<版本>-macos.dmg` | `GleanIt.app`（arm64 与 x86_64），第一次打开时登记登录自启、接上编程工具 |

Windows 包用 `bash scripts/tests/windows_installer.test.sh <安装包>` 在一次性的 wine 目录里验收安装、升级、接入与卸载。两个包都没有平台证书签名：Windows 会提示「未知发布者」，macOS 第一次要在「系统设置 → 隐私与安全性」里允许打开。来源由签名清单证明。

列进发行之前要在真机或虚拟机上各走一遍：装、重新登录后自启、真实的编程工具里收得到核心与往事、卸载。通过后在 `release-kit.json` 的 `platforms` 加这两项，`release.json` 加同名声明，并在官网 `website/shared/releases.ts` 的平台表里加上：

```json
"windows": { "format": "exe", "title": "Windows", "file": "gleanit-setup-{version}.exe", "arch": "x64", "package": "GleanIt",
  "build": "scripts/releases/windows.sh", "output": "target/release-kit/gleanit-setup-{version}.exe" },
"macos": { "format": "dmg", "title": "macOS", "file": "gleanit-{version}-macos.dmg", "arch": "universal", "package": "org.gleanit.mac",
  "build": { "ssh": "macos", "prepare": "npm --prefix surfaces/web ci && npm --prefix surfaces/web run build", "ship": ["surfaces/web/dist"], "command": "surfaces/macos/build.sh" },
  "output": "target/release-kit/gleanit-{version}-macos.dmg" }
```

release-kit 对 `exe` 的验收跑在 GitHub 的 Windows 运行器上，要仓库里有它的 `release-accept.yml`。仓库现行规定是不放 GitHub Actions，所以加 Windows 之前，维护者要先改这条规定，或者让 release-kit 改用 Windows 虚拟机验收。macOS 没有这一步。

## 4. Linux 安装脚本合同

唯一来源为 `https://gleanit.plutokeating.beer`。平台键为 `linuxx64`、`linuxarm64`；版本为三段数字 `X.Y.Z`，标签为 `gleanit-X.Y.Z`。

| GET 路径 | 成功响应 |
|---|---|
| `/dl/latest/linux{x64或arm64}` | 302，`Location: /dl/gleanit-X.Y.Z-linux-<arch>.tar.gz`（相对路径）。默认 stable，stable 没有该平台时服务端给 preview；两者都没有时 404。 |
| `/dl/latest/linux{x64或arm64}?channel=preview` | 同上，只看 preview。 |
| `/dl/gleanit-X.Y.Z.SHA256SUMS` 及 `/dl/gleanit-X.Y.Z.SHA256SUMS.sig` | 200 `text/plain`。清单每个包一行 `<sha256>  <文件名>`，末行 `commit <40 位十六进制> gleanit-X.Y.Z`，换行结尾；签名是清单字节的 Ed25519 签名，标准 base64、无换行。 |
| `/dl/gleanit-X.Y.Z-linux-<arch>.tar.gz` | 200；支持对同一文件续传（206）。包内为 `VERSION`、`bin/` 与 `share/`，安装器只安装 `bin/`。 |

安装器不跟随跳转：curl 读响应头（`-D`），wget 用 `--max-redirect=0 -S`，只从 `Location` 严格匹配 `^/dl/gleanit-(X.Y.Z)-linux-(x64|arm64)\.tar\.gz$` 取版本，架构须与本机一致；绝对 URL、两段路径、预发布后缀、前导零或别的架构一律拒绝，404 报「该频道没有本平台的包」。curl 和 wget 都要求清单与签名的最终 HTTP 状态为 200，任何跳转或 206 都停止；只有包下载接受 206 续传。

先验签，再要求清单恰好一行 commit 且标签等于 `gleanit-X.Y.Z`、目标包恰好一行，最后按清单核对包的 sha256。

默认 `--channel stable`：stable 缺本平台时由服务端补位 preview，安装器在 stderr 报实际版本（302 不带频道，所以只报版本）。`--channel preview` 只取 preview。`--version [v]X.Y.Z` 或 `GLEANIT_VERSION` 跳过 `/dl/latest`，直接取该版本的清单、签名与包；命令行优先于环境变量。自动选版不会覆盖已登记的较高版本；要降级须显式钉住目标版本。旧收据跨 prefix 共用，所以升级前会隔离运行目标 `glit --version` 核对收据。缺少 `timeout`、无法创建网络命名空间或收据不符时也须显式钉住。健康检查按完整版本令牌比较，`2.3.4` 不能被 `2.3.40` 或 `2.3.4-rc.1` 冒充。

`--cn`、`--no-cn` 和 `--mirror` 保留为不改源的兼容开关。`--mirror` 可不带值，也可带官网 HTTPS origin（`gleanit.plutokeating.beer`，可用等号）；自定义 URL 在发请求前拒绝。`GLIT_SITE`、`GLIT_CN_MIRROR`、`GLEANIT_CN` 不能改源。本地演练的 `GLIT_RELEASE_BASE` 仅允许显式版本和单个 `http://127.0.0.1:端口[/目录]`，该根下提供与线上相同的 `/dl/...` 路径；清单标签、内置公钥和摘要校验不变。测试公钥还须双重显式开关，只能用于回环夹具。

并发安装可以分别下载和验签。写入同一 prefix 前，安装器用 Linux `flock`（util-linux）独占锁定该目录，在锁内重新核对已装版本。备份、替换、健康检查、失败回滚及成功写入版本收据都在锁内完成；取锁失败不替换程序。

安装后自动接入会调用第三方宿主 CLI。仅在隔离外网的 Linux 用户/网络命名空间内执行这个可选步骤；隔离不可用或宿主缺插件时可稍后单独运行 `glit connect`，后者可能访问网络。已启动守护进程的正常运行流量不属于发行下载协议。

`scripts/tests/install_resolution.fixture.sh` 用回环服务器扮演 release-kit 来源，列出每种情形的响应与请求序列；从仓库根运行 `bash scripts/tests/install_verify_sig.test.sh`。更严格的 Linux 验收运行 `bash scripts/tests/install_network.test.sh`：只启用 loopback，并记录和检查整棵进程树的 IP 目的地（需 unshare、ip、strace）。成功须验签并执行本地安全包的版本检查；跳转、传输、验签、摘要错误不得改装、换源或换版本。

发版脚本与安装脚本的离线检查：`bash scripts/tests/official_release_final.sh`（退出 77 表示环境不满足，不算通过）。

## 5. 验证签名（任何人、不依赖 GitHub 账号）

```bash
VERSION=2.3.4   # 示例：须已发布，且签名清单包含该架构
TAG="gleanit-$VERSION"
ASSET="$TAG-linux-x64.tar.gz"
BASE="https://gleanit.plutokeating.beer/dl"

curl -fsSL -o SHA256SUMS "$BASE/$TAG.SHA256SUMS"
curl -fsSL -o SHA256SUMS.sig "$BASE/$TAG.SHA256SUMS.sig"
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

grep -cx "commit [0-9a-f]\{40\} $TAG" SHA256SUMS   # 必须输出 1：清单属于这个版本
grep "  $ASSET\$" SHA256SUMS > "$ASSET.sha256"
sha256sum -c "$ASSET.sha256"      # macOS: shasum -a 256 -c "$ASSET.sha256"
```

顺序必须是**先验签、再核哈希**：反过来的话，不可信的清单就能定义「什么算正确」。

## 6. 已知限制

- 只发 Linux x64 / arm64 运行时（四个程序与 `bin/web`）。Windows、macOS 与 Linux 桌面包在本地构建与测试，不在发行范围。各编程工具的插件内嵌在 `glit` 里，随它一起发。
- arm64 包是交叉编译，验收在 binfmt 模拟的 arm64 容器里运行，没有 arm64 真机。

## 7. 回滚

1. **安装器自动回滚**：`scripts/install.sh` 在新版本 `glit --version` 健康检查失败时用 `$GLEANIT_HOME/backup/` 恢复上一个版本的 `bin/` 并退出非零；`--uninstall --purge` 删除程序、服务与状态目录。
2. **内容有误**：不晋升；发修正版（新版本号）覆盖 preview。已封存与已存档的文件不删除、不重签。
3. **撤回**：release-kit 写入端的 `withdraw`（规范 §5）清空对应槽；已不在任一槽的版本（钉版、Range、条件请求）都返回 404。已经下载的字节无法追回。
4. **密钥疑似泄露**：停止发版，按第 2 节轮换公钥与笔记；旧版本仍可用旧公钥验证。
