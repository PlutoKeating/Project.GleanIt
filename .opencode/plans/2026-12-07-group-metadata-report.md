# Task4a 共享群元数据实现交接

状态：本地实现与合成验收通过，**待独立 review**。未接 Rust/MLS/DirectIp/CLI，未部署，不称群上线。没有 spawn、commit、账号登录或读取真人秘密。

## 合同与实际入口

- 合同：`.opencode/plans/2026-12-07-group-metadata-contract.md`，先于实现落盘，已按实际响应补齐成员/历史字段。
- public基址：`/api/agents/:agent/groups/:room`；POST `intents`、`candidates`；GET `key`、`members`、`intents`、`candidates`、`invitations/:invite_id`。GET candidates支持 `after/authorization_ref` 分页或 `device/operation_id` 精确查询。GET须scope及有时限设备签名；POST上限4KiB且使用同一strict JSON边界与固定投影。
- 信任路径：固定HTTPS控制源 → 配置origin/issuer和已验client的authority → 账号门内固定owner/root/device → room签名公钥。客户端从受信源的key端点或有限邀请响应取得 `{authority,room,algorithm,public_key}`，核对A/room后pin；再验证服务回执、候选摘要、前后链头。自签回执不建立首次公钥信任。每room的服务Ed25519 seed由CSPRNG产生并私有持久化，仅用于元数据协调回执，与用户payload密钥无关，不返回HTTP。

## 修改文件（全部在 Owned）

- `services/gleanit-api/src/groups.ts`：公共HTTP入口、身份/设备签名验证、账号门内转发。
- `services/gleanit-api/src/groups/contract.ts`：固定DTO、严格白名单解析、固定签名/摘要投影。
- `services/gleanit-api/src/groups/room.ts`：room串行授权状态、有限邀请、成员区间、候选日志、原子多键回执与服务签名。
- `services/gleanit-api/src/app.ts`：群路由与既有scope接线。
- `services/gleanit-api/src/registry.ts`：仅增加群分派；ACK lease六字段/run/floor写入块未改。
- `services/gleanit-api/src/platform.ts`、`src/cloudflare.ts`、`src/node/platform.ts`：同一Registry namespace的room转发。Worker顺序为account DO→room DO，room不回调account；Node沿用全局SQL队列，已持队列时直调room，避免嵌套排队死锁。无D1/两个DO原子性声明。
- `services/gleanit-api/test/groups-http.test.ts`、`test/groups-vectors.test.ts`、`test/helpers/groups.ts`、`test/helpers/groups-worker.ts`：双适配合成HTTPS/public API、持久故障/重启与固定向量；Worker故障探针只在测试entrypoint。
- `services/gleanit-api/README.md`：仅新增群路由及边界。
- 本contract/report。

没有改schema、迁移、依赖、部署配置、其他Node文件或Rust；既有namespace可用，未发现需越Owned的平台接点。

## 行为与证据

- 同Agent第二设备须当前设备名册授权并显式增加leaf元数据；跨账号先有限邀请、指定目标确认候选再授权。相同Agent UUID错owner/root拒绝。邀请不授owner；普通member不能邀请/管理；owner/steward移除普通成员，revoke-steward移除托管成员、不隐式降级；自离群及末成员关闭。
- 移除Agent即时封全部leaf及旧邀请，成员区间按候选seq记录；再入群只恢复旧合法区间和新合法区间，不授缺席区间。单设备群撤销要求同Agent名册撤销证明，不踢整个Agent。
- 相同base epoch候选并发均入列，服务器不判MLS。精确重试返回同seq/签名，改任何签名投影冲突；分页64条连续日志及链头；未知操作404，不冒充MLS无效。
- 创建key/授权、授权变更与候选append分别用单个原子多键put。Node真实SQLite触发器在中途失败，Worker测试代理在真实DO transaction中间注入异常；均验证无半条状态/回执，重试可提交。真实适配重启保持同公钥、权限及原回执。
- public HTTP并发覆盖删除/append、名册撤销/append，并确认后续写入封住；同账号/群转发未死锁。隐藏payload、Welcome、mentions、KeyPackage字段、递归重复键/unknown canary均被拒，HTTP错误、账号与room持久存储、捕获日志无canary。公钥响应不含持久服务seed。

## 实际命令与结果

工作目录：`services/gleanit-api`。所有测试使用合成身份与临时home。

|命令|退出码|结果|
|---|---:|---|
|`npx vitest run test/groups-http.test.ts`（首次RED）|1|2/2失败，群create尚不存在404|
|同命令（扩展RED）|1|13失败/3通过，候选/邀请等404；日志`/tmp/opencode/groups-red.log`|
|同命令（首批GREEN）|0|16通过；随后持久/竞争矩阵24通过|
|`npx vitest run test/groups-http.test.ts -t 'exact self-leave retry'`（RED）|1|双适配2失败，离群重试403；随后补精确历史回执返回|
|`npx vitest run test/groups-http.test.ts -t 'acknowledged admission'`（RED）|1|双适配2失败，延后activate导致遗漏加入后候选；已改为admission_seq+1历史边界，当前权限仍须activate|
|`npm test`（最终全量）|0|25文件，267 tests通过 = 原235 + 新32；`/tmp/opencode/groups-final-tests.log`|
|`npm run typecheck`|0|TypeScript通过；首轮开发时出现解析器类型收窄及测试循环类型错误，已修复后复验|
|`npm run build:node`|0|生产Node bundle，366.3KB；未提交产物|
|`npx wrangler deploy -c wrangler.production.jsonc --dry-run`|0|Worker打包328.49KiB/gzip83.61KiB，原bindings；`/tmp/opencode/groups-worker-build.log`；未部署|
|`git diff --check`、Owned相关`git status -s`、`git check-ignore .../dist/node/main.mjs`、合同/报告/向量路径`test -f`|0|无空白错误；构建产物已忽略；未提交状态保留供父任务review|

固定签名向量独立按合同数组用公开RFC8032测试key计算，再固化到测试；实际服务签名另在双平台HTTP中用返回公钥验签，并验证错room/authority/摘要/seq不通过。

## 未接线与限制

1. 下游Rust须按合同实现固定编码/公钥pin/验签、持久原件与原请求、连续游标、MLS候选裁决及WAIT_MATERIAL；此处的activate只记录设备确认后的元数据授权，云无法核验MLS安装。
2. DirectIp KeyPackage/Welcome/原件/归档交换、同Agent新设备历史恢复、全部leaf Remove与epoch推进、CLI/UI和发行均未接线。
3. 名册撤销立即阻断该设备请求；客户端还须提交群 `revoke_device` 意图使其旧邀请失效并协调MLS Remove，不提供跨room自动fanout。账号删除不改写其他成员群历史；跨账号邀请在删除墓碑持久前的在途请求不保证瞬时撤回，两个DO与D1非原子事务。
4. 候选DTO只允许original_digest；服务无法从64hex判断其是否确实来自随机化加密原件，端侧必须遵守合同，不能拿正文摘要替代。历史区间精确单条查询会分页扫描本Agent旧区间，输出始终只有一条；未做容量/压测承诺。
5. 独立review、真实客户端/生产账号/正式部署未执行；无权以本合成验收代签。

工作区启动前已有大量父任务未提交改动，本次不回滚、不提交、不暂存其他工作；本次新增Owned文件也保持未提交供父会话统一review。下一步：由父会话安排独立review，之后按合同接Rust客户端。
