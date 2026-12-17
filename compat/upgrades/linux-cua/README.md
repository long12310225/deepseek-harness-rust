# Linux Computer Use (`自动电脑操作`) implementation

## Status

- Native Linux helper: `sidecar/cua-linux/native/bin/linux-x64/dsh-cua-linux` (portable Python 3 helper, also copied for `linux-arm64`)
  - JSONL CUA native protocol: capabilities, app discovery, app/window listing, launch, activate/show, state tree, action schema/list/invoke/perform/setValue, mouse move/click/drag/scroll/toggle, type/paste/pressKey/sendKeyEvent, held input capture/release, permissions, cleanup
  - X11/XWayland via `libX11` + `libXtst` ctypes; screenshots via `XGetImage`/Pillow PNG; AT-SPI2 tree/actions via PyGObject; XDG desktop entry discovery
  - Pure Wayland (without XWayland) is not supported because Linux has no global input/window API; keep the official Wayland portal consent model out of scope for this helper.
- Provider package: `sidecar/cua-linux` (`@deepseek-ai/dsh-cua-linux`)
  - Reuses upstream `@deepseek-ai/dsh-cua`, `@deepseek-ai/dsh-computer-use`, attachment and approval services
  - Spawns the helper through the host subprocess service and implements the `NativeChannel` contract
- Profile integration: `sidecar/plugin-host/src/linux-cua.ts`
  - Runs before profile composition on Linux
  - Copies the local provider package into the profile node_modules, patches the CUA client provider map to recognize `@deepseek-ai/dsh-cua-linux`, enables `ui-cua` (`blockSystemInput: false`), and inserts the `cua-linux` provider into the `cua-runtime` group
  - Also removes Windows/macOS provider rows from the local profile patch; port targets Linux only
- Linux-only plugin hygiene: `ensureLinuxCuaProfile` removes the Windows-only `dsh-windows-mcp` bundle from web profiles, so models use the built-in `cua` tools instead of `windows_desktop`/Windows-MCP.
- Workspace symlink attachment: `WorkspaceStore::attach_session` compares canonical paths for both the registered workspace path and the Session cwd, so relocated/symlinked workspaces can create new Sessions without `workspace/invalid-path`.
- Rust profile migration: `crates/dsh-host/src/profile.rs` uses Linux CUA patch rows for migrated custom profiles and upgrades old profile official dependencies to `0.3.0-rc.2` while retaining the lockfile; `crates/dsh-desktop/src/supervisor.rs` performs that reconcile on desktop startup.
- Plugin manager compatibility: `pluginManager/listBundles` accepts the rc.2 `options` argument (including `options.names` filtering) so the rc.2 plugin page loads without the "无法读取全部插件" warning.
- Windows/macOS desktop packaging was removed from Tauri config, workflows, npm platform staging, and release verification; focus is Linux.

## Verification

- `tests/cua-linux.mjs` (Xvfb + Gtk test app): 21 assertions covering app lookup, authorization ID, window discovery, AT-SPI tree/actions, invoke, screenshot PNG, coordinate click, typeText, held input, scroll, drag, permission status
- `tests/desktop/cua.mjs`: verifies active `dsh-cua` + `dsh-cua-linux` plugin rows, `cuaAccess/systemStatus`, `systemInputConfiguration`, `applications`, `applicationIcons`, and the built-in `自动电脑操作` card in the plugin page
- `sidecar/plugin-host/src/linux-cua.test.ts`: verifies idempotent profile provisioning, client patch, and package copy
- `pnpm -C sidecar/plugin-host test` and `tests/run-all.mjs`

## Resume notes

The persistent task ledger is tracked as this document plus the test cases above. If a future profile ships a new CUA bundle layout, update `linux-cua.ts` patch insertion and the client provider map together, then rerun the helper and desktop CUA tests.
