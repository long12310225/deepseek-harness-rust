<div align="center">

[English](README.md) · [简体中文](README.zh-CN.md) · [日本語](README.ja.md) · [한국어](README.ko.md) · [Русский](README.ru.md) · [Español](README.es.md) · [Français](README.fr.md) · [Deutsch](README.de.md) · [Português (Brasil)](README.pt-BR.md) · **Italiano**

</div>

<div align="center">

<img src="desktop/src-tauri/icons/icon.png" alt="DeepSeek Harness icon" width="128" height="128">

# DeepSeek Harness · Rust

**Un agent harness riscritto in Rust — un host, tre superfici, parità completa con l'upstream fissato.**

Riscrittura nativa in Rust · Desktop / CLI / Web coerenti · Comportamento verificato rispetto a un oracle di sola lettura

[![CI](https://github.com/long12310225/deepseek-harness-rust/actions/workflows/ci.yml/badge.svg)](https://github.com/long12310225/deepseek-harness-rust/actions/workflows/ci.yml)
[![Rust](https://img.shields.io/badge/Rust-1.89%2B-000000?logo=rust&logoColor=white)](https://www.rust-lang.org/)
[![Tauri](https://img.shields.io/badge/Tauri-2-24C8DB?logo=tauri&logoColor=white)](https://tauri.app/)
[![License](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)

</div>

> DeepSeek Harness Rust è un port diretto di
> [DeepSeek Harness](https://github.com/deepseek-ai/deepseek-harness) al commit
> `841f76d3c51966375ebed9b25512ebce4ac02079`. Il codice upstream viene usato solo come oracle di sola lettura
> per confrontare comportamento, testi di aiuto, casi registrati e dettagli di packaging. Questo repository
> reimplementa quella superficie come workspace Rust nativo con shell desktop Tauri 2, CLI headless/SDK e host
> web in loopback.

---

## Perché Rust

| | |
|---|---|
| **Un binario, molti profili** | `dsh` gira come `headless`, `sdk`, `web` o profilo plugin, senza distribuire un runtime aggiuntivo. |
| **Vera concorrenza** | Lo scheduling di sessioni, strumenti, job e sottoprocessi su Tokio sfrutta tutti i core. |
| **Sicurezza della memoria ai confini** | Il sidecar dei plugin, il bridge del browser e i protocolli IPC restano dietro confini tipizzati. |
| **Desktop portabile** | Bundle Tauri 2 per macOS, Linux (AppImage/deb) e Windows (NSIS/MSI) da un'unica codebase. |
| **Parità verificata** | 211 casi app registrati, 497 fixture di sessione, 51 spec browser e gate e2e desktop. |

## Architettura

```mermaid
flowchart TB
    subgraph Clients["Client"]
        Desktop["Desktop Tauri 2<br/>(client React incorporato)"]
        CLI["dsh CLI<br/>headless · SDK · web"]
    end

    subgraph Host["Host Rust"]
        HOST["dsh-host<br/>boot / sessioni / SSE"]
        WEB["dsh-web<br/>Typert Remote + mux"]
        LOOP["dsh-agent-loop<br/>turni · strumenti · compattazione"]
    end

    subgraph Core["Nucleo"]
        SESSION["dsh-session<br/>JSONL V0–V4 + migrazioni"]
        TOOLS["dsh-tools<br/>fs · shell · jobs · web · LSP"]
        GUARD["dsh-permissions<br/>+ dsh-sandbox"]
        LLM["dsh-llm<br/>DeepSeek · compatibile OpenAI"]
    end

    subgraph Extensions["Estensioni"]
        SIDECAR["plugin-host sidecar<br/>plugin Cordis"]
        MCP["dsh-mcp"]
        CONNECT["connettori Feishu / WeCom"]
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

## Superficie delle funzionalità

| Area | Cosa include |
|---|---|
| **Loop dell'agente** | Import, log di turni/passi, assemblaggio dello stream dell'assistente, scheduling degli strumenti, annullamento, limiti di passi, pressione di compattazione e scrittura dell'envelope `request/header`. |
| **Sessioni** | JSONL fisico V4 con migrazioni V0→V4, surface op, `deriveMessages` e indice di query SQLite/FTS5 usa e getta. |
| **Strumenti** | `read`/`write`/`edit`/`apply_patch`/`glob`/`grep`, la famiglia `bash`, recupero web/browser, skill, todo, obiettivi, scripting PTC, subagenti e strumenti di team. |
| **Sicurezza** | Preset di permessi, prompt di approvazione, provider di sandbox, rifiuti aggregati ed envelope di errore esatti dell'upstream. |
| **Modelli** | Formato wire DeepSeek Messages (testo, strumenti, estensioni `dsh_*`) e Chat Completions compatibile OpenAI con base URL personalizzata. |
| **Plugin** | Sidecar Cordis plugin-host su JSON-RPC, ciclo di vita di marketplace/installazione dei plugin e bridge dei plugin. |
| **Integrazioni** | MCP, LSP, account Feishu/WeCom, sintesi vocale in ingresso, lettura ad alta voce, provider forge (GitHub/GitLab) e worktree. |
| **Desktop** | Scorciatoie native, drag-and-drop dei file, selettore di directory, giunzione dell'updater, deep link e installer per piattaforma. |

## Avvio rapido

**Prerequisiti:** Rust 1.89+ (edition 2024), Node 24 per il sidecar e il frontend, e le
[dipendenze Tauri per Linux](https://tauri.app/start/prerequisites/) quando si compila l'app desktop.

```sh
# Installazione npm
npm install -g dsh-cli-rust
npm install -g dsh-desktop-app-rust
dsh-desktop install
```

```sh
# Workspace Rust e CLI
cargo build --workspace
cargo build -p dsh-cli --release        # target/release/dsh

# Sidecar dei plugin
pnpm -C sidecar/plugin-host build
pnpm -C sidecar/plugin-host test

# Desktop (bundle debug)
cargo tauri build --debug

# Run from Cargo (no bundler)
cargo run --bin dsh-desktop-app
```

```sh
# Attività headless
dsh --profile headless "summarize this repository"

# Host web in loopback
dsh --profile web

# Profilo SDK (JSON-RPC per riga)
dsh --profile sdk
```

Il client incorporato in `vendor/dsh-frontend` include un `dist` precompilato; ricostruirlo richiede l'entry
point dell'app upstream ed è documentato come limitazione nota in [`REPORT.md`](REPORT.md).

## Struttura del workspace

| Percorso | Contenuto |
|---|---|
| `crates/` | 67 crate Rust: host, CLI, sessioni, strumenti, adattatori LLM, plugin, connettori, desktop e web. |
| `desktop/` | App Tauri 2, configurazione per piattaforma, capability e installer. |
| `sidecar/plugin-host/` | Host di plugin Node + Cordis con output dist e test. |
| `vendor/dsh-frontend/` | Client React fissato servito dagli host web e desktop. |
| `compat/` | Fixture registrate, matrice di parità e script oracle. |
| `tests/` | Spec browser Playwright e suite e2e desktop. |
| `rust/app-cases/` | Corpus di replay `rust-anything` registrato. |
| `scripts/`, `tools/` | Installazione, verifica release, mock LLM e utilità per l'host browser. |

## Gate di qualità

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo nextest run --workspace
cargo deny check
cargo audit
npx playwright test
rust-anything app replay . --build "target/release/dsh"
```

| Gate | Risultato attuale |
|---|---|
| Check del workspace + clippy | superato |
| Test Rust | superati (note sui flake sotto carico parallelo in `REPORT.md`) |
| Suite di parità Playwright | 51 spec superate |
| Replay di `rust-anything app` | 211 / 211 casi |
| Bundle debug desktop | AppImage + deb compilati |
| Adattatori forge, connettori, voce, documenti | portati e collegati |

## Documentazione

| Documento | Scopo |
|---|---|
| [`HANDOFF.md`](HANDOFF.md) | Stato attuale delle wave, note sull'ambiente e prossime azioni. |
| [`PORT_MAP.md`](PORT_MAP.md) | Stato del port unità per unità ed evidenze. |
| [`DECISIONS.md`](DECISIONS.md) | Ogni deviazione esplicita dall'oracle. |
| [`REPORT.md`](REPORT.md) | Riepilogo della parità, evidenze di verifica e lavoro rinviato. |
| [`RULES.md`](RULES.md) · [`GLOSSARY.md`](GLOSSARY.md) | Regole di lavoro e glossario del dominio. |
| [`NOTICE`](NOTICE) | Attribuzione upstream e dettagli di licenza. |

---

## Contatti

<div align="center">

<img src="images/me.jpg" alt="Foto profilo del maintainer" width="160" />

**@long12310225** · maintainer

[GitHub](https://github.com/long12310225) · [Email](mailto:375102274@qq.com)

</div>

## Licenza

Pubblicato sotto [MIT License](LICENSE). Questo port deriva dall'upstream DeepSeek Harness con licenza MIT;
vedi [NOTICE](NOTICE) per l'attribuzione completa.
