# Handoff

## Current state

Wave 0 is complete. Wave 1 is complete.

### Wave 0

- Rust workspace with 36 crates compiles.
- Sidecar `sidecar/plugin-host` builds and its JSON-RPC handshake test passes.
- Tauri 2 shell builds and produces debug AppImage + deb bundles.
- `vendor/dsh-frontend/dist` is the pinned production client.
- 211 `rust-anything` cases plus a paced SDK transcript are recorded.
- Gates: fmt, clippy, nextest, deny, audit (warnings only).

### Wave 1

- `dsh-types`: branded IDs, content blocks, messages, token usage, finish
  reasons, tool schemas, and `HarnessError`.
- `dsh-session`:
  - V4 physical JSONL read/write with header/event validation.
  - V0/V1 packed chunk expansion and seed-length handling.
  - V0→V1, V1→V2, V2→V3, V3→V4 migrations.
  - surface fold and `deriveMessages` / `derive_surface_messages`.
  - Round-trip and migration tests compare all 497 fixture files against
    `compat/fixtures/sessions-expected-v4`, generated from the published
    `0.2.3-alpha.3` session-format packages.
- `dsh-session-query`: disposable SQLite/FTS5 index with app id, schema
  version, list/get/search/remove, and metadata upsert.

Deferred by design:

- Event append validation and committed-generation handling belong to the
  session service in Wave 3.
- Plugin-specific message projections belong to their owning tools in Wave 4.

## Environment notes

- System Node is 22.22.1. Oracle/sidecar work uses local Node 24.23.0 at
  `/e/opt/node24/bin`.
- The oracle recorder uses `npx @deepseek-ai/dsh@0.2.3-alpha.3`; the source
  checkout's libraries are not built. The version matches the pinned commit.
- MSRV is 1.88 (D-011). Session migration oracle policy is D-012.
- Tauri Linux dependencies were installed with apt; `bwrap` is present.

## Next actions

Wave 3 core is complete:

1. `dsh-tools`: registry, enforced JSON Schema subset, pre/guard/execute/post
   pipeline, structured failures.
2. `dsh-agent` + `dsh-agent-loop`: agent registry, turn/step log, assistant
   stream assembly, tool-call execution, cancellation, empty-response and
   step-limit handling.
3. `dsh-system-prompt`: persona/environment/section assembly.
4. `dsh-cli`: commander-equivalent launcher, embedded oracle help texts, the
   headless app grammar (task/stdin/`--json`/`--session-id`/`--permission-mode`/
   `--approval-policy`/`--add-dir`) and the SDK app framing. `rust-anything app
   replay . --build "target/debug/dsh.exe"` is 211/211 on the re-recorded corpus.
5. SDK profile: newline JSON-RPC `initialize`, `session/prompt`,
   `session/wait`, `shutdown`, `session.event`/`session.status` notifications.

Deferred: inbox splicing, permission/sandbox session events in SDK, exact SDK
event ordering, session persistence/resume.

Next in Wave 4 (each is the next claimable unit): `ask_user` (W4.3c, in
flight), subagent child execution and control (W4.6, in flight), optional
tools (W4.8). Wave 5 starts with approval prompts and the sandbox wiring into
the shell tool (W5.1/W5.3/W5.4). Integration still owned by the lead:
registering the MCP servers/resources once a profile config source exists
(needs Wave 7), calling the compaction engine from the agent loop's pre-step
seam, and using the spill policy from the tool-result path.

Wave 4 is in progress:

1. `dsh-fs`: `read`/`write`/`edit`/`apply_patch`/`glob`/`grep` ported to the
   oracle contract (envelopes, footers, caps, aggregated refusals, exact
   errors); 52 tests.
2. `dsh-shell`/`dsh-jobs`/`dsh-subprocess`/`dsh-terminal`: the `bash` tool
   family (description, schema variants, promotion on timeout, spill),
   `job_output`/`job_kill`/`job_list`, a real PTY backend, and a persistent
   shell (Windows: documented state-carry backend); 99 tests.
3. `dsh-skill`: `SKILL.md` discovery and the `skill` list/load tool.
4. `dsh-web`: `web_fetch` (HTML→markdown, redirect/URL/charset/cap policy) and
   `web_search` with the DeepSeek Messages provider; 86 tests.
5. `dsh-tools`: oracle-parity `todo_write` appending `todo/write` through the
   session handle (D-015); 16 tests.
6. `dsh-mcp`: stdio client, server registry with failure containment, tool
   discovery/naming (`mcp__<server>__<raw>`), resources tools; 55 tests.
7. `dsh-compaction` + `dsh-spill`: model-driven compaction (pinned prompt and
   preamble byte-identical, `compaction/*` events, surface replacement, lock,
   stability and shrink rules), image offload, and the spill store/policy;
   34 + 30 tests.
8. `dsh-goal` + `dsh-plan`: event-sourced goal domain with the strict replay
   fold, `get_goal`/`create_goal`/`update_goal`, the round driver, the `/goal`
   grammar; logged plan mode, `exit_plan_mode`, the `/plan` grammar; wired into
   the CLI; 91 + 51 tests.
9. `dsh-interaction`: `ask_user_question` (both description/schema variants),
   the question service with a fail-closed default channel, the approval
   policy surface and audit pair; 67 tests.
10. `dsh-subagent` + `dsh-team`: real child turns through `LoopDependencies`,
    spawn/fork providers, the six subagent tools with naming/paths/depth,
    seeded-fork cuts, settlement notices, and the four Team task tools over a
    durable board; 58 tests.
11. CLI headless and SDK register fs, bash, jobs, skill, web, todo, goal,
    plan, interaction and (once wired) subagent/team/MCP tools.

Later waves started:

- W5.1 approvals and the preset matrix are done (one-shot approval gate in the
  pipeline, escalation pairing, preset/policy pinning).
- W5.5 process-tree cleanup is done (POSIX process-group sweep, Windows
  `taskkill /T /F` fallback, `wait_for_exit`/`terminate_for_host_exit`).
- W6.1 web RPC/WS is done: the `client-request` envelope, `/api/remote.mux`
  stream frames with heartbeat, launch-token/cookie auth, index injection,
  session list/page/state/prompt/follow/observe, and the approval `$events`
  round-trip.
- W8.1 settings and W8.2 credentials are in progress with the service side
  ported: typed schema projection + redaction + revisions/conflicts, and the
  credential reference store with the oracle's precedence, masking, atomic
  writes and flat-layout migration.

Next: W7.3/W7.4/W7.5 (plugin install/repair, market compatibility, hot
reload), W6.3/W6.4 (Tauri host lifecycle and native capabilities), W6.6
(Playwright parity), then W8.3/W8.4/W8.5 and the packaging waves.

Round update (W6/W7 started):

- W6.2 and W6.5 are done: multipart byte carrier
  (`attachments[].codec="bytes"`), upload + `/api/file` media routes, the
  credentials/settings RPCs, and the onboarding gate state machine over the
  provider directory (first run → key stored → gate open).
- W7.1 and W7.2 are done: a real Cordis 4.2 sidecar boots a composed profile
  tree and speaks newline JSON-RPC v2 (inventory, tools, commands, events,
  settings, client modules, install/uninstall, dispose-before-shutdown); the
  Rust bridge spawns/supervises it, installs sidecar tools with dispose,
  proxies services and events, and contains crashes. The bridge is not yet
  spawned by `dsh-cli` (no shipped profile mounts plugins yet) — wiring it is
  part of W6.3/W7.4.
- Manifest hygiene: the unused workspace dependencies and the two unused crate
  dependencies were removed, so `cargo check` is warning-free.
- Sidecar toolchain note: the host `pnpm` is a broken corepack proxy; the repo
  pnpm is fetched once with npm and driven by the real Node (see
  `.kilo/TOOLS.md`).

Round update (W6/W7/W8):

- W7.3 is done: sidecar install/uninstall/repair with the oracle's pnpm forms,
  profile `package.json`/lockfile handling, mount-row edits, bundle selection
  and coded failures; W7.4's compatibility preflight (engines/peer ranges,
  exact-version exemptions) is done in the bridge, with the market catalog and
  UI still to come.
- W6.3 is done and W6.4 is mostly done: the Tauri shell now runs a real backend
  controller (restart policy, teardown escalation, owned entry URL, health
  watch), single-instance owner socket with deep-link forwarding, menus, tray,
  window persistence, and the native capability commands with the oracle's
  refusal texts (native dialog rendering needs a vendored dialog plugin).
- W8.3/W8.4/W8.5 are done: OAuth2+PKCE account login with grant/device records,
  the model catalog (context-window seam wired into the compaction hook and the
  `session/modelCatalog` RPC registered in `dsh-web`), and the telemetry
  consent/privacy/redaction pipeline with an exporter seam.
- Sidecar/bridge packages added `semver`; the desktop shell added `url`.

Later-wave update:

- W5.3/W5.4 ported: byte-exact bwrap/Landlock/Seatbelt argument builders, the
  platform chain with probing, the confinement plan, denial and runner-failure
  classifiers, the fail-closed `SANDBOX_UNAVAILABLE` text, the fs write-root
  fence through the sandbox seam, and the shell's per-call sandbox policy and
  facts. Preset→tool wiring is in flight; the Windows ACL rung stays W11.1.
- W6.6 ported: a 14-test Playwright suite drives the real Rust host
  (`dsh-e2e-host` harness): boot/index/auth, live session follow + prompt with
  the mock LLM, onboarding credentials/settings/model catalog, and the approval
  `$events` round-trip.
- W7.5 ported: config-file watcher with write stabilization and serialized
  dirty-loop refresh, fingerprint/bundle gating, reload through the same
  compose+mount path, `settings/changed`/`plugins/changed`/`config-reload`/
  `hmr/change` events, failure containment; module replacement needs Node's
  internal ESM loader and is reported unavailable.
- Known gap found by the Playwright unit: `dsh-web` serves the vendored client
  shell without any client-module boot rows, so the shell cannot mount product
  UI (`window.__ModuleLoader__ bootstrap facade is missing`). Client-module
  serving is in flight; DOM-level e2e assertions follow it.

Round update (W4.8, W10):

- W4.8 is done: `schedule_*` (full RFC 5545 RRULE subset, durable task store,
  exact tool text), `list_workspace`/`list_session`/`session_search` over the
  SQLite index, and the six `terminal_*` tools. Schedule delivery runtime and
  OS-level terminal signals stay follow-ups.
- W10.1/W10.3/W10.4 are done: Tauri base + macOS/Linux bundle configs with
  icons/resources/Info.plist deep-link scheme, CLI install/uninstall scripts
  (atomic link + install record + PATH guidance, live-tested under WSL), macOS
  `lsregister` / Linux `xdg-mime` registration, LICENSE/NOTICE with upstream
  attribution, `docs/install.md`, and a packaging CI job. A real macOS/Linux
  builder run and signing stay with W10.2.
- Client-module serving landed in `dsh-web`: the `__ModuleLoader__` queue
  facade, the boot graph built from a `ClientModuleSource`, and the
  `/plugins` bundle/chunk/asset routes with the oracle's rev/caching/404
  behavior. The e2e boot assertion now pins "shell cannot mount (no rows)"
  state; serving the real vendored bundles and wiring the plugin-bridge
  inventory into rows is the remaining step to product UI.
- Playwright suite is green (14/14), including the live session follow/prompt
  round-trip and the approval `$events` round-trip.

Round update (W4.8, W9.1, W11.1):

- W4.8 is done: `schedule_*` with the full RRULE subset and a durable store,
  `list_workspace`/`list_session`/`session_search` over the SQLite index, and
  the six `terminal_*` tools.
- W9.1 is done: `run_code` (per-call TypeScript body over a Node child with the
  oracle's birpc dispatch protocol, `tool/ptc-dispatch*` records, abort/timeout/
  output limits) and the `workflow` step engine and tool.
- W11.1 is done on this host: the ACL restricted-token runner
  (`windows-acl-run`, capability SIDs, write-root DACLs + Low integrity label,
  kill-on-close Job, `Partial` enforcement like the oracle) is wired into the
  platform chain, and the terminal has a real ConPTY backend. The
  `windows-acl-run.exe` binary must ship beside `dsh.exe` (W11.2).
- D-017 records the Windows rung and the remaining degradations.

Round update (W9.2, W10.2, W11.2):

- W9.2 is done: `dsh-browser` exposes the oracle's 24 browser-use tools plus the
  6 vision-capability tools over a Playwright Node helper, with the pinned
  result frames, ARIA snapshots, screenshot limits and an exclusive provider
  registry; computer-use tools carry the platform matrix and fail closed.
- W10.2/W11.2 are done as configuration, scripts, one Rust seam and docs: the
  updater seam and localized update copy in `dsh-desktop`, Tauri updater
  artifact config with a pubkey placeholder, the oracle-shaped feed generator
  and release verifier, a credential-gated release workflow (macOS
  sign/notarize, Linux bundles, Windows NSIS/MSI with `windows-acl-run` and
  Authenticode), and the NSIS hooks that register `dsh://` and remove only their
  own registration on uninstall.
- Real signing certificates, the Tauri signing key and a macOS/Linux builder
  run are the remaining external prerequisites; the updater plugin needs an
  MSRV decision (it documents Rust >= 1.94 versus the workspace's 1.88).

### Windows host gate (2026-12)

The oracle app-case corpus was re-recorded on this Windows host because the
original Linux recordings asserted Node crash framing (`file:///…` headers,
stack frames, `Node.js vX`). Both sides now run through
`compat/oracle/case-run.mjs`, which drops that framing and keeps the
product-level diagnostic; the oracle reproduces its own recording 211/211.
The oracle and the mock LLM server run from `tools/oracle` and `tools/mock-llm`
(plain `npm install`, real `node.exe`) because the host's `.nodejs` shims are
corepack proxies that cannot launch npm packages. See D-013 and D-014.

Host antivirus (360) note: freshly linked test binaries under
`target\debug\build` are sometimes quarantined within a minute of being
linked; cargo then reports `could not execute process … (never executed)` with
Windows `os error 5` and the `.exe` is gone. Run the test gate with an
out-of-tree target directory (`$env:CARGO_TARGET_DIR='D:\tmp\dsh-target'`) or
run `cargo test --workspace --no-run`, wait, then `cargo test --workspace`
(already-built binaries usually survive). The `app replay` gate is unaffected.

5. `dsh-compaction`: deterministic head/middle/tail tool-result pruner with
   `compaction/prune` shadow-price events and surface replacement.
6. `dsh-mcp`: stdio MCP client (initialize, tools/list, tools/call) with a mock
   server test.
7. `dsh-subagent`/`dsh-team`: seeded fork (`session/end-seed`), descriptor
   registry, and shared task board/message log.

8. `dsh-permissions`: read-only/workspace-write/danger presets, explicit
   denies, and a `ToolGuard` wired into the CLI pipeline (verified read-only
   denies `bash` while allowing `read`).
9. `dsh-sandbox`: bwrap/landlock detection and workspace-write bwrap command
   wrapping (not yet wired into the shell tool).
10. `dsh-tools::TodoWriteTool`: replaceable todo list registered in the CLI.

11. `dsh-web` now includes the loopback host: static `dist/` serving with SPA
    fallback, bearer-token auth, `/api/health`, `/api/session/list`, and
    `/api/remote.mux` WebSocket echo.
12. The Tauri shell starts the Rust web host and opens the vendored client at
    the ephemeral loopback URL (no longer a static `frontendDist` window).

Next: Typert method set over `/api/remote.mux`, session list from the SQLite
index, onboarding/API-key gate, sidecar supervision, Playwright parity.

## Constraints

- Bash policy denies pipes, `;`, `&`, `>`, `<`, backticks, and `$()`. Run one
  command per call; ask before git mutations.
- Do not commit or push without an explicit user request.
- Never modify `/e/work/github/deepseek-harness`.

## Integration wiring (W4.5/W4.6/W4.7 into `dsh`)

`dsh-cli::wiring` composes one tool surface for the headless app: base tools,
the MCP servers a deployment names, then the subagent manager and Team board,
then one published registry. The binary now mounts:

- `dsh-subagent`: both providers (`spawn`, `fork`), `subagent`,
  `subagent_fork`, `list_agents`, `send_message`, `wait_agent`,
  `interrupt_agent`. Children run real turns through `LoopDependencies` over the
  same published registry and their own sessions.
- `dsh-team`: `team_task_create`/`_list`/`_get`/`_update` on a board owned by
  the root agent's session. Team mode is off unless `DSH_TEAM` selects it, and a
  disabled board fails closed with `TEAM_DISABLED`.
- `dsh-mcp`: when `DSH_MCP_CONFIG` names a JSON server document, the servers are
  connected and their tools, resource tools, and instructions are mounted.
- `dsh-compaction`: `BasicCompactionEngine` is installed at a new additive
  `LoopConfig::pre_step` boundary when `DSH_COMPACTION_CONTEXT_WINDOW` is set.

Registry ownership: `dsh-agent-loop::ToolRegistrySlot` publishes the finished
`Arc<ToolRegistry>` once, after the manager's tools are registered, so no
`Arc<Mutex<ToolRegistry>>` and no lock ever guards a tool call.

Still unwired, with the reason:

- **Spill policy (`dsh-spill`).** The crate documents the tool registry's
  post-execute seam as the call site, but `ToolPipeline` post policies are
  synchronous and `SpillPolicy::bound_tool_result` writes through a `SpillStore`
  asynchronously. Wiring it needs an async post-execute seam in `dsh-tools` that
  no caller has today; the policy is not mounted and no tool result is spilled.
- **Compaction pressure measurement.** The engine's `Pressure` trigger prices
  the latest `request/header` envelope, and the agent loop does not record one.
  That event has `initial`/`change`/`series`/`resume` reasons and a tools
  snapshot, so it belongs to a recorded request-envelope unit (Wave 3.2 follow-up)
  rather than a guess here. Until it lands, the boundary hook is installed and
  called but the pressure policy answers "no measurement anchor".
- **Subagent lifecycle sink.** `SubagentManager::set_lifecycle_sink` stays unset:
  the port has no telemetry or UI consumer for the edges yet (Wave 8.5/W6), and
  the host duty it would duplicate (`set_agent_running` for root turns) is wired
  in the CLI.
- **Child settlement continuation.** A one-shot headless run ends with its root
  turn; children still running are cancelled and joined by `ToolSurface::dispose`
  instead of continuing the parent turn. The multi-turn driver that resumes on a
  settlement message is not ported.
- **SDK app.** `--profile sdk` still builds its own minimal registry per prompt;
  the new services are only composed by the headless app.
- **Sandbox/shell wiring** stays as previously recorded (W5.3 next).
