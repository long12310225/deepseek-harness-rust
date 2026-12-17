<div align="center">

**English** · [简体中文](README.zh-CN.md) · [日本語](README.ja.md) · [한국어](README.ko.md) · [Русский](README.ru.md) · [Español](README.es.md) · [Français](README.fr.md) · [Deutsch](README.de.md) · [Português (Brasil)](README.pt-BR.md) · [Italiano](README.it.md)

</div>

<div align="center">

<img src="desktop/src-tauri/icons/icon.png" alt="DeepSeek Harness icon" width="128" height="128">

# DeepSeek Harness · Rust

**An agent harness rewritten in Rust — one host, three surfaces, byte-for-byte parity with the pinned upstream.**

原生 Rust 重写 · 桌面 / CLI / Web 三端一致 · 以只读 oracle 逐项对齐行为

[![CI](https://github.com/long12310225/deepseek-harness-rust/actions/workflows/ci.yml/badge.svg)](https://github.com/long12310225/deepseek-harness-rust/actions/workflows/ci.yml)
[![Rust](https://img.shields.io/badge/Rust-1.89%2B-000000?logo=rust&logoColor=white)](https://www.rust-lang.org/)
[![Tauri](https://img.shields.io/badge/Tauri-2-24C8DB?logo=tauri&logoColor=white)](https://tauri.app/)
[![License](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)

</div>

> DeepSeek Harness Rust is a direct port of [DeepSeek Harness](https://github.com/deepseek-ai/deepseek-harness) at commit
> `841f76d3c51966375ebed9b25512ebce4ac02079`. The upstream source is used read-only as the oracle for
> behavior, help texts, recorded cases, and packaging facts. This repository reimplements that surface as a
> native Rust workspace with a Tauri 2 desktop shell, a headless/SDK CLI, and a loopback web host.

---

## Why Rust

| | |
|---|---|
| **One binary, many profiles** | `dsh` runs as `headless`, `sdk`, `web`, or a plugin profile — no runtime to ship. |
| **Real concurrency** | Tokio-based session, tool, job, and subprocess scheduling across all cores. |
| **Memory safety at the seams** | The plugin sidecar, browser bridge, and IPC protocols stay behind typed boundaries. |
| **Linux desktop** | Tauri 2 Linux bundles (AppImage/deb) with a Rust harness host and web client. Windows/macOS packaging is intentionally not maintained; use the official upstream desktop apps there. |
| **Verified parity** | 211 recorded app cases, 497 session fixtures, 52 browser specs, and 15 desktop e2e suites. |

## Architecture

```mermaid
flowchart TB
    subgraph Clients
        Desktop["Tauri 2 desktop<br/>(vendored React client)"]
        CLI["dsh CLI<br/>headless · SDK · web"]
    end

    subgraph Host["Rust host"]
        HOST["dsh-host<br/>boot / sessions / SSE"]
        WEB["dsh-web<br/>Typert Remote + mux"]
        LOOP["dsh-agent-loop<br/>turns · tools · compaction"]
    end

    subgraph Core
        SESSION["dsh-session<br/>V0–V4 JSONL + migrations"]
        TOOLS["dsh-tools<br/>fs · shell · jobs · web · LSP"]
        GUARD["dsh-permissions<br/>+ dsh-sandbox"]
        LLM["dsh-llm<br/>DeepSeek · OpenAI-compatible"]
    end

    subgraph Extensions
        SIDECAR["plugin-host sidecar<br/>Cordis plugins"]
        MCP["dsh-mcp"]
        CONNECT["Feishu / WeCom connectors"]
    end

    Desktop -->|loopback| WEB
    CLI --> HOST
    Desktop --> HOST
    HOST --> LOOP
    WEB --> HOST
    LOOP --> SESSION
    LOOP --> TOOLS
    LOOP --> GUARD
    LOOP --> LLM
    LOOP --> SIDECAR
    LOOP --> MCP
    LOOP --> CONNECT
```

## Feature surface

| Area | What ships |
|---|---|
| **Agent loop** | Imports, turn/step log, assistant stream assembly, tool scheduling, cancellation, step limits, compaction pressure, and the `request/header` envelope writer. |
| **Sessions** | V4 physical JSONL with V0→V4 migrations, surface ops, `deriveMessages`, and a disposable SQLite/FTS5 query index. |
| **Tools** | `read`/`write`/`edit`/`apply_patch`/`glob`/`grep`, the `bash` family, web fetch/browser, skills, todo, goals, PTC scripting, subagents, and team tools. |
| **Safety** | Permission presets, approval prompts, sandbox providers, aggregated refusals, and exact upstream error envelopes. |
| **Models** | DeepSeek Messages wire format (text, tools, `dsh_*` extensions) and OpenAI-compatible Chat Completions with custom base URLs. |
| **Plugins** | Cordis plugin-host sidecar over JSON-RPC, plugin market/install lifecycle, and the plugin bridge. |
| **Integrations** | MCP, LSP, Feishu/WeCom accounts, speech-to-text, read-aloud, forge providers (GitHub/GitLab), and worktrees. |
| **Desktop** | Native shortcuts, file drag/drop, directory picker, updater seam, deep links, and platform installers. |

## Quick start

**Prerequisites:** Rust 1.89+ (edition 2024), Node 24 for the sidecar and frontend, and the
[Tauri Linux dependencies](https://tauri.app/start/prerequisites/) when building the desktop app.

```sh
# npm packages
npm install -g dsh-cli-rust
npm install -g dsh-desktop-app-rust
dsh-desktop install
```

```sh
# Rust workspace and CLI
cargo build --workspace
cargo build -p dsh-cli --release        # target/release/dsh

# Plugin sidecar
pnpm -C sidecar/plugin-host build
pnpm -C sidecar/plugin-host test

# Desktop (debug bundle)
cargo tauri build --debug

# Desktop from Cargo (no bundler)
cargo run --bin dsh-desktop-app
```

```sh
# Interactive CLI
dsh

# Headless task
dsh --profile headless "summarize this repository"

# Loopback web host
dsh --profile web

# SDK profile (newline JSON-RPC)
dsh --profile sdk
```

The vendored client in `vendor/dsh-frontend` ships a prebuilt `dist`; rebuilding it requires the
upstream app entry and is documented as a known limitation in [`REPORT.md`](REPORT.md).

## Development

### Run the desktop app from Cargo

`dsh-desktop-app` is a normal Cargo binary target, so the quickest desktop loop
does not need the Tauri bundler:

```sh
# once, and again after sidecar changes
pnpm -C sidecar/plugin-host build

cargo build -p dsh-desktop-app
cargo run --bin dsh-desktop-app
# optional: give the dock a matching launcher while developing
pnpm dev:desktop-entry
```

On a headless Linux host, prefix the run with `xvfb-run -a`. The app uses `$DSH_HOME` (default `~/.dsh`). The first run bootstraps
`profiles/web`; sign in from the UI or place `.credentials.yaml` under that
home. Use an isolated home while developing:

```sh
DSH_HOME=/tmp/dsh-dev cargo run --bin dsh-desktop-app
```

To produce installers instead (artifacts under `target/debug/bundle/`):

```sh
cargo tauri build --debug
```

### Package the Linux deb and publish a release

```sh
# Build dist/release/deepseek-harness_<version>_amd64.deb + .sha256
pnpm package:deb

# Create/update the GitHub Release for the package.json version and upload the
# deb; PUSH_OCI=1 also publishes the deb as a GHCR OCI artifact.
PUSH_OCI=1 pnpm release:github
```

The deb carries the plugin sidecar under
`/usr/lib/DeepSeek Harness/sidecar/plugin-host`; Node.js 24 is recommended for
it. The tag is `v<version>` and the release is created against `main`, so merge
the version bump before publishing.

### Run the CLI, web, and SDK surfaces

```sh
cargo run -p dsh-cli --bin dsh -- --profile headless "summarize this repository"
cargo run -p dsh-cli --bin dsh -- --profile web
cargo run -p dsh-cli --bin dsh -- --profile sdk
```

The release binary is `target/release/dsh` after
`cargo build -p dsh-cli --release`.

### Test commands

The release gate runs every layer (Rust, CLI, web, desktop, sidecar, packaging)
and prints one JSON summary:

```sh
pnpm test            # or: npm test
pnpm test:quick      # skip clippy, cargo-deny, cargo-audit
pnpm test:rust       # one layer at a time
pnpm test:cli
pnpm test:web
pnpm test:desktop
```

See [`tests/README.md`](tests/README.md) for the coverage matrix, desktop
prerequisites, and the `--only`, `--strict`, and `--list` runner options.

```sh
# Rust workspace directly
cargo test --workspace --all-targets --no-fail-fast

# Sidecar directly
pnpm -C sidecar/plugin-host build
pnpm -C sidecar/plugin-host test
```

`cargo nextest run --workspace` is used automatically when `cargo-nextest` is
installed; `cargo test` is the fallback. The gate caps `RUST_TEST_THREADS` so
process-spawning suites stay inside their timeouts.

### Desktop end-to-end

The desktop suites drive the real WebKit webview through `tauri-driver` under
Xvfb. The full preparation notes and per-suite requirements are in
[`tests/desktop/README.md`](tests/desktop/README.md).

```sh
sudo apt-get install -y xvfb webkitgtk-webdriver
cargo install tauri-driver --locked
cargo build -p dsh-desktop-app

# Static shell smoke (no prepared profile needed)
xvfb-run -a node tests/desktop/smoke.mjs

# Prepared web profile (terminal, workspace, files, bridge, market, ...)
DSH_DESKTOP_BRIDGE_HOME="$HOME/.dsh" \
  xvfb-run -a node tests/desktop/terminal.mjs

# New-Session regression/UAT (workspace -> first Session -> New session)
DSH_DESKTOP_BRIDGE_HOME="$HOME/.dsh" \
  xvfb-run -a node tests/desktop/session.mjs
```

`DSH_DESKTOP_BRIDGE_HOME` is only an e2e input: it points at a prepared home
whose `profiles/web` the harness symlinks into its temporary `DSH_HOME`. It is
not the app's runtime home.

### App replay

The replay corpus needs the mock LLM on port 8000 and a `rust-anything`
installation:

```sh
# terminal 1
node tools/mock-llm/serve.mjs

# terminal 2
cargo build -p dsh-cli --bin dsh
DSH_CASE_BIN='["target/debug/dsh"]' \
  rust-anything app replay . --build "node compat/oracle/case-run.mjs"
```

`DSH_CASE_BIN` is a JSON array of binary paths; the report is written to
`rust/app-cases/replay-report.md`.

### Environment variables

| Variable | Purpose |
|---|---|
| `DSH_HOME` | Harness home containing `profiles/`, sessions, settings, and credentials (default `~/.dsh`). |
| `DSH_BOOTSTRAP_INSTALL=0` | Skip the first-run profile bootstrap when the profile is already prepared. |
| `DSH_NODE` / `DSH_SIDECAR_NODE` | Node executable for the desktop sidecar and e2e helpers. |
| `DSH_MCP_CONFIG` | JSON file of MCP servers used by the Rust CLI surface. |
| `DSH_LSP_CONFIG` | JSON file of LSP servers used by the Rust CLI surface. |
| `DSH_SPILL_MAX_INLINE_TOKENS` / `DSH_SPILL_ROOT` | Enable tool-result spill and choose its storage root. |
| `DSH_DESKTOP_BRIDGE_HOME` | Prepared home for desktop e2e only. |
| `DSH_DESKTOP_BIN`, `DSH_TAURI_DRIVER`, `DSH_WEBKIT_DRIVER` | Override the e2e app/driver binaries. |

### Installed plugins

The plugin manager writes installed bundles into
`$DSH_HOME/profiles/web/package.json` under `dsh.profile.bundles`. A newly
enabled client plugin triggers the sidecar reload and the desktop page reload
(`/api/boot-revision`), so its tabs, menus, and composer controls should appear
without quitting the app. A plugin whose own manifest ships an MCP bridge
`disabled: true` (for example Windows-MCP on a Linux host) stays inert until its
dependency is installed and the plugin's setting or per-session toggle is
enabled; that is plugin behavior, not a missing host mount.

## Workspace layout

| Path | Contents |
|---|---|
| `crates/` | 67 Rust crates: host, CLI, sessions, tools, LLM adapters, plugins, connectors, desktop, and web. |
| `desktop/` | Tauri 2 application, platform configuration, capabilities, and installers. |
| `sidecar/plugin-host/` | Node + Cordis plugin host with its dist output and tests. |
| `vendor/dsh-frontend/` | Pinned React web client served by the web and desktop hosts. |
| `compat/` | Recorded fixtures, parity matrix, and oracle scripts. |
| `tests/` | Playwright browser specs and desktop end-to-end suites. |
| `rust/app-cases/` | Recorded `rust-anything` replay corpus. |
| `scripts/`, `tools/` | Install, release verification, mock LLM, and browser-host helpers. |

## Quality gates

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo nextest run --workspace
cargo deny check
cargo audit
npx playwright test
rust-anything app replay . --build "target/release/dsh"
```

| Gate | Current result |
|---|---|
| Workspace check + clippy | pass |
| Rust tests | pass (process-spawn retries + capped test threads) |
| Playwright parity suite | 52 specs pass |
| `rust-anything app` replay | 211 / 211 cases |
| Desktop debug bundle | AppImage + deb build |
| Forge adapters, connectors, voice, documents | ported and wired |

## Documentation

| Document | Purpose |
|---|---|
| [`HANDOFF.md`](HANDOFF.md) | Current wave state, environment notes, and next actions. |
| [`PORT_MAP.md`](PORT_MAP.md) | Unit-by-unit port status and evidence. |
| [`DECISIONS.md`](DECISIONS.md) | Every explicit deviation from the oracle. |
| [`REPORT.md`](REPORT.md) | Parity summary, verification evidence, and deferred work. |
| [`tests/README.md`](tests/README.md) | One-click release gate, coverage matrix, and UAT scenarios. |
| [`RULES.md`](RULES.md) · [`GLOSSARY.md`](GLOSSARY.md) | Working rules and domain vocabulary. |
| [`NOTICE`](NOTICE) | Upstream attribution and licensing details. |

---

## Contact

<div align="center">

<img src="images/me.jpg" alt="Maintainer profile photo" width="160" />

**@long12310225** · maintainer

[GitHub](https://github.com/long12310225) · [Email](mailto:375102274@qq.com)

</div>

## License

Released under the [MIT License](LICENSE). This port is derived from MIT-licensed upstream
DeepSeek Harness; see [NOTICE](NOTICE) for the full attribution.
