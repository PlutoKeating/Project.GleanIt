# Ingress ACK 元数据合同 v1

Task1 服务合同；不代表端侧 Inbox、manifest 安装或平台 ACK 已接线。

## 路径与边界

- `GET /api/agents/:agent/ingress/:source`：读取当前运行、恢复下限及最新授权引用。
- `POST /api/agents/:agent/ingress/:source`：发布签名检查点，200 返回精确持久回执。
- `GET /api/agents/:agent/ingress/:source?run_id=R&seq=S`：精确读回历史回执；未知为 404，不能用更高水位代替。
- GET 要求 `gleanit.devices.read`，POST 要求 `gleanit.devices.write`。沿用 JWT、账号删除门、根锚；source 是本机生成并持久保存的随机 32 字节小写 hex，不是平台身份或内容摘要。
- POST 最大 4096 字节；递归重复键（含转义/NFC 等价）、未知字段、注释、尾逗号拒绝。无 raw/cursor/nonce/凭据/manifest 内容字段。query 只允许上面的精确读回参数，不能提供 authority/owner。
- `A` 使用现有 authorityBinding（规范 CONTROL_ORIGIN、精确 issuer、已验 client_id）；`U=SHA256(sub)`。不取 Forwarded/body 的身份。

## DTO 与签名

整数均为非负 JS safe integer；run_id、witness_epoch、seq 必须大于零。UUID/hex 全小写。

```ts
type CheckpointRef = { run_id: number; seq: number; commitment: string }; // 32 字节 hex
type Publish = {
  device_id: string; tip: string; run_id: number; witness_epoch: number;
  seq: number; commitment: string; inherits: CheckpointRef | null; signature: string;
};
type Receipt = {
  authority: string; owner: string; agent_id: string; source_id: string;
  publication: Publish; accepted_at: number; // Unix 毫秒，首次接受后固定
};
type State = {
  run_id: number | null;
  lease: { device_id: string; witness_epoch: number; expires_at: number; run_id: number } | null;
  lease_active: boolean;
  floor: CheckpointRef | null;
  latest: CheckpointRef | null;
};
```

设备 Ed25519 签名输入为下列数组的 UTF-8 紧凑 JSON，无换行：

```text
["gleanit/ingress/v1",A,U,agent,source,device_id,tip,run_id,witness_epoch,seq,commitment,I]
I = null 或 [inherits.run_id,inherits.seq,inherits.commitment]
```

签名 64 字节 hex。每字段均参与签名；JSON 对象键顺序不参与。commitment 必须由端侧对持久化随机 nonce 的完整签名检查点构造；服务不接收 nonce 或清单，不能验证端侧是否真的安装，签署者对此负责。

## 运行、恢复和回执

lease 请求格式/签名及响应保持既有合同；POST lease 响应严格只有 `witness_at/device_id/tip/witness_epoch/expires_at/freshness` 六个字段。`run_id` 仅在 lease 内部持久化，新 ingress 客户端从 GET ingress 的 `State.run_id` / `State.lease.run_id` 读取，不改变现有 RegistryWitness 消费合同。首次获租、新 holder 或过期后再获租创建运行，其 ID 等于此次新 witness_epoch。同一 holder 在租约未过期时续租只增加 witness_epoch，run_id 不变。

所有源在切代时将 `latest ?? floor` 封为新 floor，清 latest，并与新 lease 一次原子 put。未发布承接检查点的 B 不会清除 A 下限，C 继续继承 A。新的发布必须逐字段声明 `inherits == floor`；仅在本机已完整安装并确认覆盖该引用后才可签署。floor 在本运行内固定；新运行已有承接发布时，下次切代才用该 latest 替代旧 floor。

首次接受必须是当前未过期 lease holder、当前 witness_epoch/run_id/tip、当前活跃名册设备的有效签名。同运行 seq 严格增长（允许跳号）；同序不同请求 409，未知较小序 409。精确重试已有请求返回原 Receipt，不推高水位，不新授权；检查当前活跃设备与签名后，可读回旧 fence 已接受回执。撤销设备不可 POST 重试，获 read scope 的同账号设备仍可 GET 历史回执。

回执以 `(agent,source,run_id,seq)` 寻址，保留至账号删除。GET state 不存在 source 时返回当前 lease 加空 floor/latest，不写存储。不同 authority 不能读写已绑定 source。所有成功响应 `Cache-Control:no-store`。

HTTP：400 非法地址/query/JSON/DTO；401 JWT/client_id；403 scope、根锚、authority 或活跃设备签名；404 未知精确回执；409 stale lease/tip、序号冲突或继承不符；410 账号删除；413 body 超限；500 authority 配置非法；503 存储失败。异常响应不含原请求字节。

## 客户端义务（Task3）

先落盘原件与不可变 ACK 操作；拿到并核对精确 Receipt 后才 ACK 该操作固定范围。读取更大 seq 不够。续租后新发布重签新 witness；回执未知只原样重试/精确查询。切代后的旧在途 ACK 只能覆盖已封定下限；服务无法撤回平台已收到的网络请求。来源 I/O 恢复与业务 outbox 对账分开，不由此合同宣称副作用恰好一次。

## 固定合成签名向量

`A=cd` 重复 32 字节，`U=1533c47b92280ff93511a544bb31e9a639697664d40f79d316d0dc4f29a92507`，
agent=`2a2a2a2a-2a2a-2a2a-2a2a-2a2a2a2a2a2a`，source=`a1` 重复 32 字节，
device=`01010101-0101-0101-0101-010101010101`，tip=`12` 重复 32 字节，
run_id=7，witness_epoch=9，seq=11，commitment=`ab` 重复 32 字节，inherits=`{run_id:3,seq:5,commitment:bc重复32字节}`。

公钥：`2cca28d29b8b059e2b7d6e26d7a31ed5169a5394c9791c57cc6c252ebe32cb31`。
签名：`1c402e293fe2a610a0e8e0a4295ca6ee959fb93337a29c4e4dbc0ef61f820218f54e94e71cd6dba9928f6e4526d40bb07e82dc2b3ed62d8bd0134d4ac3b62107`。

仅合成签名向量，不是可发布的活租约。`test/ingress-contract.test.ts` 固定验证该字节投影；实际验证结果见 `2026-12-07-ingress-metadata-report.md`。
