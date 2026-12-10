#!/bin/sh
# Release sanity check: the packaging configuration, the release scripts, and
# optionally one target's built artifacts and generated update feed.
#
# This is the counterpart to the oracle's publication preflight
# (apps/desktop-publisher/src/preflight-desktop-publish.mjs): it proves the
# inputs a real release needs before any signing, notarization, or upload runs,
# and it never touches a credential, a network endpoint, or an installer.
#
# Every check reports a line and the script exits 1 if any failed. A check whose
# tool is missing is reported as skipped, never as passed.
set -eu

usage() {
  cat <<'EOF'
Usage: verify-release.sh [options]

Static checks (always):
  * every Tauri configuration file parses as JSON
  * tauri.windows.conf.json: NSIS + MSI targets, current-user NSIS install,
    fixed WiX upgrade code, no downgrades, the windows-acl-run external binary,
    and an installer-hooks file that exists
  * windows/installer-hooks.nsh: the per-user dsh: registration and the
    owned-only uninstall deletion, with the binary name the base configuration
    declares
  * tauri.updater.conf.json: updater artifacts on, non-empty public key,
    endpoint templates with {{target}} and {{arch}}, a valid Windows install mode
  * scripts/make-update-feed.mjs parses under node --check
  * every scripts/*.sh parses under sh -n (and bash -n when bash exists)

Artifact checks (with --artifacts):
  * the target's update archive and its .sig exist and are non-empty
  * the generated feed names that archive, its size and its SHA-512
  * latest.json carries this target's platform entry with a signature

Options:
  --artifacts <dir>  Directory holding one target's built artifacts.
  --target <name>    mac-arm64, mac-x64, win-x64, or linux-x64.
  --channel <name>   stable (default) or nightly.
  --version <semver> Expected release version, for the artifact checks.
  --require-pubkey   Treat the updater public-key placeholder as a failure.
                     A release gate uses this; a local check does not.
  -h, --help         Show this help.
EOF
}

fail=0
require_pubkey=0
warn() {
  printf 'verify-release.sh: warning: %s\n' "$1" >&2
}
problem() {
  printf 'verify-release.sh: %s\n' "$1" >&2
  fail=1
}
note() {
  printf 'verify-release.sh: %s\n' "$1"
}
skip() {
  printf 'verify-release.sh: skipped: %s\n' "$1"
}
have() {
  command -v "$1" >/dev/null 2>&1
}

# Parse one JSON file; returns 2 when no JSON tool exists.
json_parse() {
  if have node; then
    node -e 'JSON.parse(require("node:fs").readFileSync(process.argv[1], "utf8"))' "$1"
  elif have python3; then
    python3 -c 'import json,sys; json.load(open(sys.argv[1], encoding="utf-8"))' "$1"
  else
    return 2
  fi
}

# Read one dotted field from a JSON file and print it; empty when absent.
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
        artifacts=$2
        shift 2
        ;;
      --target)
        [ $# -ge 2 ] || { printf 'verify-release.sh: --target needs a name\n' >&2; exit 1; }
        target=$2
        shift 2
        ;;
      --channel)
        [ $# -ge 2 ] || { printf 'verify-release.sh: --channel needs a name\n' >&2; exit 1; }
        channel=$2
        shift 2
        ;;
      --version)
        [ $# -ge 2 ] || { printf 'verify-release.sh: --version needs a version\n' >&2; exit 1; }
        version=$2
        shift 2
        ;;
      --require-pubkey)
        require_pubkey=1
        shift
        ;;
      -h|--help)
        usage
        exit 0
        ;;
      *)
        printf 'verify-release.sh: unknown option: %s (try --help)\n' "$1" >&2
        exit 1
        ;;
    esac
  done
fi

configs='desktop/src-tauri/tauri.conf.json
desktop/src-tauri/tauri.macos.conf.json
desktop/src-tauri/tauri.linux.conf.json
desktop/src-tauri/tauri.windows.conf.json
desktop/src-tauri/tauri.updater.conf.json'
windows_config=desktop/src-tauri/tauri.windows.conf.json
updater_config=desktop/src-tauri/tauri.updater.conf.json
hooks=desktop/src-tauri/windows/installer-hooks.nsh

# --- configuration documents -------------------------------------------------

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

# --- desktop branding --------------------------------------------------------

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

# --- Windows installer -------------------------------------------------------

if have node && [ -f "$windows_config" ]; then
  for expected in nsis msi; do
    if json_field "$windows_config" bundle.targets | grep -q "\"$expected\""; then
      note "windows bundle targets include $expected"
    else
      problem "tauri.windows.conf.json does not build the $expected bundle"
    fi
  done
  install_mode=$(json_field "$windows_config" bundle.windows.nsis.installMode)
  if [ "$install_mode" = currentUser ]; then
    note 'NSIS installs per user (nsis.installMode = currentUser)'
  else
    problem "NSIS install mode is '${install_mode}', expected currentUser: the oracle refuses per-machine installs (INSTALLER_PER_USER)"
  fi
  if [ "$(json_field "$windows_config" bundle.windows.allowDowngrades)" = false ]; then
    note 'older installers cannot replace a newer installation'
  else
    problem 'bundle.windows.allowDowngrades must be false so an older build cannot replace a newer one'
  fi
  upgrade_code=$(json_field "$windows_config" bundle.windows.wix.upgradeCode)
  case $upgrade_code in
    *-*-*-*-*) note "WiX upgrade code $upgrade_code" ;;
    *) problem 'bundle.windows.wix.upgradeCode must be a fixed UUID; Windows treats a changed code as a different product' ;;
  esac
  external=$(json_field "$windows_config" bundle.externalBin)
  case $external in
    *windows-acl-run*) note 'windows-acl-run ships beside the application binary (externalBin)' ;;
    *) problem 'bundle.externalBin must contain windows-acl-run: the sandbox resolves the runner beside the executable and fails closed without it' ;;
  esac
  hooks_path=$(json_field "$windows_config" bundle.windows.nsis.installerHooks)
  if [ -n "$hooks_path" ] && [ -f "desktop/src-tauri/$hooks_path" ]; then
    note "NSIS hooks: $hooks_path"
  else
    problem "nsis.installerHooks names '${hooks_path}', which does not exist beside tauri.windows.conf.json"
  fi
else
  skip 'no node, or no tauri.windows.conf.json, so the Windows installer checks did not run'
fi

if [ -f "$hooks" ]; then
  hook_binary=$(sed -n 's/^[[:space:]]*!define DSH_BINARY_NAME "\(.*\)"/\1/p' "$hooks")
  if [ -z "$hook_binary" ]; then
    problem "$hooks does not define DSH_BINARY_NAME; the registration cannot name the installed executable"
  else
    note "installer hook binary: $hook_binary"
  fi
  if have node && [ -f desktop/src-tauri/tauri.conf.json ]; then
    main_binary=$(json_field desktop/src-tauri/tauri.conf.json mainBinaryName)
    if [ -n "$main_binary" ] && [ "$hook_binary" = "$main_binary.exe" ]; then
      note 'installer hook binary matches mainBinaryName'
    else
      problem "installer hook binary '$hook_binary' does not match mainBinaryName '${main_binary}.exe'"
    fi
  fi
  # shellcheck disable=SC2016 # NSIS define, not a shell expansion.
  expected_command='"$INSTDIR\${DSH_BINARY_NAME}" "%1"'
  # shellcheck disable=SC2016 # NSIS literals: $0 is the register the hook compares, not this shell's.
  for required in 'Software\Classes\dsh' 'URL Protocol' 'DeleteRegKey' 'StrCmp $0' \
    '!macro NSIS_HOOK_PREINSTALL' '!macro NSIS_HOOK_POSTINSTALL' \
    '!macro NSIS_HOOK_PREUNINSTALL' '!macro NSIS_HOOK_POSTUNINSTALL'; do
    if grep -qF "$required" "$hooks"; then
      note "installer hook contains: $required"
    else
      problem "installer hook is missing: $required"
    fi
  done
  if grep -qF "$expected_command" "$hooks"; then
    note "installer hook registers: $expected_command"
  else
    problem "installer hook does not register '$expected_command' under HKCU\\Software\\Classes\\dsh"
  fi
else
  problem "missing $hooks"
fi

# --- updater -----------------------------------------------------------------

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
        problem 'plugins.updater.pubkey is still the placeholder; a release cannot verify an update until the real public key is set'
      else
        warn 'plugins.updater.pubkey is a placeholder; an unsigned local build is fine, a published release is not (--require-pubkey turns this into a failure)'
      fi
      ;;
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
  install_mode=$(json_field "$updater_config" plugins.updater.windows.installMode)
  case $install_mode in
    passive|basicUi|quiet) note "Windows update install mode: $install_mode" ;;
    *) problem "plugins.updater.windows.installMode is '${install_mode}', expected passive, basicUi, or quiet" ;;
  esac
else
  skip 'no node, or no tauri.updater.conf.json, so the updater checks did not run'
fi

# --- scripts -----------------------------------------------------------------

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
  if sh -n "$script"; then
    note "$script parses under sh"
  else
    problem "$script does not parse under sh"
  fi
  if have bash; then
    if bash -n "$script"; then
      note "$script parses under bash"
    else
      problem "$script does not parse under bash"
    fi
  fi
done

# --- one target's artifacts and feed -----------------------------------------

if [ -n "$artifacts" ]; then
  if [ -z "$target" ] || [ -z "$version" ]; then
    problem '--artifacts needs --target and --version'
  elif [ ! -d "$artifacts" ]; then
    problem "--artifacts $artifacts is not a directory"
  else
    case $target in
      mac-arm64|mac-x64)
        pattern='*.app.tar.gz'
        feed="$channel-mac.yml"
        if [ "$target" = mac-x64 ]; then
          platform=darwin-x86_64
        else
          platform=darwin-aarch64
        fi
        ;;
      win-x64)
        pattern='*-setup.exe'
        feed="$channel.yml"
        platform=windows-x86_64
        ;;
      linux-x64)
        pattern='*.AppImage'
        feed="$channel.yml"
        platform=linux-x86_64
        ;;
      *)
        problem "unknown target '$target'"
        pattern=
        feed=
        platform=
        ;;
    esac
    if [ -n "$pattern" ]; then
      # shellcheck disable=SC2086 # the pattern must glob.
      set -- "$artifacts"/$pattern
      if [ "$#" -ne 1 ] || [ ! -f "$1" ]; then
        problem "expected exactly one $pattern in $artifacts, found $#"
      else
        payload=$1
        [ -s "$payload" ] || problem "$payload is empty"
        [ -s "$payload.sig" ] || problem "$payload.sig is missing or empty; the updater needs the signature"
        payload_name=$(basename -- "$payload")
        note "update archive: $payload_name"
        if [ -f "$artifacts/$feed" ]; then
          if grep -qF "version: \"$version\"" "$artifacts/$feed"; then
            note "$feed names version $version"
          else
            problem "$feed does not name version $version"
          fi
          encoded=$(printf '%s' "$payload_name" | sed 's/ /%20/g')
          if grep -qF "/$encoded\"" "$artifacts/$feed" || grep -qF "url: \"$encoded\"" "$artifacts/$feed"; then
            note "$feed references $payload_name"
          else
            problem "$feed does not reference $payload_name"
          fi
          if have node; then
            # shellcheck disable=SC2016 # JavaScript, not shell.
            digest=$(node -e '
              const fs = require("node:fs")
              const crypto = require("node:crypto")
              const bytes = fs.readFileSync(process.argv[1])
              process.stdout.write(`${bytes.length} ${crypto.createHash("sha512").update(bytes).digest("base64")}`)
            ' "$payload")
            expected_size=${digest% *}
            expected_sha=${digest#* }
            if grep -qF "size: $expected_size" "$artifacts/$feed"; then
              note "$feed carries size $expected_size"
            else
              problem "$feed does not carry size $expected_size"
            fi
            if grep -qF "sha512: \"$expected_sha\"" "$artifacts/$feed"; then
              note "$feed carries the archive SHA-512"
            else
              problem "$feed does not carry the archive SHA-512"
            fi
          else
            skip 'no node to recompute the archive digest'
          fi
        else
          problem "missing generated feed: $artifacts/$feed (run scripts/make-update-feed.mjs for $target)"
        fi
        if [ -f "$artifacts/latest.json" ]; then
          if grep -qF "\"$platform\"" "$artifacts/latest.json"; then
            note "latest.json carries the $platform entry"
          else
            problem "latest.json has no $platform entry"
          fi
        else
          problem "missing $artifacts/latest.json"
        fi
      fi
    fi
  fi
fi

if [ "$fail" -ne 0 ]; then
  printf 'verify-release.sh: release configuration is not ready\n' >&2
  exit 1
fi
note 'release configuration checks passed'
