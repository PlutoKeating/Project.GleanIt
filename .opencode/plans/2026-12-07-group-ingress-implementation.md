# 群与入站迁接实施计划

> 使用subagent-driven-development；每单元相关验证与独立review通过后接下游，不重复开展方向调研。

**Goal:** 按已批准设计迁接群和三类原生入站，连同默认账号/peer主链验收后发行。
**Architecture:** 复用现有共享元数据业务、OpenMLS、DirectIp、账号Actor与通道系统。云只协调签名元数据；业务内容留端侧。
**Tech Stack:** 当前锁定Rust/OpenMLS/iroh、Hono/Node/Worker；不新增后端、平台、客户端或恢复项目。
**Spec:** `2026-12-07-group-ingress-design.md`（已批准）。

## 约束和验收重点

- 所有设备同构；只隔离合成home，不真实平台账号/设备实验、不自行发布。
- 默认发行feature必须等于验收路径；测试dev-feature不能代签。
- 不要求公网入口；仅Telegram bot poll、飞书企业自建长连、钉钉合格Stream文本入站；push-only显式不支持，原出站/本地normalize保留。
- 云候选顺序不等于MLS接受；原件缺失不能按超时当无效跳过。
- ACK前本机落盘及控制面授权；继任者覆盖跨运行继承的检查点下限后才接来源I/O，业务处理单独对账。
- 管理权限先于MLS merge；Agent踢出移全部leaf；PendingJoin失败不消费。
- 不复制AGPL Hub业务到Apache Rust，不引新crypto；新依赖确需时先核现有直接/传递依赖与许可证。
- 主会话统一提交；并行writer不提交、不改他人文件；共用target且CARGO_INCREMENTAL=0。

## Task 1：ACK水位共享服务

Owned：`services/gleanit-api/src/{app,registry,ingress}.ts`，新增`test/ingress*.test.ts`和专用`test/helpers/ingress*.ts`，`services/gleanit-api/README.md`仅新路由说明。
不改group、daemon、Rust、package依赖或正式部署配置。

入口：在现有`/api/agents/:agent/`下提供按opaque source标识寻址的GET/POST ingress元数据路由；沿用account scopes、authority/owner绑定及4KiB严格JSON。
复用Registry单账号串行门/原子store.put，和lease切换同一状态边界，不建第二写者。
产出：typed水位/运行/恢复下限/精确回执DTO及签名投影，GET/POST路径和合成向量记录在`2026-12-07-ingress-metadata-contract.md`；客户端任务按它实现，不独立猜字段。

- [ ] 红测：旧epoch越权、延迟低序覆盖、同序换摘要、同请求幂等、普通续租不重置、A→未恢复B→C继承下限、未知回执精确读回、删除竞态、嵌套秘密/重复键零持久化。
- [ ] 实现最小路由及状态机，只有当前有效holder的签名发布；恢复下限不可被空运行清除；原子提交lease变更和水位封定。
- [ ] 生产Node SQLite和Worker共享合同测试，重启/写失败后一致；云只持不透明承诺与必要签名元数据。
- [ ] `npm run typecheck && npm test && npm run build:node`，独立review后交接精确接口。

## Task 2：MLS受检变更与PendingJoin持久原语

Owned：`crates/gleanit-group/src/mls_room.rs`、其新子模块、`crates/gleanit-group/tests/`内新`authorized_transitions.rs`及`pending_join.rs`。
不改daemon/group.rs、fabric、服务、Cargo或旧无关群算法。

复用GroupRoomEngine/RoomProvider/persist_to/restore/prepare_invitation；提供“先验证/检查实际变更，再merge”的事务接口，保留现有入口至调用者迁接。
公开接口允许上层检查Add/Remove/Update真实设备leaf与授权，未批准不得改变原room状态。PendingJoin可设备保护后保存/恢复，坏Welcome不消费。
产出API和调用范例记录`2026-12-07-group-mls-report.md`，由后续group runtime消费，不复制OpenMLS provider内部实现。

- [ ] 红测：未授权附带成员变更不merge；相同Agent多个设备全部移除；错Welcome后正确重试；KeyPackage返回前持久化，重启后继续；pending竞争失败不污染原状态。
- [ ] 最小实现checked阶段、完整leaf操作、PendingJoin受检导出/恢复，不新建共识或改OpenMLS版本。
- [ ] `cargo test -p gleanit-group`及group clippy/fmt，独立review后交接口。

## Task 3：Inbox及三种真实连接器

依赖Task1合同；Owned待派发前固定为`crates/gleanit-channels`新增入站模块/测试及daemon新增`ingress_runtime/**`，不抢daemon.rs/controller文件。

- [ ] 本地持久Inbox、不可变ACK操作、签名manifest、检查点覆盖和处理outbox，稳定事件ID贯穿入队。
- [ ] 接Task1水位，只有精确回执/读回才ACK；Telegram请求offset不可扩大授权范围，运行交替下限继承。
- [ ] 接Telegram poll、飞书及钉钉真实协议鉴权/帧/心跳/ACK/取消；源身份与旧出站分别配置，白名单外事件落盘后按协议应答。
- [ ] 模拟HTTPS/WS来源与真实SQLite/元数据服务：ACK前后崩溃、丢回执、旧holder迟到ACK、完整副本接任、缺manifest等待、业务未知结果待对账、旧连接不重连。
- [ ] 相关crate检查/测试及独立review，报告未执行的真人平台授权验收，不伪称上线。

## Task 4：群元数据与端侧群交付

依赖Task2；服务写者在Task1结束后串行扩展群元数据，Rust群runtime另有不重叠Owner。派发前固定路由DTO/签名合同，不让两端猜协议。

- [ ] 元数据只保存授权与候选摘要日志/精确回执；两个合法同epoch候选均能入列，claimed epoch不推进权威MLS状态。
- [ ] group.rs消费连续候选，WAIT_MATERIAL/REJECTED/SUPERSEDED/ACCEPTED持久化，先查管理权限再merge；自己的pending胜负与Welcome绑定。
- [ ] 受限跨Agent群材料DirectIp通道与归档：原作者签名绑定Content/MLS原件，ACL按Agent历史区间及当前授权，新leaf不复制他人provider。
- [ ] 正反例：跨账号/错root拒绝、离线签署者已授权操作、全leaf撤销、PendingJoin崩溃、无效候选后有效候选、原作者离线授权副本、跨epoch归档与再入群区间。
- [ ] 真实共享元数据＋QUIC＋SQLite/MLS集成及独立review，云存储/日志canary零payload。

## Task 5：唯一controller/CLI合龙及删旧

依赖既有账号/peer修复review及Task1–4的对应接口。原controller owner独占daemon.rs、local_ipc.rs、bin/*、network_account*；不新增第二会话/Runtime。

- [ ] 先接默认公开pair Start/Join/确认/Add及peer engine/adoption，移除dev-only对象/env门控，正式默认bin跑2/3/4逐对回归。
- [ ] 再接群与入站的I/O生命周期、状态、配置与有限管理动作；宿主allowlist不扩大敏感权限。
- [ ] 迁接Product owner/root pin、Outbox、设备治理/健康与版本消费者；保留本地ZIP，删除旧Hub账号/pair/sealed keys/cloud pack/云恢复与被替代群/Webhook路径及LegacyHub模式。
- [ ] 旧测试按新行为迁移，不ignore；帮助/文档明确纯push入站不支持，保留已承诺出站及本地功能。
- [ ] 默认二进制整体验收、Rust四门禁、Go相关门禁、Worker/Node合同、文档/界面检查及独立整体review；未通过不发行。

## 任务状态

- [x] 设计批准后重读AGENTS；停止方向发散，范围按本文执行。
- [x] Task1共享ACK服务：恢复原lease六字段后producer235/235；reviewer `ses_db324ed02ffe5ElksNqN9Lckx2` 独立typecheck＋30合同/HTTP/重启测试及补丁核对，Spec/Quality APPROVE。仅服务端范围。
- [x] Task2受检MLS原语：修复未知版本分类后producer29/29；reviewer `ses_db07b2c97ffeQSmXLyQHZjg0oZ` 独立7项受检变更及原版本反例、clippy/fmt/diff通过，Spec/Quality APPROVE。仅原语范围。
- [ ] Task3端侧Inbox/连接器：Task3a、HTTP客户端、Task3c及Task3d均已独立APPROVE；后者独立QUIC两模式各12、ingress单测2、相关fabric回归/check/clippy/fmt通过。剩唯一controller接线、真实回执/恢复安装/ACK围栏和来源实际授权验收。
- [ ] Task4群控制面/交付：Task4a已独立APPROVE（267服务tests、typecheck、签名/摘要独立验证及公共API探针）；端侧群runtime未接，整Task4未完成。
- [ ] Task5公开入口合龙、删旧与联合验收：peer fix2已独立APPROVE，原controller owner已开始peer-cli-brief的默认公开入口/对象feature合龙。

每个Task由owner记录实际接口、执行命令/退出码、独立review与尚未接线范围；未验证不勾选。

Task1 review包：`352bd9ece0d20560986d659e474012aac79a39e9dfd65f2e1e97fbb254b40cf6`。
Task2首次review包：`93440ff8282756f50566d7167f033653c153b7ce7211c959c7761c12254b65ec`；不能据此将修复前接口标已审通过。
Task2 fix1 review包：`159a8b592495626048c6fe898d8a72c07da7357c15a919982baaed882630758b`，原P2已独立闭合。
Task3a fix2 review包：`3d2d98a18aad46ae041d78df04432a090ab384ef2e5f2273cdb69586f01b1d64`，主会话reverse apply通过；未提前勾选。
Task3a原P1已独立闭合，Retired不伪Sent，业务Unknown仍背压；真实连接关闭事实由runtime负责。
Rust HTTP客户端review包`575967798378d9ac48885ff770091b81bcb2231cb8c713b68a1e7a092f8ef7e8`；Scope/Key/权限/pin责任见group-ingress-client-report，不批准尚未接线runtime。

HTTP客户端首次review REJECT，唯一P2：Serde允许顶层/嵌套结构数组、对象式unit enum，合法签名畸形请求实际出网后才被Node拒绝。
原owner fix1仅补新增DTO object/string线格式与零外发/InvalidResponse回归，保留先拒重复键和合法原字节发送；不改原pair接口或已审服务。

HTTP客户端fix1已独立APPROVE：Group10/10、Ingress6/6及重编译独立HTTPS/生产Node反例通过，畸形请求本地拒绝且0外发。
补丁`a3025a069acddb52970562240ef9a46d6488dcab00070784728fda77b49ae6bc`，实际API供后续runtime消费，不再重审本单元。
连接器review包`6aae856131d5803f07a5b8987f18a33f673be3497ccad268e691d3c8183f0b6f`；新增protobuf库prost0.14.6及必要codec依赖，原包版本未升级，许可已通过；正式行为仍待组合验收。
Inbox传输review包`e47e71ef28da8cc35ad3d9438211fd1ac12a6d085f2dcda51205e1e12d201405`；只按source/ref读manifest/分页，runtime仍须核实际Inbox绑定及签名/floor/覆盖，不能以传输成功宣布接任完成。
