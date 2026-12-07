# 固定的第三方源码补丁

## iroh 1.5.0

根工作区精确依赖 `iroh =1.5.0`，由 `[patch.crates-io]` 指向 [iroh](iroh/Cargo.toml)，并将其排除在 workspace members 外。所有消费者使用同一个包；没有活动 fork、Git 依赖或实验 feature。第三方原代码不继承 GleanIt 业务 lint，也不作为业务源码改写。

此补丁用于每条已建立连接的选路：全局优选四元组尚未出现在某条连接时，用原 selector 选择该连接已有路径。fix1 阻止 Available 设置失败后继续裁剪、降级或发布失败的 selected；仅保留实际 Available 的旧路径，必要时立即重选。未改 GleanIt 的授权、DirectIp 判定或期限。

### 来源与摘要

| 材料 | 固定来源 / SHA-256 |
| --- | --- |
| 发布包 | <https://static.crates.io/crates/iroh/iroh-1.5.0.crate> |
| 发布包 checksum | `40ac5d8330439176254581b6db4bc6f1d947d7cc741fda4e04b96d758addf1db` |
| 发布源码 commit | `ea3bbb6ab41fa23816d7f9e3220ab77d444435b2`，见 [原 VCS 信息](iroh/.cargo_vcs_info.json) |
| 社区候选 | [Draft #4717 固定 commit](https://github.com/leonfox28/iroh/commit/3a09947cf53e6a75500ab8e7970a620385cbb08d)，未声称上游合并或发布 |
| 原完整社区 patch 摘要 | `1c614cac1977510ad02da37daa18cc7e41337bba656e9fcda96ebbcb3b773044` |
| [两个生产文件补丁](iroh/provenance/production-candidate.patch) | `eb6b7d9294a1d7ef5c3b4ed709ca80778d3005bae5a08eb42662d3ecca44e6e9` |
| [本地 fix1](iroh/provenance/fix1.patch) | `7e31ce87d6ae186083681a54ef851f81b1d73c2bbc02404f421c73bcd175cce5` |
| [净源码清单](iroh/provenance/source.sha256)的 SHA-256 | `7daa93f80bf631b8c289632de29c3d61c5c597ad026300692bf4c0048f2ae3b4` |

净源码清单按相对路径排序，逐文件记录 SHA-256；涵盖所有保留的发布文件和补充许可证，不含 `provenance/` 自身。原包全部文件清单在 [crate-files.sha256](iroh/provenance/crate-files.sha256)。

### 相对原发布包的全部差异

- 仅两处 Rust 源码改变：`src/socket/remote_map/remote_state.rs` 应用生产候选 + fix1；`src/socket/remote_map/remote_state/path_watcher.rs` 仅应用生产候选。其它 `src/**` 和 `build.rs` 均逐字保留。
- 未引入社区新增测试、`mod selection_tests`、`experiment_status`、实验导出、屏障或 `selected-path-experiment`。两文件分别与已审 fix1/after 快照及去探针 watcher 逐字核对，且独立重放补丁链核对通过。
- 生产包不附上游示例和集成测试；因此仅从规范化 `Cargo.toml` 删除 `[[example]]` / `[[test]]` 表。所有依赖、feature、lib、build 和包元数据保持；`Cargo.toml.orig` 作为发布追溯原件保留，不参与构建。
- 未复制原包 `Cargo.lock`、`DEVELOPMENT.md`、`docs/**`、`examples/**`、`tests/**`、`release.toml`。未复制 registry `.cargo-ok`、缓存、target 或任何实验树。
- 原包只附 `LICENSE-BSD3`，原样保留 Tailscale 版权；另从发布 commit 的仓库根补齐 [LICENSE-MIT](iroh/LICENSE-MIT) / [LICENSE-APACHE](iroh/LICENSE-APACHE)，不修改原 `MIT OR Apache-2.0` 声明或源码版权。补充文件摘要分别为 `f169adb8124d3b005416d8485d00777c9a7bdd9099982c52a4493f9732e6d050` / `903131e2786f073a942fbf8fae122d9e576e4dad758c6da7f9f2ba58fd8611ab`。
- 新增 `provenance/` 的两个补丁与两份摘要清单。上游 README 原样保留，其中指向未附带开发资料的链接沿用上游语境。
- 根 `Cargo.lock` 只移除 iroh 的 registry source/checksum，版本及依赖列表不变；path 包由上述源码清单校验。其余 677 个包的锁记录完整保留。`deny.toml` 不变，unknown-git 仍 deny、allow-git 仍为空。

### 复现

在独立临时目录解开 checksum 匹配的发布包；从仓库根执行以下命令（`source_dir` 为解包后的 `iroh-1.5.0`，不要使用 Cargo 共享 registry 目录）：

```sh
sha256sum "$archive" # 必须等于上表发布包 checksum
patch --batch --fuzz=0 -p1 -d "$source_dir" < vendor/iroh/provenance/production-candidate.patch
patch --batch --fuzz=0 -p1 -d "$source_dir" < vendor/iroh/provenance/fix1.patch
python3 - "$source_dir/Cargo.toml" <<'PY'
from pathlib import Path
import re, sys
p = Path(sys.argv[1])
p.write_text(re.sub(r'(?ms)^\[\[(?:example|test)\]\]\n.*?(?=^\[|\Z)', '', p.read_text()))
PY
for license in LICENSE-MIT LICENSE-APACHE; do
  curl --fail --location "https://raw.githubusercontent.com/n0-computer/iroh/ea3bbb6ab41fa23816d7f9e3220ab77d444435b2/$license" -o "$source_dir/$license"
done
manifest="$PWD/vendor/iroh/provenance/source.sha256"
(cd "$source_dir" && sha256sum -c "$manifest")
(cd vendor/iroh && sha256sum -c provenance/source.sha256)
```

以上校验清单中的文件构成保留集合；原包其余文件按上一节省略。社区来源校验还须核对固定 commit 的两文件生产差异，扣除未引入的 `selection_tests` 声明，再应用 fix1，不能以活动分支代替。

### 维护与退出条件

由 GleanIt 维护者维护此窄补丁；改动必须重新记录来源、净源码摘要、增量及独立 review。不能直接升级到未修该问题的 1.6/main，也不能通过放宽 DirectIp 或权限来替代修复。

待官方发布包含逐连接选路与状态失败保护的版本，先独立核对等价行为，跑相同 keys/data/Ingress 回归、失败路径证据和默认多 peer 矩阵；全部通过且维护者批准后，统一移除 path patch/vendor 并固定新版本。不能只因版本号更新就退出。

本次限定整合的证据与未完成门禁见 [整合报告](../.opencode/plans/2026-12-07-iroh-integration-report.md)。源码候选批准与局部门禁均不代表默认矩阵、完整新版本或发行通过。
