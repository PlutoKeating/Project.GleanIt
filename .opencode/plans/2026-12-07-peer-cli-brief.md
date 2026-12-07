# Task5a：默认公开配对与持续同步合龙

实施前置：账号生命周期/adoption gate已独立APPROVE；peer engine fix1独立通过后执行。
不等待新群/入站全部完成再接本主链，但本单元不宣称整个产品可发行。
合同：peer-onboarding-contract；实际引擎API见peer-engine-report，使用更新后的授权副本规则。

## Owned Files

- 原账号owner继续拥有daemon `src/daemon.rs`、`src/local_ipc.rs`、`src/registry_lease.rs`、`src/bin/{glit,gleanitd}.rs`、`src/network_account.rs`及其子模块、必要`src/lib.rs`注册。
- `src/fabric.rs`仅旧RegistryDirect入口替换、node/handler/发现所需窄接点；peer owner已冻结交接。不改已审成员恢复语义，不编辑`src/fabric/peer_engine/**`或`pair_adopt/**`。
- `tests/account_controller.rs`及其夹具，新增`tests/peer_cli.rs`和专用夹具；共享现有合成issuer/Node adapter/假browser，不复制一套服务。
- `tests/fabric_integration.rs`、`tests/fabric_membership_and_shutdown.rs`仅迁移被本单元替换的旧登录/配对/同步用例；保留已验证的离线持久化、坏成员状态及其它未替换功能回归。主会话先前的一项离线测试迁移已1/1通过，交接时保留。
- 默认对象接线：daemon `Cargo.toml`的正常fabric依赖启用`direct-objects`、移除仅dev合并造成的发行差异；fabric `src/pack_store.rs`去掉运行时local-acceptance门。
  fabric Cargo说明及对应环境门回归仅作机械迁移。根Cargo.lock此时由Inbox owner维护，确需变更先协调，不交叉写。
- 不修改peer engine/adoption/sea_sync、group、channels Inbox、元数据service或当前其它writer文件；缺接口提交精确请求。

## 最小交付行为

1. 单一Actor/AccountSession/Runtime管理账号、Registry、node与peer引擎。已配置账号每轮更新access和完整名册，独立于lease持有权；普通网络只在durable Committed及当前权限下开放。
2. CLI保留公开`pair start/join/approve`并提供`pair status/resume/cancel`所需最小入口，替换旧短码/Hub-token/CLI补Hub重启绕路。
   邀请从文件或stdin读取；完整F必须从另一设备独立取得再传approve，不能自动采用云返回值。
3. 邀请封装ControlPlane配置、signed Start/root/checkpoint/D。公有配置封装也用现有设备签名绑定，防额外CA/issuer等信任参数被改后仍沿用原F。
   验证封装签名再使用配置；不替换本机已配置profile，不从GET default自动pin；authority/owner不符明确拒绝。
4. 发起/加入原件及操作状态私密持久保存；元数据只有公开材料。使用实际spine Device，不调用旧joiner identity生成器。
   DirectIp持钥就绪后才Add；先保存完整签名Add原件再POST，响应未知按原件查询/重试，竞争失败不自动换根或偷偷重新批准。
5. Add确认后核对完整链/双方真实公钥，安装配对checkpoint、有限permit，显式解锁后准备Root；接Root/Members/current Epoch并持久prepare_adoption。
6. 接管不热切：准备完通知CLI停止原daemon，成功关闭writer/node后重启；startup在home锁下resume，再由明确resume/retry提交pin及Committed。
   保存原Device双seed和account.sqlite封存上下文，不覆盖原海；Committed后新node按目标Agent重建。
7. 丢ACK时以原仍有效批准重新开受限channel、重取原recipient密文再ACK，不二次Add、不延长permit。已过期诚实报告，不能普通同步入口任意索取root。
8. 所有活跃peer逐对发现/连接，默认data socket配置独立QAD。网络/同步工作不阻塞status和名册刷新，取消/退出关闭并join全部任务。
   调用引擎执行成员→epoch→历史/墓碑→entry keys→replay，缺钥匙保持pending，不以事件计数或lease成功代替正文可读。
9. 正常发行依赖启用对象传输；取消`GLEANIT_DIRECT_OBJECTS=local-acceptance`、`GLEANIT_REGISTRY_DISCOVERY=local-acceptance`的必经要求。
   可保留库层正常可选feature，daemon正式构建必须启用；不新建用户模式或角色。不删除独立Product测试feature。
10. 状态区分auth/pairing/approval/adoption/waiting_direct/keys_pending/syncing/synced/revoked/错误；pairing_required不修改原identity/spine。
    任一未连通边保持waiting，不因从授权副本收到内容便伪报该边直连成功。

## 验收

- 先用正式`cargo build -p gleanit-daemon --bins`独立副本复现当前公开pair断链，再实现；不得依靠dev-feature合并或验收环境开关。
- 两独立空home公开CLI完成OAuth、默认登记、邀请/完整指纹、Add、受限材料、重启接管/ACK；保持真实Device双seed，未复制身份文件。
- 错CA/改邀请配置/不同authority或owner/错F/替换D/过期/重复approve/未知Add结果拒绝或按原件幂等，无秘密argv/输出。
- 3/4同构peer每端2/3条实际DirectIp边；每台各写独有正文，其它端能读；原作者离线仍可从有权持久副本补拉。
- 新增/纠正/抹除、断线追平、缺旧epoch/key互补、撤销、重启；慢peer不饿死其它peer，keys到达即使event数不变也replay。
- 公共bootstrap不可达或UDP阻断：状态诚实等待，云零payload；同机/mDNS通过不冒称公网NAT验收。
- 保留账号23项及lifecycle反例，相关check/clippy/fmt；已被替换的旧pair测试迁移，不ignore，不一并删除尚未替换的group/通道/恢复调用者。

只合成环境，不部署、安装到真实设备、提交或spawn子代理。报告实际API、默认bin摘要、命令/计数及未覆盖公网条件；用户面组合仍须独立review。
