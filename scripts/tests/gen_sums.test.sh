#!/usr/bin/env bash
# 签名清单格式测试：用一次性 Ed25519 密钥直接以 openssl 签发 release-kit 格式的
# gleanit-<版本>.SHA256SUMS 与 .sig，核对格式，再用 scripts/install.sh 从一个提供
# /dl/... 路径的本地「假发布源」完成一次验签安装。
# 不联网、不 sudo；缺依赖以 77 跳过。
set -u

HERE=$(cd "$(dirname "$0")" && pwd)
ROOT=$(cd "$HERE/../.." && pwd)
INSTALLER="$ROOT/scripts/install.sh"
WORK=$(mktemp -d "${TMPDIR:-/tmp}/glit-gen-sums-test.XXXXXX") || exit 1
N=0
FAILED=0
SERVER_PID=""
VERSION=2.3.4
TAG="gleanit-$VERSION"
COMMIT=0123456789abcdef0123456789abcdef01234567

cleanup() {
  if [ -n "$SERVER_PID" ]; then kill "$SERVER_PID" 2>/dev/null; wait "$SERVER_PID" 2>/dev/null; fi
  rm -rf "$WORK"
}
trap cleanup EXIT INT TERM

skip_all() { printf 'SKIP: %s\n' "$*"; exit 77; }

for tool in openssl python3 curl; do
  command -v "$tool" >/dev/null 2>&1 || skip_all "missing dependency: $tool"
done
command -v sha256sum >/dev/null 2>&1 || command -v shasum >/dev/null 2>&1 || skip_all "missing dependency: sha256sum or shasum"
[ -f "$INSTALLER" ] || { printf 'FAIL: installer not found\n'; exit 1; }

check() {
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
expect_nonzero() { if "$@" >"$WORK/run.out" 2>&1; then printf 'expected a non-zero exit\n'; sed 's/^/    /' "$WORK/run.out"; return 1; fi; }
sha256() {
  if command -v sha256sum >/dev/null 2>&1; then sha256sum "$1" | cut -d' ' -f1
  else shasum -a 256 "$1" | cut -d' ' -f1; fi
}

DL="$WORK/srv/dl"
mkdir -p "$WORK/keys" "$DL"
openssl genpkey -algorithm ed25519 -out "$WORK/keys/release.pem" >/dev/null 2>&1 || skip_all "openssl cannot generate Ed25519 keys"
openssl pkey -in "$WORK/keys/release.pem" -pubout -out "$WORK/keys/release.pub" >/dev/null 2>&1 || skip_all "openssl cannot export an Ed25519 public key"
PUB=$(openssl pkey -in "$WORK/keys/release.pem" -pubout -outform DER 2>/dev/null | tail -c 32 | openssl base64 -A | tr '+/' '-_' | tr -d '=')

# 假包：两个架构，顶层 VERSION 加 bin/glit（打印版本），与 release-kit 发布的包一致。
STAGE="$WORK/stage"
mkdir -p "$STAGE/bin"
printf '%s\n' "$VERSION" >"$STAGE/VERSION"
cat >"$STAGE/bin/glit" <<STUB
#!/bin/sh
if [ "\${1:-}" = "--version" ]; then printf 'glit $VERSION\n'; exit 0; fi
exit 0
STUB
printf '#!/bin/sh\nexit 0\n' >"$STAGE/bin/gleanitd"
printf '#!/bin/sh\nexit 0\n' >"$STAGE/bin/gleanit-sandbox-exec"
chmod 0755 "$STAGE/bin/glit" "$STAGE/bin/gleanitd" "$STAGE/bin/gleanit-sandbox-exec"
for arch in x64 arm64; do
  tar -czf "$DL/$TAG-linux-$arch.tar.gz" -C "$STAGE" VERSION bin
done

# ---------------------------------------------------------------- signing
SUMS="$DL/$TAG.SHA256SUMS"
{
  for arch in x64 arm64; do printf '%s  %s\n' "$(sha256 "$DL/$TAG-linux-$arch.tar.gz")" "$TAG-linux-$arch.tar.gz"; done
  printf 'commit %s %s\n' "$COMMIT" "$TAG"
} >"$SUMS"
openssl pkeyutl -sign -inkey "$WORK/keys/release.pem" -rawin -in "$SUMS" -out "$WORK/sig.bin" >/dev/null 2>&1 \
  || skip_all "openssl cannot sign with Ed25519"
openssl base64 -A -in "$WORK/sig.bin" | tr -d '\n' >"$SUMS.sig"

check "each package line is <64 hex>  <file>" bash -c \
  "[ \"\$(grep -Ec '^[0-9a-f]{64}  $TAG-linux-(x64|arm64)\\.tar\\.gz$' '$SUMS')\" = 2 ]"
check "the last line is the commit line for gleanit-<version>" bash -c \
  "[ \"\$(tail -n 1 '$SUMS')\" = 'commit $COMMIT $TAG' ]"
check "the manifest ends with a newline" bash -c "[ \"\$(tail -c 1 '$SUMS' | od -An -tx1 | tr -d ' ')\" = 0a ]"
check "the signature is standard base64 without a newline" bash -c \
  "grep -Eq '^[A-Za-z0-9+/]+={0,2}$' '$SUMS.sig' && [ \"\$(tail -c 1 '$SUMS.sig')\" = = ] && [ \$(wc -l <'$SUMS.sig') -eq 0 ]"
check "the signature decodes to 64 bytes" bash -c \
  "openssl base64 -d -A -in '$SUMS.sig' -out '$WORK/sig.check' && [ \$(wc -c <'$WORK/sig.check') -eq 64 ]"
check "the signature verifies with the public key" \
  openssl pkeyutl -verify -pubin -inkey "$WORK/keys/release.pub" -rawin -in "$SUMS" -sigfile "$WORK/sig.check"

# ---------------------------------------------------------------- install from it
start_server() {
  local port try i
  for try in 1 2 3 4 5; do
    port=$((20000 + ($$ + try * 613) % 20000))
    python3 -m http.server "$port" --bind 127.0.0.1 --directory "$WORK/srv" >"$WORK/server.log" 2>&1 &
    SERVER_PID=$!
    i=0
    while [ $i -lt 50 ]; do
      if curl -fsS -m 1 -o /dev/null "http://127.0.0.1:$port/" 2>/dev/null; then
        BASE="http://127.0.0.1:$port"
        return 0
      fi
      i=$((i + 1))
      sleep 0.1
    done
    kill "$SERVER_PID" 2>/dev/null
    wait "$SERVER_PID" 2>/dev/null
    SERVER_PID=""
  done
  skip_all "could not start the local release server"
}
start_server

install_from() { # home arch
  HOME="$1" GLIT_OS=Linux GLIT_ARCH="$2" GLIT_PREFIX="$1/prefix" GLEANIT_HOME="$1/gleanit-home" GLIT_RELEASE_BASE="$BASE" \
    GLIT_TEST_RELEASE_PUBKEY="$PUB" GLIT_ALLOW_TEST_PUBKEY=1 GLIT_SKIP_SERVICE=1 GLIT_SKIP_CONNECT=1 \
    bash "$INSTALLER" --version "$VERSION" --no-desktop
}
for arch in x64 arm64; do
  check "install.sh installs linux-$arch from the signed manifest" install_from "$WORK/home-$arch" "$arch"
  check "installed linux-$arch glit reports $VERSION" bash -c "[ \"\$('$WORK/home-$arch/prefix/bin/glit' --version)\" = 'glit $VERSION' ]"
  check "the VERSION file is not installed as a binary" test ! -e "$WORK/home-$arch/prefix/bin/VERSION"
done
check "the installer fetched only /dl/ paths" bash -c "! grep -E '\"GET ' '$WORK/server.log' | grep -v '\"GET /dl/$TAG' | grep -v '\"GET / '"

printf 'tampered' >>"$DL/$TAG-linux-x64.tar.gz"
check "a package that no longer matches the signed digest is refused" expect_nonzero install_from "$WORK/home-tampered" x64
check "nothing installed from the tampered package" test ! -e "$WORK/home-tampered/prefix/bin/glit"

printf '\n%d checks, %d failed\n' "$N" "$FAILED"
[ "$FAILED" -eq 0 ] || exit 1
exit 0
