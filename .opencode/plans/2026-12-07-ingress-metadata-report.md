# Task1 ACK 元数据交接

## 结果与接口

共享元数据实现及本地验证通过；独立 review 由主会话安排，尚未完成，不勾选整个 Task1。

合同：[`2026-12-07-ingress-metadata-contract.md`](2026-12-07-ingress-metadata-contract.md)。
服务端类型、签名投影位于 `services/gleanit-api/src/ingress.ts`。

- GET/POST `/api/agents/:agent/ingress/:source`，GET `?run_id=R&seq=S` 精确回执。
- 现有 authority、owner、scope、活跃设备签名及 4 KiB 严格 JSON；source 只收随机 opaque hex。
- lease 内部新增 run_id，POST lease 响应保持原六字段；ingress GET 提供 run_id。未过期同 holder 续租保留 run_id。切代与所有源的 `floor=latest??floor`、清 latest 在同一个 `store.put` 原子提交。
- 当前 lease/tip/fence 校验、同运行单调序、同序不同请求拒绝；原请求精确重试返回最初回执。历史回执不生成新的授权。
- A→未恢复 B→C 保留 A 下限。新发布必须签署精确 inherits 引用；云不替代端侧完整性验证。
- 请求解析失败无持久化；错误不包含原请求；删除与 ingress 使用同一个 Registry 串行门。

## 本任务 Owned diff

在主会话已有未提交改动之上增量修改，未回滚/覆盖其他改动，未 commit/stage/push：

1. `services/gleanit-api/src/app.ts`：导入 ingressRoute，注册两个路由。
2. `services/gleanit-api/src/registry.ts`：复用 IngressLease；门内转发 ingress；lease 与封定 floor 同一 put。
3. `services/gleanit-api/src/ingress.ts`：新增 DTO、签名域、严格边界、读回/发布及封定函数。
4. `services/gleanit-api/README.md`：仅新增一行 ingress 路由说明。
5. `services/gleanit-api/test/ingress-contract.test.ts`：双适配共享状态机合同及固定签名向量。
6. `services/gleanit-api/test/ingress-http.test.ts`：生产 Node/Worker 入口的 HTTP、JWT、scope、authority、字节限制、重启合同。
7. `services/gleanit-api/test/ingress-restart.test.ts`：真实 SQLite 第二行写失败回滚及重新打开持久状态。
8. `services/gleanit-api/test/helpers/ingress-contract.ts`：合成签名、三设备及故障矩阵。
9. `services/gleanit-api/test/helpers/ingress-worker.ts`：真实 workerd DO 测试入口；不加入生产。
10. 本目录 `2026-12-07-ingress-metadata-contract.md`、本文。

Rust、group 服务、依赖与正式配置未改。构建输出 `services/gleanit-api/dist/node/main.mjs` 为既有 ignored 产物。其他 git 脏改动均来自交接前/并行主任务，不在本任务处理范围。

## 实际命令与结果

以下 npm 命令均在 `services/gleanit-api/` 执行：

| 命令 | 结果 / 退出码 |
|---|---|
| `npm test -- test/ingress-contract.test.ts`（实现前） | 20 个失败，缺 ingress GET 返回 404；exit 1 |
| `npm test -- test/ingress-contract.test.ts && npm run typecheck`（第一次实现后） | 15 通过 / 5 失败，测试夹具的撤销公钥摘要与 DO 异常边界需与生产一致；exit 1，typecheck 未执行 |
| 同上（夹具修正后） | 20/20 通过，typecheck 通过；exit 0 |
| `npm run typecheck && npm test -- test/ingress-contract.test.ts test/ingress-http.test.ts test/ingress-restart.test.ts` | typecheck 通过，26 通过 / 1 失败；Miniflare 5 忽略旧版 persist 参数，重启读取空 D1；exit 1 |
| `npm run typecheck && npm test && npm run build:node`（修正为实际 resourcePersistencePath 后） | **23 文件 / 233 测试全部通过，typecheck 和 Node bundle 成功；exit 0** |
| `git diff --check -- services/gleanit-api/src/app.ts services/gleanit-api/src/registry.ts services/gleanit-api/README.md` | 无 whitespace 错误；exit 0 |
| `git status --short -- services/gleanit-api ...` | 已核对任务新增/修改文件及原有脏改动；exit 0 |

233 = 原业务 205 + 本任务 28。真实 workerd 和 Node SQLite 均跑相同 10 项状态机测试；Node/Worker 生产入口各 3 项 HTTP/持久重启测试；另有真实 SQLite 中途回滚与固定跨语言签名向量各 1 项。

覆盖：当前 lease/device/tip/authority，旧代迟到发布，延迟低序，同序换摘要，确切重试和更高序后读回，续租不重置，三设备连续接任与明确承接，丢回执，写失败前后原子状态，真实持久重启，删除串行门竞争，撤销，递归重复键/隐藏材料零存储及错误日志 canary。

## 未接线与风险

- 未接客户端 Inbox、manifest 构造/安装、DirectIp 副本、不可变 ACK 操作或 Telegram/飞书/钉钉来源；全部属于 Task3。服务不能证明客户端实际持有完整原件，签名 inherits 是设备的声明。
- 未跑真实平台授权、生产、Rust/整仓发行验收；没有访问真实 home 或部署。HTTP 新增测试用合成回环 issuer，既有 production TLS 跨适配测试仍在 205 业务测试中保留并通过。
- 独立代码/合同 review 尚待主会话执行。合并前须让 Rust 消费者按合同实现，不独立推断签名顺序。
- ACK 回执保留到账号删除；来源头汇总存于一个元数据 KV，受部署已有 KV 单值大小约束。不增加清理/配额/大规模来源治理项目。

下一步：主会话独立 review 本 Owned diff 与合同，然后向 Task3 交付签名域、run_id 和精确回执消费约束。

## Review 修正：保持既有 lease 响应合同

主会话指出 `crates/gleanit-fabric/src/registry_witness.rs:131–140` 的 `Grant` 使用 `serde(deny_unknown_fields)`。已只读核对：新增响应字段 run_id 会令正式 claim 解码失败，前述 233 项 TS 测试未覆盖该字段集约束。

本次只修改原 Owned 的四个文件：

- `src/registry.ts`：lease 响应显式投影原有六字段，不 spread 内部 next；内部 run_id 及 lease/floor 原子 put 不变。
- `test/ingress-http.test.ts`：生产 Node/Worker HTTP 各新增一项，严格断言首次获租与续租响应的完整 keys 集合；断言 ingress GET 的顶层/lease run_id 仍可读取且续租不变，latest 不丢失。
- 本目录合同：明确 run_id 从 ingress GET 读取，不改变 RegistryWitness 接口。
- 本报告：记录跨模块缺口与修正证据。没有修改 Rust、controller、依赖或其他业务。

已执行 `npm test -- test/ingress-http.test.ts -t 'preserves exact Rust Grant'`：Node/Worker 均因多出的 run_id 红测，2 failed / 6 未选中，exit 1。实现修正后的首轮组合检查在新增测试 `Response.json():unknown` 的类型标注处退出 2，后续 test/build 未执行；已按现有测试惯例补明确类型。

修正后最终执行 `npm run typecheck && npm test && npm run build:node`：**23 文件 / 235 测试全通过（原业务 205 + ingress 30），typecheck 与 Node bundle 成功，exit 0**。`git diff --check` 与限定四文件的 `git status --short` 均 exit 0；文件保持未提交供主会话统一审查。

本次以双适配真实 HTTP 的精确字段断言锁住 Rust Grant 合同，没有声称实际启动 Rust claim。Owned diff 现冻结，交主会话独立 review；Inbox/来源 ACK 等未接线项不变。
