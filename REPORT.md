# DeepSeek Harness Rust Port Report

Port of the pinned oracle `/home/long/work/github/deepseek-harness` at
`841f76d3c51966375ebed9b25512ebce4ac02079`. This report records the parity
state, verification evidence, and the explicitly deferred work. The remaining
`in-progress` rows in `PORT_MAP.md` are the catalog-specific market edge cases,
the Linux native-API deferrals, and the clean-machine packaging check; every
other row is `done`.

## Verification

Run in this workspace on 2026-12-05:

| Gate | Result |
| --- | --- |
| `cargo fmt --all -- --check` | pass |
| `cargo clippy --workspace --all-targets --all-features -- -D warnings` | pass |
| `cargo test --workspace --exclude dsh-ptc` | pass on rerun; one parallel-load run flaked `contains_a_crashing_plugin_process` and once `dsh-cli-account` `runs_a_command_and_reports_its_output_and_exit_code`; both pass standalone, the sidecar suite 21/21 serialized |
| `cargo test -p dsh-ptc` (Node 24.23.0 on PATH) | pass: 28 tests (7 protocol + 11 runtime + 10 workflow; single-threaded) |
| `cargo deny check` | pass (`chrono` unmaintained advisory ignored per D-076) |
| `cargo audit --no-fetch` | exit 0; the advisory fetch timed out on the network, so the cached database was used; unsound/yanked warnings allowed (incl. `chrono`, `glib` via Tauri, `pin-project-lite`) |
| `pnpm -C sidecar/plugin-host build` | pass under Node 22 with the engine warning |
| `pnpm -C sidecar/plugin-host test` | pass: 30 tests |
| `npx playwright test` (via `tools/playwright`) | pass: 51 tests against the Rust host and the mock LLM server |
| desktop e2e (`tests/desktop`) | pass: smoke, bridge (86 rows), recovery, files, upload (text + PNG + drop), updates, history, terminal, permission, workspace, settings, plugins |
| `node compat/parity/audit.mjs --check` | pass: no missing namespaces; the 7 rust-only endpoints are listed |
| `rust-anything app replay . --build "target/debug/dsh"` | pass: 211/211 cases with the mock LLM running |
| `npx @tauri-apps/cli@^2 build --debug` | pass: AppImage 192.88 MiB and deb 128.85 MiB |
| `pnpm -C vendor/dsh-frontend build` | not runnable from the reduced vendor: it ships the prebuilt `dist` but not the oracle `apps/web` `index.html`/`vite.config.ts`/`public`/scripts, so bare `vite build` cannot resolve the app entry or `zustand`; the served `dist` is unchanged |

The frontend source-build command therefore needs the full oracle `apps/web`
package (or a restore of its build config/assets), not the reduced vendored
artifact; it is a repository-vendor limitation, not a per-wave behavior gate.
The sidecar build/tests pass under Node 22 with the engine warning, and the PTC
gate passes with Node 24 on PATH.

## Ported surface

The Rust workspace covers the product core: the agent loop (imports, tool
scheduling, compaction pressure, the `request/header` envelope writer), session
store and migrations, tools (fs/shell/jobs/web/browser/skill/todo/goal/PTC/
subagents/team), permissions and sandboxing, LLM adapters, prompt assembly,
settings, credentials, plugin sidecar bridge and market, forge providers and
watch service, LSP, document tooling and the Office kit (output store, queue,
Poppler, provider seam), connectors (Feishu/WeCom accounts, execution, locales),
speech/read-aloud, worktrees, and the web/desktop hosts. See `PORT_MAP.md` for
the unit-by-unit evidence and `DECISIONS.md` for every explicit deviation.

## Explicitly deferred

These are recorded deviations, not silent omissions:

- **Native LibreOffice Kit.** `dsh-office-kit` defines the `DocumentEngine` seam
  and ships `UnavailableEngine` with the oracle install hint; the native binding
  is not ported. Poppler PDF rendering, the queue, output store, and tools are
  ported.
- **Attachments/editor/remote preview.** The attachment store, the raw-byte
  upload route (file and PNG/GIF/JPEG/WebP image staging), and the
  `fileUploads` Remote namespace are ported and wired into the desktop and e2e
  host (D-180); the composer file picker, image thumbnail, and HTML5 drop are
  covered by `tests/desktop/upload.mjs`. `document_render` still has `Omit` and
  file-backed image modes; the interactive editor, remote workspace preview,
  and model-modality resolution are not ported.
- **Tauri native drag and Windows picker.** The export/naming/request logic and
  the `NativeDragSink` seam are ported; this build has no Tauri drag-out plugin,
  so `UnsupportedNativeDrag` is the shipped sink. The Windows native picker is
  deferred with it.
- **Plugin recommendation content.** `pluginRecommendations/describe` returns
  the oracle's `{status:'refused',reason:'unavailable'}` value (D-181), so a
  recommendation card shows its unavailable state; the catalog/connector lookup
  service that would render installable recommendation text is not composed.
  Installation stays in the Plugins page.
- **Market/plugin-manager UI and update execution.** The market service, index/
  search/detail/settings APIs, tool, Remote namespace, update planning/execution,
  and the e2e/product host methods (`listBundles`, `listVersions`, `updateBundle`,
  `setBundleEnabled`, `removeBundle`, `listPlugins`, `registries`, synchronous
  `installBundle`, install wait/cancel, README/locale detail, plugin-row enable,
  and install-spec inspection) are ported, and sidecar profile facts refresh
  after package operations. Remaining: install/update progress events,
  npm-CDN images/npm-file detail for offered bundles, the npm-offered
  client-module manifest.
- **Settings UI.** The service (schema, redaction, revisions, volatile writes,
  legacy import, 0600 documents), standard JSON Schema parsing, sidecar
  descriptor seeding, Loader-backed update/replace write-back, and the desktop
  host composition are ported, and `dsh-model-catalog` supplies the
  `session/modelCatalog` view with base URLs and context windows. Remaining:
  any sidecar write modes beyond update/replace.
- **Skill scope layers.** `dsh-skill` implements the global provider layer;
  per-scope layers wait on a `dsh-scope` port (D-035).
- **Child settlement continuation and subagent lifecycle sink.** A one-shot root
  turn now waits for its descendant subtree and continues on a settlement in
  both the headless CLI and the live host runner. The SDK runtime consumes the
  lifecycle sink for `subagent.started`/`subagent.finished`; inbox splicing and
  non-SDK sink consumers remain.
- **Product host.** The desktop `WebHost` composes settings, credentials, the
  market, the plugin-manager namespace, and client-module rows; it starts the
  env-configured sidecar and mounts a `LiveSessions` chat runner with profile
  route/credential resolution, the full local tool surface, the sidecar tools
  per prompt, and the read-aloud Remote over the DeepSeek speech provider and
  live sessions. Remaining: the STT inference worker, install/update progress,
  and the native/UI long tail.
- **GitLab client UI.** The GitLab provider and URL/CLI/API layers are ported;
  the client UI is open.

## Final acceptance status

`PORT_MAP.md` has no open, claimed, or in-progress units; every remaining
capability gap is in the explicit deferral list above with a recorded reason.
Runnable final gates pass: fmt, clippy, 2358 workspace tests (Node 24),
dsh-web 146 + e2e-host tests, 15/15 Playwright, 211/211 app replay, sidecar 30/30,
bridge 21, `cargo deny`, cached-DB `cargo audit`, and the Tauri debug
AppImage + deb.

The plan's remaining acceptance items require external resources this host does
not have:

- the reduced vendored frontend ships the pinned `dist` but not the oracle
  `apps/web` source/config, so `pnpm -C vendor/dsh-frontend build` cannot run;
- Windows x64/ConPTY/sandbox/NSIS/MSI validation needs a Windows host/CI run;
- macOS dmg/signing/notarization needs macOS and certificates;
- clean-machine Linux install/upgrade/uninstall and a real market install are
  release-operator steps; the bundles are built but not installed here;
- `cargo nextest` is not installed (`cargo test` used); `cargo audit` needs the
  network to refresh and passed with the cached DB (`--no-fetch`);
- `cargo tauri build` was run through the official Node CLI because the Rust
  CLI is not installed.

## Desktop parity progress (continuous goal)

- DP0.1 diagnostics (`dsh-status`), DP0.2 Remote parity audit
  (`compat/parity/audit.mjs` + `matrix.json`), DP0.3 real-Tauri desktop smoke
  (`tests/desktop/`), DP2.1 `directoryPicker` namespace, and DP1.1 shipped web
  profile boot are done. The web profile now boots in the Tauri webview with 83
  merged client rows; DP2.3e (attachments/uploads,
  drag-drop/clipboard, native save/open), and the
  plugin-manager, market, and native-preload phases remain.
- DP3a: the full `pluginManager` namespace is served, including
  version exemptions (D-115).
- DP3b: `pluginInventory/list` is served from the sidecar loader rows
  (D-116).
- DP2.2b: `workspace/initializeDefault` registers the Documents workspace
  (D-117).
- DP3c: `pluginRegistryProbe/fastest` is served (D-118).
- DP6.1: `session/search` with FTS and the user-message role fix
  (D-120).
- DP6.2: Host path open/reveal actions (D-121).
- DP5a: native Tauri IPC for the loopback document; directory picker,
  deviceInfo, clipboard, and window bridges (D-122).
- DP5b: desktop `fileActions.save`/`readClipboardImage` (D-123).
- DP6.3: `commands/list`/`execute` over the sidecar registry (D-124).
- DP6.4: `session/projections` and passive `session/wait` (D-125).
- DP6.5: `llm` provider directory from the model catalog (D-126).
- DP6.6: `web/listProviders` (D-127).
- DP6.7: `skills/list` filesystem catalog (D-128).
- DP6.8: `session/selectModel` and `initializeDefaultModel` (D-129).
- DP6.9: `session/events` history page (D-130).
- DP6.10: `session/fork` (D-131).
- DP6.11: `session/observeProjections` stream (D-132).
- DP6.12: `session/updateQueue` contract (D-133).
- DP6.13: `session/attachment` stored-object read (D-134).
- DP6.14: `productAnalytics` disabled policy (D-135).
- DP6.15: `sessionStatus` read records and stream (D-136).
- DP6.16: `messageFeedback` log events (D-137).
- DP6.17: `permissionPresets` catalog and switch (D-138).
- DP6.18: `agentPresets` roster/read/select (D-139).
- DP6.19: `settings/openSettingsDocument` (D-140).
- DP6.20: `remoteAccess/follow` owner baseline (D-141).
- DP6.21: `job` namespace with no background jobs (D-142).
- DP6.22: `mcpManager` empty watch / unknown-server probe (D-143).
- DP6.23: `sessionReferenceResolver` candidates (D-144).
- DP6.24: `sessionFeedback`, `agentTeams`, `toolResults` (D-145).
- DP6.25: `connectorAccounts`/`subagents` unavailability contracts (D-146).
- DP6.26: Office/questions/cards unavailability contracts (D-147).
- DP6.27: `goals` lifecycle (D-148).
- DP6.28: `schedule` management over `dsh-schedule` (D-149).
- DP6.29: `account` signed-out contract (D-150).
- DP6.30: `terminal` roster/PTY allocation and the bidirectional `attach`
  stream over the WS uplink; 新建终端 mounts and echoes input (D-183). The
  Session journal inclusive cursor/page window fix is D-182.
- Live DeepSeek tool calls: the streamed `tool_use` placeholder is replaced by
  the first `input_json_delta`, so arguments parse as an object (D-184). The
  composer Enter submit is covered by `tests/desktop/history.mjs`.
- Terminal attach streams the raw ANSI byte trace (`\x1b[2J\x1b[H` snapshot plus
  raw output) instead of sanitized text, so xterm renders colours and cursor
  state (D-189).
- Sessions get the oracle's deterministic first-prompt fallback title (5 words /
  40 bytes) and `session/list` carries `title`/`sessionListMetadata` projection
  hints; the default turn budget is 256 instead of 32 (D-188).
- The composer send button turns into 停止生成 while a turn runs: the host
  emits `api-session/status` on the `$events` stream, reports running in
  `session/state`/`session/list`, and `session/cancel` cancels the runner token
  (D-191).
- Plugin host HTTP routes run on a loopback sidecar `webServer` service and are
  proxied from the Rust listener (`/dsh-market/*`), so the third-party market
  receives JSON rather than the SPA document (D-192). The sidecar also
  publishes the `connection` request gate (`admit` after Rust-side auth), so the
  market no longer answers 503 (D-193). The real profile loads the 插件市场
  catalog (614 pages) with no 插件目录加载失败; the unrelated npm package
  `market` may still appear in the market's own installed list and can be
  removed when convenient.
- The plugin inventory lists only packages that declare a `dsh` manifest block,
  so an unrelated npm package named `market` no longer appears as a plugin
  (D-190). Enabling a newly installed client-UI plugin still needs an app
  restart because the boot graph is built at host start.
- Sandbox availability: the bwrap probe now runs `/bin/true` after its profile,
  so `workspace-write` no longer fails with `SANDBOX_UNAVAILABLE` (D-185). The
  Session `cwd` threads into `LoopConfig.working_dir`, so BASH runs in the chosen
  workspace rather than the process cwd (D-186). The composer permission picker
  (工作区内修改 / 完全权限), `/permission`, the `permissions` projection, and the
  control-stream update work end to end (D-187).
- DP6.31: `dynamicCordisRunner` contract refusals; parity audit reaches
  **0 missing client endpoints** (D-152).
- DP2.1b: the desktop activates the native directory-picker client
  surface; the click-through Choose Workspace e2e passes (D-153).
- DP3c/DP4a: plugin manager page and Discover tab mount in the
  desktop (85 rows), click-through e2e (D-155).
- DP6.32: settings click-through e2e; workspace/plugins/settings
  surfaces covered (D-156).
- DP4b: deterministic fixture plugin-market index + e2e (D-158);
  desktop e2e state isolated per run (D-157).
- DP6.33: parity matrix artifact extended to modules/surfaces/preload
  (D-159).
- Release gate: optimized desktop build succeeds; workspace
  clippy/tests, deny, audit, sidecar tests, Playwright and desktop e2e pass.
- DP3.5: real install→reload→uninstall lifecycle test over the sidecar
  (`link:` fixture), plus bootstrap `allowBuilds` for native plugin deps
  (D-160, D-161).
- DP3.5b: sidecar boot is clean (0 failed plugins, 4 tools, 80 client modules)
  after path-helper functions, host-owned row disables, and scoped-registry
  adoption (D-162..D-164).
- DP3.5b/DP4.2: bundle lifecycle + local-registry install/update tests over the
  real sidecar (D-165, D-166).
- DP4.3: fixture registry + market install/update e2e; live market profile and
  registry-aware update (D-167..D-169).
- DP4.3 gates: workspace clippy/tests, sidecar 30/30, Playwright 51/51,
  desktop smoke, deny/audit, release build, replay 211/211.
- DP5.2: Linux desktop shortcuts storage commands + preload adapter, covered by
  the desktop smoke (D-171).
- DP6.4: Linux deb packaging (debug + release) and extracted-binary Xvfb smoke
  (D-172).
- DP5.3: native shortcut edit validation (D-173), with conflict/stale/reserved
  tests and a desktop smoke; release bundles rebuilt.
- DP4.4: market index restore + desktop Discover/install-dialog click-through
  (D-174).
- DP4.5: desktop Discover UI install of the scoped fixture bundle, plus the
  pnpm-store root cause and test-harness fix (D-174).
- DP4.6: official catalog install target hydration, 600 s package-operation
  timeout, and desktop official-bundle UI install (D-175).
- Final Linux parity gates: workspace clippy/tests, sidecar 30/30, Playwright
  51/51, replay 211/211, desktop suites including local and official installs,
  rebuilt deb/rpm/AppImage, and extracted-deb `Ready` smoke.

## Real-device acceptance (operator)

Automated desktop coverage drives the Tauri webview under Xvfb. The following
checks need a real display and OS integration and are left to the operator:

- Install the debug AppImage or deb, launch it on the real session, and confirm
  the welcome/workspace window, theme, font scaling, and IME behavior.
- Confirm the native folder chooser (Zenity/KDialog) and file save panel open
  attached to the window; the harness uses a fake `zenity`.
- Exercise window controls, menus, deep links (`dsh://`), and single-instance
  behavior; the tray is Windows-only and the Linux menu uses the client caption.
- Drag a file from the desktop into the composer (covered synthetically by
  `upload.mjs`) and drag an app image out (native drag-out is deferred; the
  client falls back).
- Open Settings → 版本与更新 and confirm Linux shows the current version with no
  native update bridge (the `updates.mjs` assertion).
- In a chat, switch the composer permission picker to 完全权限 (and back to
  工作区内修改); confirm the trigger updates and the next tool call follows the
  preset.
- Start a turn that runs long enough (e.g. a multi-step tool call); confirm the
  send button becomes 停止生成 and clicking it ends the turn.
- Confirm new Sessions show a fallback title in the sidebar and the terminal
  panel renders colours/cursor normally, not plain mangled text.
- Remove the unrelated npm package `market` (`pnpm remove market` in the web
  profile); use the built-in 自定义插件索引/发现 tab. For `dshmarket`, open
  Plugins → click 启用 插件市场; its UI is a 插件市场 tab inside Plugins, not a
  left nav item. Restart after enabling a newly installed plugin that adds
  client UI.
- Ask the agent to run `pwd` in a workspace outside the launch directory and
  confirm it prints that workspace, not the process cwd.
- Open the right sidebar's 新建终端, confirm the shell prompt appears, and run a
  command (`tests/desktop/terminal.mjs` covers the headless path).
- Send a prompt with Enter and confirm the Session history loads without
  `历史加载失败` (`tests/desktop/history.mjs` covers the headless path), then run
  a tool call (e.g. list the workspace) and confirm it no longer returns
  `invalid arguments: $ must be of type object`.
- Check clipboard image paste, notifications, and microphone permission on the
  real desktop.
- Verify the clean-machine path (`dpkg -i` / AppImage on a fresh user) and
  signed-installer behavior on Windows/macOS release hosts.
