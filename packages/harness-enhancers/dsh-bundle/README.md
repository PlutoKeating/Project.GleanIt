# GleanIt 的 dsh 适配包

`gleanit-dsh-bundle` 是标准 dsh bundle，把 DeepSeek Harness 接到本机的 GleanIt 后台程序。
对话与推理仍在 dsh 里；适配包负责带入核心与往事、注册工具，并把回合信号交给后台程序。

## 先看这里

- npm 上的适配包停在 2.1.9，没有随 GleanIt 4.0.0 更新。
- 安装 dsh 插件需要 `pnpm`，没有它 `glit connect` 接不上 dsh。
- npm 上现有的 2.1.9 里，改正、不再提、抹除三个工具没有传往事编号，调用会失败；源码已补上，等下次发布适配包。在那之前请用管理页（`glit open`）。

## 安装

```sh
dsh plugin --profile web add gleanit-dsh-bundle
```

桌面版把 `web` 换成 `desktop`。

建议先按仓库根目录的说明装好 GleanIt，再运行 `glit connect`。只装适配包时，首次启动会在后台尝试下载同版本的
完整程序，验签、解包并启动。失败只写入 `install/bootstrap.json`，dsh 照常工作。

安装期没有 `install`、`postinstall` 或 `prepare` 脚本，不需要批准构建脚本。

## 它做什么

- `agent/created`：取回核心，注册为会话上下文。
- `agent/pre-step`：提交前取回相关往事，并把当前用户原话作为可引用的改动证据；彻底抹除仍要求明确说出来。
- `tools/pre-execute`：拒绝在 shell 或 `terminal_send` 里调用`glit hook`、`glit mcp`。
- `agent/turn-stopping`：登记这一轮的相处记录。
- 直接注册十个 dsh 工具，通过一次性 stdio JSON-RPC 调用 `glit mcp`。

工具通道不依赖 `mcpManager`，也不使用带额外版本限制的 `dsh-mcp-client`。
因此本机 dsh 0.2.1 与后续 0.2.x 都能激活适配层。`engines.dsh` 为 `>=0.2.0 <0.3.0`，
`engines.node` 为 `>=24.9.0`。

子代理（`session.header.origin === "subagent"` 或有委派深度）与后台任务不挂适配层。
钩子失败、超时或答复畸形都按没有结果处理，不影响 dsh。

## `glit` 从哪来

按顺序查找：显式 `GLEANIT_GLIT`、安装回执里的 `glit_bin`、平台子包、PATH。
回执在 `<GLEANIT_HOME>/install/receipt.json`；家目录默认是 `~/.gleanit`，
Windows 上是 `%LOCALAPPDATA%\GleanIt`。

## 卸载

`dsh plugin remove` 只移除适配层，不停止后台程序，不删除海。卸载 GleanIt 本体走安装器的卸载流程。

## 本地开发

```sh
npm install
npm run build
npm test
npm pack --dry-run
```

类型来源：`src/dsh-types.ts` 按 dsh 0.2.2-rc.5 的公开声明手写，并在 0.2.1 上做了真实启动验证。
工具定义使用 dsh 自带的 `@deepseek-ai/dsh-tools`。本适配包采用 [MITNC-1.0](LICENSE)，第三方依赖遵循各自的许可。
