#!/usr/bin/env bash
# release-kit build command for the Windows x64 installer: scripts/releases/windows.sh.
# The programs are cross-compiled with mingw-w64 and packed by Inno Setup under Wine, so no Windows machine is needed.
# The pinned Inno Setup and its Wine prefix live in the ignored target/release-tools; staging happens in $RELEASE_RUN_DIR.
# Needs x86_64-w64-mingw32-gcc, wine and curl. The installer is not signed with a Windows certificate; the signed
# manifest covers it like every other file.
set -euo pipefail

inno=7.1.1
inno_sha256=8a5a6711c3766a6e5fb74f280ba0e3551e719ce94538d901fdbd1f8f9920b3f0
target=x86_64-pc-windows-gnu
cd "$(git rev-parse --show-toplevel)"
tools=$PWD/target/release-tools
mkdir -p "$tools"

export WINEPREFIX=$tools/wine-inno-$inno WINEDEBUG=-all WINEDLLOVERRIDES="mscoree,mshtml=" WINEARCH=win64
unset DISPLAY WAYLAND_DISPLAY
iscc="$WINEPREFIX/drive_c/inno/ISCC.exe"
if [ ! -f "$iscc" ]; then
  setup=$tools/innosetup-$inno-x64.exe
  curl -fsSL -o "$setup" "https://github.com/jrsoftware/issrc/releases/download/is-${inno//./_}/innosetup-$inno-x64.exe"
  echo "$inno_sha256  $setup" | sha256sum -c --quiet
  wine "$setup" /VERYSILENT /SUPPRESSMSGBOXES /NORESTART /CURRENTUSER /NOICONS '/DIR=C:\inno'
fi

rustup target add "$target" >/dev/null
(cd surfaces/web && npm ci --no-audit --no-fund && npm run build)
cargo build --release --locked --target "$target" -p gleanit-daemon --bin glit --bin gleanitd -p gleanit-tray --bin gleanit-tray -p gleanit-sandbox --bin gleanit-sandbox-exec

stage=$RELEASE_RUN_DIR/gleanit-$RELEASE_VERSION-windows
rm -rf "$stage"
mkdir -p "$stage/bin" target/release-kit
for b in glit gleanitd gleanit-tray gleanit-sandbox-exec; do cp "target/$target/release/$b.exe" "$stage/bin/"; done
cp -r surfaces/web/dist "$stage/bin/web"
cp LICENSE "$stage/LICENSE"
printf '%s\n' "$RELEASE_VERSION" > "$stage/VERSION"

wine "$iscc" /Q "/DAppVersion=$RELEASE_VERSION" "/DSourceDir=$(winepath -w "$stage")" \
  "/DOutputDir=$(winepath -w "$PWD/target/release-kit")" "$(winepath -w "$PWD/surfaces/windows/installer/gleanit.iss")"
ls -l "target/release-kit/gleanit-setup-$RELEASE_VERSION.exe"
