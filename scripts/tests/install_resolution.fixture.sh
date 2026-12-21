# Sourced by install_verify_sig.test.sh; real HTTP and verifier, safe locally built glit.
# The loopback server plays the release-kit origin: /dl/latest/<platform> answers 302 from
# $SRV/heads/<channel>/<platform>, and /dl/<file> serves $SRV/dl/<file>.
mkdir -p "$SRV/heads/"{stable,preview} "$WORK/shims"
stable=2.1.5; preview=2.1.6
mk_release "$stable" 1 "$SRV"
# One immutable manifest covers both preview packages.
mk_release "$preview" 1 "$SRV" '' 'x64 arm64'
head_record() { # channel arch version|none
  if [ "$3" = none ]; then rm -f "$SRV/heads/$1/linux$2"
  else printf '/dl/gleanit-%s-linux-%s.tar.gz\n' "$3" "$2" >"$SRV/heads/$1/linux$2"; fi
}
head_record stable x64 "$stable"
head_record stable arm64 none
head_record preview arm64 "$preview"
head_record preview x64 "$preview"

# Keep production trust immutable. Replace just the known public key in a private copy
# for this generated signer; a changed/missing embedded key will fail the positive cases.
sed "s/^RELEASE_PUBKEY=\"QbWLzC1yhOWroLTHtHiAAvVWq1UtWDiQP--D9wHaLU8\"$/RELEASE_PUBKEY=\"$PUB\"/" "$INSTALLER" >"$WORK/signed-fixture-installer"
export REAL_CURL=$(command -v curl) OFFICIAL=https://gleanit.plutokeating.beer BASE WORK
cat >"$WORK/shims/curl" <<'SH'
#!/usr/bin/env bash
url=${!#}
printf '%s\n' "$url" >>"$WORK/requests${FIXTURE_RUN:-}"
case "$url" in "$OFFICIAL"/*) ;; *) echo "$url" >>"$WORK/forbidden"; exit 22 ;; esac
if [[ -n ${PAUSE_ARCHIVE:-} && $url = *.tar.gz ]]; then
  echo ready >"$WORK/archive-ready"
  read -r -t 30 _ <"$WORK/archive-resume" || exit 1
fi
# Any redirect accidentally followed goes through a loopback-only proxy (including CONNECT).
exec "$REAL_CURL" "${@:1:$#-1}" "$BASE${url#"$OFFICIAL"}"
SH
for tool in wget npm npx gh; do
  printf '#!/bin/sh\necho "%s $*" >>"$WORK/forbidden"; exit 1\n' "$tool" >"$WORK/shims/$tool"
done
chmod +x "$WORK/shims/"*
official_install() { # home arch [flags]
  local home=$1 arch=$2; shift 2
  : >"$WORK/requests${FIXTURE_RUN:-}"
  HOME="$home" PATH="${FIXTURE_PATH:-$WORK/shims:$PATH}" GLIT_ARCH="$arch" GLIT_OS=Linux GLIT_SKIP_SERVICE=1 \
    GLIT_PREFIX="$home/.local" GLEANIT_HOME="$home/gleanit-home" GLIT_SKIP_CONNECT=0 GLEANIT_VERSION='' GLIT_RELEASE_BASE='' GLIT_TEST_RELEASE_PUBKEY='' \
    FIXTURE_NETNS="${FIXTURE_NETNS:-}" \
    no_proxy=127.0.0.1 NO_PROXY=127.0.0.1 http_proxy="$BASE" https_proxy="$BASE" ALL_PROXY="$BASE" \
    GLIT_SITE=https://invalid.example GLIT_CN_MIRROR=https://invalid.example GLEANIT_CN=1 \
    bash "${FIXTURE_INSTALLER:-$WORK/signed-fixture-installer}" "$@" >"$WORK/stdout${FIXTURE_RUN:-}" 2>"$WORK/stderr${FIXTURE_RUN:-}"
}
exact_requests() {
  printf "$OFFICIAL/%s\n" "$@" | diff -u - "$WORK/requests"
}
release_requests() { # optional latest request, then one immutable verified package
  local v=$1 arch=$2; shift 2
  exact_requests "$@" "dl/gleanit-$v.SHA256SUMS" "dl/gleanit-$v.SHA256SUMS.sig" "dl/gleanit-$v-linux-$arch.tar.gz"
}
s="$WORK/official-stable"; p="$WORK/official-preview"; bad="$WORK/official-reject"
export FIXTURE_NETNS="$WORK/host.netns"
check 'default --cn resolves stable x64 through the latest redirect' official_install "$s" x64 --cn
unset FIXTURE_NETNS
check 'host attachment requests an isolated network namespace' expect_contains "$WORK/host.netns" 1
check 'stable resolution and all three downloads use only the official origin' release_requests "$stable" x64 dl/latest/linuxx64
check 'resolved stable version goes to stderr' expect_contains "$WORK/stderr" "stable channel selected $stable for linux-x64"
check 'installed stable reports its version' expect_eq "$("$s/.local/bin/glit" --version)" "glit $stable"

# Pause default stable *after* its optimistic version check. While it is in flight,
# a second installer publishes preview to the same prefix. No wall-clock sleeps.
concurrent_upgrade() (
  local home="$WORK/concurrent" rc=0
  mkfifo "$WORK/archive-ready" "$WORK/archive-resume" || return 1
  exec 7<>"$WORK/archive-ready" 8<>"$WORK/archive-resume"
  FIXTURE_RUN=-older PAUSE_ARCHIVE=1 official_install "$home" x64 & local older=$!
  read -r -t 15 -u 7 || rc=1
  if [ "$rc" = 0 ]; then PROBE_PREFIX_LOCK="$WORK/lock-at-health" official_install "$home" x64 --channel preview || rc=1; fi
  printf 'resume\n' >&8
  if wait "$older"; then echo 'delayed stable installer overwrote preview'; return 1; fi
  [ "$rc" = 0 ] && grep -Fxq held "$WORK/lock-at-health" &&
    grep -Fq "keeping installed $preview" "$WORK/stderr-older" &&
    grep -Fxq "$preview" "$home/.local/share/gleanit/installed-version" &&
    [ "$("$home/.local/bin/glit" --version)" = "glit $preview" ]
)
check 'delayed default install refuses to overwrite concurrent preview binary and receipt' concurrent_upgrade
check 'stable absent for arm64: the server redirects to the signed arm64 preview' official_install "$WORK/arm-preview" arm64 --no-cn
check 'actual version goes to stderr' expect_contains "$WORK/stderr" "stable channel selected $preview for linux-arm64"
check 'fallback is one latest request and one preview release' release_requests "$preview" arm64 dl/latest/linuxarm64
check 'explicit preview (--mirror compatibility flag)' official_install "$p" x64 --channel preview --mirror
check 'preview asks for the preview channel only' release_requests "$preview" x64 'dl/latest/linuxx64?channel=preview'
check 'preview selection goes to stderr' expect_contains "$WORK/stderr" "preview channel selected $preview for linux-x64"
check 'legacy explicit mirror origin is ignored for pins' official_install "$s" x64 --mirror https://gleanit.plutokeating.beer --version "v$stable"
check 'a pin never asks for latest' release_requests "$stable" x64
mkdir "$WORK/no-userns"
printf '#!/bin/sh\nexit 1\n' >"$WORK/no-userns/unshare"; chmod +x "$WORK/no-userns/unshare"
FIXTURE_PATH="$WORK/no-userns:$WORK/shims:$PATH" check 'disabled user namespaces defer host attachment, not installation' official_install "$WORK/deferred" x64 --version "$stable"
check 'disabled isolation never invokes connect with the normal network' expect_absent "$WORK/deferred/.local/bin/glit.calls"
check 'offline attachment failure explains manual attachment' expect_contains "$WORK/stdout" 'No host attached yet'
FIXTURE_PATH="$WORK/no-userns:$WORK/shims:$PATH" check 'disabled user namespaces still permit checking an installed version' official_install "$WORK/deferred" x64
check 'foreign mirror fails before any fetch' expect_nonzero official_install "$bad" x64 --mirror=https://registry.npmjs.org
check 'foreign mirror attempted no requests' test ! -s "$WORK/requests"
check 'a prerelease pin is refused' expect_nonzero official_install "$bad" x64 --version 2.1.7-rc.1
check 'refused pin attempted no requests' test ! -s "$WORK/requests"
head_record preview x64 none
check 'preview refuses to substitute stable when preview is absent' expect_nonzero official_install "$bad" x64 --channel=preview
check 'absent preview stops at its latest request' exact_requests 'dl/latest/linuxx64?channel=preview'
check '404 explains that the channel has no package' expect_contains "$WORK/stderr" 'no preview package for linux-x64'
head_record preview x64 "$preview"
check 'default does not downgrade the installed newer preview' expect_nonzero official_install "$p" x64
check 'automatic downgrade stops before manifest' exact_requests dl/latest/linuxx64
check 'installed newer preview is untouched' grep -Fxq "$preview" "$p/.local/share/gleanit/installed-version"
echo "$stable" >"$p/.local/share/gleanit/installed-version"
check 'stale shared receipt cannot authorize a downgrade of this prefix' expect_nonzero official_install "$p" x64
check 'stale receipt failure precedes any manifest' exact_requests dl/latest/linuxx64
check 'explicit pin authorizes downgrade' official_install "$p" x64 --version="v$stable"
check 'explicit pin bypasses latest' release_requests "$stable" x64
cp "$SRV/dl/gleanit-$stable.SHA256SUMS.sig" "$WORK/stable.sig"
printf 'invalid' >"$SRV/dl/gleanit-$stable.SHA256SUMS.sig"
check 'bad stable signature aborts' expect_nonzero official_install "$bad" x64
check 'bad stable signature stops before the package' exact_requests dl/latest/linuxx64 "dl/gleanit-$stable.SHA256SUMS" "dl/gleanit-$stable.SHA256SUMS.sig"
mv "$WORK/stable.sig" "$SRV/dl/gleanit-$stable.SHA256SUMS.sig"
check 'unavailable pin stops without substituting another version' expect_nonzero official_install "$bad" arm64 --version 9.0.0
check 'unavailable pin attempted only its manifest' exact_requests dl/gleanit-9.0.0.SHA256SUMS

for location in /dl/gleanit-02.1.6-linux-arm64.tar.gz /dl/gleanit-2.1.6-linux-x64.tar.gz /dl/gleanit-2.1.7-rc.1-linux-arm64.tar.gz \
  /dl/v2.1.6/gleanit-2.1.6-linux-arm64.tar.gz https://gleanit.plutokeating.beer/dl/gleanit-2.1.6-linux-arm64.tar.gz \
  /dl/gleanit-2.1.6-linux-arm64.tar.gz.sig /dl/gleanit-2.1.6-linux-arm64.zip; do
  printf '%s\n' "$location" >"$SRV/heads/stable/linuxarm64"
  check "reject malformed or foreign-arch latest redirect: $location" expect_nonzero official_install "$bad" arm64
  check 'malformed redirect stops at latest' exact_requests dl/latest/linuxarm64
done
printf '/dl/gleanit-2.1.6-linux-x64.tar.gz\n' >"$SRV/heads/stable/linuxarm64"
official_install "$bad" arm64
check 'arch mismatch is named in the error' expect_contains "$WORK/stderr" 'another architecture'
head_record stable arm64 none
head_record preview arm64 none
check 'no package in either channel fails with 404' expect_nonzero official_install "$bad" arm64
check '404 names the channel and platform' expect_contains "$WORK/stderr" 'no stable package for linux-arm64'
check '404 stops at latest' exact_requests dl/latest/linuxarm64
head_record preview arm64 "$preview"
touch "$SRV/redirect-away"
check 'cross-origin latest redirect fails without following Location' expect_nonzero official_install "$bad" x64
check 'redirect stops at first request' exact_requests dl/latest/linuxx64
check 'a redirected manifest is refused' expect_nonzero official_install "$bad" x64 --version "$stable"
check 'manifest redirect is not followed' exact_requests "dl/gleanit-$stable.SHA256SUMS"
rm "$SRV/redirect-away"

# Signed manifests that must still be refused. Each version gets a real healthy package;
# only the signed manifest body is replaced. The 40-hex commit is the same throughout.
c=0123456789abcdef0123456789abcdef01234567
signed_variant() { # version body-with-@D@-for-the-package-digest
  local d
  mk_release "$1" 1 "$SRV"
  d=$(sha256 "$SRV/dl/gleanit-$1-linux-x64.tar.gz")
  printf '%s' "${2//@D@/$d}" >"$SRV/dl/gleanit-$1.SHA256SUMS"
  sign_sums "$SRV/dl/gleanit-$1.SHA256SUMS"
}
signed_variant 1.0.1 "@D@  gleanit-1.0.1-linux-x64.tar.gz
commit $c gleanit-$stable
"
check 'valid signature from another tag cannot satisfy a pin' expect_nonzero official_install "$bad" x64 --version 1.0.1
check 'wrong tag stops before archive' exact_requests dl/gleanit-1.0.1.SHA256SUMS dl/gleanit-1.0.1.SHA256SUMS.sig
signed_variant 1.0.2 "@D@  gleanit-1.0.2-linux-x64.tar.gz
commit $c v1.0.2
"
check 'a commit line with a v-tag instead of gleanit-<version> is refused' expect_nonzero official_install "$bad" x64 --version 1.0.2
check 'v-tag stops before archive' exact_requests dl/gleanit-1.0.2.SHA256SUMS dl/gleanit-1.0.2.SHA256SUMS.sig
signed_variant 1.0.3 "@D@  gleanit-1.0.3-linux-x64.tar.gz
@D@  gleanit-1.0.3-linux-x64.tar.gz
commit $c gleanit-1.0.3
"
check 'a signed manifest listing the package twice is refused' expect_nonzero official_install "$bad" x64 --version 1.0.3
check 'duplicate entry stops before archive' exact_requests dl/gleanit-1.0.3.SHA256SUMS dl/gleanit-1.0.3.SHA256SUMS.sig
signed_variant 1.0.4 "@D@  gleanit-1.0.4-linux-x64.tar.gz
commit $c gleanit-1.0.4
commit $c gleanit-1.0.4
"
check 'a signed manifest with two commit lines is refused' expect_nonzero official_install "$bad" x64 --version 1.0.4
signed_variant 1.0.5 "@D@  gleanit-1.0.5-linux-x64.tar.gz
commit $c gleanit-1.0.5
"
check 'control: the same signed shape with the right tag installs' official_install "$WORK/tag-control" x64 --version 1.0.5
check 'all refused manifests installed nothing' expect_absent "$bad/.local/bin/glit"

if command -v wget >/dev/null; then
  # Exercise the alternate transport, including HTTP redirect handling, without curl in PATH.
  mkdir "$WORK/wget-only"
  for tool in awk bash cat chmod cmp cp cut dirname flock grep head ls mkdir mktemp mv od openssl readlink rm sed sha256sum sleep tail tar timeout tr gzip unshare basename; do
    target=$(command -v "$tool") && ln -s "$target" "$WORK/wget-only/$tool"
  done
  export REAL_WGET=$(command -v wget)
  sed 's/REAL_CURL/REAL_WGET/' "$WORK/shims/curl" >"$WORK/wget-only/wget"; chmod +x "$WORK/wget-only/wget"
  FIXTURE_PATH="$WORK/wget-only" check 'wget-only installation resolves and verifies stable' official_install "$WORK/wget-stable" x64
  check 'wget-only requests stay on official origin' release_requests "$stable" x64 dl/latest/linuxx64
  FIXTURE_PATH="$WORK/wget-only" check 'wget-only preview passes the channel query' official_install "$WORK/wget-preview" x64 --channel preview
  check 'wget preview requests' release_requests "$preview" x64 'dl/latest/linuxx64?channel=preview'
  head_record preview x64 none
  FIXTURE_PATH="$WORK/wget-only" check 'wget reports 404 clearly' expect_nonzero official_install "$bad" x64 --channel preview
  check 'wget 404 message' expect_contains "$WORK/stderr" 'no preview package for linux-x64'
  head_record preview x64 "$preview"
  printf '/dl/gleanit-2.1.6-linux-arm64.tar.gz\n' >"$SRV/heads/stable/linuxx64"
  FIXTURE_PATH="$WORK/wget-only" check 'wget refuses a foreign-arch redirect' expect_nonzero official_install "$bad" x64
  check 'wget stops at the foreign-arch redirect' exact_requests dl/latest/linuxx64
  head_record stable x64 "$stable"
  touch "$SRV/redirect-away"
  FIXTURE_PATH="$WORK/wget-only" check 'wget also refuses cross-origin redirect' expect_nonzero official_install "$bad" x64
  check 'wget stops at redirect' exact_requests dl/latest/linuxx64
  rm "$SRV/redirect-away"
  printf '/dl/gleanit-%s.SHA256SUMS\n' "$stable" >"$SRV/cut-manifest"
  FIXTURE_PATH="$WORK/wget-only" check 'wget aborts when a 200 manifest is cut short' expect_nonzero official_install "$WORK/cut" x64 --version "$stable"
  check 'wget made one full manifest GET without a Range retry' diff -u <(printf 'full\n') "$SRV/cut-manifest.log"
  check 'truncated manifest stops before its signature' exact_requests "dl/gleanit-$stable.SHA256SUMS"
  check 'truncated manifest installed no binary' expect_absent "$WORK/cut/.local/bin/glit"
  check 'truncated manifest wrote no receipt' expect_absent "$WORK/cut/.local/share/gleanit/installed-version"
  rm "$SRV/cut-manifest" "$SRV/cut-manifest.log"
  : >"$SRV/flaky.log"
  printf 'cut\n' >"$SRV/cut-archive"
  FIXTURE_PATH="$WORK/wget-only" check 'wget resumes a package cut off halfway' official_install "$WORK/wget-resume" x64 --version "$stable"
  check 'wget asked only for the missing package bytes' expect_contains "$SRV/flaky.log" "tar.gz bytes="
  rm -f "$SRV/cut-archive"
  for driver in curl wget; do
    if [ "$driver" = wget ]; then driver_path="$WORK/wget-only"; else driver_path="$WORK/shims:$PATH"; fi
    for resource in dl/latest/linuxx64 "dl/gleanit-$stable.SHA256SUMS" "dl/gleanit-$stable.SHA256SUMS.sig"; do
      printf '/%s\n' "$resource" >"$SRV/partial-path"
      case "$resource" in
        dl/latest/*) args=(x64); requests=("$resource") ;;
        *.SHA256SUMS) args=(x64 --version "$stable"); requests=("$resource") ;;
        *) args=(x64 --version "$stable"); requests=("dl/gleanit-$stable.SHA256SUMS" "$resource") ;;
      esac
      FIXTURE_PATH="$driver_path" check "$driver rejects HTTP 206 for $resource" expect_nonzero official_install "$WORK/partial-$driver" "${args[@]}"
      check "$driver does not continue after partial metadata" exact_requests "${requests[@]}"
    done
  done
  rm "$SRV/partial-path"
fi
FIXTURE_INSTALLER=$INSTALLER check 'production key refuses the synthetic release' expect_nonzero official_install "$bad" x64
check 'signature failure stops before the package' exact_requests dl/latest/linuxx64 "dl/gleanit-$stable.SHA256SUMS" "dl/gleanit-$stable.SHA256SUMS.sig"
printf 'corruption' >>"$SRV/dl/gleanit-$stable-linux-x64.tar.gz"
check 'bad signed package digest aborts' expect_nonzero official_install "$bad" x64
check 'digest mismatch never switches version or source' release_requests "$stable" x64 dl/latest/linuxx64
check 'all failed installs left prefix absent' expect_absent "$bad/.local/bin/glit"
check 'no foreign URL or registry client invoked in any case' expect_absent "$WORK/forbidden"
check 'no proxy request to foreign destination reached loopback server' bash -c '! grep -E "(CONNECT |GET https?://)" "$WORK/server.log"'
