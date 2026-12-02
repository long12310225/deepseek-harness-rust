#!/bin/sh
# Register (or unregister) the dsh:// URL scheme for an installed build.
#
# The scheme and the one routed link are the shell's contract
# (crates/dsh-desktop/src/deeplink.rs): the scheme is `dsh`, the accepted links
# are `dsh://open` and `dsh://open/`, and every other dsh: URL is prevented and
# dropped. The oracle registers the scheme for packaged builds only
# (`app.setAsDefaultProtocolClient('dsh')` next to `app.isPackaged` in
# apps/desktop/src/main.ts).
#
# macOS   The bundle declares CFBundleURLTypes in its Info.plist
#         (desktop/src-tauri/Info.plist); LaunchServices matches a link
#         against registered bundles, so the script re-registers the bundle
#         with lsregister. macOS has no command that pins one bundle as the
#         handler for a scheme.
# Linux   Writes a desktop entry carrying MimeType=x-scheme-handler/dsh and
#         makes it the default for the scheme with xdg-mime.
# Windows The NSIS installer owns HKCU\Software\Classes\dsh (W11.2); this
#         script refuses there and docs/install.md records the commands.
set -eu

SCHEME=dsh
APP_NAME="DeepSeek Harness"
DESKTOP_ID=deepseek-harness

usage() {
  cat <<'EOF'
Usage: register-deeplink.sh [options]

Register dsh:// (and nothing else) for an installed DeepSeek Harness build.

Options:
  --app <path>        application bundle (macOS). Default: derived from --exec,
                      otherwise /Applications/DeepSeek Harness.app.
  --exec <path>       executable a dsh: link launches. Default on Linux:
                      $APPIMAGE, then deepseek-harness on PATH.
  --icon <name|path>  icon for the Linux desktop entry. Default: deepseek-harness.
  --unregister        remove the registration this script created.
  --test              after registering, open dsh://open (macOS).
  -h, --help          show this help.

Run this after moving or reinstalling the application: both platforms record an
absolute path.
EOF
}

die() {
  printf 'register-deeplink.sh: %s\n' "$1" >&2
  exit 1
}

note() {
  printf 'register-deeplink.sh: %s\n' "$1"
}

app=
exec_path=
icon=$DESKTOP_ID
unregister=0
run_test=0

while [ $# -gt 0 ]; do
  case $1 in
    --app)
      [ $# -ge 2 ] || die "--app needs a path"
      app=$2
      shift 2
      ;;
    --exec)
      [ $# -ge 2 ] || die "--exec needs a path"
      exec_path=$2
      shift 2
      ;;
    --icon)
      [ $# -ge 2 ] || die "--icon needs a name or path"
      icon=$2
      shift 2
      ;;
    --unregister)
      unregister=1
      shift
      ;;
    --test)
      run_test=1
      shift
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

platform=$(uname -s)

register_macos() {
  if [ -z "$app" ]; then
    if [ -n "$exec_path" ]; then
      case $exec_path in
        */Contents/MacOS/*) app=${exec_path%/Contents/MacOS/*} ;;
        *) die "--exec is not inside an application bundle; pass --app" ;;
      esac
    else
      app="/Applications/$APP_NAME.app"
    fi
  fi
  [ -d "$app" ] || die "no application bundle at $app"

  plist=$app/Contents/Info.plist
  [ -f "$plist" ] || die "no Info.plist at $plist"
  if [ -x /usr/libexec/PlistBuddy ]; then
    declared=$(/usr/libexec/PlistBuddy -c 'Print :CFBundleURLTypes' "$plist" 2>/dev/null || true)
    case $declared in
      *"$SCHEME"*) ;;
      *) die "$plist declares no $SCHEME URL type; rebuild the bundle so desktop/src-tauri/Info.plist is merged in" ;;
    esac
  elif ! grep -q "$SCHEME" "$plist"; then
    die "$plist declares no $SCHEME URL type; rebuild the bundle so desktop/src-tauri/Info.plist is merged in"
  fi

  lsregister=
  for candidate in \
    /System/Library/Frameworks/CoreServices.framework/Versions/A/Frameworks/LaunchServices.framework/Versions/A/Support/lsregister \
    /System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister
  do
    if [ -z "$lsregister" ] && [ -x "$candidate" ]; then
      lsregister=$candidate
    fi
  done
  [ -n "$lsregister" ] || die "lsregister was not found; this macOS release does not expose it"

  if [ "$unregister" -eq 1 ]; then
    "$lsregister" -u "$app" || die "lsregister -u failed for $app"
    note "unregistered $app; LaunchServices may still open dsh: links with another build"
    return 0
  fi

  "$lsregister" -f "$app" || die "lsregister -f failed for $app"
  note "registered $app for $SCHEME: links"
  note "test with: open $SCHEME://open"
  if [ "$run_test" -eq 1 ]; then
    open "$SCHEME://open" || note "open failed; check that the bundle launches"
  fi
}

linux_exec() {
  if [ -n "$exec_path" ]; then
    printf '%s' "$exec_path"
    return 0
  fi
  if [ -n "${APPIMAGE:-}" ]; then
    printf '%s' "$APPIMAGE"
    return 0
  fi
  if command -v "$DESKTOP_ID" >/dev/null 2>&1; then
    command -v "$DESKTOP_ID"
    return 0
  fi
  if [ -x "/usr/bin/$DESKTOP_ID" ]; then
    printf '%s' "/usr/bin/$DESKTOP_ID"
    return 0
  fi
  return 1
}

register_linux() {
  applications=${XDG_DATA_HOME:-$HOME/.local/share}/applications
  entry=$applications/$DESKTOP_ID.desktop

  if [ "$unregister" -eq 1 ]; then
    if [ -f "$entry" ]; then
      rm -f -- "$entry" || die "cannot remove $entry"
      note "removed $entry"
    else
      note "$entry is not present"
    fi
    if command -v update-desktop-database >/dev/null 2>&1 && [ -d "$applications" ]; then
      update-desktop-database "$applications" >/dev/null 2>&1 || note "update-desktop-database failed; the change applies after the next desktop session"
    fi
    note "xdg-mime has no way to unset a scheme handler; the removed entry stops this registration"
    return 0
  fi

  resolved=$(linux_exec) || die "no executable found; pass --exec <path to deepseek-harness or AppImage>"
  [ -x "$resolved" ] || die "not executable: $resolved"

  mkdir -p -- "$applications" || die "cannot create $applications"
  cat > "$entry" <<EOF
[Desktop Entry]
Type=Application
Name=$APP_NAME
Comment=Open $APP_NAME
Exec="$resolved" %U
Icon=$icon
Terminal=false
Categories=Development;
MimeType=x-scheme-handler/$SCHEME;
StartupNotify=true
EOF
  note "wrote $entry"

  if command -v xdg-mime >/dev/null 2>&1; then
    xdg-mime default "$DESKTOP_ID.desktop" "x-scheme-handler/$SCHEME" || die "xdg-mime could not set the default handler"
    current=$(xdg-mime query default "x-scheme-handler/$SCHEME" 2>/dev/null || true)
    note "x-scheme-handler/$SCHEME now opens $current"
  else
    note "xdg-mime is not installed; the desktop entry is written but not selected as the default handler"
  fi

  if command -v update-desktop-database >/dev/null 2>&1; then
    update-desktop-database "$applications" >/dev/null 2>&1 || note "update-desktop-database failed; the change applies after the next desktop session"
  fi

  note "test with: xdg-open $SCHEME://open"
}

case $platform in
  Darwin) register_macos ;;
  Linux) register_linux ;;
  *)
    die "this helper registers on macOS and Linux only; on Windows the NSIS installer writes HKCU\\Software\\Classes\\$SCHEME (W11.2), see docs/install.md"
    ;;
esac
