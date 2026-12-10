<div align="center">

[English](README.md) · [简体中文](README.zh-CN.md) · [日本語](README.ja.md) · **한국어** · [Русский](README.ru.md) · [Español](README.es.md) · [Français](README.fr.md) · [Deutsch](README.de.md) · [Português (Brasil)](README.pt-BR.md) · [Italiano](README.it.md)

</div>

<div align="center">

<img src="desktop/src-tauri/icons/icon.png" alt="DeepSeek Harness icon" width="128" height="128">

# DeepSeek Harness · Rust

**Rust로 다시 작성한 에이전트 하네스 — 하나의 호스트, 세 개의 표면, 고정된 업스트림과의 완전한 동등성.**

네이티브 Rust 재작성 · 데스크톱 / CLI / Web 3개 표면 일치 · 읽기 전용 oracle과 동작을 항목별로 대조

[![CI](https://github.com/long12310225/deepseek-harness-rust/actions/workflows/ci.yml/badge.svg)](https://github.com/long12310225/deepseek-harness-rust/actions/workflows/ci.yml)
[![Rust](https://img.shields.io/badge/Rust-1.89%2B-000000?logo=rust&logoColor=white)](https://www.rust-lang.org/)
[![Tauri](https://img.shields.io/badge/Tauri-2-24C8DB?logo=tauri&logoColor=white)](https://tauri.app/)
[![License](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)

</div>

> DeepSeek Harness Rust는 커밋 `841f76d3c51966375ebed9b25512ebce4ac02079` 시점의
> [DeepSeek Harness](https://github.com/deepseek-ai/deepseek-harness)를 직접 이식한 것입니다. 업스트림
> 소스는 동작, 도움말 텍스트, 녹화된 케이스, 패키징 정보를 대조하기 위한 읽기 전용 oracle로만 사용합니다.
> 이 저장소는 그 표면을 Tauri 2 데스크톱 셸, 헤드리스/SDK CLI, 루프백 웹 호스트를 갖춘 네이티브 Rust
> 워크스페이스로 다시 구현합니다.

---

## Rust를 선택한 이유

| | |
|---|---|
| **하나의 바이너리, 여러 프로필** | `dsh`는 `headless`, `sdk`, `web` 또는 플러그인 프로필로 실행되며 별도 런타임을 배포할 필요가 없습니다. |
| **진짜 동시성** | Tokio 기반 세션, 도구, 작업, 하위 프로세스 스케줄링이 모든 코어를 활용합니다. |
| **경계에서의 메모리 안전성** | 플러그인 sidecar, 브라우저 브리지, IPC 프로토콜이 타입이 지정된 경계 안에 머뭅니다. |
| **이식 가능한 데스크톱** | 하나의 코드베이스로 macOS, Linux(AppImage/deb), Windows(NSIS/MSI)용 Tauri 2 번들을 만듭니다. |
| **검증된 동등성** | 211개 녹화 앱 케이스, 497개 세션 fixture, 51개 브라우저 spec, 데스크톱 e2e 게이트. |

## 아키텍처

```mermaid
flowchart TB
    subgraph Clients["클라이언트"]
        Desktop["Tauri 2 데스크톱<br/>(내장 React 클라이언트)"]
        CLI["dsh CLI<br/>headless · SDK · web"]
    end

    subgraph Host["Rust 호스트"]
        HOST["dsh-host<br/>부팅 / 세션 / SSE"]
        WEB["dsh-web<br/>Typert Remote + mux"]
        LOOP["dsh-agent-loop<br/>턴 · 도구 · 압축"]
    end

    subgraph Core["코어"]
        SESSION["dsh-session<br/>V0–V4 JSONL + 마이그레이션"]
        TOOLS["dsh-tools<br/>fs · shell · jobs · web · LSP"]
        GUARD["dsh-permissions<br/>+ dsh-sandbox"]
        LLM["dsh-llm<br/>DeepSeek · OpenAI 호환"]
    end

    subgraph Extensions["확장"]
        SIDECAR["plugin-host sidecar<br/>Cordis 플러그인"]
        MCP["dsh-mcp"]
        CONNECT["Feishu / WeCom 커넥터"]
    end

    Desktop -->|루프백| WEB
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

## 기능 표면

| 영역 | 제공 내용 |
|---|---|
| **에이전트 루프** | 가져오기, 턴/스텝 로그, 어시스턴트 스트림 조립, 도구 스케줄링, 취소, 스텝 제한, 압축 압력, `request/header` 엔벨로프 기록. |
| **세션** | V4 물리 JSONL과 V0→V4 마이그레이션, surface op, `deriveMessages`, 폐기 가능한 SQLite/FTS5 쿼리 인덱스. |
| **도구** | `read`/`write`/`edit`/`apply_patch`/`glob`/`grep`, `bash` 계열, 웹 가져오기/브라우저, 스킬, 할 일, 목표, PTC 스크립트, 하위 에이전트, 팀 도구. |
| **안전** | 권한 프리셋, 승인 프롬프트, 샌드박스 제공자, 집계된 거부, 업스트림과 정확히 일치하는 오류 엔벨로프. |
| **모델** | DeepSeek Messages 와이어 형식(텍스트, 도구, `dsh_*` 확장)과 사용자 지정 base URL을 지원하는 OpenAI 호환 Chat Completions. |
| **플러그인** | JSON-RPC 기반 Cordis plugin-host sidecar, 플러그인 마켓/설치 수명 주기, 플러그인 브리지. |
| **통합** | MCP, LSP, Feishu/WeCom 계정, 음성 인식, 읽어주기, forge 제공자(GitHub/GitLab), worktree. |
| **데스크톱** | 네이티브 단축키, 파일 끌어다 놓기, 디렉터리 선택기, 업데이터 연결점, 딥 링크, 플랫폼별 설치 프로그램. |

## 빠른 시작

**필수 조건:** Rust 1.89+(edition 2024), sidecar와 프런트엔드용 Node 24, 데스크톱 앱을 빌드할 때는
[Tauri Linux 의존성](https://tauri.app/start/prerequisites/).

```sh
# npm 설치
npm install -g dsh-cli-rust
npm install -g dsh-desktop-app-rust
dsh-desktop install
```

```sh
# Rust 워크스페이스와 CLI
cargo build --workspace
cargo build -p dsh-cli --release        # target/release/dsh

# 플러그인 sidecar
pnpm -C sidecar/plugin-host build
pnpm -C sidecar/plugin-host test

# 데스크톱(debug 번들)
cargo tauri build --debug

# Run from Cargo (no bundler)
cargo run --bin dsh-desktop-app
```

```sh
# 헤드리스 작업
dsh --profile headless "summarize this repository"

# 루프백 웹 호스트
dsh --profile web

# SDK 프로필(개행 JSON-RPC)
dsh --profile sdk
```

`vendor/dsh-frontend`의 내장 클라이언트는 미리 빌드된 `dist`를 포함합니다. 이를 다시 빌드하려면 업스트림
앱 진입점이 필요하며, 알려진 제한으로 [`REPORT.md`](REPORT.md)에 기록되어 있습니다.

## 워크스페이스 구조

| 경로 | 내용 |
|---|---|
| `crates/` | 67개 Rust 크레이트: 호스트, CLI, 세션, 도구, LLM 어댑터, 플러그인, 커넥터, 데스크톱, 웹. |
| `desktop/` | Tauri 2 앱, 플랫폼 설정, 기능(capability), 설치 프로그램. |
| `sidecar/plugin-host/` | Node + Cordis 플러그인 호스트와 dist 출력, 테스트. |
| `vendor/dsh-frontend/` | 웹 호스트와 데스크톱 호스트가 제공하는 고정 React 클라이언트. |
| `compat/` | 녹화된 fixture, 동등성 매트릭스, oracle 스크립트. |
| `tests/` | Playwright 브라우저 spec과 데스크톱 e2e 스위트. |
| `rust/app-cases/` | 녹화된 `rust-anything` 리플레이 코퍼스. |
| `scripts/`, `tools/` | 설치, 릴리스 검증, mock LLM, 브라우저 호스트 보조 도구. |

## 품질 게이트

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo nextest run --workspace
cargo deny check
cargo audit
npx playwright test
rust-anything app replay . --build "target/release/dsh"
```

| 게이트 | 현재 결과 |
|---|---|
| 워크스페이스 검사 + clippy | 통과 |
| Rust 테스트 | 통과(병렬 부하 플레이크 관련 참고는 `REPORT.md`) |
| Playwright 동등성 스위트 | 51개 spec 통과 |
| `rust-anything app` 리플레이 | 211 / 211 케이스 |
| 데스크톱 debug 번들 | AppImage + deb 빌드 |
| Forge 어댑터, 커넥터, 음성, 문서 | 이식 및 연결 완료 |

## 문서

| 문서 | 목적 |
|---|---|
| [`HANDOFF.md`](HANDOFF.md) | 현재 wave 상태, 환경 메모, 다음 작업. |
| [`PORT_MAP.md`](PORT_MAP.md) | 단위별 이식 상태와 증거. |
| [`DECISIONS.md`](DECISIONS.md) | oracle 대비 모든 명시적 편차. |
| [`REPORT.md`](REPORT.md) | 동등성 요약, 검증 증거, 연기된 작업. |
| [`RULES.md`](RULES.md) · [`GLOSSARY.md`](GLOSSARY.md) | 작업 규칙과 도메인 용어집. |
| [`NOTICE`](NOTICE) | 업스트림 귀속과 라이선스 세부 정보. |

---

## 연락처

<div align="center">

<img src="images/me.jpg" alt="메인테이너 프로필 사진" width="160" />

**@long12310225** · 메인테이너

[GitHub](https://github.com/long12310225) · [Email](mailto:375102274@qq.com)

</div>

## 라이선스

[MIT License](LICENSE)로 배포됩니다. 이 이식은 MIT 라이선스의 업스트림 DeepSeek Harness를 기반으로
합니다. 전체 귀속 정보는 [NOTICE](NOTICE)를 참조하세요.
