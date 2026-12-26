# GleanIt Windows 端（WinUI 3）

一个说明窗口：写着「管理页在 Web 与 Linux 上；在终端运行 glit open」，有一个「打开本机管理页」按钮。按钮调用 `glit open`，找不到时提示在终端运行。下面是「接你的产品」：点「接上」去浏览器里同意 JellIt 或 SayIt，回来核对六位数，之后在同一处停用或断开。再下面是「送出去之前」：选回想前抹不抹、看上次送出去的原样、写下不离开这台机器的词，都经本机接口问后台程序，后台程序没在运行时不出现。窗口不在安装包里。安装包由 `installer/gleanit.iss` 描述，用 [`scripts/releases/windows.sh`](../../scripts/releases/windows.sh) 构建，见[发版手册](../../docs/RELEASE.md)。

- C# / .NET 9 + WinUI 3，`Nullable=enable`，`TreatWarningsAsErrors=true`（见 `Directory.Build.props`）。
- 外观取自 `packages/design-system/tokens`：默认深色，日月图标按钮切换深色与浅色，重启后保留选择。

只能在 Windows 上构建，需要 VS 2022 Build Tools 的「通用 Windows 平台生成工具」：

```powershell
cd surfaces\windows
dotnet restore GleanIt.Windows.sln -p:Platform=x64
dotnet build   GleanIt.Windows.sln -c Debug -p:Platform=x64 --no-restore
```

与后台程序说话的 `LocalDaemon.cs` 不依赖 WinUI，在任何系统上都能测；把 `GLEANIT_TEST_HOME` 指向一个临时后台程序的家目录，就对着它走一遍：

```bash
dotnet test surfaces/windows/tests/GleanIt.Local.Tests
```
