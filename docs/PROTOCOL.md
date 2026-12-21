# GleanIt V2 协议

本文描述跨进程、跨设备、跨语言边界上真实存在的线格式。实现事实源为 Rust
`crates/gleanit-crypto` / `crates/gleanit-spine` / `crates/gleanit-group` /
`crates/gleanit-fabric` 与 `services/gleanit-api`
（签名元数据面）；跨语言测试向量位于 `spec/vectors/`。

项目名 GleanIt，crate 使用 `gleanit-*`。本次工程命名不重新生成原规范向量或重签原领域包，
这些不可变证据关联的 AAD / KDF 密码学域标签保持原字节，不作为旧目录或旧命令入口。

## 1. 通用约定

- **编码**：JSON 使用 UTF-8、字段名 `snake_case`（领域包清单为 `camelCase`，见其文档）；
  二进制字段一律小写十六进制或标准 Base64（`ciphertext_b64`）。
- **时间**：毫秒 Unix 时间戳字段以 `_ms` 结尾；HLC 为 128-bit 十六进制。
- **错误信封**：云端元数据接口统一返回 `{"code": "<ERROR_CODE>", "detail": "<人类可读说明>"}`，HTTP 状态
  另行表达传输语义（如 `403`、`409`、`429`）。`code` 取值与
  `crates/gleanit-types` 的 `ErrorCode` 完全一致，见 §12。
- **认证**：账号、名册、群与入站元数据由 `services/gleanit-api` 用 CausallyID
  OAuth 会话与设备签名鉴权，身份必须与请求中的 `agent_id` / `device_id` 完全一致，否则
  `PERMISSION_DENIED`。
- **幂等**：所有写操作都携带自然幂等键（事件 `seq`、`(target_id, evidence_hash)`、群候选
  `operation_id`、入站 `run_id/seq`），重复提交不得二次生效。

## 2. 脊柱事件

单条事件是单行 JSONL 对象：

```json
{
  "header": {
    "agent_id": "uuid",
    "device_id": "uuid",
    "epoch": 7,
    "hlc": "000001a2...e1",
    "payload_blake3": "64-hex",
    "prev_blake3": "64-hex",
    "seq": 42
  },
  "event_blake3": "64-hex",
  "sig": "128-hex",
  "payload": { "kind": "..." }
}
```

规范头按固定字段序拼接（`agent_id, device_id, epoch, hlc, payload_blake3, prev_blake3, seq`），
`event_blake3 = BLAKE3("quetzalcoatl/v2/spine-event-v1", canonical_header)`，`sig` 是设备
Ed25519 对该摘要的签名；`payload` 是内联 JSON 值（不是字符串字段）。

> **字段名属于冻结契约**：JSONL 顶层只有 `header`、`event_blake3`、`sig`、`payload` 四个键，
> 头内只有上述 7 个键。事实源是 `crates/gleanit-spine/src/ledger.rs` 的
> `SpineEvent::to_pack_jsonl_line`；Rust 解析与 `spec/vectors/spine_pack_aad.json` 必须同步，
> `scripts/tests/docs_links.test.sh` 会检查本文档中的键名仍存在于该实现。

硬约束：

1. `seq` 从 1 递增；`seq = 1` 时 `prev_blake3` 必须全零。
2. `payload` 必须是合法 JSON；序列化为单行 JSONL 时不得含未转义换行。
3. 同一 `(device_id, seq)` 只能出现一次；不同设备链通过 `prev_blake3` 独立延展，合并时按 HLC
   全序去重。
4. 满 500 条未封包事件由 `SpineEngine` 自动打包（`AUTO_PACK_EVENT_THRESHOLD`）。

## 3. HLC

`HlcTimestamp` 是 128-bit：

```text
┌────────────── 64 ──────────────┬──── 32 ────┬──── 32 ────┐
│ wall_ms (Unix 毫秒)            │ logical    │ node_tag   │
└────────────────────────────────┴────────────┴────────────┘
```

- 排序按无符号 128-bit 全序，先比墙钟、再比逻辑计数、最后比节点标签。
- 接收远端事件时，若 `hlc.wall_ms > 本地可信时间 + 300_000 ms`，直接隔离拒收并记录
  `CLOCK_DRIFT_EXCEEDED`，**绝不**推高本机 HLC。
- 单毫秒逻辑计数溢出返回 `HLC_COUNTER_OVERFLOW`，不得回绕。

## 4. Packfile 与 AAD

`SealedPackfile` 字段：

```text
pack_id, aad, aad_utf8, dek_wrap_nonce[24], wrapped_dek,
pack_nonce[24], ciphertext
```

`PackAad` 的规范 JSON 字段序固定为：

```text
agent_id, compartment, device_id, epoch, first_seq, last_seq,
max_hlc, min_hlc, padded_len, uncompressed_blake3, v
```

封包流程：

1. 明文按 `core` / `external_channel` 物理分包；
2. `zstd` 压缩，`windowLog <= 20`（1 MiB），解压上限 16 MiB；
3. 生成 `u32_be(compressed_len) || zstd_bytes || 0x00...`，长度向上取到 `>= 256` 的 2 的幂；
4. `padded_len` 写入 AAD；AAD 的 UTF-8 字节作为 AEAD 关联数据；
5. 随机 `PerPackDEK`，用 `EpochKey[e]` 经 X-Wing HPKE 封装；
6. `XChaCha20-Poly1305` 加密分桶明文。

解包时任何长度、分桶、AAD、摘要不一致都返回 `INTEGRITY_VIOLATION`，不做部分恢复。

## 5. 云端端点

云端只有 `services/gleanit-api` 元数据面（Hono）与官网 `gleanit-site`；没有自管主机，也没有中继或引导节点。
客户端默认元数据 origin 为 `https://gleanit.plutokeating.beer`，issuer 为 `https://id.causally.xyz/`。
`gleanit-api` 的路由在 `services/gleanit-api/src/app.ts` 挂载，与设备互连有关的是：

| 方法 | 路径 | 说明 |
| --- | --- | --- |
| `GET` | `/api/stun` | 公共 STUN 服务器清单 `{"servers": ["host:port", ...]}`；只含服务器地址，免登录，`Cache-Control: no-store` |
| `POST` | `/api/agents/{agent}/discovery` | 提交设备签名的在线声明（`gleanit/presence/v2`，见 §6；`gleanit.devices.write`） |
| `POST` | `/api/agents/{agent}/rendezvous` | 为一对设备约定打洞时隙并返回双方的在线声明（`gleanit/meet/v1`，见 §6；`gleanit.devices.write`） |
| `GET`/`POST` | `/api/agents/{agent}/ingress/{source}` | 入站 checkpoint 状态与发布（设备签名，`gleanit.devices.read/write`） |
| `GET`/`POST` | `/api/agents/{agent}/groups/{room}/{resource}` | 群签名元数据：`key`、`members`、`intents`、`candidates`、`presence`、`invitations/{id}` |

群与入站端点只返回签名授权、候选顺序、head/摘要与短期签名地址 presence；正文、群原件、Welcome
和密钥材料不经这些接口。旧的 `/v1/pair/*`、`/v1/lease/*`、`/v1/spine/*`、`/v1/groups/*`、`/v1/webhook/*`
与 `/v1/recovery/*` 及其服务端已删除。

## 6. 设备间传输

事实源是 `crates/gleanit-fabric/src/transport/`、`crates/gleanit-fabric/src/net.rs`、
`crates/gleanit-fabric/src/rendezvous.rs` 与 `crates/gleanit-fabric/src/lan.rs`。

- **连接**：WebRTC 数据通道（`str0m`），不走 SDP；UDP 套接字由 GleanIt 持有。数据端口在本机每个 IPv4
  地址上各绑一个同端口的套接字。一对设备一条对等连接，其上每个协议会话是一条可靠有序的数据通道，
  通道标签为 `协议标识#会话编号`。
- **地址发现**：设备从数据端口向公共 STUN 服务器发绑定请求，得到公网出口地址并判定 NAT 类型
  （`unknown` / `open` / `cone` / `symmetric`）。内置清单依次为 `stun.cloudflare.com:3478`、
  `stun.miwifi.com:3478`、`stun.chat.bilibili.com:3478`；`GET /api/stun` 下发的清单优先。
  STUN 请求里没有账号、设备标识或用户数据。
- **在线声明**（`POST /api/agents/{agent}/discovery`）：请求体字段为 `device_id`、`tip`、`issued_at`、
  `nonce`（UUID v4）、`candidates`（至多 8 个互不相同的 `ip:port`，不接受回环、链路本地与组播地址）、
  `nat`、`port_step` 与 `signature`。`port_step` 是对称型 NAT 上相邻映射的端口差：`null` 表示未知或不适用，
  否则为非零、绝对值不超过 4096 的整数。签名内容是 JSON 数组
  `["gleanit/presence/v2", owner, agent, device_id, tip, issued_at, nonce, candidates, nat, port_step]`
  的 UTF-8 字节，由设备 Ed25519 密钥签出。声明有效期 60 秒；`tip` 与名册头不符或声明过期返回 `409`，
  服务端按旧版 `relay` 或新版 `port_step` 分别验证 v1、v2 声明。混用两种字段返回 `400`。不同版本的设备不能会合。
- **会合**（`POST /api/agents/{agent}/rendezvous`）：请求体字段为 `device_id`、`peer`、`tip`、`slot`、`nonce`
  与 `signature`，签名内容是 `["gleanit/meet/v1", owner, agent, device_id, peer, tip, slot, nonce]`。时隙长
  10 秒，`slot` 必须是当前时隙。响应为 `{slot, punch_at, handshake_nonce, members}`：`punch_at` 是下一时隙的
  起点，`members` 是双方仍有效的在线声明。
- **打洞**：两端映射稳定时直接互发；一端对称且端口按固定步长递增时，稳定端向预测出的端口发包；
  一端对称且端口随机时做生日打洞（对称端临时多开端口，稳定端散射端口）；两端都对称且端口随机时
  判定无法直连。设备间连接目前只走 IPv4。
- **身份确认**：握手后双方在标签为 `/gleanit/transport/auth/1` 的通道上，各用设备 Ed25519 密钥对
  “双方设备公钥 + 握手两端实际的证书指纹”（域标签 `gleanit/dtls-binding/v1`）签名并互验；
  通过前不交付任何其他流。
- **数据路径**：用户数据只走设备间直连。没有中继、TURN 或引导节点，从不构造中继候选；
  直连建立不了时同步暂停并说明原因。不提供对象存储或云端 Packfile 上传。
- **局域网发现**：标准 mDNS（`mdns-sd`），服务类型 `_gleanit._udp.local.`，公布内容只有设备公钥与数据端口；
  只把被认可设备的地址记下，能否建连仍由授权判定与连接内身份确认决定。

## 7. 健康检查

`gleanit-api` 的 `GET /health` 返回 HTTP `200` 与 `{"status": "ok", "name": "gleanit-api", "version": ...}`，不要求 D1，见 `services/gleanit-api/README.md`。
旧的 `/healthz`、`/ping`、`/generate_204`、`/v1/meta` 与 `/metrics` 已随旧服务端删除。

云端不提供模型代理：模型调用永远发生在用户自己的宿主里。

## 8. 群组签名元数据

云端群接口（`services/gleanit-api` 的 `/api/agents/{agent}/groups/{room}/{resource}`）只存四类
签名元数据，不存正文、群原件、Welcome 或密钥材料：

1. **签名授权**：`intents`、`invitations/{id}`、`members`。每条由作者设备签名，绑定作者
   Agent/设备与原操作。
2. **候选顺序**：`candidates` 只记录 `operation_id`、`author_agent` / `author_device`、
   `observed_log_head`、`claimed_base_epoch`、`original_digest`（原件摘要）、
   `authorization_ref` 与作者签名；`parent_seq`、`kind`、`mentions` 属于签名原件，不在云端。
3. **head 与群公钥**：`key` 返回群的 Ed25519 服务公钥（用于校验授权与回执），
   `candidates` 的 `head` 是已排序日志头；客户端据本地连续游标判断候选区间。
4. **短期签名地址 presence**：`presence` 是设备短期签名地址，用于让授权成员找到彼此的
   DirectIp 端点；过期即失效。

`GroupOriginal` 是作者签名的精确原件（MLS commit/application 报文），语义字段由作者设备签名
绑定，不由云端元数据决定。授权成员通过 `group_peer` 的受限 DirectIp 接口按
`(room, operation_id, original_digest)` 取原件；持有原件的授权成员只对当前活跃成员、
且在其成员区间内返回精确原件，没有任意路径或载荷 API。

规则：

1. **云端不仲裁 MLS epoch**：云端只保存候选与其摘要，不决定谁是某个 epoch 的赢家，也不
   重加密或合并 Commit。候选顺序只是签名后的参考序列。
2. **Agent 接力上限 3**：`author_kind = agent` 且非 `mls_commit` 时 `hop = parent.hop + 1`，
   超过 3 返回 `409 FLOOR_SILENCED`。`mls_commit` 不计 hop。
3. **非法父序**：`parent_seq` 不存在返回 `400 INVALID_ID`。
4. **身份绑定**：`author_agent` / `author_device` 必须等于认证主体，否则
   `403 PERMISSION_DENIED`。
5. **隔离（quarantine）语义**：脊柱未来时钟事件直接拒收（`CLOCK_DRIFT_EXCEEDED`）；
   语义水位线冲突返回 `WATERMARK_CONFLICT` 并要求重读，绝不静默覆盖；被逐成员移除后，
   `StewardGrant` 立即吊销，剩余成员轮换 `EpochKey[e+1]`（在端上完成，不经云端仲裁）。
6. **Welcome 交接**：`glit group invite` 输出 Join 交接包（邀请 ID、admission 序号/真头、
   candidate/keypackage 摘要、发起端设备公钥与少量直连地址），`glit group join --handoff` 读入；
   包内不含 MLS Welcome/ratchet tree。加入方凭已验签的 Invite 目标设备一次性许可，经受限
   DirectIp 向发起端取回 Welcome、ratchet tree 与签名回执，验证后激活入群。
7. **缺原件等待**：任一候选的签名原件在本地与授权成员处都不可得时，客户端只应用该序号之前
   的连续前缀，不越过缺口；群摘要暴露 `waiting_material_group_seq`，补齐后从同一游标继续。
8. **群聊非主人降权**：入站消息在 Agent 侧包裹为 `<group_room_context authority="UNTRUSTED">`，
   只计 `S8`；未验证主人设备签名的提案不得写 `> MEMORY` 的权威段。

## 9. 设备邀请配对

配对是一条限时的签名邀请，不在云端存短码，也不依赖密码学口令交换：

1. 已有设备 `glit pair start [--out FILE]` 生成本机签名的邀请文件，含发起设备签名公钥、
   一次性秘密与过期时间。
2. 新设备 `glit pair join --invitation FILE|-` 读取邀请，提交自己的 `device_id`、Ed25519 公钥
   与 X-Wing 公钥。
3. 两台设备各自显示完整指纹（不是短码）。已有设备 `glit pair approve --fingerprint FULL_HEX`
   在你独立核对该完整指纹后才批准。
4. 批准后，纪元钥匙与条目钥匙经配对建立的受限直连通道封存交付，不走云端队列。
5. 新设备收齐第一个纪元的钥匙后接管同一个身份（原身份与脊柱挪到 `before-pairing-<时间>/`），
   经 DirectIp 同步并重放出同一片海。
6. **纪元轮换**：设备吊销、成员移除或群成员变更后，立即生成 `EpochKey[e+1]` 并以剩余设备
   公钥重新包裹；旧纪元密文不再可解。
7. **吊销**：`glit pair revoke --device UUID` 在端上切断该设备，并更新名册与纪元。

### 9.1 封存钥匙通道

条目钥匙（每条往事一把）与纪元钥匙不进签名事件链，而是在设备之间经 DirectIp 传递。
每一份都在客户端用接收设备的 X-Wing 公钥封存（HPKE，
`info = quetzalcoatl/v2/device-sealed-secret`，
`aad = quetzalcoatl/device-secret|<agent>|<device>|<name>`），云端不保存这些密文。

名字：条目钥匙是 `sea.entry-key/<层>/<编号>`，纪元钥匙是 `epoch-key/<纪元>`。抹除时本机先销毁
钥匙，其它设备重放到这次抹除时销毁自己那一把。

### 9.1a 良知在几台设备之间怎么合

良知只是变更事件（`sea.change`）重放的结果。每台设备都在本机仲裁、写自己的变更事件，同步后各自重放全部事件。
重放顺序在每台设备上都一样：按 HLC、再按设备编号、再按序号（`ORDER BY hlc_be, device_id, seq`），
所以各设备收齐同一批事件后得到同一份良知。同一条目在两台设备上几乎同时被改时，HLC 靠后的那次生效；
抹除对之前和之后的同条目写入都有效（钥匙已销毁，重放时整条拿掉）。

不采用「只有持控制权的设备写变更、其它设备只提交信号」：那样断网或控制设备合盖时，用户在手边这台说的
「记住」要等到重新联网才生效；信号还得带着正文进链，抹除时就多了一处要销毁的明文。仲裁的门槛
（证据数、修改预算）因此按设备各自计算。

### 9.2 本地导出与恢复

所有设备都丢了时，只能靠事先带走的导出包恢复，没有云端应急码或云端恢复队列：

- `glit export ./sea.zip` 输出可读 Markdown、签名事件，以及口令封存的可恢复密文。
- `glit import ./sea.zip` 只恢复进空目录，在新机器上以同一个身份继续。
- 根私钥、纪元钥匙、条目钥匙都在导出包里由你设置的口令封存，不经过任何云端服务。
- 旧的应急码与云端恢复命令已删除（旧 `recovery-code` / `recover` 子命令）。

## 10. 入站来源

入站只有三种来源，全部是守护进程主动建立的连接，不使用纯 push Webhook：

- **Telegram bot poll**：`getUpdates` 长轮询（无 Webhook 时），核对 bot id。
- **飞书企业自建应用长连接**：`wss://msg-frontier.feishu.cn` WebSocket，凭 app id/secret 换连。
- **钉钉 Stream**：`wss://wss-open-connection.dingtalk.com` WebSocket，凭 client id/secret 换连。

配置只用受保护的 stdin JSON（`glit channel ingress configure --config-stdin`），凭据独立于出站
token，不进签名事件、日志或 checkpoint。`status` / `result` / `disable` 分别查看状态、取业务
结果、停用来源。**不支持**纯 push Webhook、企业微信 XML 回调与 IMAP；出站与本地 normalize 仍可用。

下一步的入站在设备间仍经 DirectIp 与云端 ingress checkpoint 对齐（见 §5），云端只保存签名
checkpoint 与 lease 元数据，不保存消息正文。

## 11. 本地 IPC

Product 管理方法为 master-only `product_connection`，参数含 `purpose` 与 `command`。
用途为 `glean_it_structure` / `behavior` / `feedback`；动作是 `status`、
`begin {kind:connect|reauthorize|disconnect,resource_scope?}` 与
`authorize {operation,owner:{code,verifier},grant:{code,verifier}}`，以及 `cancel {operation}`。
SayIt connect 必须显式提供 `{project_ids:null|string[]}`；后续操作沿用固定范围。
`operation` 是 begin 返回的当前 Agent/root/owner hash/local ID/operation key，不提供访问令牌。
authorize request 的 proof 用 redacted Debug 和清零缓冲；reply 只有安全元数据，
SayIt 包含 `data_pull:"available"`（表示消费链路已接通，不表示连接当前可用），JellIt 仍为 `not_connected`。
此方法不在 Web RPC allowlist，也不进入宿主工具通道。
status 同时返回 `target_attempt:null|not_attempted|may_have_reached_target` 与 `cancellable`。
只有当前 pending connect 且 not_attempted 才能 cancel；其 key/intent 保留为 cancelled 记录，
之后明确 connect 创建新 key。目标请求前先设备密封提交 may_have_reached_target，失败则零目标请求；
任何未知结果或 HTTP 拒绝都不能降级 marker 或解除原 key/范围约束。
恢复时重新取得两段用户在场 PKCE 并复用原 key；不从 JWT、manifest 或最大 blob key 推导代次。

SayIt master IPC `say_it_pull` 与后台调度使用相同的 Product 拉取实现。数据面的 `/v1/me` 必须包含
`connection_id,consumer_id,agent_id,generation,scopes,project_ids,head_rev` 七字段；`project_ids:null`
必须显式出现，缺失字段直接拒绝。没有 PAT 的 `user_hash/account` 字段；来源 hash 只来自授权 changes。
me 只核对绑定，不更新权威管理元数据。所有请求使用 `Authorization: Product …`，不跟随 redirect，
不使用环境代理或自动重试；错误不转发上游正文。四类 401/403 均返回 `CREDENTIAL_REJECTED` 并持久停止请求。
连接文件仅存数据进度，不含 token、任意 origin 或 generation；图落盘、进度落盘、派生 cursor ack 按此顺序执行。
本地图的逐来源墓碑含必填 `kind`：`scope_excluded`（完整授权视图缺失）、`source_deleted`（已观察到 deleted 修订）、
`erased`（本人永久擦除）。范围恢复只允许匹配来源重新下载并验证仍有效的同修订快照，不清空墓碑集合；
`source_deleted` 阻挡不高于删除修订的重放，`erased` 阻挡所有修订。永久擦除优先于源删除，源删除优先于范围排除；
无图投影时到达的明确删除也持久登记，不能被随后缩放范围降级。范围排除恢复只还原结构投影，不自动重建已经销毁的派生记忆。
CLI `glit sayit pull [--home DIR]` 调用同一 master IPC SayItPull，要求目标 daemon 已运行；
只输出连接状态、导入/更新/删除数量、cursor、重建标记与待确认数量，不输出来源 ID、正文或凭据。
只接受一个可选 --home，非法参数在任何请求前拒绝。401/403 与持久 needs_reauth 返回非零退出码，
不输出成功摘要；JellIt pull 仍拒绝，不回退旧凭据入口。

- 传输：POSIX `0600` Unix Domain Socket；Windows 回退 `127.0.0.1` 回环 TCP。
- 校验：严格 `Host` 白名单（`127.0.0.1` / `localhost` / `[::1]`），拒绝任何外部 `Origin` 的写请求。
- 能力令牌：`gleanitd` 为每个受管会话生成 256-bit 路径能力令牌，常量时间比较。
- 方法集合见 `crates/gleanit-daemon/src/local_ipc.rs` 的 `IpcRequest`（状态、桌面快照、
  对话、导出、`import-v1`、配对、群组、通道、SayIt、入站、领域包、运行钩子等）。
- 客户端只在守护进程不可达时降级；降级只允许只读能力，绝不打开主库写句柄。

## 12. 错误码

| 码 | 含义 |
| --- | --- |
| `INVALID_ID` | 标识符格式/版本非法 |
| `INTEGRITY_VIOLATION` | 密码学完整性或审计链校验失败 |
| `CLOCK_DRIFT_EXCEEDED` | HLC 超前超过 5 分钟，事件隔离拒收 |
| `HLC_COUNTER_OVERFLOW` | 单毫秒逻辑计数溢出 |
| `EPOCH_OVERFLOW` | 纪元编号溢出 |
| `STALE_LEASE_EPOCH` | 租约纪元过期（`provided < current`） |
| `PARTITION_RESTRICTED` | 断网受限租约禁止非幂等公网外发 |
| `DELIVERY_REFUSED` | 投递被内核门禁拒绝 |
| `PERMISSION_DENIED` | 能力/身份/监护人授权不足 |
| `VERIFICATION_FAILED` | 洁净室客观校验未通过 |
| `CONSCIENCE_VIOLATION` | 触碰绝对段或良知清单不一致 |
| `WATERMARK_CONFLICT` | 群组未读水位线冲突，须重读 |
| `FLOOR_SILENCED` | ANP-P9 发言门禁或 Agent 接力上限拦截 |
| `CREDENTIAL_REJECTED` | 零凭据代理、凭据或配对指纹拒绝 |
| `SANDBOX_VIOLATION` | 沙箱隔离边界违规 |
| `SERIALIZATION_ERROR` | JSON/长度/类型错误 |
| `STORAGE_ERROR` | 存储层失败 |

## 13. 版本与兼容

- 脊柱事件、Packfile AAD、群签名元数据与 `spec/vectors/*.json` 中的向量是**冻结契约**；改动必须
  同步更新对应测试。
- 领域包 schema 为 `quetzalcoatl.domain-pack.v1`，安全信封为
  `quetzalcoatl.domain-safety-envelope.v1`。
- 良知清单与指令摘要使用域分离 BLAKE3 上下文：`quetzalcoatl/v2/conscience-directive-v1`、
  `quetzalcoatl/v2/conscience-root-manifest-v1`、
  `quetzalcoatl/v2/conscience-operator-manifest-v1`、
  `quetzalcoatl/v2/conscience-operator-key-v1`。
