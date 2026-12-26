# 在 Windows 上测试并构建窗口程序，打成 surfaces/windows/out/window.zip，由 scripts/releases/windows.sh 放进安装包。
# 需要 PowerShell 7 与 .NET 9 SDK。
param([string]$Version = '0.0.0')
$ErrorActionPreference = 'Stop'
$out = Join-Path $PSScriptRoot 'out'
$app = Join-Path $out 'window'
if (Test-Path $out) { Remove-Item $out -Recurse -Force }

function Run([string[]]$arguments) {
  & dotnet @arguments
  if ($LASTEXITCODE -ne 0) { throw "dotnet $($arguments[0]) failed ($LASTEXITCODE)" }
}

Run @('test', (Join-Path $PSScriptRoot 'tests\GleanIt.Local.Tests'), '-c', 'Release', '-m:4')
Run @('publish', (Join-Path $PSScriptRoot 'src\GleanIt.App\GleanIt.App.csproj'), '-c', 'Release', '-r', 'win-x64', '-p:Platform=x64', "-p:Version=$Version", '-m:4', '-o', $app)
# Windows App SDK 附带的机器学习运行时有 40 MB，这个窗口用不到。
Remove-Item (Join-Path $app 'onnxruntime.dll'), (Join-Path $app 'DirectML.dll') -ErrorAction SilentlyContinue
if (-not (Test-Path (Join-Path $app 'resources.pri'))) { throw 'the published window has no resources.pri' }
Compress-Archive -Path (Join-Path $app '*') -DestinationPath (Join-Path $out 'window.zip')
