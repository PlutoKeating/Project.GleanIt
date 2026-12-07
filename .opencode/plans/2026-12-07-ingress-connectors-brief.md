# Task3c：三类原生入站连接器

仅Telegram bot poll、飞书企业自建长连接、钉钉合格Stream文本；已批准设计，不扩其他平台、公网Webhook、企微新WSS或IMAP。
Inbox原语已独立APPROVE，实际API及Retired前提见ingress-inbox-report；Rust元数据HTTP客户端由另owner实现。
本单元只做来源I/O与受控ACK，不另建账号Actor、Inbox或业务后端。

## Owned Files

- 新`crates/gleanit-channels/src/connectors.rs`及`src/connectors/**`
- `crates/gleanit-channels/src/lib.rs`仅模块注册；`Cargo.toml`仅连接器所需依赖
- 根`Cargo.toml`仅增加确需的共享依赖声明，`Cargo.lock`仅对应解析增量，不升级现有无关版本
- 新`crates/gleanit-channels/tests/connectors.rs`及`tests/connectors/**`
- `.opencode/plans/2026-12-07-ingress-connectors-report.md`

Inbox owner已结束并冻结，不再写Cargo/lib；不得改其inbox代码、旧drivers/outbound/supervisor、daemon、fabric、group或服务。
controller owner可改daemon Cargo的正常fabric feature，但不写根Cargo/lock。依赖先核已有锁版本与许可证，复用reqwest/tokio及现有锁定tokio-websockets。
飞书二进制协议需要protobuf时用成熟库和官方公开schema/SDK参考，不手造protobuf/加密，不新增Go/Node sidecar或新的发布二进制。
新增必要依赖须记录固定版本、许可证、来源；不为接三个来源引通用bot框架。完整创建文件后再注册模块，保持共享编译可用。

## 交付接口

提供由调用者现有Tokio runtime驱动的连接器Session：配置/凭据、明确来源Binding与运行标识进入；接收业务批次、受控发送ACK、取消/关闭及关闭证明出来。
不自行读取HOME、环境凭据、云lease或调用模型。实际API签名写报告，供唯一controller后续接入。
凭据只能内存用于指定来源；所有Debug/错误固定脱敏，URL中的Telegram token、WS ticket、appSecret均不可泄漏。

- Telegram：先验证getMe身份、检查已有webhook，冲突明确报错，不deleteWebhook。只请求message/edited_message文本/caption路径。
  初始poll不确认未知更新；后续正offset只能来自精确授权的不可变ACK操作，禁止负offset/清队列。
  getUpdates(offset)既确认旧批又获取新批，新批不继承旧ACK授权；超时结果未知可重试原范围，409并发冲突诚实报告。
- 飞书：复用官方协议的企业自建app端点获取、二进制帧、心跳、分片与重连行为，限定im.message.receive_v1文本。
  业务ACK等待外层本机落盘/元数据授权；心跳不视为业务ACK。源event_id与WS message/connection标识分离。
- 钉钉：对应应用凭据获取Stream连接，订阅机器人CALLBACK文本topic，正确SYSTEM心跳/关闭与CALLBACK应答；不把EVENT重试保证套到机器人消息。
  传输messageId与业务msgId分离；旧自定义机器人token不伪装Stream凭据。
- 原始业务数据剥离认证/传输凭据字段，不能把ticket/token/appSecret或含认证参数的临时回复URL塞进Inbox、日志或元数据。
  只剥离协议定义的凭据字段，不用正则改写用户正文；入站不自动变更现有出站身份或实现新回复能力。
- 未支持业务类型给出明确结果，由外层持久化Ignored后才按平台协议ACK；不送宿主任务、不悄悄自动成功。
- 每次真实WS连接有不可混淆的本地ID；ACK只发给它绑定的仍有效连接/传输消息，不能转发旧连接ACK到新连接。
  关闭后提供可由runtime用于Inbox Retired接口的精确连接事实；未关闭不能伪造该事实。
- 取消停止请求、心跳与自动重连，并关闭/join实际I/O；不得留下后台线程或自动重开失租连接。外层控制重试/租约资格，本层不能自行恢复业务所有权。
- 只HTTPS/WSS、正常CA/SAN校验、关闭跨域重定向；测试用显式合成端点与额外CA，不加生产验收开关或TLS跳过。
  来源返回的WS地址须按来源配置验证，不能让任意返回URL带走凭据。

## 验收

- 用合成HTTPS/WSS服务器跑真实鉴权、HTTP/WS帧、心跳、ACK和断连；不只调用normalize，不访问真人平台。
- 无授权不发业务ACK；晚到授权不扩大offset、不发送到新连接；Telegram初始/后续批语义和webhook/409冲突。
- 飞书真实protobuf帧/分片及业务ID、钉钉SYSTEM/CALLBACK/ACK样例与官方协议相符，超大/坏帧不泄漏且有界。
- 取消后保持对端/半帧连接的反例，确认会退出且不重连；关闭事实能对应准确连接。
- 头/URL/错误中的credential canary不进入业务Event、Debug、stdout/stderr；错误CA/SAN及redirect拒绝。
- 相关crate测试/check/clippy/fmt，依赖许可检查；默认真实平台授权与可达性仍另列，不用合成通过代签生产。

禁止子代理、提交、生产/真实home。共享target，CARGO_INCREMENTAL=0 TMPDIR=/tmp/opencode。报告实际协议依据、API、命令/计数及尚未接controller的范围。
