# iroh 1.5.0 生产补丁接入 brief

## 任务与边界

将已批准的固定 Draft #4717 两文件生产补丁及 fix1 接入 GleanIt，保持 DirectIp、授权、期限和业务代码不变。用户本次明确授权优先于 peer-connectivity 计划尚未更新的“复审中”状态；本任务不改该计划。

Owned：根 Cargo.toml/Cargo.lock 的精确版本、path patch、workspace exclude；vendor/iroh/**、vendor/README.md、vendor/.gitignore；根 README.md 的补丁说明链接；本 brief 及同名 report。其余只读。不提交、推送、部署、改安装版、运行四 peer 或派子代理。

## 真实 before

- 分支：`fix/peer-connectivity-20261207`；HEAD：`4010723efdecda6a787bd1336e1645636073aaef`。
- 证据目录：`/tmp/opencode/iroh-integration-1ck8sgch`；`before/` 保存实际 Cargo.toml、Cargo.lock、README.md，不能用 HEAD 冒充工作区基线。
- `status-before.txt` 使用 `--untracked-files=all`，实际 264 个文件条目（目录折叠计数与此不同）。既有改动全部保留。
- `workspace-before.json` 保存全部 tracked/untracked 非忽略文件 SHA-256，摘要 `8f9f0db4a691648d6d70c4e985794458f28ec3adad2c7efad7addbb18ab88330`；`tracked-before.patch` 保存 HEAD 到实际工作区已有差异。
- 实验原件只读：`/tmp/opencode/iroh-selected-experiment-1x1ali`；fix1 SHA-256 `7e31ce87d6ae186083681a54ef851f81b1d73c2bbc02404f421c73bcd175cce5`。

## 依赖顺序与验收

1. 校验发布 crate checksum，独立重放 production-candidate.patch → fix1.patch；两生产文件与已审去实验快照逐字相同。保留源码/版权/必要追溯材料，精确 `=1.5.0` + `[patch.crates-io]`，排除 workspace membership。记录相对发布包的全部差异，不放宽 deny。
2. 使用唯一现有 target，统一 `CARGO_INCREMENTAL=0 TMPDIR=/tmp/opencode`。运行 `cargo metadata --locked`、`cargo deny check licenses bans sources`、`cargo build --locked -p gleanit-daemon --bins`；核对所有其它锁包 version/source/checksum 不变。读取测试后跑 keys 默认/direct、data direct-only、Ingress 最小路径和 path_wait；失败不改他人测试。日志保存在独立证据目录，不复制大 binary。
3. `git diff --check`、文档链接、源/锁/边界校验，保存真实 before→after 独立增量 patch/sha；交 controller 安排独立 review，再由 controller 跑默认矩阵。本任务限定门禁通过也不代表完整产品或发行完成。

## 当前状态

已完成生产接入、精确来源/锁/补丁链核对、真实默认构建、deny、限定回归与文档校验。keys 两配置各 23、Ingress 各 12、data 四项通过；path-wait 四项在两配置各一次因旧夹具要求 selected=0 而失败（共 74 passed / 8 failed，不报全绿），测试未修改。

冻结的实际 before→after 实现增量为 `/tmp/opencode/iroh-integration-1ck8sgch/integration.patch`，SHA-256 `e8f2a740d4efc0c13390344a85522845a2f75727858bdf8d5a44bdbe9e14a80e`；正向/反向 apply check 均 0。增量不含本 brief/report；证据与待 owner 处理的精确失败见 [report](2026-12-07-iroh-integration-report.md)。下一步由 controller 安排整合 review、旧测试夹具迁移和默认矩阵，尚未发行。
