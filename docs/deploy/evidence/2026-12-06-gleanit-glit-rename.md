# GleanIt / glit 命名与 2.1.9 发行证据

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
| `cargo test -p gleanit-daemon --test cli_branding --test glit_install_receipt --test glit_open_and_no_model --test e2e_host_attach -p gleanit-domains --test flagship_packs_contract` | 30 通过；含四宿主生成接线、真实 hook/MCP 进程、签名领域包、私有 daemon 生命周期 |
| `cargo test -p gleanit-install -p gleanit-tray` | 32 通过；Windows 实机任务测试 1 项忽略 |
| `bash scripts/tests/install_verify_sig.test.sh` | 148 通过；含安装/升级/回滚/卸载/签名/网络约束 |
| `python3 -B scripts/tests/release_producer_test.py -v` | 6 通过；新增拒绝旧包名 |
| `python3 -B scripts/tests/public_release_archives_test.py -v` | 4 通过 |
| `bash scripts/tests/windows_installer_hooks.test.sh` | 通过；仅静态命名接线 |
| `bash scripts/tests/design_source.test.sh` | 20 文件摘要与 7 面台账通过；历史台账源摘要未改 |
| `services/gleanit-api: npm run typecheck && npm test -- test/release-writer.test.ts test/release-delegation.test.ts` | typecheck 与 12 测试通过；实际 workerd/R2/安装器 |
| `surfaces/web: npm run build && npm run typecheck && npm run test:unit` | build/typecheck 与 149 测试通过 |
| `packages/harness-enhancers/dsh-bundle: npm test` | build 与 32 测试通过 |

首轮 host 测试发现演示监护人派生域被改名，已恢复其原签名身份并通过全部 11 项领域包契约。原签名包未重签。第三方 npm integrity 始终以锁文件原值为准。

测试机 `/tmp` 用户配额满，初次 workerd/R2 与 SQLite 失败；改用私有 `/var/tmp` 后原测试全部通过。经 controller 授权，清理同一 target 中 2662 条旧命名本项目产物，回收唯一 inode 分配 24.32 GiB；未删第三方依赖或其他产品缓存。root 可用空间回升至 26 GiB，私有目录 8 MiB 写入与 fsync 通过。

## 设计系统接口

本仓产品源与治理面同步：`--gleanit-*`、`.gleanit-*`、`data-gleanit-*`、`window.GleanItOptics`。
上游来源仍是 `profile-readme` 的 `Quetzalcoatl design system`，提交 `bee7e7bd17dbdf5f2da674034c3d5265c735d0a2`；本地命名派生摘要为 `b18bdf64d39942594c390be8098a7a9cf3d4552a48eabc9034e44306ca68cd5b`。
不改 SayIt/JellIt 的外部设计契约，官网消费者由 controller 协调同步。

## 发布状态

本地及远端查询均确认 `v2.1.9` 尚不存在。当前尚未推 tag、构建云端签名原件或发布 2.1.9；不能据本地测试宣称正式可安装。
旧渠道撤回由 controller 通过既有受控管理员路径协调。新签名包就绪前不切正式 reader 或 `/install`，不重置 generation、lastSequence 或历史回执，不轮换名字无关的 secret。

下一步：完成命名收尾验证与提交；一次 Linux-only 云构建/签名，记录原件身份；controller 协调旧槽撤回及 reader/install 同批切换，再从正式域安装并验证 glit up/status、host hook、MCP remember/recall 和 down。
