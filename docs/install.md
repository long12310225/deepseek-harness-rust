# Install

Three artifacts can be installed: the `dsh` command-line tool, the desktop
application, and the `dsh://` URL scheme registration that lets a link open the
application. Each section states what the repository configures and what a real
builder must still do.

## Command-line tool

Build it from the workspace:

```sh
cargo build -p dsh-cli --release        # target/release/dsh
```

`dsh` is one binary with profiles: `dsh --profile headless "task"`,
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

Windows: the per-user `PATH` entry belongs to the installer (W11.2). Until it
lands, add the directory holding `dsh.exe` to the user `PATH` yourself
(`setx PATH "%PATH%;C:\path\to\bin"` in a new shell) and reopen the terminal.
`scripts/install.sh` is POSIX shell and does not run there.

## Desktop application

Both platforms build with the Tauri 2 CLI, which this repository does not
vendor: `cargo tauri build` or `cargo tauri build --bundles <targets>`.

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
  System Settings → Privacy & Security before it opens. Developer ID signing,
  hardened-runtime entitlements, and notarization are W10.2.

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

### Updater feed

`bundle.createUpdaterArtifacts` is `false` in `desktop/src-tauri/tauri.conf.json`
so an unsigned build is reproducible. W10.2 owns the feed; packaging exposes:

- the flag itself, plus the `TAURI_SIGNING_PRIVATE_KEY` /
  `TAURI_SIGNING_PRIVATE_KEY_PASSWORD` inputs a signed build needs;
- the artifact names the feed keys on, which follow the bundle's product name,
  version, and architecture;
- the signature next to each updater artifact, and the macOS requirement that
  the application be signed before the updater can replace it.

The static feed document, its URL, and the public key in `plugins.updater` are
added by W10.2 together with the updater plugin; this repository does not
depend on that plugin yet, so the key would be inert.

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

Windows (W11.2): the installer writes the per-user registration

```
HKCU\Software\Classes\dsh
    (Default) = "URL:DeepSeek Harness Protocol"
    URL Protocol = ""
HKCU\Software\Classes\dsh\shell\open\command
    (Default) = "\"<install dir>\deepseek-harness.exe\" \"%1\""
```

and removes it on uninstall only while that command still names its own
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
dependency detection, and dmg creation. `cargo check` validates the bundle
configuration schema; a macOS and a Linux builder must produce the artifacts.
