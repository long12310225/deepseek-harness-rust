# Test and UAT guide

One release gate covers the Rust host, the CLI, the web client, the Tauri
desktop webview, the plugin sidecar, and the packaging files. It is intended to
run before publishing a build.

```sh
# everything (Node >= 24 recommended; auto-detects the desktop sidecar Node)
pnpm test          # or: npm test

# focused groups
pnpm test:rust     # fmt, check, clippy, all Rust tests, deny, audit
pnpm test:sidecar  # pnpm build/test in sidecar/plugin-host
pnpm test:cli      # dsh binary UAT, web host, ACP handshake, config dumps, real pnpm plugin installs
pnpm test:web      # dsh-e2e-host + every Playwright spec
pnpm test:desktop  # Tauri app + every WebKit WebDriver suite
pnpm test:npm      # npm package staging, CLI shim, and desktop installer
pnpm test:quick    # skips clippy, cargo-deny, cargo-audit
```

Direct runner control:

```sh
node tests/run-all.mjs --list
node tests/run-all.mjs --only rust,cli,web
node tests/run-all.mjs --strict       # a missing prerequisite fails the gate
node tests/run-all.mjs --fail-fast
DSH_FULL_NETWORK=1 node tests/run-all.mjs        # adds desktop/official.mjs
DSH_FULL_FRONTEND_BUILD=1 node tests/run-all.mjs  # rebuilds the vendored client
```

The runner prints every command, continues after a failure (unless
`--fail-fast`), removes its per-phase temporary directories, and exits `1` when
any phase failed.

## Coverage matrix

| Layer | Gate | What is actually exercised |
|---|---|---|
| Rust interfaces | `cargo test --workspace` (or nextest) | Every crate's unit and integration tests: session JSONL/migrations, Remote dispatch, tools, LLM adapters, permissions/sandbox, MCP/LSP, plugins, connectors, desktop supervisor, web server/SSE, and error-code templates. |
| Rust quality | fmt, clippy, deny, audit | Formatting, lints, license/bans/sources and the advisory database. Online advisory fetch falls back to the cached database when the network is unavailable. |
| Plugin sidecar | `pnpm -C sidecar/plugin-host test` | 32 Node tests: boot graph, tool/command/event/client-module registration, hot reload, host services, platform gating, and required `dsh.pluginDependencies` bundle mounting. |
| Plugin install and use | `crates/dsh-plugin-bridge/tests/install_lifecycle.rs` | Installs a local bundle, reloads it, sees its tool, **calls `fixture_bundle_hello`**, toggles it, and uninstalls it. |
| CLI functional | `tests/cli/uat.mjs` | Version/help/profile errors, reserved desktop profile, unsupported boot boundary, plugin forwarding, and the SDK stdio handshake: not-initialized refusal, unknown method, initialize, wait, shutdown, exit code, clean stdout. |
| Plugin dependencies | `sidecar/plugin-host/src/profile.test.ts` | An installed bundle declared in `dsh.pluginDependencies` is mounted automatically (for example memory → reference-session collector); a missing or non-bundle dependency is ignored. |
| Web functional | `tests/e2e/*.spec.ts` (52 specs) | Boot graph, launch token, settings/credentials, model catalog, market search/install, workspace/session lifecycle, files, uploads, terminal, schedules, goals, skills, commands, approvals, event mux, and every Remote argument/error path. |
| Web UAT | `tests/e2e/uat.spec.ts` | Installs a market plugin from the fixture registry, verifies it is active in the loader, then creates a Session, runs a real mock-model turn, streams the assistant reply, and checks settings/model catalog still work. |
| Desktop functional | `tests/desktop/*.mjs` (16 suites) | Real WebKit webview: native directory picker, shell boot/bridge inventory, workspace and **new Session creation**, restart persistence, file preview, drag/drop upload, settings, updates, permission switching, plugin HTTP routes (memory + computer control) with a 91-cookie jar that must trim to 17, terminal I/O, and market install through the UI. |
| Model picker | `tests/e2e/onboarding.spec.ts`, `tests/desktop/session.mjs` | Exactly two DeepSeek models, `deepseek-flash` default, unconfigured compatible route absent; the desktop host filters providers by account/API-key availability and persists a selected default. |
| Desktop UAT | `tests/desktop/session.mjs`, `tests/desktop/persistence.mjs`, `tests/desktop/market.mjs` | Creates the first workspace Session, creates/renames/projects another Session, makes it non-blank, clicks **New session**, verifies a new blank Session opens without losing the workspace, restarts the app and restores the conversation from disk, and installs a plugin from the UI. |
| Packaging | `tests/packaging/validate.mjs`, `scripts/verify-release.sh`, `tests/npm/validate.mjs` | Tauri configs (all platforms), deep-link plist/desktop/NSIS entries, updater feed script, installer hooks, shell syntax, and npm staging/install behavior. |

## Desktop prerequisites

The desktop suites need Linux + Xvfb and a **prepared web profile**:

```sh
sudo apt-get install -y xvfb webkitgtk-webdriver
cargo install tauri-driver --locked
cargo build -p dsh-desktop-app

# The runner defaults to ~/.dsh when ~/.dsh/profiles/web/package.json exists.
DSH_DESKTOP_BRIDGE_HOME="$HOME/.dsh" \
DSH_DESKTOP_NODE="$HOME/.local/share/pnpm/bin/node" \
  node tests/run-all.mjs --only desktop
```

`DSH_DESKTOP_BRIDGE_HOME/profiles/web` is symlinked into a throwaway `DSH_HOME`
for each suite. It is never the app's runtime home. Suites pin
`DSH_DEFAULT_WORKSPACE` to their temp directory so the host's first-use
Documents Workspace is created without a native dialog. The market suite copies the
profile, pins the recorded pnpm `storeDir` from
`node_modules/.modules.yaml` into `pnpm-workspace.yaml`, and removes the
unrelated npm package `market` from its disposable copy.

## What "all pass" covers

The last full local run (Linux/Xvfb, prepared `~/.dsh`) passed all 30 phases:
Rust fmt/check/clippy/tests/deny/audit, sidecar build/tests, CLI build/UAT, web
host/e2e, desktop build + 16 suites, and packaging. The runner's JSON summary is
the authoritative result; a phase missing a prerequisite is reported as
`skipped` unless `--strict` is used.

## Troubleshooting

| Symptom | Fix |
|---|---|
| `dsh CLI UAT: ... is missing` | `cargo build -p dsh-cli --bin dsh`. |
| Desktop phase skipped for `profile` | Prepare `$HOME/.dsh/profiles/web` (run the product once with `DSH_BOOTSTRAP_INSTALL=1`) and set `DSH_DESKTOP_BRIDGE_HOME`. |
| Desktop sidecar needs Node 24 | Set `DSH_DESKTOP_NODE` to a Node 24+ binary. |
| `ERR_PNPM_UNEXPECTED_STORE` in the market suite | The suite pins `storeDir` in the copied `pnpm-workspace.yaml`; keep the prepared profile's `node_modules/.modules.yaml` intact. |
| `cargo deny` / `cargo audit` cannot fetch | The runner retries with `--offline` / `--no-fetch` using the cached database. |
| A parallel Rust flake | The runner caps `RUST_TEST_THREADS` at 4; rerun a single binary with `--test-threads=1` if a host is heavily loaded. |
| History disappears after a restart | `session/list` must accept the client's reserved `_request` argument and emit `sessionListMetadata.lastPromptAt`; `tests/desktop/persistence.mjs` asserts both. |
| Plugin panel says the host is unreachable (HTTP 431 / "string did not match") | Each launch minted a port-scoped `dsh-auth-*` cookie; old ones accumulated past the sidecar's 16 KiB header limit. The host now ports the oracle's trim (keep 16, expire the rest) and strips cookies from plugin-route forwarding. `tests/desktop/plugins.mjs` seeds 91 cookies and requires at most 17 plus 200 from both plugin routes. |
| Windows-MCP has no tools | Install the `uv` dependency from **Settings → Desktop control → Dependencies** and restart. On Linux the Windows-only bridge cannot register tools even though its host routes answer. |
