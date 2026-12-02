#!/bin/sh
# Install the dsh command for the current user.
#
# Layout and behavior follow the oracle's Manage dsh Command… flow
# (apps/desktop/README.md) and its launcher (apps/desktop/cli/dsh,
# apps/desktop/cli/dsh.cmd, apps/desktop/cli/link-entry.c):
#
#   * macOS links /usr/local/bin/dsh and requests administrator
#     authentication when that directory is not writable. Shell startup
#     files are never edited; PATH guidance is printed instead.
#   * The command is a link, so the CLI version follows the installed
#     application or build it points at.
#   * An occupied destination is refused rather than replaced
#     (link-entry.c returns an error); --force displaces it, and
#     uninstall.sh restores it.
#   * Linux uses the same /usr/local/bin target, with ~/.local/bin
#     available through --user because a Linux desktop installation does
#     not own that directory.
#
# Windows owns a different mechanism (a per-user PATH entry written by the
# installer) and is documented in docs/install.md.
set -eu

PROGRAM=dsh
STATE_SUBDIR=dsh
RECORD_NAME=cli-install

usage() {
  cat <<'EOF'
Usage: install.sh [options]

Install the dsh command as a link to an existing dsh executable.

Options:
  --bin <path>      dsh executable to link. Default: $DSH_BIN, then this
                    checkout's target/release or target/debug build, then the
                    dsh found on PATH.
  --app <path>      application to link into instead of a stand-alone build:
                    "DeepSeek Harness.app" on macOS, an AppDir on Linux.
  --prefix <dir>    directory that receives the link. Default: /usr/local/bin.
  --user            install into ~/.local/bin, which needs no privileges.
  --force           displace an existing, unmanaged command instead of
                    refusing. The displaced file is restored by uninstall.sh.
  -h, --help        show this help.

Exit status is 0 when the command is installed and 1 when the destination is
occupied by an unmanaged command or no source executable can be found.
EOF
}

die() {
  printf 'install.sh: %s\n' "$1" >&2
  exit 1
}

note() {
  printf 'install.sh: %s\n' "$1"
}

script_dir=$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd -P)
repo_dir=$(dirname -- "$script_dir")

source_path=
bindir=
app=
force=0
user_install=0

while [ $# -gt 0 ]; do
  case $1 in
    --bin)
      [ $# -ge 2 ] || die "--bin needs a path"
      source_path=$2
      shift 2
      ;;
    --app)
      [ $# -ge 2 ] || die "--app needs a path"
      app=$2
      shift 2
      ;;
    --prefix)
      [ $# -ge 2 ] || die "--prefix needs a directory"
      bindir=$2
      shift 2
      ;;
    --user)
      user_install=1
      shift
      ;;
    --force)
      force=1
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

if [ -n "$bindir" ] && [ "$user_install" -eq 1 ]; then
  die "use either --prefix or --user, not both"
fi

[ -n "${HOME:-}" ] || die "HOME is not set; it locates the install record"

if [ -z "$bindir" ]; then
  if [ "$user_install" -eq 1 ] && [ -n "${HOME:-}" ]; then
    bindir=$HOME/.local/bin
  else
    bindir=/usr/local/bin
  fi
fi

# One dsh executable to link: an application first, then an explicit path or
# $DSH_BIN, then this checkout's build output, then PATH.
if [ -z "$source_path" ] && [ -n "$app" ]; then
  if [ -x "$app/Contents/MacOS/$PROGRAM" ]; then
    source_path=$app/Contents/MacOS/$PROGRAM
  elif [ -x "$app/usr/bin/$PROGRAM" ]; then
    source_path=$app/usr/bin/$PROGRAM
  else
    die "no executable $PROGRAM inside $app (expected Contents/MacOS or usr/bin)"
  fi
fi

if [ -z "$source_path" ] && [ -n "${DSH_BIN:-}" ]; then
  source_path=$DSH_BIN
fi

if [ -z "$source_path" ]; then
  for candidate in "$repo_dir/target/release/$PROGRAM" "$repo_dir/target/debug/$PROGRAM"; do
    if [ -z "$source_path" ] && [ -f "$candidate" ]; then
      source_path=$candidate
    fi
  done
fi

if [ -z "$source_path" ] && command -v "$PROGRAM" >/dev/null 2>&1; then
  source_path=$(command -v "$PROGRAM")
fi

[ -n "$source_path" ] || die "cannot find a dsh executable; pass --bin <path> or run: cargo build -p dsh-cli --release"
[ -e "$source_path" ] || die "no such file: $source_path"
[ -x "$source_path" ] || die "not executable: $source_path"

case $source_path in
  /*) ;;
  *) source_path=$(pwd)/$source_path ;;
esac

entry=$bindir/$PROGRAM
[ "$source_path" != "$entry" ] || die "$entry is already the installed command"

if [ ! -d "$bindir" ]; then
  if [ "$user_install" -eq 1 ]; then
    mkdir -p -- "$bindir" || die "cannot create $bindir"
  else
    command -v sudo >/dev/null 2>&1 || die "cannot create $bindir and sudo is not installed"
    printf '%s does not exist. Administrator authentication is required to create it.\n' "$bindir"
    sudo mkdir -p -- "$bindir" || die "cannot create $bindir"
  fi
fi

# Every privileged step is one command, so the script never re-executes itself
# as root and the caller's HOME stays authoritative for the install record.
privileged=0
if [ ! -w "$bindir" ]; then
  command -v sudo >/dev/null 2>&1 || die "$bindir is not writable and sudo is not installed; pass --user or --prefix <writable directory>"
  privileged=1
  printf '%s is not writable. Administrator authentication is requested for each edit.\n' "$bindir"
fi

as_root() {
  if [ "$privileged" -eq 1 ]; then
    sudo "$@"
  else
    "$@"
  fi
}

state_dir=${XDG_STATE_HOME:-$HOME/.local/state}/$STATE_SUBDIR
record=$state_dir/$RECORD_NAME
displaced=
recorded_source=

if [ -f "$record" ]; then
  while IFS= read -r line; do
    case $line in
      source=*) recorded_source=${line#source=} ;;
      displaced=*) displaced=${line#displaced=} ;;
    esac
  done < "$record"
fi

if [ -L "$entry" ] || [ -e "$entry" ]; then
  managed=0
  if [ -L "$entry" ] && [ -n "$recorded_source" ] && [ "$(readlink "$entry")" = "$recorded_source" ]; then
    managed=1
  fi
  if [ "$managed" -eq 1 ]; then
    note "$entry is this installer's command; repairing it"
  elif [ "$force" -eq 1 ]; then
    stamp=$(date +%Y%m%d%H%M%S)
    displaced=$entry.displaced-$stamp
    as_root mv -f -- "$entry" "$displaced" || die "cannot displace $entry"
    note "displaced $entry to $displaced"
  else
    die "$entry already exists and is not managed by this installer; pass --force to displace it"
  fi
fi

temporary=$entry.new.$$
trap 'rm -f -- "$temporary" 2>/dev/null || true' EXIT HUP INT TERM

as_root ln -s -- "$source_path" "$temporary" || die "cannot create a link in $bindir"
as_root mv -f -- "$temporary" "$entry" || die "cannot move the link into place"

mkdir -p -- "$state_dir" || die "cannot create $state_dir"
{
  printf 'entry=%s\n' "$entry"
  printf 'source=%s\n' "$source_path"
  if [ -n "$displaced" ]; then
    printf 'displaced=%s\n' "$displaced"
  fi
} > "$record"

note "installed $entry -> $source_path"

on_path=0
case ":$PATH:" in
  *":$bindir:"*) on_path=1 ;;
esac

if [ "$on_path" -eq 1 ]; then
  note "$bindir is on PATH; open a new terminal and run: $PROGRAM --version"
else
  add_line="export PATH=\"$bindir:\$PATH\""
  printf '\n%s is not on PATH. Add it to your own shell startup file; this installer never edits one:\n' "$bindir"
  printf '  zsh:   echo %s >> ~/.zshrc\n' "'$add_line'"
  printf '  bash:  echo %s >> ~/.bashrc\n' "'$add_line'"
  printf '  sh:    echo %s >> ~/.profile\n' "'$add_line'"
  printf '  fish:  fish_add_path %s\n' "$bindir"
  printf '\nThen open a new terminal and run: %s --version\n' "$PROGRAM"
fi

if "$entry" --version >/dev/null 2>&1; then
  note "$entry --version succeeds"
else
  note "warning: $entry --version failed; check that $source_path runs on this host"
fi
