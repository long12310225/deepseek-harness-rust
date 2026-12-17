# Linux-only port note

This repository now targets Linux desktop and CLI. Windows/macOS desktop packaging, npm platform packages, and release workflows were removed; use the official upstream desktop applications on those platforms.

# Install

Three artifacts can be installed: the `dsh` command-line tool, the desktop
application, and the `dsh://` URL scheme registration that lets a link open the
application. Each section states what the repository configures and what a real
builder must still do.

## npm

The published npm names are `dsh-cli-rust` and `dsh-desktop-app-rust`:

```sh
npm install -g dsh-cli-rust
dsh --version

npm install -g dsh-desktop-app-rust
dsh-desktop install
dsh-desktop
```

The registry rejects `dsh-cli` as too similar to the existing `dshcli` package,
and the `@dsh-rust` scope does not exist, so the fallback names are unscoped.
See [npm.md](npm.md) for the package layout and the release workflow.

## Command-line tool

Build it from the workspace:

```sh
cargo build -p dsh-cli --release        # target/release/dsh
```

`dsh` with no arguments starts the interactive terminal UI. The same binary
also has explicit profiles: `dsh --profile headless "task"`,
`dsh --profile sdk`, `dsh --profile web`, plus `dsh plugin --profile <name>`.
`dsh --version` prints the version.

Install it with the script, which follows the oracle's command layout
(`apps/desktop/README.md`, "Manage dsh Command…"):

```sh
scripts/install.sh                    # /usr/local/bin/dsh
scripts/install.sh --user             # ~/.local/bin/dsh, no privileges
scripts/install.sh --prefix ~/bin     # any directory
scripts/install.sh --bin /path/to/dsh # an explicit executable
scripts/install.sh --app "/Applications/DeepSeek Harness.app"
scripts/uninstall.sh                  # remove it again
```

- The command is a link, so its version follows the executable it points at.
- `--app` links into an installed bundle (`Contents/MacOS/dsh` on macOS,
  `usr/bin/dsh` in an AppImage AppDir). This port does not yet bundle the CLI
  inside the desktop application, so an installed bundle has no such file;
  `--app` is the layout hook for that follow-up.
- `/usr/local/bin` needs administrator authentication on a default macOS host.
  The script runs each edit through `sudo`; it never re-executes itself as root
  and never edits a shell startup file.
- An occupied destination is refused, not replaced. `--force` displaces it to
  `dsh.displaced-<timestamp>` and `uninstall.sh` restores it, which is the
  behavior `apps/desktop/cli/link-entry.c` implements with `linkat` (it keeps
  the displaced launcher and fails on an occupied path).
- The install record is
  `${XDG_STATE_HOME:-~/.local/state}/dsh/cli-install`, with `entry=`, `source=`,
  and, when one was displaced, `displaced=` lines. `uninstall.sh` removes only
  the command that record names and leaves unrelated installations alone.
- When the directory is not on `PATH`, the script prints the line to add to
  your own startup file; it does not add it.

Windows: the installer registers the `dsh:` scheme but writes no `PATH`
entry yet (see [Windows](#windows)). Until that unit lands, add the directory
holding `dsh.exe` to the user `PATH` yourself
(`setx PATH "%PATH%;C:\path\to\bin"` in a new shell) and reopen the terminal.
`scripts/install.sh` is POSIX shell and does not run there.

## Desktop application

The desktop bundles build with the Tauri 2 CLI, which this repository does not
vendor: `cargo tauri build` or `cargo tauri build --bundles <targets>`. A
release build adds `--config desktop/src-tauri/tauri.updater.conf.json` (see
[Updates](#updates)).

### macOS

- Targets: `app` and `dmg`, from `desktop/src-tauri/tauri.macos.conf.json`.
- Bundle identity: product name `DeepSeek Harness`, identifier
  `ai.deepseek.harness.rust`, executable `deepseek-harness`, category
  `DeveloperTool` (`public.app-category.developer-tools`), copyright
  `Copyright © 2026 DeepSeek Harness Rust contributors`, license `MIT` with
  `LICENSE` beside the bundle resources. The oracle's Electron release uses
  `com.deepseek.dsh` and `DeepSeek Harness` as its `protocols` name; the port
  keeps its own reverse-DNS identifier so both applications can be installed
  side by side and so the shell's single-instance socket and configuration
  directory keep their W6.3 names.
- Deployment target `11.0`: the workspace ships arm64, and Apple's arm64
  baseline is 11.0.
- Icons: `desktop/src-tauri/icons/icon.icns` plus the PNGs. The repository
  stores no binary, so run `scripts/desktop-icons.sh` first with a 1024×1024
  master; it writes the ICNS with `iconutil` (representations from 16 to
  1024 px, matching the oracle's flattened ICNS export) and refuses a smaller
  master.
- The DMG uses the standard 660×400 layout with the application at (180, 170)
  and the `Applications` link at (480, 170).
- A local build is unsigned and unnotarized: macOS requires approval in
  System Settings → Privacy & Security before it opens. Developer ID signing
  and notarization are configured for release builds only; see
  [Signing and notarization](#signing-and-notarization).

### Linux

- Targets: `appimage` and `deb`, from `desktop/src-tauri/tauri.linux.conf.json`.
- Binary: `/usr/bin/deepseek-harness` in the deb, `usr/bin/deepseek-harness`
  inside the AppImage `AppDir`.
- The deb section is `devel` and priority `optional`. Package dependencies are
  detected by the bundler from the linked libraries; the runtime therefore
  needs WebKitGTK 4.1 and GTK 3 (the workspace's Tauri Linux dependency set,
  `DECISIONS.md` D-008).
- The deb ships
  `desktop/src-tauri/linux/deepseek-harness.desktop.hbs`, a `.desktop` entry
  that declares `MimeType=x-scheme-handler/dsh` and passes `%U` so a `dsh:`
  link arrives as an argument. This is what electron-builder generates for the
  oracle's `protocols` entry.
- An AppImage is a single file with no installer, so nothing registers the
  scheme on the host; run `scripts/register-deeplink.sh` after installing or
  moving it.

### Windows

- Targets: `nsis` and `msi`, from
  `desktop/src-tauri/tauri.windows.conf.json`.
- The NSIS installer is the oracle's installer: per-user
  (`installMode: "currentUser"` — the oracle's `perMachine: false` plus
  `allowElevation: false`), no language selector, the oracle's eight
  installer languages (`English`, `SimpChinese`, `Japanese`, `Spanish`,
  `French`, `German`, `Russian`, `PortugueseBR`, from
  `apps/desktop/installer/locales/`), LZMA compression, and
  `allowDowngrades: false`, so an older installer cannot replace a newer
  installation.
- `bundle.externalBin` carries `windows-acl-run`. The sandbox resolves its
  runner beside the running executable and fails closed without it
  (`DECISIONS.md` D-017), so a host without it cannot confine a process.
  Tauri reads the input as
  `binaries/windows-acl-run-x86_64-pc-windows-msvc.exe`, installs it as
  `windows-acl-run.exe` beside `deepseek-harness.exe`, and refuses to build
  when the input is missing. Build it with
  `cargo build -p dsh-sandbox --bin windows-acl-run --release`; the release
  workflow stages it, because the repository stores no binary. The runner is
  resolved beside whichever executable runs a confined child, so a
  standalone `dsh.exe` distribution needs its own copy beside `dsh.exe`; the
  desktop installer covers the application binary only, because it does not
  bundle the CLI yet.
- The MSI target is WiX, and it is a port addition: the oracle ships NSIS
  only. Windows Installer is per-machine by definition, so an MSI install
  writes `HKLM` and cannot write the per-user `dsh:` key the way the
  application and the NSIS installer do; an MSI build needs its own
  registration if it should open `dsh:` links.
  `bundle.windows.wix.upgradeCode` is fixed at
  `1ba63665-c02d-5db4-b9d3-996a62b29def` (UUIDv5 of
  `ai.deepseek.harness.rust` in the DNS namespace) because Windows treats a
  changed upgrade code as a different product. MSI also needs a numeric
  `major.minor.patch[.build]` version, so a nightly version such as
  `0.1.0-nightly.1` must be overridden with a numeric `wix.version` for an
  MSI build; the NSIS installer accepts the prerelease version unchanged.
- Code signing is configured but inert without a certificate:
  `digestAlgorithm` is `sha256` and `timestampUrl` names a public time-stamp
  authority. The release workflow imports a `.pfx` and passes the
  certificate thumbprint; without those secrets the installers are unsigned
  and SmartScreen warns (see "Signing and notarization").
- Registration and cleanup: `desktop/src-tauri/windows/installer-hooks.nsh`
  writes what Electron's `setAsDefaultProtocolClient` writes, under `HKCU`:

  ```
  HKCU\Software\Classes\dsh
      (Default) = "URL:DeepSeek Harness Protocol"
      URL Protocol = ""
  HKCU\Software\Classes\dsh\DefaultIcon
      (Default) = "<install dir>\deepseek-harness.exe,0"
  HKCU\Software\Classes\dsh\shell\open\command
      (Default) = "\"<install dir>\deepseek-harness.exe\" \"%1\""
  ```

  and removes the key on uninstall only while `shell\open\command` still
  equals `"<install dir>\deepseek-harness.exe" "%1"`. That is the oracle's
  `uninstall-registration.ps1` rule: a registration another installation
  owns survives, so uninstalling one copy leaves the other's deep links
  working. The uninstaller removes no user data — session state lives under
  `DSH_HOME`, which the oracle's uninstaller never touches — and the Tauri
  updater keeps no download cache under the installation directory.
- Not configured yet: the per-user `PATH` entry for `dsh.exe`. The oracle
  owns that in `apps/desktop/scripts/command-path.ps1`, a mutex-serialized
  environment edit with ownership records and uninstall cleanup; it is a
  separate unit. Until it lands, add the directory holding `dsh.exe` to your
  user `PATH` yourself ([Command-line tool](#command-line-tool)).

## Updates

The port carries the oracle's update decisions and none of its transport.
`crates/dsh-desktop/src/update.rs` is the state machine (check, download,
install, failure classification, journal fields);
`desktop/src-tauri/tauri.updater.conf.json` is the Tauri updater
configuration; `scripts/make-update-feed.mjs` produces the feed documents
from built artifacts. Nothing in the repository opens an update connection:
the `UpdateSource` seam is empty (`DisabledUpdateSource`), so a build with no
updater reports the oracle's "no packaged update source" failure.

### Feed files and fields

The oracle's feed is electron-builder's YAML, consumed by electron-updater,
and it is named after the channel — `stable.yml` and `nightly.yml` on
Windows and `stable-mac.yml` and `nightly-mac.yml` on macOS. (The same rule
gives `stable.yml` on Linux, which the port uses for its own Linux target.)
There is no `latest.yml`: electron-builder's default channel name is
`latest`, and the oracle never selects it.

Each document carries:

```yaml
version: 0.1.0
files:
  - url: <absolute artifact URL after publication>
    sha512: <base64 SHA-512>
    size: <bytes>
path: <the same URL>
sha512: <the same digest>
releaseDate: "2026-12-02T00:00:00.000Z"
stagingPercentage: 100          # present only when a rollout is limited (0–100)
```

The oracle also publishes a `.zip.blockmap` (macOS) or `.exe.blockmap`
(Windows) beside the archive, so electron-updater can reconstruct a download
differentially. Tauri has no blockmap and no differential download, so the
port's feeds carry no blockmap object and no embedded `blockMapSize`; that
is a real loss of download efficiency, not a behavior difference in
installation.

`scripts/make-update-feed.mjs` writes the YAML above and, from the same
artifacts, a Tauri `latest.json`:

```sh
node scripts/make-update-feed.mjs \
  --target mac-arm64 --version 0.1.0 --channel stable \
  --artifacts target/aarch64-apple-darwin/release/bundle/macos \
  --out dist/release \
  --base-url https://download.deepseek.com/dsh-desk/bin/mac-arm64/stable
```

It reads the update archive (`*.app.tar.gz`, `*-setup.exe`, or a Linux
`*.AppImage.tar.gz` / `*.AppImage`, the tarred archive preferred),
its `.sig`, and the installer beside it; it refuses an archive without a
signature, an empty file, a target it does not know, a version that is not
semantic, and a mixed-version output directory. `--staging` writes
`stagingPercentage`; a later publication may raise it and never lower it.
`--help` lists the remaining options. `scripts/verify-release.sh` checks a
generated feed against the artifacts it names.

Targets are `mac-arm64`, `mac-x64`, and `win-x64` — the oracle's names — plus
`linux-x64`, which is the port's extension: the oracle ships no Linux desktop
build. The Rust seam ports the oracle's feed-name rule literally, so it
refuses a Linux feed name (`desktop auto-update: unsupported metadata platform
linux`); only `scripts/make-update-feed.mjs` writes a Linux feed, and a Linux
updater would need its own decision.

### Check, download, and installation

The oracle's flow, which `update.rs` implements as decisions:

1. **Check** publishes `available` when the feed's version is newer than the
   installed one, and `idle` otherwise. The comparison is `gt` only: channel
   selection sets `allowDowngrade = false` and `allowPrerelease = true`, so
   the feed may only move an installation forward, and a prerelease version
   is a normal candidate. A malformed feed version is an error, not a
   silently ignored value. The `checking` phase belongs to a channel switch,
   which publishes it before checking the new feed; an automatic check's
   failure is returned to the scheduler without replacing the visible status.
2. **Download** happens only after the user confirms that version, and the
   confirmation is bound to the coordinator's `revision`. A channel switch
   increments the revision, so every older confirmation becomes a no-op
   instead of downloading a version from the previous channel. Progress is
   reported in percent; at 100% the phase is `verifying`, and only a
   platform "prepared" report moves the state to `ready`.
3. **Install** is a separate confirmation. Before handing off, the shell
   completes task authorization (`before_restart`); a refusal leaves the
   target `ready` and installs nothing. The handoff sets `installing` and
   refuses later channel switches.

Failures are classified exactly as `update-presentation.ts` classifies
them: configuration, check, check-network, download, download-network,
download-space, download-permission, download-busy, install, install-network,
and the four preparation kinds `stop-failed`, `tasks-changed`,
`tasks-unavailable`, `fullscreen-timeout`. The network variant is selected by
the recognized codes (`ERR_CONNECTION_CLOSED`, `ERR_CONNECTION_RESET`,
`ERR_INTERNET_DISCONNECTED`, `ERR_NAME_NOT_RESOLVED`, `ETIMEDOUT`) appearing
as whole words; a filesystem code classifies as space (`ENOSPC`), permission
(`EACCES`, `EPERM`, `EROFS`), or busy (`EBUSY`). The English and Simplified
Chinese summaries are in `crates/dsh-desktop/src/locale.rs`, verbatim from
the oracle's `locale.ts`.

Each update state can also be reduced to the oracle's qualification journal
record: phase, target version, an integer percent while downloading, the
failed operation, and one fixed error code (`UNCLASSIFIED` when the message
carries none of them).

### Channel handling

A channel is `stable` or `nightly` (`DSH_DESKTOP_UPDATE_CHANNEL`, empty or
absent meaning `stable`). The oracle stores it in the desktop settings file
(`updates.channel` plus `updates.channelUnlocked`, document version `1`) and
reports the settings generation on every feed request. Until the channel has
been unlocked by an explicit selection, the runtime channel is `stable`
regardless of what the file holds — a settings document that cannot be read
suspends updates instead of guessing.

Feed requests carry eight non-secret headers, which the port reproduces
exactly: `x-dsh-config-version`, `x-client-update-channel`,
`x-client-channel-source` (`default` or `explicit`), `x-client-version`,
`x-client-bundled-dsh-version`, `x-client-platform` (`desktop-mac` or
`desktop-win`), `x-client-arch` (`arm64` or `x64`), and `x-client-device-id`.
Binary downloads carry none of them.

### Forced updates

A forced update is a policy decision, independent of the feed and of any
local traffic. The packaged application polls
`GET <policy origin>/api/v0/check_client_update?scenario=<trigger>` and
treats `code: 40005` as a mandatory block: `data.show_content.title` and
`.detail` carry the copy, and `data.desktop_app_link` may name an allowed
HTTPS fallback page. `code: 0` with `data.biz_code: 0` and
`data.biz_data: null` means no force. A transport, JSON, or protocol failure
keeps a previously established block (a known block is only cleared by a
fresh successful "no force" answer). While blocked, a modal owns the
application and offers refresh, download, install, later, open page, copy
link, and quit — each action needs an explicit version, and the fallback page
must match an allow-listed origin exactly (maximum 2048 characters).

Its scheduling is configurable per deployment: `intervalMs` (default
600000), `timeoutMs` (default 15000), `maxBackoffMs` (default 3600000),
`jitter` (default 0.2, valid range 0–1), and `authentication`
(`anonymous` or `feishu-test`, the latter with a non-empty
`allowedAuthOrigins`). Ordinary feed polling is separate:
`DSH_DESKTOP_UPDATE_CHECK_INTERVAL_MS` (default 600000),
`DSH_DESKTOP_UPDATE_CHECK_MAX_BACKOFF_MS` (default
`max(interval, 3600000)`), and `DSH_DESKTOP_UPDATE_CHECK_JITTER` (default
0.2); a failed check doubles the delay up to the cap, and every delay is
randomized by the jitter fraction. The policy poller is not ported —
`update.rs` ports the feed-side decisions — so the shell has no forced-update
gate yet.

### Tauri updater configuration

`desktop/src-tauri/tauri.updater.conf.json` is a merge layer for release
builds only (`cargo tauri build --config desktop/src-tauri/tauri.updater.conf.json`):

- `bundle.createUpdaterArtifacts` is `true`, which makes the bundler emit
  the platform updater artifact and its `.sig`. It requires
  `TAURI_SIGNING_PRIVATE_KEY` (and `TAURI_SIGNING_PRIVATE_KEY_PASSWORD` when
  the key is encrypted), so the base configuration keeps it `false` and a
  local unsigned build stays reproducible.
- `plugins.updater.pubkey` is `REPLACE_WITH_TAURI_UPDATER_PUBLIC_KEY`. Paste
  the public key `cargo tauri signer generate` prints; the updater cannot
  verify anything until then, and `scripts/verify-release.sh
  --require-pubkey` fails on the placeholder.
- `plugins.updater.endpoints` is
  `https://download.deepseek.com/dsh-desk/feeds/{{target}}/{{arch}}/{{current_version}}`
  with a static `latest.json` fallback. The variables are Tauri's
  (`{{target}}` = `darwin`/`windows`/`linux`, `{{arch}}` = `aarch64`/
  `x86_64`), not the oracle's target names, so a feed server maps between
  them — or serves the generated `latest.json` unchanged.
- `plugins.updater.windows.installMode` is `passive`, so an update installs
  with a progress window and no wizard — the way the oracle's own installer
  runs when it is started for an update.

The mismatch to keep in view: the oracle's clients read the channel YAML,
and the Tauri updater reads JSON. `latest.json` is that bridge for a static
release directory; a dynamic endpoint has to answer the oracle's YAML-shaped
metadata as JSON (`version`, `url`, `signature`, optional `pub_date` and
`notes`, or `204` for no update). The generated `latest.json` merges one
entry per platform, refuses to mix versions, and inlines each `.sig`
content, because Tauri needs the signature, not a path to it.

The updater plugin is not a workspace dependency: `tauri-plugin-updater`
documents a Rust 1.94 minimum, and the workspace MSRV is 1.89
(`DECISIONS.md` D-011). Adding it therefore needs an MSRV decision or a
pinned older plugin release; until then, `plugins.updater` is configuration
and `crates/dsh-desktop/src/update.rs` is the API surface a shell would call.

## Release pipeline

`.github/workflows/release.yml` builds one release from a tag (`v*`) or a
manual dispatch with an explicit version and channel:

| Job | Runner | Produces |
|---|---|---|
| `plan` | ubuntu | the validated version and channel |
| `macos` | macOS, `aarch64` and `x86_64` | `.app` + `.dmg` per architecture, plus the updater archive and `.sig` when signed |
| `linux` | ubuntu | AppImage and deb |
| `windows` | windows | NSIS `.exe` and MSI, with `windows-acl-run.exe` staged beside the app binary |
| `feed` | ubuntu | the channel YAML per target, a merged `latest.json`, and one release directory |

Each platform job and the `feed` job runs `scripts/verify-release.sh` first, so
a broken configuration fails before a long build. Signing, notarization,
updater artifacts, and feed generation are gated on the relevant secrets
being present, and each skip prints a notice that names the missing variable
and what it costs ("unsigned and not publishable or updatable", "signed but
NOT notarized", "no updater artifacts"). Without any secret the run still
builds and inspects unsigned artifacts, and the `feed` job reports that it is
a build and feed preview rather than a publication.

The workflow invokes the plain CLI the configurations describe —
`cargo tauri build --target <triple> --bundles app,dmg`,
`--bundles appimage,deb`, `--bundles nsis,msi` — plus
`--config desktop/src-tauri/tauri.updater.conf.json` for a signed build. It
does not use `tauri-action`: the action's own config/tag handling would hide
which configuration this repository builds.

`.github/workflows/ci.yml` keeps the cheap gates: every Tauri configuration
parses, `scripts/make-update-feed.mjs` passes `node --check`, the Windows
installer hook still carries the registration and the owned-only deletion,
`scripts/verify-release.sh` passes, and every `scripts/*.sh` passes
`sh -n`/`bash -n`/`shellcheck`.

## Signing and notarization

Nothing here is exercised by a local build, and no credential belongs in the
repository. What the configuration and the release workflow expect:

### macOS

- The application must be signed with a Developer ID Application certificate
  and notarized with Apple's notary service; macOS then permits the updater
  to replace the bundle, which is why an unsigned or unnotarized macOS
  package cannot be an update source (the oracle blocks notarization
  skipping from publication, and calls such a build "internal debugging
  only").
- Tauri reads the CI contract itself: `APPLE_CERTIFICATE` (base64 `.p12`),
  `APPLE_CERTIFICATE_PASSWORD`, `APPLE_SIGNING_IDENTITY`, and
  `KEYCHAIN_PASSWORD` for signing; one notarization set, either
  `APPLE_API_KEY` (Key ID) + `APPLE_API_ISSUER` + `APPLE_API_KEY_PATH` (path
  of the `.p8` file, written from the `APPLE_API_KEY_P8` secret), or
  `APPLE_ID` + `APPLE_PASSWORD` + `APPLE_TEAM_ID`.
- The oracle's own release environment uses different names for the same
  facts — `DSH_DESKTOP_MACOS_SIGNING_IDENTITY` (without the
  `Developer ID Application:` prefix), `DSH_DESKTOP_MACOS_TEAM_ID` (ten
  uppercase letters or digits), `CSC_LINK`/`CSC_KEY_PASSWORD` for the
  certificate, and the same `APPLE_*` set or `APPLE_KEYCHAIN_PROFILE`.
  Those names belong to electron-builder and are not read by Tauri.
- `desktop/src-tauri/tauri.macos.conf.json` sets `hardenedRuntime: true`.
  The oracle's entitlements additionally allow JIT, unsigned executable
  memory, library validation bypass, and audio input
  (`apps/desktop/scripts/macos-entitlements.plist`); this port does not ship
  an entitlements file yet, so a release build that needs those allowances
  must add one and point `bundle.macOS.entitlements` at it.
- The release workflow verifies the result, not just the command:
  `codesign --verify --deep --strict`, `spctl --assess --type execute`, and
  `xcrun stapler validate` on the DMG. The DMG is notarized and stapled in
  the same run; the oracle does the same for its disk image and removes the
  stale `.blockmap` afterwards.

### Windows

- A code-signing certificate (OV or EV) is required for a SmartScreen-free
  download; without one the installer still works and warns. The
  configuration names the digest (`sha256`) and a public time-stamp
  authority, and the release workflow imports a `.pfx`, reads its thumbprint
  into `bundle.windows.certificateThumbprint`, and verifies every produced
  installer with `Get-AuthenticodeSignature` (status must be `Valid`).
- The oracle signs with an EV hardware token on a self-hosted machine, using
  `DSH_DESKTOP_WINDOWS_CER_FILE` (public certificate), `..._SIGNTOOL`,
  `..._KEY_CONTAINER`, and `..._TOKEN_PIN`. A hosted runner has no token, so
  that path cannot run there; the workflow's `.pfx` import is the portable
  equivalent.
- An unsigned Windows package cannot be an update source: Tauri's updater
  verifies the update signature and Authenticode, and the oracle publishes
  only `signed` Windows packages.

## Publication

The repo builds and verifies; it does not publish. The oracle's uploader is
`apps/desktop-publisher` plus `apps/desktop/scripts/desktop-upload-plan.ts`,
and its rules are worth keeping in view because a feed that skips them is
worse than no feed:

- Upload validates a completed package record (deployment, target, version,
  filenames, sizes, SHA-512) before reading credentials, and refuses when the
  record and the artifacts disagree.
- Deployment is `test` (`DSH_DESKTOP_AUTO_UPDATE_ENV=test`, its own
  `DOWNLOAD_TEST_ORIGIN`, a 32-hex `DOWNLOAD_TEST_RELEASE_ID` path segment)
  or `production` (`https://download.deepseek.com`); feeds live under
  `dsh-desk/feeds/<target>/` and binaries under `dsh-desk/bin/<target>/`,
  with a `/stable` alias directory for the stable channel.
- Objects are uploaded installers-and-blockmaps first, channel YAML last,
  one streamed PUT each with an explicit length and Content-MD5, with no
  automatic retry and no `Cache-Control` header.
- `dsh-latest-macos-{arm64,x64}.dmg` and `dsh-latest-windows-x64.exe` are
  fixed download objects, replaced separately from channel publication; the
  production purge submits one EdgeOne task and never waits for it.

`release.yml`'s `publish_feed` input stops at the release directory: the
feeds and installers are attached to the run as artifacts, and no upload
transport is configured. Wiring the oracle's uploader contract into this
repository is its own unit.

## `dsh://`

The scheme is `dsh`. `crates/dsh-desktop/src/deeplink.rs` is the contract:
`dsh://open` and `dsh://open/` focus the primary window (recreating it when it
was closed) and every other `dsh:` URL is prevented and dropped. The scheme is
registered by packaged builds only; a development launch opts in with
`DSH_DESKTOP_DEV_APP=1`. Windows receives the URL as an argument; the installer
also passes `--updated` after an installation, which is the only launch that
raises the first window.

macOS: `desktop/src-tauri/Info.plist` declares `CFBundleURLTypes` for `dsh`
(Tauri merges the `Info.plist` that sits beside `tauri.conf.json` into the
bundle). LaunchServices matches a link against registered bundles, so after
installing or moving the application run:

```sh
scripts/register-deeplink.sh --app "/Applications/DeepSeek Harness.app" --test
open "dsh://open"
```

The script verifies the bundle declares the scheme, then re-registers it with
`lsregister -f`. `--unregister` runs `lsregister -u`.

Delivery gap: the shell parses a `dsh:` URL from its process arguments
(`std::env::args`, `LaunchArguments::parse`), which is how Linux and Windows
pass one. macOS delivers a scheme link as an Apple Event, which Tauri surfaces
as `RunEvent::Opened { urls }`; the shell matches only `RunEvent::Exit`, so a
link reaches the registered application but is not routed yet. Handling
`Opened` (or mounting the deep-link plugin) is a `crates/dsh-desktop` follow-up
owned by W6.3, not a packaging change.

Linux: the deb's desktop entry already declares the handler. For an AppImage or
a manual install, run:

```sh
scripts/register-deeplink.sh --exec "$APPIMAGE"     # or --exec /usr/bin/deepseek-harness
xdg-open "dsh://open"
```

The script writes
`${XDG_DATA_HOME:-~/.local/share}/applications/deepseek-harness.desktop` with
`MimeType=x-scheme-handler/dsh;` and selects it with
`xdg-mime default ... x-scheme-handler/dsh`. `xdg-mime` has no command to unset
a handler, so `--unregister` removes the entry.

Windows: the installer writes the per-user registration described under
[Windows](#windows) — `HKCU\Software\Classes\dsh`, its `DefaultIcon`, and
`shell\open\command` naming the installed executable with `"%1"` — and
removes it on uninstall only while that command still names its own
installation, which is the oracle's uninstaller rule.

## Licenses

`LICENSE` is the port's MIT license. `NOTICE` reproduces the upstream DeepSeek
MIT notice for every derived part, lists the vendored sources, and states the
third-party crates policy: `deny.toml` is the allow-list and `cargo deny check`
the gate. No binaries are vendored; `scripts/desktop-icons.sh` generates icons
at build time.

## Unverified on this host

No Tauri CLI is installed here and the host is Windows, so these are recorded
as configuration facts, not build results: the `.icns` and Linux PNG sizes, the
`mainBinaryName` rename, `lsregister` behavior, `xdg-mime` selection, deb
dependency detection, dmg creation, and the Windows installer itself. `cargo
check` validates the Rust side of the bundle configuration and
`scripts/verify-release.sh` validates the JSON and the installer hook, but
these still need a real builder:

- a macOS and a Linux builder to produce the bundles (W10.1's open item);
- a Developer ID certificate and Apple notarization credentials before a
  macOS `.dmg`, `.app.tar.gz`, or `.sig` is publishable;
- a Windows code-signing certificate (or an EV token on a self-hosted
  machine) before an NSIS or MSI installer is publishable;
- `TAURI_SIGNING_PRIVATE_KEY` before any updater artifact and its `.sig`
  exist, and the matching public key in `tauri.updater.conf.json`;
- a release origin for `DESKTOP_DOWNLOAD_ORIGIN`, and the oracle-shaped feed
  server or static `latest.json` the Tauri updater can read;
- a `windows-acl-run.exe` beside the installed `deepseek-harness.exe` (the
  workflow stages it; whether the installer places it correctly needs a real
  install, W11.3);
- the forced-update policy poller, the desktop settings file the channel is
  read from, and the updater transport behind `UpdateSource` — all open.

The two Rust crates can be checked here: `cargo check -p dsh-desktop` and
`cargo test -p dsh-desktop update` exercise the update seam, including the
exact English and Chinese failure copy.
