#!/usr/bin/env bash
# Build, sign and publish one GleanIt release on this machine (docs/RELEASE.md section 3).
#
#   scripts/release.sh vX.Y.Z [--build-only]     # repository root, clean tree, HEAD tagged vX.Y.Z
#   scripts/release.sh vX.Y.Z --promote          # after installing the preview on a real host: preview -> stable
#
# Linux x64 and arm64 runtimes are built with cargo-zigbuild against glibc 2.36, so the floor does
# not follow this machine's glibc; arm64 is cross-compiled. The signed directory goes to
# ~/.cache/gleanit-release/vX.Y.Z (GLEANIT_RELEASE_DIST overrides). The signing key (notes) and the
# publish-token field come from the Bitwarden secure note "gleanit-release" (unlocked with BW_SESSION,
# or the master password when prompted) and live in /dev/shm only while this script runs.
# Without --build-only it then pushes the tag, publishes the GitHub archive and commits to R2 preview
# (a previous preview moves to stable). --promote uses the promote-token field of the same note.
# gleanit-api and the website deploy from main.
set -euo pipefail

TAG=${1:?usage: scripts/release.sh vX.Y.Z [--build-only|--promote]}
MODE=${2:-publish}
VERSION=${TAG#v}
GLIBC=2.36
HOME_DIR=$HOME/.cache/gleanit-release
DIST=${GLEANIT_RELEASE_DIST:-$HOME_DIR/$TAG}
TOOLS=$HOME_DIR/tools

cd "$(git rev-parse --show-toplevel)"
[ "$TAG" = "v$VERSION" ] || { echo "tag must look like vX.Y.Z" >&2; exit 2; }
case "$MODE" in publish|--build-only|--promote) ;; *) echo "unknown option $MODE" >&2; exit 2 ;; esac
[ -n "${BW_SESSION:-}" ] || BW_SESSION=$(bw unlock --raw)
export BW_SESSION
bw sync >/dev/null
ITEM=$(bw get item gleanit-release)
field() { jq -er --arg n "$1" '.fields[] | select(.name == $n) | .value' <<<"$ITEM"; }
if [ "$MODE" = --promote ]; then
  GLEANIT_PROMOTE_TOKEN=$(field promote-token) GLEANIT_WRITER_ORIGIN=https://gleanit.plutokeating.beer \
    exec python3 scripts/release_writer.py promote "$TAG"
fi
[ -z "$(git status --porcelain)" ] || { echo "working tree is not clean" >&2; exit 1; }
COMMIT=$(git rev-parse HEAD)
[ "$(git rev-parse -q --verify "$TAG^{commit}")" = "$COMMIT" ] || { echo "tag $TAG must point at HEAD" >&2; exit 1; }
CRATE=$(python3 -c 'import tomllib; print(tomllib.load(open("Cargo.toml","rb"))["workspace"]["package"]["version"])')
[ "$CRATE" = "$VERSION" ] || { echo "Cargo workspace version $CRATE != $VERSION" >&2; exit 1; }
[ ! -e "$DIST" ] || { echo "$DIST already exists" >&2; exit 1; }
SECRETS=$(mktemp -d /dev/shm/gleanit-release.XXXXXX)
SRC=$(mktemp -d)
trap 'rm -rf "$SECRETS" "$SRC"' EXIT
KEY=$SECRETS/release-signing.pem
(umask 077; jq -er .notes <<<"$ITEM" > "$KEY")
export GLEANIT_PUBLISH_TOKEN
GLEANIT_PUBLISH_TOKEN=$(field publish-token)
bash scripts/check-release-key.sh --key "$KEY"

# Pinned build tools, kept outside the repository.
[ -x "$TOOLS/venv/bin/python" ] || python3 -m venv "$TOOLS/venv"
[ "$("$TOOLS/venv/bin/python" -m ziglang version 2>/dev/null)" = 0.13.0 ] || "$TOOLS/venv/bin/pip" install -q ziglang==0.13.0
# 0.24 drops rustc's aarch64 --fix-cortex-a53-843419, which zig's linker rejects.
[ "$("$TOOLS/bin/cargo-zigbuild" --version 2>/dev/null)" = "cargo-zigbuild 0.24.1" ] || cargo install -q --locked --force --root "$TOOLS" cargo-zigbuild@0.24.1
export PATH="$TOOLS/bin:$TOOLS/venv/bin:$PATH" CARGO_TARGET_DIR="$HOME_DIR/target"
rustup target add x86_64-unknown-linux-gnu aarch64-unknown-linux-gnu >/dev/null

# Build from the tag's exact tree, never from workspace leftovers.
git archive "$TAG" | tar -x -C "$SRC"
(cd "$SRC/surfaces/web" && npm ci --no-audit --no-fund && npm run build)
mkdir -p "$DIST"
for pair in x64:x86_64-unknown-linux-gnu arm64:aarch64-unknown-linux-gnu; do
  arch=${pair%%:*} target=${pair#*:}
  (cd "$SRC" && cargo zigbuild --release --locked --target "$target.$GLIBC" \
    -p gleanit-daemon --bins -p gleanit-sandbox --bin gleanit-sandbox-exec -p gleanit-tray)
  stage=$SRC/stage/gleanit-$VERSION-linux-$arch
  mkdir -p "$stage/bin"
  for b in glit gleanitd gleanit-sandbox-exec gleanit-tray; do install -m 0755 "$CARGO_TARGET_DIR/$target/release/$b" "$stage/bin/$b"; done
  cp -r "$SRC/surfaces/web/dist" "$stage/bin/web"
  tar -czf "$DIST/gleanit-$VERSION-linux-$arch.tar.gz" -C "$stage" .
done
python3 scripts/release_producer.py inventory "$DIST" --tag "$TAG"
bash scripts/gen-sums.sh "$DIST" --tag "$TAG" --commit "$COMMIT" --key "$KEY"
rm -f "$KEY"
echo "signed $TAG at $DIST"
[ "$MODE" = publish ] || exit 0

git push origin "$TAG"
python3 scripts/release_producer.py github "$DIST" --tag "$TAG"
python3 scripts/release_producer.py r2 "$DIST" --tag "$TAG"
echo "published $TAG: GitHub archive and R2 preview"
