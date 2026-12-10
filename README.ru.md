<div align="center">

[English](README.md) · [简体中文](README.zh-CN.md) · [日本語](README.ja.md) · [한국어](README.ko.md) · **Русский** · [Español](README.es.md) · [Français](README.fr.md) · [Deutsch](README.de.md) · [Português (Brasil)](README.pt-BR.md) · [Italiano](README.it.md)

</div>

<div align="center">

<img src="desktop/src-tauri/icons/icon.png" alt="DeepSeek Harness icon" width="128" height="128">

# DeepSeek Harness · Rust

**Каркас агента, переписанный на Rust — один хост, три интерфейса, полная совместимость с закреплённым upstream.**

Нативная реализация на Rust · Единое поведение в desktop / CLI / Web · Поэлементная сверка с read-only oracle

[![CI](https://github.com/long12310225/deepseek-harness-rust/actions/workflows/ci.yml/badge.svg)](https://github.com/long12310225/deepseek-harness-rust/actions/workflows/ci.yml)
[![Rust](https://img.shields.io/badge/Rust-1.89%2B-000000?logo=rust&logoColor=white)](https://www.rust-lang.org/)
[![Tauri](https://img.shields.io/badge/Tauri-2-24C8DB?logo=tauri&logoColor=white)](https://tauri.app/)
[![License](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)

</div>

> DeepSeek Harness Rust — это прямой порт [DeepSeek Harness](https://github.com/deepseek-ai/deepseek-harness)
> на коммите `841f76d3c51966375ebed9b25512ebce4ac02079`. Исходный код upstream используется только в
> режиме чтения как oracle для сверки поведения, текстов справки, записанных кейсов и фактов о пакетировании.
> Этот репозиторий реализует ту же поверхность как нативный Rust-workspace с оболочкой Tauri 2, headless/SDK
> CLI и loopback-веб-хостом.

---

## Почему Rust

| | |
|---|---|
| **Один бинарник, много профилей** | `dsh` работает как `headless`, `sdk`, `web` или профиль плагина — без отдельного рантайма. |
| **Настоящая конкурентность** | Планирование сессий, инструментов, задач и подпроцессов на Tokio задействует все ядра. |
| **Безопасность памяти на границах** | Плагинный sidecar, браузерный мост и IPC-протоколы остаются за типизированными границами. |
| **Портируемый десктоп** | Tauri 2-сборки для macOS, Linux (AppImage/deb) и Windows (NSIS/MSI) из одной кодовой базы. |
| **Проверенная совместимость** | 211 записанных app-кейсов, 497 сессионных fixture, 51 браузерный spec и desktop e2e-гейты. |

## Архитектура

```mermaid
flowchart TB
    subgraph Clients["Клиенты"]
        Desktop["Tauri 2 desktop<br/>(встроенный React-клиент)"]
        CLI["dsh CLI<br/>headless · SDK · web"]
    end

    subgraph Host["Rust-хост"]
        HOST["dsh-host<br/>запуск / сессии / SSE"]
        WEB["dsh-web<br/>Typert Remote + mux"]
        LOOP["dsh-agent-loop<br/>ходы · инструменты · сжатие"]
    end

    subgraph Core["Ядро"]
        SESSION["dsh-session<br/>V0–V4 JSONL + миграции"]
        TOOLS["dsh-tools<br/>fs · shell · jobs · web · LSP"]
        GUARD["dsh-permissions<br/>+ dsh-sandbox"]
        LLM["dsh-llm<br/>DeepSeek · OpenAI-совместимый"]
    end

    subgraph Extensions["Расширения"]
        SIDECAR["plugin-host sidecar<br/>плагины Cordis"]
        MCP["dsh-mcp"]
        CONNECT["коннекторы Feishu / WeCom"]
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

## Возможности

| Область | Что реализовано |
|---|---|
| **Цикл агента** | Импорт, журнал ходов/шагов, сборка потока ассистента, планирование инструментов, отмена, лимиты шагов, давление сжатия и запись конверта `request/header`. |
| **Сессии** | Физический JSONL V4 и миграции V0→V4, surface op, `deriveMessages` и одноразовый индекс запросов SQLite/FTS5. |
| **Инструменты** | `read`/`write`/`edit`/`apply_patch`/`glob`/`grep`, семейство `bash`, веб-загрузка/браузер, навыки, задачи, цели, PTC-скрипты, субагенты и командные инструменты. |
| **Безопасность** | Пресеты прав, запросы подтверждения, провайдеры песочницы, агрегированные отказы и точные конверты ошибок upstream. |
| **Модели** | Формат DeepSeek Messages (текст, инструменты, расширения `dsh_*`) и OpenAI-совместимый Chat Completions с произвольным base URL. |
| **Плагины** | Cordis plugin-host sidecar по JSON-RPC, жизненный цикл маркетплейса/установки плагинов и плагинный мост. |
| **Интеграции** | MCP, LSP, аккаунты Feishu/WeCom, распознавание речи, чтение вслух, forge-провайдеры (GitHub/GitLab) и worktree. |
| **Десктоп** | Нативные горячие клавиши, drag-and-drop файлов, выбор каталога, шов обновлений, deep links и установщики для платформ. |

## Быстрый старт

**Требования:** Rust 1.89+ (edition 2024), Node 24 для sidecar и фронтенда, а также
[зависимости Tauri для Linux](https://tauri.app/start/prerequisites/) при сборке десктопа.

```sh
# Установка npm
npm install -g dsh-cli-rust
npm install -g dsh-desktop-app-rust
dsh-desktop install
```

```sh
# Rust-workspace и CLI
cargo build --workspace
cargo build -p dsh-cli --release        # target/release/dsh

# Плагинный sidecar
pnpm -C sidecar/plugin-host build
pnpm -C sidecar/plugin-host test

# Десктоп (debug-сборка)
cargo tauri build --debug

# Run from Cargo (no bundler)
cargo run --bin dsh-desktop-app
```

```sh
# Headless-задача
dsh --profile headless "summarize this repository"

# Loopback веб-хост
dsh --profile web

# Профиль SDK (построчный JSON-RPC)
dsh --profile sdk
```

Встроенный клиент в `vendor/dsh-frontend` поставляется с готовым `dist`; для его пересборки нужна точка
входа приложения upstream. Ограничение описано в [`REPORT.md`](REPORT.md).

## Структура workspace

| Путь | Содержимое |
|---|---|
| `crates/` | 67 Rust-крейтов: хост, CLI, сессии, инструменты, LLM-адаптеры, плагины, коннекторы, десктоп и веб. |
| `desktop/` | Приложение Tauri 2, платформенные конфигурации, capabilities и установщики. |
| `sidecar/plugin-host/` | Node + Cordis хост плагинов с dist-выходом и тестами. |
| `vendor/dsh-frontend/` | Закреплённый React-клиент, отдаваемый веб- и десктоп-хостом. |
| `compat/` | Записанные fixture, матрица совместимости и скрипты oracle. |
| `tests/` | Браузерные spec Playwright и desktop e2e-наборы. |
| `rust/app-cases/` | Записанный корпус воспроизведения `rust-anything`. |
| `scripts/`, `tools/` | Установка, проверка релиза, mock LLM и вспомогательные инструменты браузерного хоста. |

## Гейты качества

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo nextest run --workspace
cargo deny check
cargo audit
npx playwright test
rust-anything app replay . --build "target/release/dsh"
```

| Гейт | Текущий результат |
|---|---|
| Проверка workspace + clippy | проходит |
| Rust-тесты | проходят (о флейках при параллельной нагрузке см. `REPORT.md`) |
| Набор совместимости Playwright | 51 spec проходит |
| Воспроизведение `rust-anything app` | 211 / 211 кейсов |
| Debug-сборка десктопа | собраны AppImage + deb |
| Forge-адаптеры, коннекторы, голос, документы | портированы и подключены |

## Документация

| Документ | Назначение |
|---|---|
| [`HANDOFF.md`](HANDOFF.md) | Текущее состояние wave, заметки об окружении и следующие шаги. |
| [`PORT_MAP.md`](PORT_MAP.md) | Статус портирования по единицам и доказательства. |
| [`DECISIONS.md`](DECISIONS.md) | Все явные отклонения от oracle. |
| [`REPORT.md`](REPORT.md) | Сводка совместимости, доказательства проверки и отложенные работы. |
| [`RULES.md`](RULES.md) · [`GLOSSARY.md`](GLOSSARY.md) | Правила работы и глоссарий предметной области. |
| [`NOTICE`](NOTICE) | Атрибуция upstream и детали лицензирования. |

---

## Контакты

<div align="center">

<img src="images/me.jpg" alt="Фото мейнтейнера" width="160" />

**@long12310225** · мейнтейнер

[GitHub](https://github.com/long12310225) · [Email](mailto:375102274@qq.com)

</div>

## Лицензия

Распространяется по [MIT License](LICENSE). Этот порт основан на MIT-лицензированном upstream
DeepSeek Harness; полная атрибуция — в [NOTICE](NOTICE).
