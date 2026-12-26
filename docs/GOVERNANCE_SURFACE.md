# 管理页：版面、交互与接口

管理页用来看他是谁、他记得什么，也能改往事、管设备。想和他聊天，打开编程工具。

本文是网页版和 Linux 桌面版共同的规范：先讲每一页回答什么，再讲版面与交互，最后是它和后台程序之间的接口。视觉数值一律取自 `packages/design-system`，这里不重复。

## 1. 每一页回答什么

| 问题 | 页 | 能做的事 |
| --- | --- | --- |
| 他现在是谁？最近变了什么？ | 他 | 看名字、自述、核心价值与性情，每一条都看得到来历；改自述；看每一次变化从哪些相处里来；调整他什么时候可以先开口 |
| 他眼里的我是什么样？ | 我 | 看他记下的偏好与事实；改、不主动提、抹除；写下不离开这台机器的词；看上次送出去的样子，选回想前抹不抹 |
| 我们走到哪了？ | 我们 | 看约定、共同经历与共同的承诺；亲手写一条；改、不主动提、抹除；调节他更迎合「他自己」还是「我们」 |
| 他记得那件事吗？记对了吗？ | 往事 | 搜索，看来历；改、不主动提、抹除 |
| 他无论如何不做什么？ | 底线 | 只看：每条写了什么、什么时候立的、为什么 |
| 他接上了哪些工具？每个能看多少？ | 工具 | 拨每个工具的六个开关；看评分或担保的理由，匿名打一份；看四项检查：送核心、送往事、收信号、压缩后不丢 |
| 哪些设备上有他？丢了怎么办？ | 设备 | 看设备与同步状态；吊销 |
| 这条是谁、什么时候写的？ | 记录 | 按时间看每一次写入 |

第一眼看到的是总览，回答三件事：接了哪些工具、有没有事等你、同步得怎么样。

名字、自述和底线由他自己写，经编程工具里的 `myself` 工具改动。管理页可以改自述：旧的一版留在记录里，下次开场会告诉他你改过。名字和底线没有修改入口。

## 2. 版面

每一页先回答「此刻想知道什么、下一步想做什么」，再决定结构。

### 2.1 骨架

三栏，各有固定职责：

| 栏 | 内容 | 说明 |
| --- | --- | --- |
| 左：导航 | 八页的入口；有事的那一页旁边有一个琥珀色信号词（「N 处」「未接上」「落后」），带读屏文字 | 不透明的底色（`#161827`）；当前页有一条 1.5px 的主墨色线 |
| 中：正文 | 当前页 | 与两侧栏同一块底色，用 1px 分隔线分开；背景不加光效 |
| 右：出处 | 当前选中条目的来历 | 没有选中时显示这一页的一句话说明 |

窄屏（≤ 900px）：导航收成顶部一行可横向滚动的入口；出处栏移到正文下方，跟随选中条目出现。

### 2.2 每一页的结构

- **总览**：居中的名字与「相处第 N 天」；下面三格是工具、等你的事、同步。等你的事只算他的变化和后台任务里要你决定的改动；没有时写「没有事在等你」。
- **他**：上半是核心价值，每格一条，有编号、陈述和起始时间；下半是「最近的变化」，每条可以展开看依据。性情列在核心之后，字号小一级。最后是「他独处时」：左栏是上次回想、上次出去读和读到的内容，右栏是他好奇的事和下次想先提的一件事。节律写成两句话，选择嵌在句子里：「他见面时［可以先提一件事｜等我先说］」「他不打扰你的时候［随时｜夜里｜上班时］」。
- **我**：两栏，左边是偏好，右边是事实。选中一条，出处栏写明它来自哪次相处、有没有被改过。
- **我们**：上半是共同的承诺；下半是一根横向刻度，左端「他自己」，右端「我们」，下限处有一条不能越过的线。全站只有这一根滑杆。
- **往事**：左列是搜索框、分段控件（全部、不主动提、已过期）和分页结果；右侧是选中条目的全文、来历、生效时间与三个动作。
- **底线**：全部只读。上面是「他给自己立的」，选中一条，出处栏写明立下的时间和他写的原因；还没有时写「他还没有立下底线」。下面是「自带的约束」，装好就有，他也不能改。
- **工具**：接上的工具每个一行，四格对应四项检查。通的写「通」，不通的写「不通」和下一步怎么做。没接上或没安装的只占一行，写明下一步（`glit connect`）。每个工具写明信不信得过：满 20 份写分数、五档人数与勾得最多的理由，不满写由我们担保和凭什么。评分只在点「取最新的」时去取；打分前列出会送出的全部内容，半天内匿名送出，送出前可以收回。
- **设备**：这台设备在最上，其余按最近在线排序；吊销需要再次确认。
- **记录**：时间线，按天分组，每条一行：时间、动作与对象；选中后出处栏显示完整内容。

### 2.3 动作

- 动作都是描边按钮或文字链接，全站没有白色主按钮。
- 条目上的三个动作固定为：**改**、**不主动提**、**抹除**。「抹除」必须二次确认，并说明它会从所有设备上消失且不可恢复。
- 写操作成功后，被改的那一条就地更新，并在出处栏追加一行「刚刚由你修改」。不弹提示条，不跳转。
- 文本输入只有这几处：往事搜索、改一条时的文本、写一条「我们」、改自述、不离开这台机器的词、口令、匿名反馈。没有一处是对他说话。

### 2.4 状态与颜色

颜色只表示语义，并且总带着文字。状态用文字或版式表达，不用圆点；中性的用次要色文字，需要你处理的用琥珀色文字。

| 颜色 | 含义 | 出现的位置 |
| --- | --- | --- |
| 冰蓝（身份色 `#9097F5`，晨光 `#4950C2`） | 已生效、已验证、通 | 通的检查项、已同步 |
| 琥珀 | 需要你、是你说的、不通 | 等你的事、不通的检查项、由你亲手改过的条目 |

联系不上后台程序时，保留上一次的内容，在导航上方显示一行琥珀色状态词与下一步（在终端运行 `glit up`），所有写动作不可用。

## 3. 接口

管理页经本机认证通道调用后台程序，不另开端口。共二十一个方法：十一个读，十个写。

请求体形如 `{"method": "<方法名>", "params": {…}}`，响应体形如 `{"kind": "<方法名>", "data": {…}}`，失败时是 `{"kind": "error", "data": {"code": "…", "detail": "…"}}`。时间一律是毫秒时间戳。

### 3.1 读

| 方法 | 参数 | 返回 |
| --- | --- | --- |
| `sea_overview` | 无 | `SeaOverview` |
| `sea_self` | 无 | `SeaSelf` |
| `sea_user` | 无 | `SeaUser` |
| `sea_us` | 无 | `SeaUs` |
| `sea_memories` | `{query?, state?, cursor?, limit?}` | `{items: MemoryItem[], next_cursor: string \| null, total: number}` |
| `sea_memory` | `{id}` | `MemoryDetail` |
| `sea_baseline` | 无 | `Baseline` |
| `sea_hosts` | 无 | `{hosts: HostView[]}` |
| `sea_devices` | 无 | `DevicesView` |
| `sea_audit` | `{cursor?, limit?}` | `{items: AuditItem[], next_cursor: string \| null}` |
| `sea_private_terms` | 无 | `{terms: string[]}` |
| `sea_products` | 无 | `ProductsView` |
| `sea_sent` | 无 | `{hide: boolean, last: {at_ms, hidden, text} \| null}`：回想前抹不抹，和上次送出去的样子 |

`state` 取 `active`（默认）、`muted`、`expired`、`all`。「我」页两栏的每一条都是往事，所以 `sea_memory` 与三个写方法对它们同样适用。`limit` 默认 50，上限 200。

### 3.2 写

| 方法 | 参数 | 返回 |
| --- | --- | --- |
| `sea_entry_update` | `{id, text}` | `{id, audit_seq}` |
| `sea_entry_mute` | `{id, muted}` | `{id, audit_seq}` |
| `sea_entry_erase` | `{id}` | `{id, audit_seq}` |
| `sea_entry_add` | `{about: "user" \| "us" \| "world", text}` | `{id, audit_seq}` |
| `sea_self_write` | `{about}` | `SeaSelf` |
| `sea_host_access_set` | `{host, category?, allowed}` | `{hosts: HostView[]}` |
| `sea_product_act` | `{product: "jellit" \| "sayit", act}` | `ProductsView` |
| `sea_private_term_set` | `{text, keep}` | `{terms: string[]}` |
| `sea_sent_hide_set` | `{hide}` | 同 `sea_sent` |
| `sea_focus_set` | `{self_weight}` | `SeaUs` |
| `sea_rhythm_set` | `{speak_first, quiet_hours: [开始, 结束] \| null}` | `SeaSelf` |
| `sea_device_revoke` | `{device_id, passphrase}` | `DevicesView` |

`sea_host_access_set` 不给 `category` 表示看过了、就这样。`sea_private_term_set` 的 `keep` 为假是去掉这个词。

`ProductsView` 是 `{products: ProductRow[], open: string | null}`。每款产品一行：状态、一句说明、要核对的六位数、上一步没成的原因，以及此刻能按的按钮，都由后台程序写好，网页与各个桌面端照着画。`act` 取按钮上写的那个：`connect`、`renew`、`link`、`same`、`different`、`pause`、`resume`、`disconnect`、`cancel`、`forget`。`open` 不为空时，界面在浏览器里打开它：这是后台程序在本机开的一次性地址，用户在账号服务上同意之后回到这里，授权码和令牌都不经过界面。`waiting` 为真时隔两秒再读一次。`sea_product_act` 的答复以 `sea_products` 为 `kind`。

写方法都由你在管理页上亲手触发，按你本人的意思处理。无参方法的请求体可以不带 `params`。

口令至少 8 个字符，用来锁住根密钥。设过以后，磁盘上只留根公钥；导出恢复包、吊销设备、批准新设备（`glit pair approve`）和第一次登记账号时才用口令解开它，平时启动不需要。

只有设过口令时，`sea_device_revoke` 才核对 `passphrase`，界面按 `DevicesView.needs_passphrase` 决定要不要问。口令不对时错误码是 `PASSPHRASE_MISMATCH`。

### 3.3 载荷

```text
SeaOverview {
  agent:    { name, since_ms }
  counts:   { core_values, about_user, memories, muted }
  pending:  { disclosures, approvals }
  hosts:    [{ host, name, connected, last_seen_ms | null }]
  sync:     { state: "local-only" | "synced" | "behind", cloud_url | null, devices, last_synced_ms | null }
}

SeaSelf {
  identity:     [{ id, label, text, layer, since_ms, source }]
  core_values:  [{ id, statement, rationale | null, since_ms, evidence_count, source }]
  temperament:  [{ id, statement, since_ms, source }]
  changes:      [{ id, target_id, summary, at_ms, acknowledged, evidence: [{ episode_id, host, at_ms }] }]
  lately:       { last_reflected_ms | null, last_explored_ms | null, curious: string[], bring_up | null,
                  read: [{ id, text, at_ms }], speak_first, quiet_hours: [开始, 结束] | null }
  elsewhere?:   [{ version, device_id, at_ms, identity }]   // 别的设备上另一版名字或自述；没有时不带这个字段
}

SeaUser {
  preferences: [{ id, statement, since_ms, by_owner, muted }]   // USER_PREF 层的往事
  facts:       MemoryItem[]
}

SeaUs {
  moments:   MemoryItem[]      // 约定、共同经历与默契，最近的在前
  relations: [{ id, peer, commitments: string[], their_model: string[], trust }]
  focus:     { self_weight, us_weight, floor_self, floor_locked }
}

MemoryItem {
  id, text, layer, topic | null,
  since_ms, valid_until_ms | null,
  muted, untrusted, by_owner,
  source: Source
}

Source {
  kind: "owner" | "owner_evidence" | "self" | "host" | "reflection" | "explore"
      | "sayit" | "jellit" | "import" | "system",
  label      // 一句人话，例如「你在 Claude Code 里说的」
}

MemoryDetail = MemoryItem + {
  supersedes | null,
  history: [{ at_ms, action: "created" | "corrected" | "muted" | "unmuted" | "expired", by }]
}

Baseline {
  directives: [{ id, title, text, since_ms, why }],   // 他给自己立的
  deployment: [{ id, title, text, since_ms, why }]    // 自带的约束，why 为空
}

HostView {
  host, name, installed, version | null, connected,
  checks: [{ key: "core" | "recall" | "signal" | "compaction", ok, detail }],
  access: { myself, about_you, us, past, products, write, origin: "default" | "carried_over" | "chosen" }
}

DevicesView {
  this_device: { id, name, added_ms },
  devices:     [{ id, name, added_ms, last_seen_ms | null }],
  hub:         { url | null, connected },
  needs_passphrase
}

AuditItem { seq, at_ms, kind, summary, actor: "self" | "owner" | "owner_evidence" | "arbiter" | "import" | "system", entry_id | null }
```

`actor` 为 `self` 表示这一条是他自己写的。`by_owner` 为真表示这一条由本人亲手写过或改过，界面上用琥珀色标记「你说的」。

### 3.4 每个工具的开关

开关记在本机的 `hosts/access.json`，拨了立刻生效，不同步到别的设备。

| 开关 | 开着时 |
| --- | --- |
| `myself` | 看得到他的名字、自述、底线、核心与性情 |
| `about_you` | 看得到关于你的偏好与事实 |
| `us` | 看得到你们的约定、共同经历与关系 |
| `past` | 看得到其余往事 |
| `products` | 看得到从 SayIt、JellIt 来的内容 |
| `write` | 能记下新的、改已有的、让他改自己 |

默认值：

- `glit connect` 认得的四个（Claude Code、Codex、OpenCode、DeepSeek Harness）：`products` 关着，其余开着。
- 别的工具，和没有写明自己是谁的调用：只开 `myself`。第一次出现就会列在这一页。
- 有这组开关之前就接上的：第一次启动新版本时六项全开，标成 `carried_over`，页面请你看一眼。范围不会变宽也不会变窄，拨过或点「就这样」以后标成 `chosen`。
- 文件读不懂时，全部工具按「别的工具」处理。

一次调用属于哪个工具，先看编程工具钩子登记的那一次，再看 `glit mcp --host <名字>` 写明的名字。

## 4. 各端落地

- **网页版**（`surfaces/web`）：随安装包提供，由后台程序托管，`glit open` 打开。直接引用 `packages/design-system` 的 tokens 与组件。
- **Linux 桌面版**（`surfaces/linux`）：GTK4 + libadwaita，页、动作与状态和网页版一致。需要从源码构建，不在安装包里。
- **macOS**（`surfaces/macos`）：一个窗口，第一次打开时登记登录自启并接上编程工具，之后用来打开管理页、重新接上或停用；下半是「送出去之前」，与「我」页那两段一致。
- **Windows**：安装包带托盘与开始菜单入口，都打开网页管理页。`surfaces/windows` 的窗口能打开管理页，也有「送出去之前」，不在安装包里。
