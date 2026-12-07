# Task4a：共享群授权与候选元数据服务

设计`2026-12-07-group-ingress-design.md`已批准。仅实现元数据服务；不实现MLS、群正文传输或UI。
复用已有Node/Worker同一业务与持久适配，禁止另建后端或云内容库。

## Owned Files

- `services/gleanit-api/src/{app,registry,platform,cloudflare}.ts`仅群路由、账号门内转发及必要绑定接线
- `services/gleanit-api/src/node/platform.ts`仅同一接线（先核真实路径，其他node文件需必要时报告）
- 新`services/gleanit-api/src/groups.ts`与`src/groups/**`
- 新`services/gleanit-api/test/groups*.test.ts`、`test/helpers/groups*.ts`
- `services/gleanit-api/README.md`仅新增路由/边界
- `.opencode/plans/2026-12-07-group-metadata-{contract,report}.md`

Task1已独立通过并冻结，当前无其他service writer。不得改ACK行为、Rust、Cargo、依赖版本或生产部署配置。
需要新增schema/绑定时先证明现有Registry namespace无法承载；不迁移正式D1/DO，不自行部署。

## 设计边界

1. 使用现有账号认证/scopes及活跃设备证明。群成员记录必须绑定authority、owner subject hash、Agent/root和设备授权，
   不能让另一个账号用相同Agent UUID冒充既有成员。source、owner、authority由已验账号/本机配置确定，不信请求自报身份。
2. 群按room独立串行写；账号删除/撤销与该账号发出的群写入保持有序。可采用账号串行门内验证并转发群门，
   禁止反向嵌套等待同一账号门形成死锁；不能宣称D1/两个DO之间天然原子。
3. 群授权只含公共Agent/device绑定、owner/steward/member权限、签名管理意图、授权版本/历史区间。
   复用原权限：owner/steward邀请/移除普通成员，不能移除owner或经邀请授owner；Agent自离群合法，单设备撤销不踢整个Agent。
   Add意图是有限入群授权，不假称MLS已加入；撤销意图阻止新权限/旧邀请尾步骤重新生效，成员区间供端侧历史核验。
4. 候选DTO固定字段为room/operation_id/author_agent/device/observed_log_head/claimed_base_epoch/原件digest/授权引用/设备签名。
   不接MLS类型、正文、mentions、topic、KeyPackage私钥、Welcome或任何密文payload；public key绑定/摘要可以入库。
   云只按元数据权限分配seq和摘要链head，合法同epoch并发候选都可入列；claimed epoch不能锁死真实MLS epoch。
5. 同(room,author_device,operation_id)原件精确重试同回执、换原件冲突；未知结果有精确查询。
   回执绑定候选摘要、seq、前后摘要，必须有可验证的服务端元数据签名，不以未经验证的本地对象假充云签名。
   沿用平台WebCrypto/现有签名库。服务签名材料只用于公共协调回执，持久化且不经HTTP泄出；其public key绑定控制authority/room并通过受信HTTPS提供，
   不读取/复用用户根或设备私钥，也不引入需要用户手填的新秘密作为默认必经条件。
6. GET候选日志分页、有界响应，返回连续完整序号及摘要链，不返回payload、不建立正文索引。未授权账号不读群成员/日志。
   受邀但未加入设备只能取其有限邀请公开材料，不获得普通群历史读取权。
7. 严格固定DTO、递归重复/unknown字段拒绝、body上限沿用元数据小请求约定；异常/日志不含输入原文。
   Node和Worker执行同一群处理器，持久重启保持回执/密钥/权限，不提供LegacyHub fallback。

## 接口交接

先在contract文件确定最终HTTP路径、DTO、固定编码与签名投影、响应和错误码、组签名pubkey取得/绑定方式；随后实现与验证。
下游Rust按此合同消费，不并行猜字段；不让文档变成第二套与源码不同的业务。

## 验收

- TDD双适配共享合同：创建/邀请/有限读取/普通读取、同账号不同Device及跨账号真实授权、相同Agent ID错owner/root拒绝。
- 每项管理权限负例、撤销与旧邀请重试、自离群及关闭、删除串行门与群追加竞争；操作不能跨账号放大权限。
- 两个相同基础epoch有效候选均得连续seq；重复operation原件幂等、异内容冲突、分页链连续、原件缺失不能由云误判MLS无效。
- 服务签名固定合成向量、错误room/authority/摘要拒绝；重启同回执与公钥；中途写失败回滚不留半条日志/权限。
- 隐藏payload/重复key canary：Node/Worker存储、HTTP错误、日志零泄露；只有公共元数据落盘。
- 原235项回归加新tests、typecheck、build:node；测试只合成HTTPS/SQLite/workerd，无生产和真实账号。

输出合同、实际文件/命令/测试数及未接线范围，交独立review；不得宣称端侧群已完成。禁止子代理与自行提交。
