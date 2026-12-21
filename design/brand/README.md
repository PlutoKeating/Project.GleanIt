# design/brand

GleanIt 的标志源文件。标志属于 eWave 产品家族（复古未来）：一道卷起的浪在蓝紫色日食前，深靛底 `#161827`，蓝紫光晕，身份色 `#9097F5`。构图、配色与生成方法见 eWave 总仓的产品家族标志说明。

| 文件 | 用途 |
|---|---|
| `gleanit-rounded.svg` | 圆角方块（圆角 22.66%）。favicon、页头标志、Linux 桌面图标、托盘与各尺寸 PNG 的源 |
| `gleanit-square.svg` | 满版方底。apple-touch-icon 的源（iOS 自己切圆角） |
| `gleanit-adaptive.svg` | 1536 扩展画布，中央 1024 是可见区。网页清单 maskable 图标的源 |
| `gleanit-mono.svg` | 白色单色剪影（日食圆环加浪），给需要单色模板图的场合 |
| `build-icons.mjs` | 从上面的 SVG 重出全部图标（官网、托盘、Linux），生成物入库 |

四个 SVG 是家族生成器的输出，只在根元素上加了 `role="img" aria-label="GleanIt"`。

## 用在哪里

- 官网：`website/public/favicon.svg`（圆角版原样复制）、`favicon.ico`、`apple-touch-icon.png`、`icon-192.png`、`icon-512.png`、`icon-maskable-512.png`、`manifest.webmanifest`；页头标志 `website/app/components/BrandMark.tsx` 直接引用 `/favicon.svg`。
- 网页治理面：`surfaces/web/build.mjs` 把 `gleanit-rounded.svg` 复制成 `assets/favicon.svg`，页头与标签页共用。
- Linux 桌面：`surfaces/linux/resources/org.gleanit.Desktop.svg`（圆角版，安装为 hicolor 的 scalable 图标）与 `surfaces/linux/resources/icons/hicolor/{16,32,48,64,128,256,512}x…/apps/org.gleanit.Desktop.png`；`scripts/release.sh` 把两者放进发行包的 `share/icons/hicolor/`，安装器再装进用户的图标目录。
- 托盘：`crates/gleanit-tray/resources/gleanit-{32,64}.png`、`gleanit-64.rgba`（StatusNotifierItem 像素图）、`gleanit.ico`（Windows，16 到 256 共 8 档）。托盘用彩色圆角版：16 到 22 像素下浪和日食仍可辨认，单色白剪影在浅色面板上看不见。

## 替换标志

1. 用家族生成器重出套件，把四个 SVG 覆盖到本目录，根元素补上 `role="img" aria-label="GleanIt"`。
2. 重出全部图标（同时复制 `website/public/favicon.svg` 与 `surfaces/linux/resources/org.gleanit.Desktop.svg`）：

   ```bash
   npm --prefix surfaces/web ci
   node design/brand/build-icons.mjs
   ```

   脚本借用 `surfaces/web` 已装的 Playwright Chromium 渲染，不需要别的工具。网页治理面构建时自动取用，无需手改。
