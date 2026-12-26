# Product 连接管理与设备封存

`gleanit-fabric::product_connections` 服务于持有 Agent 与设备令牌库的本机后台程序。
它用调用方交入的新鲜 Bearer 与持久化 operation key 管理产品连接，返回经过核对的元数据与独立的
`Zeroizing` Product token。典型用途是超时后保留同一操作，向目标取回同一 generation 的结果。

管理入口已经接到 CLI → master IPC → 独立 owner/业务 PKCE → 目标 HTTP → 本设备 vault。
SayIt 与 JellIt 的数据 pull 都已接 CLI、现有后台调度与 master IPC。
正式版开放 SayIt 的读取与 JellIt 的读取加交付；交回 SayIt、向 JellIt 写反馈由 `EVERYTHING_OPEN` 关着，对端开放以后再打开。

```sh
glit sayit connect --projects project-a,project-b # 或显式 --all-projects
glit sayit status
glit sayit pull                             # 可选 --home DIR，只输出安全计数摘要
glit sayit reauthorize
glit sayit disconnect                       # 加 --local 只清掉这台机器上的，不联系 SayIt
glit sayit cancel                           # 取消没有在 SayIt 那边建成的新连接
glit jellit connect                          # 读做成了什么，也把他记得的交过去
glit jellit link                             # 核对六位数
glit jellit status | giving | pull | reauthorize | disconnect | cancel
```

后台程序 必须已经运行，当前 Agent/root 必须有唯一已确认 owner pin。命令不接收 Agent 切换参数、
token 或 callback 参数。CLI 打开系统浏览器并从隐藏输入接收准确 callback；无浏览器则明确阻塞。
交给平台启动器的 URL 只有一次性 loopback 地址；含 PKCE state 的授权 URL 经内存 redirect 发送，
不进入 argv、stdout/stderr 或文件。没有安装系统 URI handler，授权者需要能取得该准确原生 callback。

## 在界面上接

管理页与桌面端的「工具」用 `sea_products` 与 `sea_product_act`（见[管理面](../GOVERNANCE_SURFACE.md)）走同一条路，由后台程序自己接回调：
每次在 `127.0.0.1` 的随机端口上开一个一次性入口，先后送浏览器去所有者确认与产品用途两张授权单，各用新的 state 与 PKCE；
回调用登录已登记的回环地址，端口之外逐字相同，十分钟没有同意就作废。界面只拿到入口地址，授权码与令牌留在后台程序里。

「停用」只在这台机器上记一个标记：连接还在，后台不去读也不去送，恢复时马上读一次。断开与清掉连接时标记一起清掉。

## 本机管理状态

- 每个 Agent 的三个用途分别有一个操作 gate；网络期间释放 后台程序 全局 state 锁。
- `begin` 先设备密封 intent：Agent、root、owner hash、stable local ID、operation key、动作、
  prior ID/generation 和资源范围。待完成操作不能换 key、动作或范围。
- 新 intent 的密封 `target_attempt` 为 `not_attempted`。浏览器不可用、用户否决或 OAuth 核身失败时，
  若尚未向产品目标尝试请求，`cancel` 可明确取消该新连接，再用正确范围重新 connect。
  cancel 经 master IPC 核对当前 pin 与完整 operation 引用，持久化 cancelled，保留 stable local ID；
  新 connect 才产生新 key。它不取消 rotate/revoke，也不删除 payload 或 token family。
- 兑换业务 grant 并完成本地校验后，后台程序 **先提交** `may_have_reached_target`，然后才调用目标。
  marker 提交失败时目标请求数为零。该 marker 表示可能触达目标，不表示已成功提交；进程中断、
  超时、丢响应都不能把它降回 not_attempted，恢复必须继续原 key/intent。
  例外是目标明确答 `503 not_ready`：它还没开放，什么也没建成，marker 退回 not_attempted，可以取消。
- owner 请求 `openid` 并经固定 `/userinfo` 核身；独立业务 PKCE 仅请求精确 purpose scopes，
  两者使用 `gleanit-runtime` 与 `xyz.causally.gleanit://auth`。不请求 audience/offline_access，
  不持久化 code/verifier/access/refresh。decoded 业务 claims 只用于拒绝不同 subject 或 scope。
- 相同 Bearer 必须由固定 Product 目标验证成功；网络前后复核 pin、操作 key 与持久化状态。
- `product-connection/v1/<agent>/<purpose>` 保存设备密封管理记录。经过 transport 校验的新 metadata
  与 token value、manifest、完成记录一次事务发布。加载只取该记录给出的 expected tuple。
  原 prior tuple 保持不可变；不持久化尚未原子提交的 observed response，因此恢复不需要把 JSON
  伪装成 `expect_replay` 的认证凭据。
- 未知结果或本机事务失败仍为 pending。重新运行同一命令取得用户在场授权，按原 key/intent 重放。
  目标答 `409 stale_connection` 时问一次 `/v1/me`：连接已被那边撤销，就走本机清理；否则失败关闭，不猜代次或循环 rotate。
- 用户可以随时 `disconnect --local`：不联系目标，只清掉本机的令牌、读者钥匙与口信秘密。那边的连接留着，要到那边去断。
- disconnect 先落盘 pending-revoke；确切 revoke/gone 后记录 cleanup，精确删除 token family，
  再记 revoked。cleanup 中断后由下一次管理操作继续，不再要求授权。断网和失败不会恢复凭据使用。
- revoked 后只有明确 connect 才 fresh create；保留 stable local ID，不清投影、账本或游标。
  旧密封代次即使存在也不能通过当前 expected tuple 被选中；精确 revoke 会删除整族。
- IPC reply/status 只有安全 metadata，含 `target_attempt`、`cancellable`；SayIt 标明 `data_pull:"available"`，JellIt 仍为 `not_connected`；active 仅表示本机已发布，
  不表示刚探测过远端在线状态。管理方法不在 Web allowlist。

## 已核对的目标生产者

| 目标 | 固定版本与生产者 | 响应 |
| --- | --- | --- |
| SayIt | `e97caf92d69864f65e3d28da1c118970f17aebab`，`services/worker/src/readapi/connections.ts` 的 `productResponse` / `replay` / `change`；`readapi/routes.ts`，`util.ts::errorBody` | issuance 九个字段：`connection_id,consumer_id,agent_id,resource_scope,generation,purpose,scopes,expires_at,product_token` |
| JellIt | `35626e0a2b20dfc8de54a58ed05066680a3e14dd`，`backend/src/routes/connections.ts` 的 `responseBody` / `replayOperation` 与 routes；`backend/src/app.ts` 错误映射 | issuance 六个字段：`connection_id,generation,purpose,scopes,expires_at,product_token` |

两端 revoke 均返回 `{connection_id,status:"revoked"}`，没有 token、generation 或 expiry。
测试直接采用这些 builder 的字段形状，值全部合成；测试 Product token 故意不是可验证 JWT。

## 请求边界

- `Target` 只含 SayIt / JellIt；生产入口只有 `Client::new()`，没有可注入 base URL 或客户端的公开构造器。
  默认地址为 `https://sayit.causally.xyz` 与 `https://jellit.causally.xyz`。启动后台程序时可用环境变量
  `GLEANIT_SAYIT_ORIGIN`、`GLEANIT_JELLIT_ORIGIN` 换成自己部署的；只收 https 的源站，写错直接报错，不换回默认。
- TLS 使用既有 fabric rustls 配置，按固定域名执行 CA / hostname 验证；没有另设 SPKI / 证书指纹 pin。
  禁止 redirect、自动 retry 与代理环境变量；总请求超时 30 秒。跨 crate 测试注入仅在非默认
  `product-test-support` feature 下存在，构造器严格限制 loopback；发布不得启用该 feature。
- Bearer 只发送到以下三种路径，不进入 URL、查询参数或 body：

| 方法 | 路径 | 请求 body | 预期成功状态 |
| --- | --- | --- | --- |
| POST | `/v1/connections` | create 合同 | 201 |
| POST | `/v1/connections/:id/rotate` | 空 | 200 |
| DELETE | `/v1/connections/:id` | 空 | 200 |

- SayIt create 固定 `schema_version:"product.connection.v1"`；只读时 `purpose:"gleanit_structure"`、
  `scopes:["sayit.cursor.write","sayit.records.read"]`，同意交回时 `purpose:"gleanit_structure_context"`、
  `scopes:["sayit.context.write","sayit.cursor.write","sayit.records.read"]`；另有 `agent_id`、`resource_scope:{project_ids:null|string[]}`。
  显式项目必须已按 ASCII 排序、唯一、1..=50 项；ID 使用目标的安全字符集。不会把省略字段当作 all-projects。
- JellIt create 仅有 `schema_version,purpose,scopes`。`behavior_context` 为 `jellit.behavior.read` 加 `jellit.context.write`；
  `feedback` 仅 `jellit.feedback.write`，各自独立创建；不能请求 handoff。
- `ConnectionId` 为 1..=128 字节、首字符字母或数字、其余字母/数字/短横线/下划线。
  dot、百分号、斜杠、反斜杠、query/fragment 均不可进入路径。
- `OperationKey` 精确采用两端的 `[A-Za-z0-9][A-Za-z0-9._:-]{15,127}`；不 trim、不改大小写、不生成隐藏 key。
  调用方必须先持久化 key、操作种类、产品、用途、Agent/资源范围及操作前 generation，再发送。

## 预期上下文与返回值

1. `Contract::sayit` 需要调用方已认证的 subject、Agent 和项目范围；只保留带域分隔的 subject SHA-256。
   不从未验签 JWT 获取 subject。`Contract::jellit` 只允许 behavior / behavior_context / feedback。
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
`ConnectionGone` 不触发数据删除或自动 replacement create；后台程序 停用并清理精确 token family。
所有错误只有静态分类，不保存或格式化 reqwest/serde 原始错误、URL 或原始 body。

## 验证入口

```sh
cargo test -p gleanit-fabric --lib product_connections
cargo test --offline -j 1 -p gleanit-daemon --test product_connection_lifecycle
cargo test --offline -j 1 -p gleanit-daemon --features product-test-support --test product_connection_lifecycle
cargo test -p gleanit-fabric
cargo clippy -p gleanit-fabric --all-targets -- -D warnings
cargo fmt --all -- --check
cargo deny check licenses bans sources
bash scripts/tests/docs_links.test.sh
```

单测用真实 reqwest 与 loopback TCP 捕获请求、返回 producer-shaped JSON 和 chunked/截断响应。
负例覆盖错字段、缺失 null 范围、错代次、过期/单位错、跨 key replay、redirect 不泄露凭据、超限、超时重试保留 key。
rustdoc compile-fail 覆盖全部四种 secret-bearing 类型的 Debug / Clone / Serialize / Deserialize 禁用。
后台程序 集成测试使用真实 IPC/reqwest/SQLite、PTY 隐藏输入及浏览器启动器替身，覆盖 CLI deny/accept、
同 key 重启恢复、事务中断、精确撤销及 canary 扫描。浏览器/issuer/Product 均为隔离合成 fixture；
没有连接生产服务，没有实际用户账号授权或真实桌面浏览器验收。

完整 workspace 验证使用隔离 HOME/XDG、离线依赖与无默认路由的网络命名空间；设备间直连测试需要
UP 的非 loopback veth。按 `-j 1` 串行构建并监控空间。默认构建和非默认测试 feature 分开验证，
局部测试不能代替完整 workspace gate。

## SayIt Product 数据消费

- 生产者锁定同一 SayIt `e97caf92` 的 `hubside.ts::me/changes/snapshotKey/putCursor` 与路由 allowlist。
  Product me 精确七字段：`connection_id,consumer_id,agent_id,generation,scopes,project_ids,head_rev`。
  缺少 nullable 的 `project_ids` 也拒绝；不接受旧 PAT `user_hash/account`。数据 me 只核对管理绑定。
- secret 只能由密封管理 record 提供完整 family/generation，再经 `vault.load_expected` 取得。
  拉取上下文没有 Debug/serde；JSON 进度不能选择 authority、generation、token 或 origin。
- 单个 SayIt 连接同时持有 records.read/cursor.write；读取与 ack 共用连接 gate，管理竞争立即 busy。
  HTTP 前后、写图/删除/写进度和 ack 前都短锁复核完整 record 与 Agent/root/owner pin；网络无全局锁。
- 固定 SayIt origin、敏感 Product header、无 redirect/proxy/隐式重试；me/ack 32 KiB、snapshot 32 MiB，
  changes 有界且所有分页字段必填。快照 SHA256 校验后再解析；只有确切 `410 cursor_too_old` 才从零重建。
- 来源 hash 来自 changes，不混用本机 owner hash 或管理 consumer 派生用的 Product subject hash。
  Product 不提供词表；兼容未知 op 的测试只验证忽略非来源消息，不声称 producer 会发送词表。
- rotate 同范围保留进度；缩范围须 disconnect → fresh connect。fresh target 从零重建，完整分页和必要快照
  全部成功后才按 provenance 删除缺失来源，独立批注/其他来源保留，用户显式依赖进入待确认。
  多项目记录按 producer 的「任一项目命中即整条可见」保留，不在客户端裁切结构。
- 完整授权视图缺失不构成源删除证据：图墓碑必填 `kind:scope_excluded`。后续授权的 changes 再包含该来源时，
  重新下载、hash/结构校验后只替换这个来源的排除标记，即使 source rev 未增加也能恢复；partial/403/404 不解除标记。
  明确 deleted 使用 `source_deleted` 修订墓碑，本人永久擦除使用 `erased`。后者阻挡所有自动导入，前者保留已有旧修订围栏。
  即使来源已因范围缩小而没有图节点，随后到达的明确删除也升级墓碑；范围排除永不覆盖源删除或永久擦除。
  此三类标记经现有图 snapshot 持久化和重启恢复；没有旧格式迁移或缺字段默认。结构恢复不会自动重建已经销毁的派生记忆。
- 图 → 来源账本/游标 → ack 顺序可重试，非跨文件事务。图已存而进度失败的来源也从图 provenance 纳入后续重建清理。
  ack 只推进管理 consumer；服务端只增，较低请求不能让它回退。临时 ack 失败明确返回错误，下次无新变更也重试。
- me/changes/snapshot/ack 的 401/403 都持久标记当前代 needs_reauth、保留已提交数据；旧结果不能污染新 binding。
  重新授权方可继续，不能以授权失败伪报拉取成功。

所有 Product E2E 凭据均经真实 Begin/Authorize、HTTP 和 vault 发布，未伪造 Active 或直接写 token。
测试入口必须显式启用 feature（默认 workspace 不包含这些 required-feature 目标）：

```sh
cargo test -p gleanit-daemon --features product-test-support --test sayit_pull --test sayit_structural_e2e --test product_connection_lifecycle
cargo test -p gleanit-fabric --features product-test-support --test sayit_read_contract
```

运行后核对实际执行的测试数，零个测试不算通过。真实 Worker/D1/JWT issuer、生产账号与桌面授权未在合成 loopback 验收内。

## 成为往事，与交回去

- 每条记录落成一条往事（`sayit_memory.rs`）：标题、摘要与用户自己说的几句，编号由来源算出，跟着来源改、跟着来源删。
  用户改过或抹掉的不写回。`sayit/memories.json` 记本机写成过哪些；没有这个文件而图里已有来源时，从头拉一遍补上。
- 快照可以是封给本机读者公钥的信封，位置 `sayit/record/<session_id>/graph`，在本机打开；规格与向量见
  `spec/vectors/product_envelope_v1.json`。
- 变更流的 `rev` 逐条递增、不超过这一页的 `next`，否则整页不收。编号可以跳：范围外的变更不会出现。
- 某个接口答 `403 product_operation_forbidden` 表示它还没开放，不影响拉取，也不算授权失效。
- 交付（`product_giving.rs`，正式版只对 JellIt 开）按读者配对的协议做：先只亮出承诺，用户在两边核对同一个六位数，才钉住库公钥；
  之后每次写之前核对代次，跟着作证换代，对不上就停写并落盘。断开时先送一份空清单，再删读者钥匙、口信秘密与库公钥，重新接要全部重来。
  挑哪几类由工具页的开关定，不含静音的、凭据、证件号、银行卡号。

CLI `glit sayit pull [--home DIR]` 只向选定的已运行 后台程序 发送 SayItPull，不接收 token、origin 或项目参数。
成功输出 connected/added/updated/erased/cursor/rebuilt/needs_confirmation 计数摘要；错误映射 IPC code，
非零退出且不打印成功摘要。真实 glit 子进程测试覆盖显式 --home 优先于隔离环境、无 --home 使用环境、
实际 graph/cursor/ack、四类接口的 401/403、needs_reauth 零追加请求、非法参数零请求。
