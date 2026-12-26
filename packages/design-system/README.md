# GleanIt design system

> 海不被一朵浪改变。

正式产品入口是 Linux 上的 `glit`、`gleanitd` 与 Coding Agent 宿主接入；官网、回环 Web 与 Linux GTK 只提供安装说明和低频治理，不承担对话、模型调用或远程明文数据访问。

官网与本机治理面共享 `styles.css`、本地字体、光效和 `scripts/theme.js`。外观选择只有 `dark | morning`，默认 `dark`；用户显式选择后，系统外观不会覆盖。旧版本存下的 `light` 只在首次读取时作为 `morning` 的别名并立即改写。官网、回环治理 Web 的浏览器来源及 Linux GTK 的桌面配置互不共享偏好。下文描述默认的深色主题；2026-12-12 起配色、字体与字标统一到 eWave 产品家族定稿（见下文「产品家族统一」）。

来源锁定 `profile-readme@bee7e7bd17dbdf5f2da674034c3d5265c735d0a2`，目录 `Quetzalcoatl design system/` 的 Git tree 摘要 `e08476f2e00d3a63790d2c29d8abe52e56b11964`。产品组件、复制控件、主题偏好与原生映射随 GleanIt 提交版本锁定；回退基线 `15a0a82a`。见[逐面验收用例](THEME-QA.md)。

`SHA256SUMS` 覆盖 GleanIt 实际使用的入口、全部 CSS、脚本、字体及字体许可证。它的路径相对仓库根目录；从仓库根执行 `sha256sum -c packages/design-system/SHA256SUMS` 核对该提交的文件。

2026-12-06 本仓产品派生版本统一使用 `--gleanit-*` tokens、`.gleanit-*` 类、`data-gleanit-*` 属性及 `window.GleanItOptics`，数值不变。上游来源目录名与提交保持原事实；本次不更改 SayIt/JellIt 的外部设计契约。官网与本机治理消费者须在同一发布阶段同步这些标识。

## 发布来源清单

Git tree object ID `e08476f2e00d3a63790d2c29d8abe52e56b11964` 是 Git 对象 ID，不是 SHA-256。2026-11-28 的历史导入提交是 `52c6cd5b3e49cf34481a4f807ae0a9dfe65a484b`；发布来源仍是完整的 `bee7e7bd17dbdf5f2da674034c3d5265c735d0a2`。当前 GleanIt 制品明确包含产品例外：`components/components.css`、`styles.css`、`tokens/base.css`、`tokens/colors.css`、`tokens/optics.css` 是治理面扩展，`scripts/theme.js` 与 `tokens/product.css` 是新增产品文件。其余列出的上游文件保持获批字节。2026-12-12 按 eWave 产品家族定稿统一配色、字体与字标，`components/components.css`、`tokens/colors.css`、`tokens/morning.css`、`tokens/optics.css`、`tokens/product.css`、`tokens/typography.css` 随之改动，`fileSetSha256` 与 `SHA256SUMS` 已重算；上游 `tokens/morning.css` 与 `tokens/typography.css` 因此也成为产品例外。2026-12-26 `components/components.css` 加了工具评分的五档条与几处表单间距，`.gleanit-deflist dd` 加 `position: relative`（开关里看不见的勾选框以它定位，不再把页面撑长），摘要随之重算。下面的 `fileSetSha256` 锁定含这些已记录例外的本地发布制品，按排序后的 `path\0sha256\n` 行计算。

<!-- design-source-v1 -->
```json
{
  "schemaVersion": 1,
  "repository": "profile-readme",
  "directory": "Quetzalcoatl design system",
  "commit": "bee7e7bd17dbdf5f2da674034c3d5265c735d0a2",
  "gitTree": "e08476f2e00d3a63790d2c29d8abe52e56b11964",
  "fileSetSha256": "f959a2739354670c181cb2a315f71e9c3083f3e928a74c1085721c409ce897a3",
  "files": [
    {
      "path": "components/components.css",
      "bytes": 75423,
      "sha256": "e88fc1693d780462b438bb072267f1c1a0fc6e1e8dfc87c215715b2738eb8760"
    },
    {
      "path": "fonts/LICENSE-jetbrains-mono.txt",
      "bytes": 4524,
      "sha256": "403581b69dac5cff4079205e01c6b467e56af449ecbd7247693ddb1baafa005b"
    },
    {
      "path": "fonts/LICENSE-sora.txt",
      "bytes": 4382,
      "sha256": "1ec9623d38c445eb4dfe5fcc783e0f0ee728cc97ca157ce1f8cb2b3bf9d9b0d9"
    },
    {
      "path": "fonts/jetbrains-mono-latin-400-normal.woff2",
      "bytes": 21168,
      "sha256": "14425ba9c695763c1547f48a206b7aa60350a33ae23de09f0407877f3fcd89eb"
    },
    {
      "path": "fonts/jetbrains-mono-latin-500-normal.woff2",
      "bytes": 21832,
      "sha256": "cb182feeed4d798ff6961d3c79f7026279448fca0676438aaecb21f3fc39553a"
    },
    {
      "path": "fonts/sora-latin-400-normal.woff2",
      "bytes": 14724,
      "sha256": "98141d7eaa6e9ee35e0827d279018cd33c3e59c6650541ec7de1c692efd93942"
    },
    {
      "path": "fonts/sora-latin-500-normal.woff2",
      "bytes": 15056,
      "sha256": "edd010ebf2f4940b52d8b98296a499c0a783d838e427fa301c67f80959c1f441"
    },
    {
      "path": "fonts/sora-latin-600-normal.woff2",
      "bytes": 15000,
      "sha256": "fa9ab76f30510ad92153c6d6d72d0508884b85e9f0148abdfa963231b2a4845a"
    },
    {
      "path": "scripts/optics.js",
      "bytes": 3187,
      "sha256": "fb9166ba18f15dfe4674bf749c86fd6ce2c9de537634c2ca1bb92502cd505db6"
    },
    {
      "path": "scripts/theme.js",
      "bytes": 1205,
      "sha256": "e6c5dc065cb156494a36a9a42983d8ca59e7304578b7a00c6bd814e3aec0afbb"
    },
    {
      "path": "styles.css",
      "bytes": 345,
      "sha256": "08dd521be6e3d393fc646cec6858a213656f1ed5c59b09ff3c2b41dec55715ea"
    },
    {
      "path": "tokens/base.css",
      "bytes": 1424,
      "sha256": "f194b37786b34ecdb95c43cb0f170b4100e9ea3aeb9d496904d64e8f0d29fa95"
    },
    {
      "path": "tokens/colors.css",
      "bytes": 5208,
      "sha256": "1063174bcf4534c98a6f15893ea825ff943a8b8f0b2bf03ff3996cd385c8bedc"
    },
    {
      "path": "tokens/fonts.css",
      "bytes": 1292,
      "sha256": "1a6233a032aeb5ae708baf9a6ce8992ae133ec61385bfa239886537037290165"
    },
    {
      "path": "tokens/morning.css",
      "bytes": 2097,
      "sha256": "bc72e2cd8e4a47918495b95a9273ebfbd3692e5fcc2c57ed24af62ebfe88eb1f"
    },
    {
      "path": "tokens/optics.css",
      "bytes": 5015,
      "sha256": "f4e4bdf6ad4e575b79e1811d95f184fa610d7804e2842591e9f50b7a06f0fa1c"
    },
    {
      "path": "tokens/product.css",
      "bytes": 857,
      "sha256": "4f78ddb2e317b4505eeb464058d703449b18dfc7894961f005ef58818ba2c2a8"
    },
    {
      "path": "tokens/scale.css",
      "bytes": 4087,
      "sha256": "2c29e1087264fd963753e7e66bb3a72e68f4e59e3fe5ffc9e13f1f75f7c0eefa"
    },
    {
      "path": "tokens/typography.css",
      "bytes": 2966,
      "sha256": "c2fd45bc50c3f010f095a2fed14a08fea1fef574d94d5fba8595181d84394f8a"
    }
  ]
}
```

> **本目录是 GleanIt 产品仓库里设计系统的唯一副本。** 界面改动先改这里，再由官网与各端引用；不在产品代码里重述数值。

GleanIt 是我们的企业品牌设计系统。版式、光学与组件来自下文所述的来源；配色、字体与字标按 eWave 产品家族定稿统一。

## 产品家族统一（2026-12-12）

GleanIt 是家族里的深色产品。定稿只规定下面几项，其余版式与光学保持原值：

- **深色：** 底 `#161827`，文字 `#E9E7F2`，次要文字 `#A7A9BF`，分隔 `#2A2C40`，身份色 `#9097F5`（实心按钮底用 `#7C83F2`）。
- **浅色（`morning`）：** 底 `#F6F5F1`，墨 `#1B1A17`，次要 `#5E5A52`，分隔 `#ECEAE4`，身份色 `#4950C2`。
- **字体：** 拉丁与数字 Sora 400/500，中文 Noto Sans SC，多语言回退 Noto Sans / Noto Sans Arabic，全程无衬线；代码保留 JetBrains Mono。随包只带 Sora 与 JetBrains Mono 的 Latin 子集，中文与其他文字走系统里的 Noto（Linux 上通常名为 Noto Sans CJK SC，栈里两种名字都写了）。
- **字标：** 「Glean」用身份色、「It」用文字色，Sora 500，字距 -0.02em。
- **标志：** 卷起的浪在蓝紫色日食前（产品家族复古未来标志），源文件与位图见仓库根的 `design/brand/`。
- **状态：** 不用状态圆点。状态词是等宽文字，中性用次要色，需要人的用琥珀；导航旁的信号是琥珀短词。
- **背景：** 产品页面（官网、各端治理面）是纯底色，不放光学地平线，也不放橙、紫锥形光与暖色光带（原 `tokens/dusk.css` 已删）；层次只靠分隔线与留白。`.gleanit-optical-horizon` 只留给本目录 `Showcase.html` 演示原始光学。

身份色沿用历史 token 名 `--gleanit-ice`（信号「已验证、激活、焦点」），字标另有别名 `--gleanit-identity`。琥珀 `#E5A03D` 仍是唯一的提醒色。

页面底是深靛 `#161827`，没有灰色卡片，没有彩色色块。光只以两种方式出现：一片固定在视口里、几乎察觉不到的冰蓝与钨丝琥珀色光晕；以及物体边缘接住这片光时出现的 1px 高光线。内容在光上滑过，光自己不动。

**来源：** 本系统从已上线的 UltraCode 官网（`https://ultracode.plutokeating.beer`，源码 `Project.UltraCode/website/`）逐条提取而来，所有数值都是线上实际生效的值，不是事后设想。UltraCode 中的 `--uc-*` 变量和 `.uc-*` 类在这里统一改名为 `--gleanit-*` 和 `.gleanit-*`，数值不变。

此前的 GleanIt（"Ten O'Clock Sun"：炭灰底、暖象牙纸、Archivo、实体按键）已整体废弃，本目录不保留其任何内容。

## 艺术方向：Precision Cinema Monochrome

五个特征让这套系统一眼可认：

1. **两种信号色。** 大面积是深靛底 `#161827`、淡紫白的字 `#E9E7F2` 与低透明度的线；信号只有身份色 `#9097F5` 和钨丝琥珀 `#E5A03D`，除此以外没有第三种颜色。
2. **光有来处，而且不动。** 一片固定在视口的"光学地平线"是唯一光源。页面元素靠近它时变亮、边缘出现高光，远离时暗下去。没有悬浮发光，没有彩色阴影。
3. **发丝线，不是盒子。** 分组靠 1px 白色低透明度的线、十字准星和留白完成。不存在灰色卡片、描边卡片、圆角容器堆叠。
4. **字重 500 的大标题。** 标题从不加粗。尺寸感来自紧的负字距（-0.04em）和纯白，而不是笔画粗细。
5. **唯一的实心是最亮的墨色。** 主操作是一块 `#E9E7F2` 实心按钮，深色字。它是画面上最亮的东西，一屏只有一个。

## 设计原则

1. **底是一种颜色。** 页面底色永远是 `#161827`，不加渐变底。层次只靠凹槽 `#0E0F1C`、浮层 `#1C1E31`、抬升 `#202236` 这几级。
2. **光是稀缺资源。** 光晕不透明度上限：冰蓝 0.14、琥珀 0.11。高光线永远 1px。不用发光装饰，也不用状态圆点。想加更多光时，答案是不加。
3. **颜色即语义。** 身份色表示"已验证、进行中、自动、成功"；琥珀表示"人在说话、需要人介入、偏离、手动"。没有绿色、红色。除字标外颜色从不用来装饰。
4. **一图胜千言。** 概念先用直接画在黑底上的 SVG 图解释，其次才是一句话的说明。
5. **只有透明度在动。** 过渡只作用于颜色、边框和不透明度，120–180ms。没有位移、缩放、弹跳，没有入场动画。
6. **安静的密度。** 段落行高 1.7–1.85，段间距 2rem，区块间距 7.5rem。宁可留白也不填满。
7. **任何人都能读。** 正文对比度不低于 4.5:1，所有控件有可见焦点，颜色从不作为唯一信号（冰蓝/琥珀状态必须同时带文字或位置区分）。

## 内容基础

- **语气：** 平静、确定、现在时。说产品为用户做了什么，不说内部实现。不出现文件名、配置键、变量名。
- **大小写：** 标题、按钮、标签一律句首大写。全大写只用于等宽状态词（`AUTO`、`MANUAL`）。
- **数字：** 永远用阿拉伯数字，开启 `tabular-nums`。步骤编号用等宽两位数（`01`、`02`）。
- **命令与代码：** 永远等宽、永远 LTR，即使页面是 RTL。
- **多语言：** 支持 CJK、阿拉伯语（RTL）、西里尔字母。阿拉伯语标题取消负字距并把行高放到 1.28。全部用逻辑属性（`inline-start` / `inline-end`）。
- **标点：** 界面里不用感叹号，不用 emoji。并列项用间隔号 `·` 连接。
- **不编造：** 没有的客户 logo、评价、跑分数字就不放。

## 视觉基础

### 颜色

| 角色 | Token | 值 | 用途 |
| --- | --- | --- | --- |
| 底 | `--gleanit-void` | `#161827` | 页面画布 |
| 浮层面 | `--gleanit-surface` | `#1C1E31` | 弹出菜单 |
| 凹槽面 | `--gleanit-well` | `#0E0F1C` | 代码块、命令框、引用块、截图底 |
| 抬升面 | `--gleanit-surface-elevated` | `#202236` | 中性抬升 |
| 行内代码 | `--gleanit-inline-code` | `#222438` | 行内 code 底 |
| 主墨色 | `--gleanit-ink` | `#E9E7F2` | 标题、激活文字、主按钮 |
| 正文墨色 | `--gleanit-ink-soft` | `#D4D3E2` | 长文正文、代码文字 |
| 辅助墨色 | `--gleanit-ink-support` | `#C9C8D8` | 单元格说明、图中文字 |
| 说明墨色 | `--gleanit-ink-subtle` | `#A7A9BF` | 图注、图例 |
| 次级墨色 | `--gleanit-ink-secondary` | `#A7A9BF` | 副标题、导航链接、元信息 |
| 安静墨色 | `--gleanit-ink-quiet` | `#8B8DA4` | 分组标签、目录 |
| 弱墨色 | `--gleanit-ink-muted` | `#6F7189` | 未激活刻度 |
| 分隔 | `--gleanit-border` | `#2A2C40` | 单元格分隔 |
| 发丝线 | `--gleanit-hairline` | `rgba(255,255,255,0.075)` | 结构分隔 |
| 控件边 | `--gleanit-line-control` | `rgba(255,255,255,0.14)` | 输入条、菜单、命令条 |
| 强边 | `--gleanit-border-strong` | `rgba(255,255,255,0.18)` | 描边按钮 |
| 身份色 | `--gleanit-ice` / `--gleanit-identity` | `#9097F5` | 字标「Glean」、高光、已验证、激活、焦点 |
| 钨丝琥珀 | `--gleanit-amber` | `#E5A03D` | 提示符、偏离、手动 |

浅色主题的对应值在 `tokens/morning.css`：底 `#F6F5F1`、墨 `#1B1A17`、次要 `#5E5A52`、分隔 `#ECEAE4`、身份色 `#4950C2`。

线条全部是白色的低透明度，按强度分九级（0.045 → 0.42），完整列表见 `tokens/colors.css`。交互填充同理是白色的 0.035–0.10。

### 光学（本系统的核心）

全部定义在 `tokens/optics.css`，滚动响应在 `scripts/optics.js`。

- **光学地平线。** 一个 `position: fixed; inset: 0` 的层，画两个极宽极扁的径向渐变：冰蓝在左（32%），琥珀在右（70%），都落在视口高度 58% 处，分别衰减到 72% / 74% 透明。沉浸式页面用 `48% 24%` 和 `42% 22%` 的椭圆、0.14 / 0.11 的不透明度；阅读页面用更高更柔的 `55% 38%` 和 `48% 34%`、0.13 / 0.10，位置上移到 48% / 46%。
- **胶片颗粒。** 整页最上层（z-index 60）覆盖一层单色 `feTurbulence` 噪点，不透明度 0.024。它让大面积底色不发死，不带任何色偏。
- **高光线。** 永远 1px，水平渐变：透明 → 身份色 → 白 → 琥珀 → 透明。四个强度：区块顶边 `--gleanit-specular-seam`、舞台顶沿 `--gleanit-specular-rim`、标题与正文之间 `--gleanit-specular-quiet`、阅读页 h2 下划线 `--gleanit-specular-rule`。
- **滚动耦合。** 元素离地平线越近越亮：区块正文不透明度在 0.76–1.0 之间，区块顶边高光在 0–1 之间，舞台顶沿在 0.32–1.0 之间，阅读页 h2 下划线在 0–0.8 之间。只改不透明度，用 `requestAnimationFrame` 节流；`prefers-reduced-motion` 下完全停用，页面保持全亮静态。
- **自发光。** 只有激活的 5px 方形刻度可以带 `0 0 8px rgba(144,151,245,0.8)` 的光；没有发光圆点。SVG 中只有"正确路径"那一条线可以垫一层 3.5px 高斯模糊的冰蓝。
- **烟熏玻璃。** 展示舞台是 `rgba(28,30,49,0.86) → rgba(20,22,36,0.94) → 透明` 的纵向渐变加 20px 背景模糊，只有顶部两个 10px 圆角，底部用 `mask-image` 从 76% 处淡出，溶回底色。
- **不透明的侧栏。** 文档侧栏是不透明的底色，光照不到它；光只落在正文区域。

### 字体

- **Sora**（拉丁与数字、显示与界面），字重 400 / 500 / 600。500 用于一切标题、按钮与字标；600 只用于编号圆点。**不使用 700 及以上。**
- **JetBrains Mono**（技术），字重 400 / 500。用于命令、代码、编号、状态词、元信息。
- 中文用 Noto Sans SC（Linux 上的 Noto Sans CJK SC 同族），其他文字用 Noto Sans / Noto Sans Arabic；系统没有 Noto 时再回落到 PingFang SC / Microsoft YaHei / Geeza Pro。全程无衬线，浅色主题也不换衬线体。
- 根字号桌面 17.5px，≤720px 为 16px。全局 `tabular-nums` 与抗锯齿。

| 层级 | 字号 | 字重 | 字距 | 行高 |
| --- | --- | --- | --- | --- |
| Display（hero h1） | `clamp(2.8rem, 5.2vw, 4.35rem)` | 500 | -0.04em | 1.12 |
| Monument（收尾标题） | `clamp(1.9rem, 3.4vw, 2.7rem)` | 500 | -0.035em | — |
| Title（区块 h2） | `clamp(1.75rem, 2.9vw, 2.35rem)` | 500 | -0.035em | 1.24 |
| Lead（hero 副标题） | `clamp(1.02rem, 1.45vw, 1.16rem)` | 400 | 0 | 1.72 |
| 单元格标题 | 1.05rem | 500 | 0 | 1.35 |
| Body | 1rem | 400 | 0 | 1.78 |
| UI / 控件 | 0.84–0.94rem | 400–500 | 0 | 1.5–1.65 |
| Mono meta | 0.75–0.86rem | 400–500 | 0 | — |

阅读（文档）另有一套刻度：h1 `clamp(2.4rem, 3.72vw, 3rem)` / 1.16 / -0.035em；h2 1.82rem / 1.24 / -0.025em；h3 1.456rem / 1.28 / -0.02em；正文 1.147rem / 1.7 / `#D4D3E2`；侧栏链接 0.936rem；分组标签 0.79rem、字距 +0.04em。

### 间距与布局

- 容器 1180px，导航内宽 1260px，左右留白 2.25rem（≤720px 为 1.25rem）。
- 导航高 74px，sticky，`rgba(22,24,39,0.84)` + 16px 模糊 + 底部发丝线。
- 区块纵向内边距 7.5rem（移动端 4.5rem）；收尾区块 8.5rem / 7.5rem。区块标题组到内容 3.25rem，标题组最宽 72ch，hero 副标题最宽 66ch。
- hero 最小高度 `100svh - 导航高`，内容居中；其余区块左对齐。
- 发丝线栅格单元内边距 `1.5rem 1.25rem`。
- 断点：540（单列）、640（舞台紧凑）、720（根字号与留白收紧）、820（四列变两列）、900（分栏舞台堆叠）。
- 文档三栏：侧栏 19rem，正文最宽 54rem，导航高 4.5rem，段间距 2rem。

### 形状、边框、深度

- **圆角小而安静：** 4px（标签、分段、菜单项）、5px（主按钮、侧栏项）、6px（描边按钮、代码框、菜单、截图）、8px（命令条）、10px（仅舞台顶部两角）、14px（手机截图）。`999px` 只用于圆点和编号，**从不用于按钮**。
- **边框：** 结构线 1px；强调线 1.5px（强调单元格的冰蓝顶边、标注框、当前导航项左边线）；图中主线 1.8px。
- **阴影只有一个：** 弹出菜单的 `0 12px 28px rgba(0,0,0,0.72)`。其他一切都没有阴影。
- **模糊只有三处：** 导航（16px）、文档导航（14px）、展示舞台（20px）。

### 动效

- 120ms 线性：菜单项、区块顶边高光。
- 140–150ms ease：颜色、边框、背景。
- 180ms ease-out：区块亮度响应。
- 复制成功：按钮变身份色并换成"已复制"文案，保持 1600–1800ms 后复原。
- 悬停：文字变成主墨色，或描边从 0.18 提到 0.42 并加 0.05 白色填充。主按钮悬停降到 0.88 不透明度。
- 焦点：沉浸式页面 1px 身份色描边、3px 偏移；阅读页面 1.5px 白色描边。

### 图标与品牌标记

- 没有图标库。只使用少量内联 SVG 线形图标：1.3–1.4px 描边、圆头圆角、`currentColor`、11–16px（箭头、下拉 chevron、复制）。RTL 下方向箭头水平翻转。
- 状态靠文字与版式表达，不靠图标、也不靠状态圆点：状态词、5px 方刻度、`>` 提示符、`+` 十字准星；6px 空心环只用于选项列表里未选中的一项。
- **标志：** 一道卷起的浪在蓝紫色日食前，深靛底 `#161827`，蓝紫光晕。页头、favicon、桌面与托盘图标都用圆角方块版，页头里与字标并排组成 `.gleanit-brand`。源文件与替换方法见仓库根的 `design/brand/README.md`。
- **字标 `.gleanit-wordmark`：** `<span class="gleanit-wordmark"><span class="gleanit-wordmark-accent">Glean</span>It</span>`。「Glean」取 `--gleanit-identity`，「It」取主墨色；Sora 500、字距 -0.02em，在 Display / Monument 里继承标题字距。用法见 `guidelines/components.md`。

## 目录

- `styles.css` — 唯一入口，引入以下全部。
- `tokens/` — `fonts.css`、`colors.css`、`typography.css`、`scale.css`（间距、布局、圆角、描边、深度、动效、层级）、`optics.css`（光学地平线、颗粒、高光线、烟熏玻璃）、`base.css`。
- `components/components.css` — 全部组件样式（`.gleanit-*`）。
- `scripts/optics.js` — 滚动耦合的光学响应。
- `fonts/` — Sora 与 JetBrains Mono 的 Latin 子集及 OFL 许可。
- `guidelines/components.md` — 每个组件的结构、状态与用法。
- `guidelines/diagrams.md` — SVG 图的画法。
- `Showcase.html` — 活的样张页：直接用浏览器打开即可看到整套系统。
- `SKILL.md` — agent skill 清单。`AGENTS.md` — 使用本系统时的硬性规则。

## 使用

本仓库的官网（`website/`）与各端治理面（`surfaces/`）直接从本目录引入 tokens、组件与字体，不另存副本；原生端（GTK、SwiftUI、WinUI）按同一套 token 数值落到各自的样式层。

```html
<link rel="stylesheet" href="styles.css" />
<body>
  <div class="gleanit-grain" aria-hidden="true"></div>
  <div class="gleanit-page">
    <!-- 内容 -->
  </div>
  <script src="scripts/optics.js" defer></script>
</body>
```

产品页面不放光学地平线（见「产品家族统一」）。需要随滚动响应高光线的区块加 `data-gleanit-lit`，展示舞台的容器加 `data-gleanit-rim`；阅读页面的正文容器用 `.gleanit-prose`。

## 已知限制

- 光谱字标的色带位置按 Sora 的字形度量写死，换字体必须重新测量 `--gleanit-wm-top` 与 `--gleanit-wm-band`。
- 只打包了 Latin 子集字体；生产环境请使用 `@fontsource/sora` 与 `@fontsource/jetbrains-mono` 以获得完整子集。
- 来源网站没有表单与对话框。治理面补充定义了字段 `.gleanit-field`、单行与多行输入框（`.gleanit-input`、`.gleanit-input.is-multiline`）、口令框 `.gleanit-input.is-secret`、确认对话框 `.gleanit-dialog` 与刻度滑杆 `.gleanit-scale`（见 `guidelines/components.md` 的「应用组件」）；复选框、开关与下拉仍未定义，需要时按本文的原则新增并回写到这里。
