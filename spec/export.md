# 公开导出 v1（`gleanit.export.v1`）

`glit export` 的 ZIP 里有一份给别的程序读的 `open/gleanit.jsonl`：UTF-8，一行一个 JSON 对象，不加密，不需要口令，也不需要 GleanIt。任何实现按这份说明写出同样的文件，`glit import --open` 就能读回。

样本：[`vectors/export_v1.jsonl`](vectors/export_v1.jsonl)。现成的读取程序：[`conformance/export.mjs`](conformance/export.mjs)。

## 1. 读的规则

- 第一行 `type` 是 `header`：`format`、`exported_at_ms`、`name`（他现在的名字）、`counts`（每一类有几行）。读完核对行数，对不上就是文件不全。
- 其余每一行用 `type` 分类，次序不作数。遇到不认识的类别，读的人留着不动；写的人不得改动已有类别的含义，要改就升 `v2`。
- 时间都是 Unix 毫秒（UTC）。`null` 表示没有。`invalid_at_ms` 不是 `null` 的，是已经被替换的旧说法，留着给人看来历。
- 已经抹除的内容不在里面。

## 2. 类别

| `type` | 是什么 | 主要字段 |
|---|---|---|
| `identity` | 名字（`id` 为 `name`）与自述（`id` 为 `soul`） | `id` `label` `value` `authority` `provenance` |
| `line` | 他自己立的底线 | `id` `title` `content` `why` `created_at_ms` |
| `constraint` | 随程序出厂的约束。读回时用那时程序自带的 | 同上 |
| `value` | 看重的（`SELF_CORE`）与性情（`SELF_SOFT`） | `id` `statement` `rationale` `authority` `valid_from_ms` `invalid_at_ms` `provenance` |
| `relationship` | 与某个人或 agent 的关系、约定 | `with_peer` `kind` `shared_commitments` `my_model_of_them` `their_model_of_me` `trust` |
| `memory` | 一条往事 | `id` `kind` `topic` `content` `about` `triggers` `muted` `untrusted` `authority` `valid_from_ms` `invalid_at_ms` `provenance` |
| `episode` | 哪一次相处，只有编号、时间、渠道 | `id` `channel` `session_id` `started_at_ms` |
| `focus` | 自己与关系各占多少分量 | `weights` |
| `grant_given` `grant_received` | 授权，由原来的钥匙签名。读回时不带，要重新授权 | `grantee_peer` `fields` `scope` `expires_at_ms` |
| `private_term` | 送往云端模型前要抹掉的词 | `text` |

`memory` 的取值：

- `kind`：`fact`、`episode`、`procedure`、`feedback`。`about` 含 `user` 是关于你的，含 `us` 是你们之间的。
- `triggers`：别的说法，凭它们也想得起这一条。
- `muted` 为真：不主动提，问起时仍然找得到。`untrusted` 为真：没核实过出处，只当参考。
- `provenance`：`written_by` 是谁写的（`owner` 你亲手写的，`owner_evidence` 有你原话作证，`self` 他自己写的，`arbiter` 从相处里长出来的），`source_event_ids` 是凭哪几次相处或哪份文件，`supersedes` 是替换了哪一条，`dependencies` 是来自哪个外部对象。

`authority` 从高到低：`ROOT`、`OPERATOR`、`SELF_CORE`、`RELATION`、`SELF_SOFT`、`USER_PREF`、`MEMORY`、`CONTEXT`、`UNTRUSTED`。`mutability` 是这一条改起来要多少证据；给 `glit import --open` 用的文件要带上它，照样本写即可。

## 3. 同一个 ZIP 里的别的东西

| 路径 | 是什么 |
|---|---|
| `海/*.md` | 给人读的 |
| `open/graph.json` | 检索图，eWave v2 快照。读不读都不影响上面的内容；GleanIt 读回时用它省去重建 |
| `.gleanit-spine/`、`.gleanit-recovery/` | 加密的签名历史与恢复包，用口令以原来的身份恢复 |

## 4. 读回之后

`glit import --open <导出.zip 或 .jsonl>` 放进一个空目录：内容一条不差，身份、钥匙与签名历史是新的，变更记录从「从公开格式的导出读回」开始。想以原来的身份继续，用口令恢复。
