# GleanIt Windows 端（WinUI 3）

一个窗口。「打开管理页」调用旁边的 `glit open`。下面是「接你的产品」：先登录，再点「接上」去浏览器里同意 JellIt 或 SayIt，回来核对六位数，之后在同一处停用或断开。再下面是「送出去之前」：选回想前抹不抹、看上次送出去的原样、写下不离开这台机器的词。两块都经本机接口问后台程序，后台程序没在运行时不出现。

登记登录自启、接上编程工具由安装包做。安装包由 `installer/gleanit.iss` 描述，用 [`scripts/releases/windows.sh`](../../scripts/releases/windows.sh) 构建，见[发版手册](../../docs/RELEASE.md)。

- C# / .NET 9 + WinUI 3，`Nullable=enable`，`TreatWarningsAsErrors=true`（见 `Directory.Build.props`）。
- 外观取自 `packages/design-system/tokens`：默认深色，日月图标按钮切换深色与浅色，重启后保留选择。

只能在 Windows 上构建，需要 PowerShell 7 与 .NET 9 SDK：

```powershell
surfaces\windows\build.ps1      # surfaces\windows\out\window\GleanIt.App.exe 与 window.zip
```

与后台程序说话的 `LocalDaemon.cs` 不依赖 WinUI，在任何系统上都能测；把 `GLEANIT_TEST_HOME` 指向一个临时后台程序的家目录，就对着它走一遍：

```bash
dotnet test surfaces/windows/tests/GleanIt.Local.Tests
```
