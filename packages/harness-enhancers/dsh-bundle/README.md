# GleanIt 的 DeepSeek Harness 适配包

内嵌在 `glit` 里，由 `glit connect` 写进 dsh 的 profile，`glit connect --undo` 撤下。需要 dsh 0.3。

```sh
glit connect                     # 接到 web
glit connect --profile desktop   # 接到桌面版
glit doctor                      # 看接得通不通
```

## 它做什么

| dsh 的挂点 | 做的事 |
| --- | --- |
| `agent/created` | 取回他的核心，放进会话上下文 |
| `agent/pre-step` | 带上与这句话相关的往事，跟着那句话留在对话里；斜杠命令的说明也在这里附上 |
| `tools/pre-execute` | 拦住命令行里对 `glit hook`、`glit mcp` 的调用 |
| `agent/turn-stopping` | 登记这一轮，交出对话记录的位置，供核对原话和之后回想 |

工具经 dsh 自带的 MCP 客户端接到 `glit mcp --host dsh`。斜杠命令与 Claude Code 插件用同一份文案，
写成 `/gleanit-remember` 这样。

普通事实、偏好和改动引用当前用户原话即可；彻底抹除仍要求明确说出来。

子代理里什么都不做。`glit` 不在、超时或答复读不懂时，dsh 照常工作。

`lib/managed.js` 是后台借 dsh 回想时加载的另一个插件，只负责管住工具。

## 开发

```sh
npm install
npm test
```

`lib/` 是编译产物，要一起提交：`glit` 编译时直接内嵌它。`src/dsh-types.ts` 按 dsh 0.3.0-rc.2 的公开声明手写。
本适配包采用 [MITNC-1.0](LICENSE)。
