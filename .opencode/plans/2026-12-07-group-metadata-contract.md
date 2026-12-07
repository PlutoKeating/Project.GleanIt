# Task4a 群元数据 HTTP 合同 v1

范围：共享 Node/Worker 元数据处理器；未接 Rust、MLS、DirectIp、UI，未经独立 review 不称群上线。

## 身份与编码

基址为客户端固定受信 HTTPS `CONTROL_ORIGIN`，禁重定向。`A` 沿用 authorityBinding（origin、精确 issuer、已验 client_id）；`U=SHA256(sub)`。二者由服务端产生。路径 `P=/api/agents/:agent/groups/:room`；agent、room、device、operation_id、invite_id 均小写 UUID。hex 均小写；整数 0..Number.MAX_SAFE_INTEGER。`J` 是 UTF-8 紧凑 JSON 数组，无换行。SHA256 输出 hex，Ed25519 签名 64 字节 hex。请求上限 4096 字节；递归重复键、未知字段拒绝，存储只收固定投影。

所有路由沿用访问 token、devices.read/write scope、墓碑及活跃名册设备证明。账号 gate 内绑定 `(A,U,agent,root,device,key,roster_tip)`，再进 room gate；不从请求推导调用者 owner/root。相同 Agent UUID 在同一 room 永久绑定首次 owner/root，不容换账号冒充。

## 公共路由

|方法|路径|行为|
|---|---|---|
|POST|`P/intents`|提交下表签名管理意图|
|POST|`P/candidates`|只确认候选入列，不判断 MLS 有效性|
|GET|`P/key`|返回 `{authority,room,algorithm:"Ed25519",public_key}`|
|GET|`P/members?after=UUID`|最多32个公开 Agent 授权记录，`next` 为末个 agent 或 null|
|GET|`P/intents?after=N`|最多32个完整签名授权记录，连续 version，`next`|
|GET|`P/candidates?after=N&authorization_ref=V`|最多64个连续候选回执；V 缺省当前成员区间；只返回本 Agent 的合法历史区间；不跨缺席区间|
|GET|`P/candidates?device=UUID&operation_id=UUID`|当前成员在合法区间内精确查未知结果，缺失404|
|GET|`P/invitations/:invite_id`|仅指定目标设备或当前授权成员；受邀者只获这一邀请、其候选（最多64个，after游标）及签名公钥，不获普通日志/成员读取权|

GET 必带 `X-GleanIt-Device`、`X-GleanIt-Issued-At`（毫秒）、`X-GleanIt-Signature`。签 `J(["gleanit/group-read/v1",A,U,agent,room,device,resource,query,issued_at])`；resource 为 `key/members/intents/candidates/invitations/UUID`；query 为 URLSearchParams 按键排序后的字符串（缺省空），每键最多一次且只接受上述字段。时间最多超前2秒，有效60秒。key 仅当前授权成员或通过有限邀请响应取得，不公开成员信息。

## 管理 DTO

公共字段 `{room,operation_id,author_agent,author_device,authorization_ref,action,signature}`，按 action **仅**增加以下字段：

|action|额外字段|权限/效果|
|---|---|---|
|create|`keypackage_digest`|ref=0；创建 owner 及首设备公开绑定|
|invite|`target:{owner,agent,root,device,key,keypackage_digest},role,expires_at`|owner/steward；role仅 member/steward；最多600秒；有限授权，不建立成员|
|activate|`invite_id,admission_seq`|ref=0；目标设备签署；精确引用该邀请关联候选；端侧须先验证/安装加入材料，再签此确认；服务只记授权，不宣称 MLS 已加入|
|add_device|`keypackage_digest`|本 Agent 当前有效授权+当前活跃设备，ref=成员version；增加独立leaf授权|
|remove_agent|`target_agent`|owner/steward移除普通member；不能移除owner|
|revoke_steward|`target_agent`|owner/steward移除steward及托管权；不能移除owner；不隐式降级|
|leave|无|本Agent有效设备，自离群覆盖全部leaf；最后Agent离群关闭room，不选新owner|
|revoke_device|`target_device`|本Agent活跃设备提交，账号门核验目标已在名册撤销；只移该leaf|
|cancel_invite|`invite_id`|owner/steward取消有限邀请；不能复活旧请求|

签名为 `J(["gleanit/group-intent/v1",A,U,root,room,operation_id,author_agent,author_device,authorization_ref,action,args])`。args按上表字段顺序组成数组；target投影为 `[owner,agent,root,device,key,keypackage_digest]`；无额外字段为 `[]`。ref 为调用者当前成员授权version，create/activate为0。每次管理变更递增 room.version；成员历史区间始于目标确认的 `admission_seq+1`（加入候选本身从有限邀请取得），不是稍后activate HTTP时的head+1，以免遗漏加入后至确认之间的候选；当前权限仅activate后生效。离群区间结束于当时seq。再加入只重开新区间，旧区间仍可由当前成员查询。设备增加不改Agent授权version。撤销全部leaf后仍保留Agent身份绑定。管理原请求精确重试返回原记录，但不重新应用效果；失效邀请不再提供尾步骤或恢复权限。

管理响应 `{authority,room,version,at_seq,intent,actor:{owner,root,key,roster_tip},signature}`；服务签 `J(["gleanit/group-authorization/v1",A,room,version,at_seq,H(intent签名输入及设备signature投影),actor.owner,actor.root,actor.key,actor.roster_tip])`。H投影为 `SHA256(J([intent签名输入数组,signature]))`。管理回执作为历史公开授权证据，不当作MLS Commit。

成员分页响应为 `{entries,next}`，每个entry固定 `{agent,owner,root,role,active,authorization_ref,joined_seq,ended_seq,revoked_version}`。`active:false,authorization_ref:0` 仅保留邀请目标的身份绑定，尚未授成员权；`revoked_version` 使该目标的旧邀请失效。已授权成员移除后active=false，历史区间另存，不能据此获得当前读取权。管理分页响应 `{authority,room,version,entries,next}`；只有成员当前授权且当前设备有leaf授权才能读取。管理原件重试不重放效果：邀请/activate还须当前有效，leave可返回本人已完成回执，即使最后离群已关闭room。

## 候选 DTO / 回执

固定 `{room,operation_id,author_agent,author_device,observed_log_head:{seq,head},claimed_base_epoch,original_digest,authorization_ref:{version,intent_id},signature}`。intent_id为null或当前有效管理意图operation_id；有限邀请的加入候选必须引用对应invite。version为作者Agent授权version，必须还有该设备的leaf授权。original_digest只能是带随机性的加密原件摘要；无原件字段，无MLS类型或正文摘要字段。

设备签 `J(["gleanit/group-candidate/v1",A,U,root,room,operation_id,author_agent,author_device,observed_log_head.seq,observed_log_head.head,claimed_base_epoch,original_digest,authorization_ref.version,authorization_ref.intent_id])`。候选摘要 `D=SHA256(J([该签名输入数组,signature]))`。observed head可为任意已存在前缀（0/零摘要为创世），不是CAS；相同claimed epoch并发均入列。

回执 `{authority,room,candidate,candidate_digest,seq,previous_head,head,signature}`。`head=SHA256(J(["gleanit/group-log/v1",A,room,seq,previous_head,D]))`。服务签 `J(["gleanit/group-receipt/v1",A,room,D,seq,previous_head,head])`。同 `(room,author_device,operation_id)` 固定投影完全一致返回同回执；换原件或字段409，不重新签、不开新seq。分页响应 `{authority,room,entries,next,head:{seq,head},authorization_ref,through}`；next是末条seq或after；through为该合法区间结束/当前头。分页不表示全群送达，不接受或拒绝MLS，缺原件由客户端保持WAIT_MATERIAL。

## 签名信任、持久与错误

每个 `(A,room)` 首次create时用平台CSPRNG生成独立服务Ed25519 seed，仅在同一Registry私有存储持久化；与用户根/设备/payload密钥无关，不读取用户秘密，不要求手填secret。首次create的key+授权记录+状态一次原子put，后续多键put原子化。HTTP仅显式投影公钥；GET key绑定authority/room，客户端从固定HTTPS源取得并持久pin，验返回A/room及每个摘要/签名，换钥拒绝。自签回执本身不建立信任，HTTPS端点/本地pin才建立公钥来源。

现有namespace的名称 `group:<A>:<room>` 承载room gate；账号gate转发可信固定身份，room不反向等待账号gate。Node在既有全局SQL队列内直接进入room处理，不再次排队；Worker通过同一DEVICE_REGISTRY namespace转发。账号删除/名册撤销与该账号发出的群请求严格排序；不声称D1与两个DO跨对象原子。已授权历史管理记录保留；账号删除不重写他人群历史。另一个账号转交邀请时仍检查邀请签署账号D1墓碑和群内当前授权，取消/移除/再加入均不能复活旧邀请。跨账号删除正在写墓碑之前的在途邀请不承诺瞬时撤回。

400结构/查询/重复键，401访问令牌，403scope/设备签名/权限/绑定，404未找到，409旧授权/幂等冲突/过期/关闭，410账号删除，413超限，503持久适配不可用。错误只含固定detail，不含输入。所有响应no-store。ACK租约六字段响应及run/floor原子边界不变。

固定合成向量见 `services/gleanit-api/test/groups-vectors.test.ts`（RFC8032公开测试key）；实际HTTP签名还由双平台测试从key端点取得公钥验证。单设备名册撤销立即封该设备请求，客户端另须提交 `revoke_device` 群意图来封它签发的旧邀请并通知剩余leaf执行MLS Remove；本切片不做跨room自动fanout。实际已有邀请过期、取消、签署者Agent移除/重入及设备群撤销均不允许重新activate。
