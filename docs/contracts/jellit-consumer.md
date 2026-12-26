# JellIt 连接

管理合同见 [Product connections](product-connections.md)。JellIt 只有一种接法：读用户做成了什么，也把他记得的交过去。

```sh
glit jellit connect      # 授权并建立连接
glit jellit link         # 两边各亮出六位数，一样才接上
glit jellit giving       # 逐条列出会交过去的内容
glit jellit pull         # 立即读一次并送一次；平时后台程序每五分钟做一次
glit jellit status | reauthorize | cancel
glit jellit disconnect   # 加 --local 只清掉这台机器上的，不联系 JellIt
```

用途是 `behavior_context`，授权恰为 `jellit.behavior.read` 与 `jellit.context.write`。JellIt 答 `503 not_ready` 时什么也没建成，可以 `cancel`。

也可以在管理页或桌面端的「工具」里点「接上」，六位数在同一处核对。

## 核对

`PUT /v1/reader` 先只送承诺；用户在 JellIt 里点「核对」之后才亮出读者公钥与随机数，两边各自算出六位数。
用户在这边说「一样」才钉住 JellIt 的库公钥；JellIt 那边也点过「一样」才收卡片，之前答 `403 product_operation_forbidden`。

## 交过去

- `PUT /v1/context` 每次送全部，至多 40 条；每条封给 JellIt 的库公钥，位置是 `jellit/card/<id>/context`，JellIt 的服务看不到内容。
- 挑哪几类由工具页的开关定，不含静音的、凭据、证件号、银行卡号。
- 用户在 JellIt 里删掉的，随 `GET /v1/behavior/events` 的 `context` 告知，记下以后不再送。
- `409 context_paused` 是用户在那边停用了：不送，下次再问。`412` 是换了钥匙：跟着作证换代，对不上就停写，等用户重新核对。

## 读回来

- `GET /v1/behavior/snapshot` 给出每件事的状态；做完或放下的带一份封给本机读者公钥的标题，位置是 `jellit/item/<id>/behavior`。
- 打开以后各成一条往事，来源记为 `jellit`。重新打开的、删掉的，连带的往事一起抹除。
- `events` 的游标跨连接续号；答 `cursor_too_old` 或 `cursor_ahead` 时以快照为准，从快照的位置继续。

## 断开

这边断开时先送一份空清单，再撤销连接，删掉读者钥匙、口信秘密与库公钥。用户在 JellIt 里断开时，下一次请求得到
`410 connection_gone`，本机照样清理。已经成为往事的留着。重新接要重新授权、重新核对。

验收入口：`cargo test -p gleanit-daemon --features product-test-support --test jellit_link`。
