# Desktop e2e (Linux)

Drives the real Tauri webview with `tauri-driver` + `WebKitWebDriver` under a
virtual X display. This is separate from the Playwright suite, which exercises
the web host in Chromium.

## Prerequisites

```sh
sudo apt-get install -y xvfb webkitgtk-webdriver
cargo install tauri-driver --locked
cargo build -p dsh-desktop-app
```

`tauri-driver` and `WebKitWebDriver` must be on `PATH` (override with
`DSH_TAURI_DRIVER` / `DSH_WEBKIT_DRIVER`); the app defaults to the newest of
`target/debug/dsh-desktop-app` (cargo) and `target/debug/deepseek-harness`
(the Tauri product), so a stale bundle cannot shadow a fresh debug build
(override with `DSH_DESKTOP_BIN`).

## Run

```sh
xvfb-run -a node tests/desktop/smoke.mjs
```

The harness starts one session per run with:

- a temporary `DSH_HOME`, `XDG_CONFIG_HOME`, and `XDG_DATA_HOME`;
- a `PATH` shim for `zenity` that returns a deterministic temporary workspace
  (override with `DSH_DESKTOP_WORKSPACE=/real/dir` when a suite needs a
  workspace outside the temp root; a `/tmp` workspace cannot be bind-mounted
  after the sandbox's `/tmp` tmpfs),
  so the native chooser never blocks on a real dialog;
- WebKit software rendering (`WEBKIT_DISABLE_DMABUF_RENDERER=1`,
  `LIBGL_ALWAYS_SOFTWARE=1`, `GDK_BACKEND=x11`) for headless X.

`smoke.mjs` asserts the product shell mounts, the desktop protocol marker is
present, the host served a non-empty client-module boot graph, no
"Failed to load plugins" panel appears, and the workspace / new-session
affordances exist. A failure writes `target/e2e/desktop/smoke-failure.png` and
prints the driver log.

## Scope

The native chooser dialog itself cannot be inspected through WebDriver; the
fake `zenity` shim proves the host-side flow returns a directory. Window/tray/
menu behaviors remain a manual-display smoke until the Phase 5 native units.

## Bridge smoke (real web profile)

`smoke.mjs` runs the static/auth shell. `bridge.mjs` boots the sidecar's web
profile and asserts the full client roster mounts.

Prepare a home once (the same files `dsh-host::profile` writes):

```sh
mkdir -p "$HOME/.dsh/profiles/web"
# package.json: dsh.profile.bundles = ["@deepseek-ai/dsh-base", "@deepseek-ai/dsh-web-app"]
# pnpm-workspace.yaml: nodeLinker: hoisted, autoInstallPeers: true
cd "$HOME/.dsh/profiles/web"
pnpm add --save-exact @deepseek-ai/dsh@0.3.0-rc.2 @deepseek-ai/dsh-shell-env@0.3.0-rc.2
```

Then:

```sh
DSH_DESKTOP_BRIDGE_HOME="$HOME/.dsh" \
DSH_DESKTOP_NODE="$HOME/.local/share/pnpm/bin/node" \
xvfb-run -a node tests/desktop/bridge.mjs
```

The run passes when the webview serves more than the 30 core rows (the exact
count depends on the installed 0.3.0-rc.2 profile bundles) and shows no
"Failed to load plugins" panel. Without `DSH_DESKTOP_BRIDGE_HOME` the script
prints `skipped` and exits 0.

## Native IPC

The webview loads the loopback document, so Tauri IPC is enabled explicitly:

- `tauri.conf.json` sets `app.withGlobalTauri` so `window.__TAURI__` exists.
- `capabilities/loopback.json` grants `core:default` and the app commands
  (`directory_pick`, `open_external`, `clipboard_read|write`, `device_info`,
  `window_state`, `app_quit`, …) to `http://127.0.0.1:*` on window `main`.
- `build.rs` declares the app commands through `AppManifest::commands`, which
  generates `allow-*` permissions; the ACL denies a remote document otherwise.

`smoke.mjs` asserts `__TAURI__`, `__DSH_DIRECTORY_PICKER__`, and a real
`dshDesktop.deviceInfo()` IPC result.

## Windows manual acceptance

The Windows bridge (`D-226`) has no WebDriver harness; exercise it on a desktop:

1. `cargo run --bin dsh-desktop-app`; the workspace mounts with no
   `Failed to load plugins` panel and `window.dshDesktop.keyboard` exists.
2. `Ctrl+,` opens Settings and `Ctrl+W` quits the app (Windows quits on close).
3. Bind a command to a plain letter or `F` key in Settings and confirm it
   fires; unbind it and confirm the key types normally.
4. Record a two-key chord (for example `F G`), save, and confirm it fires only
   while both keys are held.
5. Focus the composer, terminal, and an open dialog; confirm the client's
   editable/terminal/modal rules still decide whether a binding runs, with no
   double dispatch.
6. While the shortcut recorder is armed, keys are not intercepted (the capture
   UI sees the raw chord).
7. Close the window and confirm the process exits and the launching terminal
   returns (Windows quits on close, D-227).
8. Add a workspace with the native folder chooser (Tauri dialog plugin,
   parented `IFileOpenDialog`) and confirm its file tree loads; create a
   second workspace and confirm the path is the plain `C:\...` form.
9. Open Plugins and install or update a bundle; the sidecar's plugin manager
   resolves the generated `$DSH_HOME/.dsh-desktop/bin/pnpm` launcher, so no
   PATH `node`/`pnpm` is required (D-230).

The host discovers the portable Node/pnpm that the Harness installer drops under
`$DSH_HOME/dsh-runtimes/*/dependencies`; `DSH_SIDECAR_NODE`/`DSH_PNPM` still
override it. The desktop also writes a `pnpm` launcher under
`$DSH_HOME/.dsh-desktop/bin` and prepends it to the sidecar's PATH, because the
profile's own plugin-manager package invokes a bare `pnpm`. On a checkout where the sidecar dependencies are absent, run
`pnpm install` at the repository root once. On first run with a profile that
lacks the product bundles, the desktop installs
`@deepseek-ai/dsh`/`@deepseek-ai/dsh-shell-env` into `profiles/web` using that
runtime (this can take a few minutes); a failure degrades to the core shell
instead of the recovery page. The profile's raw session mirror lives under
`$DSH_HOME/sessions/rust`, separate from the official app's `.jsonl.zstd`
sessions; `authentication-token` stays disabled because the Rust host owns
authentication.


## Workspace click-through

`workspace.mjs` drives the real client's Choose Workspace flow against the
bridge profile:

```sh
DSH_DESKTOP_BRIDGE_HOME="$HOME/.dsh" DSH_DESKTOP_NODE="$HOME/.local/share/pnpm/bin/node" xvfb-run -a node tests/desktop/workspace.mjs
```

It asserts the merged roster (84 rows), that the native
`@deepseek-ai/dsh-client-ui-directory-picker-native` surface is served, clicks
the workspace affordance, and waits for the fake-Zenity workspace to appear with
a new session. Without `DSH_DESKTOP_BRIDGE_HOME` it prints `skipped`.

## Other click-through suites

- `files.mjs` drives the Session-scoped `workspaceFiles/*` contract the right
  sidebar consumes: lists the workspace, searches it, and reads a preview. It
  does not depend on the third-party sidebar's own session binding
  (`DSH_DESKTOP_BRIDGE_HOME` required).
- `upload.mjs` selects a text file and a PNG through the composer's file input,
  then drops a `File` through the document drop handler. All three take the
  browser's raw-byte route (`POST /api/session/uploadFileBinary`), reach the
  attachment store, and render as file cards / an image thumbnail
  (`DSH_DESKTOP_BRIDGE_HOME` required).
- `updates.mjs` opens Settings with `Ctrl+,` and asserts the 版本与更新 section
  shows the current version on Linux, where no native `dshDesktop.updates`
  bridge is composed (`DSH_DESKTOP_BRIDGE_HOME` required).
- `history.mjs` submits a prompt with a real Enter key action, asserts the
  Session event journal openings end at their requested inclusive cursor (no
  `历史加载失败`), and asserts the fallback title in `session/list`
  (`DSH_DESKTOP_BRIDGE_HOME` required).
- `terminal.mjs` opens 新建终端, mounts the lazy terminal bundle, waits for the
  shell prompt in the xterm rows, focuses the helper textarea, types
  `echo terminal-ok`, and sees the output. The attach stream is raw ANSI; the
  Playwright suite additionally asserts `\u001b[31m` in the output of a
  `printf` colour command (`DSH_DESKTOP_BRIDGE_HOME` required).
- `permission.mjs` opens the composer permission picker, chooses 完全权限,
  acknowledges the risk, and asserts the trigger updates through the control
  stream (`DSH_DESKTOP_BRIDGE_HOME` required).
- `session.mjs` is the new-Session regression/UAT suite: chooses the native
  workspace, resolves the workspace Remote, creates and renames a Session,
  checks its projections, refuses a conflicting `workspaceId`+`cwd`, makes the
  Session non-blank with `session/prompt`, clicks **New session**, and asserts a
  new blank Session opens while the workspace and composer stay mounted
  (`DSH_DESKTOP_BRIDGE_HOME` required).
- `persistence.mjs` creates a Session and writes a prompt in one app process,
  quits, then starts a second process seeded only from the first process's
  `sessions`/`workspaces.json`/settings. It asserts the conversation is restored
  automatically and that the list row matches the client's strict codec
  (`_request` argument, `sessionListMetadata.lastPromptAt`).
- `recovery.mjs` starts with a fatal `DSH_SIDECAR_ENTRY` and asserts the
  recovery document replaces the client shell. It needs no prepared profile.
- `plugins.mjs` opens the sidebar plugin manager and the Discover tab
  (`DSH_DESKTOP_BRIDGE_HOME` required).
- `market.mjs` starts the loopback fixture registry, copies the prepared
  profile, writes its scoped index into the harness settings document, opens
  Discover, and installs `@dsh-fixture/bundle@1.1.0` through the UI, asserting
  the dependency in the copied manifest. Needs the prepared bridge home and
  `target/debug/dsh-e2e-host`. The copy removes the unrelated npm package
  `market` and pins the prepared profile's recorded pnpm `storeDir` from
  `node_modules/.modules.yaml` into `pnpm-workspace.yaml`, so the install does
  not refuse with `ERR_PNPM_UNEXPECTED_STORE`.
- `official.mjs` opens Plugins, expands the official catalog, and installs the
  Claude Code subagent through the UI, asserting the dependency in a copied
  profile (network required for npm).
- `settings.mjs` opens the account menu → settings and asserts the page.
- `workspace.mjs` drives Choose Workspace (native chooser) into a new session.

## Plugin enablement

The Plugins page lists only packages whose manifest declares a `dsh` block; an
unrelated npm dependency is not enable-able. The installed `dshmarket` plugin adds
a 插件市场 tab inside the Plugins page (not a left nav item); click
启用 插件市场. Plugin host HTTP routes (`/dsh-market/*`) proxy through the
sidecar's loopback `webServer`; if the profile contains the unrelated npm
package `market`, remove it and restart before retesting the market. A newly enabled bundle that adds client UI is
picked up without an app restart: the desktop polls `/api/boot-revision` every
3 s and reloads the page when the sidecar's client-module graph changes. A
restart is only needed when editing the entry module of an already loaded
plugin, because Node ESM hot replacement is unavailable.

## Request deadlines

`support.mjs` bounds every driver request (2 s status probes, 10 s session
creation, 45 s WebDriver calls), kills the `tauri-driver` process group when
startup fails, and kills the run's app/sidecar by its unique `DSH_HOME` so a
failed session cannot leave `WebKitWebDriver`, the app, or the sidecar holding
a port or the single-instance lock. Each run sets
`DSH_DESKTOP_INSTANCE_SALT` to its temp root, so automation can run beside a
real app instance without forwarding its launch. No timeout changes a product assertion; a slow boot still uses the
per-test `waitUntil` deadlines.

## Per-run state

The bridge-enabled suites pass `profileFrom`, which creates a fresh temp
`DSH_HOME` and symlinks `profiles/web` to the prepared profile. Workspace,
attachment, schedule, and settings state therefore start empty on every run.
