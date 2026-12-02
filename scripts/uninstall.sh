#!/bin/sh
# Remove the dsh command that install.sh created.
#
# Oracle parity (apps/desktop/README.md, "Manage dsh Command…"):
#
#   * Remove touches only this installer's own command. Unrelated
#     installations and a command with higher PATH precedence are left
#     intact and reported.
#   * A launcher displaced by install.sh --force is restored.
#   * The desktop application itself is never touched; on macOS Remove is
#     the step that precedes uninstalling the application, so it runs
#     before the bundle goes away.
set -eu

PROGRAM=dsh
STATE_SUBDIR=dsh
RECORD_NAME=cli-install

usage() {
  cat <<'EOF'
Usage: uninstall.sh [options]

Remove the dsh command installed by install.sh and restore any launcher it
displaced.

Options:
  --prefix <dir>    directory holding the link. Default: /usr/local/bin.
  --user            use ~/.local/bin instead of /usr/local/bin.
  --force           remove the command even when the install record is
                    missing, as long as it is a link into a dsh executable.
  -h, --help        show this help.

Exit status is 0 when the command was removed and 1 when nothing was removed.
EOF
}

die() {
  printf 'uninstall.sh: %s\n' "$1" >&2
  exit 1
}

note() {
  printf 'uninstall.sh: %s\n' "$1"
}

bindir=
user_install=0
force=0

while [ $# -gt 0 ]; do
  case $1 in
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
  if [ "$user_install" -eq 1 ]; then
    bindir=$HOME/.local/bin
  else
    bindir=/usr/local/bin
  fi
fi

entry=$bindir/$PROGRAM
state_dir=${XDG_STATE_HOME:-$HOME/.local/state}/$STATE_SUBDIR
record=$state_dir/$RECORD_NAME
recorded_entry=
recorded_source=
displaced=

if [ -f "$record" ]; then
  while IFS= read -r line; do
    case $line in
      entry=*) recorded_entry=${line#entry=} ;;
      source=*) recorded_source=${line#source=} ;;
      displaced=*) displaced=${line#displaced=} ;;
    esac
  done < "$record"
fi

if [ -z "$recorded_entry" ]; then
  if [ "$force" -eq 1 ]; then
    [ -L "$entry" ] || die "no install record in $state_dir and $entry is not a link; nothing was removed"
    case $(readlink "$entry") in
      */"$PROGRAM") ;;
      *) die "$entry is a link to $(readlink "$entry"), which is not a dsh command; nothing was removed" ;;
    esac
  else
    die "no install record in $state_dir; use --force to remove a link that points at a dsh executable"
  fi
elif [ "$recorded_entry" != "$entry" ]; then
  die "the record names $recorded_entry, not $entry; run with --prefix ${recorded_entry%/*} or remove it by hand"
fi

privileged=0
if [ -d "$bindir" ] && [ ! -w "$bindir" ]; then
  command -v sudo >/dev/null 2>&1 || die "$bindir is not writable and sudo is not installed"
  privileged=1
fi

as_root() {
  if [ "$privileged" -eq 1 ]; then
    sudo "$@"
  else
    "$@"
  fi
}

if [ -L "$entry" ]; then
  if [ -n "$recorded_source" ] && [ "$(readlink "$entry")" != "$recorded_source" ]; then
    note "$entry now points at $(readlink "$entry"), not $recorded_source; leaving it alone"
    note "nothing was removed"
    exit 1
  fi
  as_root rm -f -- "$entry" || die "cannot remove $entry"
  note "removed $entry"
elif [ -e "$entry" ]; then
  die "$entry is a file, not the link install.sh creates; remove it by hand"
else
  note "$entry is not present; nothing to remove"
fi

if [ -n "$displaced" ] && [ -e "$displaced" ]; then
  as_root mv -f -- "$displaced" "$entry" || die "cannot restore $displaced"
  note "restored the displaced launcher at $entry"
fi

if [ -f "$record" ]; then
  rm -f -- "$record" || die "cannot remove $record"
  note "removed the install record $record"
fi
note "the desktop application and unrelated dsh installations are untouched"
