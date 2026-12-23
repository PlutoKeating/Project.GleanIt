# GleanIt macOS 端（SwiftUI）

一个说明窗口：写着「管理页在 Web 与 Linux 上；在终端运行 glit open」，有一个「打开本机管理页」按钮。按钮经 `PATH` 调用 `glit open`，找不到时提示在终端运行。它不读写任何数据，也不在发布的安装包里。

- Swift 6（严格并发）+ SwiftUI，macOS 14+。
- 外观取自 `packages/design-system/tokens`：默认深色，可切换「晨光主题」，重启后保留选择。

在 macOS 上构建和运行：

```bash
cd surfaces/macos
swift build
swift run GleanItMac
```
