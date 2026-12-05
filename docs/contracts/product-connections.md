# Product connection HTTP transport

`quetzalcoatl-fabric::product_connections` 服务于持有 Agent 与设备令牌库的本机 daemon。
它用调用方交入的新鲜 Bearer 与持久化 operation key 管理产品连接，返回经过核对的元数据与独立的
`Zeroizing` Product token。典型用途是超时后保留同一操作，向目标取回同一 generation 的结果。

**当前未接线**：旧 puller、CLI、IPC、PKCE、vault 均未改动。此模块不取得用户同意、不验证用户在场、
不创建操作日志、不写 vault、不重试、不删除本地数据，也不代表真实用户连接流程已经可用。

## 已核对的目标生产者

| 目标 | 固定版本与生产者 | 响应 |
| --- | --- | --- |
| SayIt | `d4761feaba9f96ab9c4f453813fde7372f0c39cd`，`services/worker/src/readapi/connections.ts` 的 `productResponse` / `replay` / `change`；`readapi/routes.ts`，`util.ts::errorBody`；该版本 `docs/READ_API.md` | issuance 九个字段：`connection_id,consumer_id,agent_id,resource_scope,generation,purpose,scopes,expires_at,product_token` |
| JellIt | `d12d6d0ae1986fddfe0982ba93db475be7086495`，`backend/src/routes/connections.ts` 的 `responseBody` / `replayOperation` 与 routes；`backend/src/app.ts` 错误映射；该版本 `docs/API.md` | issuance 六个字段：`connection_id,generation,purpose,scopes,expires_at,product_token` |

两端 revoke 均返回 `{connection_id,status:"revoked"}`，没有 token、generation 或 expiry。
测试直接采用这些 builder 的字段形状，值全部合成；测试 Product token 故意不是可验证 JWT。

## 请求边界

- `Target` 只含 SayIt / JellIt；生产入口只有 `Client::new()`，没有可注入 base URL 或客户端的公开构造器。
  固定 HTTPS origin 为 `https://sayit.plutokeating.beer` 与 `https://jellit.plutokeating.beer`。
- TLS 使用既有 fabric rustls 配置，按固定域名执行 CA / hostname 验证；没有另设 SPKI / 证书指纹 pin。
  禁止 redirect、自动 retry 与代理环境变量；总请求超时 30 秒。测试 origin 注入仅在 `cfg(test)` 中存在。
- Bearer 只发送到以下三种路径，不进入 URL、查询参数或 body：

| 方法 | 路径 | 请求 body | 预期成功状态 |
| --- | --- | --- | --- |
| POST | `/v1/connections` | create 合同 | 201 |
| POST | `/v1/connections/:id/rotate` | 空 | 200 |
| DELETE | `/v1/connections/:id` | 空 | 200 |

- SayIt create 固定 `schema_version:"product.connection.v1"`、`purpose:"gleanit_structure"`、
  `scopes:["sayit.cursor.write","sayit.records.read"]`、`agent_id`、`resource_scope:{project_ids:null|string[]}`。
  显式项目必须已按 ASCII 排序、唯一、1..=50 项；ID 使用目标的安全字符集。不会把省略字段当作 all-projects。
- JellIt create 仅有 `schema_version,purpose,scopes`。`behavior` 仅 `jellit.behavior.read`；
  `feedback` 仅 `jellit.feedback.write`，各自独立创建；不能请求 handoff。
- `ConnectionId` 为 1..=128 字节、首字符字母或数字、其余字母/数字/短横线/下划线。
  dot、百分号、斜杠、反斜杠、query/fragment 均不可进入路径。
- `OperationKey` 精确采用两端的 `[A-Za-z0-9][A-Za-z0-9._:-]{15,127}`；不 trim、不改大小写、不生成隐藏 key。
  调用方必须先持久化 key、操作种类、产品、用途、Agent/资源范围及操作前 generation，再发送。

## 预期上下文与返回值

1. `Contract::sayit` 需要调用方已认证的 subject、Agent 和项目范围；只保留带域分隔的 subject SHA-256。
   不从未验签 JWT 获取 subject。`Contract::jellit` 只允许 behavior / feedback。
2. create 预期 generation 1，首次 ID 由目标生成，响应必须为规范 UUID。之后的 rotate/revoke
   由 `ExistingConnection` 指定权威合同、ID 与当前 generation；可从调用方持久化记录重建。
   rotate 只接受前一代 +1，拒绝跳代、回退、0 或超出 JS safe integer 的预期代次。
3. `Operation::expect_replay` 把已观察元数据绑定到相同 key、产品、用途、动作与前代上下文；
   绑定后 response 的 ID、generation、expiry、consumer 与合同必须完全一致。
   未确认的操作重试要复用原操作前的 generation，不能以可能已写入的新 generation 再构造 rotate。
4. expiry 按两端的**毫秒**验证：必须整秒对齐、晚于本机当前时刻，不超过 30 天 TTL 加 5 秒时钟余量。
   相同操作的 replay 也必须尚未过期。客户端信任调用方的本机时钟。
5. 精确核对 purpose 与排序后的完整 scopes。SayIt 还核对 Agent、显式资源范围与派生 consumer：
   `sub_hash = hex(sha256("sayit-product-sub-v1\0" + sub))`，
   `consumer_id = "gsi_" + hex(sha256("sayit-gleanit-consumer-v1\0" + sub_hash + "\0" + agent_id + "\0" + connection_id))[0:40]`。
   这里 `\0` 表示一个 NUL 字节。JellIt 不接受 SayIt 专属字段。
6. 所有成功信封与嵌套 resource scope 都拒绝未知、缺失或重复字段；不接受扩展字段的静默降级。
   响应流最多 32 KiB（含 chunked），Product/Bearer 最多 16 KiB，token 必须为非空可见 ASCII，无空白或控制符。
7. `ConnectionReply::Issued` 分离 `ConnectionMetadata` 和 `ProductToken`；
   `AccessToken` / `ProductToken` / `IssuedConnection` / `ConnectionReply` 均不实现 Debug、Clone 或 serde。
   Product token 不解码、不验 JWT claims，本模块只验证 TLS 返回的 envelope；目标仍负责 Product 认证。
   secret 与应用层响应缓冲区用 `Zeroizing`，HTTP Authorization 标记 sensitive。
   reqwest、TLS 与 serde 的内部临时缓冲区不提供全进程内存擦除保证。

## 失败分类

| 响应 | 分类 |
| --- | --- |
| 401 / 403 | `ReauthorizationRequired` |
| 409 | `Conflict` |
| rotate/revoke 的精确 410 gone 信封 | `ConnectionGone` |
| 其他可读完整 410，包括账号删除或 create 的 gone | `OtherGone` |
| 429 / 5xx | `Retryable`（保留 key；服务端可能已提交） |
| 其余 4xx | `Rejected` |
| 网络中断/超时、redirect、意外状态、超限/截断流、畸形或不匹配的成功结果 | `UnknownOutcome` |

SayIt gone 必须精确为 `{error:"connection_gone",message:"Connection gone"}`；
JellIt 必须精确为 `{detail:"connection_gone"}`，不能带未知字段。
它们只在固定目标的管理操作响应上识别，依赖目标在返回该代码之前验证 Bearer。
`ConnectionGone` 不触发任何数据删除或 replacement create；下一片调用方决定如何收敛。
所有错误只有静态分类，不保存或格式化 reqwest/serde 原始错误、URL 或原始 body。

## 验证入口

```sh
cargo test -p quetzalcoatl-fabric --lib product_connections
cargo test -p quetzalcoatl-fabric
cargo clippy -p quetzalcoatl-fabric --all-targets -- -D warnings
cargo fmt --all -- --check
cargo deny check licenses bans sources
bash scripts/tests/docs_links.test.sh
```

单测用真实 reqwest 与 loopback TCP 捕获请求、返回 producer-shaped JSON 和 chunked/截断响应。
负例覆盖错字段、缺失 null 范围、错代次、过期/单位错、跨 key replay、redirect 不泄露凭据、超限、超时重试保留 key。
rustdoc compile-fail 覆盖全部四种 secret-bearing 类型的 Debug / Clone / Serialize / Deserialize 禁用。
这些验证不连接生产服务，不验证浏览器授权、用户在场或 vault 原子发布。

### 验证恢复状态（2026-12-05）

`peer_only_sync` 按编译 feature 验证两份合同：默认构建真实返回 `PermissionDenied`，
节点 B 无新增事件或 Packfile；启用 `direct-objects` 后保留同步、解密、幂等、Packfile
身份与撤销后的拒绝断言。fixture 在错误或 panic 后先 await 已创建节点的 shutdown，
再传播原错误或 panic；B 初始化失败也关闭 A。四个故障注入测试通过远端真实 QUIC
连接的 application-close 验证清理，保留节点句柄和观察端以排除 runtime Drop。
两种模式各 5 个测试通过，没有放宽生产权限或默认 feature。

```sh
cargo test --offline -j 1 -p quetzalcoatl-fabric --test peer_only_sync
cargo test --offline -j 1 -p quetzalcoatl-fabric --features direct-objects --test peer_only_sync
```

Go interop 两种模式各 3 个测试通过：两者均实际执行 QAD、配对、Ping、传统 Hub 加密同步
与 canary 扫描；默认模式在已认证 DirectIp 上逐项断言对象 RPC 返回 `PermissionDenied`、
handler 零调用且接收端无状态变更；feature 模式保留同步、移交、worker 与 relay 隔离断言。

验证使用隔离 HOME/XDG、离线依赖和独立网络命名空间。仅 loopback 会使 QAD 缺少 IPv4
接口报告；需在该命名空间内创建 UP 的 veth 对（`192.0.2.1/30`、`192.0.2.2/30`），
无默认路由、无 host 连接。原二进制在此环境通过，不改 QAD 实现或超时阈值。
这些结果不代表 transport 已接线或发布可用。

完整 fabric 默认与 `direct-objects` 门禁各为 54 passed（38 项运行测试、16 项 doctest）、
0 failed、1 项既有 `namespace_device` ignored；未改该额外网络验收脚本的条件。
workspace clippy、feature clippy、fmt、deny、文档检查通过。xvfb workspace test 在构建时
根卷可用空间降到 791 MiB，被资源保护停止（exit 75），尚未执行 workspace 测试；
完整 workspace test 门禁仍 **BLOCKED**，需先由维护者提供构建空间再复验。
