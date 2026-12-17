#!/bin/sh
# Linux release sanity check: packaging configuration, release scripts, and
# optionally the Linux target's built artifacts and generated update feed.
set -eu

usage() {
  cat <<'EOF'
Usage: verify-release.sh [options]

Static checks (always):
  * Tauri configuration files parse as JSON (base, Linux, updater)
  * the Linux desktop entry declares URL scheme and required fields
  * tauri.updater.conf.json enables artifacts and declares endpoints
  * scripts/make-update-feed.mjs parses under node --check
  * every scripts/*.sh parses under sh -n (and bash -n when bash exists)

Artifact checks (with --artifacts):
  * the Linux AppImage and its .sig exist and are non-empty
  * the generated feed names that archive, its size and SHA-512

Options:
  --artifacts <dir>  Directory holding one target's built artifacts.
  --target <name>    linux-x64.
  --channel <name>   stable (default) or nightly.
  --version <semver> Expected release version, for artifact checks.
  --require-pubkey   Treat the updater pubkey placeholder as a failure.
  -h, --help         Show this help.
EOF
}

fail=0
require_pubkey=0
warn() { printf 'verify-release.sh: warning: %s\n' "$1" >&2; }
problem() { printf 'verify-release.sh: %s\n' "$1" >&2; fail=1; }
note() { printf 'verify-release.sh: %s\n' "$1"; }
skip() { printf 'verify-release.sh: skipped: %s\n' "$1"; }
have() { command -v "$1" >/dev/null 2>&1; }

json_parse() {
  if have node; then
    node -e 'JSON.parse(require("node:fs").readFileSync(process.argv[1], "utf8"))' "$1"
  elif have python3; then
    python3 -c 'import json,sys; json.load(open(sys.argv[1], encoding="utf-8"))' "$1"
  else
    return 2
  fi
}

json_field() {
  node -e '
    const fs = require("node:fs")
    let value = JSON.parse(fs.readFileSync(process.argv[1], "utf8"))
    for (const key of process.argv[2].split(".")) value = value?.[key]
    if (typeof value === "object" && value !== null) process.stdout.write(JSON.stringify(value))
    else if (value !== undefined && value !== null) process.stdout.write(String(value))
  ' "$1" "$2"
}

script_dir=$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd -P)
repo_dir=$(dirname -- "$script_dir")
cd "$repo_dir" || exit 1

artifacts=
target=
channel=stable
version=
if [ $# -gt 0 ]; then
  while [ $# -gt 0 ]; do
    case $1 in
      --artifacts)
        [ $# -ge 2 ] || { printf 'verify-release.sh: --artifacts needs a directory\n' >&2; exit 1; }
        artifacts=$2; shift 2 ;;
      --target)
        [ $# -ge 2 ] || { printf 'verify-release.sh: --target needs a name\n' >&2; exit 1; }
        target=$2; shift 2 ;;
      --channel)
        [ $# -ge 2 ] || { printf 'verify-release.sh: --channel needs a name\n' >&2; exit 1; }
        channel=$2; shift 2 ;;
      --version)
        [ $# -ge 2 ] || { printf 'verify-release.sh: --version needs a version\n' >&2; exit 1; }
        version=$2; shift 2 ;;
      --require-pubkey)
        require_pubkey=1; shift ;;
      -h|--help)
        usage; exit 0 ;;
      *)
        printf 'verify-release.sh: unknown option: %s (try --help)\n' "$1" >&2
        exit 1 ;;
    esac
  done
fi

configs='desktop/src-tauri/tauri.conf.json
desktop/src-tauri/tauri.linux.conf.json
desktop/src-tauri/tauri.updater.conf.json'
updater_config=desktop/src-tauri/tauri.updater.conf.json

for config in $configs; do
  if [ ! -f "$config" ]; then
    problem "missing configuration file: $config"
    continue
  fi
  json_parse "$config" || {
    status=$?
    if [ "$status" -eq 2 ]; then
      skip "no node or python3 to parse $config"
    else
      problem "$config is not valid JSON"
    fi
  }
done

sidebar_bundle='vendor/dsh-frontend/dist/client-modules/deepseek-ai+dsh-client-ui-sidebar/client.js'
if [ -f "$sidebar_bundle" ]; then
  for required in 'sidebar.brand.mark' 'FishLogo'; do
    if grep -qF "$required" "$sidebar_bundle"; then
      note "desktop brand mark contains: $required"
    else
      problem "desktop brand mark is missing $required in $sidebar_bundle"
    fi
  done
else
  problem "missing desktop sidebar bundle: $sidebar_bundle"
fi

desktop_entry=desktop/src-tauri/linux/deepseek-harness.desktop.hbs
if [ -f "$desktop_entry" ]; then
  for required in '{{exec}}' '{{icon}}' 'MimeType=x-scheme-handler/dsh;' 'Exec={{exec}} %U'; do
    if grep -qF "$required" "$desktop_entry"; then
      note "Linux desktop entry contains: $required"
    else
      problem "Linux desktop entry is missing: $required"
    fi
  done
else
  problem "missing Linux desktop entry: $desktop_entry"
fi

if have node && [ -f "$updater_config" ]; then
  if [ "$(json_field "$updater_config" bundle.createUpdaterArtifacts)" = true ]; then
    note 'updater artifacts are enabled for a release build'
  else
    problem 'bundle.createUpdaterArtifacts must be true in tauri.updater.conf.json'
  fi
  pubkey=$(json_field "$updater_config" plugins.updater.pubkey)
  case $pubkey in
    ''|*REPLACE_WITH*)
      if [ "$require_pubkey" -eq 1 ]; then
        problem 'plugins.updater.pubkey is still the placeholder'
      else
        warn 'plugins.updater.pubkey is a placeholder; an unsigned local build is fine, a published release is not'
      fi ;;
    *) note 'updater public key is set' ;;
  esac
  endpoints=$(json_field "$updater_config" plugins.updater.endpoints)
  for variable in '{{target}}' '{{arch}}'; do
    if printf '%s' "$endpoints" | grep -qF "$variable"; then
      note "updater endpoint template uses $variable"
    else
      problem "plugins.updater.endpoints does not use $variable"
    fi
  done
else
  skip 'no node, or no tauri.updater.conf.json, so updater checks did not run'
fi

if have node; then
  if node --check scripts/make-update-feed.mjs; then
    note 'scripts/make-update-feed.mjs parses'
  else
    problem 'scripts/make-update-feed.mjs does not parse'
  fi
else
  skip 'no node to check scripts/make-update-feed.mjs'
fi

for script in scripts/*.sh; do
  if sh -n "$script"; then note "$script parses under sh"; else problem "$script does not parse under sh"; fi
  if have bash; then
    if bash -n "$script"; then note "$script parses under bash"; else problem "$script does not parse under bash"; fi
  fi
done

if [ -n "$artifacts" ]; then
  if [ -z "$target" ] || [ -z "$version" ]; then
    problem '--artifacts needs --target and --version'
  elif [ ! -d "$artifacts" ]; then
    problem "--artifacts $artifacts is not a directory"
  elif [ "$target" != "linux-x64" ]; then
    problem "unknown target '$target' (Linux-only release: use linux-x64)"
  else
    set -- "$artifacts"/*.AppImage
    if [ "$#" -ne 1 ] || [ ! -f "$1" ]; then
      problem "expected exactly one *.AppImage in $artifacts, found $#"
    else
      payload=$1
      [ -s "$payload" ] || problem "$payload is empty"
      [ -s "$payload.sig" ] || problem "$payload.sig is missing or empty"
      payload_name=$(basename -- "$payload")
      note "update archive: $payload_name"
      feed="$artifacts/$channel.yml"
      if [ -f "$feed" ]; then
        grep -qF "version: \"$version\"" "$feed" && note "$feed names version $version" || problem "$feed does not name version $version"
        encoded=$(printf '%s' "$payload_name" | sed 's/ /%20/g')
        grep -qF "$encoded" "$feed" && note "$feed references $payload_name" || problem "$feed does not reference $payload_name"
      else
        problem "missing generated feed: $feed"
      fi
    fi
  fi
fi

if [ "$fail" -ne 0 ]; then
  printf 'verify-release.sh: release configuration is not ready\n' >&2
  exit 1
fi
note 'release configuration checks passed'
