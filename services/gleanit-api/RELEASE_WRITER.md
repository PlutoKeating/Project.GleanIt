# 官方发行写入合同 v1

仅在现有 `gleanit-api` 的 `/api/distribution/v1/writer/*` 接收写入。writer 只拿 `RELEASES` 和发行能力令牌，沿用 reader 的索引验证、同一内置 Ed25519 公钥、同 tag 清单解析和原生 R2 SHA-256 回读。发布端不需要 Cloudflare 账号令牌、S3 key、D1、业务桶、部署权或撤回权。禁止桶公开访问、生命周期清理、旁路写入及缓存 writer 响应。不要新建 Worker。

`2.1.9` 起全新命名发行仅接收 Linux x64 / arm64 两件 `gleanit-*` 运行时包及两件签名元数据。集合必须完整、无重复、无额外文件，旧包名不进入新 reader/writer。部署新 reader 前由现有受控管理员路径撤回旧两槽，不重置代数或删除历史回执；新包、reader 与正式 `/install` 同批切换。原签名对象与 GitHub 历史 tag 不变。

## 生产者接线

维护者本机按 [发版手册第 3 节](../../docs/RELEASE.md#3-本机打包与发布) 先公开 GitHub 归档，再提交 R2：

```sh
python3 scripts/release_producer.py r2 ~/.cache/gleanit-release/vX.Y.Z --tag vX.Y.Z
```

它按 tag 的提交与安装器公钥重新验证目录，以已公开 GitHub 发行的数字 ID 作 artifact ID 生成 plan，再调用 `scripts/release_writer.py publish`。只向 writer 提供 `GLEANIT_WRITER_ORIGIN`（默认 `https://gleanit.plutokeating.beer`）和发布能力 `GLEANIT_PUBLISH_TOKEN`（`scripts/release.sh` 从 Bitwarden 安全笔记 `gleanit-release` 的 `publish-token` 字段取出，与 Worker secret `RELEASE_PUBLISH_TOKEN` 同值）。writer 客户端不跟重定向，不拉外部 URL，不解析源码重造清单。每个 token 独立随机，publish、promote、withdraw、gc 四种能力互不相同（Worker secret `RELEASE_PROMOTE_TOKEN` 对应 Bitwarden 笔记 `gleanit-release` 的 `promote-token`）。

在同一窄前缀下：

| 方法 / 路径 | 能力 | 作用 |
|---|---|---|
| POST `begin/<tag>` | publish | body 是生产者原 plan；`X-Release-Sums` = 原始清单的 base64，`X-Release-Signature` = 原始单行 base64 签名文本。逐项校验同 tag、commit、完整包集合、摘要与两件元数据；建立不可变批次回执，写入两件签名元数据。 |
| PUT `file/<tag>/<name>` | publish | 仅收回执内的包；流式正文，`Content-Length` 等于 plan size；create-only PUT 传 R2 原生 SHA-256。复用字节须原生 SHA 与大小均相符。 |
| POST `commit/<tag>` | publish | 回读两件签名元数据，重验签名、整批原生摘要及大小、待保留槽。仅用当前 ETag 整体切索引。返回新索引，或同一批次仍在槽内的确认。 |
| POST `clean/<tag>` | publish | 只清该在槽批次回执记载的退场 tag，读取最新索引和退场批次的不可变回执。提交成功、清理成功分别确认。 |
| POST `promote/<tag>` | promote | 只接受当前 preview：先核对未被禁发、回读该槽全部对象，再按当前 ETag 写 `stable=preview`、`preview=null`，代数加一、`lastSequence` 不变。该 tag 已是 stable 且没有 preview 时视为重放，原样返回。被替下的旧 stable 之后可由 `gc` 清理。 |
| POST `withdraw/<tag>` | withdraw | 先记永久禁发标记，再条件推进代数且清空匹配槽；也可封禁未完成批次。不改其他槽或 GitHub。409 时重试同一 tag；收到 200 后回读公开索引。 |
| POST `gc/<tag>` | gc | 无需另发新版。只处理回执准入代数已经过期且当前两槽均未引用的 tag；删前核对全部已存在的列名对象、writer 归属标记、原生 SHA 和大小。不遍历/删除未知键、回执、墓碑或业务数据。 |

全部端点要求 `Authorization: Bearer <对应 token>`。只在 200 后确认对应阶段；中断从原 run、同一 artifact 重试整条 runner 命令。只读和写入路径不以 GitHub、npm 或另一产品的私有实现作依赖。

## 初始化、轮转与失败恢复

仅为**全新、已确认空的发行专桶**由维护者一次性 create-only 写入 `channels.json`：

```json
{"schemaVersion":1,"product":"gleanit","generation":1,"lastSequence":0,"stable":null,"preview":null}
```

索引缺失、损坏、缺序号水位均拒绝写入，不能自动初始化；非空旧桶须先核对及迁移历史回执/禁发记录，不允许用空索引覆盖。`generation` 是每次成功变更的代数；`lastSequence` 只在新批次成功发布时加一，撤回不降低。首次仅填 preview，再发则旧 preview 进 stable，新版进 preview。若 preview 已撤且尚有 stable，保留该 stable；后缀和 run/artifact ID 不决定序号。

`writer/v1/receipts/<tag>` 钉住原始计划及准入代数。两个批次竞争同一代时只有一个能提交，另一个过期后不能自动换代重播，须维护者处置（新批次使用新 tag）。索引推进后，迟到的同 tag 提交只能确认仍在槽的相同回执，不能轮转或复活。`writer/v1/withdrawn/<tag>` 与回执永久保留。撤回期间 CAS 失败不算撤回完成；不允许手工回滚/删除索引或回执。有在途 PUT 时待传输停止再独立 GC；保留原件、人工确认归属后才处理冲突对象。

```sh
python3 scripts/release_writer.py withdraw v2.1.6    # 仅运维，先确认目标环境与 tag
python3 scripts/release_writer.py gc v2.1.6          # 不需发布产物与发布能力；不推进代数
```

## 本次切换验收

运行 `python3 -B scripts/tests/release_producer_test.py -v`，并在本目录运行
`npm run typecheck && npm test -- test/release-writer.test.ts test/release-delegation.test.ts`。
合成夹具使用临时 Ed25519 密钥、实际 producer/writer、workerd/R2 和安装脚本，覆盖两架构 inventory、轮转、签名与摘要失败、并发、幂等重试、撤回、清理和真实下载。

新正式原件可用 `bash scripts/tests/official_release_final.sh public "$WORK/releases"` 下载和验签；默认验证 v2.1.9。
历史发行的原始验收脚本与命令见 [v2.1.8 的合同](https://github.com/PlutoKeating/Project.GleanIt/blob/v2.1.8/services/gleanit-api/RELEASE_WRITER.md)，不得用新包名重标历史签名。

既有生产环境的签名钥、发行专桶和三个隔离 capability 保持不变。本次不轮换名字无关的 secret。
维护者先在新签名包就绪后撤回旧槽，保留历史高水位；随后部署新 reader/writer、批准新批次、发布同阶段的安装脚本并回读正式域。任何阶段缺少真实回读都记录为未完成。

## 2026-12-03 生产控制面启用证据

- 源码与远端：从 `main` 的 `1765287ed8c1484d0e5af273335545fbe4c327c8` 原子快进 `origin/main`、`origin/release/gleanit-worker-prod` 与 Pages 生产分支 `origin/feature/product-family`；没有创建或推送 tag。
- 上线前门禁：`gleanit-api` 69 个测试、TypeScript typecheck、Wrangler production dry-run 通过；官网 `build:pages` 生成 33 页并通过 5 个产物测试；发行适配器 8 个测试与 6 项文档门禁通过。
- GitHub environment：创建 `gleanit-official-release`，required reviewer 仅 `PlutoKeating`（用户 ID `62868186`），自审允许、管理员绕过关闭，部署策略仅一条 tag 规则 `v*`。Environment secret 只有 `GLEANIT_PUBLISH_TOKEN`。
- 能力轮换：重新生成三个互不相同的 32 字节 base64url 能力；Cloudflare Worker secret 分别为 `RELEASE_PUBLISH_TOKEN`、`RELEASE_WITHDRAW_TOKEN`、`RELEASE_GC_TOKEN`，GitHub environment 的 publish 能力与 Worker 同轮写入。过程未读取旧值，临时文件以 `0600` 创建并在写入后销毁；撤回与 GC 能力未进入 GitHub。
- Worker：生产版本 `f83b4659-d02e-4d46-a22f-d9d215bb8627`，tag `1765287e`，部署消息钉住完整提交。回滚点为能力轮换完成、代码仍为上一版的 `4ce1963a-125e-4caf-a87f-768f9188543f`。中间版本 `e9eed4ae-0756-4a6a-aec0-801a96526322` 的部署消息误记了完整提交，随即由正确版本替换；两次部署均未调用发行写接口或改 R2。
- Pages：生产部署 `c3556588-6212-4ca0-a170-3460ee3c1eae` 来自 `feature/product-family@1765287e`；前一生产回滚点为 `6d9fb6f3-faf4-46b0-b876-b646098ecb6e`（`4da4bfe`）。正式域 `/install` 与当前 `scripts/install.sh` 逐字节一致，SHA-256 为 `a5d7223b8be3c9f73f837d89e482cf4106744e9256a617d0dfc891d118dee02f`。
- 正式域回读：匿名 `POST /api/distribution/v1/writer/begin/v9.9.9` 返回 401；`/api/releases` 保持 generation 3，stable=`v2.1.5`（sequence 1、15 件），preview=`v2.1.6`（sequence 2、15 件）；两架构频道均保持对应 tag。未使用 publish 能力发批次，未执行 withdraw/GC，未调用 R2 put/delete，现有索引与对象不变。
- 证据边界：本次没有创建未来 tag，因此没有 `publish-github` 与 `publish-r2` 在新 tag run 中各自成功的运行证据；workflow 合同与本地真实原件演练不能替代这项线上证据。
