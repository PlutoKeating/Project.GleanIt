# GleanIt / glit 命名与 2.1.9 发行证据

## 后续：dsh公开包发布缺口已关闭

维护者完成npm登录与发布2FA后，`gleanit-dsh-bundle@2.1.9`已公开发布。registry完整tgz与封存原件逐字节一致，SHA256为`a47c91b4b0ec53441bc1d15d29498ca2978a13ec9168bc0e2ba88401a5eb896d`。包地址：<https://www.npmjs.com/package/gleanit-dsh-bundle/v/2.1.9>。

在私有环境使用真实dsh0.2.1-rc.2，标准plugin add/list、管理器active、九工具注册以及真实工具管线remember/recall均通过，调用glit。18个安装文件与封存包一致；没有执行真实模型会话，没有修改用户实际profile。临时进程、缓存、profile及运行时副本已回收。下文404/E401为本次修复前的历史观察，不再作为现存阻塞。

## 范围

- 基线：`d01a6a6507f0c78da0423f781c445f22c1a5b478`，分支 `feature/glit-naming`。
- 仓库 `Project.GleanIt`；项目 `GleanIt`；CLI 真二进制 `glit`；daemon `gleanitd`；运行时包、服务与 crate `gleanit-*`。
- 默认 home `~/.gleanit`；运行时环境变量 `GLEANIT_*`；CLI/安装器开关 `GLIT_*`；宿主插件入口 `gleanit`。
- Linux 包名 `gleanit-2.1.9-linux-{x64,arm64}.tar.gz`，包含 glit、gleanitd、sandbox、tray 与内嵌 Web 治理资源。
- 不提供旧命令 alias、旧目录 fallback 或命名迁移。历史 tag、已签名领域包、原规范向量与关联密码学域标签不重标。
- `website/**` 由独立官网作者维护，本任务没有编辑其源码。

## 本地验证

下列命令使用既有 Rust target，未建立第二份缓存；运行态验收使用私有 HOME，禁真实 DISPLAY/WAYLAND/DBus 与浏览器、用户服务。无真实模型账号 GUI 验收。

| 命令 | 实际结果 |
|---|---|
| `cargo check -p gleanit-daemon -p gleanit-install -p gleanit-tray -p gleanit-sandbox --all-targets` | 通过 |
| `cargo check --workspace --all-targets --locked`、`cargo fmt --all -- --check`、`CGO_ENABLED=0 go build ./cmd/gleanit-hub`（输出放仓库外） | 通过 |
| `cargo test -p gleanit-daemon --test cli_branding --test glit_install_receipt --test glit_open_and_no_model --test e2e_host_attach -p gleanit-domains --test flagship_packs_contract` | 30 通过；含四宿主生成接线、真实 hook/MCP 进程、签名领域包、私有 daemon 生命周期 |
| `cargo test -p gleanit-install -p gleanit-tray` | 32 通过；Windows 实机任务测试 1 项忽略 |
| `bash scripts/tests/install_verify_sig.test.sh` | 148 通过；含安装/升级/回滚/卸载/签名/网络约束 |
| `python3 -B scripts/tests/release_producer_test.py -v` | 6 通过；新增拒绝旧包名 |
| `python3 -B scripts/tests/public_release_archives_test.py -v` | 4 通过 |
| `bash scripts/tests/windows_installer_hooks.test.sh` | 通过；仅静态命名接线 |
| `bash scripts/tests/design_source.test.sh` | 20 文件摘要与 7 面台账通过；历史台账源摘要未改 |
| `services/gleanit-api: npm run typecheck && npm test -- test/release-writer.test.ts test/release-delegation.test.ts` | typecheck 与 12 测试通过；实际 workerd/R2/安装器 |
| `services/gleanit-api: npm test -- test/host-cors.test.ts test/auth-events.test.ts` | 29 通过，旧域拒绝，新域配置精确匹配 |
| `surfaces/web: npm run build && npm run typecheck && npm run test:unit` | build/typecheck 与 149 测试通过 |
| `packages/harness-enhancers/dsh-bundle: npm test` | build 与 32 测试通过 |

首轮 host 测试发现演示监护人派生域被改名，已恢复其原签名身份并通过全部 11 项领域包契约。原签名包未重签。第三方 npm integrity 始终以锁文件原值为准。

测试机 `/tmp` 用户配额满，初次 workerd/R2 与 SQLite 失败；改用私有 `/var/tmp` 后原测试全部通过。经 controller 授权，清理同一 target 中 2662 条旧命名本项目产物，回收唯一 inode 分配 24.32 GiB；未删第三方依赖或其他产品缓存。root 可用空间回升至 26 GiB，私有目录 8 MiB 写入与 fsync 通过。

## 设计系统接口

本仓产品源与治理面同步：`--gleanit-*`、`.gleanit-*`、`data-gleanit-*`、`window.GleanItOptics`。
上游来源仍是 `profile-readme` 的 `Quetzalcoatl design system`，提交 `bee7e7bd17dbdf5f2da674034c3d5265c735d0a2`；本地命名派生摘要为 `b18bdf64d39942594c390be8098a7a9cf3d4552a48eabc9034e44306ca68cd5b`。
不改 SayIt/JellIt 的外部设计契约，官网消费者由 controller 协调同步。

## 发布状态

命名前本地及远端查询均确认 `v2.1.9` 不存在；随后正常快进 main 并创建 annotated tag：

- 运行时提交 `453c0a06`；发行提交与 tag 源 `2f8b3d394c158e74b93e2c5bef7c0924713fa3d5`；现行域断言修订 `193e7fc6`。
- 唯一云构建/签名 run：[47645049583](https://github.com/PlutoKeating/Project.GleanIt/actions/runs/47645049583)。未移动 tag，未重跑构建，未重标旧包。
- controller 用既有授权管理员 R2 通道执行原 withdraw/GC：旧 stable v2.1.6 与 preview v2.1.8 已退场；generation 4→6，lastSequence 保持 3，旧对象清理 15+4 件，原回执与 fence 保留。未旋转 secrets。
- `gleanit-api` fresh reader/writer 部署退出 0，生产版本 `1e75b189-c3e2-4e56-a0d3-5dc4939e8b46`；正式 `/api/releases` 回读 `[]`，两渠道 linux-x64 回读 `none`。DB、DO、发行桶和鉴权保持既有绑定。
- 部署 CLI 复用既有 Wrangler OAuth，禁 DISPLAY/WAYLAND/DBus 与浏览器。首次私有 HOME 部署无法发现凭据，退出 1；按 controller 给定的原配置环境重试成功，没有登录、复制或输出 secret。
- 本地编译的真实 `glit 2.1.9` 在私有 HOME 上已依次执行：up/status 在线、SessionStart hook 核心注入、MCP remember 接受合成用户指令、recall 命中同一内容、down/status 离线；未接触真实个人记忆或桌面。

原 run 的 sign job `146069891427` 已成功；同一 `release-bundle` artifact 为 `15985773360`，ZIP 大小 68,247,146 字节，SHA-256 `7d946f0ba00514b30122887d7d47aa94c1892c3d0a0fe28661b02de7ec02cc61`。该 ZIP 已完整下载并实算摘要一致；解包后 producer 使用生产公钥重验 Ed25519、四件 inventory、tag/source/run/artifact 身份通过，未重新签名。
controller 正常批准 `gleanit-official-release` 环境后，原 run watch 退出 0；正式 R2 回读 generation=7、sequence=4、preview=v2.1.9，stable 为空。默认安装按已有同架构 preview 补位选取 2.1.9。
正式 `/install` 已回读并与本地脚本逐字节一致，SHA-256 `d04836b401017f071734cbce13fa0e62834f123e00e256f025bc0b0645092acc`。

| 原件 | 字节数 | R2 清单 SHA-256 |
|---|---:|---|
| gleanit-2.1.9-linux-x64.tar.gz | 34,199,569 | `30c7e93d2b1396f1a06d03c75af777d2ef2b6acaf25b08fefe334d7135c7d26d` |
| gleanit-2.1.9-linux-arm64.tar.gz | 34,212,596 | `71d30633113fec5679540efc054e4601e0a4c89832fdde7368b36392f8e3734d` |
| SHA256SUMS | 251 | `41ea8657a72c93dbc2a1b99cdb417125318da0a196c38717244483bc092e2545` |
| SHA256SUMS.sig | 88 | `c3a39445c9e0536727814179cf2466fd23efbb596af33b0b491310323d6d7cfc` |

GitHub REST Release API 与正式 R2 API 的四件**服务端原生 SHA-256 及字节数**分别对原 artifact 全部匹配（8/8）；R2 reader 在返回摘要前校验原生对象 SHA，GitHub publisher 在公开 Release 前同样校验服务端摘要。两目的地发布同一签名原件的摘要证据成立。

本地额外流式逐字节比对没有全部完成：R2 的 `SHA256SUMS` 与签名原文均已逐字节一致；arm64 全包在 600 秒收到 24,894,903 / 34,212,596 字节后超时；另一次 GitHub 签名小文件请求 60 秒无字节超时。没有把这些失败记为完整本地比对，也没有重建、重签或替换原件。服务端原生摘要比较与本地全字节下载是分开记录的证据。

已直接检查两个签名 tar：x64 的四个 ELF machine=62，arm64 的四个 ELF machine=183；`glit`、`gleanitd`、`gleanit-sandbox-exec`、`gleanit-tray` 均为真实 ELF 可执行文件，包含 `bin/web/index.html`，不存在旧 CLI/daemon 文件。

正式安装重试退出 **0**，实际顺序如下：

1. 从正式域下载 `/install` 并与该发行源码脚本逐字节比较。
2. 私有 HOME 默认安装选择 preview v2.1.9，生产 Ed25519 签名与 x64 包 SHA-256 校验通过。
3. 安装 `glit` 与 `gleanitd`，断言不存在 `qz` 或旧 daemon 可执行文件；新 `gleanitd.service`、`gleanit-tray.service` 写入私有配置目录，未调用用户 systemd。
4. 安装后的 `glit --version` 报 `glit (GleanIt CLI) 2.1.9`；up/status 在线；真实 SessionStart hook 输出核心；MCP remember 接受合成用户指令，recall 命中同一合成样本；down/status 离线。
5. 同一正式脚本执行 `--uninstall --purge`，二进制、服务单元与私有数据目录删除断言全部通过。

首次正式包下载曾因连接重置、随后 DNS 解析失败退出 1；当时生产签名验证已成功。未更改系统网络；`getent` 与正式 API HTTP 200 恢复后重试通过。首次失败与成功日志均保留，不把网络失败改写成首轮成功。
测试全程无真实 DISPLAY/WAYLAND/DBus、无浏览器/托盘窗口；没有登录真实宿主或调用模型，systemd 自动启动与 arm64 原生执行仍未验。
实际 npm registry 查询 `gleanit-dsh-bundle@2.1.9` 为 404，现有 `npm whoami` 为 E401：默认 dsh 标准包接入仍待可用 npm 发布身份；本机插件源码构建/32 项测试与生成配置回归已通过，不代表 npm 已上线。

额外 Worker 全套运行的 Pages 联合测试因本工作树未安装官网依赖而未执行；两条旧域正则期望已修订并定向重跑通过。官网联合产物由唯一官网作者与 controller 验收，不将其缺依赖当作生产 Worker 成功证据。

下一步：controller 合入本证据；dsh npm 发布等待有效身份。若另需完整本地八件流式比对，在网络恢复后复用现存原 artifact 验证，不重建或重签。

## 缓存交还

本任务已停止所有本地 Rust 编译与测试，正式安装仅使用云端签名包。主 target 已交还 controller 的唯一清理者；仓库外精确清单列出 203 个由本项目 `.d` 确认的 ELF（含当前 CLI），表观合计 36,017,190,152 字节，另允许清理其 incremental。实现者不与清理者并发删除；签名原件与验收日志保留在独立证据目录。
