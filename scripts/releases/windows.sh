#!/usr/bin/env bash
# release-kit build command for the Windows x64 installer: scripts/releases/windows.sh.
# The window (surfaces/windows, WinUI) is built and tested on the Windows build machine, `windows.ssh` in
# ~/.config/release-kit/builders.json, which needs PowerShell 7 and the .NET 9 SDK. The programs are cross-compiled here
# with mingw-w64, and Inno Setup packs everything under Wine.
# The pinned Inno Setup and its Wine prefix live in the ignored target/release-tools; staging happens in $RELEASE_RUN_DIR.
# Needs x86_64-w64-mingw32-gcc, wine, curl and unzip. The installer is not signed with a Windows certificate; the signed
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

host=$(node -p 'JSON.parse(require("fs").readFileSync((process.env.XDG_CONFIG_HOME||process.env.HOME+"/.config")+"/release-kit/builders.json","utf8")).windows.ssh')
remote="release-kit/$RELEASE_TAG.$(basename "$RELEASE_RUN_DIR").$$"
powershell() {
  local code="\$ErrorActionPreference='Stop'; \$ProgressPreference='SilentlyContinue'; $1"
  ssh -o BatchMode=yes "$host" "pwsh -NoLogo -NoProfile -NonInteractive -EncodedCommand $(printf %s "$code" | iconv -t UTF-16LE | base64 -w0); exit \$LASTEXITCODE"
}
# The build machine may still be starting: wait up to 20 minutes for it.
for _ in $(seq 120); do ssh -o BatchMode=yes -o ConnectTimeout=5 "$host" exit 2>/dev/null && break; sleep 5; done
git archive --format=zip -o "$RELEASE_RUN_DIR/window-source.zip" "$RELEASE_COMMIT" surfaces/windows crates/gleanit-tray/resources/gleanit.ico
powershell "New-Item -ItemType Directory -Force \"\$HOME/$remote\" | Out-Null"
trap 'powershell "Set-Location \$HOME; dotnet build-server shutdown | Out-Null; Remove-Item -Recurse -Force \"\$HOME/$remote\""' EXIT
scp -q -o BatchMode=yes "$RELEASE_RUN_DIR/window-source.zip" "$host:$remote/source.zip"
powershell "Set-Location \"\$HOME/$remote\"; Expand-Archive source.zip .; ./surfaces/windows/build.ps1 -Version $RELEASE_VERSION; exit \$LASTEXITCODE"
scp -q -o BatchMode=yes "$host:$remote/surfaces/windows/out/window.zip" "$RELEASE_RUN_DIR/window.zip"

rustup target add "$target" >/dev/null
(cd surfaces/web && npm ci --no-audit --no-fund && npm run build)
cargo build --release --locked --target "$target" -p gleanit-daemon --bin glit --bin gleanitd -p gleanit-tray --bin gleanit-tray -p gleanit-sandbox --bin gleanit-sandbox-exec

stage=$RELEASE_RUN_DIR/gleanit-$RELEASE_VERSION-windows
rm -rf "$stage"
mkdir -p "$stage/bin" target/release-kit
for b in glit gleanitd gleanit-tray gleanit-sandbox-exec; do cp "target/$target/release/$b.exe" "$stage/bin/"; done
cp -r surfaces/web/dist "$stage/bin/web"
unzip -q "$RELEASE_RUN_DIR/window.zip" -d "$stage/window"
cp LICENSE "$stage/LICENSE"
printf '%s\n' "$RELEASE_VERSION" > "$stage/VERSION"

wine "$iscc" /Q "/DAppVersion=$RELEASE_VERSION" "/DSourceDir=$(winepath -w "$stage")" \
  "/DOutputDir=$(winepath -w "$PWD/target/release-kit")" "$(winepath -w "$PWD/surfaces/windows/installer/gleanit.iss")"
ls -l "target/release-kit/gleanit-setup-$RELEASE_VERSION.exe"
