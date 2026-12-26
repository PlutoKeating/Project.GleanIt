#!/usr/bin/env bash
# Builds target/release-kit/gleanit-<version>-macos.dmg on a Mac: GleanIt.app (arm64 + x86_64, ad-hoc signed) beside a
# shortcut to /Applications. The programs and the web console live in GleanIt.app/Contents/Resources/bin.
# Needs Xcode, rustup and surfaces/web/dist, which is built beforehand on any machine with Node.js.
set -euo pipefail
cd "$(dirname "$0")/../.."
root=$PWD
version=$(sed -n '/^\[workspace\.package\]/,/^\[/s/^version = "\(.*\)"/\1/p' Cargo.toml)
[ -f surfaces/web/dist/index.html ] || { echo "surfaces/web/dist is missing: run npm ci && npm run build in surfaces/web" >&2; exit 1; }
export PATH="$HOME/.cargo/bin:$PATH" MACOSX_DEPLOYMENT_TARGET=14.0

for arch in aarch64 x86_64; do
  rustup target add "$arch-apple-darwin" >/dev/null
  cargo build --release --locked --target "$arch-apple-darwin" \
    -p gleanit-daemon --bin glit --bin gleanitd -p gleanit-sandbox --bin gleanit-sandbox-exec
done
(cd surfaces/macos && swift build -c release --arch arm64 --arch x86_64)

stage=$root/target/macos-stage
app=$stage/GleanIt.app
bin=$app/Contents/Resources/bin
rm -rf "$stage"
mkdir -p "$app/Contents/MacOS" "$bin" "$root/target/release-kit"
cp "$(cd surfaces/macos && swift build -c release --arch arm64 --arch x86_64 --show-bin-path)/GleanItMac" "$app/Contents/MacOS/GleanIt"
for b in glit gleanitd gleanit-sandbox-exec; do
  lipo -create -output "$bin/$b" "target/aarch64-apple-darwin/release/$b" "target/x86_64-apple-darwin/release/$b"
done
cp -R surfaces/web/dist "$bin/web"
cp LICENSE "$app/Contents/Resources/LICENSE"

icons=$stage/gleanit.iconset
mkdir -p "$icons"
for size in 16 32 128 256 512; do
  source=$(find "surfaces/linux/resources/icons/hicolor/${size}x$size" -name '*.png' | head -1)
  cp "$source" "$icons/icon_${size}x$size.png"
done
iconutil -c icns -o "$app/Contents/Resources/gleanit.icns" "$icons"
rm -rf "$icons"

cat > "$app/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleIdentifier</key><string>org.gleanit.mac</string>
  <key>CFBundleName</key><string>GleanIt</string>
  <key>CFBundleExecutable</key><string>GleanIt</string>
  <key>CFBundleIconFile</key><string>gleanit</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>$version</string>
  <key>CFBundleVersion</key><string>$version</string>
  <key>CFBundleDevelopmentRegion</key><string>zh-Hans</string>
  <key>LSMinimumSystemVersion</key><string>14.0</string>
  <key>LSApplicationCategoryType</key><string>public.app-category.productivity</string>
  <key>NSHighResolutionCapable</key><true/>
  <key>NSAppTransportSecurity</key><dict><key>NSAllowsLocalNetworking</key><true/></dict>
</dict>
</plist>
PLIST
plutil -lint "$app/Contents/Info.plist"
for b in glit gleanitd gleanit-sandbox-exec; do codesign --force --sign - "$bin/$b"; done
codesign --force --sign - "$app"
codesign --verify --strict "$app"

ln -s /Applications "$stage/Applications"
dmg=$root/target/release-kit/gleanit-$version-macos.dmg
rm -f "$dmg"
hdiutil create -volname GleanIt -srcfolder "$stage" -format UDZO -fs HFS+ -ov "$dmg" >/dev/null
rm -rf "$stage"
ls -l "$dmg"
