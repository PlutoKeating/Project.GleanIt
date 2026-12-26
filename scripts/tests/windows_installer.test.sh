#!/usr/bin/env bash
# 在一次性的 wine 目录里走完 Windows 安装包的一生：装、升级、接上一个假的 Claude Code、卸载。
# 用法：bash scripts/tests/windows_installer.test.sh target/release-kit/gleanit-setup-X.Y.Z.exe
# 需要 wine 与 xvfb-run；缺了退出 77，不算通过。窗口、真实的编程工具与登录自启仍要在 Windows 上验收。
set -euo pipefail

setup=$(realpath "${1:?用法：windows_installer.test.sh <安装包>}")
command -v wine >/dev/null && command -v xvfb-run >/dev/null || { echo "缺 wine 或 xvfb-run" >&2; exit 77; }
if [ -z "${GLEANIT_WINE_TEST:-}" ]; then
  GLEANIT_WINE_TEST=1 exec xvfb-run -a bash "$0" "$setup"
fi

root=$(mktemp -d "${TMPDIR:-/var/tmp}/gleanit-wine.XXXXXX")
export HOME=$root/home WINEPREFIX=$root/prefix WINEARCH=win64 WINEDEBUG=-all WINEDLLOVERRIDES="mscoree,mshtml=" GLIT_NO_BROWSER=1
mkdir -p "$HOME"
trap 'wine wineboot -k >/dev/null 2>&1 || true; rm -rf "$root"' EXIT
# 先取全输出再比对：grep -q 提前关管道会让 Windows 程序写输出时报错。
shows() { local want=$1 out; shift; out=$(wine "$@" 2>/dev/null || true); grep -q "$want" <<<"$out"; }
fail() { echo "FAIL: $*" >&2; exit 1; }
run_key='HKCU\Software\Microsoft\Windows\CurrentVersion\Run'

wine wineboot -i >/dev/null 2>&1
user=$(find "$WINEPREFIX/drive_c/users" -mindepth 1 -maxdepth 1 -type d ! -name Public | head -1)
app=$user/AppData/Local/GleanIt.App
glit=$app/bin/glit.exe
mkdir -p "$user/.local/bin" "$user/.claude"
printf '@echo off\r\necho %%*>> "%%USERPROFILE%%\\calls.txt"\r\necho 2.1.4 (Claude Code)\r\n' > "$user/.local/bin/claude.cmd"

for round in 首次安装 升级; do
  timeout 240 wine "$setup" /VERYSILENT /SUPPRESSMSGBOXES /NORESTART || fail "$round 没有成功"
  shows '在运行' "$glit" status || fail "$round 之后后台程序没有运行"
  daemons=$(pgrep -f 'GleanIt.App.*gleanitd\.exe' || true)
  [ "$(wc -w <<<"$daemons")" = 1 ] || fail "$round 之后应当只有一个后台程序：$daemons"
  [ "$daemons" != "${before:-}" ] || fail "升级之后还是旧的后台程序在跑"
  before=$daemons
done
shows 'gleanitd.exe' reg query "$run_key" || fail "没有登记登录自启"
shows 'GleanIt.App' reg query 'HKCU\Environment' /v Path || fail "PATH 里没有 glit"
[ -f "$app/window/GleanIt.App.exe" ] || fail "没有装上窗口程序"
[ -f "$user/AppData/Roaming/Microsoft/Windows/Start Menu/Programs/GleanIt.lnk" ] || fail "开始菜单里没有 GleanIt"
grep -q 'plugin install gleanit@gleanit-local' "$user/calls.txt" || fail "没有接上编程工具"
grep -q "GleanIt.App..bin..glit.exe' statusline" "$user/.claude/settings.json" || fail "状态栏命令不对"
! grep -rqF '\\\\?\\' "$user/AppData/Local/GleanIt/hosts" "$user/.claude/settings.json" || fail "写进配置的路径带了系统前缀"

timeout 120 wine "$app/unins000.exe" /VERYSILENT /SUPPRESSMSGBOXES /NORESTART || fail "卸载没有成功"
for _ in $(seq 30); do [ -e "$app" ] || break; sleep 1; done
[ ! -e "$app" ] || fail "程序目录没有删干净"
! shows GleanIt reg query "$run_key" || fail "登录自启没有撤下"
! grep -qs statusline "$user/.claude/settings.json" || fail "状态栏命令没有撤下"
[ -f "$user/AppData/Local/GleanIt/spine/spine.sqlite" ] || fail "卸载把记忆删掉了"
echo "windows installer: ok"
