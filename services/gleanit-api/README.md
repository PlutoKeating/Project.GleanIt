# services/gleanit-api

GleanIt 的云端元数据与发行 Worker。静态官网、文档与 `/install` 属于连 Git 的 Pages 项目 `gleanit-site`。本发布分支从 `7633aaa1` 构建；正式配置为 `wrangler.production.jsonc`，`npm run deploy` 和构建 dry-run 均显式使用该文件。仅 HTTPS 正式域的 `/health`、`/api/*`、`/dl/*` 接入同一 Worker；绑定私有桶 `gleanit-releases`、D1 `gleanit` 和 SQLite `DeviceRegistry`。没有发行索引或凭据时不提供相应读写能力。下述阶段模板用于本地演练。

发行读写路由由共用包 `@plutokeating/release-kit` 提供（`src/app.ts` 挂载，配置为仓库根的 `release-kit.json`），协议见该包发行规范 SPEC.md 的 §4–§5，发版流程见 [发版手册](../../docs/RELEASE.md)。

发行包是 `gleanit-<version>-linux-{x64,arm64}.tar.gz` 两件，加 SBOM、溯源与 Ed25519 签名清单 `SHA256SUMS`/`.sig`。

## 两阶段部署边界

1. **仅发行**：默认 `wrangler.jsonc` 不声明 D1、DO 或迁移。设备开关缺省或不等于字符串 `1` 时，连账号删除回调在内的元数据路由均不注册。获准后仅绑定私有 `RELEASES`、两个发行 Secret（`RELEASE_PUBLISH_TOKEN`、`RELEASE_PROMOTE_TOKEN`）和下述窄发行 Route。release-kit 的路由只接收桶与这两个令牌，不传入整个 Worker 环境。
2. **启用设备**：另获批准后，在保留阶段一绑定和路由的同一部署配置上，加入 `wrangler.devices.example.jsonc` 的 D1、`DEVICE_REGISTRY`、DO migration 与 CausallyID 参数，应用 D1 0000–0003，再设置 `DEVICE_METADATA_ENABLED="1"` 并开放已验收的元数据路由。不要把仅设备的示例配置直接覆盖发行配置。发行 token 不代替设备 JWT/scope 或删除事件签名；产品开始持有设备数据后，回滚必须保留删除回路及 DO 命名空间。

## 边界与已完成切片

ADR-019 把 GleanIt 云端收缩为账号、设备登记、签名名册、租约与管理元数据。绑定元数据 DO 不代表完整 P2P 已验收。

- D1 保存 CausallyID `sub` 的 sha256（`sub_hash`）、账号/设备登记、根锚、删除墓碑、回执与撤销指纹。签名名册、租约及短效连接提示由账号 DO 单写。
- 不存 conscience、长期记忆、关系、聊天、同步 payload 或加密 Packfile，也不把这些写进日志。
- 删除事件先进入与登记共用的账号串行门，原子持久化 `delete-intent`（同时是封写标记）及 retry alarm；随后 D1 batch 清设备、撤销指纹与公开根锚，写墓碑、`pending` 回执及 `deleted` 状态；purge 保留 intent/alarm，`complete` 回执持久后才原子清 intent/alarm 并返回 202。失败返回 503，从 intent 重试。Registry 不可达时不在门外修改 D1，上游须重发已验证事件。
- 重复事件幂等：保留首次 `deleted_at`；其他账号的设备与账号状态不受影响；重放会再次清掉
  墓碑后新增的设备元数据。
- 设备登记在单条条件 SQL 里检查墓碑、撤销账本、同 device_id 锁钥、重复活跃公钥与 16 台上限；
  墓碑存在时直接拒绝，不能并发重建元数据。
- 撤销在同一个 D1 batch 里写设备行 `revoked_at` 和独立撤销账本；之后删除设备登记行不会清除撤销。
  改 `device_id` 重登同一把公钥返回 409 `device_key_revoked`。
- 同一 `device_id` 的普通更新不能换公钥（409 `device_key_mismatch`）；同一把公钥只能更新平台/显示名/最后在线。
- 设备登记请求体按字节流限长 **16 KiB**（`MAX_DEVICE_BODY_BYTES`）；任何未知字段（payload/content/body/…）400。
- 设备 API 拒绝任何未知字段；迁移脚本没有正文列，`test/no-payload.test.ts` 会检查表结构。
- 公开 JSON 写入先经过共享 `src/http.ts` 文本边界：检查完整语法树及错误列表，在标准 `JSON.parse` 前拒绝任意深度的重复键（包括 Unicode 转义及 NFC 等价键）、注释和尾逗号。键和值不被改写；解析失败只返回 400 `invalid JSON`，不记录原始片段。登记、start/join、名册、租约/发现、普通设备和发行计划均使用此边界；原有请求字节上限不变。Pages 回源检查也拒绝此类歧义 JSON，避免隐藏字段被转发。
- 此边界固定依赖 Microsoft 官方 [jsonc-parser](https://github.com/microsoft/node-jsonc-parser) `3.3.1`（MIT，npm 当前稳定版，无运行时传递依赖）。使用其 `parseTree` 保留每个 property，再检查键冲突；标准解析器直接生成对象会丢失重复项。显式采用包内 ESM 构建，使 Node 与 workerd 共用同一解析实现；版本与完整性摘要记录在 `package-lock.json`。

## 路由

| 方法 | 路径 | 行为 |
|---|---|---|
| GET | `/health` | 存活检查；不要求 D1 |
| GET | `/api/stun` | 免登录；返回 `{"servers": ["host:port", ...]}`，即设备用来探测公网出口地址的公共 STUN 服务器清单，按探测顺序排列；`Cache-Control: no-store`；清单来自 `STUN_SERVERS`，只含服务器地址，不含账号或设备信息 |
| POST | `/api/auth/events` | CausallyID RISC 账号删除事件（secevent+jwt、ES256、typ/iss/aud/subject）。校验失败 400 且零写入；账号门内 intent 封写、分步清理与 `complete` 后 202；不可用则 503 |
| GET / POST | `/api/agents/default` | `gleanit.devices.read` / `.write`；查找默认 Agent 或提交本机生成并签署的公开首次登记材料；原请求幂等，另一登记 409 |
| GET / POST | `/api/agents/:agent/pairings/:pairing_id` | 同上读/写 scope；仅公开 start/join 会合；600 秒 TTL；不提供 approve/complete 秘密接口 |
| GET / POST | `/api/agents/:agent/roster` | `gleanit.devices.read` / `.write`；读有序公开签名日志，或追加根签名及前置活跃 writer 证明的 v2 记录 |
| POST | `/api/agents/:agent/lease` | `gleanit.devices.write`；当前 tip 下活跃设备签名申请或续租 |
| GET / POST | `/api/agents/:agent/ingress/:source` | `.read` / `.write`；opaque source 的签名 ACK 检查点元数据；4 KiB 严格 JSON；GET `?run_id=R&seq=S` 精确读回历史回执；[合同](../../.opencode/plans/2026-12-07-ingress-metadata-contract.md)；未接客户端 Inbox/来源 ACK |
| POST | `/api/agents/:agent/groups/:room/intents`、`.../candidates` | `.write`；当前名册设备签署群管理意图或候选摘要；4 KiB 固定 DTO，不接受 MLS/payload |
| GET | `/api/agents/:agent/groups/:room/{key,members,intents,candidates}`、`.../invitations/:invite_id` | `.read` + 新鲜设备签名；按权限有界分页/精确回执；受邀者仅看指定有限邀请 |
| POST | `/api/agents/:agent/discovery` | `gleanit.devices.write`；当前名册成员登记签名候选地址、NAT 类型和端口步长（v2）或中继标记（v1），心跳续期 |
| POST | `/api/agents/:agent/rendezvous` | 同一 scope；需请求设备签名与双方有效登记，仅返回这一对设备的同轮打洞提示 |
| GET | `/api/me` | 需 CausallyID 访问令牌；返回 `sha256(sub)` 派生 `account_id` 与 `status`，不返回原始 sub |
| POST | `/api/devices` | scope `gleanit.devices.write`；登记/更新设备（幂等），活跃设备上限 16；请求体 16 KiB 上限；墓碑 410、撤销指纹 409、同 ID 换钥 409 |
| GET | `/api/devices` | scope `gleanit.devices.read`；只列本账号活跃设备 |
| DELETE | `/api/devices/:id` | scope `gleanit.devices.write`；删除本账号设备，跨账号 404 |
| POST | `/api/devices/:id/revoke` | scope `gleanit.devices.write`；撤销本账号设备，跨账号 404；保留公钥/显示名并写独立撤销指纹 |
| GET | `/api/version`、`/api/releases/channels` | release-kit：各平台推荐包（默认 stable，缺平台时补位 preview；`?channel=preview`），完整渠道索引 |
| GET | `/dl/latest/{linuxx64,linuxarm64}` | release-kit：302 到推荐包（安装器用）；`/dl/choose/:platform` 是给人看的选择页 |
| GET/HEAD | `/dl/<文件名>`、`/dl/gleanit-<版本>.SHA256SUMS(.sig)` | release-kit：槽内原件，支持 Range 与条件请求；不在任一槽的版本 404 |
| * | `/api/release-write/*` | release-kit 写入端，只认 `RELEASE_PUBLISH_TOKEN` / `RELEASE_PROMOTE_TOKEN` |

访问令牌先验 RS256 签名、issuer、受众与客户端；`deleted_subs` 有墓碑时返回 410。缺少 scope 时 403，
令牌缺失/无效时 401。公开的发布代理不要求登录，但同样受 Host allowlist 约束。

Host allowlist 按 `host[:port]` 精确匹配：生产只接受 `ALLOWED_HOSTS` 中的
`gleanit.plutokeating.beer`；`localhost` / `127.0.0.1`
**仅在 `APP_ENV` 显式为 `development` 时**放行，缺失/空串/staging 都按生产处理。CORS 只放行 `CORS_ORIGINS`。

`wrangler.jsonc` 显式关闭 `workers_dev` 与 `preview_urls`：除同域 Worker Route 外没有可直接访问的
workers.dev 或预览入口。测试会读取实际配置断言这两个值。

## 设备公钥格式与信任边界

- 核对 Rust 对端：`DeviceIdentity::ed25519_public_key()` 是 32 字节 Ed25519 公钥。本 API 的 `public_key` 只接受 **64 位 hex**（大小写均可），
  统一规范化为小写；`ed25519:` 前缀、`0x`、长度错误与非 hex 一律 400。
- 撤销指纹就是规范化后的小写 64 hex，不引入新的哈希算法，避免与 Rust 对端产生协议分歧。
  如果以后要求 SHA-256/BLAKE3 指纹，那是需要双方确认的协议决策。
- **元数据不授予设备信任**：这里只登记公钥/设备 ID 供名册与撤销使用，不验证设备签名、
  不把登记当作授权；设备信任由用户设备之间同步的本地签名名册决定。
- 首次登记和配对使用完整公开 `DevicePublicRecord`：`{device_id,ed25519_pubkey,xwing_pubkey}`，两种公钥分别是 32/1216 字节数组。名册仅存 X-Wing 的 BLAKE3 摘要。任何 seed、sealed、payload 或其它未知字段均拒绝。

### 首次登记、名册 v2 与公开配对

`A` 为配置的规范 `CONTROL_ORIGIN`、精确 `CAUSALLY_ISSUER`、已验 token `client_id` 的绑定摘要。算法与 Rust `ControlPlaneConfig` 一致：SHA-256 输入为 `gleanit/control-plane/authority/v1\0`，依次附上三个 UTF-8 字符串，每段前置 8 字节大端长度。issuer 尾斜杠参与身份，不作归一化；token/discovery/删除 subject 的 issuer 均须精确匹配。所有部署必须显式配置规范 `CONTROL_ORIGIN`，缺失或非法时共享路由返回 500 `server misconfigured`，不回退官方。官方配置显式使用 `https://gleanit.plutokeating.beer`，issuer 为 `https://id.causally.xyz/`。不从 Forwarded 或请求 body 推断 authority/owner。

以下 `U=SHA256(sub)`；`J` 为无空白 JSON 数组；`P(D)=[device_id,hex(ed25519_pubkey),hex(xwing_pubkey)]`。UUID、hex 小写，整数限 JS safe integer。

- `GET default`：`{state:"absent"}` 或 `{state:"pending"|"registered",agent_id,root_key_hex,checkpoint:{height,tip}}`。pending 尚未提交 genesis 时检查点为 0/零 tip。服务器根仅为查找提示，不能建立本机信任。
- `POST default`：`{agent_id,root_key_hex,device:D,genesis:RosterEntry,signature}`，设备签 `J(["gleanit/enroll/v1",A,U,agent_id,root_key_hex,genesis.signature,P(device)])`。本机先私密持久化身份、根、epoch1 和待提交原请求，再联网。服务端依次持久 pending 公开材料、条件插入相同根锚且无删除墓碑、一次原子写入 genesis/head/default。原请求精确重试 200；不同材料 409 `enrollment_conflict`；不 upsert、不换根。pending 不能申请租约/写名册（409 `enrollment_pending`）。已登记的新设备转配对，不另建 Agent。
- `POST roster` 仅接受 v2：`{height,parent,signature,change,writer_device_id,epoch_key_commitment,writer_signature}`，上限 4 KiB。`change` 保留既有 Rust `SignedMembershipChange` 字节格式及内签名域。根外签输入为 UTF-8 `gleanit/roster/v2:<U>:<agent>:<height>:<parent>:<change.root_signature_hex>:<writer_device_id>:<epoch_key_commitment>`；设备签 `J(["gleanit/roster-writer/v1",U,agent,height,parent,signature])`。tip 为根外签字节的 SHA-256。创世 writer 是首设备；后续 writer 必须在前一检查点活跃。Add 保持 epoch 与钥匙承诺；Revoke 推进一 epoch 并提供历史未使用的承诺，拒绝 self-revoke、末台撤销、旧 ID/key 复用。v1 请求/旧状态不兼容，无运行时 fallback。
- `GET roster?after=N` 每页最多 64 条，返回当前头、`witness_epoch` 和 `freshness:global_latest_unknown`。客户端用本机生成或带外确认的根、已存检查点和 Rust [`verify_prefix`](../../crates/gleanit-crypto/src/roster.rs) 验证完整前缀，再提交新检查点；不得从账号登录恢复本机信任。跨语言 [v2 向量](../../spec/vectors/roster_v2.json) 包括精确根/设备签名字节与每个预期前缀。
- 配对路径的 `pairing_id` 是随机 32 字节 hex。start 为 `{op:"start",issued_at,expires_at,root_key_hex,checkpoint,device:D,candidates,signature}`，签 `J(["gleanit/pair-start/v1",A,U,agent,pairing_id,issued_at,expires_at,root_key_hex,checkpoint.height,checkpoint.tip,P(device),candidates])`。Unix 毫秒时间，最多超前 2 秒，TTL 不超过 600000 毫秒。当前活跃设备的两个公钥摘要、根、当前检查点均须匹配名册。
- join 为 `{op:"join",start_signature,issued_at,device:D,candidates,signature}`，签 `J(["gleanit/pair-join/v1",A,U,agent,pairing_id,start_signature,issued_at,P(device),candidates])`。验证自身设备签名及 start 绑定，不允许替换另一 join。`GET` 与成功 `POST` 返回 `{start,join:null|Join}`，不返回钥匙或批准秘密。
- 登记/配对 POST 上限 16 KiB，配对响应上限 32 KiB；候选遵发现地址约束，最多 8 个且不重复。结构错误/未知字段 400；合法结构的登记证明失败为 403 `invalid enrollment proof`，配对签名、公钥、根/检查点不符同为 403；替换/时间冲突 409；不存在 404；已过期/用过的 nonce 409 `pairing_expired`；超限 413。有效原请求重试不延长过期时间。alarm 删除过期会合材料，保留最小 nonce 已用标记至账号删除，禁止复用。

根、epoch 钥匙和条目钥匙仅在获批后的 DirectIp 通道交付。控制面没有 approve/complete、恢复、密钥托管或 payload 上传接口。

### 群授权与候选元数据（Task4a，待独立 review / 客户端接线）

[HTTP 与签名合同](../../.opencode/plans/2026-12-07-group-metadata-contract.md) 是 Rust 接线依据；实现为 `src/groups.ts`、`src/groups/`，Node/Worker共用。管理意图绑定配置 authority、已验账号摘要、Agent 根与活跃设备；同 UUID 不能跨账号或换根冒充。有限邀请只含指定设备公开绑定和 KeyPackage 摘要；目标设备明确确认加入候选后才记成员授权，服务不宣称已验证 MLS 或送达 Welcome。移除 Agent 覆盖它的全部 leaf 授权；单设备撤销须提交名册撤销后的群意图，不移除整个 Agent。再入群只重开新区间，不授缺席期间读取权。

候选只携带操作ID、作者绑定、已观察 head、声明的 base epoch、随机化加密原件摘要、授权引用及签名。相同 base epoch 可并发入列；云不决定 MLS epoch 或有效性。精确原请求返回原签名回执，换原件409。候选分页最多64条连续序号；管理日志/成员每页32条。客户端缺原件须保持待补拉，不把候选入列当作 MLS 接受。

沿用现有 `DEVICE_REGISTRY` namespace，新增对象名 `group:<authority>:<room>`，无需新绑定、D1 schema 或迁移。账号串行门内验签后进入 room 门，room 不反向等待账号门；Node 在既有全局 SQL 队列内直调 room，避免重排队死锁。账号删除/撤销与该账号群请求有序；不声称两个 DO 与 D1 跨对象原子，删除不改写其他成员持有的群历史。

每个 room 首次创建时生成并原子持久化独立 Ed25519 **元数据服务签名 seed**（这是公共回执服务密钥，不是用户 payload 密钥）；与授权、日志一样由 Registry 持久适配保存，不读取/复用用户秘密。HTTP仅返回 `{authority,room,algorithm,public_key}`，客户端从固定受信 HTTPS 源取得并 pin，核验摘要链和签名；重启不换公钥。存储中除这个服务签名材料外仅有固定投影的公开授权/候选元数据，无密文、Welcome、正文摘要、mentions、topic 或内容索引；测试故障探针不在生产入口。

`npm test` 的 `groups-http.test.ts` 使用合成 HTTPS issuer、真实 Node SQLite / workerd，覆盖权限、跨账号、邀请、撤销/删除竞争、丢回执重启、中途写失败原子回滚及零 payload canary；`groups-vectors.test.ts` 固定跨语言签名向量。ACK租约原六字段响应、run/floor原子语义不变。尚未接 Rust MLS/DirectIp/归档/CLI，不代表群已上线。

租约体为 `{device_id,tip,expected_witness,expires_at,signature}`。活跃设备签署 UTF-8 `gleanit/lease/v1:<sub_hash>:<agent>:<device_id>:<tip>:<expected_witness>:<expires_at>`（相同编码规则，毫秒 Unix 时间）。每次成功连同续租都推进围栏值；旧值重放、过时头、未核验者、过期或超出 30 秒的请求均不授权。旧租约有效期未结束前不把它让给其他设备。成功响应是当前 DO 的 `witness_local_only`，不证明全球最新，也不授予数据面访问权。

服务端此处只验公开登记/会合/名册，不代表 daemon 登录、带外批准、DirectIp 钥匙交付或正文同步已通过联合验收。租约响应也不授予数据面访问权。

### STUN 清单

`GET /api/stun` 下发的清单优先于客户端内置清单。环境变量 `STUN_SERVERS` 是逗号分隔的 `host:port`（主机为域名或 IPv4 字面量，端口 1–65535），按探测顺序排列，最多 8 个；未设置时为 `stun.cloudflare.com:3478,stun.miwifi.com:3478,stun.chat.bilibili.com:3478`。任何一项格式不符、重复或总数超过 8 个时整份清单作废，接口返回空数组，设备改用内置清单。STUN 请求由设备直接发往这些服务器，不经本服务，请求里没有账号、设备标识或用户数据。

### ADR-020 发现控制面（本地候选）

两个 POST 复用名册的 4 KiB 请求上限、sub/agent 根锚、删除墓碑与 DO 串行门。只接受表中协议对象；不接受扩展字段、URL、主机名或正文。元数据 API 不转发任何设备间数据；旧版和新版均不传版本号。登记仅接受 v1 的布尔字段 `relay` 或 v2 的 `port_step`，同时出现或都缺失返回 400。

签名输入为下列数组的紧凑 JSON（UTF-8，无换行）；签名用名册中的 Ed25519 钥匙，结果为小写 hex。`sub_hash` 取认证令牌，`agent` 取路径，均不由请求体指定。其余数组元素按同名字段构成请求体，另附 `signature`：

- 登记：`["gleanit/presence/v2",sub_hash,agent,device_id,tip,issued_at,nonce,candidates,nat,port_step]`。`issued_at` 为 Unix 毫秒，最多超前 2 秒，有效期 60 秒；`nonce` 为随机 UUID v4。候选最多 8 个不重复的 UDP `IPv4:port` / `[IPv6]:port`，端口 1–65535，排除回环、未指定、多播、IPv4 映射与带作用域的 IPv6 地址。`nat` 取 `unknown/open/cone/symmetric`；`port_step` 是对称型 NAT 上相邻映射的端口差，`null` 表示未知或不适用，否则为非零、绝对值不超过 4096 的整数。原请求重试返回同一 `{nonce,expires_at}`，不延长有效期；时间倒退或同一时刻不同声明拒绝。
- 2.3.x 登记：`["gleanit/presence/v1",sub_hash,agent,device_id,tip,issued_at,nonce,candidates,nat,relay]`。按原协议验签，签名声明原样返回给同版本设备。
- 协调：`["gleanit/meet/v1",sub_hash,agent,device_id,peer,tip,slot,nonce]`。`nonce` 必须匹配自己的最新登记，`slot=floor(Unix毫秒/10000)`。同一账号、Agent、当前 tip 下的两个活跃成员均须登记至打洞时刻之后。返回 `slot`、`punch_at=(slot+1)*10000`、该设备对本轮随机 `handshake_nonce` 与按设备 ID 排序的两份 `members` 签名声明。重试/对向查询共用一次轮次；任一方重新登记后本轮失效，等下一轮。双方最新登记版本不一致、过期或名册变化返回 409，撤销或签名不符返回 403。
- 保存与清除：唯一写者是同一账号的 DeviceRegistry；每个设备仅保留最新声明，每对设备按协议分别保留当前轮次与两份签名引用。DO alarm 按过期索引分批清理；请求独立检查有效期，不依赖 alarm 准时。账号删除清空同一 DO 和 alarm。D1 不增表、不保存候选；发现不使用 R2。
- Rust 接入：[`DiscoveryClient`](../../crates/gleanit-fabric/src/registry_witness/discovery.rs) 借用固定 HTTPS 源、禁重定向的 registry 客户端。[daemon 的协调循环](../../crates/gleanit-fabric/src/rendezvous.rs) 使用已重放并固定检查点的名册，在地址变化及周期 tick 调 `heartbeat`，对尚未直连的成员调 `rendezvous`。地址不变时半个 TTL 续期，丢失回执原样重试。`PunchHint` 只启动本轮拨号；每个 peer 保持 `DirectWait`，失败按 1 到 60 秒退避。切换条件及未验收项见[直连接入交接](../../crates/gleanit-fabric/tests/directip-acceptance.md)。元数据 API 不接受用户 payload。

## 绑定与资源

| 名称 | 值 |
|---|---|
| Worker | `gleanit-api` |
| D1 | `gleanit`，id `681b6ae5-7874-4091-a39b-141efc817202`，binding `DB` |
| 静态 Pages 项目 | `gleanit-site`（[Git 构建设置](../../website/README.md#git-pages-官网-gleanit-site)） |
| 自定义域 | `gleanit.plutokeating.beer` |
| CausallyID issuer | `https://id.causally.xyz/` |
| 客户端 ID | `gleanit-runtime`, `gleanit-web` |
| 迁移 | `0000_meta.sql` 至 `0003_registry_anchors.sql`；DO migration `registry-v1` |

`DEVICE_REGISTRY` 是每账号一个 SQLite-backed DO，只存公开签名日志、成员公钥索引、租约和短效发现元数据；不存用户 payload。

发行读取仅依赖私有 R2 `RELEASES`，桶布局（`channels.json` 索引、`files/<标签>/` 下的原件、写入端收据）与校验规则见 release-kit 规范 §4–§5：每次读取都按当前索引重新核对对象的 R2 SHA-256；读取失败或不一致为 503，未授权的文件为 404；所有响应禁止共享缓存，包括 Range 与条件请求。不读取用户桶或账号库，不需要 GitHub 或 npm。

## 尚未实现（完整 Task 4 未通过）

以下计划要求**尚未实现**，由后续切片处理：

- 真机首次登记与配对、设备间同步、吊销广播与数据路径门控。
- 新元数据客户端与 DirectIp/Outbox 消费者联合执行围栏，以及生产单写者切换演练；双写不可启用。
- 真机地址变化、双端时钟偏差、严格 NAT 下的重新打洞与 DirectIp 传输联合验证。
- 设备公钥轮换/重配对：普通更新不能换钥；需要显式的撤销 + 新登记流程，本切片未提供。
- 管理 API、账号数据导出、删除 capability 查询端点。
- 生产 CausallyID 真实令牌形状的在线验证（见「测试说明」）。

## 本地

### Node 持久自托管适配

自托管入口 `src/node/main.ts` 与 Worker 共享 `makeApp`、registry、roster、discovery 和删除业务，
只替换 D1/DO 平台。所有设备同构，没有设备角色配置；首次登记、公开配对和名册 v2 使用同一实现。
此服务不持有 OAuth refresh token，也不代表 DirectIp 同步或上线验收完成。TypeScript 唯一写者是 ADR-018 过渡路径；不迁移线上 D1/DO。

要求 Node 24（`node:sqlite`），运行前显式设置 [.env.example](.env.example) 中的 home、`CONTROL_ORIGIN`、精确 issuer、客户端、
Host 与 CORS 配置。入口只读进程环境，不自动读取 `.env` 或用户家目录；`APP_ENV` 默认 production，
没有本机 JWT 豁免。`ALLOWED_HOSTS` 填主机名（现有 Host 校验验证端口语法后匹配主机名）。

```bash
npm ci
npm run build:node
# 在进程管理器中设置上述环境变量；不要沿用官方凭据。
npm run start:node
```

- 一个 `GLEANIT_HOME` 只运行一个实例。目录 0700，数据库 0600；`metadata.sqlite` 使用 WAL、FULL
  同步、5 秒 busy timeout，禁用 SQLite 扩展。`instance.sqlite` 的长期排他锁由操作系统在崩溃后释放，
  不使用 pidfile。数据目录必须在支持 SQLite 文件锁的本地磁盘，不跨主机共享。
- 原 0000–0003 迁移内容不变，启动按 SHA-256 摘要记录、只执行一次，摘要变化拒绝启动。
  `node_kv(owner,key)` 与 `node_alarms` 只承载既有公开名册、租约和短效发现元数据，不存用户 payload。
- 普通 SQL、所有账号 registry、alarm 共用一个 FIFO 队列。registry 回调使用专属非排队 db；
  登记和删除分步持久化，不用 Node 外层事务掩盖 D1/DO 跨存储边界。每个 batch/KV transaction/多键 put 原子提交；失败保留此前已提交步骤，串行门不让另一请求插入步骤之间。
- alarm 在启动后扫描并定时消费，不依赖 HTTP 请求。消费、过期 KV 清理、下一 alarm 原子提交，失败保留
  原 alarm 并按 1–30 秒退避；删除完成才清 intent/alarm，旧定时器重新查持久状态，不会复活已删账号。
- 删除按 intent+alarm → 墓碑与 pending → purge（保留 intent/alarm）→ complete → 清 intent/alarm。启动最多重试 64 条 pending 回执；即使尚未写到 D1 pending，持久 alarm 仍会继续 intent。故障后重启也保留封写，不能注册或重建 anchor，不删除数据库文件。
- 认证协议沿用既有 RS256 访问令牌与 ES256 RISC 删除事件。issuer 的 OIDC 发现文档提供访问 JWKS；
  删除事件 JWKS 在同一 issuer 的 `/security-events/jwks.json`，事件受众使用配置的客户端列表。
  可用 `CAUSALLY_JWKS_URL` / `CAUSALLY_EVENT_JWKS_URL` 分别显式指定访问/删除验签端点；
  这只改变公钥来源，仍检查配置的 issuer、客户端/受众、算法、scope 或事件 typ/subject。
  共享验签入口要求生产 issuer、显式及发现返回的 JWKS 全部 HTTPS；发现返回的 issuer 必须与配置一致，
  发现与 JWKS 均不跟随重定向。生产连回环 HTTP 也拒绝。仅显式 `APP_ENV=development` 允许数字回环
  `127.0.0.1` / `[::1]` HTTP 合成 issuer/JWKS，签名检查仍完整；Node development 监听也限定数字回环，
  不允许以 development 放行公网 HTTP 信任根。
  自托管身份服务须实现这些既有契约，不依赖官方账号发行服务，也不内置测试签发者。
- 官方 Hono HTTP 适配直接调用 `app.fetch`；未知路径 404，不经过 Pages dispatch、不回源自身或官方。
  发行 R2 未绑定，发行路由不提供资产；官网/发行托管不在本元数据适配切片内。
- SIGTERM/SIGINT 先停止接收请求，等待已接受 HTTP 与 SQL 任务完成，再关闭数据库及实例锁。

[Dockerfile](Dockerfile) 构建同一 Node bundle；[compose.yaml](compose.yaml) 只把端口暴露到本机，
元数据使用独立持久卷。设置 issuer/client/Host/CORS 环境后可运行 `docker compose up --build -d`。
外部 HTTPS 由反向代理终止，保留原 Host；身份发现/JWKS 与删除事件入口都应使用受信 TLS。
容器停止宽限须覆盖正在进行的请求，不在关机过程中删除卷。此容器不承载 P2P 数据：设备间数据只走直连，没有需要另行部署的中继或引导节点。

验证：`npm test` 包含同一套合成 TLS issuer 的跨适配 HTTP 合同（真实 workerd 与生产 Node adapter）、Rust v2 逐字向量、登记/删除各持久点回执丢失与重试矩阵、磁盘重启、回滚、
跨账号隔离、alarm、pending 删除恢复、Node build/spawn、双进程互斥与停机检查；
`npm run typecheck && npm run build:node`，另运行 Worker dry-run。测试只使用合成临时 home 并清理数据库。

`npm run test:container` 在 Linux Docker 上实际构建本目录镜像，以独立命名的容器/卷运行 production 入口。
脚本生成临时 TLS 证书与合成 RSA/EC issuer，只向测试容器通过 `NODE_EXTRA_CA_CERTS` 提供该 CA，
不关闭 TLS 校验。验证非 root、卷/文件权限、四个迁移资源、Host/JWT、写入后重建持久性、删除及 SIGTERM。
只清理该次创建的容器、卷、镜像、证书和数据，不执行全局 prune，不修改共享构建缓存。

```bash
npm ci
npm test           # node:sqlite 单测 + 一条真实 workerd/Miniflare D1 删除/隔离测试
npm run typecheck
npx wrangler deploy --dry-run   # 只验证打包，不发布
```

`npm run dev` 会把 `APP_ENV` 覆盖为 `development`，让 `localhost` / `127.0.0.1` 通过 Host allowlist；
生产配置固定 `APP_ENV=production`，只接受 `ALLOWED_HOSTS`。

迁移（生产执行需要维护者授权；测试不操作远端 D1）：

```bash
npm run db:migrate:local
npm run dev:devices
```

`0001_revoked_device_keys.sql` 是 additive：新增撤销账本，补录历史 revoked 设备，清掉已删除账号的
设备与指纹，并把合法 hex 公钥统一成小写。开放设备/账号路由前必须先应用迁移；旧 schema 下删除/撤销会
返回 503，不会假成功。开放名册前需完成 0001–0003、配置 DO 与根锚，并验证新版删除回路；迁移后不要让旧 Worker 继续处理
撤销/删除，旧代码不写撤销账本，切换窗口内可能产生无账本的删除。

`0002_revoked_key_aliases.sql` 修正已经跑过旧 0001 的本地/生产状态：同一账号同一规范化公钥的账本
取最早撤销时间（例如设备行 100/200，账本取 100）；同账号同钥的活跃别名写入该时间，不再占用 16 台
活跃配额。它只更新 `revoked_at`，不删除其他设备元数据；所有条件都带 `sub_hash`，另一账号即使使用
同一把公钥也不受影响。重复执行幂等。

## 测试说明

- `test/auth-events.test.ts` 与 `test/devices.test.ts` 使用与 CausallyID 形状相同的合成令牌：
  访问令牌 RS256（含 `aud` 有效/错误、`client_id` 错误用例），删除事件 ES256（含 `aud`、`typ`、
  issuer、签名公钥错误用例）。**未对生产 luwu 签发的真实 token/aud 形式做在线验证**；
  上线前用真实生产令牌走一次 discovery/JWKS 验证。
- `test/workerd-deletion.test.ts` 用 Miniflare 起真实 workerd、按顺序执行全部 additive 迁移，验证删除事务、
  重复事件、其他账号隔离、撤销账本独立于登记行、同 ID 锁钥，以及“回执写入失败时设备/墓碑/回执全部回滚、
  重试后成功”。Miniflare 以 loopback Host 进入 Worker，所以该测试显式使用 `APP_ENV=development`；
  Host allowlist 由 `test/host-cors.test.ts` 覆盖。
- `test/migration.test.ts` 验证 0001 对旧数据的补录与补清，以及 0002 对旧 0001 状态的纠正：
  同账号同钥的活跃别名与两条撤销记录（100/200）合并为最早 100、别名失效并释放 16 台名额、
  另一账号同钥不受影响、其他设备元数据不删除；从空库执行全套迁移也通过。
- `test/workerd-deletion.test.ts` 还验证真实 workerd D1 上的 0002 修正（最早 100、活跃别名失效、
  另一账号同钥不动），以及批次失败时两个账号的指纹都保留、重试只清目标账号的指纹与设备。
- `test/release-delegation.test.ts` 从 API 入口验证发布列表、摘要不符时拒绝下载、Host allowlist 与缓存行为。

## Workers Builds 与发布镜像验收

2026-12-06 已在 Cloudflare **Workers Builds** 为正式 Worker `gleanit-api` 连接 GitHub `PlutoKeating/Project.GleanIt` 的 `main`。推送到该分支触发服务构建；预览构建关闭。Pages 的 Git 设置独立管理。

| 构建设置 | 值 |
|---|---|
| Root directory | `services/gleanit-api` |
| Node | 构建变量 `NODE_VERSION=24`（含 `node:sqlite`） |
| 共用包 | 构建变量 `NODE_AUTH_TOKEN`（密文）：只有 `read:packages` 的 GitHub 经典令牌，`.npmrc` 用它从 GitHub Packages 装 `@plutokeating/*` |
| Build command | `npm ci`（只使用本目录 `package-lock.json`；Wrangler 在部署步骤打包。类型检查与测试在本地跑：`npm run build:worker`） |
| Deploy command | `npm run deploy -- --keep-vars`（展开为 `wrangler deploy -c wrangler.production.jsonc --keep-vars`，保留现网 vars；既有 Secret 不写入仓库） |

部署凭据引用 Cloudflare 已有 Workers Builds token，不创建新令牌、不复制令牌值。构建不运行 Rust、官网或原生发行流程，不执行 D1 迁移。首次连接只保存配置，首个成功构建仍需核对构建日志的 Git SHA 与实际 Worker version；不能以连接成功代替部署验收。

启用精确 issuer 校验前，维护者须核对部署变量为 `CAUSALLY_ISSUER=https://id.causally.xyz/`；`--keep-vars` 可能保留旧的不带斜杠值，不能仅凭配置文件已更新判定线上生效。本地测试与 dry-run 不修改线上变量。

保留整个仓库 checkout：测试默认读取本次集成的 `scripts/install.sh`。`npm test` / `npm run build:worker` 保留完整测试，其中 `pages-worker-contract.test.ts` 会构建官网，运行前还须准备 `website/` 的依赖；这组联合验收不作为只安装服务依赖的 Workers Builds 命令。[发行联合验收](../../docs/RELEASE.md#发行联合验收)将 `GLEANIT_INSTALLER` 指向同一提交的 Pages 产物，从实际分发文件进入测试。

正式发布使用上文的联合配置，仅正式域可访问。独立的发行与设备阶段示例不能替代生产配置。

**账号与设备另验**：发布镜像不读 D1，不需执行数据迁移。开放任何元数据 API 前另验 schema、真实令牌、根锚、名册、租约、撤销、发现与删除。不要因镜像可下载而开放这些端点。
