# website/

GleanIt 的静态官网。Pages 提供官网和安装脚本；发行接口由 release-kit 服务提供。用户命令统一为 `glit`，发行资产为 `gleanit-*`。

首页先说明接入现有 AI 工具的收益，以标明的示例展示偏好与项目背景如何在下次对话中使用；下载与安装页按“选频道 → 安装 → 确认工具接入”组织。安装命令默认 stable，preview 需明确切换；平台验证范围单列，不把 CI 产物当作实机或所有工具接入验收。

## 结构

- `app/`：React Router（`ssr: false` + 预渲染）页面。
  - `lib/pages.ts`：站点地图的唯一真源（路由表、预渲染清单、文档侧栏与文档总览都读它）；
    `lib/moved.json` 是已删除页面的去向，构建时写进 `_redirects`。
  - `routes/`：每页一个目录，`route.tsx` 是版面，`i18n.ts` 是文案（`zh` / `en`，结构必须一致）。
  - `components/`：页面骨架（`SiteShell`）、文档三栏（`DocShell`）、内容块（`Blocks`）。
  - `diagrams/`：全部 SVG 图。每张图有宽、窄两版，按容器宽度切换。
  - `site.css`：版面胶水（见下面「视觉语言」）。
- `scripts/postbuild.mjs`：404、`/install` 静态兜底、`_headers`、`_redirects`、逐页 CSP、canonical、sitemap，
  以及对每个产物页面的骨架断言。
- `shared/releases.ts`：下载页读取 `/api/version` 的纯函数：响应校验、同源 `/dl/` 链接放行、大小与 SHA-256 的展示格式。

## 视觉语言

唯一的视觉语言是 `../packages/design-system`，配色、字体与字标按 eWave 产品家族定稿：深色底 `#161827`、文字 `#E9E7F2`、身份色 `#9097F5`；晨光底 `#F6F5F1`、墨 `#1B1A17`、身份色 `#4950C2`；Sora 加 Noto Sans SC。官网不另存副本：

所有页面共用页首的亮点、下载、语言直链和日/月按钮。官网默认深色，按钮原地切换 `dark | morning`；中英文页面共享 `gleanit.website.theme` 下的选择，与回环治理面和 GTK 配置互不影响，系统外观不覆盖显式选择。`vite.config.ts` 仅取共享晨光样式的调色变量，保留深色版式，不影响其他应用。页脚的 About Us、Terms & Conditions、Privacy Policy 分别指向本语言的 `/about`、`/terms`、`/privacy` 页面。

- 样式：`app/root.tsx` 直接引入设计系统的 `styles.css`（tokens 与全部 `.gleanit-*` 组件）。
- 字体与光学脚本：构建时由 Vite 从设计系统目录取进产物，`postbuild` 逐字节比对。
- `app/site.css` 只放设计系统尚未提供的「怎么摆」：只用 `--gleanit-*` token、只定义 `.site-*` 类、
  不出现颜色字面量、不改写任何 `.gleanit-*` 组件。
- 标志：页头是「标志＋字标」——`app/components/BrandMark.tsx` 经 `@brand` 别名内联 `../design/brand/gleanit-rounded.svg`（与 `public/favicon.svg` 同一份；颜色由产品家族标志定稿，在两种主题下不变，favicon 是全站唯一允许的颜色字面量），字标「Glean」身份色、「It」文字色。
- 图标：`public/` 里的 `favicon.svg`（圆角版）、`favicon.ico`、`apple-touch-icon.png`、`icon-192.png`、`icon-512.png`、`icon-maskable-512.png` 与 `manifest.webmanifest` 都由 `../design/brand/` 生成，替换方法见那里的 README。
- 图里的颜色一律引用 token；`diagrams.md` 规定而尚无 token 的两个值集中在 `app/diagrams/kit.tsx`。

页面骨架：`.gleanit-grain` 是 `<body>` 的第一个子元素，内容包在 `.gleanit-page` 里；背景不放光学地平线与光效，层次只靠分隔线与留白。
文档页是阅读模式（`.gleanit-page` 加 `site-reading`，三栏：`.gleanit-sidenav` / `.gleanit-prose` / `.gleanit-toc`）。高光线消费 `data-gleanit-*` 与 `window.GleanItOptics`，源码仍来自共享设计系统。

### 缺口（应回写进设计系统的东西）

`site.css` 里的每一类都对应设计系统的一个缺口，稳定后应搬回 `packages/design-system` 并从这里删掉：

- 文档三栏的外壳：栅格、侧栏与目录的吸顶、窄屏时侧栏收成菜单、上一页与下一页。
- 阅读模式的导航栏（阅读刻度的 token 已有，没有使用它们的组件类）。
- 图的宽窄两版切换，以及图与栅格连成一体时的无留白变体。
- 长文之外的行内代码样式（现在行内代码只在 `.gleanit-prose` 里有样式）。
- 图的两个颜色 token：画布边界线 `rgba(255,255,255,0.08)` 与偏离路径 `#737373`。

## 本地

```bash
npm ci
npm run dev        # 预渲染站点的开发服务器
npm test           # 页面不变量与源码不变量（vitest）
npm run build      # 输出到 build/client
npm run check      # typecheck + test + build + build:pages + test:pages
```

深浅色回归：在安装了 Playwright Chromium 的 QA 环境运行 `env -u DISPLAY -u WAYLAND_DISPLAY -u DBUS_SESSION_BUS_ADDRESS node scripts/theme-browser.cjs <站点来源> <证据目录>`（Playwright 不在生产构建依赖中）。使用无头浏览器与独立上下文，不操作真实桌面；逐页比较两种宽度的元素边框盒、布局、字形样式与前后伪元素，保存整页截图和正文/代码样本，并验证偏好持久化及导航、焦点、草稿与滚动位置。

## 部署

### 官网 `gleanit-site`

`gleanit.plutokeating.beer` 由 Cloudflare Pages 项目 `gleanit-site` 提供静态页面。推送不触发任何构建，官网由人在开发机上部署：

```bash
npm ci
npm run check
npm run deploy     # 构建 pages-build/client 并用 wrangler pages deploy 发到 gleanit-site 的 main
```

部署前登录个人 Cloudflare 账号（`npx wrangler login`），或在环境变量 `CLOUDFLARE_API_TOKEN`（Pages 可编辑）与 `CLOUDFLARE_ACCOUNT_ID` 里给出凭据。只做本地验收时运行：

```bash
npm ci
npm run build:pages
npm run test:pages
```

从干净 checkout 的 `website/` 执行，再运行 `npm run test:pages`（本地 `npm run check` 已包含）。构建只检查输出目录的文件类型与路径：发现 `_worker.js`、`.env` 或 `.map` 等非站点文件会报错。产物测试不在 Pages 构建里跑，它读取安装脚本、响应头、跳转规则、中英文下载页、每页 CSP 覆盖、设计系统骨架，检查光学脚本和字体是否来自设计系统、favicon 是否与品牌原图一致、网页清单内的图标和发行页样式是否齐全；缺少产物就失败。构建不申请绑定、不上传，也不改变`npm run build` 的 `build/client/`。

本地检查 Pages 响应头与跨域下载时，从仓库外的空目录运行 `npx wrangler@4.170.0 pages dev /绝对路径/website/pages-build/client`。

下载页、安装命令与 canonical 均使用 `gleanit.plutokeating.beer`。页面只读该域的 `/api/version`（选 preview 时加 `?channel=preview`），默认 stable；stable 缺某个架构的包时由服务端补位 preview，页面显示补位原因和实际版本。每个包显示版本、日期、大小、截短的 SHA-256（完整值在 title）与 `/dl/gleanit-<版本>.SHA256SUMS[.sig]` 链接；下载链接只接受同源 `/dl/<文件名>`。失败显示重试，不访问其他发行源。正式域的 `/install` 由 Pages 提供：`postbuild.mjs` 从 `../scripts/install.sh` 直接复制到 `pages-build/client/install`，无需提交生成文件。上线前须完成[发行联合验收](../docs/RELEASE.md#发行联合验收)，确保 `glit` 安装包、安装器和发行 reader 同时可用；本地构建不表示已切换线上服务。

### 构建参数

`sitemap.xml` 与 canonical 使用 `SITE_ORIGIN`（默认 `https://gleanit.plutokeating.beer`）：

```bash
SITE_ORIGIN=https://example.com npm run build
```

## 不变量

- 站点不加载任何第三方脚本、字体或 CDN；CSP 由 `_headers` 响应头与每页 `<meta>` 两层组成，
  每页内联脚本的 sha256 在 `postbuild` 里注入并断言，漏一个就让构建失败。
- 文案只写本次发版确实有的功能；`app/site.test.tsx` 逐页检查（不出现已删除的功能、每页至多一个白色主按钮、
  两种语言结构一致、站内链接都指向存在的页面）。
