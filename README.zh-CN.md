<div align="center">

[English](README.md) · **简体中文** · [日本語](README.ja.md) · [한국어](README.ko.md) · [Русский](README.ru.md) · [Español](README.es.md) · [Français](README.fr.md) · [Deutsch](README.de.md) · [Português (Brasil)](README.pt-BR.md) · [Italiano](README.it.md)

</div>

<div align="center">

<img src="desktop/src-tauri/icons/icon.png" alt="DeepSeek Harness icon" width="128" height="128">

# DeepSeek Harness · Rust

**用 Rust 重写的智能体框架 —— 一个宿主，三端一致，与固定上游逐字节对齐。**

原生 Rust 重写 · 桌面 / CLI / Web 三端一致 · 以只读 oracle 逐项对齐行为

[![CI](https://github.com/long12310225/deepseek-harness-rust/actions/workflows/ci.yml/badge.svg)](https://github.com/long12310225/deepseek-harness-rust/actions/workflows/ci.yml)
[![Rust](https://img.shields.io/badge/Rust-1.89%2B-000000?logo=rust&logoColor=white)](https://www.rust-lang.org/)
[![Tauri](https://img.shields.io/badge/Tauri-2-24C8DB?logo=tauri&logoColor=white)](https://tauri.app/)
[![License](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)

</div>

> DeepSeek Harness Rust 是 [DeepSeek Harness](https://github.com/deepseek-ai/deepseek-harness) 在提交
> `841f76d3c51966375ebed9b25512ebce4ac02079` 上的直接移植。上游源码仅以只读方式作为 oracle，用于
> 校准行为、帮助文本、录制用例和打包事实。本仓库将该表面重新实现为原生 Rust 工作区，包含 Tauri 2 桌面外壳、
> 无头/SDK CLI 以及回环 Web 宿主。

---

## 为什么选择 Rust

| | |
|---|---|
| **一个二进制，多种配置** | `dsh` 可以以 `headless`、`sdk`、`web` 或插件配置运行 —— 无需额外分发运行时。 |
| **真正的并发** | 基于 Tokio 的会话、工具、任务和子进程调度可充分利用所有核心。 |
| **边界处的内存安全** | 插件 sidecar、浏览器桥接和 IPC 协议都处于强类型边界之内。 |
| **Linux 桌面应用** | 使用 Rust Harness Host 与 Web 客户端构建 Tauri 2 Linux 安装包（AppImage/deb）。Windows/macOS 使用官方上游桌面版，本项目不再维护其打包代码。 |
| **可验证的一致性** | 211 个录制应用用例、497 个会话 fixture、51 个浏览器 spec 以及桌面端到端门禁。 |

## 架构

```mermaid
flowchart TB
    subgraph Clients["客户端"]
        Desktop["Tauri 2 桌面<br/>（内置 React 客户端）"]
        CLI["dsh CLI<br/>headless · SDK · web"]
    end

    subgraph Host["Rust 宿主"]
        HOST["dsh-host<br/>启动 / 会话 / SSE"]
        WEB["dsh-web<br/>Typert Remote + mux"]
        LOOP["dsh-agent-loop<br/>轮次 · 工具 · 压缩"]
    end

    subgraph Core["核心"]
        SESSION["dsh-session<br/>V0–V4 JSONL + 迁移"]
        TOOLS["dsh-tools<br/>fs · shell · jobs · web · LSP"]
        GUARD["dsh-permissions<br/>+ dsh-sandbox"]
        LLM["dsh-llm<br/>DeepSeek · OpenAI 兼容"]
    end

    subgraph Extensions["扩展"]
        SIDECAR["plugin-host sidecar<br/>Cordis 插件"]
        MCP["dsh-mcp"]
        CONNECT["飞书 / 企业微信连接器"]
    end

    Desktop -->|回环| WEB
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

## 功能面

| 领域 | 已实现内容 |
|---|---|
| **智能体循环** | 消息导入、轮次/步骤日志、助手流式组装、工具调度、取消、步数上限、压缩压力以及 `request/header` 信封写入。 |
| **会话** | V4 物理 JSONL 与 V0→V4 迁移、surface op、`deriveMessages`，以及可丢弃的 SQLite/FTS5 查询索引。 |
| **工具** | `read`/`write`/`edit`/`apply_patch`/`glob`/`grep`、`bash` 家族、Web 抓取/浏览器、技能、待办、目标、PTC 脚本、子智能体和团队工具。 |
| **安全** | 权限预设、审批提示、沙箱提供方、聚合拒绝以及精确的上游错误信封。 |
| **模型** | DeepSeek Messages 线格式（文本、工具、`dsh_*` 扩展）以及支持自定义 base URL 的 OpenAI 兼容 Chat Completions。 |
| **插件** | 基于 JSON-RPC 的 Cordis plugin-host sidecar、插件市场/安装生命周期以及插件桥接。 |
| **集成** | MCP、LSP、飞书/企业微信账号、语音转文字、朗读、forge 提供方（GitHub/GitLab）以及 worktree。 |
| **桌面** | 原生快捷键、文件拖放、目录选择器、更新器接缝、深度链接以及各平台安装包。 |

## 快速开始

**前置条件：** Rust 1.89+（edition 2024）、用于 sidecar 和前端的 Node 24，以及构建桌面应用时的
[Tauri Linux 依赖](https://tauri.app/start/prerequisites/)。

```sh
# npm 安装
npm install -g dsh-cli-rust
npm install -g dsh-desktop-app-rust
dsh-desktop install
```

```sh
# Rust 工作区与 CLI
cargo build --workspace
cargo build -p dsh-cli --release        # target/release/dsh

# 插件 sidecar
pnpm -C sidecar/plugin-host build
pnpm -C sidecar/plugin-host test

# 桌面（debug 安装包）
cargo tauri build --debug

# 直接用 Cargo 运行桌面端（不打包）
cargo run --bin dsh-desktop-app
```

```sh
# 交互式 CLI
dsh

# 无头任务
dsh --profile headless "summarize this repository"

# 回环 Web 宿主
dsh --profile web

# SDK 配置（换行 JSON-RPC）
dsh --profile sdk
```

`vendor/dsh-frontend` 中的内置客户端自带预构建的 `dist`；重新构建它需要上游应用入口，相关限制记录在
[`REPORT.md`](REPORT.md) 中。

## 本地开发

### 用 Cargo 直接运行桌面端

`dsh-desktop-app` 是普通 Cargo 二进制目标，最快的方式不需要 Tauri 打包器：

```sh
# sidecar 变更后需要重新构建
pnpm -C sidecar/plugin-host build

cargo build -p dsh-desktop-app
cargo run --bin dsh-desktop-app
```

无图形界面的 Linux 主机可在命令前加 `xvfb-run -a`。应用使用 `$DSH_HOME`（默认 `~/.dsh`）。首次启动会初始化 `profiles/web`；可以从界面登录，
或把 `.credentials.yaml` 放到该 home。开发时可用隔离 home：

```sh
DSH_HOME=/tmp/dsh-dev cargo run --bin dsh-desktop-app
```

生成安装包（产物在 `target/debug/bundle/`）：

```sh
cargo tauri build --debug
```

### 运行 CLI、Web 与 SDK

```sh
cargo run -p dsh-cli --bin dsh -- --profile headless "summarize this repository"
cargo run -p dsh-cli --bin dsh -- --profile web
cargo run -p dsh-cli --bin dsh -- --profile sdk
```

发布二进制位于 `target/release/dsh`（`cargo build -p dsh-cli --release`）。

### 测试命令

```sh
# Rust 工作区；--no-fail-fast 避免单个已知并行 flake 掩盖其余结果
cargo test --workspace --all-targets --no-fail-fast

# 已知并行 flake，可单独/串行复现
cargo test -p dsh-mcp --test contract -- --test-threads=1
cargo test -p dsh-plugin-bridge --test sidecar -- --test-threads=1

# sidecar
pnpm -C sidecar/plugin-host build
pnpm -C sidecar/plugin-host test
```

安装 `cargo-nextest` 后优先使用 `cargo nextest run --workspace`。

### 桌面端到端

桌面套件通过 `tauri-driver` + Xvfb 驱动真实 WebKit webview。完整前置条件和每个套件的要求见
[`tests/desktop/README.md`](tests/desktop/README.md)。

```sh
sudo apt-get install -y xvfb webkitgtk-webdriver
cargo install tauri-driver --locked
cargo build -p dsh-desktop-app

# 静态 shell smoke（不需要预置 profile）
xvfb-run -a node tests/desktop/smoke.mjs

# 预置 web profile（terminal、workspace、files、bridge 等）
DSH_DESKTOP_BRIDGE_HOME="$HOME/.dsh" \
  xvfb-run -a node tests/desktop/terminal.mjs
```

`DSH_DESKTOP_BRIDGE_HOME` 只是 e2e 输入：测试 harness 会把其中的 `profiles/web` 软链到临时
`DSH_HOME`，它不是应用的运行 home。

### App replay

重放语料需要 8000 端口的 mock LLM 和 `rust-anything`：

```sh
# 终端 1
node tools/mock-llm/serve.mjs

# 终端 2
cargo build -p dsh-cli --bin dsh
DSH_CASE_BIN='["target/debug/dsh"]' \
  rust-anything app replay . --build "node compat/oracle/case-run.mjs"
```

`DSH_CASE_BIN` 是二进制路径的 JSON 数组；报告写入 `rust/app-cases/replay-report.md`。

### 环境变量

| 变量 | 用途 |
|---|---|
| `DSH_HOME` | Harness home（默认 `~/.dsh`），包含 `profiles/`、会话、设置和凭据。 |
| `DSH_BOOTSTRAP_INSTALL=0` | profile 已准备好的情况下跳过首次初始化。 |
| `DSH_NODE` / `DSH_SIDECAR_NODE` | 桌面 sidecar 与 e2e 使用的 Node 可执行文件。 |
| `DSH_MCP_CONFIG` | Rust CLI 使用的 MCP 服务器 JSON 文件。 |
| `DSH_LSP_CONFIG` | Rust CLI 使用的 LSP 服务器 JSON 文件。 |
| `DSH_SPILL_MAX_INLINE_TOKENS` / `DSH_SPILL_ROOT` | 开启工具结果 spill 并指定存储根。 |
| `DSH_DESKTOP_BRIDGE_HOME` | 仅桌面 e2e 使用的预置 home。 |
| `DSH_DESKTOP_BIN`、`DSH_TAURI_DRIVER`、`DSH_WEBKIT_DRIVER` | 覆盖 e2e 应用/驱动路径。 |

### 已安装插件

插件管理器把已安装 bundle 写入 `$DSH_HOME/profiles/web/package.json` 的
`dsh.profile.bundles`。新启用的客户端插件会触发 sidecar reload 和桌面页面重载
（`/api/boot-revision`），其标签页、菜单和输入框控件无需退出应用即可出现。若插件自己的
manifest 把 MCP 桥接行写成 `disabled: true`（例如 Linux 上的 Windows-MCP），则需要先在
设置中安装依赖并打开插件开关/会话开关；这是插件自身行为，不是宿主没有挂载。

## 工作区结构

| 路径 | 内容 |
|---|---|
| `crates/` | 67 个 Rust crate：宿主、CLI、会话、工具、LLM 适配器、插件、连接器、桌面和 Web。 |
| `desktop/` | Tauri 2 应用、平台配置、能力声明和安装器。 |
| `sidecar/plugin-host/` | Node + Cordis 插件宿主及其 dist 产物和测试。 |
| `vendor/dsh-frontend/` | 由 Web 和桌面宿主提供服务的固定 React 客户端。 |
| `compat/` | 录制的 fixture、一致性矩阵和 oracle 脚本。 |
| `tests/` | Playwright 浏览器 spec 和桌面端到端套件。 |
| `rust/app-cases/` | 录制的 `rust-anything` 重放语料。 |
| `scripts/`、`tools/` | 安装、发布校验、mock LLM 和浏览器宿主辅助工具。 |

## 质量门禁

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo nextest run --workspace
cargo deny check
cargo audit
npx playwright test
rust-anything app replay . --build "target/release/dsh"
```

| 门禁 | 当前结果 |
|---|---|
| 工作区检查 + clippy | 通过 |
| Rust 测试 | 通过（并行负载下的偶发失败说明见 `REPORT.md`） |
| Playwright 一致性套件 | 51 个 spec 通过 |
| `rust-anything app` 重放 | 211 / 211 用例 |
| 桌面 debug 安装包 | AppImage + deb 构建成功 |
| Forge 适配器、连接器、语音、文档 | 已移植并接线 |

## 文档

| 文档 | 用途 |
|---|---|
| [`HANDOFF.md`](HANDOFF.md) | 当前 wave 状态、环境说明和后续动作。 |
| [`PORT_MAP.md`](PORT_MAP.md) | 逐单元移植状态与证据。 |
| [`DECISIONS.md`](DECISIONS.md) | 每一项相对 oracle 的显式偏差。 |
| [`REPORT.md`](REPORT.md) | 一致性总结、验证证据和延后项。 |
| [`RULES.md`](RULES.md) · [`GLOSSARY.md`](GLOSSARY.md) | 工作规则与领域词汇表。 |
| [`NOTICE`](NOTICE) | 上游归属与许可细节。 |

---

## 联系方式

<div align="center">

<img src="images/me.jpg" alt="维护者头像" width="160" />

**@long12310225** · 维护者

[GitHub](https://github.com/long12310225) · [Email](mailto:375102274@qq.com)

</div>

## 许可证

以 [MIT License](LICENSE) 发布。本移植基于 MIT 许可的上游 DeepSeek Harness；完整归属见 [NOTICE](NOTICE)。
