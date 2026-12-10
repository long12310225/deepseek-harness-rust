<div align="center">

[English](README.md) · [简体中文](README.zh-CN.md) · [日本語](README.ja.md) · [한국어](README.ko.md) · [Русский](README.ru.md) · **Español** · [Français](README.fr.md) · [Deutsch](README.de.md) · [Português (Brasil)](README.pt-BR.md) · [Italiano](README.it.md)

</div>

<div align="center">

<img src="desktop/src-tauri/icons/icon.png" alt="DeepSeek Harness icon" width="128" height="128">

# DeepSeek Harness · Rust

**Un agent harness reescrito en Rust — un host, tres superficies, paridad total con el upstream fijado.**

Reescritura nativa en Rust · Desktop / CLI / Web consistentes · Comportamiento verificado contra un oracle de solo lectura

[![CI](https://github.com/long12310225/deepseek-harness-rust/actions/workflows/ci.yml/badge.svg)](https://github.com/long12310225/deepseek-harness-rust/actions/workflows/ci.yml)
[![Rust](https://img.shields.io/badge/Rust-1.89%2B-000000?logo=rust&logoColor=white)](https://www.rust-lang.org/)
[![Tauri](https://img.shields.io/badge/Tauri-2-24C8DB?logo=tauri&logoColor=white)](https://tauri.app/)
[![License](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)

</div>

> DeepSeek Harness Rust es un port directo de [DeepSeek Harness](https://github.com/deepseek-ai/deepseek-harness)
> en el commit `841f76d3c51966375ebed9b25512ebce4ac02079`. El código upstream se usa únicamente como oracle de
> solo lectura para contrastar comportamiento, textos de ayuda, casos grabados y datos de empaquetado. Este
> repositorio reimplementa esa superficie como un workspace nativo de Rust con una shell de escritorio Tauri 2,
> una CLI headless/SDK y un host web en loopback.

---

## Por qué Rust

| | |
|---|---|
| **Un binario, muchos perfiles** | `dsh` se ejecuta como `headless`, `sdk`, `web` o un perfil de plugin, sin distribuir un runtime adicional. |
| **Concurrencia real** | La planificación de sesiones, herramientas, trabajos y subprocesos sobre Tokio aprovecha todos los núcleos. |
| **Seguridad de memoria en las fronteras** | El sidecar de plugins, el puente del navegador y los protocolos IPC quedan tras límites tipados. |
| **Escritorio portátil** | Paquetes Tauri 2 para macOS, Linux (AppImage/deb) y Windows (NSIS/MSI) desde una sola base de código. |
| **Paridad verificada** | 211 casos de app grabados, 497 fixtures de sesión, 51 specs de navegador y puertas e2e de escritorio. |

## Arquitectura

```mermaid
flowchart TB
    subgraph Clients["Clientes"]
        Desktop["Escritorio Tauri 2<br/>(cliente React incluido)"]
        CLI["dsh CLI<br/>headless · SDK · web"]
    end

    subgraph Host["Host Rust"]
        HOST["dsh-host<br/>arranque / sesiones / SSE"]
        WEB["dsh-web<br/>Typert Remote + mux"]
        LOOP["dsh-agent-loop<br/>turnos · herramientas · compresión"]
    end

    subgraph Core["Núcleo"]
        SESSION["dsh-session<br/>JSONL V0–V4 + migraciones"]
        TOOLS["dsh-tools<br/>fs · shell · jobs · web · LSP"]
        GUARD["dsh-permissions<br/>+ dsh-sandbox"]
        LLM["dsh-llm<br/>DeepSeek · compatible OpenAI"]
    end

    subgraph Extensions["Extensiones"]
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

## Superficie de funciones

| Área | Qué incluye |
|---|---|
| **Bucle del agente** | Importaciones, registro de turnos/pasos, ensamblado del stream del asistente, planificación de herramientas, cancelación, límites de pasos, presión de compresión y escritura del sobre `request/header`. |
| **Sesiones** | JSONL físico V4 con migraciones V0→V4, surface ops, `deriveMessages` y un índice de consultas SQLite/FTS5 desechable. |
| **Herramientas** | `read`/`write`/`edit`/`apply_patch`/`glob`/`grep`, la familia `bash`, obtención web/navegador, skills, tareas, objetivos, scripting PTC, subagentes y herramientas de equipo. |
| **Seguridad** | Presets de permisos, solicitudes de aprobación, proveedores de sandbox, rechazos agregados y sobres de error exactos del upstream. |
| **Modelos** | Formato de cable DeepSeek Messages (texto, herramientas, extensiones `dsh_*`) y Chat Completions compatible con OpenAI y base URL personalizada. |
| **Plugins** | Sidecar Cordis plugin-host sobre JSON-RPC, ciclo de vida de mercado/instalación de plugins y puente de plugins. |
| **Integraciones** | MCP, LSP, cuentas Feishu/WeCom, voz a texto, lectura en voz alta, proveedores forge (GitHub/GitLab) y worktrees. |
| **Escritorio** | Atajos nativos, arrastrar y soltar archivos, selector de directorios, costura del actualizador, deep links e instaladores por plataforma. |

## Inicio rápido

**Requisitos:** Rust 1.89+ (edition 2024), Node 24 para el sidecar y el frontend, y las
[dependencias de Tauri para Linux](https://tauri.app/start/prerequisites/) al compilar la app de escritorio.

```sh
# Instalación npm
npm install -g dsh-cli-rust
npm install -g dsh-desktop-app-rust
dsh-desktop install
```

```sh
# Workspace de Rust y CLI
cargo build --workspace
cargo build -p dsh-cli --release        # target/release/dsh

# Sidecar de plugins
pnpm -C sidecar/plugin-host build
pnpm -C sidecar/plugin-host test

# Escritorio (paquete debug)
cargo tauri build --debug

# Run from Cargo (no bundler)
cargo run --bin dsh-desktop-app
```

```sh
# Tarea headless
dsh --profile headless "summarize this repository"

# Host web en loopback
dsh --profile web

# Perfil SDK (JSON-RPC por líneas)
dsh --profile sdk
```

El cliente incluido en `vendor/dsh-frontend` trae un `dist` precompilado; reconstruirlo requiere la entrada de
la app upstream y está documentado como limitación conocida en [`REPORT.md`](REPORT.md).

## Estructura del workspace

| Ruta | Contenido |
|---|---|
| `crates/` | 67 crates de Rust: host, CLI, sesiones, herramientas, adaptadores LLM, plugins, conectores, escritorio y web. |
| `desktop/` | App Tauri 2, configuración por plataforma, capabilities e instaladores. |
| `sidecar/plugin-host/` | Host de plugins Node + Cordis con su salida dist y pruebas. |
| `vendor/dsh-frontend/` | Cliente React fijado que sirven los hosts web y de escritorio. |
| `compat/` | Fixtures grabados, matriz de paridad y scripts de oracle. |
| `tests/` | Specs de navegador Playwright y suites e2e de escritorio. |
| `rust/app-cases/` | Corpus de replay de `rust-anything` grabado. |
| `scripts/`, `tools/` | Instalación, verificación de release, mock LLM y utilidades del host de navegador. |

## Puertas de calidad

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo nextest run --workspace
cargo deny check
cargo audit
npx playwright test
rust-anything app replay . --build "target/release/dsh"
```

| Puerta | Resultado actual |
|---|---|
| Chequeo del workspace + clippy | pasa |
| Pruebas de Rust | pasan (notas sobre flakiness bajo carga paralela en `REPORT.md`) |
| Suite de paridad Playwright | 51 specs pasan |
| Replay de `rust-anything app` | 211 / 211 casos |
| Paquete debug de escritorio | AppImage + deb compilados |
| Adaptadores forge, conectores, voz, documentos | portados y cableados |

## Documentación

| Documento | Propósito |
|---|---|
| [`HANDOFF.md`](HANDOFF.md) | Estado actual de la wave, notas de entorno y próximas acciones. |
| [`PORT_MAP.md`](PORT_MAP.md) | Estado del port por unidad y evidencia. |
| [`DECISIONS.md`](DECISIONS.md) | Cada desviación explícita respecto al oracle. |
| [`REPORT.md`](REPORT.md) | Resumen de paridad, evidencia de verificación y trabajo diferido. |
| [`RULES.md`](RULES.md) · [`GLOSSARY.md`](GLOSSARY.md) | Reglas de trabajo y glosario del dominio. |
| [`NOTICE`](NOTICE) | Atribución upstream y detalles de licencia. |

---

## Contacto

<div align="center">

<img src="images/me.jpg" alt="Foto de perfil del mantenedor" width="160" />

**@long12310225** · mantenedor

[GitHub](https://github.com/long12310225) · [Email](mailto:375102274@qq.com)

</div>

## Licencia

Publicado bajo la [MIT License](LICENSE). Este port deriva del upstream DeepSeek Harness con licencia MIT;
consulta [NOTICE](NOTICE) para la atribución completa.
