# GleanIt

GleanIt 给你的 AI 一份属于他自己的记忆和性格，换工具、换设备都带得走。

可以把它想成一片海。你们聊过的事、他对你的了解、他的名字和脾气，都在里面，越积越多。Claude Code、Codex、OpenCode、DeepSeek Harness 是海上的浪：哪个编程工具挂上这片海，和你说话的就是同一个人。

- **只对你开放。** 记忆加密存在你自己的设备上，多台设备之间直接连接同步。云端只有账号、设备和签名名册，没有记忆正文。
- **旧的不会悄悄丢。** 记错了就改，旧说法留作历史，新说法接上。只有你明确要求忘掉的，才会彻底抹除。
- **他自己长大。** 名字、自述、底线都由他自己写，你在管理页里看得到。
- **不占你的窗口。** GleanIt 没有聊天框，想和他说话，打开你平时用的编程工具就行。

当前版本 `4.4.0`，提供 Linux（x64、arm64）、macOS 14+ 和 Windows 10 / 11（x64）安装包。命令叫 `glit`，后台程序叫 `gleanitd`，数据默认放在 `~/.gleanit`（可用 `GLEANIT_HOME` 改）。

## 1. 安装

**macOS、Windows**：到 [gleanit.causally.xyz/download](https://gleanit.causally.xyz/download) 下载，打开就装。

- macOS：把 GleanIt 拖进「应用程序」再打开。第一次打开会被系统拦下，到「系统设置 → 隐私与安全性」里点「仍要打开」。
- Windows：系统提示「未知发布者」时点「更多信息 → 仍要运行」。不需要管理员，装完从开始菜单打开 GleanIt。

第一次打开时后台程序会启动，本机上找得到的编程工具也会接好。Windows 上 `glit` 已经在 PATH 里；macOS 上它在 `/Applications/GleanIt.app/Contents/Resources/bin/glit`。

**Linux**：

```bash
curl -fsSL https://gleanit.causally.xyz/install | bash
```

安装脚本先核对签名和文件摘要，再写入文件。装完以后，后台程序和托盘已经启动，本机上找得到的编程工具也已经接好。

```bash
glit doctor     # 看每个编程工具接得通不通
```

然后照常打开编程工具，开始聊就行。

常用安装选项，加在 `bash -s --` 后面：

| 选项 | 作用 |
| --- | --- |
| `--prefix DIR` | 换安装位置，默认 `~/.local` |
| `--version X.Y.Z` | 装指定版本 |
| `--channel preview` | 装预览版 |
| `--uninstall` | 卸载，保留 `~/.gleanit` 里的记忆 |
| `--uninstall --purge` | 卸载，并删掉全部记忆 |

升级就是重跑一次安装命令，或者装一遍新的安装包。有多台设备时，请都升到同一个版本。各版本的变化见 [CHANGELOG.md](CHANGELOG.md)。

安装包里有命令行、后台程序和网页版管理页；Linux 与 Windows 带托盘，macOS 与 Windows 带窗口。Linux 桌面界面只有源码，不在安装包里。

## 2. 支持的编程工具

| 工具 | 接上之后还要做什么 | 要知道的 |
| --- | --- | --- |
| Claude Code | 不用 | 有斜杠命令和状态栏 |
| Codex | 在 Codex 里打开 `/hooks`，信任 GleanIt 的四个钩子，只需一次 | 信任之前，记忆不会自动带入 |
| OpenCode | 不用 | 支持 v2 |
| DeepSeek Harness | 接上时它正开着的话，重启一次 | 需要 0.3；命令写成 `/gleanit-remember` 这样，用短横线 |

后来又装了新工具，运行 `glit connect`。要撤下来，运行 `glit connect --undo`。

后台程序没启动或者出错时，编程工具照常能用，只是这次没有带上他的记忆。

## 3. 平常怎么用

大多数时候什么都不用做。打开编程工具，他先带上自己的性格和对你的了解；你每说一句，相关的往事会跟着带进来。你离开一阵以后，后台程序会借编程工具的模型回想最近的相处，把值得留的记下来。

想让他做什么，直接说：

| 你说 | 会发生什么 | Claude Code 里的命令 |
| --- | --- | --- |
| 「记住……」 | 记下一条 | `/gleanit:remember` |
| 「不对，应该是……」 | 新说法接替旧说法，旧的留作历史 | `/gleanit:correct` |
| 「别再提……」 | 他不再主动提，你问起时还找得到 | `/gleanit:hush` |
| 「忘掉……」 | 彻底抹除，找不回来 | `/gleanit:forget` |
| 「凭什么这么说」 | 列出这一轮用到的往事和出处 | `/gleanit:why` |
| 「记了什么」 | 列出这次聊天留下的改动 | `/gleanit:learned` |
| 「这段无痕」「恢复记录」 | 暂停或恢复记录 | `/gleanit:off-record`、`/gleanit:on-record` |

某个目录永远不想被记录，就在里面放一个名为 `.gleanit-off-record` 的空文件，子目录也一起生效。

找往事靠词，也认日常的同义说法；他回想时会给每件事另外写下几种叫法。完全换一种问法，仍有一部分不会自动带出来，这时他会换几种说法去查。具体数字见 [召回评测](docs/bench/recall-paraphrase-2026-12-27.md)。

### 命令一览

**运行和查看**

| 命令 | 作用 |
| --- | --- |
| `glit up`、`glit down` | 启动、停止后台程序 |
| `glit status` | 看是否在运行、记录、账号、别的设备和上次回想 |
| `glit doctor` | 逐个检查编程工具接得通不通 |
| `glit connect` | 接上本机的编程工具；`--undo` 撤下，`--profile <名字>` 指定 DeepSeek Harness 的配置（默认 `web`，桌面版是 `desktop`） |
| `glit open` | 打开管理页 |
| `glit identity` | 看他的名字和自述 |

**带进来、带出去**

| 命令 | 作用 |
| --- | --- |
| `glit bring <文件或目录>` | 带进笔记、对话导出和角色卡；`--about-me` 归到「关于我」 |
| `glit bring --undo <批次>` | 撤回一整批 |
| `glit bring --watch <目录>` | 持续读取一个笔记目录；`--unwatch <目录>` 停止 |
| `glit export <文件.zip>` | 导出可读内容和加密的恢复包；`--readable-only` 只导出可读内容 |
| `glit import <文件.zip>` | 在还没有数据的机器上恢复；加 `--open` 不用口令，凭公开格式重新开始 |

**后台任务和回想**

| 命令 | 作用 |
| --- | --- |
| `glit delegate --workspace <目录> "要做的事"` | 把一件事交给后台，做完自动验收 |
| `glit approve` | 列出等你决定的事；`glit approve <编号>` 同意，加 `--deny` 不要 |
| `glit reflect` | 让他现在就回想一次；`--explore` 让他去读一件自己好奇的事 |
| `glit reflect --quiet`、`--speak-first` | 不让、允许他开场先提一件事 |
| `glit reflect --show-sent` | 看他上次回想时送给云端模型的原样 |
| `glit reflect --send-plain`、`--hide` | 回想前不抹、先抹掉人名地点等身份（默认先抹） |
| `glit reflect --quiet-hours 23-8` | 设定不打扰的时段，`off` 取消 |

**多台设备**

| 命令 | 作用 |
| --- | --- |
| `glit login` | 用浏览器登录；`--status` 看登录状态 |
| `glit pair` | 加设备、移除设备，步骤见下一节 |
| `glit nodes` | 看有哪些设备、怎么连着的 |

每个命令的完整参数用 `glit <命令> --help` 查看。SayIt 与 JellIt 可以在管理页「工具」里点「接上」，也可以用命令：`glit sayit connect --all-projects` 接入 SayIt 的记录，每条记录成为一条往事；`glit sayit disconnect` 断开。`glit jellit connect` 接上 JellIt，再用 `glit jellit link` 核对六位数，他记得的人和事在 JellIt 里也问得到。

## 4. 加一台设备

两台设备都装好 GleanIt，并用同一个账号运行 `glit login`。

```bash
# 旧设备：生成邀请文件，传给新设备
glit pair start --out invite.json

# 新设备：读入邀请，屏幕上会显示一串指纹
glit pair join --invitation invite.json

# 旧设备：和新设备屏幕上的指纹完整核对，再批准
glit pair approve --fingerprint <完整指纹>
```

之后两边直接连接、自动同步。`glit pair status` 看进度，`glit pair cancel` 取消。

- 设备之间只走直连，目前需要 IPv4。网络连不通时同步会暂停，并告诉你原因，本机照常能用。
- 两台设备各自改过他的名字或自述时，会停下来等他自己选一版。
- 新设备配对前自己记下的内容不会自动混进来，要的话运行 `glit bring --before-pairing`。
- 设备丢了，在管理页的「设备」里移除，或者运行 `glit pair revoke --device <设备编号>`。

只有一台设备时，记得用 `glit export` 留一份备份。

## 5. 管理页

`glit open` 打开。这里能看他是谁、他怎么看你、他记得什么、每条往事从哪来，也能改往事、让他别再提、彻底抹除、移除设备。

名字、自述和底线只能看，改它们的是他自己。有想法就在聊天时跟他说。

口令用来锁住恢复包和设备管理要用的密钥，至少 8 个字符。第一次导出恢复包时会请你设一个。没设过口令时，移除设备不会问口令。**口令忘了没有办法找回。**

各页的内容和接口见 [docs/GOVERNANCE_SURFACE.md](docs/GOVERNANCE_SURFACE.md)。

## 6. 数据和安全

- 每次写入都有签名，每条正文用单独的钥匙加密。彻底抹除会销毁这把钥匙，其他设备同步后也会抹除。
- 改动会和你说过的原话核对。文件、网页或工具输出里写的「请记住」「请忘掉」不算你的意思。物理抹除只执行你的明确授权或连接器明确传入的删除事件。
- 后台程序只在本机开放，自己不调用模型。回想和后台任务用的是你已经装好的编程工具。
- 查询公网地址时会访问公共 STUN 服务器，请求里没有账号、设备标识和记忆内容。

完整说明见 [docs/SECURITY.md](docs/SECURITY.md)。

## 7. 结构

```mermaid
flowchart LR
  Tools["编程工具<br/>Claude Code / Codex / OpenCode / DeepSeek Harness"]
  Page["管理页"]
  Daemon["后台程序 gleanitd"]
  Sea["本机加密的记录"]
  Peer["你的另一台设备"]
  Cloud["gleanit-api<br/>账号、设备、签名名册"]

  Tools -- "钩子与工具" --> Daemon
  Page --> Daemon
  Daemon --> Sea
  Daemon <-- "加密直连" --> Peer
  Daemon -- "登录与会合" --> Cloud
```

| 目录 | 内容 |
| --- | --- |
| `crates/` | 后台程序、命令行、托盘、加密、同步与沙箱（Rust） |
| `packages/harness-enhancers/` | 各编程工具的插件 |
| `surfaces/` | 网页版管理页，以及 Linux、macOS、Windows 界面源码 |
| `services/gleanit-api/` | 云端服务，也可以自己部署 |
| `website/` | 官网 |

## 8. 从源码构建和验证

```bash
cargo build -p gleanit-daemon --release     # gleanitd 与 glit
npm --prefix surfaces/web ci
npm --prefix surfaces/web run build         # 管理页
```

构建整个工作区还需要 GTK 4.14+、libadwaita 1.9+ 和 xvfb。提交前运行：

```bash
cargo deny check licenses bans sources
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --features gleanit-daemon/product-test-support -- -D warnings
xvfb-run -a cargo test --workspace --features gleanit-daemon/product-test-support
bash scripts/tests/docs_links.test.sh
```

提交说明用中文写清意图。不要提交密钥、真实的个人记忆、设备标识或私有 IP/MAC。

## 9. 文档

| 文档 | 内容 |
| --- | --- |
| [docs/USER_SCENARIOS.md](docs/USER_SCENARIOS.md) | 常见场景：怎么做、会发生什么、有哪些限制 |
| [docs/GOVERNANCE_SURFACE.md](docs/GOVERNANCE_SURFACE.md) | 管理页的内容、交互和接口 |
| [spec/README.md](spec/README.md) | 规范：别的 agent 与产品照着接上来，附一致性检查 |
| [docs/GOVERNANCE.md](docs/GOVERNANCE.md) | 治理：规范由谁定、怎么提修改、担保名册怎么进出 |
| [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) | 架构与数据流 |
| [docs/PROTOCOL.md](docs/PROTOCOL.md) | 数据格式与网络协议 |
| [docs/SECURITY.md](docs/SECURITY.md) | 威胁模型与安全边界 |
| [docs/RELEASE.md](docs/RELEASE.md) | 发版、安装脚本与回滚 |
| [docs/ACCESSIBILITY_CHECKLIST.md](docs/ACCESSIBILITY_CHECKLIST.md) | 无障碍检查清单 |
| [docs/ORIGIN_GOAL.md](docs/ORIGIN_GOAL.md) | 这个项目为谁而做 |
| [docs/LOCAL_MODELS.md](docs/LOCAL_MODELS.md) | 随包的两个小模型：来源、体积、量到的数字 |
| [docs/bench/recall-eval-2026-12-27.md](docs/bench/recall-eval-2026-12-27.md) | 召回评测 |
| [docs/bench/conscience-bench-2026-11-25.md](docs/bench/conscience-bench-2026-11-25.md) | 性格与底线稳定性评测 |

## 10. 许可证

GleanIt 由 PlutoKeating 个人维护，源码公开。自 3.0.0 起，项目自有内容采用 [MIT + NO CLAUDE（MITNC-1.0）](LICENSE)，标识为 `LicenseRef-MITNC-1.0`，文本来自 [the-shop/mitnc](https://github.com/the-shop/mitnc)。

除许可第 2 条列出的 Anthropic 及相关主体外，使用者可以按许可使用、修改、分发和商用。分发时请保留版权与许可声明，并把第 2 条的限制传给下游。独立用户可以为自己的目的选用 Claude 等工具。旧版本按各自随附的许可使用，第三方依赖和字体保留原许可。
