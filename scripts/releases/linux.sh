#!/usr/bin/env bash
# release-kit build command for one Linux tarball (release-kit.json): scripts/releases/linux.sh x64|arm64.
# Built with cargo-zigbuild against glibc 2.36, so the floor does not follow this machine's glibc; arm64 is
# cross-compiled. Pinned zig and cargo-zigbuild live in the ignored target/release-tools; staging happens in
# $RELEASE_RUN_DIR. The tarball holds bin/ (the four programs and the web console), icons, LICENSE and VERSION.
set -euo pipefail

arch=${1:?usage: scripts/releases/linux.sh x64|arm64}
case "$arch" in x64) target=x86_64-unknown-linux-gnu ;; arm64) target=aarch64-unknown-linux-gnu ;; *) echo "unknown arch $arch" >&2; exit 2 ;; esac
glibc=2.36
cd "$(git rev-parse --show-toplevel)"
tools=$PWD/target/release-tools

[ -x "$tools/venv/bin/python" ] || python3 -m venv "$tools/venv"
[ "$("$tools/venv/bin/python" -m ziglang version 2>/dev/null)" = 0.13.0 ] || "$tools/venv/bin/pip" install -q ziglang==0.13.0
# 0.24 drops rustc's aarch64 --fix-cortex-a53-843419, which zig's linker rejects.
[ "$("$tools/bin/cargo-zigbuild" --version 2>/dev/null)" = "cargo-zigbuild 0.24.1" ] || cargo install -q --locked --force --root "$tools" cargo-zigbuild@0.24.1
export PATH="$tools/bin:$tools/venv/bin:$PATH"
rustup target add "$target" >/dev/null

(cd surfaces/web && npm ci --no-audit --no-fund && npm run build)
cargo zigbuild --release --locked --target "$target.$glibc" \
  -p gleanit-daemon --bins -p gleanit-sandbox --bin gleanit-sandbox-exec -p gleanit-tray

stage=$RELEASE_RUN_DIR/gleanit-$RELEASE_VERSION-linux-$arch
mkdir -p "$stage/bin" target/release-kit
for b in glit gleanitd gleanit-sandbox-exec gleanit-tray; do install -m 0755 "target/$target/release/$b" "$stage/bin/$b"; done
cp -r surfaces/web/dist "$stage/bin/web"
install -m 0644 LICENSE "$stage/LICENSE"
icons="$stage/share/icons/hicolor"
mkdir -p "$icons/scalable/apps"
cp -R surfaces/linux/resources/icons/hicolor/. "$icons/"
install -m 0644 surfaces/linux/resources/org.gleanit.Desktop.svg "$icons/scalable/apps/"
printf '%s\n' "$RELEASE_VERSION" > "$stage/VERSION"
tar -czf "target/release-kit/gleanit-$RELEASE_VERSION-linux-$arch.tar.gz" -C "$stage" .
