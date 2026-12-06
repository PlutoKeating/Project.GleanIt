# JellIt Product 连接

管理合同见 [Product connections](product-connections.md)。

```sh
glit jellit connect --purpose behavior
glit jellit status --purpose behavior
glit jellit reauthorize --purpose behavior
glit jellit disconnect --purpose behavior
glit jellit cancel --purpose behavior # 仅取消尚未尝试目标请求的新连接
```

`feedback` 使用另一条独立连接，将命令中的 `behavior` 换成 `feedback`。不请求 handoff 权限。
当前 daemon 的 Agent、签名根和唯一 owner pin 决定授权对象；登录不能创建、切换或确认 Agent。

每次管理授权分别执行 owner 与业务 PKCE，均使用 `gleanit-runtime` 和准确回调
`xyz.causally.gleanit://auth`。owner 仅请求 `openid`，由固定 issuer `/userinfo` 核身；
业务仅请求 `jellit.behavior.read` 或 `jellit.feedback.write`。业务 access token 与 owner 必须同 subject，
且固定 JellIt 目标必须验证同一 Bearer 并返回成功结果，daemon 才能发布 Product token。
Product token 是 opaque 值，只在本设备密封 vault 中保存，不进入 IPC reply、导出或日志。

CLI 自动打开浏览器，用隐藏输入接收完整回调。无浏览器时明确阻塞，不打印含 state 的授权 URL。
尚未发起目标请求的新连接可显式 cancel；取消状态设备密封，随后 connect 使用新 key。
目标请求前必须先持久化 attempt marker；一旦可能触达目标，即使后续返回 403 也不能取消或换 key。
目标超时或本机提交失败保留原操作；重新运行同一命令完成实际授权后，用相同 key 重放。
断开先落盘停用，再请求远端 revoke；失败不恢复凭据使用。确切 revoke/gone 后清理精确 token family，
保留本地数据绑定、投影、账本和游标。再次连接执行 fresh create。

## 数据消费状态

**Product 数据 pull 尚未接通。** `glit jellit pull` 与原专用 reader 管理 IPC 均明确拒绝，
不调用业务 GET、反馈、投递、事项或 Jennifer 的接口，不回退旧凭据。

[行为合同夹具](jellit.behavior.v1.json) 描述观察的 aggregate、authority、完成位和来源字段；
管理连接成功不代表该夹具对应的消费流程已运行。管理流程不修改来源文件，也不把观察写入良知或模型。

验收入口：`cargo test --offline -j 1 -p gleanit-daemon --features product-test-support --test product_connection_lifecycle`。
测试使用合成 owner、真实 master IPC、reqwest、SQLite 和已核对的 producer response 形状，不操作真实账号。
