<div align="center">

[English](README.md) · [简体中文](README.zh-CN.md) · [日本語](README.ja.md) · [한국어](README.ko.md) · [Русский](README.ru.md) · [Español](README.es.md) · [Français](README.fr.md) · **Deutsch** · [Português (Brasil)](README.pt-BR.md) · [Italiano](README.it.md)

</div>

<div align="center">

<img src="desktop/src-tauri/icons/icon.png" alt="DeepSeek Harness icon" width="128" height="128">

# DeepSeek Harness · Rust

**Ein in Rust neu geschriebener Agent-Harness — ein Host, drei Oberflächen, vollständige Parität zum gepinnten Upstream.**

Native Rust-Neuimplementierung · Desktop / CLI / Web konsistent · Verhalten gegen ein Read-only-Oracle verifiziert

[![CI](https://github.com/long12310225/deepseek-harness-rust/actions/workflows/ci.yml/badge.svg)](https://github.com/long12310225/deepseek-harness-rust/actions/workflows/ci.yml)
[![Rust](https://img.shields.io/badge/Rust-1.89%2B-000000?logo=rust&logoColor=white)](https://www.rust-lang.org/)
[![Tauri](https://img.shields.io/badge/Tauri-2-24C8DB?logo=tauri&logoColor=white)](https://tauri.app/)
[![License](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)

</div>

> DeepSeek Harness Rust ist ein direkter Port von
> [DeepSeek Harness](https://github.com/deepseek-ai/deepseek-harness) am Commit
> `841f76d3c51966375ebed9b25512ebce4ac02079`. Der Upstream-Quellcode dient ausschließlich als
> Read-only-Oracle für Verhalten, Hilfetexte, aufgezeichnete Fälle und Packaging-Fakten. Dieses Repository
> implementiert dieselbe Oberfläche als nativen Rust-Workspace mit Tauri-2-Desktop-Shell, Headless/SDK-CLI und
> Loopback-Web-Host neu.

---

## Warum Rust

| | |
|---|---|
| **Ein Binary, viele Profile** | `dsh` läuft als `headless`, `sdk`, `web` oder Plugin-Profil — ohne zusätzliche Runtime. |
| **Echte Parallelität** | Tokio-basierte Planung von Sessions, Tools, Jobs und Subprozessen nutzt alle Kerne. |
| **Speichersicherheit an den Grenzen** | Plugin-Sidecar, Browser-Bridge und IPC-Protokolle bleiben hinter typisierten Grenzen. |
| **Portabler Desktop** | Tauri-2-Bundles für macOS, Linux (AppImage/deb) und Windows (NSIS/MSI) aus einer Codebasis. |
| **Verifizierte Parität** | 211 aufgezeichnete App-Fälle, 497 Session-Fixtures, 51 Browser-Specs und Desktop-e2e-Gates. |

## Architektur

```mermaid
flowchart TB
    subgraph Clients["Clients"]
        Desktop["Tauri-2-Desktop<br/>(eingebetteter React-Client)"]
        CLI["dsh CLI<br/>headless · SDK · web"]
    end

    subgraph Host["Rust-Host"]
        HOST["dsh-host<br/>Boot / Sessions / SSE"]
        WEB["dsh-web<br/>Typert Remote + mux"]
        LOOP["dsh-agent-loop<br/>Turns · Tools · Kompaktierung"]
    end

    subgraph Core["Kern"]
        SESSION["dsh-session<br/>V0–V4 JSONL + Migrationen"]
        TOOLS["dsh-tools<br/>fs · shell · jobs · web · LSP"]
        GUARD["dsh-permissions<br/>+ dsh-sandbox"]
        LLM["dsh-llm<br/>DeepSeek · OpenAI-kompatibel"]
    end

    subgraph Extensions["Erweiterungen"]
        SIDECAR["plugin-host sidecar<br/>Cordis-Plugins"]
        MCP["dsh-mcp"]
        CONNECT["Feishu-/WeCom-Connectoren"]
    end

    Desktop -->|Loopback| WEB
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

## Funktionsumfang

| Bereich | Was enthalten ist |
|---|---|
| **Agent-Loop** | Imports, Turn-/Step-Log, Assemblierung des Assistant-Streams, Tool-Scheduling, Abbruch, Step-Limits, Kompaktierungsdruck und Schreiben des `request/header`-Envelopes. |
| **Sessions** | Physisches V4-JSONL mit V0→V4-Migrationen, Surface-Ops, `deriveMessages` und wegwerfbarer SQLite/FTS5-Query-Index. |
| **Tools** | `read`/`write`/`edit`/`apply_patch`/`glob`/`grep`, die `bash`-Familie, Web-Abruf/Browser, Skills, Todos, Goals, PTC-Scripting, Subagenten und Team-Tools. |
| **Sicherheit** | Permission-Presets, Approval-Prompts, Sandbox-Provider, aggregierte Ablehnungen und exakte Upstream-Fehler-Envelopes. |
| **Modelle** | DeepSeek-Messages-Wire-Format (Text, Tools, `dsh_*`-Erweiterungen) und OpenAI-kompatible Chat Completions mit eigener Base-URL. |
| **Plugins** | Cordis-Plugin-Host-Sidecar über JSON-RPC, Plugin-Market-/Installations-Lebenszyklus und Plugin-Bridge. |
| **Integrationen** | MCP, LSP, Feishu/WeCom-Konten, Speech-to-Text, Read-Aloud, Forge-Provider (GitHub/GitLab) und Worktrees. |
| **Desktop** | Native Shortcuts, Datei-Drag-and-Drop, Verzeichnisauswahl, Updater-Naht, Deep Links und Installer je Plattform. |

## Schnellstart

**Voraussetzungen:** Rust 1.89+ (Edition 2024), Node 24 für Sidecar und Frontend sowie die
[Tauri-Linux-Abhängigkeiten](https://tauri.app/start/prerequisites/) beim Bau der Desktop-App.

```sh
# npm-Installation
npm install -g dsh-cli-rust
npm install -g dsh-desktop-app-rust
dsh-desktop install
```

```sh
# Rust-Workspace und CLI
cargo build --workspace
cargo build -p dsh-cli --release        # target/release/dsh

# Plugin-Sidecar
pnpm -C sidecar/plugin-host build
pnpm -C sidecar/plugin-host test

# Desktop (Debug-Bundle)
cargo tauri build --debug

# Run from Cargo (no bundler)
cargo run --bin dsh-desktop-app
```

```sh
# Headless-Aufgabe
dsh --profile headless "summarize this repository"

# Loopback-Web-Host
dsh --profile web

# SDK-Profil (zeilenweises JSON-RPC)
dsh --profile sdk
```

Der eingebettete Client in `vendor/dsh-frontend` liefert ein vorgebautes `dist`; ein Neubau benötigt den
Upstream-App-Einstiegspunkt und ist als bekannte Einschränkung in [`REPORT.md`](REPORT.md) dokumentiert.

## Workspace-Struktur

| Pfad | Inhalt |
|---|---|
| `crates/` | 67 Rust-Crates: Host, CLI, Sessions, Tools, LLM-Adapter, Plugins, Connectoren, Desktop und Web. |
| `desktop/` | Tauri-2-App, Plattformkonfiguration, Capabilities und Installer. |
| `sidecar/plugin-host/` | Node + Cordis-Plugin-Host mit Dist-Ausgabe und Tests. |
| `vendor/dsh-frontend/` | Gepinnter React-Client, ausgeliefert vom Web- und Desktop-Host. |
| `compat/` | Aufgezeichnete Fixtures, Paritätsmatrix und Oracle-Skripte. |
| `tests/` | Playwright-Browser-Specs und Desktop-e2e-Suites. |
| `rust/app-cases/` | Aufgezeichneter `rust-anything`-Replay-Korpus. |
| `scripts/`, `tools/` | Installation, Release-Verifikation, Mock-LLM und Browser-Host-Helfer. |

## Qualitätsgates

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo nextest run --workspace
cargo deny check
cargo audit
npx playwright test
rust-anything app replay . --build "target/release/dsh"
```

| Gate | Aktuelles Ergebnis |
|---|---|
| Workspace-Check + clippy | besteht |
| Rust-Tests | bestehen (Hinweise zu Flakes unter paralleler Last in `REPORT.md`) |
| Playwright-Paritätssuite | 51 Specs bestehen |
| `rust-anything app`-Replay | 211 / 211 Fälle |
| Desktop-Debug-Bundle | AppImage + deb gebaut |
| Forge-Adapter, Connectoren, Sprache, Dokumente | portiert und verdrahtet |

## Dokumentation

| Dokument | Zweck |
|---|---|
| [`HANDOFF.md`](HANDOFF.md) | Aktueller Wave-Stand, Umgebungshinweise und nächste Schritte. |
| [`PORT_MAP.md`](PORT_MAP.md) | Port-Status je Einheit und Belege. |
| [`DECISIONS.md`](DECISIONS.md) | Jede explizite Abweichung vom Oracle. |
| [`REPORT.md`](REPORT.md) | Paritätsübersicht, Verifikationsbelege und zurückgestellte Arbeit. |
| [`RULES.md`](RULES.md) · [`GLOSSARY.md`](GLOSSARY.md) | Arbeitsregeln und Domänenglossar. |
| [`NOTICE`](NOTICE) | Upstream-Attribution und Lizenzdetails. |

---

## Kontakt

<div align="center">

<img src="images/me.jpg" alt="Profilfoto des Maintainers" width="160" />

**@long12310225** · Maintainer

[GitHub](https://github.com/long12310225) · [Email](mailto:375102274@qq.com)

</div>

## Lizenz

Veröffentlicht unter der [MIT License](LICENSE). Dieser Port basiert auf dem MIT-lizenzierten Upstream
DeepSeek Harness; die vollständige Attribution steht in [NOTICE](NOTICE).
