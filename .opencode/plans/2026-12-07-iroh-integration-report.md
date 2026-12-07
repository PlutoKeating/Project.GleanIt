# iroh 1.5.0 生产补丁限定整合报告

## 范围与状态

已将已审社区两文件生产补丁 + fix1 接入固定 iroh 1.5.0；没有升级其它依赖或修改 GleanIt 业务源码、测试、授权、readiness 期限、安装版、部署。未提交、推送或派子代理。

构建、deny、来源/锁校验与文档检查通过；限定回归共 **74 passed / 8 failed / 0 ignored**（按两配置实际执行次数计）。失败为 path-wait 四项旧库夹具在两配置各一次，准确差异见下文；不将限定门禁报告为全绿。此报告不代表完整新版本完成，独立整合 review、默认多 peer 矩阵和发行仍未执行。任务依据见 [brief](2026-12-07-iroh-integration-brief.md)；来源与维护说明见 [vendor README](../../vendor/README.md)。

## 固定基线与增量

- 仓库：`/home/pluto/Project.eWave/20-engineering/apps/GleanIt`；分支 `fix/peer-connectivity-20261207`，HEAD `4010723efdecda6a787bd1336e1645636073aaef`。
- 证据目录：`/tmp/opencode/iroh-integration-1ck8sgch`。`before/` 是修改前实际三个根文件，`workspace-before.json` 是全部非忽略工作文件摘要；后者 SHA-256 `8f9f0db4a691648d6d70c4e985794458f28ec3adad2c7efad7addbb18ab88330`。原有 264 个展开文件状态条目保留，没有用 HEAD 代替脏工作区基线。
- 纯接入增量：`/tmp/opencode/iroh-integration-1ck8sgch/integration.patch`，SHA-256 **`e8f2a740d4efc0c13390344a85522845a2f75727858bdf8d5a44bdbe9e14a80e`**，1,233,498 bytes；包含根 Cargo.toml/Cargo.lock/README.md 与完整新 vendor，共 65 个 after 文件。该 patch 不含本 brief/report，避免证据自引用。
- `after-owned.json` SHA-256 `fd597c5edec35a78f856178de2b3424032fa7c85616995e22e58f776921046c2`。`git apply --reverse --check integration.patch` exit 0；对独立 before 目录的正向 `git apply --check --unsafe-paths --directory=.../before integration.patch` 也 exit 0，两者只核对不应用。
- 所有 pre-existing 非 Owned 实现文件与 before 逐字相同。同期 controller 改动了 `2026-12-07-peer-cli-report.md` / `2026-12-07-peer-connectivity.md`，本 worker 未写这两文件；`protected-after.log/json` 单列它们，未冒称全工作区完全静止。首次宽泛“所有非 Owned 文件不变”检查因这两份并行文档退出 1；核对后只将已知文档差异列出，未撤销它们。

## 源码和锁的核对

1. 原 `iroh-1.5.0.crate` checksum `40ac5d8330439176254581b6db4bc6f1d947d7cc741fda4e04b96d758addf1db` 与实际 before lock 一致。使用发布包原件构建 vendor，没有复制实验树或写共享 registry。
2. 独立解析固定 commit `3a09947cf53e6a75500ab8e7970a620385cbb08d` 的两个生产 diff；排除社区测试声明后，与 production-candidate.patch 结果及 fix1/before 快照一致。接着重放 fix1，actor 与 fix1/after 字节相同；watcher 与实验文件去掉唯一 experiment_status 后字节相同。
3. fix1 SHA-256 `7e31ce87d6ae186083681a54ef851f81b1d73c2bbc02404f421c73bcd175cce5`；净源码清单摘要 `7daa93f80bf631b8c289632de29c3d61c5c597ad026300692bf4c0048f2ae3b4`。`materialize.py/log` 保存首次构建与逐字比较；另从原包用 `patch --batch --fuzz=0` 独立重放和 `sha256sum -c`，exit 0，见 `reproduce.log`。
4. 相对发布包仅两个 Rust 文件改变；规范化 Cargo.toml 仅删未分发 examples/tests 的目标表。省略原包的独立 Cargo.lock、DEVELOPMENT.md、docs/**、examples/**、tests/**、release.toml。补充同一发布 commit 的 MIT/Apache 许可证，原 BSD3 与源码版权保留；新增两个生产补丁及两份摘要清单。完整路径在 `source-differences.json` 与 vendor 的原包清单，维护文档列明全部类别；无实验 API/feature、缓存或 target。
5. `cargo metadata --locked` 证明唯一 iroh 为 vendor 下 1.5.0、不是 workspace member，features 为 `default,fast-apple-datapath,metrics,portmapper,tls-ring,unstable-net-report`，无实验 feature。678 个包的完整 lock 记录比较只出现 iroh source/checksum 删除，其余 677 包连 dependencies 都不变，无 cargo update。
6. `deny.toml` 原样保留，unknown-git deny / allow-git [] 不变；licenses/bans/sources 均通过，已有重复版本 warnings 保留。

## 实际命令与结果

所有 Cargo 命令在仓库根执行，统一 `CARGO_INCREMENTAL=0 TMPDIR=/tmp/opencode CARGO_TARGET_DIR=/home/pluto/Project.eWave/20-engineering/apps/GleanIt/target`，只有一个既有 target。每项独立 `.log/.exit`；测试另有 `.command`。

| 命令 | exit / tests | 日志 |
| --- | --- | --- |
| `cargo metadata --locked --format-version 1` | 0；唯一来源/feature/全锁核对通过 | metadata.json、metadata.log、metadata-verification.log |
| `cargo deny check licenses bans sources` | 0；三项 ok | deny.log |
| `cargo build --locked -p gleanit-daemon --bins` | 0；默认 bins 真构建 | build.log |
| `cargo test --locked -p gleanit-fabric --test peer_keys` | 0；23 passed | keys-default.log |
| `cargo test --locked -p gleanit-fabric --features direct-objects --test peer_keys` | 0；23 passed | keys-direct.log |
| `cargo test --locked -p gleanit-fabric --test peer_only_sync peer_only_staged_sync_ -- --nocapture` | 0；1 passed、4 filtered | data-default.log |
| `cargo test --locked -p gleanit-fabric --features direct-objects --test peer_only_sync peer_only_staged_sync_ -- --nocapture` | 0；1 passed、4 filtered | data-direct.log |
| `cargo test --locked -p gleanit-fabric --test ingress_peer` | 0；12 passed | ingress-default.log |
| `cargo test --locked -p gleanit-fabric --features direct-objects --test ingress_peer` | 0；12 passed | ingress-direct.log |
| `cargo test --locked -p gleanit-fabric --features direct-objects --test real_iroh_go_hub_interop data_qad_discovers_its_own_socket_without_relay_transport -- --exact` | 0；1 passed、7 filtered | data-qad.log |
| `cargo test --locked -p gleanit-fabric --features direct-objects --test real_iroh_go_hub_interop available_bootstrap_relay_cannot_carry_data_rpc -- --exact` | 0；1 passed、7 filtered | data-no-relay.log |
| `cargo test --locked -p gleanit-fabric --lib selected_path_wait_tests -- --nocapture` | **101；0 passed、4 failed、45 filtered** | path-wait-default.log |
| `cargo test --locked -p gleanit-fabric --features direct-objects --lib selected_path_wait_tests -- --nocapture` | **101；0 passed、4 failed、45 filtered** | path-wait-direct.log |
| `git diff --check` | 0 | diff-check.log |
| `TMPDIR=/tmp/opencode bash scripts/tests/docs_links.test.sh` | 0；6 checks、0 failed | docs-links.log |
| 三份新 Owned 文档的相对链接存在性检查 | 0；12 links | owned-docs-links.log |

构建日志明确 `Compiling iroh v1.5.0 (.../vendor/iroh)`，`target/debug/gleanitd.d` 包含 vendor 源码路径；没有使用实验副本或旧默认 bin 冒充。正常 build 后仅就地取摘要，未复制大 binary：glit `16fc5ae5386e4981f2c6a6e689e6c26fe6cdefc8dfc728f00897c96eeacb0a16`，gleanitd `200fa6f267a899aaffbd3f110d26580a423a3a09382cbe3af9a80bfa248053b2`。它们只是此构建时点原件，后续 Cargo test 可能重写同名产物；controller 验默认矩阵前仍须正常 build 并按其原件流程冻结。

### path-wait 失败的精确边界

两配置四项全部在 `crates/gleanit-fabric/src/peer_keys/transport.rs:1558` 的 `Fixture::new` 中失败：

```rust
assert!(
    !pending.paths().iter().any(|p| p.is_selected()),
    "fixture must reproduce an unselected second connection, not skip it"
);
```

夹具使用同一认证合成身份的两个 UDP socket，旧库的全局 preferred tuple 留在另一条连接，因此硬要求第二连接 selected=0；补丁让第二连接也选到已建立路径，实际断言为 false。日志两边均有四次相同 panic，未发生编译错误。以下测试都在进入各自行为断言之前退出：

- `actual_unselected_ip_times_out_at_the_absolute_deadline`
- `actual_path_wait_ends_on_peer_close_without_reason_echo`
- `actual_pending_path_wait_is_cancelled_by_expiring_authority_tracker`
- `observations_correlate_snapshots_and_compare_only_live_same_endpoint_tuples`

这证明旧夹具假设与补丁行为不同；**不证明这些测试原本覆盖的 deadline、等待中关闭、等待中撤权或诊断断言已经通过**。本 worker 没改 fixture、权限断言、测试数、ignore 或过滤规则；四项完整执行，exit101 保留。请原 keys/test owner 迁移这个旧库 bug 夹具并保持真实权限与关闭约束，再由 reviewer 复核。

## 剩余门禁与下一步

交 controller 安排独立 reviewer 核源码、打包差异和锁，并把上述四项夹具失败交原 keys/test owner；不能以本任务改权限断言、删测或跳过来关灯。controller 负责 review 后的默认矩阵；本任务未跑四 peer、未重跑账号/shutdown 全套。

工作区保留本任务 3 个根文件增量及 64 个新增文件（vendor 62、brief/report 2），全部在 Owned 范围。原有修改和 controller 同期文档修改未撤销；未暂存/提交，交 controller 统一处理。当前展开 `git status` 为 328 条，状态快照在 `status-after.txt`。

未跑 upstream 全量、relay/custom transport 故障矩阵、全 workspace fmt/clippy/tests、默认 2/3/4-peer 用户入口或跨网生产场景；此前源码候选 review 不替代本次整合 review。未发行，旧 ENOENT 的未定位状态也不由本任务关闭。
