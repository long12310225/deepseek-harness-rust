<div align="center">

[English](README.md) · [简体中文](README.zh-CN.md) · [日本語](README.ja.md) · [한국어](README.ko.md) · [Русский](README.ru.md) · [Español](README.es.md) · **Français** · [Deutsch](README.de.md) · [Português (Brasil)](README.pt-BR.md) · [Italiano](README.it.md)

</div>

<div align="center">

<img src="desktop/src-tauri/icons/icon.png" alt="DeepSeek Harness icon" width="128" height="128">

# DeepSeek Harness · Rust

**Un agent harness réécrit en Rust — un hôte, trois surfaces, une parité complète avec l'upstream épinglé.**

Réécriture native en Rust · Desktop / CLI / Web cohérents · Comportement vérifié face à un oracle en lecture seule

[![CI](https://github.com/long12310225/deepseek-harness-rust/actions/workflows/ci.yml/badge.svg)](https://github.com/long12310225/deepseek-harness-rust/actions/workflows/ci.yml)
[![Rust](https://img.shields.io/badge/Rust-1.89%2B-000000?logo=rust&logoColor=white)](https://www.rust-lang.org/)
[![Tauri](https://img.shields.io/badge/Tauri-2-24C8DB?logo=tauri&logoColor=white)](https://tauri.app/)
[![License](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)

</div>

> DeepSeek Harness Rust est un port direct de [DeepSeek Harness](https://github.com/deepseek-ai/deepseek-harness)
> au commit `841f76d3c51966375ebed9b25512ebce4ac02079`. Le code upstream n'est utilisé qu'en lecture seule
> comme oracle pour vérifier le comportement, les textes d'aide, les cas enregistrés et les faits de packaging.
> Ce dépôt réimplémente cette surface sous forme de workspace Rust natif avec une coque desktop Tauri 2, une CLI
> headless/SDK et un hôte web en boucle locale.

---

## Pourquoi Rust

| | |
|---|---|
| **Un binaire, plusieurs profils** | `dsh` s'exécute en `headless`, `sdk`, `web` ou profil de plugin, sans runtime supplémentaire à distribuer. |
| **Vraie concurrence** | L'ordonnancement des sessions, outils, jobs et sous-processus repose sur Tokio et exploite tous les cœurs. |
| **Sûreté mémoire aux frontières** | Le sidecar de plugins, le pont navigateur et les protocoles IPC restent derrière des frontières typées. |
| **Desktop portable** | Des bundles Tauri 2 pour macOS, Linux (AppImage/deb) et Windows (NSIS/MSI) à partir d'une seule base de code. |
| **Parité vérifiée** | 211 cas d'app enregistrés, 497 fixtures de session, 51 specs navigateur et des portes e2e desktop. |

## Architecture

```mermaid
flowchart TB
    subgraph Clients["Clients"]
        Desktop["Desktop Tauri 2<br/>(client React embarqué)"]
        CLI["dsh CLI<br/>headless · SDK · web"]
    end

    subgraph Host["Hôte Rust"]
        HOST["dsh-host<br/>démarrage / sessions / SSE"]
        WEB["dsh-web<br/>Typert Remote + mux"]
        LOOP["dsh-agent-loop<br/>tours · outils · compaction"]
    end

    subgraph Core["Cœur"]
        SESSION["dsh-session<br/>JSONL V0–V4 + migrations"]
        TOOLS["dsh-tools<br/>fs · shell · jobs · web · LSP"]
        GUARD["dsh-permissions<br/>+ dsh-sandbox"]
        LLM["dsh-llm<br/>DeepSeek · compatible OpenAI"]
    end

    subgraph Extensions["Extensions"]
        SIDECAR["plugin-host sidecar<br/>plugins Cordis"]
        MCP["dsh-mcp"]
        CONNECT["connecteurs Feishu / WeCom"]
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

## Surface fonctionnelle

| Domaine | Ce qui est fourni |
|---|---|
| **Boucle d'agent** | Imports, journal des tours/étapes, assemblage du flux assistant, ordonnancement des outils, annulation, limites d'étapes, pression de compaction et écriture de l'enveloppe `request/header`. |
| **Sessions** | JSONL physique V4 avec migrations V0→V4, surface ops, `deriveMessages` et index de requêtes SQLite/FTS5 jetable. |
| **Outils** | `read`/`write`/`edit`/`apply_patch`/`glob`/`grep`, la famille `bash`, récupération web/navigateur, skills, tâches, objectifs, scripting PTC, sous-agents et outils d'équipe. |
| **Sécurité** | Presets de permissions, demandes d'approbation, fournisseurs de sandbox, refus agrégés et enveloppes d'erreur exactes de l'upstream. |
| **Modèles** | Format filaire DeepSeek Messages (texte, outils, extensions `dsh_*`) et Chat Completions compatible OpenAI avec base URL personnalisée. |
| **Plugins** | Sidecar Cordis plugin-host sur JSON-RPC, cycle de vie marché/installation de plugins et pont de plugins. |
| **Intégrations** | MCP, LSP, comptes Feishu/WeCom, reconnaissance vocale, lecture à voix haute, fournisseurs forge (GitHub/GitLab) et worktrees. |
| **Desktop** | Raccourcis natifs, glisser-déposer de fichiers, sélecteur de répertoire, jonction de mise à jour, deep links et installateurs par plateforme. |

## Démarrage rapide

**Prérequis :** Rust 1.89+ (edition 2024), Node 24 pour le sidecar et le frontend, ainsi que les
[dépendances Tauri Linux](https://tauri.app/start/prerequisites/) pour compiler l'app desktop.

```sh
# Installation npm
npm install -g dsh-cli-rust
npm install -g dsh-desktop-app-rust
dsh-desktop install
```

```sh
# Workspace Rust et CLI
cargo build --workspace
cargo build -p dsh-cli --release        # target/release/dsh

# Sidecar de plugins
pnpm -C sidecar/plugin-host build
pnpm -C sidecar/plugin-host test

# Desktop (bundle debug)
cargo tauri build --debug

# Run from Cargo (no bundler)
cargo run --bin dsh-desktop-app
```

```sh
# Tâche headless
dsh --profile headless "summarize this repository"

# Hôte web en boucle locale
dsh --profile web

# Profil SDK (JSON-RPC ligne par ligne)
dsh --profile sdk
```

Le client embarqué dans `vendor/dsh-frontend` fournit un `dist` précompilé ; le reconstruire exige le point
d'entrée de l'app upstream, limitation documentée dans [`REPORT.md`](REPORT.md).

## Organisation du workspace

| Chemin | Contenu |
|---|---|
| `crates/` | 67 crates Rust : hôte, CLI, sessions, outils, adaptateurs LLM, plugins, connecteurs, desktop et web. |
| `desktop/` | App Tauri 2, configuration par plateforme, capacités et installateurs. |
| `sidecar/plugin-host/` | Hôte de plugins Node + Cordis avec sa sortie dist et ses tests. |
| `vendor/dsh-frontend/` | Client React épinglé servi par les hôtes web et desktop. |
| `compat/` | Fixtures enregistrées, matrice de parité et scripts oracle. |
| `tests/` | Specs navigateur Playwright et suites e2e desktop. |
| `rust/app-cases/` | Corpus de replay `rust-anything` enregistré. |
| `scripts/`, `tools/` | Installation, vérification de release, mock LLM et utilitaires d'hôte navigateur. |

## Portes de qualité

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo nextest run --workspace
cargo deny check
cargo audit
npx playwright test
rust-anything app replay . --build "target/release/dsh"
```

| Porte | Résultat actuel |
|---|---|
| Vérification du workspace + clippy | passe |
| Tests Rust | passent (notes sur les flakes sous charge parallèle dans `REPORT.md`) |
| Suite de parité Playwright | 51 specs passent |
| Replay `rust-anything app` | 211 / 211 cas |
| Bundle debug desktop | AppImage + deb compilés |
| Adaptateurs forge, connecteurs, voix, documents | portés et câblés |

## Documentation

| Document | Rôle |
|---|---|
| [`HANDOFF.md`](HANDOFF.md) | État courant des waves, notes d'environnement et prochaines actions. |
| [`PORT_MAP.md`](PORT_MAP.md) | État du port unité par unité et preuves. |
| [`DECISIONS.md`](DECISIONS.md) | Chaque écart explicite par rapport à l'oracle. |
| [`REPORT.md`](REPORT.md) | Synthèse de parité, preuves de vérification et travail différé. |
| [`RULES.md`](RULES.md) · [`GLOSSARY.md`](GLOSSARY.md) | Règles de travail et glossaire du domaine. |
| [`NOTICE`](NOTICE) | Attribution upstream et détails de licence. |

---

## Contact

<div align="center">

<img src="images/me.jpg" alt="Photo de profil du mainteneur" width="160" />

**@long12310225** · mainteneur

[GitHub](https://github.com/long12310225) · [Email](mailto:375102274@qq.com)

</div>

## Licence

Publié sous [MIT License](LICENSE). Ce port dérive de l'upstream DeepSeek Harness sous licence MIT ;
voir [NOTICE](NOTICE) pour l'attribution complète.
