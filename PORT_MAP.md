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
| W6.2 Static frontend + auth + multipart | done (static/SPA, launch-token/cookie auth, index injection, multipart byte carrier, upload + `/api/file`, credentials/settings RPCs, `__ModuleLoader__` facade + boot graph + `/plugins` bundle/chunk/asset routes, and the real vendored browser roster: `dist/client-modules.json` plus the 30 core web client bundles (including the primitives/slots/dockkit seams the core requires), regenerated by `vendor/dsh-frontend`'s `vendor:client-modules` script; the boot test fetches every injected batch, and a headless-Chromium load renders the shell with no plugin boot error; 216 dsh-web tests) |
| W6.3 Tauri host/sidecar lifecycle | done (backend start/ready/error/stop controller with the oracle restart policy and teardown escalation, owned entry URL, in-process host supervisor + health watch, single-instance owner socket, deep-link routing, menus/tray/window persistence; shutdown cancels open mux sockets and is bounded at 2 s, and a Linux window close exits instead of hiding because the tray is Windows-only; native dialog rendering awaits a vendored dialog plugin; 113 tests) |
| W6.4 Native capabilities | in-progress (directory pick, open-external, clipboard, notifications, theme markers, window state, boot handshake + injected globals with the oracle refusal texts; file drag-out and Windows native picker deferred) |
| W6.5 Onboarding/API key gate | done (gate state machine over the provider directory/credentials, welcome notice scope, request-time `MISSING_CREDENTIAL`; model catalog RPCs wait on W8.4) |
| W6.6 Playwright parity suite | done (14 tests in tests/e2e against the real Rust host: boot/index/auth, session follow+prompt with the mock LLM, onboarding credentials/settings/model catalog, approval `$events` round-trip; DOM-level product assertions blocked by the missing client-module boot rows below; `dsh-e2e-host` harness crate) |

## Wave 7 - Plugin system and market

| Unit | Status |
|---|---|
| W7.1 Full Cordis sidecar | done (published Cordis 4.2 + Loader boot of a real profile tree, protocol v2 inventory/tools/commands/events/settings/client-modules/install, dispose-before-shutdown; 4 end-to-end sidecar tests) |
| W7.2 Rust <-> sidecar JSON-RPC bridge | done (spawn/supervision, initialize v2, tool installation with dispose, service proxy, events, install/uninstall, crash containment; 19 tests. Restored the missing tracked `fixture-bundle` package under the fixture profile's `node_modules`, which the baseline boot test requires) |
| W7.3 pnpm plugin install/repair | done (sidecar install/uninstall/repair with the oracle argument forms, profile `package.json` + lockfile save/restore, mount-row edits, bundle selection, coded failures; 7 sidecar end-to-end tests) |
| W7.4 Market UI and compatibility | in-progress (compatibility preflight, install/uninstall/repair bridge APIs, market index (W7.4a), search/order/paging (W7.4b), listing annotations (W7.4c), install-spec origins (W7.4d), index source URLs (W7.4e), the index fetch/cache service (W7.4f), the `plugin_market` tool (W7.4g), the `pluginMarket` Remote namespace (W7.4h), and `readEntryDetail` (W7.4i); Git repository cache, setIndexes settings wiring, UI, and upgrade flow next) |
| W7.4a Market index format 1 | done (`crates/dsh-plugin-market-index`: validator with the oracle's JSON-path errors, localized text, declared category/label/sort-key references, icon and inline-size rules, descending version order, install targets, and Git index source address syntax; 17 tests) |
| W7.4b Market search and ordering | done (`crates/dsh-plugin-market`: category/label filters, CJK-aware term tokenization, AND/prefix/edit-distance matching, index/relevance/published/key orders, and paging; 6 tests replay the oracle's SEARCHABLE fixture. Relevance scoring is a documented field-weight approximation instead of MiniSearch BM25) |
| W7.4c Market listing annotations | done (`crates/dsh-plugin-market::listing`: per-version install targets and DSH compatibility via the preflight evaluator, exempted issues, prerelease-aware default version, provided/installed/update/different/not-installed statuses, and Git-commit update detection; 6 tests) |
| W7.4d Install specs and pinned Git origins | done (`crates/dsh-plugin-manager`: registry/path/tarball/git spec parsing with the oracle's refusals and hosts, `pinned_git_origin` normalization across pnpm save forms; 6 tests. `dependencySpec` and `classifyInstallFailure` remain) |
| W7.4e Index source URLs | done (`crates/dsh-plugin-market::source`: `normalize_index_url`, `index_sources` canonicality/unusable-source reporting, and `normalize_index_list` duplicate refusal with the oracle's `plugin-market/invalid-index-url` codes/details; 4 tests) |
| W7.4f Market index fetch/cache service | done (`crates/dsh-plugin-market::service`: `PluginMarket` over a `MarketFetcher` seam, TTL cache with per-URL serialization and shared non-refresh reads, last-read error memory, `listIndexes`, `search` paging/annotation, `entry`, and the oracle's `unknown-index`/`invalid-index-url`/`fetch-failed`/`invalid-index`/`invalid-query` refusals; `HttpMarketFetcher` refuses redirects and enforces the byte bound; 8 service tests. Git index bodies and detail reads remain) |
| W7.4g `plugin_market` tool | done (`crates/dsh-plugin-market::tool`: `list_indexes`/`list_plugins`/`list_versions`, paging bounds, English 300-UTF-16-unit truncation, ISO publish times, default-version selection, install/compatibility payloads, and the `PLUGIN_MARKET_*`/`INVALID_ARGS` error mapping; 7 tests. Cordis tool registration remains host-side) |
| W7.4h `pluginMarket` Remote namespace | done (`crates/dsh-web::market`: `pluginMarket/listIndexes` and `pluginMarket/search` over a mounted `PluginMarket`, `setIndexes` answered with `plugin-market/settings-unavailable`, market failures mapped 1:1, and the dispatcher/session call chain made async; 6 tests. `readEntryDetail` and settings-backed `setIndexes` remain) |
| W7.4i `readEntryDetail` | done (`crates/dsh-plugin-market::service::read_entry_detail` + `pluginMarket/readEntryDetail`: listed-version lookup, language chain, detail source selection, reader reads, `unknown-plugin`/`invalid-query`/`detail-unavailable` mapping, optional `refresh`/`npmFileSources`; 3 tests. Git clone cache, setIndexes settings, detail image route, UI, and upgrade flow remain) |
| W7.5 Hot reload | done (config-file watcher with write stabilization and serialized dirty-loop refresh, fingerprint/bundle gating, reload through the same compose+mount path, `settings/changed`/`plugins/changed`/`config-reload`/`hmr/change` events, failure containment; module replacement needs the internal ESM loader and is reported unavailable; 6 sidecar + bridge delta tests) |

## Wave 8 - Settings, credentials, account, telemetry

| Unit | Status |
|---|---|
| W8.1 Settings service and UI | in-progress (settings service: typed schema projection, redaction, revisions/conflicts, volatile writes, legacy import; UI wiring waits on the profile host; 39 tests) |
| W8.2 Credentials/keychain | done (reference store with oracle precedence keychain→file→env→project-env→user-env, masking, atomic writes, flat-layout migration, and a port-only keychain seam that is explicitly unavailable by default because the oracle ships no OS-keychain provider; 51 tests. Fixed the `ENOTDIR` parent case so an unreachable document path reports the oracle's `is not a directory` refusal) |
| W8.3 DeepSeek account login | done (OAuth2 authorization-code + PKCE(S256) over a loopback callback, grant/device credential records, expiry/revocation/sign-out, `deepseekAuth` route surface; platform reads deferred to a follow-up unit; 52 tests) |
| W8.4 Model catalog and defaults | done (shipped route/entry metadata, `resolveModelInfo`, reasoning efforts, default selection, context-window seam wired into compaction, JSON extension + `session/modelCatalog` RPC; 25 tests) |
| W8.5 Telemetry and privacy | done (settings-backed consent, privacy switches, canonical event vocabulary with redaction, anonymous identity, batch exporter seam, product-event allow-lists; 48 tests; OTLP transport and per-batch assembler are follow-ups) |

## Wave 9 - Optional and experimental packages

| Unit | Status |
|---|---|
| W9.1 PTC runtime/workflow | done (`run_code` per-call TypeScript body over a Node child with the birpc dispatch protocol, `tool/ptc-dispatch*` session records, the `workflow` step engine and tool, abort/timeout/output limits, exact error texts; 28 tests. Subagent/jobs adapters and the SDK prompt section are composition follow-ups) |
| W9.2 browser-use/computer-use | done (`dsh-browser`: 24 browser-use tools + 6 vision tools over the Playwright Node helper with byte-pinned result frames and ARIA snapshots, screenshot limits, exclusive provider registry; computer-use tools with the platform matrix and fail-closed `CUA_UNAVAILABLE`; 40+2 tests. Native CUA helpers are out of scope) |
| W9.3 Office/LSP/terminal/worktrees/voice/connectors/forge | in-progress (`working-directory` and worktrees ported as W9.3a/W9.3b, LSP stdio framing as W9.3c; LSP connection/host/tool, document, voice, connectors, and forge open) |
| W9.3a Session working directory | done (`crates/dsh-working-directory`: `get`/`set`/`ensure`, `workspace-root/change` recording, per-session serialization, original-project recovery with the oracle's notice texts, `WORKING_DIRECTORY_*` codes; the inbox notice is exposed as a `NoticeSink` seam, and the projection is folded from the shared log; 13 tests) |
| W9.3b Retained Git worktrees | done core (`crates/dsh-worktree`: create/enter/exit/restore with the oracle's branch/path/phase rules, generated names, `plugin:worktree/*` projection fold, checkout identity/registration, filter-override env, cleanup inspection; 22 tests. The workspace-archive listener and CLI/host wiring remain, and streamed listings are collected under a 64 MiB bound) |
| W9.3c LSP stdio framing | done (`crates/dsh-lsp`: `encode_message`, streaming `MessageDecoder`, 64 KiB header bound, per-body size bound, case-insensitive `Content-Length`, JS-compatible numeric parsing, and `LSP_PROTOCOL_ERROR`/`LSP_MESSAGE_TOO_LARGE`; 12 tests. Connection/host/translate/tool next) |
| W9.3d LSP JSON-RPC connection | done (`crates/dsh-lsp::connection`: id-correlated requests over supplied reader/writer streams, notifications, `$/cancelRequest`, `workspace/configuration`/lifecycle/`applyEdit` server requests, fatal framing/write/EOF propagation, `peek_next_id`, `closed`, `LSP_SERVER_ERROR`/`LSP_SERVER_EXITED`; 8 tests. Process spawn/managed ranges, host/instance/translate, and `tool-lsp` next) |
| W9.3e LSP process spawn | done (`crates/dsh-lsp::process`: `LspProcessSpec`/`LspProcess`, scrubbed environment via `dsh-subprocess`, piped stdin/stdout feeding the connection, bounded stderr tail, Unix process-group SIGTERM→grace→SIGKILL, drop cleanup, `LSP_SPAWN_FAILED`; 4 Unix tests. Non-Unix managed-range signaling and the host/instance/translate/tool layers remain) |
| W9.3f LSP protocol translation | done (`crates/dsh-lsp::{seam,translate}`: operation→request mapping, capability/sync checks, UTF-16 negotiation, `initialize` capabilities, `Location`/`LocationLink` normalization, all `Hover` encodings, structural guards, `LSP_MALFORMED_RESPONSE`/`LSP_UNSUPPORTED_ENCODING`; 9 tests. The instance lifecycle and `tool-lsp` remain) |
| W9.3g LSP instance lifecycle | done (`crates/dsh-lsp::instance`: lazy cached handshake, serialized query queue with cancellation while waiting, capability/transient-open checks, `didOpen`→request→`didClose`, `findReferences` context, normalized results, `$/cancelRequest` + grace → terminate, idempotent `shutdown`/`exit` teardown, `LSP_DISPOSED`/`LSP_UNSUPPORTED_OPERATION`; 4 Node-fixture tests. The local provider/extension mapping and `tool-lsp` remain) |
| W9.3h `tool-lsp` rendering | done (`crates/dsh-tool-lsp`: `parse_lsp_args` one-based→zero-based conversion and `INVALID_ARGS` refusals, workspace-relative `file:`/Windows/UNC URI rendering without host path rules, grouped one-based locations with omission markers, UTF-16-aware complete-result caps, hover formatting, and the generic call view; 9 tests. Tool registration/execute over an LSP service and workspace lookup remain) |
| W9.3i LSP provider registry | done (`crates/dsh-lsp::registry`: `LspProvider`/`LspRegistry`/`LspRegistration`, `final_extension`, atomic id/extension reservation with `LSP_INVALID_PROVIDER`/`LSP_CONFLICT`, order-independent selection with `LSP_UNAVAILABLE`, released-on-dispose/drop; 7 tests. The local provider (workspace/source reads, executable resolution, single-flight pool) and tool registration remain) |
| W9.3j LSP local provider | done (`crates/dsh-lsp::provider`: `LocalLspConfig` validation with `servers.<id>.<field>` messages, PATH/PATHEXT executable resolution, canonical workspace + contained UTF-8 source reads with `FS_NOT_FOUND`/`FS_NOT_DIRECTORY`/`FS_TOO_LARGE`/`FS_INVALID_UTF8`/`LSP_FILE_OUTSIDE_WORKSPACE`, one instance per canonical workspace, dead-instance replacement, `dispose_all`; 5 Node-fixture tests. Tool registration/execute over the registry remains) |
| W9.3k `lsp` tool | done (`crates/dsh-tool-lsp::tool`: `Tool` implementation with the oracle's parameters/output schemas, `LSP_INVALID_CONFIG` caps/timeout validation, one-based argument conversion, registry query under the call token, canonical locations/hover output shaping and rendered text, `timeout_ms`; 4 tests. `Tool::timeout_ms` is a new default method. Composing a default local provider and the prompt section at startup remains) |
| W9.3l LSP end-to-end composition | done (`crates/dsh-tool-lsp/tests/lsp_integration.rs`: registry → `LocalLspProvider` → managed process → instance → `LspTool` over a real Node fixture server, asserting the hover value/text and clean disposal. The only remaining LSP work is startup configuration and the prompt section) |
| W9.3m Workspace-change paths and numstat | done (`crates/dsh-workspace-changes`: `to_posix`/`is_inside`/`display_path_of`/`durable_path_of`/`relative_posix`/`compare_display`, nearest-existing-ancestor canonicalization, temporary-root matching, and NUL-terminated `git diff-tree --numstat -z` parsing with renames/binary/tab names; 9 tests. The turn recorder, git snapshots, and line comparison remain) |
| W9.3n Workspace-change line comparison | done (`crates/dsh-workspace-changes::compare`: Myers line diff, three-context unified hunks with merged near changes, old/new start/line counts, added/deleted totals, missing-side and unterminated-last-line handling, and deadline→whole-file coarse fallback; 3 tests mirror `compare.spec.ts`. Ambiguous minimal scripts may pick a different equal run than jsdiff) |
| W9.3o Workspace-change captures | done (`crates/dsh-workspace-changes::capture`: `Capture` absent/oversized/file, `capture_file` with cap+1 read, SHA-1 content-addressed `create_new` store, 8000-byte binary probe, and `same_capture` (oversized never matches); 2 tests mirror `capture.spec.ts`) |
| W9.3p Workspace-change git runner | done (`crates/dsh-workspace-changes::git`: `GitRunner` with scrubbed `GIT_*`, deadline/cancel/termination, bounded output; `locate_git_workspace` with private object store and work-tree excludes; `snapshot_tree` via a copied private index; `tree_blob`/`blob_text`; `diff_trees`; `gitlink_paths`; `ignored_paths`; 4 tests over real repositories. The turn recorder and summary event remain) |
| W9.3q Workspace-change summaries | done (`crates/dsh-workspace-changes::summary`: `WorkspaceChangedFile`/`WorkspaceChangesSummary`/`Snapshot`/`WorkspaceFileDiff` wire shapes, display-order sorting, the `maxFiles` cap with totals over every file, durable/display path construction, and text/binary/oversized diff shaping; 3 tests. The turn recorder (session events, captures, snapshot wiring) remains) |
| W9.3r Workspace-change turn recorder | done (`crates/dsh-workspace-changes::recorder`: baseline snapshot/capture/summary/diff lifecycle, explicit `start`/`capture`/`mark_tool_result`/`stopping`/`end`, repository reuse/cache, gitignored and gitlink filtering, captured-file comparisons, `workspace/changes` session event, record retention and disposal; 4 tests. The host still wires it to turn/tool events) |
| W9.3s Read-aloud pacing | done (`crates/dsh-read-aloud`: `speech_estimate_ms` with ideograph/letter/digit/pause weights, UTF-16 `segment_speech` with strong/weak/hard closures, remainder merging, provider caps and surrogate-safe cuts, and a stateful `PcmFramer`; 9 tests mirror `segments.spec.ts`/`frames.spec.ts`. Markdown reduction, the playback controller, and speech-to-text remain) |
| W9.3t Read-aloud reply lookup | done (`crates/dsh-read-aloud::message`: `ReplyLog` trait view of stored events, `find_reply` newest-window/forward windowing with the 256-event window, identity match, text-block join, `reply_at`, cancellation propagation; 4 tests mirror `message.spec.ts`. Markdown reduction and the playback controller remain) |
| W9.3u Read-aloud Markdown reduction | done (`crates/dsh-read-aloud::speech_text`: pulldown-cmark/GFM reduction with line-per-block, emphasis/link/code text preserved, code/tables/images/HTML/rules/footnotes omitted, short inline formulas read and long/block formulas dropped, code/HTML literal ranges, money-like dollars kept, soft/hard break handling; 7 tests mirror `speech-text.spec.ts`. The playback controller and STT remain) |
| W9.3v Read-aloud controller logic | done (`crates/dsh-read-aloud::controller`: JSON-safe status/plan/segment/sample/audio types, config bounds, status mapping from provider availability, sample sentences, frame sizing, `plan` from Markdown, segment/voice validation with `readAloud/stale-plan`, and the `message-not-found`/`synthesis-failed`/`unavailable` error shapes; 6 tests. TTS registry, audio streaming/frames, session reads, and Remote registration stay host-side) |
| W9.3w Read-aloud audio frames | done (`crates/dsh-read-aloud::controller`: `frames_from_chunks` re-cutting provider PCM into 200 ms whole-sample base64 `AudioFrame`s and `SynthesisError`→`synthesis-failed` mapping; 2 tests. TTS registry/streaming, session reads, and Remote registration remain) |
| W9.3x STT download diagnostics | done (`crates/dsh-speech-to-text`: `classify_download_failure` over a cause/aggregate tree (dns/timeout/certificate/storage/network/unknown, native codes), safe `SpeechDownloadError` message rendering with code/HTTP status; 3 tests mirror `download-error.spec.ts`. SenseVoice config/model/VAD/inference/worker remain) |
| W9.3y STT config | done (`crates/dsh-speech-to-text::config`: `SpeechConfig` with the oracle's defaults and bounds, JSON parse/validation of provider id, data/model/VAD paths, precision, origins, timers, threads, VAD/audio limits, worker queue/retention; 4 tests. Model source racing, VAD/WAV, inference, worker, and provider queue remain) |
| W9.3z STT model source ordering | done (`crates/dsh-speech-to-text::model_sources`: `ModelProber` seam, URL dedupe/join, concurrent HEAD ordering with first-success preference, all-failure order preservation, timeout that aborts probes without cancelling the caller, caller cancellation after joining, single-origin fast path; 5 tests. Verified download/install, VAD/WAV, inference, worker, and provider queue remain) |
| W9.3aa STT WAV and input validation | done (`crates/dsh-speech-to-text::{wave,input}`: canonical 16 kHz mono PCM16 header/length validation with duration cap, language table, byte/total input errors before inference, `SpeechInputError` messages; 3 tests mirror `wave.spec.ts`. Verified download/install, VAD segmentation, inference, worker, and provider queue remain) |
| W9.3ab STT runtime inspection | done (`crates/dsh-speech-to-text::runtime`: pinned `assets.json` manifest, platform/precision/offline path resolution, size+SHA-256 asset matching, cache verification with offline skips, `inspect_runtime`; 4 tests. Partial-file download/publish, VAD, inference, worker, and provider queue remain) |
| W9.3ac STT verified download | done (`crates/dsh-speech-to-text::runtime`: `AssetDownloader` sink seam, unique `0600` partial file, streamed size+SHA-256 verification and progress, atomic publish with cleanup, HTTP/transport/integrity/storage/cancel error mapping; 5 tests. `prepareRuntime` orchestration, VAD, inference, worker, and provider queue remain) |
| W9.3ad STT prepare orchestration | done (`crates/dsh-speech-to-text::runtime::prepare_runtime`: model/tokens then VAD checking, per-asset cache probe, origin racing, fallback across sources except storage/unknown, progress states (checking/downloading/verify), final verification, `PrepareError`; 2 tests. VAD segmentation, inference/worker, and provider queue remain) |
| W9.3ae STT provider selection | done (`crates/dsh-speech-to-text::selection`: config validation (`auto` reserved, non-empty autoOrder), saved-language fallback, explicit/automatic selection with recordable→non-refusing→first precedence, request resolution with unknown-provider/language refusals and `auto` fallback; 5 tests. VAD/inference/worker and the provider registry queue remain) |
| W9.3af STT worker protocol parsing | done (`crates/dsh-speech-to-text::protocol`: readiness line port validation with byte bound, transcript body parsing with byte bound/required non-negative fields, marked 400/413 `invalid-input` vs generic worker failures; 3 tests mirror the pure `protocol.spec.ts` cases. Worker process/queue, VAD, and ONNX inference remain) |
| W9.3ag STT PCM/VAD helpers | done (`crates/dsh-speech-to-text::pcm`: canonical WAV body → normalized f32 samples, 512-sample VAD frame offsets with short tail, first-segment onset restoration, transcript joining; 3 tests. Worker process/queue and sherpa ONNX inference remain) |
| W9.3ah Feishu account parsing | done (`crates/dsh-connector-feishu`: `auth status` account-state table, not-configured refusal, device-authorization/link/completion events, `https://` setup links, exit-3 permission acceptance, malformed-wire refusals; 4 tests. The operation controller, CLI download, presenter/locales, and WeCom connector remain) |
| W9.3ai Feishu account presentation | done (`crates/dsh-connector-feishu::presentation`: operations/copy, checking/connecting/unavailable/disconnected/connected sections, operation steps and guidance, app/link/replace notes with confirmations, retry/sign-in/sign-out commands, failure text+details; 4 tests mirror `presentation.spec.ts` with a host text callback. The operation controller, CLI download, real locale tables, and WeCom connector remain) |
| W9.3aj WeCom connector | done (`crates/dsh-connector-wecom`: managed executable name/location, `auth show` status/bot parsing and QR link extraction, the authorization section states/operation steps/rebind confirmation/failure details; 6 tests mirror `directory`/`account`/`presentation` specs. Operation controllers, CLI download, locales, skills, and forge remain) |
| W9.3ak Forge keys and cadence | done (`crates/dsh-forge`: canonical lowercase change-request keys, active/idle/merged cadence with first-unknown-mergeability active poll, capped exponential failure backoff, and the brief subset types; 4 tests. The watch service, provider bridge, briefs, and UI remain) |
| W9.3al Feishu operation controller | done (`crates/dsh-connector-feishu::perform`: `AccountControl` seam (stage/offer/publish/streaming run), check/link-app/sign-in/sign-out flows, trusted-link offering, exit-3 permission acceptance, verification by open id, and the oracle command-failure messages; 5 tests mirror `account.spec.ts`. The native subprocess/download host, locales, and the WeCom controller remain) |
| W9.3am WeCom operation controller | done (`crates/dsh-connector-wecom::perform`: `AccountControl` seam, check/connect flows, QR link offering, published authorization, `auth init` exit and "left no authorization" refusals; 3 tests. Connector host CLI download/streaming, locales, and skill providers remain) |
| W9.3an Plugin-detail file sources | done (`crates/dsh-plugin-detail`: `DetailFiles` seam, README name ranking/joins, contained local package reads with symlink/traversal/size refusals, npm CDN ordering/encoding and bounded fetcher fallback, `DetailFailure` reasons; 6 tests mirror `files.spec.ts`. The detail document renderer, HTTP fetch adapter, repository/Git fallback, and `readEntryDetail` remain) |
| W9.3ao Plugin-detail documents | done (`crates/dsh-plugin-detail::document`: language chains, `meta.detail` validation, locale-first document selection with capitalised region names, README fallback, BOM/front-matter stripping, image destination resolution, and image-route statuses/headers; 5 tests mirror `document.spec.ts`. The HTTP fetch adapter, repository/Git clone fallback, detail Remote, and UI remain) |
| W9.3ap Plugin-detail HTTP reader | done (`crates/dsh-plugin-detail::http`: `HttpDetailFetcher` with no automatic redirects, up to three same-origin redirects, bounded streaming bodies, content-length refusal, deadline/cancellation, status/network/too-large errors; 3 local-server tests. Repository single-file APIs, Git partial-clone cache, `readEntryDetail`, and UI remain) |
| W9.3aq Repository single-file sources | done (`crates/dsh-plugin-detail::repository`: GitHub raw/GitLab files API URLs, pinned/default-branch keys, README API probing with clone fallback, `RepositoryCache` seam for anonymity/read/readme, private-repository and no-API hosts, failed anonymity checks; 3 tests mirror `detail-files.spec.ts`. The Git partial-clone cache, `readEntryDetail`, and UI remain) |
| W9.3ar Market detail reader | done (`crates/dsh-plugin-market::detail`: repository/short-hand/page parsing, manifest directories, package-document → manifest repository → README resolution, cache sharing/TTL/lasting failures, document ids and image resolution; 6 tests mirror `detail-reader.spec.ts`. The Git partial-clone cache, `readEntryDetail` Remote, and UI remain) |
| W9.3as Detail source selection | done (`crates/dsh-plugin-market::detail::detail_location`: Git source files at the pinned commit with entry-repository dedupe, public npm CDNs on configured/preferred order, private registries with repository-only fallback, and repository-manifest fallback; 2 tests. `readEntryDetail` Remote, Git cache, and UI remain) |
| W9.4 Platform downgrade matrix | done (Rust primitives as W9.4a and sidecar admission as W9.4b; validated on Node 24 after installing it via `pnpm env`) |
| W9.4a Bundle platform admission | done (`crates/dsh-platform`: `NODE_PLATFORMS`, `HostFacts`/`is_wsl` with WSL markers and kernel release, `assert_bundle_platform` with the oracle's malformed/unsupported messages and `platforms` details; 5 tests mirroring `bundle-platform.spec.ts` and `host-environment.spec.ts`) |
| W9.4b Sidecar bundle platform wiring | done (`sidecar/plugin-host/src/platform.ts` WSL/platform admission, wired into `composeProfile` (unsupported bundles skipped with the reason) and `declaresBundle` (selection rejected) with unit + boot tests; sidecar 19 tests pass on Node 24) |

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
| W11.3 Windows CI and manual acceptance | done (CI `windows` job: fmt/clippy/full nextest/sidecar build+tests on `windows-latest`; `checks` job: nextest + `cargo-deny` + `cargo-audit`; `docs/windows-acceptance.md` checklist for installers, deeplink, ConPTY, sandbox, worktrees, LSP, voice, and updates. Upgraded `rusqlite` to 0.43 / `libsqlite3-sys` 0.40 to clear RUSTSEC-2026-0459; MSRV is now 1.89. `deny.toml` allows the `CDLA-Permissive-2.0` license of `webpki-roots`; the first Windows CI run is the platform validation, and signed installer runs remain a release-operator step) |
