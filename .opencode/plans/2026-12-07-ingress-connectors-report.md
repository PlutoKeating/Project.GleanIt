# Task3c：原生入站连接器交接

范围：Telegram bot poll、飞书企业自建长连接、钉钉机器人 Stream CALLBACK 文本的真实 HTTPS/WSS I/O。只新增 channels 连接器、测试、模块注册与必要依赖。没有改 Inbox、旧 drivers/outbound/supervisor、daemon、fabric、group 或服务；没有接账号 Actor、元数据成功模拟、宿主调度或生产配置。

## 文件与 API

- `crates/gleanit-channels/src/connectors.rs`：Session、来源凭据、脱敏错误、取消/join。
- `src/connectors/{transport,telegram,websocket,feishu,dingtalk}.rs`：TLS/地址边界、poll、单物理连接、协议和受控 ACK。
- `src/connectors/feishu/{schema.rs,pbbp2.proto}`、`src/connectors/NOTICES.md`：官方 protobuf 描述符对应字段、prost codec 与 MIT 归属。
- `crates/gleanit-channels/tests/connectors.rs`、`tests/connectors/**`：合成 CA、真实 HTTPS/WSS、协议和 Inbox 退休接口集成。固定 protobuf 样例含可重建 textproto 和独立 protoc 编码的 base64。
- crate `Cargo.toml`、根 `Cargo.toml`/`Cargo.lock`：必要依赖增量；`src/lib.rs` 只加模块注册。

公有入口 `gleanit_channels::connectors::*`：

```rust
Source::telegram(token: impl Into<String>, expected_bot_id: u64) -> Source
Source::feishu(app_id: impl Into<String>, app_secret: impl Into<String>) -> Source
Source::dingtalk(client_id: impl Into<String>, client_secret: impl Into<String>) -> Source
Source::official_transport(&self) -> Result<TransportConfig>

TransportConfig::new(api_origin: &str, websocket_origins: &[&str],
                     extra_ca_der: Vec<Vec<u8>>) -> Result<TransportConfig>

Session::start(source: Source, config: TransportConfig,
               binding: inbox::Binding, run: inbox::Run) -> Result<Session>
Session::next_batch(&mut self) -> impl Future<Output = Result<Option<inbox::Batch>>>
Session::acknowledge(&self, ack: inbox::AuthorizedAck)
    -> impl Future<Output = Result<()>>
Session::cancel(&self)
Session::close(self) -> impl Future<Output = Result<CloseReport>>

CloseReport { closed_websocket: Option<inbox::ClosedWebSocket>, outcome: Result<()> }
```

`start` 必须在现有 Tokio runtime 内调用，返回后在该 runtime 的一个任务中做鉴权/收取；无新 runtime、线程、守护进程、环境凭据或 GLEANIT_HOME 访问。`Source`、配置、Session、错误的 Debug/Display 不带 URL、正文或凭据。收到的 Batch 沿用 Inbox 的脱敏 Debug。

### Controller 调用契约

1. 外层先验证 source 配置、账号绑定、当前租约与已安装的恢复 floor，再 start。来源身份和 `Binding.source_id` 的持久对应关系由外层配置维持。Telegram getMe 验 expected bot；飞书鉴权端点用 appID/secret，业务 header.app_id 须一致；钉钉用明确 clientID/clientSecret 申请 CALLBACK 订阅，未把旧出站 token 转为 Stream 身份。
2. `next_batch` 返回完整批；外层先 Inbox.receive、发布原件、取得真实认证元数据精确回执、Inbox.authorize，最后将 Inbox.authorized_ack 的原件传给 acknowledge。**AuthorizedAck 是受信调用方 DTO，连接器不验证云授权真实性，不得自行构造生产授权。** 发送端比对完整 Binding、run、id/checkpoint seq；WS 还比对实际 connection/message 和本连接已收到的待确认材料。
3. acknowledge 成功仅代表 HTTP 成功响应或 WS 帧完成本机发送，不能证明 WS 平台已经业务处理。失败/取消可能已有在途字节，不能声称“绝未 ACK”。外层按实际结果标 Sent 或保留 Unknown；不能更改原 target 重试。
4. Telegram 默认首 poll 无 offset；恢复授权可直接交 acknowledge。每个正 offset 只取该 ACK 固定值；返回新批不继承授权。空 poll 继续同一已授权 offset（或初始无 offset）。已有 webhook 报 WebhookConflict，不调用 deleteWebhook；HTTP/API 409 报 PollConflict。负 offset、零 offset、错误绑定/运行拒绝。
5. 一份 Session 最多一条物理 WS。连接断开后结束，不偷偷重连；外层重新检查租约/资格后创建新 Session，重新申请官方 endpoint/ticket，取得新随机连接 ID。旧连接 ACK 在新 Session 拒绝。没有在连接器内部照搬 SDK 的无限重连循环，也没有自动恢复业务所有权。重试节流/次数由唯一 controller 管理。
6. 失租先 cancel，再 **await close**。close join 返回前，实际 socket 和读取/发送/心跳 future 已销毁。只有确实握手成功的连接才返回精确 ClosedWebSocket；HTTP、TLS/握手失败不伪造该事实。外层可用它逐项调用 Inbox.retire_closed_websocket_ack；不能把 Retired 当 Sent。Drop 只请求取消，不提供 join/关闭证明，不能用 Drop 代替这一步。
7. next_batch 的 None 表示 I/O 结束；必须 close 并检查 outcome。错误通过事件通道尽力投递，队列已满时最终错误仍由 CloseReport 给出。WS 消费跟不上会 Limit 结束并保留未 ACK 的真实语义，不无界堆积。

## 协议与边界

- Telegram：[官方 Bot API getUpdates/getMe/getWebhookInfo](https://core.telegram.org/bots/api#getupdates)。POST JSON，allowed_updates 仅 message/edited_message，limit=100、timeout=30；update_id 作稳定键，编辑为 Edit，文本/caption 外为 Ignored。
- 飞书：[官方 Python SDK v1.5.3 ws](https://github.com/larksuite/oapi-sdk-python/tree/v1.5.3/lark_oapi/ws)，对照 `client.py`、`const.py`、`model.py`、`pb/pbbp2_pb2.py` 的 FileDescriptor；另对照 [Go SDK v3.4.0 client.go](https://github.com/larksuite/oapi-sdk-go/blob/v3.4.0/ws/client.go)。POST `/callback/ws/endpoint`，AppID/AppSecret；service_id 取 URL；protobuf CONTROL ping/pong，PingInterval 可由 endpoint/pong 更新；DATA sum/seq 分片按 message_id 合并；ACK 保持 SeqID/LogID/headers/可选字段并写 code=200。event_id、transport message_id、本地物理 connection_id 分离。仅 im.message.receive_v1 text 为 Message，其余有完整事件信封者为 Ignored。
- 钉钉：[官方 SDK 固定 commit 8d8bb1c630848fee1ae8c7bdd11bc1b78097b611](https://github.com/open-dingtalk/dingtalk-stream-sdk-python/tree/8d8bb1c630848fee1ae8c7bdd11bc1b78097b611/dingtalk_stream)，`stream.py/frames.py/handlers.py/chatbot.py`。POST `/v1.0/gateway/connections/open`，仅订阅 CALLBACK `/v1.0/im/bot/messages/get`；ticket 正确 URL 编码；SYSTEM ping/disconnect 按协议响应、断开；CALLBACK 以 headers.messageId ACK、msgId 去重，data 是 JSON 字符串。无 EVENT 订阅/重试承诺，机器人离线重投不作保证。
- 只支持完整可识别的业务信封。非法 JSON/protobuf、缺必需身份/事件键、未知控制协议直接 Protocol 结束，不能伪造可确认材料。有效信封中的非文本业务交 Ignored，仍等待外层落盘与精确授权后才 ACK。
- 业务 body 是去掉协议凭据字段后的确定性 JSON 编码，保留用户文本字符串值（包括空白、token 字样和嵌套 content 原字符串），不保证 JSON 排版/键顺序原字节。飞书删除顶层及 header.token；Ignored 的 card.action.trigger 还按官方 `event/callback/model/p2_card_action_trigger.py` 删除 event.token/event.context.preview_token，保留 action/form 内用户字段。钉钉不把传输 headers 放进 body，删除 sessionWebhook/sessionWebhookExpiredTime 和协议媒体 downloadCode（含 content.richText 项）；不做正文正则替换。原始网络响应/握手 URL/临时票据均不保存入 Inbox。
- HTTP 和 WS 都使用正常 CA/SAN 校验；HTTP 禁全部 redirect、禁隐式代理，WS 不跟随 upgrade redirect。`TransportConfig::new` 只接受 HTTPS API origin 与明确 WSS origins，禁止用户名/密码/fragment；来源发现地址按配置精确 host/port 校验后才连接。没有任意 WSS 返回地址兜底或跳过 TLS 的开关。官方默认只放行对应平台固定域名；平台未来域名变更应更新受信配置，不能静默接受。
- 有界：HTTP/WS wire 1 MiB，事件 body 256 KiB，ID 512 字节；飞书最多 32 分片、16 个部分消息、部分消息合计 1 MiB、5 秒存活；最多 128 个待确认 WS target、8 个未交付 Batch、8 个 ACK 命令；HTTP/连接/发送 45 秒上限。取消优先于 I/O，无需等待半包、心跳间隔或超时。

## 依赖与许可

新增解析包只有 prost **=0.14.6**（Apache-2.0）、prost-derive **0.14.6**（Apache-2.0）及其 itertools **0.15.0**（MIT OR Apache-2.0）；锁定 crates.io checksum，无 git 源。protobuf 无 build sidecar/新二进制，也未引通用 bot 框架。schema 的 MIT 来源许可在 NOTICES.md。

复用原锁版本：tokio-websockets **=0.13.3**（MIT）、futures-util **=0.3.34**（MIT OR Apache-2.0）、tokio-rustls **=0.26.6**（MIT OR Apache-2.0），reqwest **0.13.5**、tokio **1.54.1**、rustls **0.23.46**、rcgen **0.14.10**。前三个仅新增 workspace 依赖声明与 channels 边；WS server feature 只在 dev-dependencies。Cargo.lock 没有任何既有包版本删除/升级；任务开始前已有 oauth2/rand 等其他 owner 的解析增量保留。

## 验证证据

全部 Cargo 命令使用共享默认 target 与 `TMPDIR=/tmp/opencode CARGO_INCREMENTAL=0`。无真人平台调用、无生产操作、无真实个人 home。

- 初始测试 `cargo test -p gleanit-channels --test connectors` 因模块尚未注册红，日志 `/tmp/opencode/connectors-red.log`。全部模块创建完整后才注册。
- 真实协议红测：恢复 Telegram ACK 被初始空 poll 饿死（`connectors-protocol-red.log`）；钉钉 richText 下载凭据残留（`connectors-red-credentials.log`）；官方 protobuf 可选 payload_encoding 被过度拒绝（`connectors-red-official.log`）；飞书 Ignored 卡片凭据残留（`connectors-red-card.log`）。均保留测试并修实现。
- `cargo test -p gleanit-channels`：**60 通过，0 失败**（连接器 18、旧通道 9、Inbox 33；1 个主 harness 标 ignored 的 crash helper 仍由父测试实际启动强杀）；日志 `/tmp/opencode/connectors-crate-tests.log`。连接器测试真实建立合成 HTTPS/WSS，覆盖凭据请求、心跳、ACK、乱序分片、稳定/传输 ID、旧连接授权、Ignored、错误 CA/SAN、HTTP/WS redirect、任意返回域名、超大/坏帧、正文保真、取消后服务端观察 TCP/TLS EOF。实际 Session 关闭事实接 Inbox SQLite 退休，晚到 Receipt 不复活、业务任务仍保留。
- `cargo check -p gleanit-channels`、`cargo clippy -p gleanit-channels --all-targets -- -D warnings`、`cargo fmt -p gleanit-channels -- --check`：exit 0，日志 `connectors-{check,clippy,fmt}.log`。
- `cargo deny check licenses bans sources`：exit 0，末行 `bans ok, licenses ok, sources ok`，日志 `/tmp/opencode/connectors-deny.log`；工作区已有多版本告警未扩大到本单元无关修复。
- `cargo metadata --format-version 1 --locked`：exit 0，版本和 SPDX 许可核对 `/tmp/opencode/connectors-metadata.json`。
- tracked Owned 路径 `git diff --check`、17 个新文件逐个 `git diff --no-index --check`：无空白诊断；最终 `git status -s` 保存于 `/tmp/opencode/connectors-final-status.log`。固定 protoc 样例重建后逐字匹配；最终 tests/check/clippy/fmt 的 stdout/stderr 日志扫描无 credential canary。
- 独立 `protoc 3.21.12 --encode=pbbp2.Frame` 由官方 descriptor 转写 schema 编码 textproto；固定 base64 实际经 WSS 发送并以 prost 解码/应答。样例业务值全部合成，不声称是真人平台捕获帧。重建命令：

```sh
protoc --proto_path=crates/gleanit-channels/src/connectors/feishu \
  --encode=pbbp2.Frame pbbp2.proto \
  < crates/gleanit-channels/tests/connectors/feishu-official.textproto | base64 -w0
```

## 尚未接线与下一步

尚未接 controller 的来源配置/凭据生命周期、获租/续租/失租、真实元数据回执、ACK Sent/Retired 调度、退避重启、normalize 到脊柱/宿主任务、DirectIp 恢复。没有扩公网入站、企微 WSS、IMAP、新平台或出站回复。未做 workspace 全量测试、真实平台授权/可达性或生产域名探测；合成 TLS 通过不代签这些验收。

本单元没有 spawn、暂存或提交。shared workspace 的其他 owner 改动均保留；新增 Owned 文件按本次禁止提交指令保持未跟踪交主会话处理。下一步由主会话安排独立 review，controller owner 按上述 API 接入，不需要修改冻结 Inbox 接口。
