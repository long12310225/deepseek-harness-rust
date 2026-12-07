#!/bin/sh
# Install a user-level launcher for a local `cargo run --bin dsh-desktop-app`
# build so GNOME/KDE can match the running window (WM_CLASS dsh-desktop-app) to
# the whale icon. This is a development helper, not part of the deb.
set -eu

repo=$(CDPATH='' cd -- "$(dirname -- "$0")/.." && pwd -P)
bin=${1:-"$repo/target/debug/dsh-desktop-app"}
icon="$repo/desktop/src-tauri/icons/icon.png"
test -x "$bin" || {
  printf 'install-dev-desktop.sh: %s is missing; run cargo build -p dsh-desktop-app\n' "$bin" >&2
  exit 1
}
applications="${XDG_DATA_HOME:-$HOME/.local/share}/applications"
mkdir -p "$applications"
entry="$applications/deepseek-harness-dev.desktop"
cat > "$entry" <<DESKTOP
[Desktop Entry]
Type=Application
Name=DeepSeek Harness (dev)
Comment=Local cargo run build of DeepSeek Harness
Exec=$bin %U
Icon=$icon
StartupWMClass=dsh-desktop-app
StartupNotify=true
Terminal=false
Categories=Development;
DESKTOP
if command -v update-desktop-database >/dev/null 2>&1; then
  update-desktop-database "$applications" >/dev/null 2>&1 || true
fi
printf 'installed %s\n' "$entry"
