# GleanIt Windows 端（WinUI 3）

一个说明窗口：写着「管理页在 Web 与 Linux 上；在终端运行 glit open」，有一个「打开本机管理页」按钮。按钮调用 `glit open`，找不到时提示在终端运行。它不读写任何数据，也不在安装包里。安装包由 `installer/gleanit.iss` 描述，用 [`scripts/releases/windows.sh`](../../scripts/releases/windows.sh) 构建，见[发版手册](../../docs/RELEASE.md)。

- C# / .NET 9 + WinUI 3，`Nullable=enable`，`TreatWarningsAsErrors=true`（见 `Directory.Build.props`）。
- 外观取自 `packages/design-system/tokens`：默认深色，日月图标按钮切换深色与浅色，重启后保留选择。

只能在 Windows 上构建，需要 VS 2022 Build Tools 的「通用 Windows 平台生成工具」：

```powershell
cd surfaces\windows
dotnet restore GleanIt.Windows.sln -p:Platform=x64
dotnet build   GleanIt.Windows.sln -c Debug -p:Platform=x64 --no-restore
```
