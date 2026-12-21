#!/usr/bin/env bash
# GleanIt 安装器测试：本地假发布源 + 一次性 Ed25519 密钥对。
#
# 覆盖：架构/平台识别、签名通过后安装、篡改清单（签名失效）中止、篡改产物（哈希失效）中止、
#       坏签名中止、升级健康检查失败自动回滚、单源渠道解析、幂等升级、卸载与 --purge、纯 Perl 验签回退。
#
# 不联网、不 sudo、不触碰真实家目录或服务管理器：HOME、prefix、GLEANIT_HOME 全部指向临时目录，
# GLIT_SKIP_SERVICE=1 只写 unit/plist，不调用 systemctl/launchctl。
# 依赖：bash、openssl（生成密钥与签名）、python3（假发布源）、sha256sum/shasum。
# 缺依赖时以 77 跳过（与 automake 约定一致），绝不伪造通过。
set -u

HERE=$(cd "$(dirname "$0")" && pwd)
ROOT=$(cd "$HERE/../.." && pwd)
INSTALLER="$ROOT/scripts/install.sh"
WORK=$(mktemp -d "${TMPDIR:-/tmp}/glit-installer-test.XXXXXX") || exit 1
SRV="$WORK/srv"
N=0
FAILED=0

cleanup() {
  if [ -n "${SERVER_PID:-}" ]; then kill "$SERVER_PID" 2>/dev/null; wait "$SERVER_PID" 2>/dev/null; fi
  if [ -f "${WATCHDOG_PIDS:-}" ]; then
    while IFS= read -r pid; do kill "$pid" 2>/dev/null || true; done <"$WATCHDOG_PIDS"
  fi
  rm -rf "$WORK"
}
trap cleanup EXIT INT TERM

skip_all() {
  printf 'SKIP: %s\n' "$*"
  exit 77
}

for tool in openssl python3; do
  command -v "$tool" >/dev/null 2>&1 || skip_all "missing dependency: $tool"
done
command -v sha256sum >/dev/null 2>&1 || command -v shasum >/dev/null 2>&1 || skip_all "missing dependency: sha256sum or shasum"
[ -f "$INSTALLER" ] || { printf 'FAIL: installer not found: %s\n' "$INSTALLER"; exit 1; }

# Record health-check timers started by the installer. A killed wrapper shell must
# not leave its sleep child adopted by the test runner after installation returns.
REAL_SLEEP=$(command -v sleep)
WATCHDOG_PIDS="$WORK/health-watchdog.pids"
export REAL_SLEEP WATCHDOG_PIDS
mkdir -p "$WORK/test-bin"
cat >"$WORK/test-bin/sleep" <<'SH'
#!/bin/sh
if [ "${1:-}" = 30 ]; then printf '%s\n' "$$" >>"$WATCHDOG_PIDS"; fi
exec "$REAL_SLEEP" "$@"
SH
cat >"$WORK/test-bin/unshare" <<'SH'
#!/bin/sh
[ "${1:-}" = --user ] && [ "${2:-}" = --map-current-user ] && [ "${3:-}" = --net ] && [ "${4:-}" = -- ] || exit 2
shift 4
export FIXTURE_ISOLATED=1
exec "$@"
SH
chmod +x "$WORK/test-bin/sleep" "$WORK/test-bin/unshare"
PATH="$WORK/test-bin:$PATH"
export PATH

# GitHub 的 ubuntu runner 会预设 XDG_CONFIG_HOME（指向 runner 自己的家目录）。
# 安装器尊重 XDG 是正确行为，但本套测试断言的是「仅由 HOME 驱动的默认布局」，
# 因此先把这两个变量摘掉，保证本地与 CI 结果一致、且互不污染真实家目录。
unset XDG_CONFIG_HOME XDG_DATA_HOME

sha256() {
  if command -v sha256sum >/dev/null 2>&1; then sha256sum "$1" | cut -d' ' -f1
  else shasum -a 256 "$1" | cut -d' ' -f1; fi
}

check() { # name command...
  N=$((N + 1))
  local name=$1
  shift
  if "$@" >"$WORK/check.out" 2>&1; then
    printf 'ok %d - %s\n' "$N" "$name"
  else
    printf 'not ok %d - %s\n' "$N" "$name"
    sed 's/^/    /' "$WORK/check.out"
    FAILED=$((FAILED + 1))
  fi
}

# 断言封装（供 check 调用）
expect_eq() { [ "$1" = "$2" ] || { printf 'want %s, got %s\n' "$2" "$1"; return 1; }; }
expect_contains() { grep -q -- "$2" "$1" || { printf 'want %s in %s\n' "$2" "$1"; sed 's/^/    /' "$1"; return 1; }; }
expect_absent() { [ ! -e "$1" ] || { printf 'should not exist: %s\n' "$1"; return 1; }; }
expect_nonzero() { if "$@" >"$WORK/run.out" 2>&1; then printf 'expected a non-zero exit\n'; sed 's/^/    /' "$WORK/run.out"; return 1; fi; }
expect_zero() { "$@" >"$WORK/run.out" 2>&1 || { printf 'expected exit 0\n'; sed 's/^/    /' "$WORK/run.out"; return 1; }; }
expect_no_health_watchdogs() {
  local pid leaked=0
  [ -f "$WATCHDOG_PIDS" ] || return 0
  while IFS= read -r pid; do
    if kill -0 "$pid" 2>/dev/null; then
      printf 'health-check watchdog still running: %s\n' "$pid"
      leaked=1
    fi
  done <"$WATCHDOG_PIDS"
  [ "$leaked" = 0 ]
}

# ---------------------------------------------------------------- keypair
mkdir -p "$WORK/keys" "$SRV"
openssl genpkey -algorithm ed25519 -out "$WORK/keys/release.pem" >/dev/null 2>&1 || skip_all "openssl cannot generate Ed25519 keys"
openssl pkey -in "$WORK/keys/release.pem" -pubout -outform DER -out "$WORK/keys/pub.der" >/dev/null 2>&1 \
  || skip_all "openssl cannot export an Ed25519 public key"
PUB=$(tail -c 32 "$WORK/keys/pub.der" | openssl base64 -A | tr '+/' '-_' | tr -d '=')
[ ${#PUB} -eq 43 ] || { printf 'FAIL: unexpected public key encoding (%s chars)\n' "${#PUB}"; exit 1; }
# 生产公钥不可被运行时覆盖：测试必须同时打开这个闸门（覆盖本身仍要显式）。
export GLIT_ALLOW_TEST_PUBKEY=1

# ---------------------------------------------------------------- fake release
# mk_release <version> <healthy 0|1> [origin-root] [reported-version] [archs]
# Publishes <root>/dl/gleanit-<version>-linux-<arch>.tar.gz for each arch and one signed
# <root>/dl/gleanit-<version>.SHA256SUMS(.sig) covering them, as release-kit serves them.
mk_release() {
  local version=$1 healthy=$2 dir=${3:-"$SRV/v$1"}/dl stage reported=${4:-$1} arch
  stage="$WORK/stage-$version"
  rm -rf "$stage"
  mkdir -p "$stage/bin" "$dir"
  printf '%s\n' "$version" >"$stage/VERSION"
  if [ "$healthy" = 1 ]; then
    cat >"$stage/bin/glit" <<STUB
#!/bin/sh
if [ "\${1:-}" = "--version" ]; then
  if [ -n "\${PROBE_PREFIX_LOCK:-}" ]; then
    if flock -n "\$GLIT_PREFIX" true; then echo unlocked; else echo held; fi >"\$PROBE_PREFIX_LOCK"
  fi
  printf 'glit $reported\n'; exit 0
fi
printf '%s\n' "\$*" >>"\$0.calls"
if [ "\${1:-}" = connect ] && [ -n "\${FIXTURE_NETNS:-}" ]; then printf '%s\n' "\${FIXTURE_ISOLATED:-no}" >"\$FIXTURE_NETNS"; fi
if [ "\${1:-}" = "connect" ] && [ -n "\${STUB_CONNECT_FAILS:-}" ]; then exit 7; fi
exit 0
STUB
  else
    cat >"$stage/bin/glit" <<STUB
#!/bin/sh
if [ "\${1:-}" = "--version" ]; then printf 'glit $version: unusable\n'; exit 3; fi
exit 0
STUB
  fi
  printf '#!/bin/sh\nexit 0\n' >"$stage/bin/gleanitd"
  printf '#!/bin/sh\nexit 0\n' >"$stage/bin/gleanit-sandbox-exec"
  mkdir -p "$stage/bin/web"
  printf '<!doctype html><meta charset="utf-8"><title>GleanIt console</title>\n' >"$stage/bin/web/index.html"
  printf '#!/bin/sh\nexit 0\n' >"$stage/bin/gleanit-tray"
  chmod 0755 "$stage/bin/glit" "$stage/bin/gleanitd" "$stage/bin/gleanit-sandbox-exec" "$stage/bin/gleanit-tray"
  if [ "$version" != 0.9.0 ]; then
    cp "$ROOT/LICENSE" "$stage/LICENSE" || exit 1
  fi
  # 与 releases/linux.sh 相同的 hicolor 布局：scalable SVG 加 7 档 PNG。
  local icons="$stage/share/icons/hicolor"
  mkdir -p "$icons/scalable/apps"
  cp -R "$ROOT/surfaces/linux/resources/icons/hicolor/." "$icons/"
  cp "$ROOT/surfaces/linux/resources/org.gleanit.Desktop.svg" "$icons/scalable/apps/"
  {
    for arch in ${5:-x64}; do
      tar -czf "$dir/gleanit-$version-linux-$arch.tar.gz" -C "$stage" .
      printf '%s  %s\n' "$(sha256 "$dir/gleanit-$version-linux-$arch.tar.gz")" "gleanit-$version-linux-$arch.tar.gz"
    done
    printf 'commit %s gleanit-%s\n' "0123456789abcdef0123456789abcdef01234567" "$version"
  } >"$dir/gleanit-$version.SHA256SUMS"
  sign_sums "$dir/gleanit-$version.SHA256SUMS"
}
sign_sums() { # manifest -> manifest.sig (standard base64, no newline)
  openssl pkeyutl -sign -inkey "$WORK/keys/release.pem" -rawin -in "$1" -out "$WORK/sig.bin" >/dev/null 2>&1 \
    || { printf 'FAIL: openssl cannot sign with Ed25519\n'; exit 1; }
  openssl base64 -A -in "$WORK/sig.bin" >"$1.sig"
}

mk_release 0.9.0 1  # legacy archive without LICENSE
mk_release 1.0.0 1
mk_release 1.1.0 0
# 资产名是 1.2.0，但二进制自报 1.2.0-alpha.1：精确版本门禁必须拒绝（防 alpha 冒充正式版）。
mk_release 1.2.0 1 "" 1.2.0-alpha.1
cp -R "$SRV/v1.0.0" "$SRV/tampered-sums"
cp -R "$SRV/v1.0.0" "$SRV/tampered-artifact"
cp -R "$SRV/v1.0.0" "$SRV/bad-signature"
# 清单被改（签名不再匹配）
python3 - "$SRV/tampered-sums/dl/gleanit-1.0.0.SHA256SUMS" <<'PY'
import sys
path = sys.argv[1]
lines = open(path, encoding="utf-8").read().splitlines()
for i, line in enumerate(lines):
    if len(line) > 64 and line[64:66] == "  ":
        h = line[:64]
        lines[i] = ("0" if h[0] != "0" else "1") + h[1:] + line[64:]
        break
open(path, "w", encoding="utf-8").write("\n".join(lines) + "\n")
PY
# 产物被改（清单签名仍有效，哈希不再匹配）
printf 'tampered' >>"$SRV/tampered-artifact/dl/gleanit-1.0.0-linux-x64.tar.gz"
# 签名本身是垃圾
printf 'bm90IGEgc2lnbmF0dXJl' >"$SRV/bad-signature/dl/gleanit-1.0.0.SHA256SUMS.sig"

# ---------------------------------------------------------------- fake server
SERVER_PID=""
start_server() {
  local port ready="$WORK/server.port" i=0
  rm -f "$ready"
  python3 -u - "$SRV" "$ready" >"$WORK/server.log" 2>&1 <<'PY' &
from functools import partial
from http.server import HTTPServer, SimpleHTTPRequestHandler
from pathlib import Path
from urllib.parse import parse_qs, urlsplit
import re
import sys

class ReleaseFixture(SimpleHTTPRequestHandler):
    def do_GET(self):
        cut_archive = Path(self.directory) / 'cut-archive'
        if cut_archive.exists() and self.path.endswith('.tar.gz'):
            path = Path(self.translate_path(self.path))
            if not path.is_file():
                self.send_error(404)
                return
            data = path.read_bytes()
            requested = self.headers.get('Range')
            with (Path(self.directory) / 'flaky.log').open('a') as log:
                print(f'{path.name} {requested or "-"}', file=log)
            if cut_archive.read_text().strip() == 'cut' and requested is None:
                cut_archive.write_text('resume')
                self.send_response(200)
                self.send_header('Content-Length', str(len(data)))
                self.end_headers()
                self.wfile.write(data[:len(data)//2])
                self.wfile.flush()
                self.close_connection = True
                return
            expected = f'bytes={len(data)//2}-'
            if cut_archive.read_text().strip() == 'resume' and requested == expected:
                start = len(data)//2
                self.send_response(206)
                self.send_header('Content-Range', f'bytes {start}-{len(data)-1}/{len(data)}')
                self.send_header('Content-Length', str(len(data)-start))
                self.end_headers()
                self.wfile.write(data[start:])
                cut_archive.unlink()
                return
            self.send_error(416)
            return
        cut = Path(self.directory) / 'cut-manifest'
        if cut.exists() and self.path == cut.read_text().splitlines()[0]:
            data = Path(self.translate_path(self.path)).read_bytes()
            requested = self.headers.get('Range')
            with (Path(self.directory) / 'cut-manifest.log').open('a') as log:
                print(requested or 'full', file=log)
            if requested is None:
                self.send_response(200)
                self.send_header('Content-Length', str(len(data)))
                self.end_headers()
                self.wfile.write(data[:len(data)//2])
                self.close_connection = True
            elif requested == f'bytes={len(data)//2}-':
                start = len(data)//2
                self.send_response(206)
                self.send_header('Content-Range', f'bytes {start}-{len(data)-1}/{len(data)}')
                self.send_header('Content-Length', str(len(data)-start))
                self.end_headers()
                self.wfile.write(data[start:])
            else:
                self.send_error(416)
            return
        part = Path(self.directory) / 'partial-path'
        if part.exists() and self.path == part.read_text().strip():
            path = Path(self.translate_path(self.path))
            data = path.read_bytes() if path.is_file() else b''
            self.send_response(206)
            self.send_header('Content-Length', str(len(data)))
            self.send_header('Content-Range', f'bytes 0-{len(data)-1}/{len(data)+1}')
            self.end_headers()
            self.wfile.write(data)
            return
        redirect = Path(self.directory) / 'redirect-away'
        if redirect.exists() and (self.path.startswith('/dl/latest/') or '.SHA256SUMS' in self.path):
            self.send_response(302)
            self.send_header('Location', 'https://github.com/should-never-be-contacted')
            self.send_header('Content-Length', '0')
            self.end_headers()
            return
        # release-kit /dl/latest/<platform>[?channel=preview]: 302 to a relative /dl/<file>.
        # heads/<channel>/<platform> holds the Location; stable falls back to preview.
        url = urlsplit(self.path)
        latest = re.fullmatch(r'/dl/latest/([a-z0-9]+)', url.path)
        if latest:
            channel = parse_qs(url.query).get('channel', ['stable'])[0]
            heads = Path(self.directory) / 'heads'
            order = ['preview'] if channel == 'preview' else ['stable', 'preview']
            for c in order:
                head = heads / c / latest.group(1)
                if head.is_file():
                    self.send_response(302)
                    self.send_header('Location', head.read_text().strip())
                    self.send_header('Content-Length', '0')
                    self.end_headers()
                    return
            self.send_error(404)
            return
        super().do_GET()

server = HTTPServer(('127.0.0.1', 0), partial(ReleaseFixture, directory=sys.argv[1]))
Path(sys.argv[2]).write_text(str(server.server_port))
server.serve_forever()
PY
  SERVER_PID=$!
  while [ "$i" -lt 100 ]; do
    if [ -s "$ready" ] && kill -0 "$SERVER_PID" 2>/dev/null; then
      read -r port <"$ready"
      BASE="http://127.0.0.1:$port"
      return 0
    fi
    kill -0 "$SERVER_PID" 2>/dev/null || break
    i=$((i + 1))
    sleep 0.05
  done
  printf 'FAIL: local release server did not become ready\n' >&2
  sed 's/^/    /' "$WORK/server.log" >&2
  exit 1
}
command -v curl >/dev/null 2>&1 || skip_all "missing dependency: curl"
start_server

# ---------------------------------------------------------------- helpers
env_for() { # home-dir -> prints env assignments used by every run
  printf '%s' "$1"
}

run_installer() { # home case-name release-base args...
  local home=$1 case=$2 base=$3
  shift 3
  # 保留安装器输出：CI 上若没有写出 unit，失败信息里要能直接看到安装器自己的诊断。
  HOME="$home" \
  GLIT_PREFIX="$home/prefix" \
  GLEANIT_HOME="$home/gleanit-home" \
  GLIT_RELEASE_BASE="$base" \
  GLIT_TEST_RELEASE_PUBKEY="$PUB" \
  GLIT_SKIP_SERVICE=1 \
  bash "$INSTALLER" "$@" >"$WORK/install-$case.log" 2>&1
  local rc=$?
  if [ $rc -ne 0 ]; then sed 's/^/    /' "$WORK/install-$case.log"; fi
  return $rc
}

# ---------------------------------------------------------------- 1. platform detection
check "platform detection: linux x64" bash -c \
  "GLIT_OS=Linux GLIT_ARCH=x86_64 bash '$INSTALLER' --print-platform | grep -qx 'linux x64'"
check "platform detection: macOS is rejected without an official package" bash -c \
  "! GLIT_OS=Darwin GLIT_ARCH=arm64 bash '$INSTALLER' --print-platform >/dev/null 2>&1"
check "platform detection: unknown CPU is rejected" bash -c \
  "! GLIT_OS=Linux GLIT_ARCH=riscv64 bash '$INSTALLER' --print-platform >/dev/null 2>&1"
check "platform detection: unknown OS is rejected" bash -c \
  "! GLIT_OS=Plan9 GLIT_ARCH=x86_64 bash '$INSTALLER' --print-platform >/dev/null 2>&1"

# ---------------------------------------------------------------- 1b. release-key trust root
# release-kit signs the manifest with the key whose public half is release-kit.json signing.publicKey; the release
# check holds the installer and gleanit-install to that same key.
check "the installer, gleanit-install and release-kit.json carry the same public key" bash -c \
  "cd '$ROOT' && RELEASE_VERSION=\$(sed -n 's/^version = \"\\(.*\\)\"/\\1/p' Cargo.toml | head -n 1) RELEASE_PLATFORMS='linuxx64 linuxarm64' node scripts/releases/check.mjs"

# ---------------------------------------------------------------- 2. good signature installs
C1="$WORK/c1"
mkdir -p "$C1"
check "good signature + sha256 installs" run_installer "$C1" good "$BASE/v1.0.0" --version 1.0.0 --no-desktop
check "installed glit reports the requested version" bash -c \
  "'$C1/prefix/bin/glit' --version | grep -q '1.0.0'"
check "tray lands alongside the daemon" test -x "$C1/prefix/bin/gleanit-tray"
check "license survives a headless install" cmp "$ROOT/LICENSE" "$C1/prefix/share/licenses/gleanit/LICENSE"
check "web console lands in bin/web next to the daemon" test -f "$C1/prefix/bin/web/index.html"
check "systemd user unit written (not enabled)" bash -c \
  "test -f '$C1/.config/systemd/user/gleanitd.service' || { \
     echo '--- installer output ---'; sed 's/^/    /' '$WORK/install-good.log'; \
     echo '--- files under HOME ---'; find '$C1' -maxdepth 4 -name 'gleanitd.*' 2>/dev/null; \
     exit 1; }"
check "unit points at the installed daemon" expect_contains \
  "$C1/.config/systemd/user/gleanitd.service" "$C1/prefix/bin/gleanitd"
check "state dir records the installed version" expect_contains "$C1/.local/share/gleanit/installed-version" "1.0.0"
C1D="$WORK/c1d"
mkdir -p "$C1D"
check "XDG_CONFIG_HOME is honoured when the user sets it" bash -c \
  "HOME='$C1D' XDG_CONFIG_HOME='$C1D/xdgconf' GLIT_PREFIX='$C1D/prefix' GLEANIT_HOME='$C1D/gleanit-home' \
   GLIT_RELEASE_BASE='$BASE/v1.0.0' GLIT_TEST_RELEASE_PUBKEY='$PUB' GLIT_SKIP_SERVICE=1 \
   bash '$INSTALLER' --version 1.0.0 --no-desktop >/dev/null 2>&1 \
   && test -f '$C1D/xdgconf/systemd/user/gleanitd.service' \
   && test ! -e '$C1D/.config/systemd/user/gleanitd.service'"
check "installer never invokes sudo" bash -c "! grep -Eq '^[[:space:]]*sudo([[:space:]]|$)|\\\$\([[:space:]]*sudo|&&[[:space:]]*sudo|[;|][[:space:]]*sudo' '$INSTALLER'"

# ---------------------------------------------------------------- 3. idempotent re-run
check "second run is an idempotent upgrade" run_installer "$C1" again "$BASE/v1.0.0" --version 1.0.0 --no-desktop
check "still reports the same version after re-run" bash -c "'$C1/prefix/bin/glit' --version | grep -q '1.0.0'"

# ---------------------------------------------------------------- 3b. exact version gate
C1B="$WORK/c1b"
mkdir -p "$C1B"
check "a prerelease glit cannot satisfy a stable version request" expect_nonzero bash -c \
  "HOME='$C1B' GLIT_PREFIX='$C1B/prefix' GLEANIT_HOME='$C1B/gleanit-home' GLIT_RELEASE_BASE='$BASE/v1.2.0' GLIT_TEST_RELEASE_PUBKEY='$PUB' GLIT_SKIP_SERVICE=1 bash '$INSTALLER' --version 1.2.0 --no-desktop"
check "nothing installed after the version mismatch" expect_absent "$C1B/prefix/bin/glit"

# ---------------------------------------------------------------- 4. source confinement
C2="$WORK/c2"
mkdir -p "$C2"
check "multiple release bases are rejected, even when the second works" expect_nonzero bash -c \
  "HOME='$C2' GLIT_PREFIX='$C2/prefix' GLEANIT_HOME='$C2/gleanit-home' GLIT_RELEASE_BASE='http://127.0.0.1:1/v1.0.0 $BASE/v1.0.0' GLIT_TEST_RELEASE_PUBKEY='$PUB' GLIT_SKIP_SERVICE=1 bash '$INSTALLER' --version 1.0.0 --no-desktop"
check "rejected source list installed nothing" expect_absent "$C2/prefix/bin/glit"

# ---------------------------------------------------------------- 5. tampered manifest (signature)
C3="$WORK/c3"
mkdir -p "$C3"
check "tampered SHA256SUMS is rejected (bad signature)" expect_nonzero bash -c \
  "HOME='$C3' GLIT_PREFIX='$C3/prefix' GLEANIT_HOME='$C3/gleanit-home' GLIT_RELEASE_BASE='$BASE/tampered-sums' GLIT_TEST_RELEASE_PUBKEY='$PUB' GLIT_SKIP_SERVICE=1 bash '$INSTALLER' --version 1.0.0 --no-desktop"
check "nothing was installed from a tampered manifest" expect_absent "$C3/prefix/bin/glit"

# ---------------------------------------------------------------- 6. tampered artifact (hash)
C4="$WORK/c4"
mkdir -p "$C4"
check "tampered artifact fails the signed sha256" expect_nonzero bash -c \
  "HOME='$C4' GLIT_PREFIX='$C4/prefix' GLEANIT_HOME='$C4/gleanit-home' GLIT_RELEASE_BASE='$BASE/tampered-artifact' GLIT_TEST_RELEASE_PUBKEY='$PUB' GLIT_SKIP_SERVICE=1 bash '$INSTALLER' --version 1.0.0 --no-desktop"
check "nothing was installed from a tampered artifact" expect_absent "$C4/prefix/bin/glit"

# ---------------------------------------------------------------- 7. garbage signature
C5="$WORK/c5"
mkdir -p "$C5"
check "garbage signature is rejected" expect_nonzero bash -c \
  "HOME='$C5' GLIT_PREFIX='$C5/prefix' GLEANIT_HOME='$C5/gleanit-home' GLIT_RELEASE_BASE='$BASE/bad-signature' GLIT_TEST_RELEASE_PUBKEY='$PUB' GLIT_SKIP_SERVICE=1 bash '$INSTALLER' --version 1.0.0 --no-desktop"
check "nothing was installed from a garbage signature" expect_absent "$C5/prefix/bin/glit"

# ---------------------------------------------------------------- 8. wrong public key
C5B="$WORK/c5b"
mkdir -p "$C5B"
check "a different public key does not trust this release" expect_nonzero bash -c \
  "HOME='$C5B' GLIT_PREFIX='$C5B/prefix' GLEANIT_HOME='$C5B/gleanit-home' GLIT_RELEASE_BASE='$BASE/v1.0.0' GLIT_TEST_RELEASE_PUBKEY='AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA' GLIT_SKIP_SERVICE=1 bash '$INSTALLER' --version 1.0.0 --no-desktop"

# ---------------------------------------------------------------- 9. rollback on failed health check
C6="$WORK/c6"
mkdir -p "$C6"
run_installer "$C6" rollback-setup "$BASE/v1.0.0" --version 1.0.0 --no-desktop >/dev/null 2>&1
check "baseline 1.0.0 installed before the failed upgrade" bash -c "'$C6/prefix/bin/glit' --version | grep -q '1.0.0'"
check "unhealthy upgrade exits non-zero" expect_nonzero bash -c \
  "HOME='$C6' GLIT_PREFIX='$C6/prefix' GLEANIT_HOME='$C6/gleanit-home' GLIT_RELEASE_BASE='$BASE/v1.1.0' GLIT_TEST_RELEASE_PUBKEY='$PUB' GLIT_SKIP_SERVICE=1 bash '$INSTALLER' --version 1.1.0 --no-desktop"
check "rollback restored the previous glit" bash -c "'$C6/prefix/bin/glit' --version | grep -q '1.0.0'"
check "rollback is recorded in the installed-version file" expect_contains "$C6/.local/share/gleanit/installed-version" "1.0.0"
check "rollback message is printed" bash -c \
  "HOME='$C6' GLIT_PREFIX='$C6/prefix' GLEANIT_HOME='$C6/gleanit-home' GLIT_RELEASE_BASE='$BASE/v1.1.0' GLIT_TEST_RELEASE_PUBKEY='$PUB' GLIT_SKIP_SERVICE=1 bash '$INSTALLER' --version 1.1.0 --no-desktop 2>&1 | grep -qi 'rollback\\|rolling back\\|rolled back'"

# ---------------------------------------------------------------- 9b. openssl verifier explicitly
C6B="$WORK/c6b"
mkdir -p "$C6B"
check "openssl Ed25519 verifier accepts a good signature" bash -c \
  "HOME='$C6B' GLIT_PREFIX='$C6B/prefix' GLEANIT_HOME='$C6B/gleanit-home' GLIT_RELEASE_BASE='$BASE/v1.0.0' GLIT_TEST_RELEASE_PUBKEY='$PUB' GLIT_SKIP_SERVICE=1 GLIT_VERIFIER=openssl bash '$INSTALLER' --version 1.0.0 --no-desktop"
check "openssl verifier rejects a tampered manifest" expect_nonzero bash -c \
  "HOME='$C6B' GLIT_PREFIX='$C6B/prefix2' GLEANIT_HOME='$C6B/gleanit-home2' GLIT_RELEASE_BASE='$BASE/tampered-sums' GLIT_TEST_RELEASE_PUBKEY='$PUB' GLIT_SKIP_SERVICE=1 GLIT_VERIFIER=openssl bash '$INSTALLER' --version 1.0.0 --no-desktop"

# ---------------------------------------------------------------- 10. perl verifier fallback
if command -v perl >/dev/null 2>&1; then
  C7="$WORK/c7"
  mkdir -p "$C7"
  check "pure-perl Ed25519 verifier accepts a good signature" bash -c \
    "HOME='$C7' GLIT_PREFIX='$C7/prefix' GLEANIT_HOME='$C7/gleanit-home' GLIT_RELEASE_BASE='$BASE/v1.0.0' GLIT_TEST_RELEASE_PUBKEY='$PUB' GLIT_SKIP_SERVICE=1 GLIT_VERIFIER=perl bash '$INSTALLER' --version 1.0.0 --no-desktop"
  check "pure-perl verifier installed glit" test -x "$C7/prefix/bin/glit"
  C8="$WORK/c8"
  mkdir -p "$C8"
  check "pure-perl verifier rejects a tampered manifest" expect_nonzero bash -c \
    "HOME='$C8' GLIT_PREFIX='$C8/prefix' GLEANIT_HOME='$C8/gleanit-home' GLIT_RELEASE_BASE='$BASE/tampered-sums' GLIT_TEST_RELEASE_PUBKEY='$PUB' GLIT_SKIP_SERVICE=1 GLIT_VERIFIER=perl bash '$INSTALLER' --version 1.0.0 --no-desktop"
  check "nothing installed by the perl verifier on failure" expect_absent "$C8/prefix/bin/glit"
else
  printf 'ok %d - perl verifier skipped (no perl)\n' "$((N + 1))"
fi

# ---------------------------------------------------------------- 10b. failed first install leaves nothing behind
C9="$WORK/c9"
mkdir -p "$C9"
check "failed first install exits non-zero" expect_nonzero bash -c \
  "HOME='$C9' GLIT_PREFIX='$C9/prefix' GLEANIT_HOME='$C9/gleanit-home' GLIT_RELEASE_BASE='$BASE/v1.1.0' GLIT_TEST_RELEASE_PUBKEY='$PUB' GLIT_SKIP_SERVICE=1 bash '$INSTALLER' --version 1.1.0 --no-desktop"
check "failed first install removed its binaries" expect_absent "$C9/prefix/bin"
check "failed first install wrote no installed-version record" expect_absent "$C9/.local/share/gleanit/installed-version"
check "failed first install wrote no service unit" expect_absent "$C9/.config/systemd/user/gleanitd.service"

# ---------------------------------------------------------------- 10c. version with a leading v
C10="$WORK/c10"
mkdir -p "$C10"
check "--version v1.0.0 is normalised, not doubled" run_installer "$C10" vprefix "$BASE/v1.0.0" --version v1.0.0 --no-desktop
check "v-prefixed request installed 1.0.0" bash -c "'$C10/prefix/bin/glit' --version | grep -q '1.0.0'"

# ---------------------------------------------------------------- 10c2. upgrade while the daemon is running
C12="$WORK/c12"
mkdir -p "$C12"
check "first install for the busy-binary upgrade" run_installer "$C12" busy1 "$BASE/v1.0.0" --version 1.0.0 --no-desktop
# Keep a real executable open; some Linux systems implement sleep as a multicall binary.
cp "$BASH" "$C12/prefix/bin/gleanitd"
mkfifo "$WORK/busy-daemon.fifo"
exec 8<>"$WORK/busy-daemon.fifo"
"$C12/prefix/bin/gleanitd" -c 'read -r _' <&8 &
BUSY_PID=$!
check "the old daemon binary is running before replacement" kill -0 "$BUSY_PID"
check "upgrading over a running daemon binary succeeds" run_installer "$C12" busy2 "$BASE/v1.0.0" --version 1.0.0 --no-desktop
check "the running binary was replaced, not left in place" bash -c "head -c 2 '$C12/prefix/bin/gleanitd' | grep -q '#!'"
kill "$BUSY_PID" 2>/dev/null || true
wait "$BUSY_PID" 2>/dev/null || true
exec 8>&-

# ---------------------------------------------------------------- 10c3. a dropped download resumes
# 慢网络上下载常被中途掐断：第一次只给一半就断开，安装器必须用 Range 续上剩下的部分，而不是整个放弃。
: >"$SRV/flaky.log"
printf 'cut\n' >"$SRV/cut-archive"
C13="$WORK/c13"
mkdir -p "$C13"
check "a download cut off halfway resumes and installs" run_installer "$C13" resume "$BASE/v1.0.0" --version 1.0.0 --no-desktop
check "the second request asked only for the missing bytes" expect_contains "$SRV/flaky.log" "tar.gz bytes="

# ---------------------------------------------------------------- 10d. test key override needs its gate
C11="$WORK/c11"
mkdir -p "$C11"
check "test public key override is refused without GLIT_ALLOW_TEST_PUBKEY=1" expect_nonzero bash -c \
  "env -u GLIT_ALLOW_TEST_PUBKEY HOME='$C11' GLIT_PREFIX='$C11/prefix' GLEANIT_HOME='$C11/gleanit-home' GLIT_RELEASE_BASE='$BASE/v1.0.0' GLIT_TEST_RELEASE_PUBKEY='$PUB' GLIT_SKIP_SERVICE=1 bash '$INSTALLER' --version 1.0.0 --no-desktop"
check "gated override installed nothing" expect_absent "$C11/prefix/bin/glit"

# ---------------------------------------------------------------- 10b. attaching to hosts
check "install attaches to the hosts on this machine" grep -qx 'connect' "$C1/prefix/bin/glit.calls"
C10B="$WORK/c10b"
mkdir -p "$C10B"
check "a host that cannot be attached does not fail the install" bash -c \
  "STUB_CONNECT_FAILS=1 HOME='$C10B' GLIT_PREFIX='$C10B/prefix' GLEANIT_HOME='$C10B/gleanit-home' GLIT_RELEASE_BASE='$BASE/v1.0.0' GLIT_TEST_RELEASE_PUBKEY='$PUB' GLIT_SKIP_SERVICE=1 bash '$INSTALLER' --version 1.0.0 --no-desktop 2>&1 | grep -q 'No host attached yet'"
check "the install without a host still produced glit" test -x "$C10B/prefix/bin/glit"
C10C="$WORK/c10c"
mkdir -p "$C10C"
check "GLIT_SKIP_CONNECT=1 installs without touching any host" bash -c \
  "GLIT_SKIP_CONNECT=1 HOME='$C10C' GLIT_PREFIX='$C10C/prefix' GLEANIT_HOME='$C10C/gleanit-home' GLIT_RELEASE_BASE='$BASE/v1.0.0' GLIT_TEST_RELEASE_PUBKEY='$PUB' GLIT_SKIP_SERVICE=1 bash '$INSTALLER' --version 1.0.0 --no-desktop >/dev/null 2>&1 && test ! -e '$C10C/prefix/bin/glit.calls'"

# ---------------------------------------------------------------- 10e. desktop entry and hicolor app icon
C14="$WORK/c14"
# The four-program release has no desktop executable. Test a separately installed desktop.
mkdir -p "$C14/prefix/bin"
printf '#!/bin/sh\nexit 0\n' >"$C14/prefix/bin/gleanit-desktop"
chmod 0755 "$C14/prefix/bin/gleanit-desktop"
ICON_SIZES="16 32 48 64 128 256 512"
check "install with the desktop entry succeeds" run_installer "$C14" desktop "$BASE/v1.0.0" --version 1.0.0
check "desktop entry names the app icon" expect_contains "$C14/.local/share/applications/gleanit.desktop" "^Icon=org.gleanit.Desktop$"
check "desktop entry ties the window to the entry" expect_contains "$C14/.local/share/applications/gleanit.desktop" "^StartupWMClass=org.gleanit.Desktop$"
check "desktop entry launches the installed binary" expect_contains "$C14/.local/share/applications/gleanit.desktop" "^Exec=$C14/prefix/bin/gleanit-desktop$"
check "scalable icon lands in hicolor" cmp "$ROOT/surfaces/linux/resources/org.gleanit.Desktop.svg" "$C14/.local/share/icons/hicolor/scalable/apps/org.gleanit.Desktop.svg"
for size in $ICON_SIZES; do
  check "${size}px icon lands in hicolor" cmp "$ROOT/surfaces/linux/resources/icons/hicolor/${size}x${size}/apps/org.gleanit.Desktop.png" "$C14/.local/share/icons/hicolor/${size}x${size}/apps/org.gleanit.Desktop.png"
done
check "uninstall after a desktop install succeeds" bash -c \
  "HOME='$C14' GLIT_PREFIX='$C14/prefix' GLEANIT_HOME='$C14/gleanit-home' GLIT_SKIP_SERVICE=1 GLIT_SKIP_CONNECT=1 bash '$INSTALLER' --uninstall >/dev/null 2>&1"
check "uninstall removed the desktop entry" expect_absent "$C14/.local/share/applications/gleanit.desktop"
check "uninstall removed every app icon" bash -c "! find '$C14/.local/share/icons' -name 'org.gleanit.Desktop.*' | grep -q ."
check "--no-desktop installs no app icon" expect_absent "$C10/.local/share/icons"
check "explicit downgrade to a legacy archive succeeds" run_installer "$C10" legacy "$BASE/v0.9.0" --version 0.9.0 --no-desktop
check "a legacy archive does not inherit the newer license" expect_absent "$C10/prefix/share/licenses/gleanit/LICENSE"

# ---------------------------------------------------------------- 11. uninstall
check "uninstall removes binaries and the unit, keeps the home" bash -c \
  "HOME='$C1' GLIT_PREFIX='$C1/prefix' GLEANIT_HOME='$C1/gleanit-home' GLIT_SKIP_SERVICE=1 bash '$INSTALLER' --uninstall"
check "uninstall detached from the hosts before removing glit" grep -qx 'connect --undo' "$C1/prefix/bin/glit.calls"
check "uninstall removed glit" expect_absent "$C1/prefix/bin/glit"
check "uninstall removed the license" expect_absent "$C1/prefix/share/licenses/gleanit/LICENSE"
check "uninstall removed the web console" expect_absent "$C1/prefix/bin/web"
check "uninstall removed the unit" expect_absent "$C1/.config/systemd/user/gleanitd.service"
check "uninstall kept GLEANIT_HOME without --purge" test -d "$C1/gleanit-home"
check "uninstall --purge removes GLEANIT_HOME" bash -c \
  "HOME='$C1' GLIT_PREFIX='$C1/prefix' GLEANIT_HOME='$C1/gleanit-home' GLIT_SKIP_SERVICE=1 bash '$INSTALLER' --uninstall --purge && test ! -e '$C1/gleanit-home'"

# ---------------------------------------------------------------- 12. purge safety guards
C12="$WORK/c12"
mkdir -p "$C12/home" "$C12/home/sub"
printf 'keep\n' >"$C12/home/keep.txt"
printf 'keep\n' >"$C12/home/sub/keep.txt"
ln -sfn "$C12/home" "$C12/home-link"

purge_keeps() { # label glit_home home
  local label=$1 glit_home=$2 home=$3
  check "purge refuses $label" bash -c \
    "! HOME='$home' GLEANIT_HOME='$glit_home' GLIT_PREFIX='$C12/prefix' GLIT_SKIP_SERVICE=1 bash '$INSTALLER' --uninstall --purge >/dev/null 2>&1"
  check "purge refusing $label deleted nothing" test -f "$home/keep.txt"
}

purge_keeps "HOME with a trailing slash" "$C12/home/" "$C12/home"
purge_keeps "HOME with /. appended" "$C12/home/." "$C12/home"
purge_keeps "a symlink that resolves to HOME" "$C12/home-link" "$C12/home"
purge_keeps "an ancestor of HOME" "$C12/home" "$C12/home/sub"

source "$HERE/install_resolution.fixture.sh"

check "installer health checks leave no watchdog process" expect_no_health_watchdogs

printf '\n%d checks, %d failed\n' "$N" "$FAILED"
[ "$FAILED" -eq 0 ] || exit 1
exit 0
