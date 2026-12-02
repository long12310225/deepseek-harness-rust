# Port Map

Single source of truth for wave/unit status. Claim a unit by appending
`claimed by <agent-id> <date>` to its status. Do not mark done until the wave
gate passes and the evidence is linked in `HANDOFF.md`.

Status values: `open`, `claimed`, `in-progress`, `done`, `blocked`.

## Wave 0 - Foundation and toolchain

| Unit | Status | Evidence |
|---|---|---|
| W0.1 Cargo workspace + toolchain config | done | `cargo check --workspace` |
| W0.2 All crate placeholders | done | 36 crates |
| W0.3 Governance docs | done | this file, `HANDOFF.md`, `DECISIONS.md`, `RULES.md`, `GLOSSARY.md` |
| W0.4 Vendored rust-anything skill | done | `.kilo/skills/rust-anything` |
| W0.5 Toolchain install and versions | done | `.kilo/TOOLS.md`; deny/audit/fmt/clippy/nextest pass |
| W0.6 Sidecar plugin-host shell | done | `pnpm -C sidecar/plugin-host test` |
| W0.7 Tauri 2 empty shell | done | `cargo tauri build --debug` produced AppImage + deb |
| W0.8 Vendored React frontend | done | `vendor/dsh-frontend/dist` loaded by Tauri |
| W0.9 Baseline headless/SDK recordings | done | 211 `app` cases + paced SDK fixture |

## Wave 1 - Types, session, persistence

| Unit | Status |
|---|---|
| W1.1 `dsh-types` domain model | done |
| W1.2 Session header/envelope/JSONL read-write | done (append validation deferred to Wave 3) |
| W1.3 surfaceOp + deriveMessages | done (plugin projections deferred to Wave 4) |
| W1.4 V0-V4 JSONL read/migrate/write | done |
| W1.5 SQLite session query index | done |
| W1.6 241-fixture round-trip gate | done (all 497 fixture files match the oracle) |

## Wave 2 - LLM adapters

| Unit | Status |
|---|---|
| W2.1 `dsh-llm` core traits + retry + token meter | done |
| W2.2 DeepSeek Messages wire adapter | done (text/tools + `dsh_*` v1; image/file bytes depend on Wave 7 attachments) |
| W2.3 OpenAI-compatible/pi-ai adapter | done for Chat Completions + custom base URL (model discovery deferred) |
| W2.4 Replay/mock adapter | done |

## Wave 3 - Tools, agent loop, CLI

| Unit | Status |
|---|---|
| W3.1 Tool registry + schema subset + pipeline | done |
| W3.2 Agent registry + agent loop | done (core loop; inbox splicing/subagent parity deferred) |
| W3.3 System prompt assembly | done |
| W3.4 Headless CLI | done (curated recorded cases pass) |
| W3.5 SDK/sdk-minimal JSON-RPC server | done (functional; exact event parity deferred) |

## Wave 4 - Base tools

| Unit | Status |
|---|---|
| W4.1 fs tools: read/write/edit/apply_patch/glob/grep | done |
| W4.2 bash/pwsh/PTY + background jobs | in-progress (foreground bash, background jobs + job tools done; persistent shell/PTY next) |
| W4.3 todo/goal/plan/skill/ask_user | in-progress (skill tool done; todo/goal/plan/ask_user next) |
| W4.4 web_search/web_fetch | in-progress (web_fetch done; search provider next) |
| W4.5 MCP client/resources | in-progress (stdio initialize/list/call done; registry/resources next) |
| W4.6 subagents + team board | in-progress (fork/seed, registry, team board done; child execution/control next) |
| W4.7 compaction/pruning/image offload/spill | in-progress (deterministic tool-result pruner done; model compaction/image offload/spill next) |
| W4.8 optional tools | open |

## Wave 5 - Permissions, sandbox, workspace

| Unit | Status |
|---|---|
| W5.1 Permission presets and approvals | in-progress (read-only/workspace-write/danger presets + tool guard done; approval prompts next) |
| W5.2 macOS sandbox-exec | open |
| W5.3 Linux bwrap/landlock | in-progress (bwrap/landlock detection + command wrapping done; shell wiring next) |
| W5.4 fs/shell/workspace environment | in-progress (workspace confinement + DSH_* env done; sandbox wiring next) |
| W5.5 Cancellation and process-tree cleanup | in-progress (cancellation tokens + kill_on_drop done; process-tree sweep next) |

## Wave 6 - Web host and Tauri desktop

| Unit | Status |
|---|---|
| W6.1 Web RPC/WS protocol | in-progress (`/api/<ns>/<method>` shape, health, session/list, remote.mux echo; Typert method set next) |
| W6.2 Static frontend + auth + multipart | in-progress (static + SPA fallback + bearer auth + WS done; multipart/stream methods next) |
| W6.3 Tauri host/sidecar lifecycle | in-progress (Tauri starts Rust web host and loads vendored client; sidecar supervision next) |
| W6.4 Native capabilities | open |
| W6.5 Onboarding/API key gate | open |
| W6.6 Playwright parity suite | open |

## Wave 7 - Plugin system and market

| Unit | Status |
|---|---|
| W7.1 Full Cordis sidecar | open |
| W7.2 Rust <-> sidecar JSON-RPC bridge | open |
| W7.3 pnpm plugin install/repair | open |
| W7.4 Market UI and compatibility | open |
| W7.5 Hot reload | open |

## Wave 8 - Settings, credentials, account, telemetry

| Unit | Status |
|---|---|
| W8.1 Settings service and UI | open |
| W8.2 Credentials/keychain | open |
| W8.3 DeepSeek account login | open |
| W8.4 Model catalog and defaults | open |
| W8.5 Telemetry and privacy | open |

## Wave 9 - Optional and experimental packages

| Unit | Status |
|---|---|
| W9.1 PTC runtime/workflow | open |
| W9.2 browser-use/computer-use | open |
| W9.3 Office/LSP/terminal/worktrees/voice/connectors/forge | open |
| W9.4 Platform downgrade matrix | open |

## Wave 10 - Packaging, updates, release

| Unit | Status |
|---|---|
| W10.1 macOS dmg / Linux AppImage+deb | open |
| W10.2 Signing, notarization, updater feed | open |
| W10.3 CLI install, PATH, `dsh://` | open |
| W10.4 Licenses, NOTICE, docs | open |

## Wave 11 - Windows

| Unit | Status |
|---|---|
| W11.1 ConPTY and Windows sandbox | open |
| W11.2 NSIS/MSI packaging and updates | open |
| W11.3 Windows CI and manual acceptance | open |
