# 默认登录、配对与持续同步合同

状态：实现合同；不代表功能已交付。只用隔离合成环境验收。设备没有角色；下文发送/接收/发起仅指一次操作的方向。

## 共同边界

- 使用现有 Ed25519、SHA-256、X-Wing HPKE；不自创密钥交换算法。
- `A` 是 ControlPlaneConfig 的 authority binding digest（小写hex）；`U=SHA256(已验证issuer的sub)`。
- 服务端从配置的规范control origin、精确issuer及已验证token的client_id计算A，不接受客户端自报owner或authority。
  官方control origin为`https://gleanit.plutokeating.beer`；自托管必须显式提供其规范公开origin，不从任意Forwarded头推断。
- UUID、hex规范化为小写；整数不超过JS safe integer。`J` 表示无空白UTF-8 JSON数组，避免对象键顺序分歧。
- `D` 为现有DevicePublicRecord；`P(D)=[device_id,hex(ed25519_pubkey),hex(xwing_pubkey)]`。
- 控制面只接受公开字段和签名；根秘密、epoch钥匙、条目钥匙、Packfile均不得上传，即使已加密也不行。
- 新注册/配对POST上限16KiB，GET配对响应上限32KiB。普通roster继续4KiB。

## 1. 单一名册协议

当前roster只含根签名；配对设备持有根，若撤销后还可仅靠根追加，就能重新授权自己。
新名册必须同时证明追加者是前一检查点的活跃设备；新epoch必须绑定获胜钥匙，避免同epoch安装不同钥匙。

`RosterEntry`保留height,parent,signature,change，增加：

- `writer_device_id`
- `epoch_key_commitment`：SHA256(epoch随机32-byte钥匙)，小写hex
- `writer_signature`：设备签名hex64

内部SignedMembershipChange字节与密码学域不变。根的排序签名输入升级为：

```text
gleanit/roster/v2:<U>:<agent>:<height>:<parent>:<hex(change.root_signature)>:<writer_device_id>:<epoch_key_commitment>
```

设备签名输入：

```text
J(["gleanit/roster-writer/v1",U,agent,height,parent,signature])
```

tip仍为SHA256(根排序签名字节)。genesis的writer是其首个设备；其后必须属于前一条已验证名册的活跃成员。
Add保持epoch与承诺；Revoke推进一个epoch并给新承诺。Revoke目标不得等于writer_device_id：退出者由另一活跃peer提交撤销，
客户端和服务端均拒绝自我撤销，防唯一新钥匙持有者提交后失去交付授权。该限制不产生设备角色。
签名候选钥匙与请求先本地持久化，CAS结果未知时原样重试；
非获胜候选钥匙不能安装/发送/用于正文。同epoch不同钥匙为完整性错误。
旧向量保留作历史证据，运行时只使用该协议；合流后删除旧协议读写代码，不提供版本回退。

## 2. 首次登记

`GET /api/agents/default`：`{state:"absent"}`或
`{state:"pending"|"registered",agent_id,root_key_hex,checkpoint:{height,tip}}`。
GET根仅是查找提示，不能用来建立本机信任。

`POST /api/agents/default`：`{agent_id,root_key_hex,device:D,genesis:RosterEntry,signature}`。
设备签名输入：

```text
J(["gleanit/enroll/v1",A,U,agent_id,root_key_hex,genesis.signature,P(device)])
```

先本地持久保存原身份/根/epoch1/待提交请求，再联网。同一账号default只能首次占用，确切重试幂等，
不同agent/root/device/genesis返回409 enrollment_conflict，不upsert。
账号串行门中：先持久pending公共材料→D1条件插入相同anchor且无删除墓碑→提交genesis/head/default。
登记和删除必须共享该账号串行门；删除不能继续在门外先写D1。已验证的删除事件先进入同一门，
持久化delete intent及封写标记（与重试alarm原子提交），该步是删除封写的线性化点；随后才执行D1墓碑/清理/pending回执、
Registry purge、complete回执。purge只保留本次delete intent及重试alarm，清除其它账号状态；complete持久确认后才删intent/alarm。
封写后登记不能恢复执行或提交，所有普通账号请求拒绝；崩溃后从delete intent继续清理。
最后清除临时封写标记后，持久D1墓碑仍阻止登记；持久删除intent在完成回执之前不能丢失。
不得假设D1/DO跨存储原子事务；每步可重试，pending不授予租约或数据权限。
测试在登记每个持久步骤之间注入删除及崩溃，不能出现删除封写后返回registered或重建anchor。
新设备遇到已登记default进入pairing_required，不能悄悄另建人格。

## 3. 配对公开会合

同一账号scope下：`POST/GET /api/agents/:agent/pairings/:pairing_id`。
pairing_id为32-byte随机hex，有效期最长600秒；过期通过现有持久alarm清理。

start体：`{op:"start",issued_at,expires_at,root_key_hex,checkpoint,device:D,candidates,signature}`。
签名：

```text
J(["gleanit/pair-start/v1",A,U,agent,pairing_id,issued_at,expires_at,root_key_hex,checkpoint.height,checkpoint.tip,P(device),candidates])
```

join体：`{op:"join",start_signature,issued_at,device:D,candidates,signature}`。
签名：

```text
J(["gleanit/pair-join/v1",A,U,agent,pairing_id,start_signature,issued_at,P(device),candidates])
```

GET返回`{start,join:null|Join}`；确切重试幂等，更换材料409。候选复用既有discovery约束和八项上限。
start须由当前检查点的活跃成员签署，D的Ed25519/XWing摘要、根和检查点必须匹配已验证名册；
join须提供自身设备签名，且不得替换已提交的join材料。GET/POST均检查账号删除封写和会话有效期。
短码只可定位会话，不能充当公钥授权。采用带外传完整邀请＋完整指纹核对，避免引入新PAKE依赖：

1. start带外邀请包含部署配置、签名Start、根/检查点/设备公钥；joiner从它建立待确认pin。
2. join后双方计算`F=SHA256(J(["gleanit/pair-confirm/v1",start.signature,join.signature]))`。
3. approve要求传入从另一设备独立读出的完整F，不自动采用云端返回的确认值。
4. 只为该pairing、对端公钥和有效期设置临时钥匙通道permit；不开放普通RPC/pack/worker。
5. DirectIp持钥证明后追加名册Add，核对已提交检查点，再直连交付根和钥匙。

控制面没有approve/complete秘密接口；批准事实在名册中，交付回执在直连会话中。

## 4. 直连成员与钥匙通道

ALPN `/gleanit/fabric/keys/1` 只注册在禁relay的数据endpoint。
未完成配对的设备仅访问其临时permit；已验证活跃成员可追平公开成员及钥匙，不要求先持有当前epoch钥匙。
每页发送前、接收后重新检查授权；撤销立即关闭连接。此通道不能执行pack/任意blob/worker/租约移交。

分页请求：`{kind:"pair_root"|"members"|"epochs"|"entry_keys",pairing_id:null|string,agent_id,sender_device_id,recipient_device_id,checkpoint,snapshot_id:null|string,page_index,cursor:null|string,limit}`。
分页响应：`{kind,pairing_id,agent_id,sender_device_id,recipient_device_id,checkpoint,snapshot_id,page_index,request_cursor:null|string,heads,items,next_cursor:null|string,signature}`。

pair_root仅允许对应配对permit，pairing_id必填；内容恰为一项`{name:"pair/<pairing_id>/root",sealed}`，page_index=0、
request_cursor=null、next_cursor=null。已配对设备的普通同步不能要求root。配对permit下的其它kind也须带相同pairing_id。
每个方向的sender/recipient均指该条消息的实际发送/接收设备；响应应交换请求中的这两个字段，且仍与TLS双方公钥对应。

独立配对回执为`{kind:"pair_ack",pairing_id,agent_id,sender_device_id,recipient_device_id,checkpoint,root_reply_digest,signature}`。
root_reply_digest是已校验pair_root响应的规范投影SHA256；joiner仅在本机提交根/成员/当前epoch及adoption状态后发送。
已批准端对相同回执幂等记录交付，不清除未确认材料；回执丢失可按同pairing重取/重发，不追加第二次Add。

每页最多64项且编码上限256KiB，达到字节上限须提前分页；cursor绑定kind/pairing/双方设备/checkpoint/snapshot。
首请求page_index=0且cursor=null；后续index每次加一并回传上页next_cursor。响应必须签入并原样回显该请求的index/cursor，
接收方只接受当前待完成页；确切重复已提交页幂等，不跳页。仅校验通过的next_cursor=null表示该snapshot/kind终页。
snapshot绑定固定已验证heads；集合变更导致不再可满足快照时返回snapshot_expired并重开，不能把失败变成空页成功。
条目钥匙页枚举发送端实际持有的有效钥匙引用；发送端缺少其它peer的钥匙时，不能因此拒绝发送自己已有的部分。
终页只表示本次发送端快照枚举完毕；接收方仍须独立检查本机已验历史的有效引用是否都有钥匙，缺少时保持keys_pending并向其它peer补齐。
这保证两端分别持有部分钥匙、却都已收到事件时能够互补，不因互相等待完整钥匙集而死锁。
应用entry_keys页前须确认本机历史已覆盖页heads；先补历史并处理墓碑，再装条目钥匙。
members/epochs只依据已验证名册、公钥摘要和epoch承诺，不要求先有历史；否则会形成“没有epoch key不能解历史、没有历史不能拿epoch key”的死锁。
新追加不强制使旧快照失效，抹除/授权改变则不能继续输出已失效秘密。
members提供D并核对roster的Ed25519及XWing摘要；epochs提供`{epoch,sealed}`并核对32bytes及承诺；
entry_keys仅由已验历史引用导出的`sea.entry-key/*`，不能枚举全部private_blobs。
sealed复用seal_for_device/open_for_device；配对root名字绑定`pair/<pairing_id>/root`，解开后核对带外root。
OAuth token与设备私有seed绝不互传。

响应签名投影精确为：

```text
J(["gleanit/keys-page/v1",A,U,kind,pairing_id,agent_id,sender_device_id,recipient_device_id,
   checkpoint.height,checkpoint.tip,snapshot_id,page_index,request_cursor,heads,items,next_cursor])
```

heads为按device_id排序的`[device_id,seq]`数组；members的item为P(D)，epochs为`[epoch,S(sealed)]`，
entry_keys和pair_root为`[name,S(sealed)]`，`S(sealed)=[aad_utf8,ciphertext_hex,hpke_enc_hex]`。
响应投影hash不包含signature本身。pair_ack签名投影为
`J(["gleanit/pair-ack/v1",A,U,pairing_id,agent_id,sender_device_id,recipient_device_id,checkpoint.height,checkpoint.tip,root_reply_digest])`。
签名/序号/checkpoint不一致即拒绝，不部分发布。entry_keys wire item精确为`{name,sealed}`，不接受其它秘密命名空间。

顺序：验名册/撤销→补公开成员→补已授权epoch keys→拉pack与历史→先应用抹除墓碑→再导入条目钥匙→重放。
钥匙到达即使事件数没变也必须触发重放。迟到钥匙永远不能盖过已见墓碑。
名册决定epoch，钥匙只填已授权槽，禁止仅凭收到一把钥匙提升epoch。
配对ready需根匹配、已提交成员身份、完整活跃成员记录和当前epoch钥匙；历史未齐显示paired/syncing。

## 5. 登录及持久配置

- 使用S256 PKCE、随机state及精确redirect；自托管使用配置issuer的discovery，不猜路径。
- 官方公开discovery已确认issuer精确为`https://id.causally.xyz/`，支持refresh_token和device_code；
  这不证明官方gleanit-runtime已登记所需scope/redirect，登录验收须验证实际合同。
- 请求openid、gleanit.devices.read/write及所需离线授权；权限不足显式scope_missing，不降级旧Hub。
- access/refresh本机私密持久化并绑定(A,U)，刷新单飞且轮换原子保存；invalid_grant转auth_required。
- 沿用现有产品授权的独立约束，不让Product token因账号登录新增refresh能力。
- 本机root pin只能来自本机生成或带外确认，按authority/owner/Agent隔离。

## 6. 同构全连接及验收

名册刷新独立于租约claim；每台设备均对其它全部活跃成员尝试发现、连接和同步。
2/3/4设备分别每端1/2/3条DirectIp边，不设置角色或星型中心。无法直连的边保持等待，不创建透明网络转发通道。
用户后续明确允许授权副本补拉：同Agent授权peer可提供其持久保存并校验过的历史，保留原作者签名、epoch与内容授权；
传输对端仍须经当前名册授权，不能将提供者当成所有pack的原作者。复制历史不把未连通的边报告为DirectIp已连接。
跨Agent群副本另依群成员与原消息读取授权，普通peer许可不授予群或另一个Agent私人内容访问权。
只在对象/钥匙/链头实际核对后报告已同步；auth_required、pairing_required、approval_pending、waiting_direct、
keys_pending、checkpoint_conflict、integrity_failed、revoked/account_deleted准确区分。

隔离合成issuer/CA和正式feature二进制覆盖：无预填token/pin首次登记、崩溃重试、配对公钥替换/错误指纹/过期/重放、
配对后双方新增正文可读、纠正/抹除、撤销后旧root不能重新Add、纪元追平、分页/迟到钥匙、3+peer逐对连接、
阻断UDP时云端零payload。禁止使用用户真实设备和运行数据。
