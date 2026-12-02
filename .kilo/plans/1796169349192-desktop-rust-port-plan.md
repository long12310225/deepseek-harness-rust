# DeepSeek Harness Rust 桌面版实施计划

## 0. 目标与已确认决策

把 `/e/work/github/deepseek-harness` 的产品行为迁移到 `/e/work/my_github/deepseek-harness-rust`：

- **交付形态**：Tauri 2 桌面应用 + `dsh --profile headless` + `dsh --profile sdk` / `sdk-minimal`。不交付独立 `dsh web`，不实现 ACP。
- **最终范围**：官方桌面默认组合的全部能力（agent loop、会话、LLM、工具、MCP、子代理、压缩、权限/沙箱、插件市场、桌面 UI、账号/设置/遥测、可选与 experimental 包）。分波推进，做完为止。
- **兼容级别**：协议与行为兼容。兼容 CLI/SDK 协议、Session 格式、DeepSeek wire、Web RPC/WS、工具 schema、`$DSH_HOME` 布局和公开 Cordis 插件 API；不保证旧插件依赖内部实现的部分。
- **UI 复用**：保留原 React Web Client，固定上游 commit 后 vendored 到本仓库；Tauri WebView 通过本机 loopback HTTP/WS 加载它。
- **插件市场**：随包携带 Node sidecar，运行原 Cordis/TS 插件；Rust 核心通过 JSON-RPC 暴露服务、事件、工具和命令。
- **平台**：macOS（arm64/x64）+ Linux x86_64 先行；Windows x64 作为后续独立波次。
- **参考源（只读）**：`/e/work/github/deepseek-harness`，固定 commit `841f76d3c51966375ebed9b25512ebce4ac02079`。
- **迁移工具**：`/e/work/github/rust-anything`，固定 commit `cca76873d2c3bd7a5becbb8f7e522588ff59aa07`。

“完成”定义：第 0–11 波的门禁全部通过，且 `PORT_MAP.md` 中不存在 open/claimed 单元。

---

## 1. 非目标与硬边界

- 不修改 `/e/work/github/deepseek-harness`；只读取、构建、录制。
- 不交付浏览器版 `dsh web`、ACP、Electron 外壳；桌面内部的 Web 服务仅监听 loopback，供 Tauri WebView 使用。
- 不追求 Rust 内部结构与 TS 包一一对应；以外部行为和数据格式为准。
- 不承诺加载依赖 Node 内部模块、monkey-patch 核心包、绕过公开 `ctx.*` API 的旧插件。
- 不把真实 API Key 写入仓库；所有 CI 用 mock/replay，真实 e2e 仅在显式设置 `DEEPSEEK_API_KEY` 时运行。

---

## 2. 总体架构

```text
┌────────────────────────────────────────────────────────────┐
│ Tauri 2 窗口                                                │
│  vendored React Web Client (Vite dist)                     │
│     │  HTTP /api/*, WS /api/remote.mux, session streams     │
├─────┼──────────────────────────────────────────────────────┤
│ Rust dsh-desktop                                            │
│  - 启动/停止 Host、Node sidecar、原生菜单/托盘/深链          │
│  - 原生能力：目录选择、open-in-app、剪贴板、通知、更新        │
├─────┼──────────────────────────────────────────────────────┤
│ Rust dsh-host (core)                                        │
│  session │ agent-loop │ llm │ tools │ fs │ shell │ sandbox  │
│  mcp │ subagent │ compaction │ jobs │ skill │ settings      │
│  permissions │ account │ telemetry │ workspace              │
│     │  stdio JSON-RPC (Cordis bridge)                       │
├─────┼──────────────────────────────────────────────────────┤
│ Node sidecar (plugin-host)                                  │
│  vendored Cordis + 官方插件 shim + 第三方 TS 插件             │
│  pnpm 安装/升级插件；插件工具/命令/事件/设置/客户端模块       │
└────────────────────────────────────────────────────────────┘
```

核心原则：

1. **Session 是唯一上下文来源**：模型可见内容必须能从 Session 日志重建。
2. **一切注册都是 effect**：Rust 服务注册/事件监听/工具注册都可反向释放；sidecar 桥接同样支持 dispose。
3. **跨进程只有两个稳定边界**：JSON-RPC（SDK/插件桥）和 Web RPC/WS（UI）。其余用 Rust trait。
4. **桌面 UI 只认协议**：Rust 实现原 Web 协议后，React 前端无需改业务代码即可运行。

### Rust workspace 规划

| Crate | 职责 |
|---|---|
| `dsh-types` | ContentBlock、Message、ToolSchema、Usage、错误、branded ID、时间/JSON 工具 |
| `dsh-session` | V4 事件日志、surface/deriveMessages、投影、JSONL 持久化、V0→V4 迁移 |
| `dsh-session-query` | SQLite 索引、列表/搜索/导出、冷读取 |
| `dsh-llm` | Adapter trait、StreamChunk、BlockAssembler、retry、token meter |
| `dsh-llm-deepseek` | DeepSeek Messages wire + `dsh_*` 扩展 + 推理/用量/SSE |
| `dsh-llm-openai` | OpenAI-compatible / pi-ai 路由、模型发现、自定义 baseURL |
| `dsh-llm-replay` | 录制流回放与 mock provider（测试用） |
| `dsh-tools` | 工具注册表、JSON Schema 子集、pre/execute/post 流水线、展示元数据 |
| `dsh-agent` | Agent 句柄、registry、inbox、`agent/*` 事件 |
| `dsh-agent-loop` | turn/step 生命周期、取消、注入、重试、子代理派发 |
| `dsh-fs` / `dsh-fs-sandbox` | 文件服务、观察策略、补丁、沙箱写根 |
| `dsh-shell` / `dsh-subprocess` | bash/pwsh、持久 PTY、后台任务、环境变量 |
| `dsh-sandbox` | macOS sandbox-exec、Linux bwrap/landlock、策略与审批 |
| `dsh-mcp` | MCP client、resources、工具发现、连接生命周期 |
| `dsh-skill` | skill 发现、加载、上游 skill 兼容 |
| `dsh-compaction` | 上下文压缩、tool result 裁剪、image offload |
| `dsh-subagent` / `dsh-team` | 子代理、fork、控制、共享任务板 |
| `dsh-jobs` / `dsh-schedule` | 后台任务、定时任务 |
| `dsh-settings` / `dsh-credentials` / `dsh-account` | 设置、钥匙串、DeepSeek 登录/OAuth |
| `dsh-telemetry` | OTel、匿名身份、反馈 |
| `dsh-web` | 原 Web RPC/WS 协议、静态前端、token/cookie、multipart、流 |
| `dsh-host` | profile/bundle/patch 组合、启动、服务装配、HANDOFF 生命周期 |
| `dsh-cli` | headless、sdk、sdk-minimal 三个入口 |
| `dsh-plugin-bridge` | Rust ↔ Node sidecar JSON-RPC、服务代理、事件/工具桥 |
| `dsh-desktop` | Tauri commands、窗口、菜单、托盘、深链、更新、sidecar 管理 |

前端与 sidecar：

- `vendor/dsh-frontend/`：固定上游 commit 的 `apps/web`、`packages/client/*`、`packages/bundle/web-app` 及构建闭包；只做最小适配（启动注入、Tauri 环境标记）。
- `sidecar/plugin-host/`：TypeScript + Cordis，负责插件安装、加载、事件/工具/命令注册和客户端模块清单。
- `compat/`：rust-anything 录制/回放输入、Session/LLM/Web RPC 夹具、录制代理。
- `desktop/`：Tauri 配置、图标、安装器、签名/更新脚本。

---

## 3. 仓库布局

```text
deepseek-harness-rust/
  Cargo.toml                     # workspace
  rust-toolchain.toml
  crates/                        # 上表
  desktop/                       # Tauri app + bundle 配置
  sidecar/plugin-host/           # Node Cordis host（pnpm）
  vendor/dsh-frontend/           # pinned React/Web Client 源码
  vendor/upstream/               # 必要 shim/类型/许可证，不复制整个原仓库
  compat/
    inputs/                      # headless/SDK/Web RPC 输入
    fixtures/                    # session/LLM/Web 夹具
    oracle/                      # 构建/录制脚本
    web-proxy/                   # 记录/回放 Web RPC/WS 的代理
  rust/app-cases/                # rust-anything app record/replay 的默认输出目录
  tools/mcp/                     # 当前目录内安装的 MCP 依赖
  .kilo/skills/rust-anything/    # vendored skill
  kilo.json                      # MCP/skills 配置
  PORT_MAP.md  DECISIONS.md  GLOSSARY.md  RULES.md  HANDOFF.md
  AGENTS.md
```

---

## 4. 必须保持的兼容契约

### 4.1 CLI

- `dsh --profile headless "task"`：任务来自参数或 stdin（`-`/缺省），空任务报错；stdout 只输出最终答案；stderr 只输出 `dsh:` 诊断；退出码 0/1 语义；`--json` NDJSON 事件流；`--session-id` 恢复规则。
- `dsh --profile sdk` / `sdk-minimal`：stdio JSON-RPC 新行分帧，stdout 纯净；方法、通知、错误码与 `packages/sdk/protocol/src/types.ts` 一致。
- `--help`、未知参数、缺失参数、空白任务、终端/管道判定、启动失败输出必须逐项对齐。

### 4.2 Session 与持久化

- 当前 writer 为 V4；读取 V0–V4，写入 V4；文件名 `session.jsonl` / `session.vN.jsonl[.zstd]`；不可覆盖/删除已提交代。
- Header、事件 envelope、`surfaceOp`、`assistant/message` 嵌入流、`assistant/attempt`、`request/header`、`request/context`、turn/step/tool 事件、`ignorable`、`sourceEventSeqs` 完整兼容。
- `deriveMessages()` 规则：user/assistant/tool/result；空 assistant 跳过；投影不改变节点成员。
- SQLite 查询索引可重建；列表/搜索/导出结果与原文一致（排序、游标、分页）。

### 4.3 LLM

- DeepSeek Messages API（`/v1/messages`，SSE），而不是假定 OpenAI Chat Completions。
- 请求头：`user-agent`、`x-deepseek-harness-user-id`、`session-id`、`compact`、`session-type`、`subagent-parent-session-id`。
- 请求体扩展：`dsh_plugin_packages`、`dsh_session_log` 的版本、字段、acceptance watermark。
- 流式 chunk、reasoning、usage、finish reason、retry、idle timeout、取消语义。
- OpenAI-compatible/pi-ai 路由用于自定义 provider；模型目录是建议性的，不阻断未列出模型。

### 4.4 工具

- 工具名、JSON Schema、description、错误文本、结果 content、`tool/result` 持久化字段必须对齐。
- 强制执行原版 JSON Schema 子集；`oneOf`、`enum`、`const`、`additionalProperties` 等行为一致。
- 展示元数据（generic/terminal/diff/search/read/web card）与 `presentCall`/`presentResult` 语义对齐。
- 工具执行流水线顺序：pre-execute → approval → guards → execute → post-execute → result。

### 4.5 Web

- React 客户端使用的 `/api/<namespace>/<method>`（Typert Remote）、`/api/remote.mux` WebSocket、session follow/observe/state 流、attachment/binary multipart、index injection、token/cookie 认证。
- 启动 URL、Host/Origin 校验、403/401/503、gzip、TLS 行为与原文一致。
- 不实现 `dsh web` 启动器；测试模式下 Rust Host 可在 loopback 启动同一 Web 服务。

### 4.6 插件

- Sidecar 使用原 Cordis 语义：service、typed event、waterfall/parallel/emit/bail、effect dispose、scope。
- 支持公开扩展点：`ctx.tools.register`、`ctx.commands`、`ctx.settings`、`ctx.on/emit`、`ctx.effect`、`ctx.fs/shell/llm` 读取、客户端模块注册。
- 不保证：直接替换核心服务实现、依赖未导出内部符号、依赖 Node 进程内全局状态的插件。

### 4.7 文件布局

- 默认 `$DSH_HOME`（`~/.dsh` 或环境变量）与原文一致；`profiles/desktop`、`sessions`、`attachments`、`settings`、`credentials`、`plugins` 路径兼容。
- 首次读取只读；写入前备份；遇到更高版本/不可读格式时拒绝覆盖。

---

## 5. 技术与依赖选择

- Rust edition 2024，MSRV 1.85；`rust-toolchain.toml` 固定 stable。
- 异步：`tokio`；取消：`tokio-util::CancellationToken`；trait 对象：`async-trait`。
- 序列化：`serde`/`serde_json`（需要顺序处用 `indexmap`）；schema：`schemars` + 自实现子集校验。
- HTTP/WS：`axum`、`tower-http`、`tokio-tungstenite`、`reqwest`（rustls）、`eventsource-stream`。
- 持久化：`rusqlite`（bundled SQLite，`spawn_blocking`）、`zstd`；文件监听：`notify`。
- PTY/进程：`portable-pty`、`tokio::process`；Unix 信号：`nix`/`libc`。
- MCP：优先 `rmcp`；若协议覆盖不足，按 SDK 协议实现 stdio/HTTP client。
- 设置/凭据：`serde` + 原子写；`keyring`（macOS Keychain / Linux Secret Service）。
- 日志：`tracing` + `tracing-subscriber`，只写 stderr；stdout 留给协议。
- Tauri：`tauri` 2、`tauri-plugin-dialog`、`tauri-plugin-shell`、`tauri-plugin-store`、`tauri-plugin-updater`（按需）。
- 前端：保留 React 19 + Vite；sidecar：Node 24 + TypeScript + esbuild。
- 测试：`cargo-nextest`、`cargo-llvm-cov`、`cargo-deny`、`cargo-audit`、Playwright、rust-anything mock/replay。

---

## 6. 技能 / MCP / 工具安装（第 0 波先做）

目标：把需要的技能和 MCP 固定在当前仓库，不依赖全局漂移。

1. 安装迁移工具：
   ```sh
   cargo install --path /e/work/github/rust-anything --locked
   rust-anything doctor
   ```
   记录 `rust-anything --version` 到 `.kilo/TOOLS.md`。

2. Vendored skill：
   ```sh
   mkdir -p .kilo/skills
   cp -R /e/work/github/rust-anything/skills/rust-anything .kilo/skills/
   ```
   Kilo 会从 `.kilo/skills/<name>/SKILL.md` 发现。

3. 当前目录内安装 MCP 依赖：
   ```text
   tools/mcp/package.json
     dependencies:
       @upstash/context7-mcp
       @playwright/mcp
       mcp-language-server        # 用于 rust-analyzer；若不可用则跳过
   ```
   ```sh
   pnpm -C tools/mcp install
   npx playwright install
   ```

4. `kilo.json`（项目级）：
   ```jsonc
   {
     "$schema": "https://app.kilo.ai/config.json",
     "skills": { "paths": ["./.kilo/skills"] },
     "mcp": {
       "rust-anything": {
         "type": "local",
         "command": ["rust-anything", "mcp"],
         "enabled": true
       },
       "context7": {
         "type": "local",
         "command": ["node", "tools/mcp/node_modules/@upstash/context7-mcp/dist/index.js"],
         "enabled": true
       },
       "playwright": {
         "type": "local",
         "command": ["node", "tools/mcp/node_modules/@playwright/mcp/cli.js"],
         "enabled": true
       }
     }
   }
   ```
   实际入口以安装后的 `package.json` `bin` 为准；安装后校正路径。

5. Rust/Tauri 工具链：
   ```sh
   rustup component add rustfmt clippy rust-src
   cargo install cargo-nextest cargo-deny cargo-audit cargo-llvm-cov tauri-cli
   ```
   macOS 需要 Xcode CLT；Linux 需要 `webkit2gtk-4.1`、`libappindicator3`、`librsvg2`、`patchelf` 等 Tauri 依赖。

6. 在 `AGENTS.md` 写入本仓库的构建/测试/门禁命令，并要求后续 agent 先读 `PORT_MAP.md`、`HANDOFF.md`、`DECISIONS.md`、`RULES.md`。

---

## 7. 兼容性录制与门禁

### 7.1 Oracle

- 原仓库固定 commit；优先 `pnpm install && pnpm run build`，失败时用 `npx @deepseek-ai/dsh@0.2.3-alpha.3` 作为 oracle。
- LLM 不依赖真实 Key：用原版 mock server 或 `dsh-llm-replay`，固定 seed/脚本；必要时在 `compat/oracle/` 启动本地 mock。
- 每个录制写明 oracle 版本、commit、mock 脚本、环境变量。

### 7.2 Headless / SDK 黑盒用例

`app record` 没有通用 `--env` 开关；每个用例的 `env` 写在 `--inputs` JSONL 里，或用 `env` 命令包住被测命令。

```sh
# 原始 headless：任务、stdin、空任务、--json、--session-id、错误路径
# compat/inputs/headless.jsonl 每行:
# {"name":"hello","args":["--profile","headless","say hi"],"env":{"DEEPSEEK_BASE_URL":"http://127.0.0.1:PORT/v1","DEEPSEEK_API_KEY":"mock-key","DSH_HOME":"/tmp/dsh-oracle-home"}}
rust-anything app record /e/work/my_github/deepseek-harness-rust \
  --name dsh-headless \
  --inputs compat/inputs/headless.jsonl \
  -- pnpm --dir /e/work/github/deepseek-harness dsh

# 原始 SDK：stdin 发送 JSON-RPC，stdout 录制帧
# compat/inputs/sdk.jsonl 的 env 同样携带 mock base URL / key / DSH_HOME
rust-anything app record /e/work/my_github/deepseek-harness-rust \
  --name dsh-sdk \
  --inputs compat/inputs/sdk.jsonl \
  -- pnpm --dir /e/work/github/deepseek-harness dsh
```

Rust 侧：

```sh
rust-anything app replay /e/work/my_github/deepseek-harness-rust \
  --build "target/release/dsh"
```

### 7.3 Session / LLM 夹具

- 直接复用原仓库 `snapshots/session`、`snapshots/sdk` 作为读取/迁移夹具。
- 新增 `compat/fixtures/llm/*.jsonl`：从 mock/replay 录制成功、失败、重试、取消、工具调用、reasoning、max-tokens。
- Session 门禁：读入所有历史格式 → 迁移到 V4 → 再写出 → 结构与原 writer 语义一致；`deriveMessages()` 对齐。

### 7.4 桌面 UI / Web RPC

- `compat/web-proxy`：位于原 React UI 与原 Host 之间，录制 HTTP/WS 帧；对 Rust Host 回放，验证 `/api`、session follow、index injection、attachment。
- Playwright 直接访问 Rust Host 的 loopback 测试端口（同一套 React dist），做 DOM/ARIA/交互断言；像素截图只作辅助。
- Tauri 专属能力（菜单、托盘、深链、目录选择、更新）用 Tauri WebDriver/manual smoke 单独验证。

### 7.5 每波通用门禁

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo nextest run --workspace
cargo deny check
cargo audit
pnpm -C vendor/dsh-frontend test
pnpm -C vendor/dsh-frontend build
pnpm -C sidecar/plugin-host test
pnpm -C sidecar/plugin-host build
cargo tauri build --debug
npx playwright test
rust-anything app replay /e/work/my_github/deepseek-harness-rust --build "target/release/dsh"
```

任何 `unsafe` 仅允许出现在 `dsh-sandbox`/`dsh-desktop` 的受审计模块，必须带 `// SAFETY:` 说明，并由 `cargo-deny`/review 检查。

---

## 8. 分波实施

### 第 0 波：基础与工具链

- 初始化 Cargo workspace、`rust-toolchain.toml`、`rustfmt.toml`、`clippy.toml`、`deny.toml`、`.gitignore`、CI（macOS + Linux）。
- 创建所有 crate 的占位 `lib.rs`，保证 `cargo check --workspace` 通过。
- 创建 Tauri 2 空壳，能启动、加载占位页面、退出；`cargo tauri build --debug` 通过。
- Vendored 前端：按固定 commit 复制 `apps/web` + 客户端构建闭包；先构建原 dist 并让 Tauri 加载。
- Sidecar 空壳：Node + TypeScript + Cordis，stdio JSON-RPC 握手；Tauri 能启动/停止。
- 建立 `PORT_MAP.md`、`DECISIONS.md`、`GLOSSARY.md`、`RULES.md`、`HANDOFF.md`、`AGENTS.md`。
- 安装第 6 节技能/MCP/工具链；记录版本。
- 录制第一批 headless/SDK 基线用例（空任务、简单问答、工具调用、错误）。

验收：workspace 编译；Tauri 空壳启动；前端 dist 加载；sidecar 握手；基线用例可录制。

### 第 1 波：类型、Session、持久化

- `dsh-types`：ContentBlock（text/image/tool-call/tool-result/reasoning/file）、Message、Source、Usage、FinishReason、ToolSchema、HarnessError、branded ID。
- `dsh-session`：Header、事件枚举、append/validate、surfaceOp、deriveMessages、projection、fork/seed、checkpoint。
- JSONL：读取当前代/历史代、V0→V4 迁移、zstd、原子写、generation 选择、拒绝未来版本。
- SQLite 查询索引、附件存储、会话列表/搜索。
- 读取原 `snapshots/session` 全量夹具；建立 round-trip 测试。

验收：全部历史夹具可读/迁移；V4 写出结构对齐；`deriveMessages` 对拍；SQLite 列表/搜索对齐。

### 第 2 波：LLM 适配器

- `dsh-llm`：Adapter trait、StreamChunk、BlockAssembler、retry policy、token meter、取消。
- DeepSeek：`/v1/messages` SSE、headers、`dsh_*` 扩展、reasoning、usage、finish、idle timeout。
- OpenAI-compatible/pi-ai：模型目录、baseURL、api key、header waterfall。
- mock/replay adapter：脚本化成功/失败/断流/429/5xx/stall/malformed。
- 模型选择、reasoning effort、max tokens、模型发现。

验收：录制流回放 100%；mock 场景覆盖重试/取消；请求头与扩展字段对拍。

### 第 3 波：工具注册表、Agent Loop、headless/SDK

- `dsh-tools`：注册表、scope、JSON Schema 子集、执行流水线、展示元数据、超时/取消。
- `dsh-agent` + `dsh-agent-loop`：turn/step、inbox、注入、pre-step/request、工具调用、失败补结果、shutdown。
- `dsh-system-prompt`：section 装配、动态上下文、工具 schema 注入。
- `dsh-cli`：headless 与 sdk/sdk-minimal；参数解析、stdout/stderr/exit、JSON 流、stdin 任务。
- SDK server：initialize/prompt/query/resume/wait/working-directory/shutdown、通知、approval/user-question 桥。

验收：headless/SDK 的 `app replay` 100%；Session 快照对齐；stdout 纯净；错误路径对齐。

### 第 4 波：基础工具集

按原版工具 schema 逐个实现，优先级：

1. `read`、`write`、`edit`、`apply_patch`、`glob`、`grep`（内嵌 ripgrep）。
2. `bash`（前台/持久 PTY）、`pwsh`（Windows 波次）、后台 job 三件套。
3. `todo_write`、goal 工具、plan 工具、skill 工具、`ask_user`。
4. `web_search`、`web_fetch`（DeepSeek Search/Fetch + HTTP）。
5. MCP client/resources 与 MCP 工具发现。
6. `subagent`、`subagent_fork`、`list_agents`、`send_message`、`wait_agent`、Team 任务板。
7. compaction、tool-result pruner、image offload、spill。
8. schedule、session query/list、workspace、terminal、lsp 等可选工具。

每个工具：schema 对拍、成功/失败/取消/截断用例、展示元数据、Session 持久化字段。

验收：每工具录制用例通过；真实多步任务（读→改→跑测试）端到端通过。

### 第 5 波：权限、沙箱、工作区

- permission presets、approval 流程、`ask`/`deny`/`cancel`、额外可写根。
- macOS `sandbox-exec`：读写根、网络、进程限制。
- Linux `bubblewrap` + `landlock`（如可用）：只读根、工作区写、网络隔离。
- `fs` 服务、观察策略、补丁、shell env、working directory、附件/图片。
- 取消/超时/进程树清理。

验收：策略矩阵；逃逸测试；批准/拒绝/取消；子进程清理。

### 第 6 波：Rust Web Host 与 Tauri 桌面

- `dsh-web`：token/cookie、Host/Origin、静态 dist、`/api` RPC、`/api/remote.mux` WS、session follow/state、multipart/binary、gzip、可选 TLS。
- Tauri：启动 Rust Host + sidecar；窗口加载 loopback URL；单实例、深链 `dsh://open`、菜单/托盘/窗口状态。
- 原生能力：目录选择、open-in-app、剪贴板、文件拖拽、通知、系统主题。
- Welcome/onboarding/API key 页面；凭据存在性检查。
- 前端启动注入、client modules、插件资产加载。

验收：React UI 在 Rust Host 上完成登录/聊天/工具卡片/会话列表/设置；Playwright 通过；Tauri 冒烟通过。

### 第 7 波：插件系统与市场

- Node sidecar 完整 Cordis：service/event/waterfall/effect/scope、插件安装/卸载/启用/禁用。
- Rust ↔ sidecar JSON-RPC：服务代理、事件订阅、工具注册/调用、命令、设置、客户端模块清单。
- `pnpm` 插件安装到 `$DSH_HOME/profiles/desktop`；插件管理/修复/锁文件。
- 插件市场 UI、推荐、版本兼容/豁免。
- 热重载：配置/插件变更后重载树。

验收：从 npm 安装并运行真实插件（至少后端工具插件 + UI 插件各一个）；插件工具调用、事件、设置、客户端卡片通过；卸载恢复。

### 第 8 波：设置、凭据、账号、遥测

- settings 服务：命名空间、schema、原子写、迁移、UI 设置页。
- credentials：Keychain/Secret Service、API key/引用、凭据链。
- DeepSeek account：设备/OAuth/PKCE、登录回调、登出、过期。
- 模型目录、默认模型、reasoning effort、会话选择。
- OTel、匿名身份、session-log contributor、feedback、隐私开关。

验收：设置持久化/迁移；mock OAuth；凭据不落日志；遥测默认策略。

### 第 9 波：可选与 experimental 包

- PTC runtime/workflow（可复用 Node sidecar 执行 JS）。
- browser-use（Playwright/CDP）、computer-use（按平台）。
- Office/document 转换与预览、LSP、terminal panel、worktrees、voice/read-aloud、IM/connectors、forge、plugin recommendations、shared-texture 等。
- 每个包按原 README 的能力、schema、事件、UI 卡片实现；不支持的平台显式降级并记录。

验收：逐包 fixture/真实任务；UI 卡片；平台限制写入 `DECISIONS.md`。

### 第 10 波：打包、更新、发布

- macOS dmg（arm64/x64）、Linux AppImage/deb；Tauri bundle 配置。
- 签名/公证/公证钩子；更新 feed、增量/全量、强制更新策略。
- CLI 安装、PATH、`dsh://` 协议、卸载清理。
- 第三方许可证、NOTICE、品牌资源、文档。

验收：干净机器安装/启动/升级/卸载；更新回滚；许可证检查。

### 第 11 波：Windows

- ConPTY、Windows ACL restricted token/Job Object 沙箱、路径/驱动器规则。
- NSIS/MSI 安装器、签名、更新、卸载清理。
- Windows CI + 手工验收。

验收：Windows x64 全门禁；沙箱/PTY/安装器/更新通过。

---

## 9. 持续执行协议

每个新会话/子任务按以下顺序：

1. 读 `HANDOFF.md` → `PORT_MAP.md` → `DECISIONS.md` → `RULES.md`。
2. 在 `PORT_MAP.md` 认领一个 wave/unit（`claimed by <id> <date>`）；同一 wave 内互不依赖的 crate 可交给子代理并行。
3. 先写/更新兼容夹具，再实现；行为以原版为准，不以“更合理”为准。
4. 每个 unit 完成后跑本波门禁，更新 `PORT_MAP.md`、`HANDOFF.md`、`DECISIONS.md`、`RULES.md`。
5. 发现用户行为纠正时立即 `rust-anything rules /e/work/my_github/deepseek-harness-rust --add "<rule>"`（或写入 `RULES.md`），后续 unit 必须遵守。
6. 不因普通进度停下；只在以下情况暂停并询问用户：
   - 需要真实凭据、签名证书、发布服务器、账号权限；
   - 原版行为存在无法从代码/文档判定的产品决策；
   - 外部工具链/网络阻塞且无替代方案。
7. 全部 wave 完成后，运行最终门禁，生成 `REPORT.md`，标记 `PORT_MAP.md` 全部 done。

---

## 10. 风险与缓解

| 风险 | 缓解 |
|---|---|
| 范围极大，容易失焦 | 严格按 wave/门禁推进；`PORT_MAP.md` 单一事实源；每波可独立验收 |
| 原版 alpha 快速变化 | 固定 commit；所有夹具记录版本；升级时先 `app drift` 式重录 |
| Session 格式复杂 | 先读全量历史夹具，再写；round-trip + `deriveMessages` 对拍；禁止静默猜测 |
| LLM 非确定性 | mock/replay + 固定 seed；真实 API 仅作可选 e2e |
| React 前端与 Rust 协议漂移 | vendored 前端固定版本；Web RPC 录制代理；Playwright DOM/ARIA 断言 |
| 插件兼容达不到 100% | 明确公开 API 边界；sidecar 用原 Cordis；对不兼容插件记录原因并提供替代 |
| Tauri 与 Electron 原生能力差异 | 逐项映射（更新/托盘/深链/权限）；无等价能力时文档化降级 |
| 沙箱跨平台 | macOS/Linux 先行；Windows 独立波次；每个平台单独逃逸测试 |
| 供应链/许可证 | 固定依赖版本；`cargo-deny`/`cargo-audit`；保留 MIT/NOTICE；不复制密钥 |

---

## 11. 最终验收清单

- [ ] `cargo fmt` / `clippy -D warnings` / `nextest` / `deny` / `audit` 全绿。
- [ ] headless + sdk + sdk-minimal 的 rust-anything `app replay` 100%。
- [ ] 历史 Session 夹具全部可读/迁移；V4 写出与原文语义一致。
- [ ] DeepSeek 请求头/扩展字段/流事件对拍通过。
- [ ] 全部工具 schema 与录制用例通过；真实多步任务通过。
- [ ] 权限/沙箱矩阵通过；macOS/Linux 逃逸测试通过。
- [ ] React UI 在 Rust Host 上通过 Playwright；Tauri 桌面冒烟通过。
- [ ] 真实插件市场安装/运行/卸载通过（后端 + UI 插件）。
- [ ] 设置/凭据/账号/遥测测试通过；无密钥泄漏。
- [ ] macOS dmg + Linux AppImage/deb 安装/升级/卸载通过。
- [ ] Windows x64 波次全门禁通过。
- [ ] `PORT_MAP.md` 无 open/claimed；`HANDOFF.md` 标记完成；`REPORT.md` 生成。
