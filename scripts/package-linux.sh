#!/bin/sh
# Build the Linux .deb for this checkout and stage a reproducible release copy.
#
#   ./scripts/package-linux.sh
#   VERSION=1.0.0 ./scripts/package-linux.sh
#   DSH_DIST_DIR=/tmp/out ./scripts/package-linux.sh
#
# The script stages the plugin sidecar with `pnpm deploy` (real files, not
# workspace symlinks), builds the Tauri deb bundle, copies it to
# dist/release/deepseek-harness_<version>_<arch>.deb, writes a SHA-256 file,
# and verifies the package metadata and the bundled sidecar entry.
set -eu

script_dir=$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd -P)
repo_dir=$(dirname -- "$script_dir")
cd "$repo_dir" || exit 1

need() {
  command -v "$1" >/dev/null 2>&1 || {
    printf 'package-linux.sh: %s is required\n' "$1" >&2
    exit 1
  }
}

need node
need pnpm
need cargo
need cargo-tauri
need dpkg-deb

VERSION=${VERSION:-$(node -p 'require("./package.json").version')}
DIST=${DSH_DIST_DIR:-dist/release}
STAGE=dist/sidecar
ARCH=${DSH_DEB_ARCH:-$(dpkg --print-architecture)}
DEB_NAME="deepseek-harness_${VERSION}_${ARCH}.deb"

node - "$VERSION" <<'NODE'
const fs = require('node:fs')
const version = process.argv[2]
const root = JSON.parse(fs.readFileSync('package.json', 'utf8')).version
const sidecar = JSON.parse(fs.readFileSync('sidecar/plugin-host/package.json', 'utf8')).version
const tauri = JSON.parse(fs.readFileSync('desktop/src-tauri/tauri.conf.json', 'utf8')).version
const cargo = fs.readFileSync('Cargo.toml', 'utf8')
const cargoVersion = /^\[workspace\.package\][\s\S]*?^version = "([^"]+)"/m.exec(cargo)?.[1]
const seen = { root, sidecar, tauri, cargo: cargoVersion }
for (const [where, found] of Object.entries(seen)) {
  if (found !== version) {
    console.error(`package-linux.sh: ${where} version ${JSON.stringify(found)} != ${version}`)
    process.exit(1)
  }
}
NODE

test -f vendor/dsh-frontend/dist/index.html || {
  printf 'package-linux.sh: vendor/dsh-frontend/dist is missing; run pnpm -C vendor/dsh-frontend build\n' >&2
  exit 1
}

printf 'package-linux.sh: building the plugin sidecar\n'
pnpm install --frozen-lockfile
pnpm -C sidecar/plugin-host build
rm -rf "$STAGE"
pnpm --filter @dsh-rust/plugin-host deploy --prod "$STAGE"
test -f "$STAGE/dist/index.js" || {
  printf 'package-linux.sh: the sidecar deploy did not produce dist/index.js\n' >&2
  exit 1
}

printf 'package-linux.sh: building the Tauri deb\n'
cargo tauri build --bundles deb --config desktop/src-tauri/tauri.sidecar.conf.json

src=$(find target/release/bundle/deb -maxdepth 1 -name "DeepSeek Harness_${VERSION}_*.deb" -print -quit)
test -n "$src" || {
  printf 'package-linux.sh: cargo tauri produced no .deb\n' >&2
  exit 1
}
mkdir -p "$DIST"
out="$DIST/$DEB_NAME"
cp "$src" "$out"
sha256sum "$out" > "$out.sha256"

package_version=$(dpkg-deb -f "$out" Version)
test "$package_version" = "$VERSION" || {
  printf 'package-linux.sh: deb Version %s != %s\n' "$package_version" "$VERSION" >&2
  exit 1
}
listing=$(mktemp)
dpkg-deb -c "$out" > "$listing"
grep -q 'usr/share/icons/hicolor/512x512/apps/deepseek-harness.png' "$listing" || {
  rm -f "$listing"
  printf 'package-linux.sh: the deb does not carry the 512px application icon\n' >&2
  exit 1
}
grep -q 'usr/share/applications/DeepSeek Harness.desktop' "$listing" || {
  rm -f "$listing"
  printf 'package-linux.sh: the deb does not carry the desktop entry\n' >&2
  exit 1
}
grep -q 'sidecar/plugin-host/dist/index.js' "$listing" || {
  rm -f "$listing"
  printf 'package-linux.sh: the deb does not carry the plugin sidecar\n' >&2
  exit 1
}
rm -f "$listing"

size=$(wc -c < "$out")
sum=$(cut -d' ' -f1 "$out.sha256")
printf 'package-linux.sh: %s (%s bytes)\npackage-linux.sh: sha256 %s\n' "$out" "$size" "$sum"
printf '{"package":"%s","version":"%s","arch":"%s","bytes":%s,"sha256":"%s"}\n' \
  "$out" "$VERSION" "$ARCH" "$size" "$sum"
