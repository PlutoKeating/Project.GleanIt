# GleanIt 协议

本文描述 4.3.0 跨进程、跨设备和跨语言使用的格式。实现位于 `crates/gleanit-spine`、`crates/gleanit-crypto`、
`crates/gleanit-ewave`、`crates/gleanit-fabric`、`crates/gleanit-daemon` 和 `services/gleanit-api`，
测试向量位于 `spec/vectors/`。

## 1. 通用约定

- JSON 使用 UTF-8，字段名使用 `snake_case`。
- `_ms` 结尾的字段是 Unix 毫秒时间戳。
- 哈希、签名和公钥通常写成小写十六进制；`DevicePublicRecord` 的公钥是字节数组。
- 本机 IPC 错误为 `{code, detail}`；云端元数据接口的错误为 `{detail}`，由 HTTP 状态区分类型。

## 2. 脊柱事件

每条事件是一行 JSON：

```json
{
  "header": {
    "agent_id": "uuid",
    "device_id": "uuid",
    "epoch": 7,
    "hlc": "32-hex",
    "payload_blake3": "64-hex",
    "prev_blake3": "64-hex",
    "seq": 42
  },
  "event_blake3": "64-hex",
  "sig": "128-hex",
  "payload": { "kind": "..." }
}
```

规范头的字段顺序是 `agent_id, device_id, epoch, hlc, payload_blake3, prev_blake3, seq`。
`event_blake3` 用上下文 `quetzalcoatl/v2/spine-event-v1` 对规范头做 BLAKE3 派生，`sig` 是设备的 Ed25519 签名。

- 每台设备的 `seq` 从 1 连续递增，首条的 `prev_blake3` 为全零。
- 同一设备、同一序号出现两个不同事件时，整批拒绝。
- 单条 payload 上限为 8 MiB。

### 良知变更 `sea.change`

`SeaChangeEvent` 的字段为 `kind`、`schema_version`、`actor`、`at_ms`、`summary`、可选的 `core_from` 和 `deltas`。
这些字段是明文，条目正文除外。`actor` 可以是 `self`、`owner`、`owner_evidence`、`arbiter`、`import` 或 `system` 等。

| `op` | 作用 |
| --- | --- |
| `entry_put` | 写入一个新条目，正文封存 |
| `entry_patch` | 修改条目的部分字段，改动内容封存 |
| `entry_remove` | 抹除条目 |
| `directives_signed` | 写入整份底线与部署约束 |
| `focus_set`、`disclosures_set`、`grants_set`、`peer_links_set` | 写入对应的整份设置 |
| `source_batch` | 记录外部来源批次 |

条目的 `layer` 为 `identity`、`value`、`relationship`、`memory` 或 `episode`。

`entry_patch` 解封后是 `EntryPatch`：`set` 是改成新值的字段，`unset` 是去掉的字段，条目编号不能改。

`directives_signed` 含 `root` 和 `operator`，它的签名就是所在事件的设备签名。旧事件里的 `manifest` 读到时略过，新事件不写。
底线文字以明文出现在事件里，抹除条目的办法对它不适用。

`core_from` 只出现在改动 `identity` 层或选定版本的事件里，值是上一版事件的哈希列表，第一项是正文的起点。
选定版本的事件没有 `deltas`。

## 3. HLC

HLC 是 128 位值，依次为 64 位毫秒墙钟、32 位逻辑计数和 32 位节点标签，按无符号整数排序。
收到别的设备的事件时，本机取两边较大的值再推进。对方的钟快慢不影响是否收下。
逻辑计数溢出返回 `HLC_COUNTER_OVERFLOW`。

## 4. Packfile 与 AAD

`SealedPackfile` 的字段：

```text
pack_id, aad, aad_utf8, dek_wrap_nonce[24], wrapped_dek,
pack_nonce[24], ciphertext
```

`PackAad` 的规范字段顺序：

```text
agent_id, compartment, device_id, epoch, first_seq, last_seq,
max_hlc, min_hlc, padded_len, uncompressed_blake3, v
```

`compartment` 目前只有 `core`。封包步骤：

1. 把事件写成 JSONL，用 zstd 压缩，窗口上限 1 MiB。
2. 前置 4 字节大端长度，补零到不小于 256 的 2 的幂。
3. 用随机的包密钥和 XChaCha20-Poly1305 加密，AAD 是 `aad_utf8`。
4. 用当前纪元钥匙和 XChaCha20-Poly1305 包裹包密钥。

解压上限为 16 MiB。AAD、长度、摘要、序号或 HLC 范围不一致时拒绝整包。

## 5. 云端端点

`services/gleanit-api/src/app.ts` 挂载以下元数据路由。默认来源是 `https://gleanit.plutokeating.beer`，
账号签发方是 `https://id.causally.xyz`。

| 方法 | 路径 | 用途 |
| --- | --- | --- |
| `GET` | `/api/stun` | STUN 服务器清单，免登录 |
| `GET` / `POST` | `/api/agents/default` | 查询或首次登记 Agent |
| `GET` / `POST` | `/api/agents/:agent/roster` | 读取或追加签名名册 |
| `GET` / `POST` | `/api/agents/:agent/pairings/:pairing` | 交换公开的配对材料 |
| `POST` | `/api/agents/:agent/discovery` | 提交签名在线声明 |
| `POST` | `/api/agents/:agent/rendezvous` | 约定打洞时刻 |
| `GET` | `/api/me` | 账号状态 |
| `GET` / `POST` | `/api/devices` | 列出或登记设备 |
| `DELETE` | `/api/devices/:id` | 删除设备登记 |
| `POST` | `/api/devices/:id/revoke` | 撤销设备登记 |
| `POST` | `/api/auth/events` | 接收账号删除事件 |

除 STUN 清单与账号删除事件外，都需要 CausallyID 访问令牌；读写 Agent 和设备还需要
`gleanit.devices.read` 或 `gleanit.devices.write`。账号删除事件用它自己的签名验证。

### 名册

名册条目字段为 `height`、`parent`、`signature`、`change`、`writer_device_id`、`epoch_key_commitment`、
`writer_signature`。

- `signature` 是根密钥对 `gleanit/roster/v2:…` 的签名。
- `writer_signature` 是写入设备对 `gleanit/roster-writer/v1` 数组的签名。
- 增加设备时纪元不变，移除设备时纪元加一并换新钥匙。
- 设备用本机保存的 `height` 与 `tip` 检查整条链，拒绝比检查点短或与检查点分叉的名册。

## 6. 设备间传输

实现位于 `crates/gleanit-fabric/src/transport/`、`crates/gleanit-fabric/src/rendezvous.rs` 和
`crates/gleanit-fabric/src/lan.rs`。

- **连接**：`str0m` 的 WebRTC 数据通道，不使用 SDP，只走 IPv4。
- **地址探测**：从数据端口向公共 STUN 服务器探测。`GET /api/stun` 下发的清单优先于内置清单。
- **在线声明**：字段为 `device_id`、`tip`、`issued_at`、`nonce`、`candidates`、`nat`、`port_step`、`signature`。
  签名数组以 `gleanit/presence/v2` 开头，有效期 60 秒，候选地址最多 8 个。`nat` 为 `unknown`、`open`、`cone` 或
  `symmetric`。
- **会合**：请求字段为 `device_id`、`peer`、`tip`、`slot`、`nonce`、`signature`，签名数组以 `gleanit/meet/v1` 开头。
  时隙为 10 秒，响应为 `{slot, punch_at, handshake_nonce, members}`。两台设备要在同一格里互相约，稳定时的碰头时刻由
  Agent 编号决定，排法见 `crates/gleanit-fabric/src/pace.rs`。
- **打洞**：按双方 NAT 类型选择直接互发、端口预测或多端口尝试。两端都是端口随机的对称型 NAT 时，无法直连。
- **身份确认**：在 `/gleanit/transport/auth/1` 通道上，对双方设备公钥与证书指纹互签，域标签为 `gleanit/dtls-binding/v1`。
- **局域网发现**：mDNS 服务 `_gleanit._udp.local.`，只公布设备公钥与数据端口。

用户数据只走设备间直连。连接建立后使用两个协议：

| 协议标识 | 内容 |
| --- | --- |
| `/gleanit/fabric/data/4` | `ping` 与 `pull_packfiles` |
| `/gleanit/fabric/keys/1` | 配对材料、成员公钥、纪元钥匙与条目钥匙 |

`pull_packfiles` 携带 `known_heads`，即请求方已有的每台设备最后序号。应答先是 `history_page` 头，其后在同一条流上
连续发送请求方还没有的 Packfile，直到流结束：

- **一页**：装满约 4 MiB 就停，响应方自己写的历史排在最前。请求方入账后带着新的 `known_heads` 要下一页。
- **一帧**：`长度(4 字节大端) | 标签(32) | postcard 编码的 Packfile 列表`。序号范围重叠的包必须一起验证，放在同一帧。
  标签是以当前纪元钥匙为键的 BLAKE3，覆盖 `gleanit/history-frame/1`、Agent、纪元、收件设备公钥和帧内容。
- **断线**：收完整的帧照样入账，下次从入账后的序号接着要，最多重传断开时正在传的那一帧。
- **快慢**：发送方按实测的送达速度，只让线路一秒能送完的量排着队（64 KiB 到 1 MiB），在途部分再由 SCTP 拥塞控制
  调节；慢上行时，同一连接上新开的流也只等一秒左右。5 秒没有新字节才算停住。
  开流 3 秒未成且期间没有收到对端的加密数据，才断开整条连接。

## 7. 健康检查

云端 `GET /health` 返回服务状态、名称与版本。本机回环地址的 `/health` 返回管理页服务状态，
`/v1/health` 需要本机访问令牌，返回后台程序状态。

## 8. 条目封存

每个条目有随机的 32 字节钥匙，正文用 XChaCha20-Poly1305 封存，绑定域标签 `quetzalcoatl/v2/sea-entry-seal` 与条目编号。
两台设备各自写下同一编号时，两把钥匙合并保存，双方写的都读得出来。钥匙在本机私有表中的名字是
`sea.entry-key/<层>/<编号>`。

## 9. 设备邀请配对

1. 已有设备运行 `glit pair start [--out FILE]`，生成 10 分钟内有效的签名邀请。
2. 新设备运行 `glit pair join --invitation FILE|-`，先向邀请里的 STUN 清单探测自己的公网地址，再提交公钥与候选地址。
3. 用户在两台设备上核对完整指纹，在已有设备运行 `glit pair approve --fingerprint FULL_HEX`。
4. 已有设备通过直连交付根密钥、成员公钥、纪元钥匙和条目钥匙，每份秘密都为新设备单独封存。
5. 新设备接管同一个 Agent。它原来的数据移到 `before-pairing-<配对编号>/`。

`glit pair status`、`glit pair resume` 与 `glit pair cancel` 用来查看、继续或取消配对。
批准或接收正在进行时，取消要等它结束才生效；设备若已经加入，用 `glit pair revoke` 移除。
`glit pair revoke --device UUID` 移除设备并轮换纪元钥匙。设过口令时，批准与移除要输入口令。

配对时两台设备还没有共同名册，不走会合。新设备从加入起、已有设备从批准起，每 5 秒从数据端口向对方登记的候选地址
各发一个小包，让自己这边的 NAT 与防火墙放行对方的来包，到配对取消或邀请过期为止。

邀请含部署信息、账号范围、根公钥、名册检查点、设备公钥与候选地址，不含私钥。云端只保存公开的配对材料。

### 9.1 封存钥匙通道

钥匙只在设备之间传递，用接收设备的 X-Wing 公钥做 HPKE 封存：

- `info`：`quetzalcoatl/v2/device-sealed-secret`
- `aad`：`quetzalcoatl/device-secret|<agent>|<device>|<name>`
- 条目钥匙名：`sea.entry-key/<层>/<编号>`
- 纪元钥匙名：`epoch-key/<纪元>`

### 9.1a 几台设备之间怎么合

各设备按 `hlc_be, device_id, seq` 重放同一批事件。

- **普通条目**：`entry_patch` 只改列出的字段；同一字段以排在后面的为准。
- **底线**：整份以排在后面的为准。
- **名字与自述**：按 `core_from` 连接各版。`core_from` 列出的版本被新版接替；还有两版以上未被接替且内容不同，就等 Agent 选定。
  选定前，每台设备优先使用自己改过的那一支。
- **抹除**：`entry_remove` 对之前和之后的同编号写入都有效。各设备重放到它时，销毁自己的钥匙。

同一个 Agent 的事件自动合入，别的 Agent 的事件拒绝合入。

### 9.2 本地导出与恢复

`glit export ./sea.zip` 写出：

| 内容 | 说明 |
| --- | --- |
| `海/*.md` | 可读的名字、自述、底线、关于用户的内容与往事 |
| `open/gleanit.jsonl` | 同一份内容，一行一条 JSON，格式公开，见 [公开导出 v1](../spec/export.md) |
| `open/graph.json` | 检索图，eWave v2 快照 |
| `.gleanit-spine/` | 加密的签名事件与清单 |
| `.gleanit-recovery/bundle.json` | 可选，用口令封存的身份、根密钥、纪元钥匙、条目钥匙、历史和索引 |

第一次设口令要输入两遍。没有口令时，`glit import --open ./sea.zip` 凭公开格式重新开始：内容全在，身份与钥匙是新的。`glit import ./sea.zip` 只恢复到空目录，沿用原来的身份；
原设备不应继续使用。云端没有恢复用的副本。

## 10. SayIt 拉取

`glit sayit pull` 使用本机封存的产品令牌读取 `/v1/changes` 和快照。核对范围与摘要后先保存图，再保存进度，最后上报游标。
来源删除会移除对应的结构投影，并阻止旧修订再次写入。连接、授权与断开格式见
[Product connections](contracts/product-connections.md)。JellIt 的读取与交付见 [JellIt 连接](contracts/jellit-consumer.md)。

## 11. 本地 IPC

请求为 `{"method": "...", "params": ...}`，响应由 `crates/gleanit-daemon/src/local_ipc.rs` 的 `IpcResponse` 定义。

- `/v1/*` 使用请求头 `x-glit-ipc-token` 或 Bearer 令牌，令牌为 32 字节随机值，常数时间比较。
- 请求正文上限为 8 MiB，`Host` 与 `Origin` 必须是回环地址。
- 浏览器通过 `/auth/local` 取得 12 小时会话，再调用 `/rpc`；只允许 `status` 与管理页的 `sea_*` 方法。

| 类别 | 方法 |
| --- | --- |
| 状态 | `status`、`agents`、`fabric_nodes`、`shutdown` |
| 编程工具 | `host_session_start`、`host_prompt_submit`、`host_turn_end`、`host_tool_ticket`、`host_tool_call`、`host_status_line` |
| 后台任务 | `delegate_run`、`approvals`、`approval_decide` |
| 回想 | `reflect_now`、`explore_now` |
| 带入与带走 | `import_notes`、`import_before_pairing`、`import_undo`、`import_watch`、`export` |
| 账号与产品 | `account`、`product_connection`、`say_it_pull`、`jell_it_pull`、`product_giving`、`product_link` |
| 管理页查看 | `sea_overview`、`sea_self`、`sea_user`、`sea_us`、`sea_memories`、`sea_memory`、`sea_baseline`、`sea_hosts`、`sea_devices`、`sea_audit`、`sea_private_terms`、`sea_products`、`sea_sent` |
| 管理页操作 | `sea_entry_add`、`sea_entry_update`、`sea_entry_mute`、`sea_entry_erase`、`sea_self_write`、`sea_host_access_set`、`sea_product_act`、`sea_private_term_set`、`sea_sent_hide_set`、`sea_focus_set`、`sea_rhythm_set`、`sea_device_revoke` |

`myself` 是编程工具里的 MCP 工具，参数为 `name`、`about`、`lines`、`keep` 和必填的 `why`。后台程序只接受由编程工具钩子登记过的那次调用。

## 12. 错误码

| 码 | 含义 |
| --- | --- |
| `INVALID_ID` | 编号格式或版本无效 |
| `INTEGRITY_VIOLATION` | 签名、摘要、哈希链或格式不符 |
| `HLC_COUNTER_OVERFLOW` | HLC 逻辑计数溢出 |
| `EPOCH_OVERFLOW` | 纪元编号溢出 |
| `DELIVERY_REFUSED` | 内核拒绝投递 |
| `PERMISSION_DENIED` | 身份、能力或口令不符合要求 |
| `VERIFICATION_FAILED` | 洁净室验收未通过 |
| `CONSCIENCE_VIOLATION` | 提案试图修改受保护内容 |
| `CREDENTIAL_REJECTED` | 凭据无效或被拒绝 |
| `MODEL_NOT_CONFIGURED` | 本机没有可用的模型凭据 |
| `SANDBOX_VIOLATION` | 沙箱不可用或边界不符 |
| `SERIALIZATION_ERROR` | JSON、长度或类型错误 |
| `STORAGE_ERROR` | 本机存储或 I/O 失败 |

## 13. 版本与兼容

事件头、Packfile AAD、名册和 `spec/vectors/` 的格式改动必须同步更新实现与测试。
`sea.change` 不接受未知操作，缺少新操作的旧版本不能重放新事件；同一个 Agent 的设备应一起升级。
在线声明 v1 与 v2 不能互相会合。
