# Task3b/4b 前置：Rust元数据客户端

已批准设计中的窄HTTP接线，不实现Inbox、MLS状态机、连接器或daemon调度。
服务ACK及群元数据已独立APPROVE。事实合同为ingress-metadata-contract.md、group-metadata-contract.md。

## Owned Files

- `crates/gleanit-fabric/src/metadata.rs`、`src/metadata/transport.rs`仅注册新接口/复用现有传输，不改变原登录登记配对方法签名或语义
- 新`src/metadata/ingress.rs`、`src/metadata/groups.rs`及同名子模块
- 新`crates/gleanit-fabric/tests/ingress_metadata.rs`、`tests/group_metadata.rs`及专用夹具
- `.opencode/plans/2026-12-07-group-ingress-client-report.md`

无其他writer占这些文件。不要改daemon、channels Inbox、group MLS、TS服务、Cargo或锁文件；不引新依赖。
模块文件完整后再注册。共用target，`CARGO_INCREMENTAL=0 TMPDIR=/tmp/opencode`；禁止子代理、提交、真人账号/生产调用。

## 接口要求

- 在现有MetadataClient上扩展，复用ControlPlaneConfig、borrowed AccountAccess、strict JSON、HTTPS/CA/redirect/大小限制及已有错误分类。
  不复制OAuth/HTTP框架，不存Token、不读旧Hub session/env sub，不自动重试mutation。
- Ingress提供state、publish exact body、exact receipt读回。维持原lease响应不变，run_id从新state取得。
  对固定小请求字段/规范编码/身份匹配作出站前验证；不能让raw/cursor/nonce/private manifest进入云。
  回执核A/U/Agent/source和完整publication原件，higher seq不代表成功；410/401/403/409分别保留语义，刷新权归唯一Actor。
- 群提供管理意图/候选原件签名与单次提交，受检GET key/members/intents/candidates/精确candidate/invite。
  使用现有DeviceIdentity/设备公钥，签名严格复用合同数组与排序query；不通过猜测/反射生成字段。实际Rust签名/API完整记录交接。
- 公钥从固定受信HTTPS取得、校验A/room/algorithm；不能靠自签回执建立来源信任。
  成功查询不自动悄悄写pin。需要验签的方法接受调用方已确认/pin的群签名公钥，返回后校验服务签名、设备签名投影、摘要、链头、seq及请求回显。
  校验不替代上层Agent设备名册/管理权限/连续游标判断；在类型/文档中明确，不把claimed key直接说成已授权设备。
- 原件未知结果由caller先持久化后查询/重试；不变换operation_id或重新签发来掩盖冲突。
- 类型/错误Debug不能露Bearer或私密调用方材料；拒绝大小超限、重复/unknown字段、错误authority/room/key/摘要/签名/序号。
  保留来源已批准“仅元数据”的边界，不新增万能任意HTTP/任意JSON上传入口。

## 验收

- 复用两个服务合同的固定合成签名向量；请求投影字节一致，改A/U/root/room/source/device/key任一字段失败。
- 真实合成HTTPS：严格CA/SAN、无redirect泄露、过期/缺scope账号出站前拒、403不刷新、超限/重复键拒、错误回执/换key拒、未知mutation不擅自重发。
- 至少一条实际生产Node adapter贯通：登记/lease/Ingress state及签名publish/exact receipt；群create、HTTPS取得key、管理/候选/分页回执验签。
  可以只读复用daemon现有合成issuer fixture入口，不复制另一套业务、不修改controller-owned夹具；如接口需要协调给明确参数。
- 原metadata测试与新测试、fabric check/clippy/fmt；只跑相关验证，不重复已审服务全套。

交接给唯一controller及后续group/ingress runtime：API签名、可信输入/尚需pin/授权验证的边界、真实命令/计数/未接线项。
