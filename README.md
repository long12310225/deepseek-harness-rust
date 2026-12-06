<div align="center">

**English** · [简体中文](README.zh-CN.md) · [日本語](README.ja.md) · [한국어](README.ko.md) · [Русский](README.ru.md) · [Español](README.es.md) · [Français](README.fr.md) · [Deutsch](README.de.md) · [Português (Brasil)](README.pt-BR.md) · [Italiano](README.it.md)

</div>

<div align="center">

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
| **Portable desktop** | Tauri 2 bundles for macOS, Linux (AppImage/deb), and Windows (NSIS/MSI) from one codebase. |
| **Verified parity** | 211 recorded app cases, 497 session fixtures, 51 browser specs, and desktop e2e gates. |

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
# Rust workspace and CLI
cargo build --workspace
cargo build -p dsh-cli --release        # target/release/dsh

# Plugin sidecar
pnpm -C sidecar/plugin-host build
pnpm -C sidecar/plugin-host test

# Desktop (debug bundle)
cargo tauri build --debug
```

```sh
# Headless task
dsh --profile headless "summarize this repository"

# Loopback web host
dsh --profile web

# SDK profile (newline JSON-RPC)
dsh --profile sdk
```

The vendored client in `vendor/dsh-frontend` ships a prebuilt `dist`; rebuilding it requires the
upstream app entry and is documented as a known limitation in [`REPORT.md`](REPORT.md).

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
| Rust tests | pass (see `REPORT.md` for the parallel-load flake notes) |
| Playwright parity suite | 51 specs pass |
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
