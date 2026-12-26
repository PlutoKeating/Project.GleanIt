# GleanIt macOS 端（SwiftUI）

一个窗口。第一次打开时用自带的 `glit` 登记登录自启（launchd 用户代理）、接上编程工具；之后用来打开管理页、重新接上或停用。停用后记忆留在 `~/.gleanit`。它自己不读写记忆。

- Swift 6（严格并发）+ SwiftUI，macOS 14+。
- 外观取自 `packages/design-system/tokens`：默认深色，可切换晨光，重启后保留选择。
- 从磁盘映像里直接打开时不登记，先提示拖进「应用程序」。

在 macOS 上构建安装包（要 Xcode、rustup，以及事先构建好的 `surfaces/web/dist`）：

```bash
surfaces/macos/build.sh      # target/release-kit/gleanit-<版本>-macos.dmg
```

只看窗口：`cd surfaces/macos && swift run GleanItMac`。这样运行时没有自带的 `glit`，窗口会说明后台程序没有启动。
