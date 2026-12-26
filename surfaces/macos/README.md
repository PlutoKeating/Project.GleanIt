# GleanIt macOS 端（SwiftUI）

一个窗口。第一次打开时用自带的 `glit` 登记登录自启（launchd 用户代理）、接上编程工具；之后用来打开管理页、重新接上或停用。停用后记忆留在 `~/.gleanit`。它自己不读写记忆。

窗口中间是「接你的产品」：先登录，再点「接上」去浏览器里同意 JellIt 或 SayIt，回来核对六位数，之后在同一处停用或断开。

窗口下半是「送出去之前」：选回想前抹不抹、看上次送出去的原样、写下不离开这台机器的词。它经本机接口问后台程序，后台程序没在运行时不出现。

- Swift 6（严格并发）+ SwiftUI，macOS 14+。
- 外观取自 `packages/design-system/tokens`：默认深色，可切换晨光，重启后保留选择。
- 从磁盘映像里直接打开时不登记，先提示拖进「应用程序」。

在 macOS 上构建安装包（要 Xcode、rustup，以及事先构建好的 `surfaces/web/dist`）：

```bash
surfaces/macos/build.sh      # target/release-kit/gleanit-<版本>-macos.dmg
```

只看窗口：`cd surfaces/macos && swift run GleanItMac`。与后台程序说话的部分在 `Sources/GleanItLocal`，任何系统上都能 `swift test`；把 `GLEANIT_TEST_HOME` 指向一个临时后台程序的家目录，就对着它走一遍。`swift run` 时没有自带的 `glit`，窗口会说明后台程序没有启动。
