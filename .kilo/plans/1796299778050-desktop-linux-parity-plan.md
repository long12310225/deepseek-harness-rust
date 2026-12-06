# Linux Desktop Feature Parity Plan

Status: implementation-ready for Linux P0/P1; remote market URL is an explicit
product question. Oracle is read-only: `/home/long/work/github/deepseek-harness`
at `841f76d3c51966375ebed9b25512ebce4ac02079`.

## Goal

Make the Linux desktop build behave like the oracle's desktop product for the
user-visible flows: first-run profile setup, workspace selection, sessions,
settings, plugin manager, official plugin catalog/installation, the plugin
market UI, file actions, and native desktop behavior. Add automated coverage for
every flow, including tests that drive the real Tauri app.

Then run this plan as a continuous implementation task until the parity matrix
has no unchecked Linux item and the repository gates pass.

## What is actually missing today (verified)

1. **The desktop runs a static/headless profile, not a web product profile.**
   `~/.dsh/profiles/` contains only `headless/`, whose `package.json` bundles
   `@deepseek-ai/dsh-base` and `@deepseek-ai/dsh-headless`; there is no `web`
   profile. `crates/dsh-desktop/src/supervisor.rs` starts the sidecar only when
   `DSH_SIDECAR_ENTRY`/`DSH_PROFILE_DIR` are set
   (`dsh_plugin_bridge::start_from_env`). Without a bridge the host serves the
   vendored shell with base client modules only.
2. **The boot client-module set is reduced.** `vendor/dsh-frontend/dist/
   client-modules.json` has 30 rows and no `dsh-client-ui-plugin-manager`,
   `dsh-client-ui-plugin-market`, directory-picker, file-actions, or updates
   modules. The plugin-manager host RPC exists, but its client UI is not loaded.
3. **`directoryPicker` is absent from the host gateway.** The oracle's
   `directoryPickerController` exposes `pick`, `list`, `createDirectory`
   (`packages/extensions/cordis-host-runner/src/api-catalog.ts:1331`). The Rust
   dispatcher (`crates/dsh-web/src/rpc.rs`) has no such namespace. The client's
   Choose Workspace path calls `uiWorkspace.pickDirectory()` → remote
   `directoryPicker/pick`; the rejected RPC is why the button appears dead.
   Native chooser behavior is already specified by the oracle
   (`packages/host/directory-picker-native/src/native-picker.ts`: Zenity, KDialog
   fallback, macOS JXA, Windows IFileOpenDialog).
4. **Session/workspace creation is incomplete.** `session/create` returns
   `gateway/invocation-unavailable`; the workspace controller remotes that start
   and archive sessions are not composed. After Choose Workspace returns a path,
   the next call will still fail.
5. **Desktop preload APIs are nearly absent.** `desktop/src-tauri/src/shell.rs`
   injects only the Linux keyboard stub (D-100) and platform/fullscreen/metrics.
   The oracle preload exposes `dshDesktop` (keyboard/shortcuts storage,
   fileActions, fileDrag, deviceInfo, updates, browser), host paths, onboarding,
   platform, locale, and the boot handshake. Host commands exist in
   `desktop/src-tauri/src/commands.rs`, but there is no JS bridge and the
   capability/remote-IPC story is untested for the ephemeral loopback origin.
6. **The official plugin catalog is ported; the remote market is not seeded.**
   `dsh-plugin-manager::official` lists official bundles, but the remote market
   service has no configured indexes by default. The oracle's plugin-market
   bundle adds a Discover tab for **user-configured** indexes; it does not ship
   a hardcoded official index URL. The immutable official catalog is the
   official bundle list, not a market URL.
7. **No desktop-level test harness.** The 15 Playwright specs exercise the web
   host, not the Tauri webview. There is no WebKitWebDriver/tauri-driver run,
   and no fake native chooser for deterministic desktop tests.

## Product decisions

- **Official market meaning.** Treat the built-in official bundle catalog
  (plugin manager) as the official marketplace for P0/P1. Keep the Discover tab
  and index-source settings for remote markets. Do not invent an index URL; seed
  one only if product/owner supplies it. (Open question, see end.)
- **Desktop boot ownership.** The desktop app owns profile selection and
  bootstrap. A developer override may set `DSH_SIDECAR_ENTRY`/`DSH_PROFILE_DIR`,
  but the default must create/upgrade a `web` profile and start the bridge.
- **Native operations live in the host where possible.** Directory pick, file
  save/open, clipboard, notifications, and host paths are host RPCs so web and
  desktop share behavior. Tauri IPC is reserved for shell-only behavior
  (window/tray/menus/deep links/updater/drag-out) and must be transport-tested.
- **Linux first.** Implement and validate Linux end to end. Windows/macOS keep
  their documented native-bridge deferrals until their own platform gates run.
- **Tests are part of each unit.** No unit is done without a focused test and an
  e2e path where user-visible.

## Phase 0 - Baseline, diagnostics, and desktop test harness

- [ ] Reproduce with an isolated `DSH_HOME`: record whether the bridge starts,
      which profile it uses, how many client modules are served, and the exact
      RPC error behind Choose Workspace. Add a debug status surface/CLI that
      reports profile path, sidecar entry, client-module count, and missing
      host namespaces.
- [ ] Add a parity audit script under `compat/` that reads the oracle's
      `api-catalog.ts` and client `api-catalog.ts` and compares required unary
      endpoints against the Rust dispatcher's `MethodSpec`s. Check the generated
      matrix into the repo or print it in a test.
- [ ] Add Linux desktop e2e infrastructure:
      - `tauri-driver` + `WebKitWebDriver` + `xvfb-run` (install/document as a
        dev prerequisite).
      - Launch the debug app or AppImage with a temporary `DSH_HOME`, a fixture
        web profile, the mock LLM, and a fake native chooser.
      - A PATH shim for `zenity`/`kdialog` that returns a temp directory (or a
        test-only env seam in the native picker).
      - WebDriver helpers for clicking, waiting on the webview, and reading the
        DOM/console.
- [ ] Add the first desktop smoke test: shell mounts, no "Failed to load
      plugins", choose-workspace click is visible, New Session is usable.

Validation: `fmt`, `clippy`, workspace tests, Playwright 15+, new desktop smoke.

## Phase 1 - Self-hosting web profile and full boot

- [ ] Create a shipped `web` profile template (manifest + patch layers) with
      `@deepseek-ai/dsh-web-app` and the official base bundle set. Decide where
      the template lives (embedded resources vs `dsh-plugin-bridge` assets).
- [ ] Add a profile bootstrap/upgrade path in `dsh-host`/`dsh-desktop`:
      create `$DSH_HOME/profiles/web` when absent (or when `headless` is the
      only profile and the user launches the desktop), install missing official
      bundles through the sidecar's package-manager path, write the manifest
      bundle list, and surface a recovery dialog on failure.
- [ ] Make the desktop start the bridge by default (locate the bundled sidecar
      entry and Node), with `DSH_SIDECAR_ENTRY`/`DSH_PROFILE_DIR` as overrides.
      If the sidecar cannot start, show a product-level recovery state instead
      of a half-working shell.
- [ ] Serve client-module rows from the bridge/profile (not just the vendor
      fallback) and verify the full row set for the web app, plugin manager,
      file actions, directory pickers, settings, and market once installed.
- [ ] Add tests:
      - Clean temporary home → desktop host boots a `web` profile, bridge ready,
        expected client-module rows, no boot failure.
      - Missing Node/pnpm/sidecar → actionable recovery state, no silent shell.
      - Existing headless-only home → migration does not delete user data.

Validation: desktop smoke plus a host integration test; full gates.

## Phase 2 - Workspace, session, and file flows

- [ ] Implement the `directoryPicker` gateway namespace with the oracle's
      contracts:
      `pick` (native chooser, cancel → null), `list` (absolute-only listing,
      ancestry, truncation, `directory-unreadable`), `createDirectory`
      (`directory-exists`, `directory-create-failed`, single path segment).
      Reuse the platform picker logic currently in
      `crates/dsh-desktop/src/native/directory_picker.rs`; move it to a shared
      lower crate or implement it behind a host-injected source so `dsh-web`
      does not depend on `dsh-desktop`.
- [ ] Implement the workspace/session controller remotes needed by the mounted
      client modules: start/session-create with a workspace path, rename,
      archive/unarchive, list/history, follow/state, and the workspace-open
      path. Replace the current `session/create` refusal with a real
      `LiveSessions`/host session creation path.
- [ ] Implement file actions needed by the UI: save/download to a chosen path,
      read/attach a file (bounded), clipboard image/text, host path resolution
      for dropped files, and drag/drop intake. Wire browser fallbacks for web.
- [ ] Tests:
      - Unit: directory pick/list/create errors, cancellation, symlink/realpath,
        Windows path edge cases (where already platform-tested).
      - Playwright: click Choose Workspace, fake picker returns a temp dir,
        workspace and session appear; send a mock-LLM prompt; rename/archive;
        save a download; drop a file.
      - Desktop: same choose-workspace flow in the real webview with the fake
        chooser.

Validation: workspace/session e2e is green in web and desktop.

## Phase 3 - Plugin manager and official catalog

- [ ] Ensure the plugin-manager client UI is served and appears in the product
      (from the `web` profile bundle set). Verify its menu entry/settings entry.
- [ ] Complete/verify host APIs used by that UI: list bundles, versions, update,
      enable/disable, remove, detail, inspect, registries, install wait/cancel,
      and the official catalog meta/protected rules.
- [ ] Bootstrap/enable the official optional bundles that the Linux product
      needs (at minimum plugin manager/market UI, file actions, settings,
      directory pickers, updates; keep optional/experimental semantics).
- [ ] Test install/run lifecycle with a local fixture registry/index:
      install a bundle with a tool + client module, confirm the tool works and
      the UI mounts after reload, disable/enable, update, uninstall, and confirm
      the manifest/patch layers are restored on failure.
- [ ] Add a test that the official catalog rows render with localized title/
      description/icon and that the plugin manager page is reachable from a
      clean profile.

Validation: plugin-manager e2e + sidecar/bridge tests.

## Phase 4 - Plugin market (Discover) and official/remote indexes

- [ ] Mount the plugin-market bundle and Discover tab in the default Linux
      product profile; expose the index-source settings UI.
- [ ] Verify market flows against a fixture index served locally: list/search,
      versions, detail, install target, compatibility, updates, cache refresh,
      invalid/unreachable sources, duplicate URL validation.
- [ ] Install one plugin from a local registry and one official bundle through
      the market; verify the installed plugin's UI/tool after reload.
- [ ] Resolve the official index question: if an official URL exists, add it as
      a seeded source; otherwise document that indexes are user-configured and
      the official catalog remains the built-in marketplace.

Validation: market Playwright/desktop e2e with a fixture index; real npm install
smoke where network is available.

## Phase 5 - Desktop native API parity (Linux)

- [ ] Inventory the oracle preload API and map each member to a host RPC or a
      Tauri command: `dshDesktop.keyboard`/`shortcuts` (storage + subscribe),
      `fileActions`, `fileDrag`, `deviceInfo`, `browser`, `updates`,
      `protocolVersion`, host paths, onboarding, platform, locale, boot.
- [ ] Implement Linux host-side operations first: directory picker (done in
      phase 2), save/open path, clipboard, notifications, open external.
- [ ] Implement shell-only operations: window minimize/maximize/close/fullscreen,
      app menu accelerators, tray, deep links/single instance, updater checks,
      and file drag-out where tractable. Test the loopback-origin Tauri IPC
      capability; if dynamic ports cannot be allowlisted, use a token-authenticated
      bridge or fixed-origin strategy.
- [ ] Add native unit tests for the command layer and desktop e2e for window
      controls, menu shortcuts, drag/drop, notifications, and deep links.
- [ ] Keep macOS/Windows native keyboard/drag/installer behavior explicitly
      gated until platform runs exist; do not silently disable their native
      paths.

Validation: Linux desktop e2e + manual smoke on the user's display.

## Phase 6 - Full parity matrix and release readiness

- [ ] Generate and check in the parity matrix (host endpoints, client modules,
      desktop preload members, bundles/plugins, tools) with status and evidence.
- [ ] Implement remaining client-required unary/stream endpoints in priority
      order (settings/model catalog, credentials, read-aloud, sessions,
      workspace, files, plugin manager/market already covered).
- [ ] Add e2e cases for every user-facing row; coverage must include first run,
      choose workspace, new session/prompt, settings, plugins install/enable,
      market search/install, files, updates, and recovery/error states.
- [ ] Run all gates, desktop packaging/install, and a clean-machine smoke;
      update `PORT_MAP.md`, `REPORT.md`, `HANDOFF.md`, `DECISIONS.md`.

## Test strategy

- **Rust unit/contract:** gateway argument specs and errors, directory picker
  platform adapters, session/workspace RPCs, plugin manager/market, sidecar
  protocol; mirror oracle specs and error codes.
- **Playwright (web host):** real Rust host + mock LLM + fixture market/registry;
  desktop globals injected where needed; assert DOM/state, not just RPC.
- **Desktop e2e:** real Tauri build under xvfb/WebKitWebDriver with a temp home,
  fixture profile, fake chooser, and mock LLM. Drive actual clicks (Choose
  workspace, Plugins, install, settings) and assert the webview DOM and host
  state. Capture screenshots/logs on failure.
- **Fixtures:** local npm registry or fixture package manager; fixture market
  index; fake directory chooser; deterministic session/workspace paths.
- **Manual smoke:** run the built AppImage/deb on the user display for native
  dialogs/menus/tray that WebDriver cannot fully exercise.

## Continuous implementation task

Ordered queue for the continuous goal (one unit per loop, claim in PORT_MAP):

1. Phase 0 audit + desktop harness + Choose Workspace reproduction.
2. Phase 1 web profile/bootstrap/self-hosting desktop boot.
3. Phase 2 directoryPicker + session/workspace + file actions.
4. Phase 3 plugin-manager UI + official catalog + install lifecycle.
5. Phase 4 market bundle/index settings + market e2e.
6. Phase 5 preload/native API parity on Linux.
7. Phase 6 parity matrix sweep + remaining endpoints + release gates.

Per loop:
- Pick the first unchecked task; add/claim a `PORT_MAP.md` row.
- Derive behavior from the oracle; record decisions in `DECISIONS.md`.
- Implement with tests; run `cargo fmt`, clippy, workspace tests, sidecar tests
  when touched, Playwright, and desktop e2e when touched.
- Update `PORT_MAP.md`, `HANDOFF.md`, `REPORT.md`; never commit/push unless
  explicitly asked; never modify the oracle.
- Continue; pause only for credentials/signing, ambiguous product behavior (the
  official market URL), or an external toolchain/platform block.

## Validation commands

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --all-features -- -D warnings
RUST_TEST_THREADS=1 cargo test --workspace --offline
pnpm -C sidecar/plugin-host build && pnpm -C sidecar/plugin-host test
(cd tools/playwright && npm test)
(cd tools/playwright && npx playwright test)   # after local toolchain install
# app replay (mock LLM running; absolute DSH_CASE_BIN)
rust-anything app replay . --build "node compat/oracle/case-run.mjs"
# desktop e2e (to be added)
xvfb-run -a npm --prefix tests/desktop test
```

## Risks and open questions

- **Official market index URL.** The oracle has no built-in URL; the Discover
  tab is user-configured. Confirm whether "official market" means the official
  bundle catalog (recommended) or a specific DeepSeek index URL to seed.
- **Tauri IPC from the loopback origin.** Dynamic ports and capability ACLs may
  block direct command invocation. Spike this in Phase 0; fall back to host RPC
  for native operations and a token-authenticated shell bridge for window/tray.
- **Sidecar distribution.** Dev uses system Node 24/pnpm. Release should bundle a
  Node runtime or preflight clearly; decide before packaging.
- **Official bundle availability/network.** Installing the web app and optional
  bundles depends on the published `0.2.3-alpha.3` packages and the npm registry.
  Keep local fixtures for tests.
- **Client module reload after install.** Verify rows/reload behavior; the UI
  may need a page reload or a client-module refresh event.
- **Scope.** "Full oracle parity" is large. Linux user-visible flows are P0;
  cross-platform native installers/signing remain separate platform gates.
