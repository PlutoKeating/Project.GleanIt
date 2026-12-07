# Task3d：同Agent的Inbox检查点直连传输

已批准设计所需的窄数据面；Inbox、HTTP水位客户端和连接器均已独立APPROVE。
仅传已持久Inbox检查点/分页材料，不传OAuth、设备seed、任意private_blobs，不做群跨Agent协议或通用blob路由。

## Owned Files

- 新`crates/gleanit-fabric/src/ingress_peer.rs`及`src/ingress_peer/**`
- `crates/gleanit-fabric/src/endpoint.rs`仅独立Inbox协议挂载、安装/移除handler及client方法
- `crates/gleanit-fabric/src/lib.rs`仅模块注册/重导出
- 新`crates/gleanit-fabric/tests/ingress_peer.rs`及专用夹具
- `.opencode/plans/2026-12-07-ingress-peer-report.md`

当前controller owner仅改daemon及pack_store，不拥有上述文件；不得改pack_store、RPC枚举、peer_keys、peer engine、daemon、Inbox、metadata、Cargo或新依赖。
模块完整后再注册；共用target，TMPDIR=/tmp/opencode CARGO_INCREMENTAL=0。禁止子代理、提交、生产或真人home。

## 最小接口与约束

- 复用现有FabricNode的数据endpoint和真实DirectIp检查，bootstrap endpoint绝不注册该协议；采用窄ALPN `/gleanit/fabric/ingress/1`。
- 定义固定source scope绑定authority/owner/Agent/root，安装时必须与实际node身份一致；不得把别的Agent数据重新标记到此scope。
  当前活跃Registry设备权限必须在请求、响应和分块发送期间检查；普通配对permit不授此权限。撤销/过期/移除handler后拒绝。
- 只允许按source opaque ID、精确CheckpointRef读取manifest及有界对象页；没有路径、任意namespace或上传接口。
  传输payload是不透明字节，具体Inbox签名、expected floor及覆盖验证由已审Inbox库和上层调用；不能根据传输成功标完整。
- handler借用现有唯一Inbox实例/持久快照，不创建第二writer；同步读取先释放应用锁再网络await。
  handler应能在缓存/重试前重新判定scope和原件仍存在；失败不返回空页成功，不改immutable引用。
- 同Agent当前授权peer可提供其已验证持久副本，provider不必是原签名者；保留原件字节。不同Agent/root/A/U或旧/未授权provider拒绝。
- 请求小帧上限16KiB；manifest最多16KiB、单响应页最多8MiB；使用有界长度帧，避免JSON字节数组放大。
  limit/offset/cursor严格绑定精确ref，不允许无界读取。连接/读/写/整请求有界，取消关闭stream/连接，不留挂起任务。
- 私密响应不Debug/日志；错误固定脱敏。无relay回退，无HTTP上传，无新的运行时验收开关。

## 验收

- 真实QUIC两个同Agent已验Registry节点，Dummy只提供固定合成manifest/page字节，不伪造授权；证明原件逐字一致及分页边界。
- 陌生/撤销/过期设备、同Agent不同root、改A/U/source/ref、配对permit、第三Agent、bootstrap/relay-only路径拒绝。
- 中途撤销及取消；半帧/超大长度/坏cursor不挂死或分配无界内存；不存在快照明确错误，不能当空完成。
- handler移除/替换后旧缓存不泄出；provider持副本而非作者时仍能合法交付，签名验证责任不被混同。
- 相关fabric tests/check/clippy/fmt；给实际API和可信前置条件供controller/Ingress runtime接线，不称整体接任完成。
