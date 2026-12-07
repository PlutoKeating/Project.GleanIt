# GleanIt 同构设备连接修复实施计划

> **For agentic workers:** REQUIRED SUB-SKILL: Use subagent-driven-development or executing-plans. Steps use checkbox tracking. All development runs use isolated synthetic HOME/XDG, never the user's installed devices or data.

**Goal:** 修复官方引导入口，贯通默认安装后的登录、配对和持续直连同步；同一实现可完整自托管，删除被替代旧路径。

**Architecture:** 每台设备运行相同 daemon，无设备角色或拓扑配置；N 台已授权在线设备逐对建立 P2P 连接。元数据控制面保留唯一业务实现，官方与自托管仅部署适配不同。bootstrap 与数据端点分离，数据不回退运营方云端/relay。

**Tech Stack:** 现有 Rust/iroh 1.5、Go relay/QAD、Hono 元数据业务；不在回归修复中重写整套控制面或迁移生产 D1/DO。

**Spec:** 本次用户明确指令及本文件的约束；根因证据在 eWave 的 `.ralph/2026-12-07-gleanit-direct-regression.md`。其中先前设备角色与灾难恢复提议已被用户否决，不实施。

## Global Constraints

- 所有设备同构；禁止代码、配置或文案定义主设备、备份设备、树莓派专用角色。
- 2/3/4 peer 验收分别要求每端看到 1/2/3 个对端；不能以星型同步冒充全连接。
- 不读写真实用户 HOME、身份、密钥、记忆或设备配置；不 SSH 到用户设备，不安装测试构建到用户设备。
- 不扩大到所有设备丢失后的恢复设计；现有无关备份接口不借机重写。
- 官方服务故障优先。公共 Google/Cloudflare DNS 已同时确认当前 `sync.gleanit.plutokeating.beer` NXDOMAIN。
- 不保留 LegacyHub 切换、测试专用生产开关或第二套被替代业务作为最终实现。
- 一阶段未完不能发布成已完成；控制面健康不等于配对/同步完成。
- 临时产物及时清理；复用依赖缓存，禁止多份全量 Rust target；最终产物不进 Git。

## Review Focus

1. 正式 Cargo feature 集与测试 dev-dependency 合并的差异：必须用发行命令产生的二进制验收。
2. 配对后新建条目的钥匙交付：不能只验证配对前快照。
3. 名册变更/撤销/落后纪元：不能形成“先有新钥匙才能拿新钥匙”的死锁。
4. 元数据控制面切换：凭据/根 pin 必须绑定所选 origin 和 issuer，不能静默回退或双写。
5. DNS/TLS/HTTPS 与 UDP：证书 SAN、Tunnel 路由、WebSocket、数据 socket 公网候选分别验证。

## 任务 1：可独立部署的 bootstrap

**Owned Files:** 新增 `hub/cmd/gleanit-bootstrap/**`、`hub/internal/bootstrap/**`、`hub/deploy/bootstrap/**`。
**Consumes:** 现有 `hub/internal/relay` 的 Server、QAD 与 TLS 实现，不复制协议代码。
**Produces:** `gleanit-bootstrap` 二进制，仅提供 `/healthz`、`/ping`、`/generate_204`、`/relay` 与 QAD；不初始化账号、SQLite、blob、pack、sealed keys、群或恢复服务。

- [ ] 先写行为测试：允许引导路由、其它旧业务路由全部 404；无数据库/用户数据文件生成；健康检查失败非零。
- [ ] 运行红灯测试，再实现最小入口、严格 TLS 证书对配置、正常信号关闭、合成健康检查。
- [ ] 用现有 relay 协议测试和合成 TLS/QAD 测试验证；TLS 不允许 insecure 跳过。
- [ ] 提供无数据卷的 bootstrap 镜像/compose/env示例；说明 HTTP Tunnel 无法承载 UDP。
- [ ] `CGO_ENABLED=0 go build -o <外部临时目录>/gleanit-bootstrap ./cmd/gleanit-bootstrap && go vet ./... && CGO_ENABLED=1 go test -race ./internal/bootstrap ./cmd/gleanit-bootstrap ./internal/relay`；验后删除临时二进制。

## 任务 2：官方入口修复

**Owned Files:** 客户端默认引导地址、对应发行/安装断言、部署文档及脱敏运维证据；不改其它域或共享 Tunnel 无关路由。
**Consumes:** 任务 1 已验证的引导服务；Cloudflare 官方账号中现有服务映射。
**Produces:** 唯一可解析、有匹配证书、可建立 bootstrap 会话的官方入口。

- [ ] 只读核对现有 Tunnel route、源站服务、证书 SAN，避免将 NXDOMAIN 当作源站证书根因。
- [ ] 优先采用能被现有证书覆盖的正式入口；新 hostname/DNS/路由必须一起验证，不新增旧域兼容 fallback。
- [ ] 隔离部署已测 bootstrap，验证 HTTPS健康、WebSocket握手、QAD独立可达性；仅发布已证实的能力。
- [ ] 新入口验收后删除被替代旧 sync hostname；不删除未知依赖的其它域、卷或数据。

## 任务 3：同一元数据业务的完整自托管

**Owned Files:** `services/gleanit-api` 的平台接口、自托管持久适配、入口和测试；复用现有业务处理器。
**Produces:** 官方 Worker 与自托管进程跑相同账号/设备/名册/租约/发现/删除规则；自托管使用持久 SQLite，非测试模拟器。

- [ ] 固定现有 D1 batch、DO单账号串行、alarm/删除重启语义的跨适配契约测试。
- [ ] 添加窄平台接口和持久适配，禁止复制 registry/roster/discovery 业务；保持官方 D1/DO 行为不变。
- [ ] 自托管可配置 issuer/JWKS/client/删除事件信任，不依赖官方账号发行；不内置测试签发者或认证旁路。
- [ ] 执行持久重启、事务失败、并发CAS、撤销/删除竞争、错误issuer/签名/scope测试及原79项回归。

## 任务 4：默认 CLI、配对和持续同步

**Owned Files:** `crates/gleanit-daemon`、`crates/gleanit-fabric` 及必要 `gleanit-crypto` 协议向量；跨模块接口在并行实施前固定。
**Produces:** 默认公开 CLI → 单一控制面 → 用户确认 → 受限直连配对 → 全连接持续同步。

- [ ] 先补与发行构建相同的2-peer默认入口失败测试；不预填token/pin/身份文件。
- [ ] 统一持久连接配置：控制面origin、issuer/client、bootstrap端点；无设备角色；不静默丢弃参数。
- [ ] 接通正常登录/续期、本机生成根的首次登记、签名名册更新，删除手填token/pin的必经要求。
- [ ] 配对秘密经限时限公钥的直连通道交付，控制面只收公开材料；批准、过期、重放、公钥替换有负例。
- [ ] 先更新已验证成员/纪元，再同步历史、条目钥匙并重放；抹除墓碑优先，不枚举或发送全部private_blobs。
- [ ] 全部peer主动发现并逐对连接；租约只约束外部副作用，不能让只有一个peer能同步。
- [ ] 验证配对后任一peer新增、纠正、抹除、离线追平、重启及撤销均收敛；阻断UDP时诚实等待。

## 任务 5：删旧、联合门禁与发行

- [ ] 清点仍被群/通道调用的旧接口，按明确替代能力清除 LegacyHub、旧云同步、旧配对会话和无效CLI重启绕路；不能再次静默丢已承诺功能。
- [ ] 删除测试专用生产启用开关和dev-only对象依赖差异；所有验收走唯一正式实现。
- [ ] 2/3/4-peer全连接测试均使用隔离合成身份、同一配置结构、真实网络进程，不借真实用户设备。
- [ ] Rust deny/fmt/clippy/xvfb workspace、Go build/vet/race、Worker tests/typecheck/build、文档链接、独立审查。
- [ ] 官方公开探针与隔离测试账号/进程验收后，按仓库发布权限发布新版本；不覆盖旧签名原件。

## 进度

### 实施前接口核对

| 项/交叉 | 核对与裁决 |
|---|---|
| 任务1 | 新引导入口复用relay/QAD；测试只允许引导路由，和不初始化数据业务一致 |
| 任务2 | 仅官方连接入口；不以健康探针替代数据面验收 |
| 任务3 | 同一业务、两种持久适配；不复制名册与发现规则，不改生产D1/DO驻留 |
| 任务4 | 所有peer同构；新增钥匙与名册同步顺序纳入测试，不分设备角色 |
| 任务5 | 最后清退旧调用者，禁止先删能力；发行feature与验收一致 |
| 1→2 | 1提供无数据业务的引导二进制，2在验证后发布该原件；部署证据绑定构建 |
| 3→4 | 共享HTTP业务合同；新增首次登记/配对元数据由共享业务实现，不分平台实现 |
| 4→5 | daemon/fabric源码由任务4负责，最终测试/文档接线由5负责，串行合流 |

Ruling: 在现有干净子仓新建修复分支工作，复用一个target缓存，不创建重复大体积worktree — 用户要求磁盘节制，文件所有权明确可隔离编辑 — 风险为未提交代码共处，靠Owned Files及统一提交门禁约束。
Ruling: 自托管沿用现有TS唯一业务加持久平台适配 — 避免为修复做Go重写与生产存储迁移 — 仍按ADR-018的过渡实现记录，不冒称最终Rust/Go迁移完成。

- [x] 调查：默认入口丢弃配置、正式feature缺失、持续钥匙缺口已定位；局部Rust9项和Worker79项通过但不代表产品可用。
- [x] 公共DNS两来源确认新sync域不存在；官方Dashboard确认旧sync仍映射健康Tunnel，未修改线上配置。
- [x] 清理本轮已停止构建的30个增量缓存目录，回收约1 GiB；依赖缓存保留供后续构建复用。
- [x] 任务1实现与review：静态build、Go vet、全量race82顶层/202含子用例通过（3项PG无DSN跳过），实际容器与合成TLS/WS/QAD正反例通过；reviewer ses_db3548ff1ffeyWrgnNkrhlWmRx独立重跑容器后Spec/Quality APPROVE，未部署。
- [x] 官方单级域gleanit-hub的DNS/TLS/受限引导路由已恢复：health200/ping200/204、WS101及旧业务路径404；详细边界见docs/deploy/evidence/2026-12-07-official-bootstrap.md。
- [x] 默认地址回归先红后绿1/1；仍未发行，旧源站替换/旧hostname清退/UDP未完成。
- [x] 新官方引导域的机器客户端误拦1010已按精确host/path/GET-HEAD关闭BIC，Python原失败请求随后200/200/204；未放宽其它域或鉴权。
- [x] 单一ControlPlaneConfig、显式RegistryWitness origin及authority digest切片：control6/6、registry5/5，独立reviewer ses_db3519296ffeWavYGeckBJX3lK APPROVE；尚未持久绑定或接CLI。official issuer按公开discovery精确为https://id.causally.xyz/。
- [x] 数据socket Disabled.bind后insert_relay的QAD切片：默认/direct-objects各8/8、clippy/fmt0，独立reviewer ses_db34e2ee3ffeobHWHZ6DjnHuIn APPROVE；无系统CA导致纯直连启动失败的回归已先红后绿修复。仍未接daemon默认配置。
- [x] 同一Node自托管adapter：生产HTTPS JWKS约束、持久SQLite、alarm/删除恢复及实际容器已通过独立复审；其后onboarding/严格JSON增量亦通过，下表区分验证范围。
- [x] 登录/登记/配对/持续钥匙合同已通过实现前审查，见2026-12-07-peer-onboarding-contract.md；已补history门槛只约束entry_keys。合同批准不代表主链验收。
- [ ] 任务2–5执行；不得提前勾选。

### 当前集成交接

| 单元 | 实际状态 | owner / review |
|---|---|---|
| 官方bootstrap | 原件已部署、Tunnel切到新服务；两匿名临时iroh endpoint实际认证并经官方relay交换空candidate帧，数据ALPN失败；公网UDP仍未到源站 | controller；运维文件review已APPROVE |
| 自托管共享业务+enrollment/pairing/v2 | 同一Node/Worker逻辑，205测试与实际容器通过；CONTROL_ORIGIN、证明403、嵌套重复JSON修复已独立通过 | `ses_db33b2bfcffeYK7fJHu9iPwh1H` / `ses_db324ed02ffe5ElksNqN9Lckx2` APPROVE |
| OAuth网络 | issuer专属loopback path、pending轮换核验；28测试+2compilefail，独立APPROVE；官方redirect登记尚未改 | `ses_db3412e2cffe4CMPqnYZ1zbhgw` / `ses_db33a5722ffeXUar0vU1xh26uK` |
| Rust MetadataClient | 15测试+递归JSON2测试、原私密字段出网反例变零请求，独立APPROVE | `ses_db317a0f9ffexWiLxTxM8TZ1O9` / `ses_db2ec0d36ffeurGf6S6NHc3NY7` |
| AccountSession | 独立复验17/17及迟到旧401/无expiry并发原反例2/2；明确过期current不复用，Spec/Quality APPROVE | `ses_db31d629dffeKItFLDGZkI01LC` / `ses_db2ec5f6effeptSFEwsn56B0Zr` |
| Registry动态会话/独立快照 | 独立20/20、严格clippy/fmt/diff通过；entry/change/Page/Receipt强制对象，两个合法签名数组拒绝且HTTP0；Spec/Quality APPROVE | `ses_db2d0b3c5ffe4n40cIhSvO7O6s` / `ses_db2b5f04dffexkjXNp6T2K1YBh` |
| roster v2 | 31 crypto tests中17名册用例、独立Node验签，review APPROVE | `ses_db3425764ffeDLl59094CUVfcI` / `ses_db33a8fc0ffeRD7dwisXRm4Etg` |
| epoch/引用原语 | 独立16项仓库测试及原始两P1反例通过：整文件丢失、旧Add重放均连续两次启动拒绝，正常epoch2及单节点重启保留；Spec/Quality APPROVE | `ses_db2fc5e79ffeeTLjNE8dxT7yr5` / `ses_db2b72e25ffeAcVInYfEYM2SgM` |
| 受限keys transport | 独立默认/direct各peer20/20、interop8/8、endpoint3/3及严格clippy/fmt/diff通过，Spec/Quality APPROVE；daemon数据源绑定仍待接 | `ses_db338bc37ffeI0bqdTvt8RSMzr` / `ses_db2b62f9cffelZnn7urlVCX9Vk` |
| keys材料helper | 历史门槛死锁已修；独立19/19含空历史先获epoch、真实sealed pack再导entry keys，Spec/Quality APPROVE | `ses_db2e360beffecHEHBAqFsh3Sde` / `ses_db2b76e37ffe4HWrwZc1kI7Qvl` |
| 默认CLI/controller | round2独立默认bin23/23、关机锁两暂停点/重复清理/外部CoreArc/gateway drain及AwaitingPin授权门均通过，Spec/Quality APPROVE；尚未接公开pair | `ses_db2bfe5d5ffenno8Lse1qN850S` / `ses_db2a812f8ffe0L2FcZ5cT1IApU` |
| peer引擎/adoption | fix1交付：两模式15/15、fabric8/8、alltargets clippy/defaultcheck/fullfmt/diff通过，原reviewer增量复核中；未接公开CLI | `ses_db2a67156ffeBMUeAYgp0tS1aI` / `ses_db0af7f25ffecfSTpuPtoy1YBs` |
| 配对Root持久原件 | export_local/restore_local已实现，sender签名及本机HPKE、保持recipient原密文；独立23/23和check/fmt/diff通过，Spec/Quality APPROVE | `ses_db2e360beffecHEHBAqFsh3Sde` / `ses_db2b76e37ffe4HWrwZc1kI7Qvl` |

尚未完成的最终闭环：peer引擎/adoption实现与账号controller合龙、正式feature清退验收开关、
2/3/4节点全连接用户入口测试、删除被替代旧路径、整体门禁/独立review/发行。

外部阻塞：官方UDP7842云侧规则尚未可查；当前阿里账号无目标实例，账号切换handoff超时，不能轮询或猜改。

### 2026-12-08 官方 QAD 公网边界复核

- 源站 `i-wz94rxp5mvev8nptntje`（Alibaba Cloud，cn-shenzhen，内网 172.18.48.171，公网 47.115.33.61）上 `gleanit-bootstrap` 容器 healthy，host 网络 `*:7842` 有 UDP 监听。
- 本机 `openssl s_client -quic` 对 `1.1.1.1:443` 完成 TLS/QUIC 握手；对 `47.115.33.61:7842`（hosts 临时指向真实 IP、SNI/ALPN 正确）18 秒无任何握手响应。
- Azure `20.200.216.6` 发出的 QUIC Version Negotiation 探针同样无响应；该探针只作辅助，不单独作为 QUIC 结论。
- 此前 SSH 内存 UDP 转发到同一服务回环的 QAD 探针已通过，说明服务、证书与 ALPN 正常；剩余缺口在公网 UDP 入站。
- 当前浏览器登录的阿里云主账号 `rose765321` 在 cn-shenzhen 看不到该实例与安全组；实例属于另一个阿里云账号，本轮无法修改安全组。
- 新增 `crates/gleanit-fabric/examples/check_qad.rs`：按数据面同样的 `insert_relay` 路径向 `https://gleanit-qad.plutokeating.beer:7842` 探测 observed global_v4，供安全组放行后从外部网络复验。`fmt`/`clippy -D warnings` 通过。运行：`cargo run -p gleanit-fabric --example check_qad -- https://gleanit-qad.plutokeating.beer`。
- 下一步：由拥有该实例的阿里云账号对安全组加入 UDP 7842/7842 入站 0.0.0.0/0，然后在本机与 Azure 各跑一次 `check_qad`；两条都拿到 global_v4 才算公网 QAD 通过。

### 2026-12-08 后续：安全组已放行，OAuth 已通

- 阿里云账号已切换为 `PlutoKeating`，实例可见。安全组 `sg-wz9f0h7du7njemworeyx` 增加入方向 `自定义 UDP 7842/7842，0.0.0.0/0，优先级 1，描述 GleanIt QAD`（05:49:22）。
- 放行后本机 `openssl s_client -quic -connect 47.115.33.61:7842 -servername gleanit-qad.plutokeating.beer -alpn /iroh-qad/0` 完成 QUIC/TLS 握手，证书链 ISRG Root X1 → Let's Encrypt YR1 → `CN=gleanit-qad.plutokeating.beer`。
- 本机 `check_qad` 仍报 `udp_v4=false/global_v4=None`，可能受本机透明网络影响；已把静态兼容的探针复制到 Azure `20.200.216.6` 复验，结果待回填。
- 官方 OAuth：`gleanit-runtime` 回环回调已在 Luwu 生产登记（修订 `luwu-id-00031-wms`），`gleanit-api` Worker 已更新到 `70aca049`（含 `/api/agents/default`），真实 Edge `glit login` 成功；首台 `registry_active`，第二台 `pairing_required`。登录监听已修 Chromium 预连接导致的空 400（提交 `806b104f`）。证据见 `docs/deploy/evidence/2026-12-08-official-oauth-login-and-api.md`。
官方OAuth本地权威登记已有device scopes/refresh/public none，但仅旧用途customscheme；需只追加issuer专属loopback URI，
不能部署后置Product grants整包或覆盖其它客户端。生产当前登记/管理通道尚未核验。

磁盘：已删本轮30个完成的incremental目录及19个过期test executable，合计约7.7GiB；保留最新两variant、活动二进制和依赖库。
已删除本轮已上传的本地部署归档/镜像，源站临时归档也已删。恢复执行时`df -h .`显示工作盘约74GiB可用；继续共用target，不复制缓存。
源码仍未提交/发行，等待受影响联合门禁；不要把上表局部APPROVE写成整体验收。

Ruling: history覆盖门槛仅适用entry_keys；members/epochs先按名册及承诺处理 — 修正合同旧句与“成员→epoch→历史”顺序的冲突，避免引导死锁 — entry_keys仍保留历史/墓碑保护，不放宽数据授权。

### 本轮复审证据

均在合成环境执行；测试通过不替代默认controller/完整配对验收。

| 执行者 | 命令 | 结果 |
|---|---|---|
| AccountSession reviewer | `cargo test -p gleanit-daemon --test account_session --locked --offline` | 17/17；独立迟到旧401与无expiry并发反例另2/2 |
| Registry reviewer | `cargo test --offline -p gleanit-fabric --lib registry_witness -- --nocapture`；`cargo clippy --offline -p gleanit-fabric --lib -- -D warnings` | 20/20；clippy exit0 |
| Material reviewer | `cargo test -p gleanit-daemon --test peer_key_material --locked --offline` | 19/19；新真实sealed pack引导回归单跑1/1 |
| Epoch reviewer | `cargo test --offline -p gleanit-crypto --test epoch_install --test ring_restore`；`cargo test --offline -p gleanit-daemon --lib membership_restore_tests -- --test-threads=1`；`cargo test --offline -p gleanit-daemon --test fabric_membership_and_shutdown corrupt_or_unsigned_membership_state_blocks_every_daemon_restart -- --exact --test-threads=1` | 共16项；独立原始两P1程序所有断言通过 |
| 主会话 | `cd services/gleanit-api && npm run typecheck && npm test && npm run build:node` | exit0；20文件205测试；生产Node入口构建成功 |
| 主会话 | `git diff --check && bash scripts/tests/docs_links.test.sh` | exit0；6项文档检查通过 |
| 主会话 | `TMPDIR=/tmp/opencode CARGO_INCREMENTAL=0 cargo deny check licenses bans sources` | exit0；bans/licenses/sources全部ok，存在依赖重复版本warning，未放宽门禁 |

AccountSession实现SHA256：`b32e77bb8938d79c9a9c8a507c93a1ecd6a5d397cba4b241e4499de6d9909198`；
Registry所审文件集合：`b7e96f2afb9b8f3ae50ddf3ac20dcb2d79a68b7aba85249d3ceb59392181d5a9`；
材料receive：`a001d2ddc0f211e787242c3f1963f3ac1a6d07d1f64f0f37f17fc95f50c36f80`；
crypto keys：`f18b1b6cc79284950f80be6b0cf48617fe1f52997823f845c56fe34374ddc3ae`。
这些是对应复审输入的快照摘要；后续接线若修改这些文件必须重新核对范围，不沿用摘要冒充新证据。

### 默认账号入口验收快照

主会话直接执行冻结的`account_controller`测试程序，环境变量`GLEANIT_ACCOUNT_TEST_GLIT`和
`GLEANIT_ACCOUNT_TEST_DAEMON`指定producer默认feature `cargo build -p gleanit-daemon --bins`的独立副本；
`--nocapture --test-threads=1`：exit0、11/11、无ignore。覆盖首次登记、重启、新设备仅pairing_required、
原件重试、sealed root、丢响应、严格issuer/CA/callback、取消、401/403、master-only及离线宿主记忆。

| 原件 | SHA256 |
|---|---|
| 默认`glit` | `56e7f8799adda1cc3e3ca98c5221fb29a580d5cb2e00e1bfb42075a049750fc3` |
| 默认`gleanitd` | `01c1bd4e4db46484e129ecf8d116564eaef98c0065a692031d7450681b17c3e3` |
| `account_controller`测试程序 | `f887f98015fa482997b5724c76bba32bedeadbd2fe5729b891048f34a79b2035` |

独立review包摘要：`61dc78c8720d489532e4c61106b2428423e02d52911875ebf3eec9a4b8d6361f`。
旧`fabric_disabled_by_default_keeps_daemon_behavior_and_home_untouched`已实际失败101：其不创建fabric目录断言
与signed genesis持久化冲突。没有ignore，最终入口替换时迁移；旧PIN/token/pair/recovery测试也仍待迁移。
当前11项不证明实际peer配对、材料引擎接线或默认对象传输可用。

Ruling: 下一单元按peer-engine-brief拥有fabric/pair_adopt，原账号owner继续拥有daemon/IPC/CLI/network_account — 避免两个网络Runtime或两个AccountSession抢同一锁 — 最后由账号owner串行接启动恢复、optional epoch1和状态/关闭，未接线不能发行。

账号controller fix round 1/5：两项open，尚未有修复验收。

- P1（真实默认bin）：token=1/enroll=0时取消，Cancel等待7.977秒、期间enroll变1、原login仍返回registry_active。
  `Actor::command`串行等待导致Cancel不能抢占。修复必须覆盖当前future及后续后台tick，取消后未发送的登记不得自动补交。
- P2（真实默认bin）：callback每500ms滴一个字节，Cancel已返回，但4.002秒后原CLI仍活着，断开socket才退出。
  单次read超时不能替代完整请求绝对deadline；读取期间须响应取消与总登录期限，listener关闭有界。
- 原owner仅修上述接线及回归，再构建默认feature副本交同reviewer；peer/adoption不重叠模块继续，暂不合龙。

修复第1轮当前状态：源码已改，新增15项尚未完成编译/实跑，新默认bin尚未生成。
主会话实际`TMPDIR=/tmp/opencode CARGO_INCREMENTAL=0 cargo check --locked --offline -p gleanit-daemon` exit101：
peer sync在普通daemon依赖下直接import dev-only iroh；adoption调用两个尚未实现的daemon身份接口；pack摄入调用缺key及签名公钥参数。
已交peer owner优先修真实类型/摄入接口，并允许仅在fabric lib窄重导出EndpointAddr；daemon身份接口由账号owner按精确合同接入。
不禁用未接模块、不插空实现、不以旧默认副本重跑冒充修复成功；恢复编译后才继续15项和默认feature验收。

Ruling: 现有spine/daemon.lock随adoption移动，统一改为home固定位置的进程级生命周期锁 — daemon及offline写入口先锁home再恢复adoption/初始化，整个接管持锁，避免移目录后第二实例进入 — daemon owner负责helper/所有调用点与合成跨进程回归；peer journal只要求调用者持锁，不创建第二套锁协议。

peer owner已交精确接口，报告见`2026-12-07-peer-engine-report.md`：最新check仅缺`read_peer_identity`及
`write_peer_adopted_identity`。EndpointAddr/sync/错误pack摄入调用已修，生产摄入复用原SpineSyncActor按各pack epoch及签名者校验。
daemon owner正在接两个真实身份函数、可选epoch1、已有名册直接恢复及启动resume；额外只允许sea_archive.rs适配同一epoch1可选字段，保持现有导出功能，不扩大灾难恢复。
peer前序SQLite/QUIC及候选4/4不覆盖新增journal与持续同步，后者当前尚未完成验收。

后续进展：两个真实身份接口和固定home锁已实现；取消fix+daemon seam的producer新默认副本19/19、check通过。
新默认glit摘要`0dac95c7de66eb676b80d5fe128cc25fb5fd462bc510764ae5da944644a36f36`，gleanitd摘要
`33e677d65e26d7a67096e058f9857c745c9c1ae59455044fb9b36a0105989a06`；原reviewer复审进行中，未提前关闭两项发现。
peer引擎随后修正实际历史fixture/缺旧epoch key/partial history的边界，最终两模式11/11、恢复7/7，
review包摘要`930ed181523b1681dd4cbca13bbd4de4ee04773a85fb92594574c0ea725f016a`，独立审查已派发。
测试dev-feature与正式默认对象通道仍不同，报告有明确说明，公开CLI及默认feature合龙保持未完成。

### 删旧范围与用户新确认

只读调用者清点确认群联网、Webhook仍有真实旧Hub账号/路由依赖；普通Channel的Registry lease已有替代，
但自动Outbox恢复投递还在旧tick。Product owner/root pin、设备治理和同步健康也须迁接，不能整删对应业务模块。
旧云端应急码恢复与ADR-020冲突，退出云payload路径；本地ZIP密封导出/导入继续保留，不新增灾难恢复项目。

用户已选择：**群联网和Webhook一起迁接后发行**。禁止以禁用两项功能或保留LegacyHub交付本轮版本。
其新接入方案尚未选定：先独立调研符合零运营云payload的候选，再一次性确认会改变产品行为的方向。
- Webhook研究owner：`ses_db0af0643ffex10CHe0n5bvw2y`。
- 群传输研究owner：`ses_db0aebc1dffeUW8yV0Folro5HU`。
两任务只读/联网调研，不授权实现新架构；原账号/peer修复继续，不依赖这次方向确认。

主会话当前源码联合最小验证：`cargo test --locked --offline -p gleanit-daemon --lib` 62/62、
`cargo clippy --locked --offline -p gleanit-daemon --all-targets -- -D warnings`、全仓fmt及diff check均exit0。
这关闭了前述并行接口/peer fixture/lint编译阻塞；旧默认fabric目录断言仍待迁移，完整workspace tests及新公开配对CLI尚未验收。

账号controller fix round 1复审：原两取消缺陷均闭合，默认19/19独立通过；新增home锁生命周期P1。
正常strace确认先释放home锁、再关SQLite、再删run文件；放大调度窗口后旧进程删除新进程运行文件的反例成立。
fix round 2交原owner：锁必须覆盖资源关闭和最后清理，shutdown/Drop幂等，后继启动后旧对象不可再次清理；不能只换字段顺序。
在该项通过独立复验之前，daemon生命周期seam保持REJECT。

peer引擎首次review：Spec/Quality REJECT，原11/11两模式及7恢复均独立通过，但三个新失败场景尚无覆盖：
1. pin已存、Committed journal写失败，重启丢弃AwaitingPin阶段，Actor仅凭pin开放普通授权。peer owner给阶段门，daemon owner接启动/Actor门；需真实重启回归。
2. 生产sea_sync在key存在时才删memory，删除key后故障会让正文/FTS残留；测试Host无条件清理掩盖。peer owner获sea_sync窄Owned，补实际SQLite trigger/生产replay回归。
3. sync_all串行遇活跃但不回history的peer会饿死后续peer；补每peer期限/工作量与三peer继续补互补钥匙回归。
fix round1已交原peer owner；不将这些跨模块缺口推迟给“未来CLI”。

群/Webhook调研已完成，候选、来源和待定产品行为见`2026-12-07-group-webhook-research.md`；等待方向选择，不影响上述已授权缺陷修复。

用户六项选择已收到：群最小云元数据协调、授权副本可补拉、按Agent成员、原生接入组合、**拒绝公网要求**、本机落盘ACK。
以具体拒绝公网要求收拢较宽的HTTPS组合：纯push通用Webhook及当前企微应用XML联网能力明确收缩，不借Tunnel/relay绕过，不静默换身份。
设计草案`2026-12-07-group-ingress-design.md`已写，builder `ses_db09bfab9ffewNB7na5HYx7azL`只读核对后交用户批准；新群/入站代码尚未开工。
授权副本决定已同步peer引擎owner，替换它之前加入的origin-only过滤；跨Agent群访问仍须单独群授权。

Builder返回六项技术边界，暂无需重问用户的产品方向：群候选排序与端侧accept；原MLS原件和授权归档的区分；
撤销中间态及多leaf权限；PendingJoin持久恢复与有限入群许可；Inbox/cursor/消费状态的完整交接；逐来源身份和事件矩阵。
同一architect正在给最小协议补充，尤其不因云只见摘要就先推进MLS epoch，不把缺原件当无效、不新增群主管理设备必须在线条件。
完成补充及核对后才交设计批准；原daemon/peer缺陷修复不等待这项设计。

六项技术补充已写入设计：云候选日志不充当MLS已接受epoch；归档增加原作者签名绑定；管理授权/全部leaf撤销；
设备封存PendingJoin与有限交付；来源矩阵明确为Telegram poll、飞书企业自建长连、钉钉合格Stream文本，企微新WSS/IMAP不新增。
入站崩溃接管提出ACK前发布不透明检查点水位：只写lease元数据，单副本payload仍可ACK；接任者用完整副本证明覆盖水位，
避免即使已有完整副本也必须等待旧holder回来。该技术方案及其ACK前控制面可达性代价正由architect最后核对，尚未交用户批准。

最后builder核对认为ACK水位方向可行，要求补四处：恢复下限跨连续接任继承；签名manifest/水位单调与精确回执；
ACK操作不可变且Telegram offset不得扩大范围；ACK完整性与后续业务处理对账分离。四项已写进设计与故障验收。
尚待用户批准设计，审批需突出ACK前新增控制面元数据依赖及有限来源重试可能耗尽；未开始新群/入站代码。

用户已最终批准设计并明确“不要扩大范围、不要钻牛角尖、不要浪费时间，重读AGENTS后工作”。已重读GleanIt两级规则。
实施计划为`2026-12-07-group-ingress-implementation.md`；Task1共享ACK服务与Task2受检MLS/PendingJoin已分别派发
`ses_db0885ca7ffeH1fbiVn9O04HH2`、`ses_db08817e3ffePFbk3j6N6pNoF4`，Owned不重叠且不碰当前daemon/peer修复。
停止新方向研究，只执行批准的三类原生入站范围及必要群迁接；后续Inbox/群runtime按接口串行接线，不另建业务后端。

daemon修复owner已取得关机锁和pin已存/journal未commit两个反例红→绿；又实证gateway shutdown未drain半包连接。
窄追加Owned为`crates/gleanit-harness/src/gateway.rs`连接关闭/join及相关测试，目的仅使shutdown契约闭合，不改代理协议或扩平台。
新默认副本与完整复验尚未交付。

主会话处理旧离线测试的已批准行为迁移：原“不创建fabric目录”断言实际退出101；修改为签名成员历史必须存在且重启原字节保留、
未配置账号不能创建account.sqlite/旧Hub session，保留离线功能/状态断言。只改`tests/fabric_integration.rs`这一用例。
当前绿测首次被正在实现的MLS pending_join模块缺文件阻塞，已协调该owner先恢复编译；尚未把测试迁移标为通过。

后续模块文件补齐后，主会话重跑`default_offline_start_preserves_membership_without_creating_network_sessions`：1/1、fmt/diff0；旧目录断言失败已关闭。
运行编译发现正在修改的glit wait_until_stopped新Result未处理，已转其owner正确传播，主会话未越界改代码。
MLS原语已交付并恢复可编译；主会话纠正旧向量名称断言（保持历史向量本体不变）后gleanit-group全27/27。
ACK服务已独立通过30项及typecheck，producer完整235/235；MLS仅剩未知版本分类P2正修；Task3a本地Inbox开始，不接真人平台或新范围。

最新：MLS分类P2已独立闭合（Task2 APPROVE），Inbox实现交付30项及clippy/fmt通过，独立review `ses_db06564b9ffeYJWTyrVLLk3W84`进行中。
其本地Receipt匹配不是HTTPS真实性验证，实际来源/DirectIp/daemon仍待接；审查包`db1b7e1447be1fd62cba42fcc59489a2e68224eb227ad6892998bd3aab659230`。
账号round2默认bin glit `82b831d70fa008c037459e441d4293415c63d2410f03f1842456971666a4a795`、
daemon `af88b36e254d5c08d7a4526008bc8089addb3e18b48c825d5d9321cee12e499f`已由reviewer23/23独立复验并核syscall顺序。
公开入口下一单元brief `2026-12-07-peer-cli-brief.md`已准备；peer fix1通过即交原controller owner执行，不等待群/入站全做完。

peer fix1复审已关闭原三项及授权副本规则，但发现有界历史循环的新P1：最后预算页已ingest墓碑，却等下一空页才replay；提供者离线可无限保留正文。
已进入fix2，仅修已接收历史的本地清理/replay及失败重试，要求不依赖后续网络成功，真实core/SQLite小预算+provider离线回归。
账号生命周期/adoption gate维持独立APPROVE；默认公开CLI待这一项复审关闭后立即执行。

共享群元数据已交267/267、typecheck/buildnode/Worker dryrun通过；独立review `ses_db05ff2e4ffevMluGXKYit3bX3`进行中，
增量包`d95ed012722267043182a7e0b15de56dcb563c5a35344249e70bde6274252573`。尚未接Rust验签、群MLS或DirectIp，不是群上线证明。

Task4a随后独立APPROVE：群32/32、服务267/267、typecheck/diff、Python签名/摘要/链头验证与Node公共API探针通过。
合同限制保留：设备名册撤销不能冒称群撤销已完成，runtime须继续提交revoke_device使旧邀请失效并推进MLS Remove。
Inbox初review的两类P1均已动态复现：消费队列/待ACK为空仍被8MiB累计状态或4096检查点永久卡住；完整副本第33次承接无法继续。
原owner fix1仅提供安全持续推进与围绕受信floor的有界证明，不新增配额、恢复或平台项目。

Peer fix2已冻结，真实core/SQLite/QUIC小预算末页墓碑及provider离线清理重试3/3先红后绿；
增量SHA256 `9e7187bb6922362ad11fa0c29bb9e43b50f805099e5cc3bb96a6e12321085938`已交同reviewer核验。
更广编译受正在修改的Inbox接口阻塞；已协调优先恢复可编译边界，并向producer索取本fix2已编译反例原件/摘要，
不得以fix1旧binary或部分检查代签整个门禁。通过增量审查后立即执行已准备的peer-cli-brief。

Peer fix2已fresh独立APPROVE：新增真实replay3/3、peer两模式15/15、fabric10/10、默认check/alltargets clippy/fullfmt/diff通过，Inbox编译阻塞未再出现。
已立即将`peer-cli-brief`交原controller owner `ses_db2bfe5d5ffenno8Lse1qN850S`执行，负责公开CLI/正式对象feature合龙。
不重复审计已通过底座；当前阶段仍不代表完整CLI验收或发布。

Inbox fix1关闭原容量/33次承接反例，但新实证P1为关闭WS连接的旧ACK仍占背压；原owner fix2只增加诚实的失效/替代终态，
保留不可变target和证明，不伪标sent、不动已审服务合同。Rust群/Ingress HTTP客户端 `ses_db02f197effeS6F2sWQrKn1tWI` 正实现，
Owned仅fabric metadata新接口/测试，不与controller、Inbox或群服务并写。

Inbox fix2现已独立APPROVE：原WS反例及Unknown反例2场景、retirement5项与checks通过。
三类真实来源连接器按ingress-connectors-brief开始，由`ses_db022369affeIN352DR4bUHtuB`独占channels新connectors及必要依赖，
不碰Inbox/daemon；Rust元数据客户端交付已复用实际Node adapter贯通Ingress及群65候选，27相关tests和checks通过，独立review中。

Rust元数据客户端的新增DTO格式P2已独立修复通过，Ingress6/Group10及实际Node反例0外发；旧pair接口不变。
Inbox、ACK服务、受检MLS、群元数据和客户端均已通过各自限定审查；下一步消费这些实际API接runtime，不重开底座审计。

三来源连接器独立APPROVE：18/18、全channels60及check/clippy/fmt/deny通过，官方协议/固定protobuf样例核对完成；未验证真人平台或controller。
Task3d按ingress-peer-brief补同Agent Inbox检查点专用DirectIp协议，owner `ses_db00298acffedjF62K5sZiV8wu`仅改fabric endpoint/lib挂载与新模块，
不碰controller/pack_store/RPC枚举/已审peer_keys。根Cargo依赖writer已释放给主线需要的正常feature收口。
清理已被round2替代且无进程使用的round1默认二进制副本，回收1032220584 bytes；最新工作盘约61GiB可用，保留活动产物和review证据。

Task3d现已独立APPROVE：默认及direct-objects各12 QUIC、ingress2及相关fabric回归/check/clippy/fmt通过；
原netns特殊场景仍未执行，不冒称公网验证。只批准transport，真实Inbox绑定/签名/floor安装/接任围栏仍由唯一runtime接入。
底座不再重复发散或审计；原controller owner继续peer-cli-brief，完成公开用户入口后串行合龙来源与群runtime。

### Task5a 真实主链阻塞

当前已接公开pair/签名配置邀请/exact原件、两端DirectIp→Add→材料→关闭旧daemon→重启接管→ACK，正常依赖启用对象传输。
两端新正文及v2 revoke仅有针对性绿测；3/4节点虽配对且有真实直连边，普通keys readiness仍`keys rejected`，不能报告收敛或最终默认矩阵通过。
当前check/alltargets clippy/diff0；未生成最终默认独立副本。证据见`2026-12-07-peer-cli-report.md`。

本轮只处理三个实证阻塞，Owned不重叠：
- `ses_dafe4a28bffdmrIGWgpgYKUaKO`只读追actor→Registry/generation→keys readiness调用链；不编辑或放宽授权。
- `ses_db338bc37ffeI0bqdTvt8RSMzr`仅keys transport固定拒绝类别映射/不可信reason脱敏测试，不改权限逻辑。
- `ses_db2a67156ffeBMUeAYgp0tS1aI`仅补adoption ACK从原CP到同根完整合法前缀延伸的受检恢复，不降pin/重Add/续期。
- 原controller owner冻结普通key刷新/绑定，仅定位默认node启用后的既有`<1s` shutdown回归，保留关闭/join与断言。

不重开其它已审底座，不扩大群/来源范围；修复后继续真实2/3/4-peer、失败恢复和默认二进制矩阵。

只读诊断已fresh复现：第三台加入后height=3、六条有向DirectIp边可见但全为keys rejected；测试未到正文阶段。
已排除“每次reconcile必重装handler”这一简单假设，node和permit都有CP去重；lease409不撤回Registry。
具体拒绝分支尚未证实：优先核新keys连接的selected path None（其它连接的DirectIp不能代替它），同时保留共享weak_conns关闭路径这一待证实风险。
keys owner只增加serve固定阶段类别和client白名单映射，先保持原授权/direct判断；architect核固定iroh1.5事件API，不升级或改策略。

固定版本API已核实：`conn.paths_stream().wait_any(|p| p.is_selected() && p.is_ip())`支持事件等待/关闭/取消；必须沿用绝对deadline并重验授权。
但服务端连接交付前已登记并尝试select；跨连接全局优选四元组若不在新keys连接中，selected可保持None，空流读取也不保证推动选路。
因此仅作为待诊断事实，不能把加等待/空握手当修复；需先用固定DIRECT_NO_SELECTED等类别及无地址状态比较证明实际命中分支。

固定keys分类已完成并冻结：AUTH_DENIED、DIRECT_NO_SELECTED/CLOSED/NOT_IP/STATE_CHANGED、READ_TIMEOUT/ERROR、READY_WRITE_ERROR；
只传已知固定reason，材料错误和未知远端文本仍通用。原policy/403/timeouts不变，22次真实交互及两模式peer_keys各22通过。
architect正在用新类别fresh复现矩阵，旧keys rejected日志不能代替当前分支证据。

shutdown分段实测1.039s，其中endpoint close1.000s；无待account HTTP对照同样如此，尚未修复。
已交endpoint owner `ses_db00298acffedjF62K5sZiV8wu`仅拆data/bootstrap close与任务/clone根因。iroh1.5官方文档声明close须等待QUIC确认/超时，坏连接默认可约3秒，
UDP要全部Endpoint clone释放才关闭；先区分正常协议drain与应用多余等待，不以detach/跳join/随意降QUIC参数追旧断言。

根因已确认：QAD专属initialRTT111ms、PTO333ms、3PTO关闭计时999ms；data-only/bootstrap-only均独立复现，双端并行总约1s，无QAD约0.2ms。
另一个真实资源屏障缺口已修：abort两个accept任务后在锁外await其析构，再保留原Endpoint.close并行等待；3项shutdown/5项peer回归通过，正在独立增量review。
Ruling: 旧整段`<1s`断言只适用于未启QUIC节点的取消代理，启用QAD后与固定依赖正常drain冲突 — 保留账号HTTP取消`<1s`独立证明，整体关闭采用正常3s协议预算加取消/本地收尾共4s，继续断言全部join/UDP最后clone/home锁及run文件释放 — 不虚报性能修复，不跳过协议收尾。
用户已被明确告知该拆分；controller只改验证契约与真实取消/资源证据，不简单替换常数。
endpoint-close review包`4b0990040d4d118ea6fba141301ab56ccf81ef9997304bd2378ede42f22eb619`；说明在`/tmp/opencode/task5a-node-close-findings.md`。

当前新诊断fresh矩阵在2-peer阶段已命中DIRECT_NO_SELECTED。keys owner正用原绝对deadline内的官方事件等待做最小可检验修复，
必须仍为本连接selected IP且重验授权/未关闭；如等待不恢复就报告新事实，不以sleep/任意IP/放宽判断混过。

endpoint-close首次review发现P2：并发shutdown第二调用绕过首个调用的join；首等待者取消会丢局部JoinHandle。公共API两反例已独立复现，
原endpoint owner fix1仅做共享、取消安全的完成屏障；QAD正常drain不变，尚未批准该节点增量。

controller拆分契约已实测：默认独立副本HTTP取消40.8ms、完整关闭1.048s，并核实真实QAD、UDP/运行文件/home锁、IPC/gateway关闭。
原取消6、生命周期8、Core/cleanup8及clippy/fmt/fixture syntax/diff通过；小范围review待精确测试diff，不能由这些通过项代签并发endpoint修复。
默认副本`task5a-shutdown-contract-bins.WzFECx`：glit `d0c44831534d2e52110ac05bc7df662c0849e2b551bc1b8362c96fb7f6f04eea`，
daemon `8fcae3109f4e2b208fd46ff5ac0c43f2e142c925a63fc4f841666b07b6e7a120`；这些仅覆盖shutdown修正后的验收契约，不是最终peer矩阵原件。

controller没有保存此次三测试文件的修改前快照，review明确使用当前源码片段/完整helper/fixture及各文件hash，不能冒称baseline diff。
snapshot `853be59f16c52647f66573492586d8508cc106f222a4e9171a8bb78434c70f56`已交原controller reviewer小范围复验取消观测、双预算和真实资源释放。
endpoint并发/cancel-safe join P2仍另行修复；测试契约通过也不能代签该实现。

shutdown拆分契约已独立APPROVE：指定默认副本HTTP取消41.122ms、完整1.052148s；无挂起HTTP完整1.071184s。
确认QAD/UDP观测非空、HTTP未被fixture主动结束、同一整体截止时间和首次获home锁时资源已释放；未代签endpoint并发P2。

ACK-extension已交付新API `acknowledge_adoption_with_history(home, account, channel, root_page, entries)`：完整链验证原CP/当前pin/双方D与原TTL，
保留原intent、独立持久ACK evidence。producer真实QUIC/SQLite新1项及相关16项、checks通过；增量`9516fc35c4ba94be0a8807a0ce79dda12dc3ee32bfb5f3c7f3ae84179af61b3f`已交原peer reviewer，controller尚未接。

endpoint-close fix1已交：持久关闭future与异步完成屏障，等待者取消不丢join/close所有权；producer原反例红2→绿、shutdown6/peer5及checks通过。
增量`4201aa78882a30745b899bf56bb293ee2310f305aa3ac4a949917bbaa0aacfb1`已交同reviewer，主会话reverse check0；QAD999ms不变，未提前关闭P2。

endpoint-close fix1现已独立APPROVE：公共API并发/cancel-first两个反例不再越过屏障；shutdown6、peer5及check/clippy/fmt/diff通过。
证明无新self-Arc循环、detach/std锁跨await，QAD真实grace保留。加上已审双预算契约，shutdown阻塞已关闭，不再重复优化1秒。
已交原controller在最终Task5a矩阵按新契约回归；仍等keys实测与ACK扩展review，不代签整体验收。

ACK-extension首次review的单一P2：installed检查仅验证磁盘log是最新历史的某个前缀；合法截断掉原Add(B)仍可ACK，遗漏原批准安装下界和本机active D检查。
已交原owner fix1，在pin/journal/ACK前验证至少包含原批准完整签名前缀及真实本机D/公钥仍active；补原日志截断、零副作用、恢复后正例回归。
其它扩展正例与fork/revoke/TTL场景已独立通过，不重审无变化底座；新API仍未交controller启用。

ACK-extension fix1已补原批准安装前缀下界及本机完整D active：真实截断反例红→绿，失败无pin/journal/ACK副作用，恢复后正例成功；
producer17/17和checks通过。增量`95287ac71dab54439a32d8bc00ec238768441e7b85d8a51a353de69196cdedfa`主会话reverse check0，原reviewer正复核，未提前批准。

ACK-extension fix1已独立APPROVE：真实截断安装log反例fresh1/1、恢复后合法延伸成功、pin/journal/ACK零误变及checks通过。
已立即交原controller owner仅接ACK恢复新API和公开CLI丢ACK→合法第三设备Add→resume回归；普通key刷新/绑定仍冻结，避免混淆选路实验。
shutdown及ACK底座均不再重审；整体Task5a仍待真实选路和默认矩阵通过。

keys事件等待实验已冻结：OPEN4秒/SERVE5秒绝对deadline、wait_any(selected&&ip)、完成重验授权/未关闭/require_direct，未改data/Ingress或库版本。
两模式keys各22、真实等待关闭/撤权/超时各3及checks通过；单IP但selected=0的合成场景按绝对期限超时，不能据此宣称主链恢复。
唯一fresh四peer实验85.84s后因std ENOENT退出101，无阶段/mesh分类；日志`/tmp/opencode/keys-selected-wait.GsBxUZ/peer-cli-after.log`。
已交controller test owner只补固定IO阶段上下文定位缺失对象、保留断言再跑相同用例，不把ENOENT当环境借口或选路成功证据。

带阶段的唯一复跑没有复现ENOENT：进入第三端mesh ordinal=2后，两条相互边为keys readiness timeout，另两端到首端已synced；87.97s后保持断言失败。
事件等待只改善部分路径，未证明全连接收敛；已交architect基于这个非对称结果继续查实际路径/响应原因，不盲重跑或用any-IP代替selected。
旧ENOENT仍标未复现/未定位，不能写成已修。

ACK controller源构建红→绿：公开丢ACK→第三端Add→resume保持append次数、真实Device、备份、凭据和原批准，相关1/1+6/6及checks通过。
增量`21f7a2e7627fdc87ff7dabca4fdbf70d32b401a691d9e0ee3410a3c5cf0356f1`已交原controller reviewer；阶段诊断独立patch为
`1a810e09592fbca36d39a117e5b629b41c949d678a6ca45d9d4511ef3adef654`。独立bin复制当时失败，不能代签正式副本。

磁盘阻塞定位到16GiB /tmp tmpfs（工作盘仍59GiB）。确认无进程使用后，仅删除本轮已审探针13个及3组被替代bin，回收4,998,655,792 bytes；
/tmp可用升至7.8GiB。保留全部patch/log/current shutdown artifact，不清target和他人缓存；已通知controller补新正常构建副本及ACK单项证据。

ACK controller增量已独立APPROVE，源构建公开peer_ack_cli 1/1；空间清理后新的默认独立副本也1/1通过，原件在task5a-ack-independent-bins.DwbPUM，证据已进peer-cli-report。
旧ENOENT仍未定位，不假称修复。architect确认普通timeout已越过OPEN路径等待，4s客户端期限可能遮蔽5s服务端等待；旧daemon固定计数随Home.Drop被删，不能据日志缺失认定server没等。

用户三段进度汇报已完成，明确主链/群与来源runtime/删旧/联合门禁/生产OAuth-QAD/发行尚未全部完成。随后继续限定主线：
- keys owner只加OPEN细分超时、SERVE阶段及无地址四元组比较；不改deadline/授权/选路。
- controller只补失败前白名单daemon日志保留；两边冻结后由controller一次fresh矩阵，不并发重复跑。
- 固定接口前缀gleanit_keys_readiness/gleanit_keys_path_compare，conn_seq为本进程单调数；site/side/stage固定枚举，路径数/remaining_ms整数、tuple_present布尔；禁地址、公钥、任意err文本。
- architect只读用该次观测判因果。ACK/shutdown已审，不重跑不变底座或扩新范围。

失败日志保留已冻结，仅tests/peer_cli.rs改动：Drop在Home字段清理前提取两个前缀的严格枚举/数字/布尔白名单，附ordinal；不输出整日志/地址/公钥/任意reason。
过滤单测1/1及clippy/fmt/diff通过，未启动daemon或跑矩阵。补丁`3ed0a1cd6d44197efd116709af8106dfed37f5a3de9960eba0218d73b32faae9`主会话通读确认采集顺序及失败不被替换。
等待keys诊断冻结通知，再由controller一次运行；不提前重复执行。

keys诊断已冻结，策略/期限/关闭实现不变；默认/direct keys各23、路径观察各4及checks通过。
固定新增stage为HANDSHAKE_SNAPSHOT、READINESS_SNAPSHOT、PATH_READY_OBSERVATION_CHANGED；controller获准仅补对应白名单断言，
随后一次fresh主矩阵，输出到`/tmp/opencode/task5a-peer-cli-path-trace.log`。conn_seq只在同一进程关联，其他连接比较为分别采样，不冒称原子状态。

唯一trace矩阵101/94.29s，停第三端；文件本身659行129413bytes，在node1半行后出现Rust backtrace提示，node2未保留，/tmp仍7.5GiB，不是工具预览截断。
node0 CLIENT conn28已selected且余3999ms后reply timeout；SERVER conn29为path/ip/selected=1/1/0、同remote其他selected2且tuple不在本conn，BI_ACCEPTED后等待至对端约4s关闭。
architect只读判断这条同进程因果是否已足够，不为全网完美日志重复跑；controller仅修日志采集不能掩盖原失败，改每node白名单文件+有界摘要并用writer失败小测试验证，不启动新矩阵。

### 当前收口：community+fix1纯生产候选已批准，GleanIt正式接入待验证

采集器原`Drop`中的`eprintln!`在stderr写失败时可panic并覆盖原返回错误；满非阻塞管道的小程序已复现exit101且原错误/panic正文均不可见，但上次矩阵的具体errno未被记录，不能补造。
局部修复只改`tests/peer_cli.rs`诊断helper/tests：白名单记录直接写私密每node文件，manifest保留计数、缺日志/无匹配前缀/不完整状态与固定IO kind；终端只有有界文件路径和计数摘要，不保存原始daemon日志、身份、地址或任意远端reason。

- 补丁：`/tmp/opencode/task5a-peer-capture-fix.patch`；SHA-256 `45e39247199ffec19c24a7333323156b20e5052191aeae2fe5508a5136e36a2b`。
- 主会话已通读，并独立执行`env CARGO_INCREMENTAL=0 TMPDIR=/tmp/opencode cargo test --locked -p gleanit-daemon --test peer_cli diagnostic_ -- --nocapture`：**exit0 / 3passed / 1矩阵filtered / 0.02s**；局部采集修复验收通过，不再追加框架、测试或独立review。
- `/tmp/opencode`仅用于本轮隔离证据；发行测试可移植性随最终临时诊断移除一并收口，不另扩大范围。详细证据见`2026-12-07-peer-cli-report.md`及`/tmp/opencode/task5a-peer-capture-fix-evidence.md`。

architect已凭现存node0 SERVER conn29轨迹闭合**至少一条真实局部因果**，无需为补全node2再跑矩阵；不把这条证据扩大为全部边或全网收敛证明。
上游issue **4695** / Draft PR **4717** 的固定修订`3a09947cf53e6a75500ab8e7970a620385cbb08d`精确命中，但**上游未合并、未审**；升至 **1.6仍未修复**。
隔离iroh实验owner `ses_daf74c1a9ffe937FaU3RI49Mn5`已交付有边界的路径调度/selected证据，隔离阶段**未修改正式依赖、锁文件或共享registry源码**；原固定草稿因P1被拒绝，后续community+fix1纯生产候选现已获独立批准，正式接入由新owner负责。
ACK与shutdown保持各自已审状态，旧ENOENT仍未复现/未定位；**整体Task5a未通过**。本次仅更新两份进度文档，未运行daemon/矩阵，未改实现或提交。

#### 隔离候选实验最新证据

报告：`/tmp/opencode/iroh-selected-experiment-1x1ali/REPORT.md`。实际候选是Draft #4717固定`3a09947cf53e6a75500ab8e7970a620385cbb08d`的**两个生产文件变更**，应用于独立iroh 1.5.0副本；未实现先前SERVER-only方案，未导入社区新增测试。两侧使用同一真实QUIC harness及只读PathStatus探针，正式依赖/registry未改。

- **原件 `red-final` exit1**：曾观测SERVER path/ip/selected **1/1/0**、实际`Backup`、其他selected tuple不在本连接；随后默认路径发生迁移，最终出现STREAM计数断言失败及全局超时。**不能写成整轮持续readiness超时**；早期`red.log`的readiness超时是另一轮独立观察。
- **候选 `green-final` exit0**：三条连接实际`Available`、selected **1**、readiness成功；各自同一PathId的STREAM经发送确认后为 **0→1→2**，关闭整个连接后均拒绝readiness。证据为`green-final.log:9-32`。
- `candidate-verification.log` / `protected-after.log`均记录exit0：两个生产文件与固定提交匹配，依赖version/source/checksum及正式文件哈希保持。最终红绿均有`BUILD_SOURCE_CONFIRMED`，脚本强制重编译所选隔离副本，避免共享target无hash库产物串用。
- 这是合成ALPN、2秒readiness观察窗与15秒全局保护下的机制实验；未修改GleanIt策略/期限，未执行完整社区回归或GleanIt矩阵，**实验绿不等于产品修复**。

初次实验交接尚缺**活连接零路径、单路径关闭竞争、`set_status`失败**的动态覆盖，不能由正常路径绿例替代；后续fix1仅补下述真实setter失败边界。

#### 初轮裁定：局部实验 APPROVE，未修补固定候选正式采用 REJECT

独立reviewer **`ses_daf6a7c02ffe1vIcYvNKdk3GWj`**对局部实验给出 **Spec/Quality APPROVE**，对固定候选正式采用给出 **REJECT**。review独立执行`verify_candidate.py`及一次`run.sh green`均exit0，源/锁/保护哈希一致；**没有正式GleanIt矩阵证据**。

阻塞 **P1**：候选`remote_state.rs:703-750` / `1033-1055`设置`Available`失败只warn，却继续裁剪/降级及`record_selected`。实际noq driver discard路径可返回`ClosedPath`，`Backup`又可发送，存在watcher发布的selected与实际发送失配路径。主会话已核实调用代码；**该次review时race仅为源码推导**，后续fix1真实driver反例单独记录如下，不倒填早期证据。

已交原隔离owner `ses_daf74c1a9ffe937FaU3RI49Mn5`仅修错误提交路径，补内部确定性discard/状态失败红→绿；保留原件证据，单独交 **fix1增量**，再交独立review。
正式GleanIt Cargo/共享registry仍未改，ACK/shutdown不重开；**候选尚不可正式采用、GleanIt矩阵未通过、产品未修复、未发行**，不提前勾选Task5a。本轮仅维护两份进度文件，未改实现、测试或提交。

#### 隔离 fix1 交付及后续独立批准

报告：`/tmp/opencode/iroh-selected-experiment-1x1ali/fix1/REPORT.md`。仅生产增量`/tmp/opencode/iroh-selected-experiment-1x1ali/fix1.patch`，SHA-256 **`7e31ce87d6ae186083681a54ef851f81b1d73c2bbc02404f421c73bcd175cce5`**；实验设施在`fix1-instrumentation.patch`中分离，保留原候选及原件红绿证据。

- 真实noq driver **Discarded屏障**位于已取得chosen句柄之后、设置Available之前；实际`set_status`返回`ClosedPath`，没有伪造错误或向actor注入事件，断言时actor清理事件仍未消费。
- 原候选retain/reselect各 **exit101**，观测discarded A被错误发布selected；nonmultipath原件基线 **exit0**。
- 修后retain-old/reselect-without-event/nonmultipath三例 **exit0**：失败不发布、不prune/demote；有效且实际Available的旧选择保留，否则无新actor事件立即重选。真实选定路径STREAM经对端验证及ACK后各 **0→1**。
- producer的原默认多地址三连接QUIC harness **exit0**，同Path STREAM各 **0→1→2**，关闭后拒绝readiness。证据为`fix1/green-final.log`及`fix1/quic-green.log`；下述独立复跑的最终计数不同，不概括为每条都精确等于2。
- 非multipath setter报`MultipathNotNegotiated`时，仅真实状态复读已等于目标才按无需变更处理。上游一致性脚本现在验证保存的pre-fix快照，明确不再宣称当前fix1 actor与上游原件相同。

**CLIENT多路径pruning没有独立故障矩阵**，失败分支的continue位于该分支之前，交review代码判定；本次不保证任意后续关闭都原子一致，也没有正式GleanIt矩阵证据。
原reviewer **`ses_daf6a7c02ffe1vIcYvNKdk3GWj`**现已对 **fix1局部**及 **community+fix1纯生产候选**给出双 **APPROVE**，P1关闭。独立fault **3例exit0**，QUIC **三conn exit0**，其中STREAM为**两条0→1→2、另一条0→1→3**；源/锁/保护校验 **exit0**。这些是候选批准证据，**GleanIt整合和矩阵尚未通过**。

#### 正式源码接入已落地，整合审查与旧fixture迁移待完成

owner **`ses_daf5a59c2ffe3LvQvL0C9Yqfpi`**已完成源码接入，报告见`2026-12-07-iroh-integration-report.md`；限定Owned为 **Cargo.toml/lock、vendor/iroh、vendor说明、根README、iroh-integration brief/report**。采用 **1.5.0发布源码+已审两个生产补丁**，去除实验API，以 **`[patch.crates-io]`**固定本地vendor并保留许可出处。**正式vendor source已改，其他677个锁项不变；unknown-git deny未放宽、未升级、共享registry未改**。这是修复现有依赖实现，不新增产品范围。

整合patch：`/tmp/opencode/iroh-integration-1ck8sgch/integration.patch`，SHA-256 **`e8f2a740d4efc0c13390344a85522845a2f75727858bdf8d5a44bdbe9e14a80e`**。
producer的metadata/deny/default bins/补丁重放/link/diff均exit0，keys两配置 **23+23**、Ingress **12+12**、data **4**绿；限定回归合计 **74 passed / 8 failed / 0 ignored**，不能写成整合全绿。
pathwait两配置**各4失败**，全部在`peer_keys/transport.rs:1558`的旧fixture硬要求第二连接`selected=0`处退出；修补库已能选中已建立路径，夹具前提不再成立。**后续deadline、真实关闭、真实撤权和观察断言未执行，不得计通过**；未删测、ignore或放宽断言。

下一步按以下顺序：
1. reviewer **`ses_daf6a7c02ffe1vIcYvNKdk3GWj`**只读审vendor/锁/打包；已审候选不代签本次整合。
2. keys owner **`ses_db338bc37ffeI0bqdTvt8RSMzr`**独占transport测试迁移：真实双conn readiness成功回归，保留pending协调器绝对deadline、真实关闭、真实撤权，不删测放宽。该任务与整合只读审查分别完成。
3. 两项完成后，继续**fixture增量review**，冻结获批输入。
4. 收到通知后，controller才重新 **normal build** 并冻结**独立bin/hash**，执行**同一原四peer矩阵一次**，保留私密白名单每node日志及manifest。接入时的就地bin可能被后续测试覆盖，不能替代冻结原件。

**尚未开始这轮四peer**；不提前build覆盖共享target，不重跑ACK/shutdown不变底座。整体Task5a保持未完成、未发行；本轮仅更新两份进度文档，未跑cargo/测试/矩阵，未改实现或提交。

Root持久原件增量review包SHA256：`56674b214d28a456f6f302d3e8c2169ffea1d4337df606b791b496287929913f`。
`restore_local`的approval保留原批准checkpoint，scope使用当前已验tip；期限和批准来源须由controller独立核验，不由持久包授予。
已将实际API交peer引擎owner；新增接口独立审查Spec/Quality APPROVE。root.rs摘要为
`cebb92ffd71824b615f26edc59cfb50ebdf4bc1076107faa6513333e3981b31c`；测试23/23，check/fmt/diff通过。
此次批准不覆盖controller的期限恢复、原子文件保存或实际配对接线。

清理：两项已完成独立反例的临时可执行文件已删除，回收926160256 bytes；保留源码补丁、结论摘要及当前账号review的默认bin。
最新`df -h .`约72GiB可用，活动target和peer任务产物未删除。
