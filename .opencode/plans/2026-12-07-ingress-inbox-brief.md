# Task3a：端侧持久Inbox与检查点

范围只含本地数据单元，不接平台网络或daemon入口。设计正本`2026-12-07-group-ingress-design.md`已获批准。
Task1合同见`2026-12-07-ingress-metadata-contract.md`；本单元不负责HTTP信任验证，不能自称云已授权。

## Owned Files

- 新建`crates/gleanit-channels/src/inbox.rs`及`src/inbox/**`
- `crates/gleanit-channels/src/lib.rs`仅注册/导出新Inbox模块
- `crates/gleanit-channels/Cargo.toml`仅声明本单元确需的现有workspace依赖（rusqlite、gleanit-crypto、rand_core、zeroize）；不升级版本
- `Cargo.lock`仅Cargo产生的上述本地包依赖图增量，不改无关版本/来源
- 新建`crates/gleanit-channels/tests/inbox.rs`及`tests/inbox/**`
- 报告`.opencode/plans/2026-12-07-ingress-inbox-report.md`

无人并行编辑以上文件；不得改daemon、fabric、其他drivers、服务或group。禁止子代理/提交/真实home/平台访问。
共享target，`TMPDIR=/tmp/opencode CARGO_INCREMENTAL=0`。先创建完整模块再注册，避免阻塞其它单元编译。

## 接口与行为

调用者提供明确SQLite路径、authority/owner/Agent绑定、source opaque ID、设备身份及run/fence，不从真实HOME或环境猜配置。
运行时将数据库放在当前Agent的spine数据树内；adoption后不能把旧Agent的Inbox重新标成目标Agent。绑定不符拒绝。

提供持久Inbox操作：接收事件批次、取得不可变待ACK操作、保存精确已验证元数据回执、导出/安装完整签名检查点、
幂等业务入队/消费状态及关闭。具体Rust签名按现有库风格收拢，在报告完整给出供Task3b消费。
网络层日后从受信HTTPS元数据客户端获得Receipt；本库校验其全部绑定和与本地Publication原件的一致性，不自行签发云许可。

- 一个本机事务保存稳定source identity/run、event_id、原始body、cursor变化、去重及消费/业务队列记录。失败无可ACK项。
- source是持久随机opaque ID，来源身份只本地保存；API凭据不进入事件body或manifest。所有含内容/私密字节的Debug/错误脱敏。
- ACK目标不可变：Telegram固定正offset，WS固定connection/message标识；不能发送时读可变cursor扩大范围。忽略事件也须有记录。
- 采用Task1精确Publication/Receipt绑定，读到更大seq不是确认；相同事件重复不生成第二业务项，不把编辑事件当重复原消息。
- 检查点固定编码、设备签名、持久随机nonce、run/事务序及原文/去重/cursor/消费/outbox对象清单和摘要。
  保存后重试必须同原件；导出只枚举Inbox自身命名空间，不导出任意private_blobs/凭据。
- 安装核对预期authority/owner/Agent/source/ref和经调用方验证的签名者公钥，清单每项及数量/引用一致；缺项、错摘要、改nonce或绑定拒绝且不部分写。
  完整副本及跨run继承证明可用于覆盖控制面封定floor；仅序号大/cursor新不能证明覆盖。
- ACK授权只证明入站材料；其后的业务处理日志独立对账。稳定业务ID幂等入队；结果未知保持待对账，不承诺外部副作用exactly-once。
- SQLite及私密文件沿用0600/WAL/事务约定；导出、读取、安装有明确体积/批量界限，不一次枚举其他Agent数据。
  不增加清理策略、灾难恢复、邮箱或新的分布式数据库；用现有持久原语解决当前合同。

## 验收

- 真实SQLite红→绿：事务中途失败不产ACK、重复投递不重复队列、编辑独立、重启保留不可变ACK及publication原件。
- 同一批之后收到新事件，旧ACK不会扩大offset；旧run/cross-source或较大seq错回执拒绝。
- 真实设备签名checkpoint；缺原文/状态但cursor较新拒绝，篡改nonce/作者/root或Agent/source拒绝，安装失败原库不变。
- ACK后业务处理状态未知与来源I/O恢复分开；已入队后崩溃重试不复制队列项。
- 两/三合成副本：完整检查点可安装，不完整副本不能宣称可接任；跨run继承验证不靠数字比较。
- `cargo test -p gleanit-channels`、该crate严格clippy/fmt及diff check；报告实际命令/计数，不代替真实来源或最终daemon接线验收。
