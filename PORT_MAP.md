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
| W3.4 Headless CLI | done (launcher/commander parity; `app replay` 211/211 on the re-recorded corpus) |
| W3.5 SDK/sdk-minimal JSON-RPC server | done (functional; exact event parity deferred) |

## Wave 4 - Base tools

| Unit | Status |
|---|---|
| W4.1 fs tools: read/write/edit/apply_patch/glob/grep | done (oracle contract ported; 52 tests) |
| W4.2 bash/pwsh/PTY + background jobs | done (bash tool family, promotion-on-timeout, job tools, persistent shell; Windows uses the documented state-carry backend, ConPTY path written) |
| W4.3 todo/goal/plan/skill/ask_user | done (`skill`, `todo_write`, the `goal` tool set with its round driver, `exit_plan_mode`, and `ask_user_question` with the fail-closed question service are ported; all but the question/approval host channels wired into the CLI; 67-test interaction crate) |
| W4.4 web_search/web_fetch | done (oracle contract + HTTP fetch and DeepSeek search providers; 86 tests) |
| W4.5 MCP client/resources | done (stdio client, server registry with failure containment, tool discovery/naming, resources tools; streamable-http, OAuth, reconnect loop, on-demand loading deferred with explicit refusals; CLI wiring waits on the profile host, Wave 7) |
| W4.6 subagents + team board | done (real child turns, spawn/fork providers, `subagent`/`subagent_fork`/`list_agents`/`send_message`/`wait_agent`/`interrupt_agent`, seeded-fork cut, settlement notices, Team tools; 58 tests) |
| W4.7 compaction/pruning/image offload/spill | done (pruner, model-driven compaction with pinned prompt/events/surface replacement, image offload, and the `dsh-spill` store/policy; agent-loop listener wiring pending W3.2 seam) |
| W4.8 optional tools | done (`schedule_*` with the RRULE subset + durable store, `list_workspace`/`list_session`/`session_search` over the SQLite index, the six `terminal_*` tools with bounded renderers; delivery runtime and OS-level terminal signals are follow-ups; 80 tests) |

## Wave 5 - Permissions, sandbox, workspace

| Unit | Status |
|---|---|
| W5.1 Permission presets and approvals | done (full preset matrix with file effects, one-shot approval gate wired into the pipeline, escalation pairing, preset/policy session pinning; 21+67+29+52 tests) |
| W5.2 macOS sandbox-exec | done (byte-exact SBPL profile generation in the platform chain; host is Windows so macOS execution is untested — `cfg(target_os="macos")` is compiled in the Linux-target check only) |
| W5.3 Linux bwrap/landlock | done (byte-exact bwrap/Landlock/Seatbelt argument builders, platform chains with probing and caching, confinement plan, denial/runner-failure classifiers, fail-closed `SANDBOX_UNAVAILABLE`; shell executor wraps commands and stamps sandbox facts; Windows ACL rung is W11.1) |
| W5.4 fs/shell/workspace environment | done (write-root fence, shell per-call policy + provider, preset→tool wiring with `--add-dir` grants and escalation approval; Windows degrades explicitly per D-016; fs-side escalation advertisement is the remaining follow-up) |
| W5.5 Cancellation and process-tree cleanup | done (POSIX process-group SIGTERM→grace→SIGKILL sweep with `/proc` liveness, Windows `taskkill /T /F` fallback, `wait_for_exit`/`terminate_for_host_exit`; 7+2 subprocess tests) |

## Wave 6 - Web host and Tauri desktop

| Unit | Status |
|---|---|
| W6.1 Web RPC/WS protocol | done (unary `POST /api/<ns>/<method>` with the client-request envelope, `/api/remote.mux` stream frames + heartbeat, launch-token/cookie auth, index injection, session list/page/state/prompt/follow/observe, approval `$events` round-trip; multipart and the wider method set are W6.2/other owners; 133 tests) |
| W6.2 Static frontend + auth + multipart | done (static/SPA, launch-token/cookie auth, index injection, multipart byte carrier, upload + `/api/file`, credentials/settings RPCs, `__ModuleLoader__` facade + boot graph + `/plugins` bundle/chunk/asset routes fed by a `ClientModuleSource`; serving the real vendored bundles is a follow-up; 215 dsh-web tests) |
| W6.3 Tauri host/sidecar lifecycle | done (backend start/ready/error/stop controller with the oracle restart policy and teardown escalation, owned entry URL, in-process host supervisor + health watch, single-instance owner socket, deep-link routing, menus/tray/window persistence; native dialog rendering awaits a vendored dialog plugin; 113 tests) |
| W6.4 Native capabilities | in-progress (directory pick, open-external, clipboard, notifications, theme markers, window state, boot handshake + injected globals with the oracle refusal texts; file drag-out and Windows native picker deferred) |
| W6.5 Onboarding/API key gate | done (gate state machine over the provider directory/credentials, welcome notice scope, request-time `MISSING_CREDENTIAL`; model catalog RPCs wait on W8.4) |
| W6.6 Playwright parity suite | done (14 tests in tests/e2e against the real Rust host: boot/index/auth, session follow+prompt with the mock LLM, onboarding credentials/settings/model catalog, approval `$events` round-trip; DOM-level product assertions blocked by the missing client-module boot rows below; `dsh-e2e-host` harness crate) |

## Wave 7 - Plugin system and market

| Unit | Status |
|---|---|
| W7.1 Full Cordis sidecar | done (published Cordis 4.2 + Loader boot of a real profile tree, protocol v2 inventory/tools/commands/events/settings/client-modules/install, dispose-before-shutdown; 4 end-to-end sidecar tests) |
| W7.2 Rust <-> sidecar JSON-RPC bridge | done (spawn/supervision, initialize v2, tool installation with dispose, service proxy, events, install/uninstall, crash containment; 15 tests) |
| W7.3 pnpm plugin install/repair | done (sidecar install/uninstall/repair with the oracle argument forms, profile `package.json` + lockfile save/restore, mount-row edits, bundle selection, coded failures; 7 sidecar end-to-end tests) |
| W7.4 Market UI and compatibility | in-progress (compatibility preflight with engines/peer ranges, exact-version exemptions, install/uninstall/repair bridge APIs; market catalog/search/UI and upgrade flow next) |
| W7.5 Hot reload | done (config-file watcher with write stabilization and serialized dirty-loop refresh, fingerprint/bundle gating, reload through the same compose+mount path, `settings/changed`/`plugins/changed`/`config-reload`/`hmr/change` events, failure containment; module replacement needs the internal ESM loader and is reported unavailable; 6 sidecar + bridge delta tests) |

## Wave 8 - Settings, credentials, account, telemetry

| Unit | Status |
|---|---|
| W8.1 Settings service and UI | in-progress (settings service: typed schema projection, redaction, revisions/conflicts, volatile writes, legacy import; UI wiring waits on the profile host; 39 tests) |
| W8.2 Credentials/keychain | in-progress (reference store with oracle precedence keychain→file→env→project-env→user-env, masking, atomic writes, flat-layout migration, keychain seam with no unsafe backend; 50 tests) |
| W8.3 DeepSeek account login | done (OAuth2 authorization-code + PKCE(S256) over a loopback callback, grant/device credential records, expiry/revocation/sign-out, `deepseekAuth` route surface; platform reads deferred to a follow-up unit; 52 tests) |
| W8.4 Model catalog and defaults | done (shipped route/entry metadata, `resolveModelInfo`, reasoning efforts, default selection, context-window seam wired into compaction, JSON extension + `session/modelCatalog` RPC; 25 tests) |
| W8.5 Telemetry and privacy | done (settings-backed consent, privacy switches, canonical event vocabulary with redaction, anonymous identity, batch exporter seam, product-event allow-lists; 48 tests; OTLP transport and per-batch assembler are follow-ups) |

## Wave 9 - Optional and experimental packages

| Unit | Status |
|---|---|
| W9.1 PTC runtime/workflow | done (`run_code` per-call TypeScript body over a Node child with the birpc dispatch protocol, `tool/ptc-dispatch*` session records, the `workflow` step engine and tool, abort/timeout/output limits, exact error texts; 28 tests. Subagent/jobs adapters and the SDK prompt section are composition follow-ups) |
| W9.2 browser-use/computer-use | done (`dsh-browser`: 24 browser-use tools + 6 vision tools over the Playwright Node helper with byte-pinned result frames and ARIA snapshots, screenshot limits, exclusive provider registry; computer-use tools with the platform matrix and fail-closed `CUA_UNAVAILABLE`; 40+2 tests. Native CUA helpers are out of scope) |
| W9.3 Office/LSP/terminal/worktrees/voice/connectors/forge | open |
| W9.4 Platform downgrade matrix | open |

## Wave 10 - Packaging, updates, release

| Unit | Status |
|---|---|
| W10.1 macOS dmg / Linux AppImage+deb | done (Tauri base + platform bundle configs with icons/resources/Info.plist deep-link scheme, desktop template, icon set script; a real macOS/Linux builder run is still unverified — tauri-cli is not on this host) |
| W10.2 Signing, notarization, updater feed | done (Tauri updater config + artifact signing placeholders, the updater seam in `dsh-desktop` with phases/feed headers/localized copy, `scripts/make-update-feed.mjs`, `scripts/verify-release.sh`, the release workflow with credential-gated macOS sign/notarize, Linux and Windows jobs; real certificates/TAURI signing key and the updater plugin/MSRV decision remain) |
| W10.3 CLI install, PATH, `dsh://` | done (install/uninstall scripts with atomic link + install record + PATH guidance, macOS lsregister / Linux xdg-mime deep-link registration, Windows notes; live-tested under WSL) |
| W10.4 Licenses, NOTICE, docs | done (root LICENSE + NOTICE with upstream attribution, docs/install.md, packaging CI job validating configs and scripts) |

## Wave 11 - Windows

| Unit | Status |
|---|---|
| W11.1 ConPTY and Windows sandbox | done (ACL restricted-token runner `windows-acl-run` with capability SIDs, write-root DACLs + Low integrity label, kill-on-close Job, Partial enforcement per the oracle; real ConPTY backend with protocol replies, sanitizer, resize and kill; 10 real-confinement sandbox tests + 5 ConPTY tests; `windows-acl-run.exe` must ship beside `dsh.exe`) |
| W11.2 NSIS/MSI packaging and updates | done (NSIS per-user installer + MSI with a fixed WiX upgrade code, `windows-acl-run` as an external binary, installer hooks registering `dsh://` under HKCU and deleting only their own command on uninstall, Authenticode step in CI; real installer runs stay with W11.3) |
| W11.3 Windows CI and manual acceptance | open |
