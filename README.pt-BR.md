<div align="center">

[English](README.md) · [简体中文](README.zh-CN.md) · [日本語](README.ja.md) · [한국어](README.ko.md) · [Русский](README.ru.md) · [Español](README.es.md) · [Français](README.fr.md) · [Deutsch](README.de.md) · **Português (Brasil)** · [Italiano](README.it.md)

</div>

<div align="center">

<img src="desktop/src-tauri/icons/icon.png" alt="DeepSeek Harness icon" width="128" height="128">

# DeepSeek Harness · Rust

**Um agent harness reescrito em Rust — um host, três superfícies, paridade total com o upstream fixado.**

Reescrita nativa em Rust · Desktop / CLI / Web consistentes · Comportamento verificado contra um oracle somente leitura

[![CI](https://github.com/long12310225/deepseek-harness-rust/actions/workflows/ci.yml/badge.svg)](https://github.com/long12310225/deepseek-harness-rust/actions/workflows/ci.yml)
[![Rust](https://img.shields.io/badge/Rust-1.89%2B-000000?logo=rust&logoColor=white)](https://www.rust-lang.org/)
[![Tauri](https://img.shields.io/badge/Tauri-2-24C8DB?logo=tauri&logoColor=white)](https://tauri.app/)
[![License](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)

</div>

> DeepSeek Harness Rust é um port direto do
> [DeepSeek Harness](https://github.com/deepseek-ai/deepseek-harness) no commit
> `841f76d3c51966375ebed9b25512ebce4ac02079`. O código upstream é usado apenas como oracle somente leitura
> para conferir comportamento, textos de ajuda, casos gravados e fatos de empacotamento. Este repositório
> reimplementa essa superfície como um workspace nativo em Rust com shell desktop Tauri 2, CLI headless/SDK e
> host web em loopback.

---

## Por que Rust

| | |
|---|---|
| **Um binário, vários perfis** | `dsh` roda como `headless`, `sdk`, `web` ou perfil de plugin, sem distribuir um runtime extra. |
| **Concorrência de verdade** | O escalonamento de sessões, ferramentas, jobs e subprocessos sobre Tokio aproveita todos os núcleos. |
| **Segurança de memória nas fronteiras** | O sidecar de plugins, a ponte do navegador e os protocolos IPC ficam atrás de limites tipados. |
| **Desktop portátil** | Pacotes Tauri 2 para macOS, Linux (AppImage/deb) e Windows (NSIS/MSI) a partir de uma única base de código. |
| **Paridade verificada** | 211 casos de app gravados, 497 fixtures de sessão, 51 specs de navegador e portões e2e de desktop. |

## Arquitetura

```mermaid
flowchart TB
    subgraph Clients["Clientes"]
        Desktop["Desktop Tauri 2<br/>(cliente React embutido)"]
        CLI["dsh CLI<br/>headless · SDK · web"]
    end

    subgraph Host["Host Rust"]
        HOST["dsh-host<br/>boot / sessões / SSE"]
        WEB["dsh-web<br/>Typert Remote + mux"]
        LOOP["dsh-agent-loop<br/>turnos · ferramentas · compactação"]
    end

    subgraph Core["Núcleo"]
        SESSION["dsh-session<br/>JSONL V0–V4 + migrações"]
        TOOLS["dsh-tools<br/>fs · shell · jobs · web · LSP"]
        GUARD["dsh-permissions<br/>+ dsh-sandbox"]
        LLM["dsh-llm<br/>DeepSeek · compatível com OpenAI"]
    end

    subgraph Extensions["Extensões"]
        SIDECAR["plugin-host sidecar<br/>plugins Cordis"]
        MCP["dsh-mcp"]
        CONNECT["conectores Feishu / WeCom"]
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

## Superfície de recursos

| Área | O que está incluído |
|---|---|
| **Loop do agente** | Importações, log de turnos/passos, montagem do stream do assistente, escalonamento de ferramentas, cancelamento, limites de passos, pressão de compactação e escrita do envelope `request/header`. |
| **Sessões** | JSONL físico V4 com migrações V0→V4, surface ops, `deriveMessages` e um índice de consultas SQLite/FTS5 descartável. |
| **Ferramentas** | `read`/`write`/`edit`/`apply_patch`/`glob`/`grep`, a família `bash`, busca web/navegador, skills, tarefas, metas, scripting PTC, subagentes e ferramentas de equipe. |
| **Segurança** | Presets de permissão, prompts de aprovação, provedores de sandbox, recusas agregadas e envelopes de erro exatos do upstream. |
| **Modelos** | Formato de wire DeepSeek Messages (texto, ferramentas, extensões `dsh_*`) e Chat Completions compatível com OpenAI e base URL personalizada. |
| **Plugins** | Sidecar Cordis plugin-host via JSON-RPC, ciclo de vida de mercado/instalação de plugins e ponte de plugins. |
| **Integrações** | MCP, LSP, contas Feishu/WeCom, fala para texto, leitura em voz alta, provedores forge (GitHub/GitLab) e worktrees. |
| **Desktop** | Atalhos nativos, arrastar e soltar arquivos, seletor de diretório, costura do atualizador, deep links e instaladores por plataforma. |

## Início rápido

**Pré-requisitos:** Rust 1.89+ (edition 2024), Node 24 para o sidecar e o frontend, e as
[dependências do Tauri para Linux](https://tauri.app/start/prerequisites/) ao compilar o app desktop.

```sh
# Instalação npm
npm install -g dsh-cli-rust
npm install -g dsh-desktop-app-rust
dsh-desktop install
```

```sh
# Workspace Rust e CLI
cargo build --workspace
cargo build -p dsh-cli --release        # target/release/dsh

# Sidecar de plugins
pnpm -C sidecar/plugin-host build
pnpm -C sidecar/plugin-host test

# Desktop (pacote debug)
cargo tauri build --debug

# Run from Cargo (no bundler)
cargo run --bin dsh-desktop-app
```

```sh
# Tarefa headless
dsh --profile headless "summarize this repository"

# Host web em loopback
dsh --profile web

# Perfil SDK (JSON-RPC por linha)
dsh --profile sdk
```

O cliente embutido em `vendor/dsh-frontend` traz um `dist` pré-compilado; reconstruí-lo exige o ponto de
entrada do app upstream e está documentado como limitação conhecida em [`REPORT.md`](REPORT.md).

## Estrutura do workspace

| Caminho | Conteúdo |
|---|---|
| `crates/` | 67 crates Rust: host, CLI, sessões, ferramentas, adaptadores LLM, plugins, conectores, desktop e web. |
| `desktop/` | App Tauri 2, configuração por plataforma, capabilities e instaladores. |
| `sidecar/plugin-host/` | Host de plugins Node + Cordis com sua saída dist e testes. |
| `vendor/dsh-frontend/` | Cliente React fixado servido pelos hosts web e desktop. |
| `compat/` | Fixtures gravados, matriz de paridade e scripts de oracle. |
| `tests/` | Specs de navegador Playwright e suítes e2e de desktop. |
| `rust/app-cases/` | Corpus de replay do `rust-anything` gravado. |
| `scripts/`, `tools/` | Instalação, verificação de release, mock LLM e utilitários do host de navegador. |

## Portões de qualidade

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo nextest run --workspace
cargo deny check
cargo audit
npx playwright test
rust-anything app replay . --build "target/release/dsh"
```

| Portão | Resultado atual |
|---|---|
| Checagem do workspace + clippy | passa |
| Testes Rust | passam (notas sobre flakes sob carga paralela em `REPORT.md`) |
| Suíte de paridade Playwright | 51 specs passam |
| Replay do `rust-anything app` | 211 / 211 casos |
| Pacote debug do desktop | AppImage + deb compilados |
| Adaptadores forge, conectores, voz, documentos | portados e conectados |

## Documentação

| Documento | Propósito |
|---|---|
| [`HANDOFF.md`](HANDOFF.md) | Estado atual das waves, notas de ambiente e próximas ações. |
| [`PORT_MAP.md`](PORT_MAP.md) | Status do port por unidade e evidências. |
| [`DECISIONS.md`](DECISIONS.md) | Cada desvio explícito em relação ao oracle. |
| [`REPORT.md`](REPORT.md) | Resumo de paridade, evidências de verificação e trabalho adiado. |
| [`RULES.md`](RULES.md) · [`GLOSSARY.md`](GLOSSARY.md) | Regras de trabalho e glossário do domínio. |
| [`NOTICE`](NOTICE) | Atribuição upstream e detalhes de licença. |

---

## Contato

<div align="center">

<img src="images/me.jpg" alt="Foto de perfil do mantenedor" width="160" />

**@long12310225** · mantenedor

[GitHub](https://github.com/long12310225) · [Email](mailto:375102274@qq.com)

</div>

## Licença

Publicado sob a [MIT License](LICENSE). Este port deriva do upstream DeepSeek Harness licenciado sob MIT;
consulte [NOTICE](NOTICE) para a atribuição completa.
