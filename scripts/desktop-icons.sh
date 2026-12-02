#!/bin/sh
# Regenerate the icon files a real bundle needs from one master image.
#
# Why this is a script and not committed files: the repository stores no
# binaries. The oracle keeps one 1024×1024 PNG per platform adaptation
# (apps/desktop/resources/icon{,-macos,-windows}.png) and derives the rest:
#
#   * macOS ships a flattened ICNS whose representations reach 1024 px
#     (apps/desktop/README.md, "The macOS PNG uses an inset rounded
#     background for legacy ICNS packaging").
#   * Linux bundles install PNGs into the hicolor theme by pixel size.
#   * Windows derives a multi-size ICO, including the 16/20/24/32/40/48/64
#     tray bitmaps; that target is W11.2.
#
# The generated files are inputs to `cargo tauri build`; they are not
# committed, so a release build runs this first.
set -eu

usage() {
  cat <<'EOF'
Usage: desktop-icons.sh [options]

Derive desktop/src-tauri/icons/icon.icns and the sized PNGs from one square
master image.

Options:
  --master <png>  source image. Default: desktop/src-tauri/icons/icon.png.
                  It must be 1024×1024 for a release-quality ICNS.
  --out <dir>     destination directory. Default: the master's directory.
  -h, --help      show this help.

Tools: sips and iconutil on macOS; ImageMagick (magick or convert) elsewhere.
The master's pixel size is read with sips, or with python3 when sips is absent.
EOF
}

die() {
  printf 'desktop-icons.sh: %s\n' "$1" >&2
  exit 1
}

note() {
  printf 'desktop-icons.sh: %s\n' "$1"
}

script_dir=$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd -P)
repo_dir=$(dirname -- "$script_dir")

master=$repo_dir/desktop/src-tauri/icons/icon.png
out=

while [ $# -gt 0 ]; do
  case $1 in
    --master)
      [ $# -ge 2 ] || die "--master needs a path"
      master=$2
      shift 2
      ;;
    --out)
      [ $# -ge 2 ] || die "--out needs a directory"
      out=$2
      shift 2
      ;;
    -h|--help)
      usage
      exit 0
      ;;
    *)
      die "unknown option: $1 (try --help)"
      ;;
  esac
done

[ -f "$master" ] || die "no master image at $master"
if [ -z "$out" ]; then
  out=$(dirname -- "$master")
fi
mkdir -p -- "$out" || die "cannot create $out"

png_size() {
  if command -v sips >/dev/null 2>&1; then
    width=$(sips -g pixelWidth "$1" 2>/dev/null | awk '/pixelWidth/ { print $2 }')
    height=$(sips -g pixelHeight "$1" 2>/dev/null | awk '/pixelHeight/ { print $2 }')
    printf '%sx%s' "$width" "$height"
  elif command -v python3 >/dev/null 2>&1; then
    python3 - "$1" <<'PY'
import struct
import sys

with open(sys.argv[1], 'rb') as handle:
    header = handle.read(24)
if header[:8] != b'\x89PNG\r\n\x1a\n':
    sys.exit(1)
width, height = struct.unpack('>II', header[16:24])
print(f'{width}x{height}')
PY
  else
    return 1
  fi
}

size=$(png_size "$master") || die "cannot read the pixel size of $master; install sips or python3"
if [ "$size" != "1024x1024" ]; then
  die "$master is $size; a 1024x1024 master is required (the oracle exports 1024 px per platform)"
fi

resize() {
  src=$1
  size_px=$2
  dest=$3
  if command -v sips >/dev/null 2>&1; then
    sips -z "$size_px" "$size_px" "$src" --out "$dest" >/dev/null
  elif command -v magick >/dev/null 2>&1; then
    magick "$src" -resize "${size_px}x${size_px}" "$dest"
  elif command -v convert >/dev/null 2>&1; then
    convert "$src" -resize "${size_px}x${size_px}" "$dest"
  else
    die "no image tool found; install ImageMagick or run this on macOS"
  fi
}

if [ "$(uname -s)" = "Darwin" ]; then
  command -v iconutil >/dev/null 2>&1 || die "iconutil is missing; it ships with Xcode command line tools"
  iconset=$out/icon.iconset
  rm -rf -- "$iconset"
  mkdir -p -- "$iconset"
  for pixels in 16 32 128 256 512; do
    resize "$master" "$pixels" "$iconset/icon_${pixels}x${pixels}.png"
    double=$((pixels * 2))
    resize "$master" "$double" "$iconset/icon_${pixels}x${pixels}@2x.png"
  done
  iconutil -c icns "$iconset" -o "$out/icon.icns" || die "iconutil failed"
  rm -rf -- "$iconset"
  note "wrote $out/icon.icns"
else
  for pixels in 32 48 64 128 256 512; do
    resize "$master" "$pixels" "$out/${pixels}x${pixels}.png"
    note "wrote $out/${pixels}x${pixels}.png"
  done
  note "the macOS ICNS is only generated on macOS; a Linux host cannot build the dmg"
fi
