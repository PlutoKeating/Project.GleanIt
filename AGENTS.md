全局规范见 `.agents/AGENTS.md`。开工前先读它，再读本文件。

# AGENTS.md — Project.GleanIt

## 这个仓库是什么

GleanIt（命令行 `glit`，后台程序 `gleanitd`）把一个 Agent 的人格、价值、关系与记忆存成一片只增不减的海，跟着本人的设备走，挂到已经在用的编程工具上。任何编程工具在任何设备上挂上这片海，就是同一个人。它只对本人开放。

GleanIt 属于 eWave 产品系列：读取 SayIt 的授权结构记录与 JellIt 的授权行为结果，向编程工具供给记忆与人格。

## 目录

| 目录 | 装什么 |
|---|---|
| `crates/` | Rust 工作区：内核、密码学、签名记录、eWave 记忆、设备间直连、沙箱、后台程序与 `glit` |
| `packages/` | 设计系统与编程工具插件（Claude Code / Codex / OpenCode / dsh） |
| `surfaces/` | 管理页：`web`（随包发布）、`linux`（GTK4）、`macos`（SwiftUI）、`windows`（WinUI 3） |
| `services/` | `gleanit-api`：账号、设备名册、会合、STUN 清单与安装包下载 |
| `website/` | 官网与安装脚本入口 |
| `spec/` | 规范总文、各份规范、向量与一致性检查，治理见 `docs/GOVERNANCE.md` |
| `scripts/` | 安装、发版与脚本测试 |
| `docs/` | 架构、协议、安全、场景、发版与评测 |

## 文档

入口 `README.md`；架构 `docs/ARCHITECTURE.md`；协议 `docs/PROTOCOL.md`；安全 `docs/SECURITY.md`；目标与场景 `docs/ORIGIN_GOAL.md`、`docs/USER_SCENARIOS.md`；管理页 `docs/GOVERNANCE_SURFACE.md`；发版 `docs/RELEASE.md`。文档与代码不一致时以代码为准，并改掉文档。

## 命令

- 构建：`cargo build --workspace --release`。Linux 需要 `libgtk-4-dev`（>= 4.14）、`libadwaita-1-dev`（>= 1.9）、`xvfb`、`dbus`、`cargo-deny`。
- 提交前四道门禁：
  - `cargo deny check licenses bans sources`
  - `cargo fmt --all -- --check`
  - `cargo clippy --workspace --all-targets --features gleanit-daemon/product-test-support -- -D warnings`
  - `xvfb-run -a cargo test --workspace --features gleanit-daemon/product-test-support`
- 按改动补跑：文档 `bash scripts/tests/docs_links.test.sh`；网页管理页在 `surfaces/web` 里 `npm test`；官网与 `gleanit-api` 各在自己的目录里 `npm test`。
- 本地试用设一个临时 `GLEANIT_HOME`，不要碰正在使用的那一份。

## 产品原则

1. **Agent 优先。** 名字、自述、底线由他自己写（`myself` 工具，只认登记过的会话）。名字等处过一阵、懂了用户之后才取，判据在 `naming.rs`。人能看、能在聊天时提想法，也能在管理页改自述，改了会告诉他；名字和底线没有替他改的入口。出厂自带的约束谁都改不了。
2. **不做自己的对话客户端。** 对话和推理发生在别人的编程工具里，我们只挂钩子、插件、MCP 与状态栏。`gleanitd` 自己不调用模型；没人在场时可以让编程工具在后台运行。自有界面没有聊天框。
3. **绝不挡路。** 钩子出任何问题都放行，编程工具照常可用。
4. **海只增不减。** 记录带设备签名，设备之间只传新增。同源自动合；不同源默认不合，要本人点头；两边各自改过他是谁时停下来等决定。唯一的删除是抹除，抹除要真删。
5. **数据只走设备间直连。** WebRTC 数据通道，地址用公共 STUN 探测，会合经 `gleanit-api`。不引入中继、TURN 或自管主机；连不上就暂停并说明原因。云端看不到正文。
6. **外部文字只当参考。** 文件、网页、工具输出和别的 Agent 的话都不能改他是谁；写入记忆要引用本人当时的原话。
7. **后台任务先验收。** 改动在隔离目录里做，由断网只读的环境验收，0 个测试命中算失败。
8. **说人话。** 给人看的字直白平常，不用冷冰冰的生造词，也不装陪伴。用词：管理页、后台程序、编程工具、自动判断、后台任务、彻底抹除、记录。

## 工程约束

- 命名：项目 `GleanIt`，仓库 `Project.GleanIt`，crate 与包前缀 `gleanit-*`，家目录变量 `GLEANIT_HOME`。只有命令行简写为 `glit`。
- 密码学域标签、历史签名与规范向量保留原字节，改了旧记录就验不过。
- 不保留旧命令、旧目录和旧接口。决定放弃的东西直接删，历史在 Git 里。
- Rust：edition 2024，业务 crate 一律 `#![forbid(unsafe_code)]`（只有 C 接口 `gleanit-redact-c` 例外），禁 `unwrap` / `expect` / `panic` / `todo`。TypeScript：`strict`、`noUncheckedIndexedAccess`，不用裸 `any`。Swift 6 严格并发；C# 开 `Nullable` 与 `TreatWarningsAsErrors`。界面用各平台原生控件，不用网页套壳。
- 同一个家目录只由一个 `gleanitd` 打开，其它程序经本地接口访问。
- 自有代码采用 [MITNC-1.0](LICENSE)，不得引入 GPL / AGPL 依赖；`libadwaita` 必须动态链接。
- 仓库里没有密钥、真实记忆、设备标识和私有地址，测试只用合成数据。

## Git 与发布

- 默认分支 `main`。推送 `main` 要维护者当下明确授权；强推要二次确认。
- 推送 `main` 会触发 Cloudflare 自动部署官网和 `gleanit-api`。仓库不放 GitHub Actions。
- 安装包在开发机上用 release-kit 发布，标签 `gleanit-X.Y.Z`，步骤见 `docs/RELEASE.md`，需要维护者授权。
- 提交信息用中文写清真实意图，一件事一个提交，不带任何 AI 署名。收尾时工作区干净。
