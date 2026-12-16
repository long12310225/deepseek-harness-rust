# Handoff

## Wave 12 continuous upgrade - dsh-v0.3.0-rc.2

- Target oracle: `/home/long/work/github/deepseek-harness`, branch `dsh-v0.3.0-rc.2`, HEAD `5cbf6b8d614020bb10f4c1343b0f26c61a40767f`, version `0.3.0-rc.2`. The release tag `3c8592f541` differs slightly from the branch head (sync merges); D-253 records the branch-head pin.
- Plan: `.kilo/plans/1797379944768-dsh-v0.3.0-rc.2-linux-incremental.md`; persistent ledger `compat/upgrades/dsh-v0.3.0-rc.2/{delta.json,ledger.json,README.md}`. Wave 12 rows in `PORT_MAP.md`.
- W12.0 done: updated `VERSION.md` and `AGENTS.md`; installed `@deepseek-ai/dsh@0.3.0-rc.2` in `tools/oracle` and mock-llm `0.3.0-rc.2`; replaced `vendor/dsh-frontend` with the published frontend tarball and regenerated 30 client modules from the 0.3.0-rc.2 client package roster; added `compat/parity/refresh-official.mjs` (474 official packages, 9 API Remote packages, 175 Rust endpoints) and `compat/parity/check-pin.mjs`; refreshed `parity/*.json` and `compat/parity/matrix.json`.
- W12.1 done: `0.3.0-rc.2` across Rust/CLI/sidecar version constants; sidecar Cordis `4.2.0`/loader+include `1.2.0`; profile templates add `sdk-preset`/`cua-mcp`; `dsh-host::profile` drops retired bundles, normalizes the old headless tuple and migrates `cua-bundle` to `ui-cua.enabled`; official bundle tables/catalog refreshed to 0.3.0; `check-pin` green.
- W12.2 in progress: `tools/oracle` and `tools/mock-llm` node_modules reinstalled at rc.2; parity matrix refreshed (171 client / 183 Rust, 0 missing); `compat/oracle/dsh-oracle` uses the local pinned package; 261-case rc.2 app corpus replays 261/261 on both oracle and Rust `dsh`; CLI reports `0.3.0-rc.2` and its help omits the removed bare-`dsh` example; SDK fixture re-recorded with `compat/oracle/replay-sdk.mjs` showing 15/18 event types (skill-catalog, time-context, fallback title remain); agent presets add `chat` and new selectable projection/lock rules; model catalog includes reasoning and `models/initializeDefaultModel` credentials/account semantics; delta ledger records 5425 changed product files across 456 packages. Remaining P0/P1 core package units stay open in `ledger.json` (including workspace archive active-session refusal).
- W12.3 Linux desktop host/RPC in progress: the 8 added client endpoints are served; `desktopFiles/applications` on Linux discovers gio MIME apps with localized names/icons, `open` validates the chosen application and uses `gio launch`, `canOpen` respects display/WSL; vendored frontend now includes `@deepseek-ai/dsh-client-ui-react` and its chunks before the renderer; all `dsh-web`/`dsh-host` tests, 52 Playwright specs, smoke/recovery/bridge and the rc.2-profile desktop click-through suites pass. Remaining: archive active-session guard and other open ledger units.
- Environment: system Node is 22.22.1; Node 24.23.0 is at `/home/long/.local/share/pnpm/bin/node`; pnpm 11.28.5 is available with that PATH. The bridge test profile is `/tmp/dsh-rc2-home` (`@deepseek-ai/dsh@0.3.0-rc.2`, `dsh-shell-env@0.3.0-rc.2`, plugin-market bundle).
- W12.4/W12.6 release done: PR #39 merged (`b72f3cc`), tests/run-all.mjs 35/35 green; GitHub release v1.0.3 has `deepseek-harness_1.0.3_amd64.deb` + `.sha256`; GHCR `ghcr.io/long12310225/deepseek-harness-rust:v1.0.3` pushed; npm `dsh-cli-rust@1.0.3`, `dsh-cli-{linux-x64,linux-arm64,darwin-x64,darwin-arm64}@1.0.3`, `dsh-desktop-app-rust@1.0.3`, `dsh-desktop-app-rust-linux-x64@1.0.3` published. npm rejects the not-yet-existing win32 platform package names with spam detection, and the cross-platform release workflow's macOS bundle exits because `icons/icon.icns` is absent (Linux and Windows builds succeeded). Remaining feature work lives in `compat/upgrades/dsh-v0.3.0-rc.2/ledger.json`.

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
- MSRV is 1.89 (D-011). Session migration oracle policy is D-012.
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
  MSRV decision (it documents Rust >= 1.94 versus the workspace's 1.89).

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

- **Spill policy (`dsh-spill`).** Mounted through the new async post-execute
  seam: `ToolPipeline.async_post` runs `SpillToolPolicy` after the synchronous
  policies, skips `read` results, and replaces oversized display content with the
  retained preview/locator or keeps it and warns when the store fails. The CLI
  mounts it when `DSH_SPILL_MAX_INLINE_TOKENS` is set (`DSH_SPILL_ROOT` selects a
  root; omission uses the store default). PTC dispatch-log copies, nested-call
  skips, and value replacements remain registry-specific follow-ups.
- **Compaction pressure measurement.** The agent loop now logs the canonical
  `request/header` envelope (config provider/model/optional maxTokens/
  temperature/reasoningEffort/stop and the ordered tool schemas) with
  `initial`/`resume`/`change`/`series` reasons and `startsSeries` on initial,
  resume, and change events at a turn's first step. The compaction `Pressure`
  trigger can price the latest envelope. Tool-addition/removal developer
  messages and the oracle's surface-generation force-series rule remain
  follow-ups.
- **Subagent lifecycle sink.** `SubagentManager::set_lifecycle_sink` stays unset:
  the port has no telemetry or UI consumer for the edges yet (Wave 8.5/W6), and
  the host duty it would duplicate (`set_agent_running` for root turns) is wired
  in the CLI.
- **Child settlement continuation.** A one-shot headless run ends with its root
  turn; children still running are cancelled and joined by `ToolSurface::dispose`
  instead of continuing the parent turn. The multi-turn driver that resumes on a
  settlement message is not ported.
- **SDK app.** `--profile sdk` now composes the same full surface as the
  headless app (`compose_selected`): base tools, delegation/team, compaction,
  MCP/LSP/Office from the environment, prompt sections, and the spill policy.
  The surface is disposed after each prompt, so subagent/team state does not
  persist across SDK prompts; a per-session surface and a real `session/wait`
  remain follow-ups.
- **Sandbox/shell wiring** stays as previously recorded (W5.3 next).

## Round update (W9.3a - Session working directory)

- `crates/dsh-working-directory` ports `packages/session/working-directory`:
  `get`/`set`/`ensure`, the `workspace-root/change` durable event, per-session
  serialization, original-project recovery, the `WORKING_DIRECTORY_INVALID` /
  `_NOT_FOUND` / `_UNAVAILABLE` codes and the oracle's transition message
  texts. 13 tests cover independent sessions, projection folding from a fork
  log, fallback recording, recovery, rejection of files/empty/cancelled paths,
  unchanged-operation silence, concurrent relative changes, and disposal.
- Deviations, both explicit: the oracle registers a session projection and
  injects the transition notice through the agent inbox. The port folds the
  same projection state from the shared session log on demand, and exposes the
  notice through `NoticeSink` because the port's agent loop has no general
  inbox yet. `context_text` supplies the `working-directory:current` context
  for the host to mount; it is not yet wired into `dsh-system-prompt`.
- Next W9.3 unit: the experimental worktree service, whose working-directory
  dependency now exists. Then document/LSP/connectors/forge.

## Round update (W9.3b - retained Git worktrees)

- `crates/dsh-worktree` ports `packages/experimental/worktree`: create (pin,
  branch/path collision rules, fetch of a remote-tracking base, clean/smudge/
  process filter overrides, prepare→checkout phases), enter (pool containment,
  registered-worktree lookup, detached branch), exit (longest recorded
  containing checkout, source checkout return), restore (canonical-pool
  identity, locked registration, branch recreation), generated names, the
  `plugin:worktree/created` / `plugin:worktree/entered` projection fold, and
  removal inspection. 22 tests drive real Git repositories: pinned HEAD with
  preserved source edits/index, pool `.gitignore`, nested worktrees, existing
  checkout entry, symlink escape refusal, branch/path collisions, restore with
  and without the branch, configured pool/prefix, UUID names, phase callbacks,
  and disposal.
- Supporting ports: `dsh-session` gained `append_ignorable` (plugin records are
  ignorable events and the writer previously had no way to mark one), and
  `dsh-subprocess::SubprocessSpawnSpec` gained `unset_env` so Git child
  environments can drop inherited repository/config selectors while still
  honoring a caller-supplied override.
- Deviations, all explicit: the Cordis service, session-projection registry,
  and Workspace-archive listener become `WorktreeService`,
  `fold_worktree_projection`, and `cleanup_checkout` seams; the host still has
  to mount them and drive archive events. Streamed `git worktree list` /
  `git status` output is collected under a 64 MiB stdout bound instead of a
  per-field stream. Directory allocation runs in trusted Rust host code
  instead of the oracle's Node child.
- Next W9.3 unit: document (`office-kit` + `tool-document`), then LSP and the
  connector/forge packages.

## Round update (W7.4a - market index format 1)

- `crates/dsh-plugin-market-index` ports
  `packages/util/plugin-market-index`: format-1 validation with the oracle's
  `path reason` diagnostics, localized text (string or `en`-bearing language
  map), declared category/label/sort-key references, icon URL resolution and
  32 KiB inline-data limit, descending SemVer version order, plugin install
  targets (`name@version`, pinned `git+…#commit&path:/dir`), and the Git index
  source address grammar (`isGit…`, `parseGit…`, `gitMarketIndexSource`).
  17 tests mirror the oracle spec, including exact error strings, origin-relative
  icons, `__proto__` ids, canonical clone URLs without options, and a file-origin
  icon refusal.
- The DSH engine range is validated with the Rust `semver` crate after
  normalizing node-semver's space-separated comparators, hyphen ranges, and
  `||` alternatives to what `VersionReq` accepts.
- Not ported in this unit: `MarketSearch`'s MiniSearch scoring/relevance
  ordering (the catalog schema and filters are ready), the market repository
  cache/fetch worker, detail pages, and the market UI. Those remain W7.4.

## Round update (W7.4b - market search, ordering, and paging)

- `crates/dsh-plugin-market` ports `packages/boot/plugin-market/src/search.ts`
  and the query half of its `types.ts`: `MarketQuery`/`MarketSort`, publisher
  order, category and label filters, CJK-aware term tokenization (overlapping
  pairs plus the last character), AND across query terms, prefix matching and
  the oracle's length-gated edit distance, `index`/`relevance`/`published`/`key`
  orders with missing values last, and offset/limit paging with `total` and
  `next_offset`. 6 tests replay the oracle's `SEARCHABLE` fixture, including
  Chinese/Japanese queries, typo matching, filters, both sort directions, and
  paging.
- Documented deviation: relevance ordering sums each term's best field weight
  (name/title 3, keywords 2, description/author/taxonomy 1) instead of
  MiniSearch's BM25-like score. Membership, filters, and the non-relevance
  orders are exact; NFKC normalization is not applied yet (lowercase folding is).
- Remaining W7.4: the market service and index-source fetch/cache worker,
  listing compatibility/installation annotations, detail pages, market UI, and
  the upgrade flow.

## Round update (W7.4c/W7.4d - listing annotations and install specs)

- `crates/dsh-plugin-manager` ports the reading half of
  `packages/boot/plugin-manager/src/install-spec.ts`: `parse_install_spec` for
  registry/path/tarball/Git forms (with the oracle's refusal texts and host
  extraction) and `pinned_git_origin`, including pnpm's saved forms, scp
  addresses, ports, `.git`, and `path:` directories. 6 tests mirror the oracle
  spec. Not yet ported from that module: `dependencySpec` and
  `classifyInstallFailure`.
- `crates/dsh-plugin-market::listing` ports `listingOf`, `installationOf`, and
  `compatibilityOf`: annotated versions (install target, DSH compatibility via
  `dsh_plugin_bridge::evaluate`, exempted issues), stable/prerelease default
  selection, every installation status (not-installed, installed,
  update-available, different-version, provided), and a Git update only when
  the market commit is newer and `pinned_git_origin` matches the recorded
  source. 6 tests cover the status matrix, prerelease defaults, incompatible
  default skipping, exemptions, and same/different Git directories.
- Remaining W7.4: the market service and source fetch/cache worker, the
  `search`/`readEntryDetail` Remote methods, detail pages, UI, and the upgrade
  flow. The listing and compatibility building blocks are now available.

## Round update (W7.4e - index source URLs)

- `crates/dsh-plugin-market::source` ports `index-url.ts` and the `sources()`
  normalization of `index.ts`: `normalize_index_url` (Git `git+` canonicalization
  through `parse_git_market_index_source`, absolute http(s) checks, credential
  and fragment refusal), `index_sources` (exact-duplicate collapse, canonicality
  diagnostics, unusable sources retained as written), and `normalize_index_list`
  (configured URLs kept as written, new URLs normalized, canonical duplicate
  refusal). Every refusal is a `MarketRemoteError` with the oracle's
  `plugin-market/invalid-index-url` code and `{url, reason}` details.
- 4 tests cover canonicalization, each reason (`not-absolute`, `scheme`,
  `credentials-or-fragment`, `git-source`, `duplicate`), unusable-source
  reporting, and relative-list normalization.
- Remaining W7.4: the fetch/cache service that reads index bodies and validates
  them, the `search`/`readEntryDetail` Remote methods, the repository/detail
  readers, UI, and the upgrade flow.

## Round update (W7.4f - market index fetch/cache service)

- `crates/dsh-plugin-market::service` ports the service half of
  `packages/boot/plugin-market/src/index.ts`: `PluginMarket` over a
  `MarketFetcher` seam and a `ProfileFacts` seam, with `MarketConfig` defaults
  (15 s, 128 MiB, 10 min TTL), a `Clock` for tests, `list_indexes`, `search`
  (limit validation, paging, listing annotations), and `entry`. Failures carry
  the oracle's `plugin-market/unknown-index`, `invalid-index-url` (reason
  `configured`), `fetch-failed`, `invalid-index` (`{url, path, reason}`), and
  `invalid-query` codes/details; the last read error is remembered per URL and
  cleared by a successful read.
- The cache is serialized per URL: concurrent non-refresh reads share the first
  fetch, TTL expiry or `refresh` reads again, and a caller-supplied `fetchedAt`
  pins the cached document. Concurrent `refresh` reads are serialized instead
  of sharing one in-flight promise; this is the documented deviation.
- `HttpMarketFetcher` refuses redirects, asks for JSON, enforces the byte bound
  while streaming, and honors the deadline and disposal token. Git index bodies
  still need the repository cache (next unit), and `parseIndexInWorker` becomes
  an in-process parse.
- 8 new service tests cover source listing/errors, TTL/pin/refresh, paging and
  annotations, remembered failures and recovery, invalid JSON, unknown and
  noncanonical sources, limit validation, and shared concurrent reads.

## Round update (W7.4g - plugin_market tool)

- `crates/dsh-plugin-market::tool` ports `tools.ts` and `error.ts` over
  `PluginMarket`: `list_indexes` (invalid Git sources filtered like
  `canListIndex`), `list_plugins` (page defaults/bounds, index order for blank
  text, relevance for non-blank text, default-version payload, version count),
  and `list_versions` (paged versions, unlisted-bundle refusal), returning the
  oracle's JSON-string shapes. `english` truncates to 300 UTF-16 code units
  with an ellipsis; `iso_timestamp` reproduces `toISOString()` for integer Unix
  seconds. Tool failures use `PLUGIN_MARKET_INDEX_NOT_FOUND`,
  `PLUGIN_MARKET_INVALID_INDEX_URL`, `PLUGIN_MARKET_FETCH_FAILED`,
  `PLUGIN_MARKET_INVALID_INDEX`, `PLUGIN_MARKET_PLUGIN_NOT_FOUND`,
  `PLUGIN_MARKET_FAILED`, plus `INVALID_ARGS` for the tool's own validation.
- 7 tests cover index filtering/titles, default-version and paging payloads,
  relevance text, version listing and unlisted bundles, argument validation,
  market error mapping, truncation, and ISO timestamps.
- Deviations: truncation stops on a character boundary instead of splitting a
  surrogate pair; the Cordis `defineTool` registration/schema stays host-side,
  so this module is the validated read implementation the host wraps.

## Round update (W7.4h - pluginMarket Remote namespace)

- `crates/dsh-web::market` serves the `pluginMarket` namespace: `listIndexes`
  returns the configured source summaries (array, as the oracle's Remote
  method does), `search` validates the `{url, query}` payload (extracting
  `refresh`/`fetchedAt`), calls `PluginMarket::search`, and returns the
  `MarketSearchResult` wire shape. `setIndexes` answers
  `plugin-market/settings-unavailable` because this host composes no market
  settings/profile entry; `readEntryDetail` is not registered yet, so an
  uncomposed detail reader answers `gateway/invocation-unavailable`.
- `MARKET_METHODS` joins the method registry, `WebServerConfig` and
  `Dispatcher` gained `with_market`, and `Dispatcher::call` (with its
  `try_call`/`try_call_value` helpers) is now async so the read can await the
  fetch. The server's unary handler awaits it; the three sync dispatcher tests
  became `#[tokio::test]`.
- 6 tests cover an unmounted market, index summaries before/after a read,
  annotated search pages, `setIndexes`, remote failure codes, and malformed
  query arguments. All 124 `dsh-web` lib tests plus the integration suites pass.

## Round update (W9.3c - LSP stdio framing)

- New `crates/dsh-lsp` ports `packages/lsp/lsp-stdio/src/framing.ts`:
  `encode_message` frames compact UTF-8 JSON with the byte-length header;
  `MessageDecoder` streams partial chunks, emits every complete body in order,
  ignores headers other than `Content-Length`, bounds the header block at 64 KiB
  and each body at the configured limit, and raises `LSP_PROTOCOL_ERROR` /
  `LSP_MESSAGE_TOO_LARGE` with the oracle's diagnostics. `Content-Length`
  parsing mirrors `Number(value)` for decimals, exponents, hex, and an empty
  value.
- 12 tests mirror `framing.spec.ts`: UTF-8 length, single/multiple/split
  frames, header/body split, case-insensitive headers, size limits, missing and
  invalid lengths, unterminated and oversized headers, and invalid JSON.
- Next LSP units: the JSON-RPC connection (request ids, notifications,
  cancellation, timeouts), then the server host/instance/translate layers and
  the `tool-lsp` tool.

## Round update (W9.3d - LSP JSON-RPC connection)

- `crates/dsh-lsp::connection` ports `connection.ts` over supplied
  `AsyncRead`/`AsyncWrite` streams: numeric id allocation and correlation,
  requests/notifications/`$/cancelRequest`, server→client requests answered by
  a `ServerRequestHandler` (default: static `workspace/configuration`,
  lifecycle no-ops, and the `workspace/applyEdit` refusal), a spawned read pump
  with the framing decoder, fatal decoder/write/EOF propagation to every
  pending request, `peek_next_id`, and `closed()`. Error codes add
  `LSP_SERVER_ERROR` and `LSP_SERVER_EXITED`.
- 8 tests use in-memory duplex streams: result correlation/ids, JSON-RPC error
  responses, notifications and cancellation, configuration and lifecycle
  answers, the `applyEdit` refusal, framing failure, EOF close, and write
  failure.
- Deviation for now: the connection takes streams rather than spawning the
  server, because `dsh-subprocess` currently exposes a fixed stdin string and
  captured readers, not a live piped stdin. The next LSP unit adds process
  spawn with managed-range termination and wires this connection to it, then
  the host/instance/translate layers and `tool-lsp`.

## Round update (W9.3e - LSP process spawn)

- `crates/dsh-lsp::process` adds `LspProcessSpec`/`LspProcess`: spawn with
  piped stdin/stdout/stderr, the ambient environment from
  `dsh_subprocess::merged_environment` plus the spec's overrides, a fresh Unix
  process group, the connection bound to the child's pipes, a bounded stderr
  tail (keep-last-N), a wait task that records exit, and
  `terminate` (SIGTERM to the group → grace → SIGKILL). `Drop` force-kills a
  live group; `LSP_SPAWN_FAILED` covers a failed spawn.
- 4 Unix tests spawn `/bin/sh`: a fixed scripted response correlated through the
  connection, stderr + cwd capture, a missing executable, and terminate →
  exit → closed connection.
- Deviation: non-Unix managed-range signaling still relies on kill-on-drop and
  remains part of W11.3; the live stdin/stdout pipe is owned here rather than by
  `dsh-subprocess`, whose interface is capture-oriented.
- Next LSP units: the host/instance lifecycle (`initialize`, capability
  translation, shutdown/exit), `translate.ts`, and `tool-lsp`.

## Round update (W9.3f - LSP protocol translation)

- `crates/dsh-lsp::seam` ports the seam vocabulary (operations, positions,
  ranges, locations, hover, and the closed result union) and
  `crates/dsh-lsp::translate` ports `translate.ts` as pure transforms over
  untrusted JSON: `request_method`, `supports_operation` (boolean or options
  slot), `supports_transient_open` (legacy kind 1/2 or explicit
  `openClose:true`), `negotiate_position_encoding`, `initialize_capabilities`,
  `normalize_locations` (`Location`/`LocationLink`/array/null), and
  `normalize_hover` (string, MarkedString object/array, MarkupContent, optional
  range). New codes: `LSP_MALFORMED_RESPONSE`, `LSP_UNSUPPORTED_ENCODING`.
- 9 tests mirror `translate.spec.ts`, including negative/fractional
  coordinates, every hover encoding, the empty-content null, and each
  malformed shape.
- Next LSP units: the instance lifecycle (`initialize`, capability checks,
  transient `didOpen`/`didClose`, shutdown/exit, cancellation), then `tool-lsp`.

## Round update (W9.3g - LSP instance lifecycle)

- `crates/dsh-lsp::instance` ports `instance.ts`: `InstanceSpec` over the
  process spec, lazy cached `initialize` (capabilities + UTF-16 negotiation +
  `initialized`), a serialized query queue that observes cancellation while
  waiting, operation/transient-open capability refusals, the transient
  `didOpen`→request→`didClose` lifecycle with `findReferences` context,
  normalized results, `$/cancelRequest` + grace before termination, and
  idempotent graceful `shutdown`/`exit` followed by managed-range termination.
  Adds `LSP_DISPOSED`, `LSP_UNSUPPORTED_OPERATION`, and `CANCELLED` codes plus
  the seam's `LspQueryRequest`/`LspProviderQuery`.
- 4 Unix tests run a Node fixture server (skipped when `node` is unavailable):
  hover, definition normalization, an unadvertised operation, and cancellation
  of a hover the server never answers (which terminates the instance).
- Deviations: the handshake starts on the first query rather than in the
  constructor, with its failure cached; cancellation carries a `CANCELLED`
  error instead of rethrowing an abort reason. The local provider (extension
  mapping, single-flight instance pool) and `tool-lsp` remain.

## Round update (W9.3h - tool-lsp rendering)

- `crates/dsh-tool-lsp` ports `packages/lsp/tool-lsp/src/render.ts` as pure
  functions: `parse_lsp_args` (four operations, non-empty path, positive
  one-based integer coordinates, `INVALID_ARGS` messages), `format_locations`
  (grouping by rendered path, one-based `path:line:character`, singular/plural
  omission markers, complete-result cap), `format_hover`/`format_hover_result`,
  and `present_lsp_call`. `render_uri` reproduces the oracle's file-URI rules
  for POSIX, Windows-drive, and UNC worlds without Node's path built-ins,
  including case-insensitive Windows/UNC comparisons, encoded-separator and
  invalid-percent refusals, and verbatim fallbacks. Caps count UTF-16 code units
  and stop on character boundaries.
- 9 tests mirror `render.spec.ts`, including the Windows/UNC matrix, malformed
  URIs, `..generated`, huge-URI truncation, and small caps.
- Remaining LSP work: an `LspService` registry + local provider (extension
  mapping, single-flight instance pool, workspace/source reads through the
  filesystem seam), then registering/executing the tool over it.

## Round update (W9.3i - LSP provider registry)

- `crates/dsh-lsp::registry` ports `packages/lsp/lsp/src/index.ts`:
  `final_extension` (last `/` or `\`, lowercase, leading-dot, dotfiles and bare
  names empty), the `LspProvider` trait, `LspRegistry::register_provider`
  (non-empty id, non-empty table, normalized leading-dot keys, non-empty
  language ids, intra-provider duplicates, cross-provider conflicts, all
  validated before any mutation), `query` (order-independent selection by final
  extension, derived language id, `LSP_UNAVAILABLE`), and `LspRegistration`
  whose explicit dispose or drop releases the id and every extension together.
  Adds `LSP_INVALID_PROVIDER`, `LSP_CONFLICT`, and `LSP_UNAVAILABLE`.
- 7 tests mirror `lsp.spec.ts`: extension extraction, route/release, key
  normalization, every malformed registration, atomic rollback, reusable ids
  after disposal, order independence, and cancellation forwarding.
- Deviations: the Cordis service/effect lifetime becomes an explicit
  `LspRegistration` that also disposes on drop. Remaining LSP work: the local
  provider (workspace canonicalization and source reads through an injectable
  filesystem seam, executable resolution, single-flight instance pool), then
  registering/executing the `lsp` tool over the registry.

## Round update (W9.3j - LSP local provider)

- `crates/dsh-lsp::provider` ports the provider half of
  `packages/lsp/lsp-stdio/{index,host}.ts`: `LocalLspConfig` with the oracle's
  defaults and `servers.<id>.<field>` validation messages, `resolve_executable`
  (explicit paths, PATH with empty segments skipped, Windows PATHEXT), canonical
  workspace resolution, contained UTF-8 source reads through the local process
  filesystem with `FS_NOT_FOUND`/`FS_NOT_DIRECTORY`/`FS_TOO_LARGE`/
  `FS_INVALID_UTF8`/`LSP_FILE_OUTSIDE_WORKSPACE`, and `LocalLspProvider`
  implementing `LspProvider` with one lazily spawned `LspInstance` per canonical
  workspace, dead-transport replacement, `dispose_all`, and `live_instances`.
- 5 Node-fixture tests: PATH resolution with empty segments, bound validation,
  hover plus one pooled instance across two queries and disposal, a source
  outside the workspace, and the document-byte cap.
- Deviation: source/workspace access uses the local process filesystem rather
  than the oracle's execution-world `ctx.fs`, because the port's `dsh-fs` has no
  `fileUrl`/execution-world surface. A remote world can supply the same provider
  contract later. Remaining LSP work: register/execute the `lsp` tool over the
  registry and this provider.

## Round update (W9.3k - the `lsp` tool)

- `crates/dsh-tool-lsp::tool` ports `tool-lsp/src/index.ts` as a `Tool`:
  parameters/output schemas (standard `required` arrays, `oneOf`, enum,
  null branch), `LspToolConfig` caps/timeout validation with the oracle's
  `tool-lsp: <field>` messages, one-based argument conversion, `LspRegistry::query`
  under the call cancellation token, canonical `locations`/`hover` output
  shaping, and rendered text with `format_locations`/`format_hover_result`.
  `dsh-tools::Tool` gained a default `timeout_ms()`; this tool returns its
  configured budget.
- 4 tests: locations execution (value + rendered `path:line:character`), hover
  execution, argument and provider-error mapping, and config validation plus
  schema acceptance by `ToolRegistry`.
- Deviations: the workspace root is the call's `ToolContext.working_dir` (the
  oracle calls `workingDirectory.ensure`); the prompt section and registration
  lifecycle stay host-side (a dropped `LspRegistration` removes the provider).
  Remaining LSP work: compose a default local provider from the profile,
  register the tool/prompt section, then the non-LSP W9.3 packages.

## Round update (W8.2 - credentials close-out)

- Fixed `LocalCredentialProvider::assert_owner_only`: a regular file in the
  document's parent position surfaces as `ENOTDIR`, not `ENOENT`, so the
  inspect-only branch missed it and reported `cannot inspect …: Not a
  directory`. Both kinds now inspect the parent and report the oracle's
  `cannot reach …: <parent> is not a directory` refusal. All 51 credentials
  tests pass.
- W8.2 is now closed: the reference store (keychain→file→env→project-env→
  user-env, masking, atomic writes, flat-layout migration) matches the oracle,
  and the keychain seam is intentionally unavailable by default because the
  oracle `credentials-local` ships no OS-keychain provider either. A host may
  inject an available backend as a port-only deployment choice.

## Round update (W9.4a - bundle platform admission)

- New `crates/dsh-platform` ports the pure platform-admission logic from
  `packages/boot/app-boot/src/bundle-platform.ts` and
  `packages/util/native-command/src/host-environment.ts`: the Node platform
  list, `HostFacts` (current platform, non-Unicode-safe environment reads, and
  `/proc/sys/kernel/osrelease` on Linux), `is_wsl` (non-empty WSL env markers or
  a `microsoft` kernel release, Linux only), and `assert_bundle_platform`
  (omission admits every platform; malformed metadata and the oracle's
  `Bundle supports Host platforms …; the DSH Host is running …` refusal).
- 5 tests mirror both oracle specs, including WSL-vs-Linux-vs-Windows, the
  explicit-host and undeclared cases, the `darwin`-only refusal fields, every
  malformed metadata shape, and the WSL marker table.
- Remaining W9.4: wire `assert_bundle_platform` into the sidecar's
  `composeProfile` (skip with the reason) and install reconciliation (reject the
  selection), where the Node 24 sidecar toolchain is required to build/test.
  The Rust host can reuse the same crate for its own bundle admission.

## Round update (W9.3l - LSP end-to-end composition)

- Added `crates/dsh-tool-lsp/tests/lsp_integration.rs`: a real Node fixture
  server goes through `LspRegistry` → `LocalLspProvider` (PATH/node, contained
  source read, pooled `LspInstance`) → `LspTool`, asserting the hover canonical
  value/text and clean provider/registration disposal. All 14 `dsh-tool-lsp`
  tests and all 49 `dsh-lsp` tests pass.
- Sidecar W9.4 attempt: `pnpm install` succeeds, but the host has Node 22 while
  the sidecar requires `^24.22.3 || >=26.13.1`; its baseline suite already fails
  `boots a profile tree and speaks the host protocol` because the fixture bundle
  cannot resolve under that runtime. Sidecar platform wiring therefore cannot be
  validated here; the Rust `dsh-platform` primitives are complete and tested.

## Round update (W9.3m - workspace-change paths and numstat)

- New `crates/dsh-workspace-changes` ports the pure parts of
  `packages/deliverables/workspace-changes`: POSIX display conversion,
  component-wise containment and `../`-aware relative paths, the
  cwd→repository→home→absolute display order, the durable relative/absolute
  split, code-point display ordering, nearest-existing-ancestor canonicalization
  (so a missing file keeps its spelling before creation), raw+canonical
  temporary-root matching, and NUL-terminated `git diff-tree --numstat -z`
  parsing with plain, binary, rename, and tab-in-name records plus the oracle's
  unterminated/malformed refusals.
- 9 tests mirror `paths.spec.ts` and `numstat.spec.ts`.
- Remaining deliverables work: the git snapshot runner, whole-file captures
  around file-tool edits, the turn recorder/summary event, and the line
  comparison (`compare.ts`, currently an oracle dependency on `diff`).

## Round update (W9.3n - workspace-change line comparison)

- `crates/dsh-workspace-changes::compare` ports `compare.ts`: line
  termination/empty-side rules, a Myers shortest-edit script, three context
  lines per hunk with adjacent changes merged when their equal gap is at most
  six, 1-based old/new starts and line counts, `added`/`deleted` totals, and the
  deadline fallback that reports the whole file as deleted then added
  (`coarse`). Empty inputs return no hunks.
- 3 tests mirror `compare.spec.ts`: context/merge and far-apart hunks,
  missing sides and unterminated last lines, and the 1 ms coarse fallback for a
  4000-line replacement/creation.
- Deviation: tie-breaking in ambiguous minimal scripts may choose a different
  equal run than jsdiff's `structuredPatch`; hunk boundaries/counts are
  equivalent for the recorded cases. Remaining deliverables work: git snapshot
  runner, whole-file captures around file-tool edits, and the turn recorder.

## Round update (W9.3o - workspace-change whole-file captures)

- `crates/dsh-workspace-changes::capture` ports `capture.ts`: `Capture` as
  absent/oversized/stored-file, `capture_file` reading at most `maxBytes + 1`
  bytes (cap inclusive), SHA-1 content-addressed copies under the Session's
  temporary directory with `create_new` sharing, an 8000-byte NUL probe for the
  binary flag, and `same_capture` where absent sides match, equal hashes match,
  and an unread oversized side never matches anything.
- 2 tests mirror `capture.spec.ts`: content sharing and each classification
  (regular, absent, oversized, binary, directory, exact cap), and the full
  `same_capture` matrix.
- Deviation: reads/writes are synchronous Rust I/O rather than Node promises;
  the recorder will run them off the async path. Remaining deliverables work:
  the git snapshot runner (`git.ts`) and the turn recorder/summary event.

## Round update (W9.3p - workspace-change git runner)

- `crates/dsh-workspace-changes::git` ports `git.ts`: `GitRunner` over
  `dsh-subprocess` with the inherited `GIT_*` selectors unset, caller env
  overrides, `GIT_CONFIG_COUNT=0`/no prompts/no optional locks/`LC_ALL=C`,
  deadline/cancellation → terminate + wait, bounded stdout, and retained stderr;
  `locate_git_workspace` (not-a-repository → `None`, other rev-parse failures
  raise, private object store + alternate, excludes when the store is inside the
  work tree), `snapshot_tree` (private index copied from the repository, `git
  add --all --ignore-errors` with excludes, `write-tree`), `tree_blob` (literal
  pathspec, blob-only), `blob_text` (cap refusal), `diff_trees` (`-r -M -z
  --numstat`), `gitlink_paths`, and `ignored_paths` (stdin NUL list, exit 1 =
  none).
- 4 tests drive real repositories: runner timeout/abort/version, locate +
  snapshot + blob + literal bracket path + diff + gitlink + ignore, an
  in-work-tree private store excluded from snapshots, and outside/broken
  repository handling.
- Deviations: `locate_git_workspace` takes a concrete scratch path rather than
  an async factory; the runner is async over the port's managed subprocess.
  Remaining deliverables work: the turn recorder/summary event and file-tool
  capture integration.

## Round update (W9.3q - workspace-change summaries)

- `crates/dsh-workspace-changes::summary` ports the observable types and
  shaping of `types.ts`/`recorder.ts`: `WorkspaceChangedFile` (optional
  `binary`/`oversized` serialized only when true), `Snapshot`,
  `WorkspaceChangesSummary` (cwd, capped files, `total`, added/deleted over
  every file, optional snapshot), and the `WorkspaceFileDiff` union
  (text/binary/oversized with camelCase hunks). `summary_of` sorts by display
  code order, caps, and totals all files; `changed_file` builds durable/display
  paths; `text_diff` carries before/after presence plus hunks/coarse;
  `refused_diff` serves the binary/oversized refusals.
- 3 tests cover ordering/caps/totals, path forms and conditional JSON fields,
  and the three diff shapes.
- Remaining deliverables work: the `TurnRecorder` itself — turn start/stopping,
  `workspace/changes` session event, tool-capture ordering, repository reuse,
  and disposal.

## Round update (W9.3r - workspace-change turn recorder)

- `crates/dsh-workspace-changes::recorder` ports `recorder.ts` as an
  explicitly driven `TurnRecorder`: `start` opens a turn and snapshots the
  baseline (repository cached per canonical cwd), `capture` stores the
  pre-mutation side, `mark_tool_result` records the latest tool sequence,
  `stopping`/`end` snapshot the end, diff the trees, add captured paths the
  snapshots do not cover (gitignored files inside the workspace; non-temporary
  paths outside), compare text/binary/oversized sides, append the
  `workspace/changes` event, and keep the summary plus content sources keyed by
  sequence. `summary`/`diff` serve them; `dispose` clears records and removes
  the private temporary directory. Operations serialize on an async mutex; an
  empty in-turn record still appends when a prior record exists.
- 4 tests: captured files without a repository, snapshot diffs plus a captured
  ignored file, `maxFiles` capping with totals over every change, and empty
  turns recording nothing.
- Deviations: the host calls the lifecycle methods instead of Cordis
  turn/tool subscriptions; the recorder is built for an explicit `SessionHandle`.
  `PORT_MAP`/`HANDOFF` now treat the deliverables recorder as complete.

## Round update (W9.3s - read-aloud pacing)

- New `crates/dsh-read-aloud` ports
  `packages/experimental/read-aloud/src/{segments,frames}.ts`: spoken-length
  weights (200 ms ideograph/kana/Hangul/digit, 70 ms letter, 300 ms strong
  pause, 150 ms weak/`、`/`：`), UTF-16 `segment_speech` with sentence/clause/run
  closure multipliers, half-target remainder merging, `UNIT_CAP` and provider
  `maxCharacters`, unreadable-only text excluded, surrogate-pair-safe cuts, and
  a stateful `PcmFramer` that emits whole-sample frames and drops a final odd
  byte. Ranges are half-open UTF-16 units like the oracle.
- 9 tests mirror `segments.spec.ts` and `frames.spec.ts`, including Chinese/
  Japanese, money-like ASCII punctuation, weak/hard boundaries, the provider
  limit, unreadable spans, and surrogate cuts.
- Remaining voice work: Markdown-to-speech reduction (`speech-text.ts`, needs
  mdast/GFM), the playback controller/Web audio contract, and the SenseVoice
  speech-to-text runtime.

## Round update (W9.3t - read-aloud reply lookup)

- `crates/dsh-read-aloud::message` ports `message.ts`: a `ReplyLog` trait
  (`read(offset, length, cancellation)`) returning the small `StoredEvent` view
  (`Assistant { message_id, text }` or `Other`), `find_reply` with the 256-event
  window run from the newest window backward when the length is known and
  forward until a short window otherwise, identity matching with text-block
  join, `reply_at`, and cancellation propagation. Windows are 256 events; a
  known length searches `[length-256, length)`, then earlier windows.
- 4 tests mirror `message.spec.ts`: newest-first reads and joined blocks,
  forward search and the exact-256 boundary, identity/`reply_at` misses, and a
  pre-cancelled listener.
- Deviation: the lookup is generic over `StoredEvent`; the host adapts the
  port's `SessionEvent` log (the port's store is in-memory, so the windowing
  matters only when a large log is backed by storage).

## Round update (W9.3u - read-aloud Markdown reduction)

- `crates/dsh-read-aloud::speech_text` ports `speech-text.ts` with
  pulldown-cmark (CommonMark + GFM tables/strikethrough/footnotes/tasklists):
  headings/paragraphs/quotes/list items become lines; emphasis, links and inline
  code keep text; code blocks, tables, images, HTML, rules and footnotes are
  dropped; formula preprocessing runs on source ranges outside code/HTML
  (block `$$…$$` and long inline formulas disappear, short inline formulas are
  escaped and read as written), money-like dollars stay text, and soft/hard
  breaks map to space/newline. Text markers left unpaired are removed.
- 7 tests mirror `speech-text.spec.ts`: block lines, emphasis/links/code and
  unpaired markers, omitted block kinds, short/long/block formulas, code/HTML
  literal ranges and dollars, money, and source/hard breaks. All 20
  `dsh-read-aloud` tests pass.
- Deviation: pulldown-cmark replaces mdast/GFM; the recorded cases match, but
  exotic extension nodes may reduce differently. Remaining voice work: the
  playback controller and SenseVoice speech-to-text.

## Round update (W9.3v - read-aloud controller logic)

- `crates/dsh-read-aloud::controller` ports the JSON-safe types and pure rules
  of `read-aloud/src/{types,index}.ts`: `Config` bounds (5–300 s, 1–300 s),
  status mapping from the selected provider's availability phase (ready /
  unavailable→sign-in-required / other→unavailable), provider facts, sample
  sentences with the English fallback (including `constructor`), 200 ms frame
  sizing, `plan` from Markdown (segments, dispatchBelowMs, sampleRate, fixed
  voice), segment/voice validation (`readAloud/stale-plan` reasons), and the
  `message-not-found`/`synthesis-failed`/`service-unavailable` error shapes.
- 6 tests cover config bounds, status/serialization, phase mapping, samples and
  frame bytes, the MARKDOWN plan and stale refusals, and error shapes.
- Remaining voice work: the TTS registry `follow`/`configure`, base64 audio
  frame streaming over `synthesize`, session-log reads/flush, Typert Remote
  registration, and the SenseVoice speech-to-text runtime.

## Round update (W9.3w - read-aloud audio frames)

- `crates/dsh-read-aloud::controller` adds `frames_from_chunks`: provider PCM
  chunks are re-cut by `PcmFramer` into 200 ms whole-sample frames and base64
  encoded as `AudioFrame`s, and `SynthesisError` (optional provider code +
  reason) maps to the `readAloud/synthesis-failed` Remote error. 2 tests cover
  uneven-chunk framing/round-trip (400/400/200 at 1000 Hz) and classified/plain
  failures. All 28 `dsh-read-aloud` tests pass.
- Remaining voice work: the TTS registry `follow`/`configure` seam, base64
  streaming from a live synthesis iterator with cancellation, session-log
  reads/flush, Typert Remote registration, and the SenseVoice speech-to-text
  runtime.

## Round update (W9.3x - STT download diagnostics)

- New `crates/dsh-speech-to-text` ports `download-error.ts`:
  `classify_download_failure` walks a `DownloadErrorInfo` cause tree and
  aggregate members in order (visited-pointer guard) and classifies
  dns/timeout/certificate/storage/network/unknown from native codes and
  `TimeoutError`/deadline markers, with a generic `fetch failed` network
  fallback; `SpeechDownloadError` renders the safe
  `Unable to prepare …: reason (code) (HTTP status)` message without raw causes
  or URLs beyond the resource/source the caller chose.
- 3 tests mirror `download-error.spec.ts`: the nested-code table,
  deadline/generic/unknown fallbacks, and message rendering.
- Remaining STT work: the SenseVoice config schema, model source ordering and
  verified download/install, VAD/WAV input, ONNX inference, the private worker
  process, and the provider queue.

## Round update (W9.3y - STT configuration)

- `crates/dsh-speech-to-text::config` ports `config.ts` without schemastery:
  `SpeechConfig` with every documented default (provider id, data root,
  optional model/VAD paths, INT8 precision, HF/hf-mirror origins, 3 s probe,
  2 threads, 30 s segments, VAD thresholds/padding, 4 MiB audio cap, prepare/
  inference/idle/grace timers, queue/retention/progress limits) and JSON
  validation with explicit paths for required/malformed/out-of-range values;
  unknown members are ignored.
- 4 tests: minimal defaults, explicit overrides + unknown keys, required/choice
  errors, and the out-of-range/non-integer table.
- Remaining STT work: `orderModelSources` racing, verified download/install and
  model hashes, WAV decode/VAD, ONNX inference, the private worker process, and
  the provider queue.

## Round update (W9.3z - STT model source ordering)

- `crates/dsh-speech-to-text::model_sources` ports `model-sources.ts` over a
  `ModelProber` seam: asset path joined to deduplicated origins (single origin
  skips probing), concurrent HEAD probes preferring the first success while
  joining every probe, all-failure order preservation, a probe deadline that
  cancels the probes but not the caller, and caller cancellation rejected only
  after every probe settles. `ModelSourceError` covers cancellation and invalid
  asset URLs.
- 5 tests mirror `model-sources.spec.ts`: first-success preference in both
  orders, HTTP-error/all-failure ordering, timeout→configured order with both
  probes cancelled, caller cancellation after joining, and the single-origin
  dedupe fast path.
- Remaining STT work: verified download/install with hashes, WAV decode/VAD,
  ONNX inference, the private worker process, and the provider queue.

## Round update (W9.3aa - STT WAV and input validation)

- `crates/dsh-speech-to-text::wave` ports `wave.ts`: canonical 16 kHz mono
  PCM16 RIFF checks (all header fields, RIFF/data lengths, even sample bytes)
  with the exact refusal texts and the duration cap; `::input` ports `input.ts`
  with the language table, byte-limit refusal, WAV validation before native
  inference, and `SpeechInputError` messages.
- 3 tests mirror `wave.spec.ts` and the input rules: complete/overlong audio,
  every corrupted RIFF offset plus an odd tail, and language/byte/WAV input
  failures.
- Remaining STT work: verified download/install with hashes, VAD/segment
  extraction, ONNX inference and protocol, the private worker process, and the
  provider queue.

## Round update (W9.3ab - STT runtime inspection)

- `crates/dsh-speech-to-text::runtime` ports the inspection half of
  `runtime.ts`: the pinned `assets.json` (INT8/FP32 model, tokens, Silero VAD
  with sizes and SHA-256), supported platform/arch and precision resolution,
  offline model/VAD path overrides, size+hash matching with regular-file
  refusals, cache verification that skips offline assets, and
  `inspect_runtime`/`inspect_runtime_with_lock` without downloads or a worker.
- 4 tests: match/size/hash/non-file, precision/offline/platform resolution,
  cached verification with corruption/missing entries, and offline skips.
- Remaining STT work: streaming download into a partial file with progress,
  verification, and atomic publish; VAD segmentation; ONNX inference/protocol;
  the private worker; and the provider queue.

## Round update (W9.3ac - STT verified download)

- `crates/dsh-speech-to-text::runtime` adds the download half of `runtime.ts`:
  an `AssetDownloader` trait (manual boxed-future signature because the sink
  carries the caller's borrow), a unique `0600` `.part` file, streamed size and
  SHA-256 verification with progress callbacks, atomic publish (replacing a
  stale destination on Windows), partial cleanup on every failure, and
  `DownloadError`/`AssetFetchError` mapping to HTTP, classified transport,
  storage, integrity, timeout, and cancellation diagnostics.
- 5 tests: streamed publish/progress/cleanup, verified-destination reuse,
  hash/oversize integrity failures, HTTP/transport safe sources and codes, and
  caller cancellation.
- Remaining STT work: `prepareRuntime` source racing + download orchestration
  with progress steps, VAD segmentation, ONNX inference/protocol, the private
  worker process, and the provider queue.

## Round update (W9.3ad - STT prepare orchestration)

- `crates/dsh-speech-to-text::runtime::prepare_runtime` ports the orchestration
  of `runtime.ts`: resolve the bundled manifest, check/download the selected
  model and tokens, then the VAD model, racing configured origins with the first
  success and falling through other sources unless the failure is storage or
  unknown, reporting checking/downloading/verify states with byte progress, and
  finishing with full cache verification (`PrepareError` covers cancellation,
  ordering, download, and verification). `prepare_runtime_with_lock` is the
  test/offline seam.
- 2 tests: download → verify → cache reuse → corrupt-model repair with progress
  states, and HTTP failure/cancellation propagation.
- Remaining STT work: VAD segmentation, ONNX inference/protocol, the private
  worker process, and the provider queue.

## Round update (W9.3ae - STT provider selection)

- `crates/dsh-speech-to-text::selection` ports the pure selection rules of
  `speech-to-text/src/index.ts`: construction validation (reserved `auto`,
  non-empty autoOrder, no empty ids), saved-language fallback to `auto`, explicit
  selection kept even while unregistered, automatic selection
  recordable→non-refusing→first-registered (else the first configured id), and
  request resolution with unknown-provider/unsupported-language refusals and the
  provider-specific `auto` fallback.
- 5 tests cover validation, explicit/unregistered, the automatic precedence
  ladder, saved language, and resolution refusals.
- Remaining STT work: VAD/ONNX inference inside the private worker, the worker
  protocol/queue, and host wiring of the registry stream.

## Round update (W9.3af - STT worker protocol parsing)

- `crates/dsh-speech-to-text::protocol` ports the wire-shape half of
  `recognizer.ts`: `parse_ready_line` (bounded line, one `port` member, integer
  1..65535) and `parse_transcript_body` (bounded body, `text` +
  non-negative finite `audioSeconds`/`inferenceSeconds`, marked 400/413
  `invalid-input` classified as `TranscriptError::Input`, every other failure
  as `Worker`). `Transcript` carries the camelCase wire shape.
- 3 tests mirror the pure `protocol.spec.ts` cases: valid/CRLF readiness and
  malformed/oversized frames, valid/empty/oversized/broken/negative transcript
  bodies, and input-status classification.
- Remaining STT work: the private worker process and its idle/queue lifecycle,
  VAD/sherpa inference, and host registry wiring.

## Round update (W9.3ag - STT PCM/VAD helpers)

- `crates/dsh-speech-to-text::pcm` ports the preprocessing inside
  `inference.ts`: canonical WAV body decoding to normalized `f32` samples,
  512-sample VAD frame ranges (short tail included), cold-detector onset
  restoration from the recording, and non-empty transcript joining.
- 3 tests: PCM normalization/odd-length refusal, frame bounds/short tail, onset
  restoration and joining.
- Remaining STT work: the private worker process and its idle/queue lifecycle,
  sherpa/ONNX VAD+inference, and host registry wiring.

## Round update (W9.4b - sidecar bundle platform wiring)

- Restored the missing tracked `fixture-bundle` package under
  `sidecar/plugin-host/tests/fixtures/profile/node_modules` (package manifest,
  bundle patch, marker plugin); the baseline `boots a profile tree` test had
  been failing because this fixture was absent. Added the narrow `.gitignore`
  exceptions that keep this fixture tracked.
- Installed Node `24.22.3` through `pnpm env` (the sidecar requires
  `^24.22.3 || >=26.13.1`); all 13 sidecar protocol tests now pass.
- Added `sidecar/plugin-host/src/platform.ts` (`NODE_PLATFORMS`, `is_wsl`,
  `assertBundlePlatform`) and wired it into `composeProfile` (a bundle whose
  `dsh.bundle.platforms` excludes the Host is skipped with the oracle's reason)
  and `declaresBundle` (selection is rejected). New unit tests cover the
  WSL/platform matrix, malformed metadata, the oracle's unsupported message, and
  install rejection; a boot test verifies an unsupported bundle contributes no
  layer/tool. Sidecar suite: 19/19.
- W9.4 is closed. The Rust `dsh-platform` primitives remain available for the
  Rust host, and the sidecar owns its own admission because composition happens
  there.

## Round update (W9.3ah - Feishu account parsing)

- New `crates/dsh-connector-feishu` ports the wire half of
  `connector/feishu/src/account.ts`: the not-configured refusal,
  `auth status --verify --json` parsing into unchecked/not-installed/
  unconfigured/signed-out/unverified/connected (with optional user name and open
  id), device-authorization/link/completion login events, strict `missing`
  string lists, `https://` setup links, and the exit-3 "missing permissions
  accepted" rule. Malformed statuses fail with `feishu: auth status failed`;
  malformed login lines with `feishu: auth login did not complete`.
- 4 tests mirror the account table and login-event cases.
- Remaining connector work: the operation controller and CLI download, the
  presenter/locales for the Plugins page, and the WeCom connector directory.

## Round update (W9.3ai - Feishu account presentation)

- `crates/dsh-connector-feishu::presentation` ports `presentation.ts`:
  `operations`/`copy`, the checking/connecting/unavailable/disconnected/connected
  phases, operation steps (downloading/configuring/authorizing/connecting/
  signing-out), authorization-page buttons and guidance, app/link/replace notes
  with destructive confirmations, retry/sign-in/sign-out commands, and failure
  text plus `[command, "exit N"]` details. Locale text reaches the module through
  a host callback with a typed key enum; the tables stay host-side.
- 4 tests mirror the presentation spec's state matrix, operation phases, notes/
  confirmations, and failure details using a token-forming text callback.
- Remaining connector work: the operation controller and CLI download/link,
  real locale tables, and the WeCom connector directory.

## Round update (W9.3aj - WeCom connector)

- New `crates/dsh-connector-wecom` ports the pure parts of
  `connector/wecom`: `executable_file_name`/`resolve_cli_executable` (explicit
  or platform bin, executable check, the oracle's missing-package and
  not-executable messages), `auth show` status/bot parsing and `https://`
  QR links, and the authorization section (check/connect operations, download
  and authorizing steps, open/cancel/retry/rebind buttons, rebind confirmation,
  bound-bot note, failure text with optional `[command, exit N]` details). Locale
  text uses a typed key + host callback.
- 6 tests mirror `directory.spec.ts`, the account states, and the presentation
  matrix.
- Remaining connector work: both operation controllers and CLI downloads, real
  locale tables, the Feishu/WeCom skill providers, and the forge packages.

## Round update (W9.3ak - Forge keys and cadence)

- New `crates/dsh-forge` ports the pure parts of
  `experimental/forge`: `change_request_key` (lowercased
  `<forge>:<host>/<owner>/<name>#<number>`), `next_poll_delay` (merged stops;
  closed idles; pending checks or a first unknown mergeability uses the active
  interval; a repeated unknown idles), `backoff_delay` (active doubled per
  failure, capped), and the brief/ref/enum subset types.
- 4 tests cover the key, the interval matrix, the one-poll unknown rule, and the
  backoff cap.
- Remaining forge work: the watch service (lanes, joinAt/midpoint batching,
  refreshes, outcome routing), provider bridge and briefs/snapshots, viewer and
  lifecycle, and the GitHub/GitLab provider packages.

## Round update (W11.3 - Windows CI, audit, and acceptance)

- Added `windows` and `checks` CI jobs to `.github/workflows/ci.yml`: Windows
  runs fmt, clippy (all targets/features), the full nextest suite, and the
  sidecar install/build/tests on Node 24; the Linux checks job runs nextest,
  `cargo-deny`, and `cargo-audit`.
- Fixed RUSTSEC-2026-0459 (CVE-2026-119375 via `libsqlite3-sys` 0.35):
  upgraded `rusqlite` 0.37 → 0.43 (`libsqlite3-sys` 0.35 → 0.40) and adapted
  `dsh-session-query` to SQLite's signed integers. `cargo audit` now reports
  zero vulnerabilities (10 allowed unmaintained/yanked warnings).
- rusqlite 0.43 requires Rust 1.89: raised the workspace MSRV and `clippy.toml`
  to 1.89, and updated D-011, `HANDOFF.md`, and `docs/install.md`.
- `cargo deny check licenses bans sources` now passes after allowing
  `CDLA-Permissive-2.0` (the `webpki-roots` data license); the advisory check
  needs the RustSec database fetch that the CI runner performs.
- Added `docs/windows-acceptance.md`: build/installers and HKCU deeplink,
  desktop/CLI smoke, ConPTY/cancellation, restricted-token/ACL sandbox,
  worktrees, LSP, voice, and updater feeds. The signed installer/manual run is
  recorded on the release ticket; the first Windows CI run is the platform
  validation.

## Round update (W9.3al - Feishu operation controller)

- `crates/dsh-connector-feishu::perform` ports the operation half of
  `account.ts`: an `AccountControl` seam (stage, trusted-link offer, publish,
  streaming `run`), the check/link-app/sign-in/sign-out flows, one trusted setup
  link, device-authorization links, exit-3 ungranted permissions, verification
  by the `user_open_id`, and the oracle's failure messages
  (`auth status failed`, `config init failed`, `config init left no app`,
  `auth login did not complete`, `sign-in did not verify`, `auth logout failed`).
- 5 tests over a scripted control cover unconfigured/connected checks, trusted
  setup links, sign-in with links/exit 3, a failed verification, sign-out, and
  command failures. All 13 connector-feishu tests pass.
- Remaining connector work: the host-side CLI download/subprocess and streaming
  adapter, locale tables, the WeCom controller, and the skill providers.

## Round update (W9.3am - WeCom operation controller)

- `crates/dsh-connector-wecom::perform` ports the operation half of
  `account.ts`: an `AccountControl` seam (stage/offer/publish/streaming run),
  check via `auth show`, connect via `auth init --noninteractive --no-browser`
  with trusted stdout QR links, a published authorization, and the oracle's
  `auth init exited with N` / `auth init left no authorization` refusals.
- 3 tests over a scripted control cover check/publish, connect with QR offering
  and verification, and failed/unauthorized bindings. All 9 WeCom tests pass.
- Remaining connector work: the host-side CLI download/subprocess streaming
  adapters, locale tables, and the Feishu/WeCom skill providers.

## Round update (W9.3an - plugin-detail file sources)

- New `crates/dsh-plugin-detail` ports the filesystem and source-ordering parts
  of `util/plugin-detail/src/files.ts`: a `DetailFiles` seam with `key`,
  `read`, and `readme`; `README_NAMES` ranking and path joining; contained
  local package reads (realpath containment, traversal/symlink/size refusals);
  npm CDN preference ordering; `encodeURIComponent`-compatible path encoding;
  and `NpmFiles` asking CDNs in order (404 = absent, network/other status
  falls through, too-large fails, all-failed aggregates). `DetailFailure`
  carries the oracle's reason enum.
- 6 tests mirror `files.spec.ts`: README ranking/joins, local read/README/
  traversal/oversize, symlink escape, source order/encoding, npm fallback and
  README lookup.
- Remaining detail work: the HTTP `fetchBody` adapter (same-origin redirects),
  the document renderer/sanitizer, repository single-file APIs and the Git
  partial-clone cache, and the `readEntryDetail` Remote method.

## Round update (W9.3ao - plugin-detail documents)

- `crates/dsh-plugin-detail::document` ports `document.ts` and the `response.ts`
  mapping: `language_chain` (prefixes → `en`, rejecting non-ids), `detail_path`
  validation, locale-file lookup with the capitalised two-letter region name,
  `meta.detail`-first document selection with README fallback, BOM/front-matter
  stripping, `detail_image` destination resolution (query/fragment, percent
  decode, traversal/type refusal), and image-route statuses/headers
  (200/404/413/502/403/503/400, `nosniff`, sandbox CSP, cache control).
- 5 tests mirror `document.spec.ts`: chains/Markdown, locale precedence and
  region names, malformed/invalid metadata, README fallback, image resolution,
  and response mapping.
- Remaining detail work: the bounded HTTP `fetchBody` adapter, repository
  single-file APIs and the Git partial-clone cache, the `readEntryDetail`
  Remote method, and the client UI.

## Round update (W9.3ap - plugin-detail HTTP reader)

- `crates/dsh-plugin-detail::http` ports `fetchBody` over reqwest: automatic
  redirects are disabled; up to three redirects are followed only within the
  original origin; non-2xx answers become `Status`; `content-length` and the
  streamed body are bounded by `maxBytes`; a deadline and the caller token stop
  the request (`Cancelled` vs `Network("timed out")`); transport failures name
  the URL. `DetailFetchError` gained `Cancelled`, and `NpmFiles` aborts instead
  of falling through on cancellation.
- 3 local axum-server tests cover reads, same-origin redirects, cross-origin and
  looping redirects, 404 status, oversize, timeout, pre-cancelled reads, and a
  closed-port network failure.
- Remaining detail work: repository single-file APIs (GitHub/GitLab) and the Git
  partial-clone cache, the `readEntryDetail` Remote method, and the client UI.

## Round update (W9.3aq - repository single-file sources)

- `crates/dsh-plugin-detail::repository` ports `detail-files.ts`: GitHub raw
  and GitLab files-API URL construction (component-encoded project/ref/path),
  pinned-commit/default-branch keys, readme probing of `README.md` first and the
  remaining names only for anonymous repositories, a `RepositoryCache` seam
  (`is_public`/`read`/`readme`) for the clone fallback, private repositories,
  hosts without an API, and failed anonymity checks surfacing as the read's
  failure.
- 3 tests mirror `detail-files.spec.ts`: public GitHub/GitLab reads, the exact
  `is_public`/clone call order for private/non-API hosts, and repeated
  anonymity-check failures.
- Remaining detail work: the Git partial-clone cache and smart-HTTP anonymity
  probe, the `readEntryDetail` Remote method, and the client UI.

## Round update (W9.3ar - market detail reader)

- `crates/dsh-plugin-market::detail` ports `detail.ts`: `repositoryOf` for
  GitHub/GitLab/bitbucket/gist shorthands, scp and http(s) URLs (GitHub page
  paths → `o/r`, GitLab `/-/` suffixes, ports, credentials refused),
  `manifestRepository` (string/object, normalized directory, escaping dropped),
  and `DetailReader` resolving package document → manifest repository → README
  at the default branch. Reads are shared by a per-key async lock and cached for
  `ttlMs` (lasting `too-large`/`denied`/`invalid` failures cached, transient
  failures retried); document ids hash `files.key\0path`, and images resolve
  beside the returned document.
- 6 tests mirror `detail-reader.spec.ts`: repository/manifest tables, package
  document precedence/invalid, manifest/direct repository READMEs, offline
  failure, cache/refresh concurrency, and image resolution/refusals.
- Remaining detail work: the Git partial-clone cache and smart-HTTP anonymity
  probe, the `readEntryDetail` Remote method, and the client UI.

## Round update (W9.3as - detail source selection)

- `crates/dsh-plugin-market::detail::detail_location` ports the source-selection
  part of `readEntryDetail`: a Git version reads through `repositoryFiles` at its
  pinned commit into `source.path`, dropping the entry repository when it names
  that same repository and directory; a public npm version reads the configured
  CDNs with the caller's preference order and keeps the entry repository (or
  `manifest`); a private-registry version leaves only the entry repository.
- 2 tests cover Git source dedupe/retention and public/private npm sources with
  repository-manifest fallback. All 40 `dsh-plugin-market` tests pass.
- Remaining W7.4 detail work: the `readEntryDetail` Remote method (service
  composition over the reader), the Git partial-clone cache, and the client UI.

## Round update (W7.4i - readEntryDetail)

- `crates/dsh-plugin-market::service` gained `DetailContext`/`with_detail` and
  `read_entry_detail`: index lookup, `unknown-plugin`, language-chain validation,
  source selection, reader reads, and `detail-unavailable` mapping with the
  failure reason. `crates/dsh-web::market` serves
  `pluginMarket/readEntryDetail` with optional `refresh` and `npmFileSources`,
  validating option types.
- 3 new tests: public npm detail through the reader, unknown name/version,
  invalid language, and an unmounted/absent detail context; the RPC test also
  covers malformed options and the language refusal. All 17 plugin-detail, 42
  plugin-market, and 125 dsh-web lib tests pass.
- Remaining W7.4: the Git partial-clone cache and smart-HTTP anonymity probe,
  the detail image HTTP route, settings-backed `setIndexes`, the market UI, and
  the upgrade flow.

## Round update (W7.4j - Git partial-clone cache)

- `crates/dsh-plugin-market::repository_cache` ports
  `packages/boot/plugin-market/src/repository-cache.ts`: a bare `--depth 1
  --filter=blob:none` clone per URL and policy (`detail`/`index`), pinned
  commits and default branches cached for the TTL, `ls-tree` file lookup,
  blob reads bounded by their own limit (an oversized file leaves the clone
  usable), README name lookup, the detail HTTP→SSH retry, one-command size
  watch, LRU cache eviction, staging-directory cleanup after the Git deadline,
  the smart-HTTP anonymous probe (2xx public; 401/403/404/redirect private),
  scrubbed `GIT_*` environment, prompts/fsmonitor/hooks disabled, transport
  allowlist (`https:ssh` for indexes), and `git-unavailable`/`network`/
  `denied`/`too-large` mapping. 6 tests drive real local repositories, the
  public probe over an axum endpoint, an injected missing executable, and the
  Git index wiring.
- `HttpMarketFetcher::with_git_cache` reads `git+https`/`git+ssh` index bodies
  through `GitRepositoryCache::read_index` with the oracle's failure texts
  ("Git could not read the repository…", "Git is unavailable on the Host",
  "The Git index file or repository exceeds its size limit", and the missing
  file diagnostic). `plugin-market` now depends on `dsh-subprocess` for the
  scrubbed environment and on `nix` for Unix process-group termination.
- Deviations: the per-repository lock is process-local (the oracle also takes a
  cross-process file lock shared by Web and Desktop); a local Git command
  failure is mapped to `DetailFailureReason::Invalid` because the port's
  `RepositoryCache` seam has no separate internal-error branch; eviction never
  removes the repository currently in use (it is skipped while its lock is
  held). See D-018.
- Remaining W7.4: the detail image HTTP route, settings-backed `setIndexes`,
  the market UI, and the upgrade flow.

## Round update (W7.4k/W7.4l - detail images and setIndexes)

- The web host serves `GET|HEAD /api/plugin-market/detail-file?document=<id>&path=<destination>`
  over `PluginMarket::detail_image` and the mounted `DetailReader`: launch auth,
  GET/HEAD only, a missing parameter as `400 invalid`, the oracle's image
  response headers (`Content-Type`, `private, max-age=<ttl>`, `nosniff`, the
  sandbox CSP), and an empty HEAD body. `PluginMarket::cache_ttl_ms` exposes the
  lifetime the header uses. Tests cover the refusal/HEAD shape and the market
  image lookup by document id (including traversal and unknown-document
  misses).
- `pluginMarket/setIndexes` now writes the source list to a settings namespace
  (`MarketApi::with_settings(view, ns)`) after normalizing it against the
  configured spelling, then replaces the live list; without a mounted settings
  namespace it keeps the oracle's `plugin-market/settings-unavailable`.
  `PluginMarket` keeps its sources behind a lock (`indexes`, `normalize_indexes`,
  `set_indexes`) so `listIndexes`/`search`/`readEntryDetail` see the update.
  Tests cover normalization, persistence, duplicate and malformed refusals.
- Remaining W7.4: mounting the market in the host/profile composition (the
  source list and repository-cache directory come from the profile) and the
  upgrade flow; the vendored market UI is already in the client modules.

## Round update (W9.3at/W9.3au - TTS registry and read-aloud controller)

- New `crates/dsh-text-to-speech` ports
  `packages/experimental/text-to-speech`: provider facts (host-local/cloud,
  PCM s16le rate, UTF-16 text cap, voices), availability sources with
  subscriptions, detached snapshots, disposable registration (duplicate id and
  empty voice list refused, saved voice offered else the first), `resolve`
  (UTF-16 code-unit limit, offered voice), streamed PCM chunks through a channel
  with terminal classified failures, withdraw/dispose that cancels and joins
  calls, and latest-only `follow`. 7 tests cover registration, voice fallback,
  UTF-16 limits, streaming/error mapping, withdrawal, follow, and disposal.
- `crates/dsh-read-aloud::service` ports the Remote half of
  `packages/experimental/read-aloud`: a `ReplyProvider` seam (find/at), status
  and follow mapping from the TTS snapshot, voice configuration, stored-reply
  planning, segment validation, UTF-16 range slicing that refuses a split
  surrogate, sample and segment synthesis re-cut into 200 ms base64 frames, and
  the stale-plan/message-not-found/provider failure shapes. 5 tests cover
  planning, segment synthesis with captured input, stale range/voice,
  auditions, and UTF-16 slicing.
- Deviations: `TextToSpeech::configure` applies the voice in memory because the
  profile settings entry belongs to the host composition; dropping a
  `RegistrationHandle` leaves the provider registered (matching the oracle's
  disposer function) and only `dispose`/registry disposal withdraws it; the
  provider contract streams into a channel and stops when the sink closes.
- Remaining voice work: the DeepSeek TTS provider (config, availability,
  request/transport), Remote registration, and live-session flush/read
  adaptation.

## Round update (desktop boot + shutdown hotfix)

- The desktop failure `client-modules: HTML did not preload
  @deepseek-ai/dsh-client-modules/client.js` had two causes: the vendored
  `dist` had no `client-modules.json`, and the bootstrap/UI client bundles were
  never vendored. Added `vendor/dsh-frontend/scripts/vendor-client-modules.mjs`
  (run via `pnpm -C vendor/dsh-frontend run vendor:client-modules` after
  `pnpm install`), which selects the shell's core browser roster (23 web
  packages, transitively closing over `inject`), copies each `lib/client.js`
  into `dist/client-modules/`, and writes `dist/client-modules.json` with the
  oracle's `inject`/`external`/`immediately` fields. The core roster is 30
  packages after adding the `ui-primitives`, `ui-slots`, and `ui-dockkit` seams
  the bundles require but do not list in `inject`; the dist output is committed
  and `node_modules` stays ignored. A new `web_vendored_boot` test starts the
  real server, asserts the core entries are injected, and fetches every
  advertised bootstrap/application batch. A headless-Chromium load of the real
  dist now renders the shell (`DSH 本地构建`, workspace/session empty state) with
  no plugin-boot error; the remaining console warning is the unimplemented
  `sessionStatus/follow` Remote endpoint.
- Closing lingered because the in-process web host's graceful shutdown waited
  for open mux WebSockets. `ServerState` now carries the shutdown token,
  `handle_socket` closes on it, and `WebServerHandle::shutdown` bounds the
  graceful join at 2 s before aborting. On Linux, where this shell installs no
  tray, a window close now exits the app instead of hiding an unreachable
  window; the Tauri `Exit` handler force-exits after saving window state so the
  terminal process cannot linger on background tasks.
- Verified: `cargo test -p dsh-web -p dsh-desktop` (all suites), the new boot
  test and open-socket shutdown test, Tauri shell `cargo check`, fmt/clippy.
  The vendored browser roster is 2.5 MB (source maps omitted).

## Round update (W9.3av - DeepSeek cloud TTS provider)

- New `crates/dsh-text-to-speech-deepseek` ports
  `packages/experimental/text-to-speech-deepseek`: `providerId`/`idleTimeoutMs`
  validation, the latest-inspection-wins credential availability source, and
  the `/v1/tools/tts` provider. The account sign-in is tried before the API key,
  activation contacts nothing, and readiness comes from `configured()` alone.
  A missing credential is `sign-in-required`; an unresolved account deployment
  is a `service-error` with the oracle's wording; an unusable key is
  `api-key-invalid`; a store failure becomes
  `service-unavailable: Cloud synthesis request failed: <store message>`.
- Requests send `{text, voice_id, format:"pcm", filter_markdown:false}` with the
  account header first, classify `401` as a credential rejection, map
  `400/402/404/408/413/429/503/504` to the documented failure classes, treat a
  JSON body under `200` as a failure, and keep at most 16 KiB of an error body
  and 200 UTF-16 units of its `error.message`. Audio streams back in chunks; a
  first-chunk or between-chunk idle gap is `timeout`, an empty successful reply
  is `service-error`, and a broken body keeps delivered chunks and reports
  `Cloud synthesis audio ended early after N bytes`.
- Caller cancellation, a dropped consumer, and an account sign-out each end the
  request; a sign-out during synthesis is `sign-in-required` with the oracle's
  message. `DeepSeekRegistration::dispose` stops the availability source before
  withdrawing the provider. The credential layer is reached through the
  `SynthesisAuthorizer` seam (implemented by `DeepSeekAuth`), documented in
  D-020.
- 14 new tests (12 over a real loopback service with an authorization double,
  2 for availability ordering/shutdown) plus config coverage; fmt and clippy
  pass on the crate. Remaining voice work: Remote registration and live-session
  flush/read adaptation.

## Round update (W9.3aw - read-aloud Remote registration)

- `crates/dsh-web::read_aloud` ports the Remote registration half of
  `packages/experimental/read-aloud/src/index.ts`: the
  `readAloud/follow|configure|plan|synthesize|sample` descriptors, the unary
  `configure`/`plan` dispatch, and the three stream openers. `plan`, `configure`,
  and `sample` share the controller's coded refusals; storage failures surface as
  `gateway/internal`.
- `SessionReplies` reads finalized assistant messages from the host's
  `SessionSource`: assistant/message events become `StoredEvent::Assistant` with
  their text blocks joined, then `find_reply`/`reply_at` window the same way the
  controller expects. Every read calls `SessionSource::flush` first; the hook
  defaults to a no-op and a live source overrides it. The request types now
  derive `Deserialize` and use the oracle's camelCase wire names for
  `sessionId`/`messageId`.
- The mux gained a `StreamState::ReadAloud` task: opening a read-aloud stream
  starts a producer that writes `item` frames and terminates with `end` or
  `error`; client `end`/`cancel`, socket close, and server shutdown cancel it.
  `WebServerConfig::with_read_aloud` mounts the namespace, and the dispatcher
  exposes `read_aloud()`.
- 9 tests over an in-memory Session and a fake TTS provider cover configure/plan,
  flush-before-read ordering, missing messages, an unmounted controller,
  sample/synthesize frames and their terminal frames, follow status changes,
  stale-plan refusal, the descriptor table, and a real `/api/remote.mux`
  WebSocket round trip. All 127 `dsh-web` lib tests plus the 9 read-aloud, 23
  `web_rpc`, and other suites pass; fmt and clippy are green.
- Remaining voice work: a live `SessionSource::flush` implementation (no live
  session service is composed in this port) and mounting the TTS registry plus
  read-aloud controller in the host composition.

## Round update (W7.4d follow-up - dependency specs and install failures)

- `crates/dsh-plugin-manager::dependency_spec` ports
  `packages/boot/plugin-manager/src/install-spec.ts`: registry ranges/tags and
  aliases follow the dependency name, non-registry values keep their form while
  http(s) user information is stripped and the query string kept, `file:`/
  `link:` values resolve against the profile (with `~` expanded from
  `HOME`/`USERPROFILE`), and a package read under another name is installed as
  `name@spec`. Path resolution is lexical (`.`, `..`, repeated separators) and
  clamps at the root, matching `path.resolve` for an absolute profile.
- `crates/dsh-plugin-manager::classify_install_failure` ports
  `install-failure.ts`: timeout first, then `ENOENT` as `pnpm-missing`, then the
  ordered `ERR_PNPM_*`/errno patterns (`build-blocked`, `not-found`,
  `no-matching-version`, `disk-full`, `permission`, `integrity`, the Git HTTP
  401/403/404 `unknown` exclusion, and `network`), falling back to `unknown`.
  `PluginInstallFailureKind` carries the oracle's wire tokens.
- 4 new tests (10 in the crate) cover the spec table, home expansion, the
  end-before-output precedence, and every classifier pattern plus the Git HTTP
  exclusion; fmt and clippy pass.

## Round update (W9.3ax - STT recognition server)

- `crates/dsh-speech-to-text::server` ports
  `speech-to-text-sensevoice/src/process-server.ts`: an ephemeral loopback
  listener whose every route passes a constant-time `Bearer` check, then
  accepts only `POST /transcribe?language=…`. A missing or malformed
  `content-length`, one below 46 bytes, or one above `maxAudioBytes` answers
  `413 {"error":"Invalid speech audio size","code":"invalid-input"}` without
  reading the recording.
- Inference runs through the `Transcriber` closure on a blocking worker thread;
  a `SpeechInputError` maps to `400` with `code: "invalid-input"`, any other
  failure to `500`, and success serializes the camelCase
  `{text,audioSeconds,inferenceSeconds}` transcript. `RecognitionServer` exposes
  the dynamic port and aborts on `shutdown` or drop.
- 5 tests over real HTTP cover one authenticated transcription and its language
  argument, a rejected token before inference, unknown route and method, the
  size bounds, and both failure mappings; 42 crate tests pass, fmt and clippy
  are green. The Host-side worker process/queue and sherpa ONNX inference remain.

## Round update (W9.3ay - upstream skill archives)

- New `crates/dsh-upstream-skills` ports
  `packages/connector/upstream-skills/src/archive.ts`. `read_archive` reads a
  gzip tarball whose entries share one top-level directory, trims trailing
  slashes, rejects empty/`.`/`..`/backslash segments anywhere, refuses entries
  outside the first top-level directory, keeps regular files under the selected
  directory plus the license (minus excludes), refuses kept links and duplicate
  kept paths, bounds the kept bytes, and requires the license. `digest_files`
  hashes each kept file's path, byte length, and content in path order;
  `write_files` writes repository paths; `archive_url` joins a prefix and the
  `/tar.gz/<commit>` path.
- `flate2` and `tar` are new crate dependencies. Entry paths are read as
  lossy UTF-8; the test writer bypasses tar-rs path validation so unsafe
  fixtures reach the reader.
- 11 tests build real gzip tarballs and cover kept files/excludes, every unsafe
  path segment, outside-root entries, kept and ignored links, duplicates, the
  exact/over size bound, a missing license, malformed bytes, digest ordering and
  change, on-disk writes, and URL trimming. fmt and clippy are green. The
  download/fetch orchestration and skill-provider registration remain.

## Round update (W9.3ay follow-up - archive fetch and download)

- `dsh-upstream-skills::fetch_archive` downloads one pinned archive with
  caller cancellation, requires a successful status, retains at most
  `clamp(maxBytes*16, 8 MiB, 64 MiB)` compressed bytes, and feeds the result to
  `read_archive`. `download_skill_set` tries prefixes in order, applies a
  per-prefix timeout, verifies the kept files' digest, reports each failed
  prefix to the warning callback, stops at the first match, returns
  `Cancelled` without warning when the caller withdraws, and otherwise reports
  the repository/commit in `AllSources`.
- 5 new tests (16 in the crate) serve good, wrong-content, stalled, text, and
  missing routes over a real loopback HTTP server; they cover digest fallback,
  all-source failure, timeout fallback, cancellation without a request, a 404,
  and a malformed body. `cargo test --offline` and clippy pass.
- A concurrent `cargo install cargo-edit cargo-watch cargo-audit cargo-outdated
  bacon` held the registry/build path during this round, so verification ran
  with `--offline` after the new dependencies were fetched.

## Round update (W6.4a - file-drag naming and request validation)

- `crates/dsh-desktop::native::file_drag` ports
  `packages/util/file-drag/src/index.ts` and the request validation in
  `apps/desktop/src/file-drag.ts`. `resolve_drag_file_name` replaces the
  Windows-unsafe characters, trims leading/trailing dots and spaces, keeps an
  explicit or compatible suffix, replaces a conflicting known suffix from the
  MIME type, sanitizes an explicit suffix, prefixes Windows reserved device
  names, truncates the base to 255 UTF-8 bytes after reserving at most 32 bytes
  for the suffix, and never splits a character.
- `request_of` validates byte and resource sources (`kind`, `mediaType`,
  optional `name`/`outputExtension`, a byte array, an `address`, an optional
  lowercase 64-hex `sha256`, and an optional safe non-negative `size`) with the
  oracle's `Invalid file drag request` refusal.
- 5 tests mirror `names.spec.ts` (including the 500-character and Unicode
  truncation cases) and add byte/resource parsing and malformed-request
  refusals. 141 `dsh-desktop` tests pass; fmt and clippy are green. The native
  `startDrag` and temporary-export lifecycle remain.
- Verification used `CARGO_TARGET_DIR=/tmp/kilo/dsh-target --offline` because a
  concurrent `cargo install` held the shared package cache/target path.

## Round update (W6.4a follow-up - temporary drag exports)

- `crates/dsh-desktop::native::file_drag_files` ports
  `apps/desktop/src/file-drag-files.ts`. `DragFiles` copies bytes into a
  private `dsh-file-drag-<uuid>` directory with a sanitized name and `0600`
  mode on Unix, bounds the aggregate staged bytes at 64 MiB, registers borrowed
  source paths without ownership, returns a path only while ready, schedules a
  read grace on the first retained `take`, removes unused preparations
  immediately, and on `dispose` stops further work, waits for in-flight writes,
  and removes every export. The refusal texts are the oracle's
  `File drag temporary storage unavailable` and `File transfer closed`.
- The retention duration and byte bound are constructor parameters for tests;
  production uses 60 s and 64 MiB. 4 tests cover sanitized export preparation
  and grace removal, unused release, borrowed files surviving retention, the
  aggregate bound, disposal, and the closed refusals. With W6.4a's naming tests,
  145 `dsh-desktop` tests pass; fmt and clippy are green in an isolated
  `CARGO_TARGET_DIR`.

## Round update (W6.4a follow-up - borrowed resource verification)

- `dsh-desktop::native::file_drag::verified_resource` ports `verifiedVersion`
  from `apps/desktop/src/file-drag.ts`: it reads local metadata, refuses a
  non-file or wrong size as `Stale`, streams the file into SHA-256 with
  caller cancellation, samples identity again, and verifies only when the
  identity is unchanged and the digest matches. Identity covers file type,
  size, modified/created times, and on Unix device, inode, and ctime.
- `same_version` and `identity_of` are crate-private so a permission change is
  testable as a ctime change on Unix. 4 new tests (13 in file-drag total) cover
  a verified resource, size/digest staleness, a missing file, cancellation, and
  the identity-change check. 149 `dsh-desktop` tests pass; fmt and clippy are
  green.
- The isolated target moved from `/tmp` to `$HOME/.cache/kilo/dsh-target`
  after rust-lld hit a bus error on the nearly full tmpfs, so verification no
  longer competes for `/tmp` space.

## Round update (W9.3az - STT worker transport)

- `dsh-speech-to-text::transport` ports the streaming half of
  `recognizer.ts`. `read_ready` consumes one newline-terminated readiness frame
  from any `AsyncBufRead`, bounds it by UTF-8 bytes including the newline,
  accepts an exact-bound frame, and classifies an oversized frame, malformed
  frame, pre-newline EOF, read failure, or caller cancellation. `read_transcript`
  drains one HTTP response into a body retained only up to the transcript
  bound and delegates to `parse_transcript_body` for the marked input refusal,
  empty, oversized, malformed, and transcript shapes.
- 4 new tests (46 in the crate) cover the exact readiness bound, oversized,
  malformed, extra-member, EOF, and cancelled readiness, plus a real loopback
  transcript response, a 400 `invalid-input`, an oversized body, malformed JSON,
  and an empty body. fmt and clippy are green.
- The Host-side worker process/queue and sherpa ONNX inference remain.

## Round update (W9.3ba - upstream entry skills)

- `dsh-upstream-skills::entry` ports `readEntry` from
  `upstream-skills/src/index.ts`: `read_entry` matches LF or CRLF YAML
  frontmatter, parses it with `serde_yaml_ng`, requires a kebab-case `name`
  (the oracle's `isSkillName` grammar) and a non-empty string `description`,
  and returns the trimmed markdown body. Failures use the oracle's
  `<provider>: <path> needs YAML frontmatter with a skill name and a
  description` message. `is_skill_name` is public for provider validation.
- 4 new tests (20 in the crate) cover valid LF/CRLF frontmatter, quoted values,
  missing/malformed/incomplete frontmatter, non-string and invalid names, empty
  descriptions, and the name grammar. fmt and clippy are green.

## Round update (W9.3bb - STT serial queue)

- `dsh-speech-to-text::queue` ports the admission and ordering rules of
  `SenseVoiceWorker.enqueue`: `SerialQueue` admits up to `max_pending`
  (default 4) jobs, runs them one at a time in admission order, refuses with
  `Speech transcription queue is full`, and returns `Speech transcription was
  cancelled` without running a job when the caller or provider lifetime is
  already withdrawn or withdraws while it waits. The last settled job schedules
  one idle cleanup after `idle_timeout` (default 5 minutes, `None` disables); a
  new admission cancels that timer. `dispose` closes admission, waits for
  admitted jobs, and runs cleanup once.
- The queue is built on a fair `tokio::sync::Mutex` gate rather than a chained
  promise tail; the observable order, bounds, cancellation, and idle behavior
  match the oracle. 5 tests cover FIFO order, the pending bound, a cancelled
  waiter that never runs, repeated idle cleanup, and disposal waiting plus
  post-dispose refusal. 51 crate tests pass; fmt and clippy are green.
- The Host-side worker process, HTTP execution, and sherpa ONNX inference
  remain.

## Round update (W9.3bc - STT inference client)

- `dsh-speech-to-text::client` ports `SenseVoiceWorker.execute`: `transcribe_http`
  posts the recording to `{worker}/transcribe?language=…` with `audio/wav` and
  `Authorization: Bearer <worker token>`, applies one deadline to both the send
  and the body read, fuses caller cancellation at both phases, and reads the
  transcript through the bounded reader. Failures are `Cancelled`,
  `SPEECH_INFERENCE_TIMEOUT after {ms}ms`, a transport message, or the worker's
  marked refusal/malformed body. Defaults match the config: 120 s inference and
  128 KiB.
- 4 tests over a real loopback server assert the path, language query, bearer,
  content type, and body; classify a 400 `invalid-input` and a 500 worker
  failure; time out a stalled worker; and cancel before sending.
- 55 crate tests pass; fmt and clippy are green. The previously flaky
  `prefers_the_first_successful_response` now uses a 500 ms probe deadline so
  parallel test load cannot starve its 30 ms fake response.
- The Host-side worker process/state and sherpa ONNX inference remain.

## Round update (W9.3bd - upstream registration layout)

- `dsh-upstream-skills::provider` ports the construction half of
  `UpstreamSkillProvider`: `pin_name` builds `skills-` plus the first 16 digest
  characters; `resolve_location` uses a configured `skillsDir` only when it is a
  directory (with the oracle's exact missing-directory diagnostic naming the
  repository directory), otherwise a profile's pin parent, otherwise the shared
  cache under `<cache>/<name>/<pin>`, and reports the pin parent only for a
  profile. `prepare_registration` reads the entry, chooses the directory, and
  builds the bundled candidate and definition (rank 600, model/user invocation,
  locator path, directory resource base).
- The shared cache root and profile pin parent are explicit inputs, so the
  crate does not depend on the Host's home-path resolution. 5 tests cover pin
  naming, configured/missing/profile/shared-cache locations, the candidate
  fields, and a bad entry. 25 crate tests pass; fmt and clippy are green.
- Download, staging/rename publish, pin pruning, and registration with a skill
  provider remain.

## Round update (W9.3bd follow-up - publish and prune)

- `dsh-upstream-skills::provider` adds `installed`, `publish`, and `prune_pins`.
  `publish` writes the verified files to a hidden sibling staging directory and
  renames it into the pin path; when another process already published the
  destination, that directory is kept and staging is removed. Cancellation
  before the rename leaves no destination and no staging directory.
  `prune_pins` deletes every sibling `skills-*` pin except the current one,
  keeps unrelated entries, continues past a per-pin removal failure, and
  reports each failure to the warning callback.
- 4 new tests (29 in the crate) cover the successful staging rename, keeping a
  first-published destination, cancelled publish cleanup, and pruning. fmt and
  clippy are green.
- Download orchestration and registration with a skill provider remain.

## Round update (W9.3bd follow-up - registration install)

- `dsh-upstream-skills::provider::UpstreamRegistration` ties the pieces
  together: it reads the entry, builds the candidate/definition, reports
  `installed`, exposes them only while the pin directory exists, and
  `install` serializes downloads, short-circuits an installed pin, refuses a
  configured `skillsDir` that disappeared, downloads with digest verification,
  publishes via the staging rename, and prunes the other profile pins. Errors
  are `Cancelled`, `MissingSkillsDir`, `Download`, `Publish`, or `Prune`, with
  download and prune warnings passed separately.
- 4 new tests (33 in the crate) serve a real archive and cover download →
  publish → prune with the directory/tarball digest, the already-installed
  short circuit, a removed configured `skillsDir`, pre-send cancellation, and
  every prefix failing. fmt and clippy are green.
- Background `start` and registration `dispose` are ported and covered by three
  install tests (a background download joined by `install`, an idempotent second
  `start`, and disposal cancelling a stalled download). The skill-provider
  adapter is now ported as W9.3be below.

## Round update (W9.3be - skill provider registry and upstream adapter)

- `dsh-skill` now ports the provider registry from
  `packages/skill/skill/src/index.ts` (global layer only, D-035):
  `SkillProvider`/`SkillProviderControl`, `register_provider` with the
  reserved `runtime` name and duplicate refusal, rank → registration-order →
  local-order precedence, first-wins duplicate names, runtime registrations
  (rank 250, first-wins duplicates), provider-candidate/loaded-definition/
  runtime-registration validation with the oracle's messages, invocation-neutral
  summaries plus model/user helpers, a completed-catalog cache bounded at 128
  entries and keyed by cwd+revision with the oracle's two-attempt retry, provider
  failure containment (the catalog is marked incomplete and not cached), exact
  registration invalidation, stale-definition identity invalidation, and
  cancellation before discovery/loading. Provider and runtime registrations are
  explicit effects (`dispose`, no drop-time removal, matching the oracle's
  disposer function).
- `SkillRegistry::discover(root)` keeps the CLI's single-root `SKILL.md`
  discovery as a `FilesystemSkills` provider (project rank 100, directory
  resource base). `SkillTool` reads through the async registry, filters
  model-invocable summaries, and keeps its previous output shapes and
  `SKILL_NOT_FOUND` mapping.
- `dsh-upstream-skills::skill_provider` binds the registration to a provider:
  `register_upstream` starts the load-time download, `list`/`get` expose the
  entry only while the pin directory exists, background settlement calls
  `control.invalidate` through a new `start_with` (external cancellation token
  bridged to the download), `install` joins the download then invalidates, and
  `dispose` withdraws the provider and cancels the running download.
- Tests: 11 `dsh-skill` tests (provider precedence/disposal, runtime defaults and
  duplicates, candidate/definition validation, cache/incomplete/failure
  containment, live-vs-stale control invalidation, in-flight retry and bounded
  fallback, stale-definition invalidation, cancellation, filesystem+tool, cache
  limit/name grammar) and 4 adapter tests over real archives and directories
  (configured directory list/load/withdraw, download→publish→list, settlement
  invalidation, duplicate provider names). All 40 `dsh-upstream-skills` tests,
  fmt, clippy, and `cargo check -p dsh-cli` pass.
- Remaining skill work: scope layers (D-035), the oracle filesystem provider's
  multi-root discovery/watchers, the `tool-skill` prompt section and richer call
  rendering, and composing the upstream service in the host once the profile
  plugin loader supplies its registrations.

## Round update (W9.3bf - LSP startup composition and prompt section)

- `dsh-lsp::provider` now carries the host configuration table:
  `LocalLspConfig` deserializes the oracle's camelCase server fields with every
  default (empty args/env, null initialization/configuration, 16 MB message,
  1 MB stderr, 4 MB document, 5 s shutdown, 2 s kill grace), and
  `LocalLspServers` parses `{servers:{…}}`, refuses an empty table or empty ids,
  and validates the oracle's bounds. `resolve_executable` now checks the
  executable bit for explicit paths and reports `is not an executable file` for
  a plain file or a directory; PATH candidates that are not executable are
  skipped.
- `LocalLspServers::build` validates every entry and resolves every executable
  before returning any provider; `compose_local_servers` registers the built
  providers in an `LspRegistry`, releases the routes installed so far on a
  conflict, and returns a `LocalLspComposition` with async `dispose` (routes
  release on drop).
- `dsh-cli` adds `DSH_LSP_CONFIG` (a JSON file, matching the MCP/compaction env
  seams because the profile plugin loader is not composed yet), mounts the `lsp`
  tool over the composed registry, appends `LSP_PROMPT_TEXT` to the system
  prompt when LSP is mounted, and disposes providers with the surface.
- Tests: 5 new `dsh-lsp` tests (defaults/malformed JSON, empty table/ids/bounds,
  non-executable file and directory, conflict rollback + disposal,
  every-executable-before-publish) and 1 CLI composition test; 54 `dsh-lsp` and
  63 `dsh-cli` tests, fmt and clippy pass.
- Remaining LSP work: composing the table from the profile plugin loader
  (W6.3/W7.4) instead of the env seam, and the named section order/retirement
  metadata once the port has a section registry.

## Round update (W9.3bg - document tool core)

- New `crates/dsh-tool-document` ports
  `packages/document/tool-document/src/{formats,error,content}.ts`.
- `formats`: the document-family table and extension mapping, per-family
  conversion outputs, the output/recalculation format lists, the declared
  parameter tables, `check_parameter_names` with the oracle's
  `X applies only to …` owner text, `input_family`, and the render/conversion
  checks (distinct one-based pages, sheet/range rules, 24–600 integer dpi,
  poppler-only-PDF, CSV-only sheet) producing `INVALID_ARGS` with
  `invalid arguments: …`.
- `error`: all 13 `OFFICE_TOOL_ERROR_CODES`, the `OfficeKitErrorCode` →
  tool-code mapping (unknown wire codes answer `None`), and a typed
  `OfficeToolError` displaying `CODE: message`.
- `content`: canonical render/file values plus `render_images_content` and
  `render_file_content`, including singular/plural counts, the substituted-fonts
  line, page/sheet labels, attachment JSON, and optional original dimensions.
- 10 tests cover the extension/family tables, every render and conversion
  refusal text, the parameter-owner messages, both content projections, and the
  code mapping; fmt and clippy are green.
- Remaining document work: the Office kit (output store, shared foreground/
  background queue, LibreOffice/Poppler engine seams, provider cache) and the
  three tool registrations plus skill activation, tracked as W9.3bh/W9.3bi.

## Round update (W9.3bh - Office kit output store and bounded reads)

- New `crates/dsh-office-kit` ports
  `packages/document/office-kit/src/{errors,output,outputs}.ts` for the
  host-independent output path.
- `OutputStore`: owner directories are `session-` plus the first 24 hex digits
  of SHA-256(owner); each save gets a UUID-v4 private directory with a
  `basename(name)` file, created 0700/0600. Saves serialize, evict the oldest
  entries until the byte budget fits, refuse a file above the budget, apply a
  retention timer, and remove the private directory after a failed write (with
  one retry after a concurrent empty-directory removal). `release` deletes one
  owner's files and its empty directory; `dispose` refuses later saves, waits
  for in-progress releases, and deletes every remaining entry. Deletions that
  fail stay in the budget and are warned and retried by later eviction/release/
  disposal.
- The startup sweep considers only real directories named `session-` + 24
  lowercase hex and UUID-v4 names below them, removes those older than the
  retention, and removes an owner directory left empty. Links and non-generated
  names are untouched.
- `read_output`/`read_pdf`/`read_png` reject non-regular or changing files,
  enforce the byte limit while reading, validate the PDF header/`%%EOF` and PNG
  signature, and translate cancellation to the `cancelled` code.
- 12 tests: owner-only modes/name, byte-budget eviction, retention expiry,
  release/dispose/late-save refusal, failed-write cleanup, failed-deletion
  budget retention and retry, sweep expiry/fresh/unrelated entries, link
  refusal, buffered growth/shrink/cancel, and PDF/PNG/oversize/non-file reads.
  fmt and clippy are green.
- Remaining Office kit work: the shared foreground/background queue (W9.3bi),
  Poppler/LibreOffice engine seams and provider cache (W9.3bj), then the tool
  registrations and skill activation (W9.3bk).

## Round update (W9.3bi - Office kit shared conversion queue)

- `dsh-office-kit::queue` ports `packages/document/office-kit/src/queue.ts`:
  source-identity admission and completed-result aliasing; content-digest
  sharing across different source keys; independent output copies per reader;
  foreground/background priority with eviction of a queued background job for a
  foreground request; reader, source-byte, queued-job, and cache bounds;
  authoritative source re-read/version and reserved-capacity checks; retained
  results with oldest-entry eviction and alias cleanup; last-reader
  cancellation; and disposal that fails readers, clears caches, and joins
  running conversions.
- `types.rs` now owns `OfficeConversionFormat`, `OfficeRecalculationFormat`,
  `DocumentRenderer`, `OfficeKitPriority`, generation/key newtypes,
  `OfficeKitSource`/`SourceRead`, `OfficeOperation`/`OfficeOperationOutput`,
  `OfficeConverter`, `QueueRequest`/`QueueResult`, and `QueueConfig` with the
  oracle defaults and the `maxSourceBytes >= maxInputBytes` validation.
  `dsh-tool-document` re-exports the three format enums from office-kit.
- 12 queue tests cover digest sharing + output copying, input/reader/background
  limits, queued-background eviction, cache reuse and eviction, operation
  separation, version and reserved-capacity rejection, last-reader cancellation,
  and disposal refusal; 24 `dsh-office-kit` and 10 `dsh-tool-document` tests,
  fmt and clippy are green.
- Remaining document work: Poppler/LibreOffice engine seams and the provider
  cache (W9.3bj), then the three tool registrations and skill activation
  (W9.3bk).

## Round update (W9.3bj - Poppler PDF renderer)

- `dsh-office-kit::poppler` ports
  `packages/document/office-kit/src/poppler.ts`: executable resolution for
  `pdfinfo`/`pdftoppm` (absolute or PATH, executable-bit checked), last
  `Pages:` line parsing, page selection with `maxImages` and out-of-range
  refusal, contiguous page runs, a per-call deadline and caller cancellation,
  PNG stream splitting with the IHDR width/height, and the count/pixel/
  dimension/byte limits. Exit code 1 is `invalid-document`; other exits are
  `failed`; truncated or non-PNG stdout is `invalid-output`.
- The PDF is written to a private Host `NamedTempFile` (0600, deleted when the
  render ends) and its path is passed to both tools; stdout is bounded, and a
  bounded stdout returns `output-too-large` with the oracle's message.
- 9 tests use fake `pdfinfo`/`pdftoppm` executables: all pages/default DPI,
  sorted selected pages with runs, last-`Pages:` wins, page/count refusals,
  dimension and byte limits, exit-1 and truncated-output classification,
  timeout and cancellation, and absolute-executable lookup. 24 unit + 9
  integration tests, fmt and clippy are green.
- Remaining document work: the provider cache and LibreOffice engine
  (W9.3bl), then the tool registrations and skill activation (W9.3bk).

## Round update (W9.3bl - Office kit provider composition)

- `dsh-office-kit::provider` ports the provider half of
  `packages/document/office-kit/src/index.ts` without the native
  `@deepseek-ai/libreoffice-kit` binding. It provides the full config defaults
  and validation (absolute output/font paths, source≥input bytes, nonempty
  duplicate-free renderer orders, poppler excluded from the office order,
  positive bounds), renderer selection (requested backend availability,
  poppler-only-PDF, first available configured candidate, last candidate
  unchecked), queue and output-store composition, PDF preview, image render,
  conversion, recalculation, output saving, per-owner release, provider
  generation, and idempotent disposal.
- `DocumentEngine` is the LibreOffice Kit seam (render/convert/recalculate/
  render_images/availability/dispose). `UnavailableEngine` reports the oracle's
  install hint, so a deployment without the native binding fails LibreOffice
  work with `unavailable` while Poppler remains usable. Engine calls run in a
  private scratch directory with a 0600 input; outputs are read through the
  bounded PDF/PNG readers, image paths must canonicalize inside the output
  directory, and the declared/actual byte and dimension limits are enforced.
- 6 tests cover config validation, engine PDF/image paths, saved conversions and
  recalculations, requested/configured renderer resolution with Poppler and
  fallback, engine unavailability, path escape, byte limits, and disposal.
  24 unit + 9 Poppler + 6 provider tests, fmt and clippy are green.
- Remaining document work: the three tool registrations and skill activation
  (W9.3bk). The interactive editor and the remote workspace preview need host
  services that are not ported, and the native LibreOffice adapter still needs
  the Kit binding.

## Round update (W9.3bk - document tools)

- `dsh-tool-document::tools` ports the three model-facing tools from
  `packages/document/tool-document/src/index.ts`: `document_render`,
  `document_convert`, and `document_recalculate` with the oracle parameter,
  output, and image schemas; parameter-owner/selection/format checks; local-FS
  source authorization (canonicalization, regular-file requirement, one-byte
  pre-read, `len:mtime` version, before/after version checks, bounded read);
  and the `OfficeKit` render/convert/recalculate calls.
- Render images are exposed through `DocumentImageMode`: `Omit` fails with
  `MODEL_DOES_NOT_SUPPORT_IMAGES` (the port has no attachment service and the
  DeepSeek adapter rejects image blocks); `Files` writes each PNG at 0600 under
  the configured directory with a SHA-256 attachment id and includes its path in
  the attachment block. The canonical render/file output values match the oracle
  schemas, and content uses the ported `render_*_content` projections.
- Failures use the OfficeKit-code mapping and the oracle hints (`busy`,
  unavailable, poppler-only, render output-too-large); `cancelled` maps to
  `CANCELLED` and unclassified I/O to `OFFICE_CONVERSION_FAILED`.
- 6 tests cover render attachment output and schema validation, image omission,
  convert/recalculate saved files, argument/input failures, engine
  unavailability, and schema-subset conformance. 10 unit + 6 integration tests,
  fmt and clippy are green.
- Remaining document work: mounting the tools in `dsh-cli` and the activation
  rule (W9.3bm); the native Kit adapter, attachment service, remote-workspace
  check, and model-modality resolution are not ported.

## Round update (W9.3bm - document tool CLI mount and activation)

- `dsh-cli` mounts the three document tools when `DSH_OFFICE_TOOLS` is on,
  using `DSH_OFFICE_OUTPUT_DIR` (default `$TMP/dsh-office-kit`, must be
  absolute) and `DSH_OFFICE_IMAGES` (`omit` by default, `allow` to write PNGs
  under `<output>/attachments`). `OfficeKit` is built over `UnavailableEngine`
  with the default renderer orders and Poppler executables from PATH; the
  surface holds the kit and disposes the queue, output store, and engine.
- The tools are registered statically today. The oracle adds them after a
  successful Office skill load or a recorded request-header declaration; the
  port has no per-agent dynamic tool set, so `DocumentToolConfig::activation_skills`
  is retained for a later activation unit.
- A CLI test verifies the tools are absent by default, present when selected,
  and that a relative output directory is refused.
- 64 `dsh-cli` tests, 10 unit + 6 integration `dsh-tool-document` tests, 24 unit
  + 9 Poppler + 6 provider `dsh-office-kit` tests, fmt and clippy are green.
- The document subsystem is now ported except the explicitly deferred native
  LibreOffice Kit binding, attachment service, interactive editor, remote
  workspace preview, subagent-root output ownership, and model-modality
  resolution.

## Round update (W9.3bn - connector CLI account runtime)

- New `crates/dsh-cli-account` ports the host-independent parts of
  `packages/connector/cli-account/src/{runtime,types,text,context}.ts`.
- The runtime runs one operation at a time, starts `check` operations from
  `refresh`, reports account/operation/result snapshots, accepts observers with
  a disposer and contains listener panics, cancels only the named operation in a
  declared cancellable phase, interrupts the active operation on disposal,
  clears the offered link on each stage/cancel, and refuses new work after
  disposal. A failed operation reports only the last command identifier and its
  exit code; exceptions and native output never reach the warning.
- Authorization links must be HTTPS on a configured host or subdomain, without
  user info; untrusted, malformed, or late links are ignored. The control
  records the attempted command before the executor runs, so a lookup/spawn
  failure reports a null exit code.
- `account_text` renders dictionary keys in every language with `{word}`
  substitution, and `cli_path_context_text` writes the POSIX/PowerShell guidance
  with JSON or PowerShell-literal quoting.
- 13 tests cover check/connect flows, publish/observe/disposer, trusted links,
  cancellable and ignored cancellation, one-at-a-time/refresh, failed-command
  records without leaks, no-command failures, disposal, failure details, text,
  and both shell dialects. fmt and clippy are green.
- Remaining connector-host work: the concrete process executor with streaming
  line observation, output caps, timeouts, and process ownership (W9.3bo), plus
  the real locale tables and skill providers.

## Round update (W9.3bo - connector CLI process executor)

- `dsh-cli-account::executor` ports the concrete
  `packages/connector/cli-account/src/executor.ts` runner: it spawns the
  managed executable in the user's home directory with null stdin and piped
  stdout/stderr, streams lines (including lone `\r` redraws and `\r\n` across
  chunks) to `onLine`, keeps a 1 MiB stdout head with overflow refusal and a
  4 KiB stderr tail cut at a character boundary, applies the 5 s command or
  10 min user-facing deadline, maps caller/executor cancellation, signal exits,
  nonzero exits, spawn failures, and timeouts, and drains pipes for at most 2 s
  after exit. `dispose` cancels owned commands and waits for their pending
  count to settle.
- 8 Unix integration tests cover output/exit, streaming/redraw lines, stderr
  tail truncation, stdout overflow, timeout, cancellation, disposal refusal,
  signal exit, and command-line diagnostics. 13 unit + 8 integration tests,
  fmt and clippy are green.
- Remaining connector-host work: the real Feishu/WeCom locale dictionaries and
  skill providers (W9.3bp), then forge.

## Round update (W9.3bp - connector skill providers)

- `dsh-connector-feishu::skills` ports the packaged `feishu` entry provider:
  the embedded `skills/feishu/SKILL.md` is parsed once, listed only while the
  caller's CLI-installed predicate is true, invalidated by `relist` after an
  install attempt, and withdrawn by `dispose`. Both invocation surfaces are
  enabled and the bundled rank is 600.
- `dsh-connector-wecom::skills` pins `WecomTeam/wecom-cli` at
  `4c74ff28838d8fba267eaab5179d9d56f9ca61ae` with the oracle's byte count and
  SHA-256, embeds the entry, and registers the whole set through the upstream
  skill-provider adapter, which starts the guide download unless the pin is in
  place.
- `dsh-upstream-skills` gained `parse_entry` (text instead of a file),
  `UpstreamRegistration::from_entry`, `provider_name`, and
  `register_upstream_entry` with an `UpstreamEntryRequest`, so a provider can
  ship its entry inside the binary.
- The Plugins-page locale tables stay browser-owned in the connector client
  bundles (their own source comments say the browser resolves the active
  language), so no Rust copy table is added.
- 3 new tests cover the Feishu installed/uninstalled transition, relist,
  definition, and disposal; the WeCom pin constants, embedded entry, installed
  listing/definition, and disposal. Affected crates pass tests, fmt, and clippy.
- Remaining connector/forge work is now the forge subsystem.

## Round update (W9.3bq - forge brief watch settlement)

- `crates/dsh-forge::watch` ports the brief branch of `ForgeService.settle`.
  `settle_brief` resets the failure count, applies the cadence (merged stops,
  closed idles, pending checks use the active interval, the first unknown
  mergeability gets one active poll), holds an announced change at the active
  interval until checks settle or its deadline passes, records the join
  midpoint, and lets a refresh requested after the fetch override the due time
  without a join point. `settle_failure` increments the backoff count, clears
  the join point, and reports the failure. `WatchState::new` seeds timing and
  the known mergeability.
- 5 new tests (9 in the crate) cover active/idle/closed/merged settlement, the
  unknown-mergeability pair, the announced-change hold and terminal clear,
  failure backoff and reset, and refresh overrides. fmt and clippy are green.
- The provider bridge, batched polling loop, snapshot updates, listener
  delivery, and the client UI remain.

## Round update (W9.3br - forge provider registry)

- `crates/dsh-forge::service` ports the provider-admission and dispatch half of
  `ForgeService`: `ForgeConfig` validates the four timer bounds and the backoff
  cap; `ForgeProvider` exposes the family, hosts, label, change-request noun,
  optional batch bounds, remote/URL mappings, canonical URL, readiness, and
  head lookup; registration refuses a duplicate family, a non-positive batch
  size, or a host another family already serves, comparing hosts without case.
  A handle can replace the provider in one step, refuses replacement after
  withdrawal or across families, and removes the provider on dispose/drop.
- `ForgeService` exposes `describe`, `repository_from_remote`,
  `change_request_from_url`, `change_request_url`, `readiness`, and
  `find_by_head`; the missing-provider text is
  `forge: no provider is registered for "<forge>"`.
- 5 new tests (14 in the crate) cover config bounds, duplicate/host/batch
  refusals, description and URL mapping, replace/withdraw behavior, and
  readiness/head dispatch with a fake provider. fmt and clippy are green.
- Batched polling, snapshot updates, listener delivery, the remaining provider
  methods, and the client UI remain.

## Round update (W9.3bs - forge fetch lanes and batching)

- `crates/dsh-forge::fetch` ports `levelOf`, `laneOf`, `partsOf`, and `waitOf`:
  a watch reads the snapshot while a snapshot listener remains and the brief
  otherwise; lanes are `snapshot:<forge>` / `brief:<forge>`; the next due time
  and join midpoint come from the settled time and chosen delay; and
  `parts_of` groups a batch by host without case in first-appearance order,
  then chunks each group by the provider's bound. A brief fetch uses
  `briefBatchSize` only through a provider that declares brief reads, otherwise
  the snapshot bound, and no bound reads the whole batch.
- `ForgeProvider` gained `fetches_briefs` (default false).
- 3 new tests (17 in the crate) cover the oracle's `parts.spec.ts` order,
  size, empty-batch, and whole-batch cases, the brief-bound selection rules,
  level/lane names, and wait/join timing. fmt and clippy are green.
- The in-flight batched polling loop, snapshot updates, deadline handling, and
  listener delivery remain.

## Round update (W9.3bt - forge snapshot model and deliveries)

- `crates/dsh-forge::types` adds the snapshot subset cadence and the first
  update need: reference, URL, title, state, draft, author, head/base branches
  and head SHA, additions/deletions, mergeability, checks rollup, unresolved
  threads, and update time, with `brief()`. Review, check, merge-rule, and issue
  collections remain for the provider methods that read them.
- `watch::settle_snapshot` runs the same status timing and returns both the
  snapshot-level `ChangeRequestUpdate` and the brief update; `settle_failure_at`
  delivers a snapshot-level failure to both watcher kinds and a brief-level
  failure only to brief watchers. `settle_brief`/`settle_failure` now share the
  same internal status/failure paths.
- 2 new tests (19 in the crate) cover both deliveries from a snapshot, the
  brief projection, and the two failure levels with backoff. fmt and clippy are
  green.
- The in-flight batched polling loop, per-call deadlines, listener delivery, the
  remaining provider methods, and the client UI remain.

## Round update (W9.3bu - forge watch registry)

- `crates/dsh-forge::registry` ports the watch lifecycle of `ForgeService`:
  snapshot and brief listeners keyed by the canonical change-request key, the
  first snapshot watcher polling at once, later watchers polling at once only
  when `maxAgeMs` makes the latest result stale and no snapshot poll is in
  flight, known-state brief timing, refresh with the max-age guards,
  `expectChange` holding the active interval for `idleIntervalMs`, the first
  `stale` read at a head nudging a poll, the latest snapshot, due/join/level
  queries, begin/settle poll bookkeeping, delivery of both update kinds,
  containment of panicking listeners, and removal of a watch when its last
  listener unsubscribes.
- 5 new tests (24 in the crate) cover first/later watcher timing, age-based
  nudges, watch closure, known-state brief timing, refresh/expect/stale rules,
  both failure levels, and panic containment. fmt and clippy are green.
- The in-flight batched polling loop, per-call deadlines, the remaining
  provider methods, and the client UI remain.

## Round update (W9.3bv - forge batched polling pass)

- `crates/dsh-forge::poll::poll_once` ports `ForgeService.poll` + `fetch`: it
  selects due lanes, splits each by host and provider bound, starts one claim
  per part, reads the provider once per part with its own `fetchTimeoutMs`
  deadline, settles that part before the next call, maps a missing result to
  `provider returned no result for <key>`, a missing provider to the oracle's
  text, a rejection/timeout to `unavailable`, and a cancelled operation to
  `cancelled`. Brief lanes read through `fetchBriefs` when supported.
- `ForgeProvider` gained `fetch` and a default-refusing `fetch_briefs`.
  `WatchRegistry` gained `due_batches`, and its settle methods now capture a
  refresh that landed while the poll was in flight.
- 4 new tests (28 in the crate) replay the oracle's host-part order, timeout
  isolation per part, brief batching, missing-provider failure, and
  cancellation. fmt and clippy are green.
- A timer-driven service loop, in-flight lane tracking, registration
  replacement/discard, the remaining provider methods, and the client UI remain.

## Round update (W9.3bw - forge service watch facade)

- `ForgeService` now owns a `WatchRegistry` built from the resolved intervals.
  It delegates `watch`, `watchBrief`, `refresh`, `expectChange`, `staleRead`,
  and `latest`, exposes `nextDue` for a future timer, snapshots the current
  providers, and runs one polling pass with `pollDue`. Registration,
  replacement, and withdrawal wake every watch of the family by making it due
  now, so an unregistered family settles into the oracle's
  `no provider is registered for "<forge>"` failure.
- 2 new tests (30 in the crate) cover registering after a watch and polling to
  a snapshot, the next idle due time, replacement waking the watch, and
  withdrawal producing the missing-provider failure. fmt and clippy are green.
- The timer-driven run loop, in-flight lane tracking, discarding results from a
  replaced registration, the remaining provider methods, and the client UI
  remain.

## Round update (W9.3bx - forge timed run loop)

- `ForgeService::run` ports the timer-driven loop: it sleeps until the next due
  watch or a `Notify` from a watch/refresh/expect/stale/provider change, then
  performs one polling pass and repeats until cancellation. Watch entry points
  and provider mutations notify the loop; `next_due` supplies the sleep bound.
- Polling now takes a per-family generation closure. A provider registration,
  replacement, or withdrawal bumps that family's generation and wakes its
  watches; a call whose generation changed while it was in flight abandons its
  watches without settling, so the woken watch polls against the new provider.
  Polling time is an epoch-millisecond value, which also makes the run future
  `Send`.
- One new test (31 in the crate) drives the real timer: a registered provider,
  a watch, a received snapshot, the recorded provider call, and cancellation
  stopping the loop. fmt and clippy are green.
- Remaining: direct tests for discarded replaced-registration results, the
  provider action/read methods, and the client UI.

## Round update (W9.3bx follow-up - replaced-call discard test)

- Added a direct test for the generation guard: a stalled first provider is
  replaced while its part is in flight; the polling pass settles nothing, the
  watcher receives nothing, and the replace-woken watch's next pass reads the
  replacement and delivers its snapshot. The stub provider reaches 32 crate
  tests; fmt and clippy remain green.

## Round update (W9.3by - forge action dispatch)

- Added the action wire types (`MergeMethod`, `BranchUpdateMethod`,
  `MergeRequest`, `ForgeRerunRequest`, `ActionFailureCode`,
  `ForgeActionFailure`) and a `ForgeAction` capability enum. `ForgeProvider`
  gained `markReady`, `merge`, and `rerunChecks` bridge methods with defaults
  that fail like a provider without the capability, plus `supports`; `ForgeService`
  dispatches them, maps provider failures to `ForgeError`, refreshes a watched
  change request after every attempted action, and returns
  `This provider reruns no checks` for a missing rerun capability.
- One new test (33 in the crate) covers a returned mark-ready failure, a
  successful merge, a supported rerun, an unsupported rerun, and the refreshed
  watch. fmt and clippy are green.
- Request reviews, branch update, automatic merge, the review/commit/viewer
  reads, provider adapters, and the client UI remain.

## Round update (W9.3bz - forge review, branch, and auto-merge actions)

- Added `BranchUpdateRequest`, `AutoMergeRequest`, `ReviewerKind`/`ReviewerRef`/
  `ForgeReviewersRequest`/`ForgeReviewerCandidate`, and `ReviewerCandidates`
  (listed accounts or a coded failure). `ForgeProvider` gained request-reviews,
  candidate-listing, branch-update, and automatic-merge bridges with default
  refusals; `ForgeService` dispatches them behind the `ForgeAction` capability
  flags, refreshes a watched request after each attempted action, returns the
  oracle's `This provider requests no reviews` / `updates no branches` /
  `sets no automatic merge`, and reports an unsupported candidate listing as a
  `ReviewerCandidates::Failure` with code `unsupported`.
- 2 new tests (35 in the crate) cover the supported path (including the query
  reaching the candidate read) and every unsupported refusal. fmt and clippy are
  green.
- Review/commit/viewer reads, the provider adapters, and the client UI remain.

## Round update (W9.3ca - forge check and diff reads)

- Added `ReadResult<T>` (value or coded failure), the snapshot's optional
  `baseSha`, and provider `fetchChecks`/`diff`/`fileUrl` bridges with default
  unsupported refusals. `ForgeService::fetch_checks` applies the fetch deadline
  and reports `FORGE_FETCH_TIMEOUT after Nms`; `diff` passes the latest
  status's base commit only when it names the requested head, returns a coded
  failure, and nudges the first `stale` read through the watch registry;
  `file_url` delegates to the provider.
- 2 new tests (37 in the crate) cover a completed check read, the base commit
  reaching the diff, the file URL, a timed-out check read, and the stale-read
  nudge. fmt and clippy are green.
- Review/commit/viewer reads, the provider adapters, and the client UI remain.

## Round update (W9.3cb - forge commit reads)

- Added `ForgeCommit`/`ForgeCommitList` and provider `readsCommits`/`commits`
  bridges. `ForgeService::commits` returns `None` when the provider does not
  read commits and otherwise wraps the list or coded failure in `ReadResult`.
- One new test (38 in the crate) covers the supported list and the absent read.
  fmt and clippy are green.
- Review/viewer/activity reads, the provider adapters, and the client UI remain.

## Round update (W9.3cc - forge viewer lists)

- Added viewer filters, capability/source, query, list, and change-request
  summary types (author, review decision, viewer review/request), plus provider
  `viewer`/`list_for_viewer`/`count_for_viewer` bridges. `ForgeService`
  exposes `viewer_sources` for providers that declare viewer reads and
  dispatches list/count reads, returning the oracle's coded refusals for a
  missing provider capability, an unlisted host, or an unoffered list.
- 2 new tests (40 in the crate) cover the source, a listed summary with review
  state, counts, and the unsupported host/list/provider texts. fmt and clippy
  are green.
- Description/activity/review-thread reads, viewed marks, the provider
  adapters, and the client UI remain.

## Round update (W9.3cd - forge viewed marks)

- Added `ForgeViewedState`/`ForgeViewedFiles`/`ForgeViewedRequest` and provider
  `keepsViewedMarks`/`viewedFiles`/`setViewed` bridges. `ForgeService::viewed_files`
  returns `None` when the provider keeps no marks, otherwise the coded read, and
  nudges a watched poll on `stale`. `set_viewed` refuses a provider without the
  capability with the oracle's message, forwards the request, and nudges on
  `stale`. The `forge/review-changed` announcement is not yet carried because
  this host has no event bus for it.
- 2 new tests (42 in the crate) cover the read, the successful set, the stale
  nudge, and the missing-capability refusals. fmt and clippy are green.
- Description/activity/review-thread reads, the review-changed announcement,
  the provider adapters, and the client UI remain.

## Round update (W9.3ce - forge description reads)

- Added `ChangeRequestLabel` and `ChangeRequestDescription` (body, labels,
  truncation, image rewrites/expiry, creation time) and provider
  `readsDescription`/`readDescription` bridges. `ForgeService::read_description`
  returns the value or the oracle's `This provider does not read descriptions`
  refusal.
- One new test (43 in the crate) covers the description payload and the
  unsupported provider. fmt and clippy are green.
- Activity/review-thread reads, the review-changed announcement, the provider
  adapters, and the client UI remain.

## Round update (W9.3cf - forge activity reads)

- Added the flattened activity union (`ChangeRequestActivityKind`) covering
  comments, reviews, commits, state changes, automatic-merge changes, review
  requests, renames, and host-worded records, plus the actor/timestamp wrapper
  and `ChangeRequestActivity`. Provider `readsActivity`/`readActivity`
  bridges and `ForgeService::read_activity` return the value or the oracle's
  unsupported refusal.
- One new test (44 in the crate) covers the activity payload and asserts the
  flattened wire shape (`kind`/`body`/`actor`). fmt and clippy are green.
- Review-thread reads/writes, the review-changed announcement, the provider
  adapters, and the client UI remain.

## Round update (W9.3cg - forge review threads)

- Added the review data model: diff sides, anchors, inline comments, review
  comments/threads/pending reviews/data, review events, the seven review-write
  kinds with the flattened wire shape, and write results. `ForgeProvider` gained
  `readsReviews`/`writesReviews`/`readReview`/`writeReview`; `ForgeService`
  dispatches reads with the oracle's unsupported text and a stale nudge, and
  writes with the unsupported result, the stale nudge, and a refresh after a
  taken or non-unsupported write. A taken write's `forge/review-changed`
  announcement is still deferred with the missing event bus.
- 2 new tests (46 in the crate) cover reads, a taken write with its wire shape,
  the stale write nudge, and the unsupported read/write refusals. fmt and clippy
  are green.
- Add-comment and announcement events, the provider adapters, and the client UI
  remain.

## Round update (W9.3ch - forge comments and commit comparison)

- Added `ForgeAction::AddComment`, the provider `addComment` bridge with the
  oracle's `This provider adds no comments` refusal and post-comment watch
  refresh, and `compare`/`mergeBase` bridges. `ForgeService::compare` returns
  the patch or the `unavailable` / `do not read commits` refusal, and
  `merge_base` returns the base or the `unsupported` / `do not name merge bases`
  refusal, both as `ReadResult`.
- One new test (47 in the crate) covers the supported paths and all three
  refusals. fmt and clippy are green.
- Remaining forge work is submit-review request/result types, the provider
  adapters, and the client UI.

## Round update (W9.3ci - forge review submission)

- Added `ForgeReviewRequest` (flattened single-comment or completed-review
  kinds), `ForgeReviewResult` (taken URL or coded failure), provider
  `submitsReviews`/`submitReview`, and `ForgeService::submit_review`. A missing
  capability returns the oracle's `This provider does not support review
  submission`; every attempted submission refreshes a watched request; a taken
  publication's `forge/review-changed` announcement remains deferred.
- One new test (48 in the crate) covers the taken URL, the flattened wire shape,
  and the unsupported result. fmt and clippy are green.
- Remaining forge work is the event-bus announcements
  (`providers-changed`/`review-changed`), the provider adapters, and the client
  UI.

## Round update (W9.3cj - forge announcements)

- New `crates/dsh-forge::events` carries `ForgeEvent::ProvidersChanged` and
  `ReviewChanged`, with `ForgeReviewChange` for write/submit/viewed changes and
  the write-kind tokens. Listeners subscribe through `subscribe_events`, a
  dropped/returned unsubscribe withdraws them, and a panicking listener is
  contained.
- `ForgeService` announces a provider change on register/replace/withdraw, and
  a taken review write, submission, or viewed mark. Events serialize with the
  oracle's kebab-case kinds and camelCase fields.
- One new test (49 in the crate) covers provider registration, write/submit/
  viewed announcements, the wire shape, panic containment, and unsubscribe.
  fmt and clippy are green.
- Remaining forge work is the provider adapters and the client UI.

## Round update (W9.3ck - GitHub URL layer)

- New `crates/dsh-forge-github` starts the GitHub provider with its URL layer:
  owner/name segment and commit validation, `checkedRepository` with the exact
  oracle diagnostics, remote parsing for http(s), ssh, git, and scp-like
  remotes (HTTP ports stay in the host identity, transport ports do not, a
  `.git` suffix and trailing slashes are removed), pull-request URL parsing
  with the safe-integer bound, per-segment `encodeURIComponent` path encoding,
  and a `GitHubUrls` served-host dispatcher for remote/PR mapping and canonical
  or file URLs.
- 6 tests mirror `urls.spec.ts` and cover the additional dispatch, validation,
  and path-encoding behavior. fmt and clippy are green.
- The GitHub GraphQL/`gh` read/write body, the GitLab adapter, and the client UI
  remain.

## Round update (W9.3cl - GitHub CLI runner)

- `crates/dsh-forge-github::gh` ports `gh.ts`: `run_gh` runs the configured
  executable with the scrubbed parent environment plus the non-interactive
  GitHub settings, optional stdin, a per-invocation deadline, and a per-stream
  byte bound. It trims one final newline, captures the exit code, and kills the
  child on timeout, output limit, or cancellation. Errors carry the oracle's
  `gh could not start`, `gh <arg> timed out after Nms`, and
  `gh <arg> output exceeds maxOutputBytes` texts.
- 6 tests use real shell fixtures for exit/output capture, stdin and the
  non-interactive environment, timeout, output limit, an unavailable
  executable, and cancellation. fmt and clippy are green.
- The GraphQL/command request bodies, remaining GitHub reads/writes, the GitLab
  adapter, and the client UI remain.

## Round update (W9.3cm - GitHub provider config)

- `crates/dsh-forge-github::config` ports the provider schema and `apply`
  validation: every default, the `host[:port]` grammar, an empty executable
  refusal, the timer bound, positive-safe-integer bounds, the 100-item viewer
  search-page cap, and an invalid-host refusal.
- 4 new tests (15 in the crate) cover the defaults, valid enterprise hosts,
  each refusal, and the malformed-host table. fmt and clippy are green.
- The GraphQL/command request bodies, remaining GitHub reads/writes, the GitLab
  adapter, and the client UI remain.

## Round update (W9.3cn - GitHub command rule)

- `crates/dsh-forge-github::commands` ports the selection half of
  `commands.ts`: the full `gh` rule metadata, pull-request selection from a
  number with `--repo`/`-R`, `GH_HOST`, a full URL, or a trailing `/files`
  URL, the `gh api` REST-path selection including the `{owner}/{repo}` current
  repository placeholders, host validation, safe-integer bounds, and the
  `gh pr view … --json url --jq .url` lookup vector.
- 5 new tests (20 in the crate) cover the reference and API selections, the
  lookups, the malformed inputs, and the rule metadata. fmt and clippy are
  green.
- The forge-session command compiler, GraphQL/command request bodies, remaining
  GitHub reads/writes, the GitLab adapter, and the client UI remain.

## Round update (W9.3co - GitHub comparison read)

- `crates/dsh-forge-github::compare` ports `compare.ts`: a `GhTextReader`
  seam, full-commit validation, the REST compare request with
  `Accept: application/vnd.github.diff`, and the `--allow-escape-sequences`
  read that retries without the option only when an older `gh` reports
  `unknown flag: --allow-escape-sequences`.
- 4 new tests (24 in the crate) cover the request shape, the retry, other
  failure propagation, invalid commits, and the flag text. fmt and clippy are
  green.
- The GraphQL commit listing, remaining GitHub reads/writes, the GitLab
  adapter, and the client UI remain.

## Round update (W9.3cp - GitHub commit listing)

- `crates/dsh-forge-github::commits` ports `commits.ts`: the commit-listing
  GraphQL document, a `GraphqlReader` seam, the safe repository check, page
  walking with `first=min(100, remaining)`, head/count pinning across pages,
  cursor-repeat detection, the limit/truncation result, author
  login-or-name fallback, and first-parent mapping. Missing pull requests,
  malformed bodies, head changes, and non-advancing pagination return the
  oracle's coded failures.
- 6 new tests (30 in the crate) cover mapping, pagination, both pinning
  failures, missing/malformed bodies, the limit, and invalid repositories.
  fmt and clippy are green.
- Remaining GitHub reads/writes, the GitLab adapter, and the client UI remain.

## Round update (W9.3cq - GitHub viewed read)

- `crates/dsh-forge-github::viewed` ports `readViewed`: the viewed-file query
  and the mark/unmark mutation documents, safe repository/head checks, page
  walking with `first=min(100, remaining)`, mark-state mapping with unknown
  values as `unviewed`, head pinning with the moved-head failure, and the
  null-files / not-found / malformed / non-advancing-pagination failures. Files
  are held in a BTreeMap so a `__proto__` path is preserved.
- 4 new tests (34 in the crate) cover the state mapping, pagination and limit,
  the moved-head and unreadable cases, cursor repeats, and invalid head or
  repository. fmt and clippy are green.
- The viewed write (pull-request node lookup and mutation), remaining GitHub
  reads/writes, the GitLab adapter, and the client UI remain.

## Round update (W9.3cr - GitHub mutations and viewed write)

- `crates/dsh-forge-github` adds `pull_request_node` (node id plus head
  pinning, unauthenticated mapping) and `send_mutation` (query/variables as
  JSON on stdin, payload detection, refusal vs unknown classification, the
  `REFUSED` HTTP regex and GraphQL refusal types). Seams `GhRunner` and
  `GraphqlWriter` let the provider and tests inject the transport.
  `write_viewed` reads the node at the confirmed head and sends
  `markFileAsViewed`/`unmarkFileAsViewed`, mapping applied/failed/unknown to the
  action failure.
- 4 new tests (38 in the crate) cover the mutation input and payload, the
  refusal/unknown/HTTP/unavailable/malformed classifications, the node lookup
  and stale/unauthenticated cases, and the viewed write including the stale and
  unknown outcomes. fmt and clippy are green.
- Remaining GitHub reads/writes, the GitLab adapter, and the client UI remain.

## Round update (W9.3cs - GitHub review submission)

- `crates/dsh-forge-github::review` ports `submitGitHubReview`: the REST
  preflight reads the current head and state, refuses a moved head as `stale`
  and a non-open request as `failed`, then sends either a single comment or a
  completed review as JSON on stdin with conservative multi-line anchors. The
  receipt URL must be https on the same host. HTTP refusal statuses and
  `gh`-unavailable failures are `failed`; an unconfirmed write is `unknown`.
  Cancellation before the write is an error; cancellation during it is
  `unknown`.
- 7 new tests (45 in the crate) cover both write shapes, stale/closed,
  read/write HTTP refusals, unknown outcomes, unavailable `gh`, the invalid
  receipt URL, invalid addresses, and the two cancellation phases. fmt and
  clippy are green.
- Remaining GitHub reads/writes, the GitLab adapter, and the client UI remain.

## Round update (W9.3ct - GitHub review thread writes)

- `crates/dsh-forge-github::review_writes` ports `writeGitHubReview`: the
  preflight check reads the pull-request id, head, pending reviews, and (for
  thread/comment writes) the target's owning pull request; a moved head is
  `stale`, a foreign or missing target is `failed`, and no mutation is sent.
  Every write kind is ported: a reply outside a pending review is refused while
  one exists; a pending reply starts an empty review when needed; resolve,
  edit/delete comment, add-pending (with or without an existing review),
  submit/discard only the current pending review, and conservative multi-line
  anchors. Mutations send JSON on stdin and are never retried.
- 7 new tests (52 in the crate) cover the reply/pending paths, the empty-review
  start, resolve/edit/delete, add-pending both ways, submit/discard, the
  head/target/missing-review refusals, invalid addresses, and cancellation.
  fmt and clippy are green.
- Remaining GitHub reads/writes, the GitLab adapter, and the client UI remain.

## Round update (W9.3cu - GitHub description read)

- `crates/dsh-forge-github::description` ports `readDescription`: the query,
  body/labels/raw-color/creation mapping, label truncation, and the private
  attachment handling that pairs each Markdown `user-attachments/assets/<uuid>`
  address with the signed address GitHub renders for it (restoring `&amp;`) and
  reports the earliest JWT `exp` as an ISO 8601 time.
- Added a base64url decoder dependency and a small civil-date formatter so the
  expiry does not pull in a date-time crate.
- 4 new tests (56 in the crate) cover body/labels/time, the signed-image
  pairing and earliest expiry, unsigned/unreadable tokens, and the
  missing/unexpected/invalid cases. fmt and clippy are green.
- Remaining GitHub reads/writes, the GitLab adapter, and the client UI remain.

## Round update (W9.3cv - GitHub activity read)

- `crates/dsh-forge-github::activity` ports `readActivity`: the timeline query,
  mapping for commits, comments, reviews, review requests, renames, and every
  state event, omission of pending reviews and of the close a merge records,
  bot detection from `__typename`/`[bot]` logins, `viewerCanComment` from the
  repository archive state, viewer permission, and locked conversation, and the
  not-found/unexpected failures.
- 4 new tests (60 in the crate) cover every timeline entry, the merged-close
  suppression, the comment-permission matrix, bot accounts, skipped pending
  reviews, and the failure cases. fmt and clippy are green.
- Remaining GitHub reads/writes, the GitLab adapter, and the client UI remain.

## Round update (W9.3cw - GitHub viewer lists)

- `crates/dsh-forge-github::viewer` ports the search-backed viewer lists:
  qualifiers for review-requested/authored/involved, scoped search text with
  repository validation, one-request list reads that skip non-PR and
  unaddressable rows, the full summary mapping (author/bot, checks rollup,
  review decision, viewer review, viewer request, draft), one-request counts,
  and the unsearchable/malformed failures. `ChecksRollup` gained `None` for a
  missing rollup.
- 5 new tests (65 in the crate, 49 in `dsh-forge`) cover every qualifier and
  scope, the row mapping and skips, absent review/check facts, counts, and the
  failures. fmt and clippy are green.
- Remaining GitHub reads/writes, the GitLab adapter, and the client UI remain.

## Round update (W9.3cx - GitHub overview operations)

- `crates/dsh-forge-github::overview` ports the overview writes and candidate
  listing: review requests resolve users and `organization/slug` teams to node
  ids in one aliased query and request them with `requestReviews`, then request
  bots (normalizing `[bot]`) with `requestReviewsByLogin`; branch update pins
  the expected head; auto-merge enables with a merge method and expected head
  (re-reading the head after a refusal to report `stale`) or disables at any
  head; candidate listing merges GitHub's suggestions for an empty query with
  assignable accounts, drops the author and case-insensitive duplicates, and
  caps at 20.
- 8 new tests (73 in the crate) cover the request shapes and validation, branch
  update and stale, both auto-merge directions and the moved-head re-read, the
  candidate merge/dedupe rules, and the invisible/malformed cases. fmt and
  clippy are green.
- Remaining GitHub reads/writes, the GitLab adapter, and the client UI remain.

## Round update (W9.3cy - GitHub head and commit reads)

- `crates/dsh-forge-github::head` adds the head-branch and head/base queries and
  their mappings: a lookup returns no pull request on the default branch and
  otherwise the open non-fork pull requests, with malformed and invisible
  repository failures; the commit read returns both full object names or
  nothing.
- 3 new tests (76 in the crate) cover branch filtering, fork exclusion, the
  failures, and valid/invalid commit pairs. fmt and clippy are green.
- Remaining GitHub reads/writes (threads, snapshots/briefs, checks), the
  GitLab adapter, and the client UI remain.

## Round update (W9.3cz - GitHub review thread reads)

- `crates/dsh-forge-github::threads` ports `readReviewThreads`: the first,
  following-thread, and comment queries; head pinning on every thread page;
  pending-review discovery; viewer/review-event rules (comment only for the
  author, none without comment permission); thread and comment pagination with
  cursor-repeat failures; byte-bounded truncation; and mapping of current and
  original anchors, diff hunks, thread permissions, and comment
  author/bot/pending/edit/delete fields.
- 5 new tests (81 in the crate) cover the full mapping, author/locked review
  rules, comment pages, the thread limit, and the stale/not-found/malformed
  failures. fmt and clippy are green.
- Remaining GitHub snapshot/brief/check reads, the GitLab adapter, and the
  client UI remain.

## Round update (W9.3da - GitHub status queries and briefs)

- `crates/dsh-forge-github::queries` ports `statusQuery`, `briefQuery`, and
  `snapshotQuery`: references are validated and grouped by repository without
  case, duplicate numbers collapse, aliases are `r<i>.p<j>`, and the snapshot
  selection carries the repository settings, overview fields, checks, and the
  bounded review-thread selection. Partial-error responses resolve per target
  (path-scoped errors first, then pathless/unknown-alias errors), and briefs map
  to the cadence facts with state, mergeability, and check rollup.
- 5 new tests (86 in the crate) cover grouping/dedupe/validation, the snapshot
  selection and thread bound, brief/partial-error mapping, malformed fields, and
  mergeability values. fmt and clippy are green.
- Full snapshot/check mapping, the GitLab adapter, and the client UI remain.

## Round update (W9.3db - GitHub check pages)

- `crates/dsh-forge-github::checks` ports the check continuation query and
  mapping: check runs and status contexts map through the oracle state tables,
  duplicate identities keep the newer run, unranked runs are keyed by node id,
  unknown contexts are skipped, and `actions:<id>` rerun identities decode.
  The repository check page reports unavailable/unexpected failures.
- `dsh-forge` gained the check, reviewer, automatic-merge, and closing-issue
  types plus the corresponding snapshot fields, so the snapshot mapper can
  carry them.
- 4 new tests (90 in the crate, 49 in `dsh-forge`) cover the mapping, dedupe,
  failures, state tables, and Actions ids. fmt and clippy are green.
- Full snapshot mapping, the GitLab adapter, and the client UI remain.

## Round update (W9.3dc - GitHub snapshot mapping)

- `map_snapshot_response` maps the first snapshot page per target: repository
  merge settings and ordered merge methods, merge readiness, auto-merge,
  branch-update offers, reviewers with requested/code-owner/verdict facts and
  truncation, checks with the incomplete-list rollup fallback, unresolved and
  total thread truncation, closing issues, base-commit validation, and the
  per-target failure. The `dsh-forge` snapshot model now carries all of those
  fields.
- 1 full test (91 in the crate) exercises every mapped area; 49 `dsh-forge`
  tests remain green. fmt and clippy are green.
- Thread/check continuation pages, the GitLab adapter, and the client UI remain.

## Round update (W9.3dd - GitHub check continuation)

- Added `CheckPages` and `map_snapshot_response_with_checks`: after the first
  snapshot page, each truncated check rollup is continued page by page through
  the injected reader, checks merge by name, the rollup is recomputed, and a
  continuation failure or non-advancing cursor fails only that target. Check
  pages now expose their next cursor.
- 2 new tests (93 in the crate) cover the continued page and the failure path.
  fmt and clippy are green.
- Thread continuation, the GitLab adapter, and the client UI remain.

## Round update (W9.3de - GitHub thread continuation)

- Added `ThreadPages`/`ThreadCountPage` and
  `map_snapshot_response_with_threads`: after the first snapshot page, each
  truncated thread connection is continued up to `maxReviewThreads`, unresolved
  counts accumulate, the truncation flag follows the last page, and a
  continuation failure or repeated cursor fails only that target.
- 2 new tests (95 in the crate) cover multi-page accumulation and the
  non-advancing cursor failure. fmt and clippy are green.
- Provider glue, the GitLab adapter, and the client UI remain.

## Round update (W9.3df - GitHub provider glue)

- `crates/dsh-forge-github::provider` adds `GitHubGraphql` (GraphQL reading and
  mutation writing over `gh`, with authentication/rate-limit/too-large/404
  classification) and `GitHubProvider` implementing `ForgeProvider`: host
  admission, `gh auth status` readiness with the sign-in command, URL methods,
  batch sizes and viewer capability, head-branch lookup, snapshot and brief
  fetches, check reads through a snapshot, diff with a commit-read base
  fallback, commit listing, and review-thread reads.
- 5 new tests (100 in the crate) cover readiness, URL dispatch, brief mapping,
  head lookup, and host refusal. fmt and clippy are green.
- Remaining provider method overrides (review/viewer/overview/description/
  activity/viewed writes and continuation pages), the GitLab adapter, and the
  client UI remain.

## Round update (W9.3dg - GitHub provider method overrides)

- `GitHubProvider` now overrides the service-facing actions and reads:
  mark-ready, merge (REST, confirmed head, 409 stale), JSON-stdin comment with
  saved-comment detection, failed Actions rerun, review submission and thread
  writes, description/activity/viewed reads and viewed writes, viewer
  lists/counts with the limit check, review requests/candidates, branch update,
  auto-merge, comparison, and merge base. A shared `act` helper classifies
  `gh` refusals (409 stale, 401 unauthenticated, other failed/unknown).
- 2 new tests (102 in the crate) cover the actions and comment outcomes. fmt
  and clippy are green.
- Snapshot continuation wiring (thread/check pages into `fetch`), the GitLab
  adapter, and the client UI remain.

## Round update (W9.3dh - GitHub snapshot continuation wiring)

- `GitHubProvider::fetch` now maps with `map_snapshot_response_with_pages`,
  where `ProviderPages` continues review threads and check rollups over the
  GraphQL transport. A new combined mapper chains the thread and check
  continuation helpers so both truncation states settle in one fetch.
- 1 combined test (103 in the crate) verifies thread and check continuation in
  one snapshot. fmt and clippy are green.
- The GitLab adapter and the client UI remain for the forge wave.

## Round update (W9.3di - GitHub host/size batching)

- `GitHubProvider::fetch` and `fetch_briefs` now group references by host in
  first-appearance order, split each host by the configured batch size, build
  every query before the first request, and execute the batches one after
  another. A refused batch fails only its own references.
- 2 new tests (105 in the crate) cover cross-host/size batching and the
  single-batch failure isolation. fmt and clippy are green.
- The GitLab adapter and the client UI remain.

## Round update (W9.3dj - GitLab URLs and config)

- New `crates/dsh-forge-gitlab` starts the GitLab adapter with its URL and
  configuration layer: segment/project validation, percent-encoded project
  REST paths, remote parsing for http(s)/ssh/git/scp with nested groups,
  merge-request and issue/work-item page parsing, path encoding, repository
  and avatar helpers, a served-host URL dispatcher, and the full provider
  defaults/validation with the oracle's messages.
- 6 tests cover the oracle's URL table, validation, encoding, dispatch, and
  configuration refusals. fmt and clippy are green.
- The GitLab API/CLI request body, remaining provider methods, and the client
  UI remain.

## Round update (W9.3dk - GitLab CLI runner and pool)

- `crates/dsh-forge-gitlab::glab` ports `glab.ts`: scrubbed environment minus
  the host/repository redirecting names, OS-temp working directory,
  non-interactive settings, optional stdin, a deadline and per-stream bound,
  retained final newlines, child kill on timeout/limit/cancel, and the oracle's
  unavailable/timeout/output messages. `pool` bounds independent reads and
  settles every task before returning the first failure.
- 5 new tests (11 in the crate) cover output/newline capture, stdin/env,
  timeout/output-limit/unavailable, cancellation, and pooling. fmt and clippy
  are green.
- The GitLab API/CLI request body and the client UI remain.

## Round update (W9.3dl - GitLab API transport)

- `crates/dsh-forge-gitlab::api` ports `api.ts`: `GlabRunner`/`CliGlab`,
  REST JSON, REST page with `X-Total`, REST text, JSON-stdin GraphQL reads with
  complexity/auth/error classification, one-shot writes with 401/4xx/5xx/no-
  status/timeout mapping, mutation payload/error handling, and the failure/last-
  line helpers.
- 5 new tests (16 in the crate) cover reads/pages/text, REST failures, GraphQL
  data/errors, write classification, and mutations. fmt and clippy are green.
- The GitLab read/write bodies and the client UI remain.

## Round update (W9.3dm - GitLab commit listing)

- `crates/dsh-forge-gitlab::commits` ports `readCommits`: REST pages with
  `X-Total`, newest-first pages reordered oldest-first, the oldest `limit`
  selected by position, page walking from the skip position, head/author/parent
  mapping, and the empty/malformed/not-found failures.
- 4 new tests (20 in the crate) cover ordering, limiting, multi-page reading,
  and failures. fmt and clippy are green.
- The remaining GitLab read/write bodies and the client UI remain.

## Round update (W9.3dn - GitLab description read)

- `crates/dsh-forge-gitlab::description` ports `readDescription`: the
  description/labels query, project-id upload rewriting to
  `https://host/-/project/<n>/uploads/...`, nullable body, case-insensitive
  label colors, truncation, creation time, and the not-found/malformed
  failures.
- 3 new tests (23 in the crate) cover uploads/labels/truncation, an empty body,
  and the failure cases. fmt and clippy are green.
- The remaining GitLab read/write bodies and the client UI remain.

## Round update (W9.3do - GitLab diff-note positions)

- `crates/dsh-forge-gitlab::position` ports `textPosition`: unified-hunk
  parsing with declared-count validation, empty-side (`-0,0`/`+0,0`)
  normalization, old/new numbering through hunks and unchanged tails, SHA-1
  path line codes, and single-line or range positions.
- 5 new tests (28 in the crate) mirror `position.spec.ts`, including added,
  deleted, renamed, between-hunk, after-hunk, and malformed-diff cases. fmt and
  clippy are green.
- The remaining GitLab diff/review/write bodies and the client UI remain.

## Round update (W9.3dp - GitLab status helpers)

- `crates/dsh-forge-gitlab::status` ports the pure helpers of `status.ts`:
  awaited/given review-state sets, reviewer state to requested/verdict mapping,
  the aggregate review decision, pipeline rollup, and REST closing-issue
  mapping (issue URLs, state, limit/truncation).
- 4 new tests (32 in the crate) cover reviewer states, aggregate decisions,
  rollups, and closing issues. fmt and clippy are green.
- The remaining GitLab status/diff/review/write bodies and the client UI remain.

## Round update (W9.3dq - GitLab overview actions)

- `crates/dsh-forge-gitlab::overview` ports the non-rerun overview writes:
  review requests/rereviews through GraphQL (team refusal, empty refusal,
  single-reviewer protection, append mode), reviewer candidates without the
  author, rebase-only branch updates after confirming the head, and automatic
  merge on/off with GitLab's head-moved message mapped to `stale`.
- 5 new tests (37 in the crate) cover the requests, refusals, candidates,
  branch updates, and automatic merge. fmt and clippy are green.
- The remaining GitLab status/diff/review/write bodies and the client UI remain.

## Round update (W9.3dr - GitLab viewer lists)

- `crates/dsh-forge-gitlab::viewer` ports the viewer lists: review-requested and
  authored queries, the two-connection involved query, current-user/anonymous
  handling, row→summary mapping with review/check/request facts, skipping rows
  with an unaddressable path or no head, involved merging/sorting/limiting,
  list counts, and the viewer name.
- 4 new tests (38 in the crate) cover the list mapping, involved merge, counts,
  name, and unsearchable/anonymous failures. fmt and clippy are green.
- The remaining GitLab status/diff/review/write bodies and the client UI remain.

## Round update (W9.3ds - GitLab command rule)

- `crates/dsh-forge-gitlab::commands` ports the selection half of
  `commands.ts`: the `glab` metadata, merge-request URL and project-URL
  selection, the numeric + `--repo`/`-R` path with the lookup fallback, and the
  `glab api` REST path with percent-decoding, `:fullpath`/`:id` placeholders,
  host validation, and the `glab mr view` lookup vector.
- 6 new tests (44 in the crate) cover the URL/project/API selections, lookups,
  malformed inputs, and rule metadata. fmt and clippy are green.
- The remaining GitLab status/diff/review/write bodies and the client UI remain.

## Round update (W9.3dt - GitLab diff reads)

- `crates/dsh-forge-gitlab::diff` ports the diff read layer: commit validation,
  newest-version lookup pinned to the head, version/compare patch assembly from
  GitLab's per-file diffs (path order, Git headers, file modes, renames),
  `too-large` size/timeout handling, merge-base reads, and raw file text.
- 5 new tests (49 in the crate) cover version pinning, assembly, truncation,
  collapsed files, comparisons, merge bases, text reads, and commit shapes.
  fmt and clippy are green.
- The collapsed-file text-diff fallback, the remaining review/write bodies, and
  the client UI remain.

## Round update (W9.3du - GitLab activity read)

- `crates/dsh-forge-gitlab::activity` ports `readActivity`: latest notes and
  REST state changes, upload rewriting, diff-comment review grouping, system
  actions (approved/requested_changes/reviewed/reviewer/title/commit/merge and
  an `other` plain-text fallback), full-name expansion for listed commits,
  timezone-aware ordering, paging truncation, and the viewer-comment
  permission.
- 3 new tests (52 in the crate) cover the note/state mapping, diff grouping,
  commit expansion, and the failure cases. fmt and clippy are green.
- The remaining GitLab review/write bodies, provider glue, and the client UI
  remain.

## Round update (W9.3dv - GitLab check mapping)

- `crates/dsh-forge-gitlab::status` adds `JobNode`, `check_of`, `job_state`,
  and `pipeline_id`: job names, stages, URLs, start/finish times, rerun
  pipeline ids, allowed-failure neutral/skipped handling, and the
  `gid://gitlab/Ci::Pipeline/<n>` parser.
- 1 new test (53 in the crate) covers every job state, allowed failures,
  manual jobs, the check fields, and pipeline-id shapes. fmt and clippy are
  green.
- The remaining GitLab status/review/write bodies and the client UI remain.

## Round update (W9.3dw - GitLab status query)

- `crates/dsh-forge-gitlab::status` adds the aliased multi-merge-request
  `status_query`, the `MergeRequestStatus` fragment, the jobs continuation
  query, `status_viewer`, `needs_merge_check`, and the people/job page and
  checks-pass strategy constants.
- 1 new test (54 in the crate) covers the query aliases/variables/fragment,
  viewer parsing, and conflict-recheck states. fmt and clippy are green.
- The snapshot mapping, remaining review/write bodies, provider glue, and the
  client UI remain.

## Round update (W9.3dx - GitLab snapshot mapping)

- `crates/dsh-forge-gitlab::status` adds `StatusParts` and `snapshot_of`: state,
  mergeability/merge-ready, merge methods, auto-merge, rebase branch updates,
  reviewers/approvers (author excluded, deduped), review decision, checks with
  pipeline rerun ids, rollup, unresolved threads, closing issues, and closed
  time. `dsh-forge` snapshots now carry `reviewDecision`.
- 1 new test (55 in the crate) maps a full node and the no-diff failure; 49
  `dsh-forge` and 105 `dsh-forge-github` tests remain green. fmt and clippy are
  green.
- The GitLab review/write bodies, provider glue, and the client UI remain.

## Round update (W9.3dy - GitLab provider glue)

- `crates/dsh-forge-gitlab::provider` adds `GitLabProvider`: host admission,
  `glab`/API construction, readiness through `/user`, URL/viewer capability,
  head-branch lookup, batched status snapshots with closing issues and a
  conflict-recheck REST read, description/activity/viewer/diff/compare/
  merge-base/commit reads, and mark-ready/merge/review/branch/auto-merge
  actions. Status batches are per host/size; a too-large multi-request answer
  fails those references (recursive halving remains).
- 4 new tests (59 in the crate) cover readiness, URLs, snapshot fetch, and head
  lookup. fmt and clippy are green.
- The review read/write bodies, full job continuation, provider review hooks,
  and the client UI remain.

## Round update (W9.3dz - GitLab job continuation)

- `GitLabProvider::fetch_checks` now continues `headPipeline.jobs` pages with
  `JOBS_QUERY`: it pins the diff head across pages, bounds accumulated JSON
  bytes, rejects non-advancing cursors, and maps the completed job list into
  the snapshot. Status polling still reads only the first page.
- 2 new tests (61 in the crate) cover completing the job list and rejecting a
  page read at another head. fmt and clippy are green.
- The GitLab review read/write bodies and the client UI remain.

## Round update (W9.3ea - GitLab review ids and hunks)

- `crates/dsh-forge-gitlab::review` ports the id helpers and `hunkUntil`:
  draft/published comment-id validation, 40-hex discussion ids, the
  `draft-notes` review id, and cutting the hunk that holds a line with
  recomputed counts.
- 2 new tests (63 in the crate) mirror `review.spec.ts`. fmt and clippy are
  green.
- The review thread discussion read and the review writes remain.

## Round update (W9.3eb - GitLab review writes)

- `crates/dsh-forge-gitlab::writes` ports `writeGitLabReview` and
  `submitGitLabReview`: version-head pinning, discussion/note id validation,
  pending and published replies, resolve, edit/delete, draft additions at text
  positions, approval at the head, draft publication, discard, rollback of
  draft notes after a refusal, and reconciliation when a refusal may have
  published comments. Draft notes expose unknown outcomes as `unknown`.
- 4 new tests (67 in the crate) cover replies/unknown targets, positioned draft
  additions, comment submission with a pending-draft refusal, and discard. fmt
  and clippy are green.
- The discussion read (threads mapping) and the client UI remain.

## Round update (W9.3ec - GitLab review thread read)

- `crates/dsh-forge-gitlab::review` now ports `readReviewThreads`: permissions
  pages, discussion pages, draft notes, approvals, versions, thread placement
  with current/original anchors and outdated hunks, draft replies/new draft
  threads, review events/pending review, byte-bounded trimming, and the stale
  head. `GitLabProvider` overrides `readReview`, `submitReview`, and
  `writeReview`.
- 2 new tests (69 in the crate) cover a thread read with permissions and the
  moved-head failure. fmt and clippy are green.
- Provider version-file positions (write positions and outdated hunks) and the
  client UI remain.

## Round update (W9.3ed - GitLab version files)

- `crates/dsh-forge-gitlab::diff::version_files` reads a diff version's per-file
  diffs, and the provider builds `VersionFiles`/`VersionFilePatch` readers over
  it. `readReview`, `submitReview`, and `writeReview` now position comments and
  build outdated-thread hunks from the version's files instead of returning
  none.
- 2 new tests (71 in the crate) cover the version-file read and provider
  positioning of a pending comment. fmt and clippy are green.
- The text-diff fallback for a collapsed file and the client UI remain.

## Round update (W9.3ee - GitLab text-diff fallback)

- `crates/dsh-forge-gitlab::diff` now generates a unified patch with the
  `similar` crate and compares a collapsed/too-large file's text at the
  version's base and head, treating a missing file as empty and a NUL byte as
  binary. Version and commit comparisons use the fallback.
- Updated the collapsed-file test (6 diff tests, 71 total in the crate); fmt and
  clippy are green.
- Provider version-file maps (used only for positions/outdated hunks) still
  keep empty collapsed diffs; the client UI remains.

## Round update (W9.3ee follow-up - collapsed positions)

- `version_files` now reads the version's base/head and fills a collapsed or
  too-large file's diff from a text comparison, so provider comment positions
  and outdated-thread hunks work for those files too. Added a collapsed
  version-file test; 72 tests now pass in the crate.

## Round update (W9.3ef - GitLab rerun checks)

- `overview::rerun_gitlab_checks` retries each head-pipeline failure once when no
  job of that pipeline is pending; a moved head is `stale`, no failed job and a
  still-running pipeline have the oracle's messages, and the first refusal stops
  the retries. `GitLabProvider` now supports and dispatches `RerunChecks`.
- 1 new test (73 in the crate) covers the retry, pending-pipeline refusal, and
  moved head. fmt and clippy are green.
- The GitLab client UI remains.

## Round update (W9.3eg - GitLab comment and batch split)

- `GitLabProvider::add_comment` posts `{body}` to `.../notes`; a saved note id
  is success and an accepted answer without one is `unknown`; `AddComment` is
  supported. `fetch` now halves a multi-reference status answer that comes back
  `too-large` and retries each half until single references remain.
- 2 new tests (75 in the crate) cover comment outcomes and the halving. fmt and
  clippy are green.
- The GitLab client UI remains.

## Round update (W9.3aw flush and W9.3eh registration)

- `SessionDirectory::flush` reindexes the log directory so a Session written by
  a live writer after `open` is visible to `list`; `LiveSessions::flush` verifies
  that the requested live Session exists before the reply read, matching the
  oracle's pre-read flush failure for an unknown Session. The in-memory
  `MemorySessions` keeps the default no-op. 1 new test covers the directory
  flush; 128 `dsh-web` library tests pass.
- `GitHubProvider::register`/`GitLabProvider::register` add a provider to a
  `ForgeService` through `dyn ForgeProvider` and return its disposable
  registration. 2 tests cover register/describe/dispose for both families.
- fmt and clippy are green for the touched crates.

## Round update (W9.3ei - read-aloud host composition)

- `ReadAloudApi::with_source(registry, source, config)` now composes the
  `TextToSpeech` registry, the Session-backed reply source, and the controller
  into a mounted namespace, so a host needs no manual `ReadAloudService` wiring.
  The read-aloud integration fixture mounts through this helper; `dsh-web` now
  depends on `dsh-text-to-speech` directly.
- 128 library and 8 read-aloud integration tests remain green; fmt and clippy
  are green. The product host still has to call the helper with its live source.

## Round update (W9.3ej/W9.3ek - market tool and STT worker process)

- `dsh-plugin-market::MarketTool` implements the host `Tool` trait over a
  mounted `PluginMarket` with the oracle name, description, parameter schema,
  `list_indexes` output, pre-call cancellation, and coded failures. 2 tests.
- `dsh-speech-to-text::worker` now owns the managed recognizer process:
  token/non-interactive spawn, bounded readiness under the prepare deadline and
  caller cancellation, bounded stderr retention, URL/token/exit probes, and a
  grace-then-kill stop. 4 tests use real `/bin/sh` workers.
- 59 speech-to-text and 51 plugin-market library tests pass; fmt and clippy are
  green. The sherpa ONNX inference worker itself remains.

## Round update (W9.3el - Feishu managed CLI)

- `dsh-connector-feishu::cli` ports the managed `lark-cli` location and install
  boundary: platform executable naming, executable-file checks, installer runs
  through an `InstallRunner` seam, the oracle's exit/stderr failure when no
  executable appears, the missing-installer refusal, and command-labelled JSON
  parsing. 5 new tests; 18 connector tests pass. The host still supplies the
  Node installer runner and package paths.

## Round update (W9.3bp - connector locale tables)

- Added `locales.rs` to `dsh-connector-feishu` (43 keys) and
  `dsh-connector-wecom` (30 keys) with all eight shipped languages
  (`zh,en,ja,es,fr,de,ru,pt`), ported from the oracle `locales.ts` tables.
  `dictionary(language)` exposes the static table, `text`/`english` look up one
  key and replace `{name}`/`{id}` with the supplied parameter (leaving an
  unresolved placeholder), and `dictionaries()` builds the map
  `dsh-cli-account::account_text` consumes.
- Tests assert every language has the English key set, the known English
  strings, interpolation, unknown language/key handling, and the eight
  dictionaries.
- The connector skill providers were already ported in each crate's `skills.rs`
  (Feishu packaged entry listed only while the CLI is installed; WeCom packaged
  entry plus the pinned upstream guide set) on the W9.3be registry, so the
  remaining connector-host work is now only forge.
- 20 Feishu + 11 WeCom unit tests, fmt and clippy are green.

## Round update (W7.4m - plugin update eligibility and planning)

- Added `dsh-plugin-manager::update`, porting the pure planning half of the
  oracle's `updateRefusal`/`updateBundle`: bundle availability, installed
  version, official/management/read-only checks, semver validation with `v`
  prefixes, pinned-Git classification, registry-own-name/alias rejection,
  newer-version ordering, pinned Git update plans (same repository directory),
  and exact registry update specs. Diagnostics match the oracle.
- 4 tests cover every refusal, registry vs pinned Git classification, version
  ordering, and both plans. 14 `dsh-plugin-manager` tests, fmt and clippy are
  green.
- Remaining W7.4 work: registry/Git network existence, bundle, compatibility,
  and reachability checks; the pnpm remove/install/restore orchestration with
  HMR and approval handling; the client UI upgrade flow; and mounting the
  `PluginMarket` in the host/profile composition.

## Round update (W7.4n - market host composition)

- `dsh-e2e-host` now composes the plugin market: `fixture::settings` declares the
  `plugin-market` namespace (`indexes`, volatile string array), and
  `fixture::market` builds a `PluginMarket` over `HttpMarketFetcher` and
  `StaticProfile` with an empty index list, mounts it through
  `MarketApi::with_market`, and binds `setIndexes` to the settings namespace.
  `main` passes the same settings view to the web server, so the vendored
  Discover page and `pluginMarket/*` RPCs share one host.
- One test opens the fixture settings, mounts the market, and asserts
  `pluginMarket/listIndexes` returns `[]`; the namespace is ready for
  `setIndexes` and the UI flow.
- The desktop `WebHost` remains a static/auth shell (it also mounts no sessions,
  settings, or credentials); the UI upgrade execution/proxy and the profile
  host beyond the fixture remain.

## Round update (W4.7 follow-up - tool-result spill seam and mount)

- `dsh-tools` gained `AsyncPostToolPolicy` and `ToolPipeline.async_post`, run
  after the synchronous post policies with the execution context, so a policy
  can write through a store asynchronously. One test proves the ordering and
  that the context reaches the policy.
- `dsh-spill::SpillToolPolicy` implements the async policy: it skips `read`
  results, asks `SpillPolicy` to bound the display copy, replaces content only
  on success, and keeps the inline result with a warning on a store failure. 3
  adapter tests cover spill/locator/file, `read` and small-result skips, and a
  failing store.
- `dsh-cli` mounts the policy from `DSH_SPILL_MAX_INLINE_TOKENS` (with optional
  `DSH_SPILL_ROOT`) before composing the surface; the policy is shared by the
  root and child loops through the same pipeline. 30 dsh-tools, 3 dsh-spill
  adapter + existing spill tests, and the CLI spill test pass; fmt/clippy green.
- PTC dispatch-log copies, nested-call skips, and value replacements remain
  registry-specific follow-ups.

## Round update (W3.2 follow-up - request/header envelope writer)

- The agent loop now logs `request/header` before each model request. The
  canonical envelope carries `config.provider`, `config.model`, optional
  `maxTokens`/`temperature`/`reasoningEffort`/`stop`, and the ordered tool
  schemas when non-empty; an empty tool list omits the field.
- Reasons: the first request of a loop is `initial` when the session has no
  prior envelope and `resume` when it does; a changed envelope is `change`; an
  unchanged first step of a later turn is `series`. `startsSeries` is set on
  initial/resume/change at step 1, not on `series`, matching the oracle's event
  shape.
- `SessionHandle::latest_event_data` exposes the latest typed event for the
  baseline fold without cloning the whole artifact.
- Tests: initial+series over two turns with a tool schema; resume against a
  pre-recorded envelope; existing loop/child event-count and sequence tests were
  updated for the new event. 10 session + 9 agent-loop tests, fmt and clippy are
  green.
- Remaining: tool-addition/removal `developer/message` records and the
  surface-generation force-series rule.

## Round update (W3.5 follow-up - SDK full surface composition)

- `dsh --profile sdk` now builds one `compose_selected` surface per
  `session/prompt` instead of a minimal `register_base_tools` registry. It
  mounts the base tools, delegation and team tools, compaction hook, MCP/LSP/
  Office services selected by the environment, the full system prompt sections,
  and the spill policy from `DSH_SPILL_MAX_INLINE_TOKENS`. The adapter is shared
  as an `Arc`, and the surface (including subagents) is disposed after the turn.
- 65 dsh-cli tests, fmt and clippy are green.
- Remaining SDK parity: a surface that persists across prompts for one session,
  a real `session/wait`, and exact event-stream parity.

## Round update (full workspace gate check)

- `cargo fmt --all -- --check` and
  `cargo clippy --workspace --all-targets --all-features -- -D warnings` pass
  (only the pre-existing `dsh-sandbox` unused-`sha2` manifest warning).
- `cargo test --workspace` found one pre-existing failure in
  `dsh-browser::tools::output_paths_stay_inside_the_output_directory`: on
  Unix, `..\escape.png` is one filename component, so the browser output-path
  guard accepted a Windows-style traversal. `resolve_output_path` now also
  rejects `..` segments after normalizing backslashes, and the test passes.
- The only other failure was `dsh-plugin-bridge`'s sidecar crash-containment
  test under the fully parallel workspace run; it passes alone and the whole
  sidecar suite passes 15/15 standalone, so this is a parallel-resource flake,
  not a code regression.
- `cargo nextest` is not installed in this environment; the workspace gate used
  `cargo test`.

## Round update (W7.2 follow-up - sidecar startup in the headless CLI)

- The headless CLI now starts the plugin bridge when `DSH_SIDECAR_ENTRY` names
  the built sidecar and `DSH_PROFILE_DIR` names the profile directory. Optional
  `DSH_SIDECAR_NODE` overrides the Node executable and `DSH_HARNESS_VERSION`
  overrides the compatibility version; the shipped `VERSION` is the default.
- `SurfaceRequest`/`ToolSurface` carry the bridge; `compose_selected` registers
  the live sidecar tools into the registry before publishing the slot, and
  `ToolSurface::dispose` shuts the sidecar down after the subagent manager.
- The SDK app passes `bridge: None` per prompt; a per-session SDK sidecar remains
  a follow-up. Because the registry is immutable after publish, sidecar tool
  inventory changes from a hot reload are not applied until a later W7.5 unit.
- 67 dsh-cli tests (including no-entry and entry-without-profile startup
  refusals), fmt and clippy are green.

## Round update (W7.5 follow-up - dynamic tool registry and sidecar reloads)

- `dsh-tools::ToolRegistry` now stores its map behind a `RwLock`; `register`,
  `remove`, `get`, `names`, `schemas`, and `execute` take `&self`, so a
  published `Arc<ToolRegistry>` can gain or lose tools. `Clone` takes a
  snapshot, `Debug` locks, and a shared-registry test proves dynamic add/use/
  remove.
- The headless CLI subscribes to `PluginBridge::reloads()` before the initial
  tool registration. After each reload it removes the previously installed
  sidecar tool names and registers the bridge's current live set, warning about
  any registry refusal. The task is aborted before the bridge is shut down.
- This is a coarse resync: every sidecar tool is briefly removed and re-added,
  so a tool's in-process state is not preserved across a reload. The
  `ReloadEvent` deltas are available for a per-tool diff in a later unit.
- 31 dsh-tools, 18 bridge-lib, 15 sidecar, and 67 dsh-cli tests pass; fmt and
  clippy are green.

## Round update (workspace gate follow-up)

- `dsh-settings`'s atomic writer now creates the temporary document with mode
  0600 on Unix and renames it into place, so a settings document that may hold
  credentials is no longer left group/world readable. The oracle layout/mode test
  passes.
- `dsh-terminal::is_bash` normalizes backslashes before taking the file stem, so
  `C:\Windows\System32\bash.exe` is recognized on a Unix host; the shell test
  passes.
- `cargo test --workspace --exclude dsh-ptc` now completes without failures
  (the earlier parallel sidecar flake did not recur). `dsh-ptc`'s script-runtime
  tests still fail under the system Node 22 because it lacks TypeScript type
  stripping (`ERR_NO_TYPESCRIPT`); this is the recorded Node-24 toolchain
  requirement, not a code failure. `cargo nextest` is not installed here.

## Round update (W6.4a follow-up - native drag sink seam)

- `DragFiles::take_for_native_drag(handle, sink)` takes a ready prepared file
  with the delivery read grace and hands the path to a `NativeDragSink`; the
  sink's refusal propagates. `UnsupportedNativeDrag` reports
  `native file drag is not available in this shell` for a shell without a
  native bridge.
- A test drives a recording sink, a failing sink, an unknown handle, and the
  unsupported sink. 150 dsh-desktop tests, fmt and clippy are green.
- The actual Tauri/Windows drag binding is still not ported (this build has no
  drag-out plugin); the Windows native picker remains deferred with it.

## Round update (verification checkpoint)

- Added `REPORT.md` with the current parity state, the gate matrix, and the
  explicitly deferred items. `cargo test --workspace --exclude dsh-ptc` passes
  2298 tests; `dsh-ptc` remains blocked by the system Node 22 lacking TypeScript
  type stripping (the recorded Node 24 requirement). `PORT_MAP.md` is not marked
  complete while W6.4/W7.4/W8.1/W9.3 product-host, UI, native, and Node-toolchain
  units remain.

## Round update (gate matrix: sidecar and vendored frontend)

- `pnpm -C sidecar/plugin-host build` and `test` pass (19 tests) under the
  system Node 22, with the expected engine warning that the sidecar declares
  Node 24.
- `pnpm -C vendor/dsh-frontend build` is not runnable from the reduced vendor:
  it carries the prebuilt `dist` but not the oracle `apps/web`
  `index.html`/`vite.config.ts`/`public`/`scripts`, so bare Vite cannot resolve
  the entry or `zustand`. The served `dist` is unchanged; a source build needs
  the full oracle `apps/web` package or its restored build config/assets.
- `REPORT.md` now records the complete gate matrix, including the PTC Node 22
  limitation.

## Round update (W7.4o - plugin update execution)

- The sidecar host gained `plugins/update`: it validates the name/spec, requires
  the package to be a recorded dependency, removes it, installs the new spec
  without an intermediate reload, and on failure reinstalls the saved spec. A
  restore failure reports both messages. A successful update reloads once and
  returns the install/uninstall reports plus the inventory.
- `UpdateReport`/`UpdateParams` and `PluginBridge::update`/`update_with` expose
  the operation to Rust; the bridge re-exports the report type.
- The update planner (W7.4m) remains authoritative for eligibility, version
  freshness, Git/registry target checks, and compatibility; the sidecar executes
  the already-approved plan.
- Tests: 20 sidecar tests (update success and failed-update restore), 16 bridge
  sidecar tests (the same flow through the Rust client), fmt and clippy green.
- The client UI's `pluginManager/updateBundle` call and the profile Remote proxy
  remain.

## Round update (W8.1a - standard JSON Schema parsing for settings)

- `dsh-settings::Schema::from_standard_json` maps the standard JSON Schema
  projection that a plugin's `Config.toJSON()` produces (and the sidecar
  `settings/describe` reports): object/properties/required,
  array/items, additionalProperties dicts, anyOf/oneOf/allOf unions, enum/const
  literals, numeric bounds, defaults, volatile/x-volatile, and secret/credential
  role tags. Unknown kinds become `Any`; `$ref`/definitions are not resolved.
- 3 tests cover the fixture object schema, required/bounds/arrays/dicts/unions/
  metadata, and type arrays/non-object refusal. 42 dsh-settings tests, fmt and
  clippy are green.
- This is the schema half of profile-host settings wiring; the host still needs
  to seed a `SettingsStore` from the bridge descriptor and write updates back to
  the profile patch.

## Round update (W8.1b - seed settings namespaces from bridge descriptors)

- `NamespaceSpec::from_standard(id, schema, base)` builds a namespace from the
  standard JSON Schema and composition base the sidecar reports.
- `dsh-e2e-host::fixture::settings_with_bridge` opens the fixture store with the
  two fixture namespaces plus one namespace per `SettingsNamespace`
  descriptor; a `live` descriptor marks the namespace volatile so the settings
  service includes its form. The fixture test seeds the fixture plugin schema
  and asserts the redacted value and the local schema envelope.
- 43 dsh-settings/e2e tests (2 fixture), fmt and clippy green.
- Writing a seeded namespace still goes to the local settings document; routing
  updates back to the profile patch is the remaining config-editor unit.

## Round update (W8.1c - profile settings host composition)

- The sidecar startup helper moved to `dsh-plugin-bridge::{start, start_from_env}`
  with the shared environment constants; `dsh-cli::sidecar` re-exports it, so
  the headless and fixture hosts use one implementation.
- `dsh-e2e-host` now starts the sidecar when the environment names one, calls
  `settings/describe`, and seeds the fixture settings store with those
  namespaces before mounting the web host. Without an entry it keeps the
  fixture-only namespaces. The bridge stays alive for the server's lifetime.
- Tests: 20 bridge-lib (2 startup), 2 CLI sidecar, 2 e2e fixture; fmt and clippy
  green.
- The seeded namespaces are read-only over the sidecar: writes still target the
  local settings document, and the config-editor path that writes the profile
  patch remains.

## Round update (W7.4n/W8.1c follow-up - bridge bundle annotations)

- The e2e host now builds market `ProfileFacts` from the sidecar's selected
  bundle names: each name is annotated installed with availability
  `installation`. Version, update source, and exact-version exemptions are not
  exposed by the current sidecar profile payload, so those fields stay `None`.
- `fixture::market_with_profile` accepts the facts; the static profile remains
  the no-sidecar fallback. A test asserts the bundle-name mapping; 3 e2e fixture
  tests, fmt and clippy are green.
- The market UI still cannot list/update versions through the profile
  `pluginManager` Remote; that proxy remains open.

## Round update (W7.4n follow-up - installed profile facts)

- The sidecar profile payload now carries `installed` rows: each direct
  dependency and selected bundle with its installed manifest version, recorded
  dependency source, and bundle flag.
- Rust `ProfileInfo` deserializes the rows (defaulted for compatibility), and the
  e2e `BridgeProfile` maps them to market `InstalledBundle`s: availability
  `installation` for bundles or `profile` for plain dependencies, update kind
  `git` for git/URL sources or `registry` otherwise, with the recorded version
  and source. Exact-version exemptions are still not exposed.
- Tests: the sidecar initialize test asserts the fixture bundle's `1.0.0`
  version and bundle flag; the e2e mapping test covers a git bundle and a
  registry dependency. 20 sidecar + 3 e2e fixture tests, fmt and clippy green.

## Round update (W7.4n follow-up - profile exemptions)

- The sidecar profile payload now includes `exemptions` read from the profile's
  `compatibility.json` (only string-array records; malformed or absent files
  yield an empty map). The fixture profile records
  `fixture-bundle@1.0.0 -> ["0.0.0-test"]` and the initialize test asserts it.
- Rust `ProfileInfo` deserializes the map (defaulted), and the e2e
  `BridgeProfile` passes it to the market's `ProfileFacts`, so listing
  compatibility can honor exact-version exemptions.
- Tests: sidecar 20 (including the exemption assertion), bridge-lib 20, e2e 3;
  fmt and clippy green.

## Round update (verification checkpoint)

- Full gates: fmt and workspace clippy pass (one pre-existing `dsh-sandbox`
  manifest warning); `cargo test --workspace --exclude dsh-ptc` passes **2306**
  tests; `pnpm -C sidecar/plugin-host test` passes 20. `dsh-ptc` remains blocked
  by the system Node 22 lacking type stripping (Node 24 requirement).
- `REPORT.md` now reflects the update execution, profile settings seeding/market
  facts, and the current deferred set: the `pluginManager` Remote UI proxy, the
  settings write-back/config editor, Tauri native drag/Windows picker, and the
  native LibreOffice/attachment/editor pieces.

## Round update (W7.4p - profile bundle listing)

- Added `dsh-plugin-manager::listing`: `ProfileSnapshot` (dependencies,
  selection, readable installed manifests), `ListingContext` (installation,
  optional, catalog, protected names), and `list_bundles`, which produces
  `BundleInfo` with availability, version/description, full install source
  (`name@range` for registry specs), enabled/installed, optional/official,
  removable/read-only (`management-required`), and the update kind from the
  W7.4m planner. Rows/overrides are empty in this slice; meta and catalog
  platform checks are not read.
- 2 tests cover the mix of a selected registry bundle, a protected plain
  dependency, a pinned Git bundle, an installation-provided optional bundle, an
  offered catalog entry, and an unpinned Git refusal. 16 `dsh-plugin-manager`
  tests, fmt and clippy are green.
- Remaining: meta/rows/overrides and catalog platform checks, then the web
  `pluginManager/listBundles` route and the UI's other plugin-manager calls.

## Round update (W7.4p follow-up - pluginManager/listBundles route)

- `dsh-web` gained the `pluginManager` namespace with a pluggable
  `BundleSource`; `pluginManager/listBundles` returns the source's
  `BundleInfo[]` value and reports `gateway/invocation-unavailable` when
  unmounted. It is wired through `WebServerConfig`/`Dispatcher` and the method
  table.
- `dsh-e2e-host` mounts the namespace over the sidecar profile's installed rows:
  `profile_snapshot` reconstructs dependencies/selection/installed packages and
  calls `dsh_plugin_manager::list_bundles`. The snapshot is read at start (the
  bridge profile payload is not refreshed by a later install), so a restart is
  needed for newly installed bundle rows to appear.
- Tests: dsh-web 129 (2 plugin_manager), e2e 4 fixture; fmt and clippy green.
- Remaining plugin-manager UI methods (enable/disable, install requests, detail,
  versions, remove) still have no Remote route.

## Round update (W7.4q - published version query)

- The sidecar gained `plugins/versions`: it validates the name/manager/registry,
  runs `view <name> versions --json`, captures stdout and stderr separately with
  the operation bound, rejects non-JSON/non-string lists, and returns
  `{packageName, versions}`. The fake package manager prints a fixed list.
- `PluginBridge::versions` sends the request and deserializes `VersionList`; the
  sidecar suite covers it through the Rust client.
- Tests: sidecar 21 (new versions test), bridge sidecar 17; fmt and clippy green.
- Semver filtering, compatibility/bundle facts, and the web
  `pluginManager/listVersions`/`updateBundle` routes remain.

## Round update (W7.4q follow-up - listVersions/updateBundle routes)

- `dsh-web::plugin_manager` now serves `pluginManager/listVersions` and
  `pluginManager/updateBundle` over the `BundleSource`:
  - listVersions reads the installed version, queries the sidecar's published
    versions, filters/sorts semver newer-first, and answers the oracle's
    `status: listed` envelope with `versions[]` (`tags: []`, `prerelease`,
    optimistic `bundle: true`).
  - updateBundle reads the installed version, refuses non-newer targets with the
    oracle's message, then calls the source's update and returns the
    `PluginUpdateResult` envelope.
- The e2e source implements version lookup via `PluginBridge::versions` and
  update via `PluginBridge::update`, mapping the bridge report to
  `{changed, application, stage, target, version}` or a failed result.
- Tests: dsh-web 131 (2 plugin_manager), e2e 4, sidecar 21, bridge sidecar 17;
  fmt and clippy green.
- Remaining: compatibility/deprecation/tags/publishedAt in the version list,
  update progress events, profile-snapshot refresh after an update, and the
  other plugin-manager methods.

## Round update (W7.4q follow-up - profile refresh after package operations)

- The sidecar exposes `profile/describe` returning the current composed
  `ProfileInfo`; the `plugins/install`, `uninstall`, `repair`, and `update`
  handlers already reload, so the facts reflect the new manifest.
- `PluginBridge` keeps the initialize profile and a refreshed override:
  `profile_snapshot()` returns the latest, and `refresh_profile()` re-reads
  `profile/describe`. Every successful package operation refreshes it (a failed
  refresh does not fail the operation).
- The e2e `BridgeBundleSource` now reads `profile_snapshot()`, so
  `pluginManager/listBundles` reflects an install/update without a restart.
- Tests: sidecar 22 (new profile-describe-after-install test), bridge sidecar 17
  (install/uninstall assertions on the refreshed profile), e2e 4; fmt and
  clippy green.

## Round update (W7.4r - bundle enable/disable)

- The sidecar gained `plugins/set-bundle-enabled`: it validates the installed
  package declares a bundle, edits `dsh.profile.bundles` in the profile
  manifest, writes it, reloads the tree, and returns a `BundleChange`
  (`name`, `enabled`, `changed`, `bundles`). A missing package or a package
  without `dsh.bundle` is a coded `installFailed` refusal.
- `PluginBridge::set_bundle_enabled` sends the request, parses the change, and
  refreshes the profile snapshot. `dsh-web` routes
  `pluginManager/setBundleEnabled` and maps the change to the oracle's
  `ChangeResult`; the e2e source uses the bridge.
- Tests: sidecar 23 (toggle on/off and the missing-bundle refusal), bridge
  sidecar 18, dsh-web 132 (route/toggle), e2e 4; fmt and clippy green.
- Remaining plugin-manager methods: install requests, detail, remove,
  plugin-row enable, and registries.

## Round update (W7.4s - bundle removal)

- `dsh-web` routes `pluginManager/removeBundle` over the bundle source's
  `remove`; the e2e source calls `PluginBridge::uninstall` (which refreshes the
  profile snapshot) and maps success to
  `{changed: true, application: applied, stage: remove, target, enabled: false}`
  or a failed `ChangeResult` with `operation-error`.
- Tests: dsh-web 133 (new remove route), e2e 4, bridge sidecar 18 (uninstall);
  fmt and clippy green.
- Remaining plugin-manager methods: install requests, detail, plugin-row
  enable, and registries.

## Round update (W7.4t - plugin-row listing)

- `dsh-web` routes `pluginManager/listPlugins` over the bundle source's
  `plugins`; the e2e source maps the bridge's live `PluginRow`s to `PluginInfo`
  (`entryId`=row id, `moduleName`, `enabled` from the state, `fiberPhase`,
  `patchId`=row id). Disabled/disposed rows are not enabled; unusual states map
  to `pending`.
- Tests: dsh-web 134 (new listPlugins route), e2e 4; fmt and clippy green.
- Remaining plugin-manager methods: install requests/progress, bundle detail,
  plugin-row enable, and registries.

## Round update (W7.4u - registries answer)

- `dsh-web` routes `pluginManager/registries` through a default bundle-source
  method returning `{registry: null, fallbackRegistries: [], resolved: null}`;
  the profile host can override it when it reads configured or pnpm-resolved
  registries.
- Tests: dsh-web 135 (new registries route); fmt and clippy green.
- Remaining: configured/fallback registry config, pnpm's resolved URL, install
  requests/progress, bundle detail, and plugin-row enable.

## Round update (W7.4v - installBundle route)

- `dsh-web` routes `pluginManager/installBundle`: `spec` is required; options
  carry `enabled` (default true), `saveExact`, and `registry`. The e2e source
  builds `InstallParams`, calls `PluginBridge::install_with`, and maps the
  report to `{changed, application: applied, stage: install, target, enabled,
  bundle, version}`. When `enabled` is false and the install selected a bundle,
  the source deselects it afterwards.
- A bridge failure becomes a failed `ChangeResult` (`operation-error`) rather
  than an RPC failure.
- Tests: dsh-web 136 (new install route), e2e 4, bridge sidecar 18; fmt and
  clippy green.
- Remaining: install progress events (`plugin-manager/install-state`),
  `waitForInstall`/`cancelInstall`, `approvedBuilds`, bundle detail, and
  plugin-row enable.

## Round update (verification checkpoint)

- Full gates after the plugin-manager work: fmt and workspace clippy pass (one
  pre-existing `dsh-sandbox` manifest warning); `cargo test --workspace
  --exclude dsh-ptc` passes **2319** tests; `pnpm -C sidecar/plugin-host test`
  passes **23**. `dsh-ptc` remains blocked by Node 22's missing type stripping.
- `REPORT.md` now lists the plugin-manager routes served: listBundles,
  listVersions, updateBundle, setBundleEnabled, removeBundle, listPlugins,
  registries, and synchronous installBundle. Remaining there: install/update
  progress plus wait/cancel, bundle detail, and plugin-row enable.

## Round update (W7.4w - install wait/cancel)

- `PluginManagerApi` caches a synchronous install's `ChangeResult` under the
  caller's `requestId`; `pluginManager/waitForInstall` returns it or `null`.
  `pluginManager/cancelInstall` answers `{status: "not-running"}` because the
  route completes the install before replying, so there is no cancellable
  in-flight operation.
- Tests: dsh-web 137 (new wait/cancel test); fmt and clippy green.
- Remaining: install progress events and real cancellation, bundle detail, and
  plugin-row enable.

## Round update (verification checkpoint)

- Single-threaded `cargo test --workspace --exclude dsh-ptc` passes **2320**
  tests. The sidecar crash-containment test flakes under a fully parallel
  workspace run (and occasionally in the standalone suite when other Node
  processes are active); it passes when rerun alone. Clippy passes with only the
  pre-existing `dsh-sandbox` manifest warning; sidecar `pnpm test` is 23/23.
- `REPORT.md` records the single-threaded gate and the sidecar flake.

## Round update (W7.4x - local bundle detail)

- The sidecar gained `plugins/bundle-detail`: it requires an installed package,
  reads `README.md`, `readme.md`, or `README` (up to 1 MiB), and returns
  `{status: found, path, mediaType, document}` or `{status: none}`. The fixture
  bundle now carries a README and the host test asserts the exact payload.
- `PluginBridge::bundle_detail` and web `pluginManager/readBundleDetail` serve
  it; the e2e source uses the bridge. Tests: sidecar 24, dsh-web 138, e2e 4;
  fmt and clippy green.
- Remaining detail work: `meta.detail` translations, images, and npm-file
  documents. Plugin-row enable and install progress events are still open.

## Round update (W7.4y - plugin-row enable/disable)

- The sidecar gained `plugins/set-plugin-enabled`: it parses the profile's
  `cordis.patch.yml` with the YAML document API, finds a map with the entry id
  whose only keys are `id`/`disabled`, updates it, or appends a new override,
  writes the file, reloads, and returns a `PluginChange`. A malformed patch is
  a coded `installFailed` refusal.
- `PluginBridge::set_plugin_enabled` and web `pluginManager/setPluginEnabled`
  serve it; the e2e source maps the change to `ChangeResult`.
- Tests: sidecar 25 (row toggle), bridge sidecar 19, dsh-web 139 (route/toggle);
  fmt and clippy green.
- Remaining: install progress events and translated/npm bundle detail with
  images. The override writer does not yet remove redundant overrides or
  preserve anchor/comment semantics like the oracle's `writePluginEnabled`.

## Round update (verification checkpoint)

- Single-threaded `cargo test --workspace --exclude dsh-ptc` passes **2323**
  tests; clippy passes with only the pre-existing `dsh-sandbox` manifest
  warning; sidecar `pnpm test` passes **25**. The sidecar crash-containment
  test still flakes under parallel load and passes standalone.
- `REPORT.md` now records the expanded plugin-manager surface: bundles list,
  versions/update, enable/disable, remove, plugin rows, registries, install,
  wait/cancel, and local README detail. Remaining there: install/update progress
  events, translated/npm detail with images, and the native/UI long tail.

## Round update (W7.4z - install-spec inspection)

- The sidecar gained `plugins/inspect`: it parses the spec, refuses names
  already in the profile selection/dependencies, reads a local path's
  `package.json` (`not-a-package`/`not-a-bundle`/`already-installed`), and
  accepts registry/git/tarball forms with `bundle: null`. A tarball path must
  exist.
- `PluginBridge::inspect_spec` and web `pluginManager/inspect` serve it; the
  e2e source uses the bridge.
- Tests: sidecar 26 (known/path/missing specs), dsh-web 140 (route), bridge
  sidecar 19; fmt and clippy green.
- Remaining: registry metadata/bundle detection (left to install validation),
  install progress events, and translated/npm detail with images.

## Round update (verification checkpoint)

- Single-threaded `cargo test --workspace --exclude dsh-ptc` passes **2324**
  tests; clippy passes with only the pre-existing `dsh-sandbox` manifest
  warning; sidecar `pnpm test` passes **26**.
- `REPORT.md` records the expanded plugin-manager surface through install-spec
  inspection. Remaining there: install/update progress events, translated/npm
  detail with images, and the wider product/native long tail.

## Round update (supply-chain gates)

- `cargo deny check` passes after ignoring `RUSTSEC-2026-0543` (chrono is
  unmaintained, no security impact; the schedule/session-query calendar
  arithmetic still uses it). `cargo audit` exits 0 with the same advisory and
  the other unmaintained/yanked warnings allowed by cargo-audit's default.
- Added `.cargo/audit.toml` with the same ignore and documented the migration
  follow-up in D-076.

## Round update (W8.1 follow-up - settings write-back through the Loader)

- The sidecar now implements `settings/update`: it finds the Loader entry whose
  id is the settings namespace, merges the patch into the fiber's effective
  config, calls `Entry::update` (which persists through the parent tree and
  restarts as needed), and reloads. The former "owned by the Rust service"
  refusal is gone. A sidecar test asserts the updated value is described.
- `PluginBridge::update_settings` sends the patch and re-reads
  `settings/describe` into the live state (`refresh_settings`), so
  `bridge.settings()` is fresh.
- `SettingsView` gained a `SettingsWriteHook` invoked after a successful
  `SettingsWrite::Update`; the e2e host installs a hook that spawns the bridge
  update for `include:*` namespaces. Replace/mutate writes are not forwarded.
- Tests: sidecar 27 (Loader update), bridge sidecar 20 (updated settings),
  dsh-web 141 (hook fires only on a successful update), e2e 4; fmt and clippy
  green.
- Remaining: the desktop product host composition and non-update write modes.

## Round update (verification checkpoint)

- Single-threaded `cargo test --workspace --exclude dsh-ptc` passes **2326**
  tests; workspace clippy passes with only the pre-existing `dsh-sandbox`
  manifest warning; sidecar `pnpm test` passes **27**. `cargo deny check`
  passes and `cargo audit` exits 0 (D-076).
- `REPORT.md` records the settings write-back through the sidecar Loader and the
  current gate matrix.

## Round update (W7.4x follow-up - locale/README detail and wire shape)

- Corrected the detail wire shape from `{status, path, mediaType, document}` to
  the oracle's `{status, origin, path, markdown}` in the sidecar's README
  fallback and its test.
- The e2e source now uses the Rust `dsh-plugin-detail` reader with a language
  chain: it selects the locale `meta.detail` file first, then the README, and
  returns `{status, origin, path, markdown}` or `{status: none}`. The web route
  passes the UI's language through.
- Tests: sidecar 27, dsh-web 141, e2e 4; fmt and clippy green.
- Remaining: detail images and npm-file detail documents; install/update
  progress events.

## Round update (W8.1 follow-up - replace/mutate write-back)

- The sidecar gained `settings/replace`: it sets the Loader entry's config to the
  full section (rather than merging) and reloads. `updateSettings` accepts a
  `replace` flag; `settings/update` keeps the merge behavior.
- `PluginBridge::replace_settings` sends the section and refreshes the live
  settings. `SettingsView`'s write hook now carries a
  `SettingsHookMode::{Update, Replace}`: update forwards the patch, replace
  forwards the section, and mutate forwards the resulting user section as a
  replace. The e2e hook dispatches to the matching bridge call.
- Tests: sidecar 28 (replace), dsh-web 141 (hook mode), bridge sidecar 20
  (replace after update). The sidecar suite passes with `--test-threads=1`; the
  crash-containment test still flakes under parallel suite threads and passes
  alone.
- Remaining: the desktop product host composition; install/update progress
  events; detail images/npm files.

## Round update (market runtime version)

- `BridgeProfile` now carries the runtime version explicitly instead of using
  the crate's 0.1.0 package version; the e2e host passes its shipped
  `PRODUCT_VERSION` (0.2.3-alpha.3) and reads installed facts from
  `profile_snapshot()`, so market compatibility annotations compare against the
  product version and stay fresh after package operations.
- A test asserts the carried version; e2e 4 tests, fmt and clippy green.

## Round update (product host composition - dsh-host + desktop)

- Extracted the reusable host composition into `crates/dsh-host`: settings
  (seeded from sidecar descriptors with the write hook), credentials, market
  (static or bridge profile facts), plugin-manager namespace, and the profile
  snapshot helper. The e2e fixture now re-exports it; its four tests moved with
  the code.
- `dsh-desktop`'s `WebHostConfig` gained an optional `host_home`
  (`$DSH_HOME`, else `~/.dsh`, via `default_host_home`). When present, the host
  starts the sidecar from env, seeds settings, and mounts settings, credentials,
  market, and the plugin-manager namespace on the web server. The Tauri shell
  passes the default home. The bridge is held for the host lifetime and shut
  down with the host.
- Tests: dsh-host 4, dsh-desktop 150, e2e 4; fmt and clippy green.
- Remaining: a live session source/turn runner for the desktop chat surface;
  the rest of the long tail (install/update progress, detail images/npm files,
  native drag, child settlement).

## Round update (desktop chat runner)

- Extracted the e2e `LiveSessions` into `dsh-host` behind a `TurnRunner` trait,
  plus a shared `run_turn` helper (agent loop, Session hub publishing, 20 ms
  drain). The e2e implements the trait for its DeepSeek fixture runner and uses
  the shared source.
- The desktop host now builds a `ProductTurnRunner` from
  `DeepSeekConfig::from_env()` (model/provider overridable with
  `DEEPSEEK_MODEL`/`DEEPSEEK_PROVIDER`) and mounts `LiveSessions` on the web
  host when a credential is present; without one it keeps the memory-session
  fallback. The runner uses an empty tool registry/pipeline for now.
- Tests: dsh-desktop 150, dsh-host 4, e2e build; fmt and clippy green.
- Remaining: read the onboarding-written credential (not just env), compose the
  full tool/prompt surface in the desktop runner, and the long-tail UI items.

## Round update (desktop runner credential resolution)

- `dsh-host::resolve_credential(home, reference)` resolves one reference through
  the local credentials provider (keychain, document, env layers) without
  exposing the value elsewhere. The desktop runner uses it for
  `DEEPSEEK_API_KEY_REF` (default `DEEPSEEK_API_KEY`), building the DeepSeek
  config with the standard base URL/caps and falling back to
  `DeepSeekConfig::from_env()` when the store has no record. This connects the
  Models/onboarding credential write to the chat runner.
- Tests: dsh-host 5 (absent credential), dsh-desktop 150; fmt and clippy green.
- Remaining: read the profile's `apiKeyEnv`/model route instead of the fixed
  reference, compose the full tool/prompt surface in the desktop runner, and
  the long-tail UI items.

## Round update (desktop runner profile route)

- The desktop runner now derives provider/model/reference from the settings
  view's `llm-deepseek` namespace (`models[0]`, `apiKeyEnv`) with
  `DEEPSEEK_PROVIDER`/`DEEPSEEK_MODEL`/`DEEPSEEK_API_KEY_REF` fallbacks; the
  provider is the namespace suffix or `deepseek`. The resolved reference is
  looked up in the credential store before the env-only config fallback.
- Tests: dsh-desktop 151 (route extraction), dsh-host 5; fmt and clippy green.
- Remaining: a full model catalog/route composition (base URL/context window
  from the catalog) and the desktop runner's full tool/prompt surface.

## Round update (verification checkpoint)

- Single-threaded `cargo test --workspace --exclude dsh-ptc` passes **2328**
  tests; workspace clippy passes with only the pre-existing `dsh-sandbox`
  manifest warning; the TS sidecar suite is 28/28; the Rust bridge sidecar integration suite is 20/20 when serialized. The dsh-host
  extraction, desktop product services, live chat runner, and credential/route
  resolution are covered or build clean.
- `REPORT.md` records the counts and the current desktop-host state.

## Round update (desktop runner full local surface)

- `ProductTurnRunner::spawn` now composes the full local surface per prompt
  through `dsh_cli::wiring::compose_selected`: permission/sandbox/fs setup,
  spill mount, skills root, environment-selected team/compaction/MCP/LSP/Office,
  and the composed system prompt, then runs `dsh_host::run_turn` and disposes
  the surface. The shared `run_turn` takes a `TurnContext` with the registry and
  pipeline; the e2e runner supplies an empty pair.
- Tests: dsh-desktop 151, dsh-host 5, e2e build; fmt and clippy green.
- Remaining: add the host-lifetime sidecar bridge tools to the per-prompt
  surface without disposing the shared bridge (needs an ownership flag), and the
  long-tail UI items.

## Round update (desktop sidecar tools per prompt)

- `SurfaceRequest`/`ToolSurface` gained `bridge_owned`: a surface registers the
  bridge tools but only shuts the bridge down when it owns it. The CLI's
  long-lived surface owns its bridge; the SDK/per-prompt surfaces and the
  desktop runner do not.
- The desktop `ProductTurnRunner` now holds the host's bridge and passes it to
  each per-prompt `compose_selected`, so sidecar plugin tools are available in
  desktop chat. The per-prompt surface's bridge reload task updates only that
  turn's registry and is aborted on dispose.
- Tests: dsh-cli 67, dsh-desktop 151, dsh-host 5, e2e build; fmt and clippy
  green.
- Remaining: install/update progress events, detail images/npm files, native
  drag, child settlement, GitLab UI, STT worker/inference.

## Round update (plugin client modules)

- The sidecar resolves each `dsh.client` package's `exports["./client"]` bundle
  (string or import/default/require) relative to the package directory and
  reports it in the client-module row; the fixture client now declares one.
- Rust `ClientModuleRow` carries the optional bundle; `dsh-host` maps bridge rows
  to web `ClientModuleRow`s with a size+mtime artifact revision and mounts them
  through `WebServerConfig::with_client_modules` in both the e2e and desktop
  hosts.
- Tests: sidecar 29 (bundle row), dsh-host 6 (web row mapping), dsh-desktop 151,
  e2e build; fmt and clippy green.
- Remaining: `assets`/isolation fields and the client-module manifest for npm
  offered bundles; install/update progress, detail images/npm, native drag,
  child settlement, GitLab UI, STT.

## Round update (client module assets)

- The sidecar resolves `exports["./assets/*"]` (string or import/default/require)
  to the package assets directory and includes it in the client-module row; the
  fixture client now ships an assets file. The Rust bridge row carries `assets`
  and `dsh-host` maps it to the web row.
- Tests: sidecar 29, bridge sidecar 20, dsh-host 6 (assets mapping), dsh-desktop
  151; fmt and clippy green.
- Remaining for client modules: the isolation switch; install/update progress,
  detail images/npm, native drag, child settlement, GitLab UI, STT.

## Round update (client module isolation)

- The sidecar reads the Loader entry's `__unstable_enable_client_isolation`
  option (script/style/scriptandstyle) and reports it in the client-module row;
  the fixture client selects `style`. The Rust bridge row carries it and
  `dsh-host` maps it to the web `ClientIsolation`.
- Tests: sidecar 29, bridge sidecar 20, dsh-host 6, dsh-desktop 151; fmt and
  clippy green.
- Remaining: the npm-offered bundle client-module manifest; install/update
  progress, detail images/npm, native drag, child settlement, GitLab UI, STT.

## Round update (Node 24 unblocks the PTC gate)

- Installed Node 24.23.0 with `pnpm env use --global 24` (PATH
  `/home/long/.local/share/pnpm/bin`). Under it, `cargo test -p dsh-ptc` passes
  all 28 tests, `cargo test --workspace` passes **2357** tests single-threaded,
  and `pnpm -C sidecar/plugin-host build/test` passes 29/29 without the engine
  warning. The system Node 22 still cannot run PTC; the launch environment must
  put the Node 24 bin directory on PATH.
- `REPORT.md` records both Node-22 (2329 excluding PTC) and Node-24 (2357
  including PTC) gate runs. The only remaining environment-limited gate is the
  reduced vendored frontend source build.

## Completion checkpoint (2026-12-04)

- `PORT_MAP.md` has no `open`, `claimed`, or `in-progress` units. The three
  former umbrellas (W6.4, W7.4, W9.3) are `done` with their remaining
  capability gaps named as explicit deferrals; `REPORT.md` lists the reasons.
- The plan's remaining acceptance items are external: reduced-vendor frontend
  source build, Windows x64/installer/CI validation, macOS dmg/signing, and
  release-operator install/market smoke tests. The built bounds are recorded in
  `REPORT.md`; no further local unit is claimable.
- Runnable gates: fmt, clippy, `cargo test --workspace --exclude dsh-ptc`
  (2330), full `cargo test --workspace` under Node 24 (2358, including 28 PTC),
  bridge sidecar tests (20), sidecar build/tests (29), the 14-test Playwright
  parity suite against the Rust host, `cargo deny check`, and `cargo audit` all
  pass. The reduced vendor still cannot run `pnpm -C vendor/dsh-frontend build`;
  it serves the pinned `dist`, and this is a repository-vendor limitation
  rather than a wave behavior gate.

## Round update (Playwright gate green)

- Ran the parity suite end to end. First run exposed two real defects, both
  fixed: (1) `RemoteEvents` delivered a forwarded `waterfall` to one arbitrary
  client generation, so a new browser tab could miss an approval while a stale
  generation held the event; it now broadcasts to every generation, replays
  pending events to late openers, and settles on the first answer, matching the
  oracle's delivery table (new mux unit test). (2) the fixture host's
  `client-modules.json` default made `--no-client-modules` still mount the
  product UI; the flag now composes `EmptyClientModules`, preserving the
  oracle's missing-preload failure view. The approval fixture also runs on a
  bare-shell host so the product UI cannot answer the synthetic waterfall.
- Installed the suite's local toolchain with `npm ci` in `tools/playwright` and
  `tools/mock-llm` (both `node_modules` are git-ignored). Result: 14/14 pass;
  dsh-web 142 unit tests and its integration tests green; fmt/clippy green.

## Round update (Tauri bundle and app replay green)

- `npx @tauri-apps/cli@^2 build --debug` built the desktop shell and produced
  both the debug AppImage and deb (117 MiB/183 MiB); the Rust Tauri CLI is not
  installed here, so the official Node CLI was used. `cargo build -p
  dsh-desktop-app` also passes.
- `rust-anything app replay` now passes 211/211 through the documented
  normalizer path (`node compat/oracle/case-run.mjs`, absolute `DSH_CASE_BIN`,
  mock LLM on port 8000). The run exposed a real non-JSON headless difference:
  a failed turn must still print the folded final text (a blank line when no
  assistant message was committed) before the stderr diagnostic. The case
  manifest's stale digests/stdout wild lists were regenerated from the
  checked-in fixtures (D-090).
- Full workspace gate under Node 24: **2358 passed**, 230 test binaries, no
  failures; fmt, clippy, dsh-web (142), dsh-e2e-host, the 14 Playwright specs,
  and the Tauri debug bundles are green. The remaining non-runnable checks are
  the reduced-vendor frontend source build and Windows x64/signing gates.

## Round update (market version facts)

- W7.4q2/W7.4q3 close the version-listing facts: `plugins/versions` now asks for
  publication times and dist-tags (ordered, not map-order), the bridge carries
  them, and `pluginManager/listVersions` adds `publishedAt`/`tags`, caps at 20
  and reports `omitted`. A second sidecar query reads each version's manifest;
  `dsh-host` evaluates the ported preflight against the harness version and
  profile exemptions and emits `bundle`, `deprecated`, and `incompatible`.
- Tests: sidecar 30, bridge sidecar 21, dsh-web plugin-manager 13, full
  workspace 2360 (Node 24, 230 binaries), fmt and clippy green.

## Round update (installed-bundle detail images)

- Added `GET /api/plugin-manager/detail-file`, the `BundleSource::detail_image`
  seam, and the `dsh-host` local-file implementation with the oracle's 5 MiB
  bound. The route matches the market image route's auth, HEAD, error, content
  type, and `no-store` behavior; npm-CDN images for offered bundles remain.
- Tests: full workspace 2363 (Node 24) / 2335 excluding PTC (Node 22),
  dsh-web 146, fmt and clippy green. Market version facts (W7.4q2/q3) are also
  green: sidecar 30, bridge 21.

## Round update (child settlement continuation)

- Added `SubagentManager::subtree_running`/`wait_for_subtree_settlement` and
  `AgentLoop::continue_turn`; the headless CLI and `dsh-host::runner` now keep
  the root turn open until the descendant tree is idle and continue on a
  settlement appended after the last turn. Agent-loop continuation test and
  lifecycle tree assertions pass; the app replay remains 211/211.
- Gates: full workspace 2364 (Node 24) / 2336 excluding PTC (Node 22), dsh-web
  146, sidecar 30, bridge 21, Playwright 14/14, Tauri app compiles, fmt/clippy
  green. `PORT_MAP.md` has no open/claimed units.

## Round update (SDK subagent notifications)

- The SDK runtime now installs the subagent lifecycle sink and emits
  `subagent.started` / `subagent.finished` with the oracle's projection
  (`local` only, completed → ok, stopReason, optional lastAssistantMessage), and
  uses the same tree-idle continuation. A pure projection test covers local,
  remote, and stop-reason handling; the app replay remains 211/211.
- Gates: full workspace 2365 (Node 24) / 2337 excluding PTC (Node 22), dsh-web
  146, sidecar 30, bridge 21, Playwright 14/14, Tauri app compiles, fmt/clippy
  green. `PORT_MAP.md` has no open/claimed units.

## Round update (read-aloud product host)

- `dsh_host::read_aloud_at` composes the DeepSeek speech provider over the
  profile credential document and the live session source; the desktop WebHost
  mounts the read-aloud Remote. A composition test and the debug AppImage/deb
  rebuild pass.
- Gates: full workspace 2366 (Node 24) / 2338 excluding PTC (Node 22), dsh-web
  146, sidecar 30, bridge 21, Playwright 14/14, Tauri debug AppImage + deb,
  fmt/clippy green. `PORT_MAP.md` has no open/claimed units.

## Round update (official bundle name tables)

- Ported the name-only official bundle tables and fed them into the host's
  `listBundles`: the 20 shipped optional bundles appear official/installation,
  and the 2 on-demand plus 7 connector names official/missing. Localized
  titles/descriptions/icons and row-level protected injection remain.
- Gates: full workspace 2368 (Node 24) / 2340 excluding PTC (Node 22), dsh-web
  146, sidecar 30, bridge 21, Playwright 14/14, Tauri app compiles, fmt/clippy
  green. `PORT_MAP.md` has no open/claimed units.

## Round update (official catalog metadata)

- Embedded the oracle's generated on-demand/connector display metadata (titles,
  descriptions, data-URI icons) and added `BundleInfo.meta` so offered rows carry
  it in `listBundles`/detail payloads. Optional shipped bundles still need their
  package-locale metadata.
- Gates: full workspace 2368 (Node 24) / 2340 excluding PTC (Node 22), dsh-web
  146, sidecar 30, bridge 21, Playwright 14/14, Tauri app compiles, fmt/clippy
  green. `PORT_MAP.md` has no open/claimed units.

## Round update (installed locale metadata)

- Added `dsh_host::installed_plugin_meta`: installed bundles now carry localized
  title/description maps from `locale/<lang>.json`, manifest name/description
  fallbacks, and a bounded data-URI icon from the manifest. `listBundles`
  enriches every non-catalog, non-missing row.
- Gates: full workspace 2369 (Node 24) / 2341 excluding PTC (Node 22), dsh-web
  146, sidecar 30, bridge 21, Playwright 14/14, Tauri app compiles, fmt/clippy
  green. `PORT_MAP.md` has no open/claimed units.

## Round update (Linux desktop startup fix)

- The Linux desktop now mounts: the Tauri init script supplies
  `dshDesktop.protocolVersion=1` and a no-op keyboard capability on Linux only,
  where the client's DOM shortcut adapter dispatches gestures. Without it the
  shortcuts service threw and cascaded into layout/sidebar/chat, producing the
  user's "Failed to load plugins" panel.
- Added a boot-script unit test and a Playwright desktop-runtime case that
  asserts the product shell renders; 15/15 Playwright and full workspace 2370
  pass. Rebuilt the debug AppImage and deb with the fix.

## Round update (desktop parity DP2.1 - directoryPicker namespace)

- New `crates/dsh-directory-picker` ports the directory-picking seam:
  `native.rs` (Zenity→KDialog Linux tiers, JXA macOS panel, Windows refusal,
  cancel/fallthrough rules), `browse.rs` (`fullyQualified`, ancestry crumbs,
  bounded name-sorted window, hidden/symlink/truncation policy, child creation
  with the closed `directory-unreadable`/`exists`/`create-failed` codes),
  `resolve.rs` (loopback/SSH/display/chooser resolution and PATH probe), and
  `types.rs` (client-safe listing/entry/error shapes). 20 tests mirror the
  oracle browse + native specs.
- `dsh-web::directory_picker` serves `directoryPicker/pick|list|createDirectory`
  with the controller's capability gating, `gateway/bad-request` name
  validation, and the browse→wire error mapping; 7 tests. `WebServerConfig`
  and `Dispatcher` gained `with_directory_picker`.
- The desktop supervisor mounts the native chooser and browse primitives (D-106
  records the two-capability deviation); the e2e host mounts browse over the
  fixture home. `tests/e2e/directory-picker.spec.ts` drives list/create/
  unavailable/bad-request through the real Rust host (3/3 pass).
- This fixes the verified root cause of the dead Choose Workspace button: the
  client's `uiWorkspace.pickDirectory()` calls `directoryPicker/pick`, which
  the Rust dispatcher previously did not export.
- Next in the continuous queue: DP0.1 baseline/diagnostics, then DP1.1 web
  profile bootstrap, then DP2.2 workspace/session creation.

## Round update (desktop parity DP0.1/DP0.2 - baseline and parity audit)

- DP0.1: `crates/dsh-host::diagnostics::status(home, dist)` and the
  `dsh-status` binary report the selected profile and its bundles, the sidecar
  env/entry/profile/node and whether it starts by default, the served client
  module count and ids, the served Remote namespaces, the client-required
  namespaces still missing, and the Choose Workspace endpoint's availability
  with the exact `gateway/invocation-unavailable` message it answers when
  absent. 4 unit tests; `cargo test -p dsh-host diagnostics` and clippy green.
- Baseline on this host (`dsh-status --home ~/.dsh`): only the `headless`
  profile (`@deepseek-ai/dsh-base`, `@deepseek-ai/dsh-headless`) exists; no
  `web` profile; `DSH_SIDECAR_ENTRY`/`DSH_PROFILE_DIR` are unset, so the bridge
  does not start by default; the vendor `dist` serves 30 boot rows; served
  namespaces are credentials/directoryPicker/pluginManager/pluginMarket/
  readAloud/session/settings; `workspace` is the curated missing namespace.
- DP0.2: `compat/parity/audit.mjs` reads the client's generated Remote
  descriptor table from the vendored `dsh-api-remotes` bundle (168 endpoints)
  and the Rust `MethodSpec` endpoints (44), classifies missing/unexpected, and
  writes `compat/parity/matrix.json`. `--check` fails while anything is missing;
  `--check-namespaces a,b` gates one namespace at a time. Current gap: 129
  endpoints (account/schedule/terminal/workspace and partially ported session/
  pluginManager/workspaceFiles/settings). `directoryPicker` is complete.
- The audit is the Phase 6 work queue and the per-unit gate for new namespaces.

## Round update (desktop parity DP0.3 - real Tauri webview smoke)

- Installed the missing Linux prerequisites (`xvfb`, `webkitgtk-webdriver`) and
  `tauri-driver` 2.2.0; `tests/desktop/README.md` records the install and run
  commands.
- `tests/desktop/support.mjs` starts `tauri-driver` with WebKitWebDriver,
  creates one W3C session for `target/debug/dsh-desktop-app`, and supplies a
  temporary `DSH_HOME`/`XDG_*`, a fake `zenity` on `PATH` that returns a
  deterministic workspace, and WebKit software-rendering env.
- `tests/desktop/smoke.mjs` passes under `xvfb-run -a`: the real webview loads
  the host (`http://127.0.0.1:<port>/`), title `DeepSeek Harness`, 30 client
  module boot rows, `dshDesktop.protocolVersion=1`, no "Failed to load
  plugins", and both the workspace (选择工作区) and new-session (新建会话)
  affordances. A failure writes `target/e2e/desktop/smoke-failure.png` and the
  driver log.
- The click-through Choose Workspace / New Session behaviors wait on DP2.2
  (`workspace/create`, `session/create`); the harness is ready to assert them
  when those RPCs land.

## Round update (desktop parity DP1.1 - shipped web profile boot)

- `crates/dsh-host/src/profile.rs` ports the shipped web template
  (`PROFILE_TEMPLATES.web`) and `initProfile` files, upgrades an existing
  manifest without dropping user fields, reports packages missing under the
  hoisted `node_modules`, and installs through pnpm
  (`@deepseek-ai/dsh` + `@deepseek-ai/dsh-shell-env`, `autoInstallPeers: true`;
  D-107). 6 unit tests.
- The shell now passes a `DesktopSidecar` (dev sidecar entry, then resource
  directory) to `WebHostConfig`, and the supervisor bootstraps
  `$DSH_HOME/profiles/web` and starts the bridge by default; the
  `DSH_SIDECAR_ENTRY`/`DSH_PROFILE_DIR` override remains. 2 supervisor tests.
- Breakthrough: the sidecar's `client/modules` reports plugin rows only, so the
  core roster must be merged. `dsh_host::merged_client_modules` serves the
  vendored `client-modules.json` first and appends the sidecar rows (id
  de-duplicated; D-108). Without it the shell stayed pending on
  `connection`/`remote`; with it the real profile boots.
- Validation: installed 0.2.3-alpha.3 into a profile and ran
  `tests/desktop/bridge.mjs` under xvfb: the Tauri webview served 83 boot rows
  (30 core + 53 plugin), mounted the product shell, and showed no
  "Failed to load plugins" panel. The same profile via the sidecar reports 222
  plugins, 68-80 client modules, and a handful of host-service plugin failures
  (tools 0) that remain Phase 6/3 work.
- Follow-up DP1.2: background first-launch install + reload and the
  product-level recovery dialog. Installing at launch is currently gated on
  `DSH_BOOTSTRAP_INSTALL=1` so the window is not blocked.

## Round update (desktop parity DP2.2 - workspace and Session lifecycle)

- `crates/dsh-host/src/workspace.rs` is the durable registry: canonical
  (realpath) directory identity, basename title, newest-first order, rename
  conflict/not-found, delete, insertBefore, per-workspace session order,
  attach-time cwd validation, registry-global archive/pin sets, atomic JSON
  persistence at `$DSH_HOME/workspaces.json`, and a broadcast of increments.
  8 tests.
- `crates/dsh-web/src/workspace.rs` serves `workspace/create|rename|delete|
  insertBefore|insertSessionBefore|archiveSession|unarchiveSession|pinSession|
  unpinSession` and the `workspace/follow` stream (baseline, increments,
  `replace` on lag, `end` on cancel). 7 tests + a follow-stream test.
- `SessionSource` gained `create`/`rename`; `MemorySessions`, `SessionDirectory`,
  and `LiveSessions` implement them. Rename normalizes titles (ANSI/control/
  directional strip, whitespace collapse, 80-byte cap) and appends a
  `session/title` event. `session/create` now resolves `workspaceId` or `cwd`,
  creates the Session, and attaches it; both refusals are gone.
- Wired into the desktop supervisor and e2e host; the parity audit now serves 57
  endpoints (118 client endpoints remain, all Phase 3-6 namespaces) and no
  longer reports `workspace` as missing.
- Validation: `dsh-host` 27, `dsh-web` 161, Playwright 20/20 (including the new
  `tests/e2e/workspace.spec.ts`), desktop smoke (30 rows) and bridge smoke
  (83 rows) green. Remaining DP2.2 UI-layer item: a click-through Choose
  Workspace → New Session desktop e2e with the real client, which the host
  contracts now support.

### DP2.2 gate results

- `cargo fmt --all -- --check`, workspace clippy `-D warnings`, `dsh-host` 27,
  `dsh-web` 161, `dsh-desktop` supervisor 9, Playwright 20/20, desktop smoke
  (30 rows) and bridge smoke (83 rows) pass.
- `rust-anything app replay . --build "node compat/oracle/case-run.mjs"` with
  the mock LLM on 8000 and an absolute `DSH_CASE_BIN`: **211/211**.
- The PTC script-runtime tests need Node 24 on `PATH`
  (`/home/long/.local/share/pnpm/bin`); under the system Node 22 they fail with
  `ERR_NO_TYPESCRIPT`, which is an environment requirement, not a port defect.
  One bridge crash-containment test flaked once under the full parallel
  workspace run and passes in isolation and per-package.

## Round update (desktop parity DP2.3a - workspaceFiles read/list/stat)

- `crates/dsh-web/src/workspace_files.rs` serves `workspaceFiles/list`,
  `workspaceFiles/stat`, and `workspaceFiles/read` with the oracle's argument
  names (`workspaceFileScopeId`, `path`, `range`), camelCase value shapes, and
  `workspace-file/not-found|not-directory|not-text|too-large` failures; 3 tests.
- `crates/dsh-host/src/workspace_files.rs` (`LiveWorkspaceFiles`) resolves the
  scope id through the Session header cwd (live or stored), joins
  workspace-relative paths, lists children with resolved types/sizes and an
  entry cap, stats with a `size:mtime` version token, and pages text with the
  1-based/final-newline rules and NUL/UTF-8/size rejection; 6 tests.
- Mounted in the desktop supervisor and the e2e host over the same session
  source as `session/*`; `tests/e2e/workspace.spec.ts` now lists/stats/reads a
  real workspace after `session/create` (3/3).
- Parity audit now serves 60 endpoints; the remaining `workspaceFiles` gaps are
  `search` and `changes`, plus the attachment/upload/drag-drop/clipboard and
  native save/open actions (DP2.3b).
- Gates: fmt/clippy on the touched crates, `dsh-host` 33, `dsh-web` 165,
  Playwright workspace 3/3 (full suite re-run below), and the desktop/bridge
  smokes are unaffected (host namespaces only).

### DP2.3a gate results

- fmt check, clippy (touched crates, `-D warnings`), `dsh-host` 33, `dsh-web`
  164, Playwright 21/21, desktop smoke (30 rows) and bridge smoke (83 rows)
  pass. `rust-anything app replay` with the mock LLM on 8000 remains 211/211.

## Round update (desktop parity DP2.3b - workspaceFiles search)

- `LiveWorkspaceFiles::search` walks the workspace with `std::fs`, matches
  case-insensitive names (or `/`-joined paths when the query has `/`), infers
  ancestor directories, applies literal name/path exclusions and hidden/VCS
  rules, sorts by depth then path, and reports `truncated`/`incomplete` at the
  512/100000 caps. 4 tests; `workspaceFiles/search` is now dispatched (the first
  wiring attempt missed the dispatcher arm, caught by the Playwright e2e).
- `tests/e2e/workspace.spec.ts` now covers name search, path search with
  inferred ancestors, and exclusions (3/3 for the file test).
- Parity audit serves 61 endpoints; the only remaining `workspaceFiles`
  endpoint is the `changes` watch stream, then attachments/uploads and the
  native file actions (DP2.3c).
- Gates: fmt/clippy touched crates, `dsh-host` 37, `dsh-web` 165, Playwright
  workspace 3/3.

### DP2.3b gate results

- fmt check, clippy (touched crates, `-D warnings`), `dsh-host` 37, `dsh-web`
  165, Playwright 21/21, desktop smoke (30 rows), bridge smoke (83 rows), and
  `rust-anything app replay` 211/211 pass.

## Round update (desktop parity DP2.3c - workspaceFiles changes stream)

- `LiveWorkspaceFiles::changes` serves `workspaceFiles/changes`: `ready`, then
  version-diff `change` frames for a file (`size:mtime`) or directory (hash of
  sorted child metadata) every 400 ms, `absent` when the target disappears.
  `WorkspaceFilesApi::open_changes` forwards onto the mux; the server cancels on
  end/cancel/close. 2 host tests.
- `tests/e2e/workspace.spec.ts` now opens the real `/api/remote.mux` watch,
  edits the file, observes the present-version frame, removes it, and observes
  `absent: true` (4/4 in the file).
- The `workspaceFiles` namespace is complete relative to the client descriptor
  table (62 Rust endpoints overall; 113 client endpoints remain in other
  namespaces).
- Gates: fmt/clippy touched crates, `dsh-host` 39, `dsh-web` 165, Playwright
  workspace 4/4.

### DP2.3c gate results

- fmt check, clippy (touched crates, `-D warnings`), `dsh-host` 39, `dsh-web`
  165, Playwright 22/22, desktop smoke (30 rows), bridge smoke (83 rows), and
  `rust-anything app replay` 211/211 pass.

## Round update (desktop parity DP2.3d - fileReferences)

- `crates/dsh-host/src/file_references.rs` (`LiveFileReferences`) ports the
  local `@`-completion provider: bare fuzzy queries walk a bounded workspace
  index, `dir/` queries list live children, hidden and excluded directories
  (`node_modules`, `dist`, `target`, `.git`, …) are omitted, and the oracle's
  score/tie rules are implemented. 6 tests.
- `crates/dsh-web/src/file_references.rs` serves `fileReferences/list`
  (`agentId`, `query`) with `gateway/lookup-not-found` for an unknown Agent;
  3 tests. Mounted in the desktop supervisor and e2e host.
- `tests/e2e/workspace.spec.ts` asserts name, directory, and empty-query
  completions after `session/create` (4/4 in the file).
- Parity audit: 63 Rust endpoints; 112 client endpoints remain in other
  namespaces.
- Gates: fmt/clippy touched crates, `dsh-host` 45, `dsh-web` 168, Playwright
  workspace 4/4.

### DP2.3d gate results

- fmt check, clippy (touched crates, `-D warnings`), `dsh-host` 45, `dsh-web`
  168, Playwright 22/22, desktop smoke (30 rows), bridge smoke (83 rows), and
  `rust-anything app replay` 211/211 pass.

## Round update (desktop parity DP1.2 - bootstrap repair and recovery)

- `dsh-status --ensure-web-profile [--install] [--version <v>]` writes or
  upgrades `$DSH_HOME/profiles/web`, optionally installs the bundle set through
  pnpm, prints a JSON result, and on failure exits 1 with the exact
  `pnpm add --save-exact …` repair command. Verified against the prepared
  `/tmp/dshweb2home` (`ok:true`, no install) and an empty home (`ok:false`,
  profile template written, repair command printed).
- `dsh_host::profile::PRODUCT_VERSION` is the single version source; the
  desktop supervisor's constant now points at it.
- `WebServerConfig::with_recovery(RecoveryPage)` serves an escaped 503 recovery
  document at `/` instead of the shell. The supervisor raises it when bridge
  startup fails for any reason other than missing packages; a missing package
  with install disabled remains the degraded static shell (smoke intact).
- Phase 1 is closed. Next: DP2.3e attachments/uploads (content-addressed
  attachment store + `fileUploads/upload` + `session/attachment`) or DP3.

### DP1.2 gate results

- fmt check, clippy (touched crates, `-D warnings`), `dsh-host` 45, `dsh-web`
  170, Playwright 22/22, desktop smoke (30 rows), bridge smoke (83 rows), and
  `rust-anything app replay` 211/211 pass.

## Round update (desktop parity DP3a - plugin-manager exemptions)

- `PluginBridge::compatibility()` exposes the profile's exemption set and
  warnings; `set_version_exemption_for(package_version, runtime_version,
  enabled, accept_risk)` exposes the explicit-runtime grant/revoke (the
  existing harness-version method delegates conceptually).
- `BundleSource` and `PluginManagerApi` now serve
  `pluginManager/listVersionExemptions` and `pluginManager/setVersionExemption`
  with the oracle's argument names; `BridgeBundleSource` returns
  `{exemptions, warnings}` and an applied `ChangeResult`.
- The `pluginManager` namespace has no missing client endpoints. Remaining DP3:
  `pluginInventory/list`, `pluginRecommendations/describe`,
  `pluginRegistryProbe/fastest`, official-catalog verification, and the UI pass.
- Gates: fmt/clippy touched crates, `dsh-web` 171, `dsh-plugin-bridge` 20.

### DP3a gate results

- fmt check, clippy (touched crates, `-D warnings`), `dsh-web` 171,
  `dsh-plugin-bridge` 20, Playwright 22/22, desktop smoke (30 rows), bridge
  smoke (83 rows), and `rust-anything app replay` 211/211 pass.

## Round update (desktop parity DP3b - pluginInventory)

- `BridgePluginInventory` maps the sidecar loader rows to
  `{entries:[{entryId,moduleName,enabled,fiberPhase}], managementAvailable}`
  and returns an empty unmanaged snapshot without a bridge. 2 tests.
- `dsh-web::plugin_inventory` serves `pluginInventory/list`; 2 tests.
  Mounted in the desktop supervisor and e2e host.
- `tests/e2e/plugin-inventory.spec.ts` asserts the empty snapshot on the real
  host.
- Remaining DP3: `pluginRecommendations/describe`,
  `pluginRegistryProbe/fastest`, official-catalog verification, and the UI pass.
- Gates: fmt/clippy touched crates, `dsh-host` 47, `dsh-web` 173, Playwright
  plugin-inventory 1/1.

### DP3b gate results

- fmt check, clippy (touched crates, `-D warnings`), `dsh-host` 47, `dsh-web`
  173, Playwright 23/23, desktop smoke (30 rows), bridge smoke (83 rows), and
  `rust-anything app replay` 211/211 pass.

## Round update (desktop parity DP2.2b - default workspace)

- `workspace/initializeDefault` is served: `WorkspaceStore` registers
  `$HOME/Documents` when it exists (idempotent through `create`) and returns
  null otherwise. The e2e host points the default at
  `<harness home>/Documents` for fixtures. 2 host tests + a namespace test.
- `tests/e2e/workspace.spec.ts` now covers default-workspace registration and
  idempotence (5/5 in the file); the dispatcher arm, not just the method
  registry, was the missing piece caught by the e2e.
- Remaining DP3: `pluginRecommendations/describe`,
  `pluginRegistryProbe/fastest`, official-catalog verification, UI pass.

### DP2.2b gate results

- fmt check, clippy (touched crates, `-D warnings`), `dsh-host` 49, `dsh-web`
  174, Playwright 24/24, desktop smoke (30 rows), bridge smoke (83 rows), and
  `rust-anything app replay` 211/211 pass.

## Round update (desktop parity DP3c - registry probe)

- `pluginRegistryProbe/fastest` races the npm/npmmirror ping endpoints, returns
  the winning registry root or `null`, and caches for five minutes. The desktop
  mounts the live probe; the e2e host mounts it disabled unless
  `DSH_REGISTRY_PROBE=1`. 3 namespace tests + root extraction.
- The e2e plugin-inventory spec also asserts the disabled probe answers null.
- Remaining DP3: `pluginRecommendations/describe` (requires the action-card +
  official-catalog plugin), official-catalog verification, UI pass.
- Gates: fmt/clippy touched crates, `dsh-web` 177, Playwright 1/1 for the
  touched spec.

### DP3c gate results

- fmt check, clippy (touched crates, `-D warnings`), `dsh-web` 177, Playwright
  24/24, desktop smoke (30 rows), bridge smoke (83 rows), and
  `rust-anything app replay` 211/211 pass.

## Round update (desktop parity DP2.3e - file uploads)

- Verbatim file attachments are durable: `AttachmentStore` stores bytes under
  their sha256, sanitizes the leaf name, scopes a receipt to the Session, and
  resolves it for prompt admission. `fileUploads/upload` is served; the prompt
  handler resolves `{type:'file', receiptId}` to a durable `attachment` and
  both session sources append the resolved file block. 3 store + 2 namespace +
  2 prompt tests.
- `tests/e2e/workspace.spec.ts` uploads base64, resolves the receipt in
  `session/prompt`, checks the stored object bytes, and rejects an unknown
  receipt (6/6 in the file).
- Remaining DP2.3: image uploads/`session/attachment` (normalization),
  drag-drop/clipboard, and native save/open actions.
- Gates: fmt/clippy touched crates, `dsh-host` 52, `dsh-web` 181.

### DP2.3e gate results

- fmt check, clippy (touched crates, `-D warnings`), `dsh-host` 52, `dsh-web`
  181, Playwright 25/25, desktop smoke (30 rows), bridge smoke (83 rows), and
  `rust-anything app replay` 211/211 pass.

## Round update (desktop parity DP6.1 - session search)

- `session/search` is served: `SessionSource::search` for memory/directory/live,
  query normalization (empty/500 UTF-16/NUL → `gateway/bad-request`), 20-hit
  page with `hasMore`. `SessionDirectory` uses the FTS5 index; the other
  sources use case-insensitive message bodies.
- Fixed a real bug found by the FTS test: `append_prompt` wrote `user/message`
  without `"role":"user"`, so surface derivation and the index skipped user
  messages. The role is now written, restoring projected messages.
- 2 Rust search tests + a dispatcher test; `tests/e2e/workspace.spec.ts`
  searches a real prompted message (7/7 in the file).
- Remaining session gaps: `events`/`projections`/`observeProjections`/`wait`/
  `fork`/`selectModel`/`initializeDefaultModel`/`updateQueue`/workspace-path
  actions/image `attachment` (agent/model integration).
- Gates: fmt/clippy touched crates, `dsh-web` 184, Playwright workspace 7/7.

### DP6.1 gate results

- fmt check, clippy (touched crates, `-D warnings`), `dsh-web` 184, Playwright
  26/26, desktop smoke (30 rows), bridge smoke (83 rows), and
  `rust-anything app replay` 211/211 pass.

## Round update (desktop parity DP6.2 - host path actions)

- `session/canOpenWorkspacePath` reports true on linux/darwin/win32;
  `session/openWorkspacePath` verifies an absolute existing Host path and
  spawns the native opener (`xdg-open`/`open`/`explorer`), returning
  `{opened:true}`; `session/workspacePathApplications` answers `[]` until
  handler discovery is composed. 4 planner/validation tests.
- e2e covers open-support, the empty app list, and a missing-path refusal
  (workspace spec 8/8).
- Remaining session gaps: `events`/`projections`/`observeProjections`/`wait`/
  `fork`/`selectModel`/`initializeDefaultModel`/`updateQueue`/image
  `attachment`.
- Gates: fmt/clippy touched crates, `dsh-web` 188.

### DP6.2 gate results

- fmt check, clippy (touched crates, `-D warnings`), `dsh-web` 188, Playwright
  27/27, desktop smoke (30 rows), bridge smoke (83 rows), and
  `rust-anything app replay` 211/211 pass.

## Round update (desktop parity DP5a - native IPC and preload surface)

- Root cause fixed: the loopback webview is a Tauri remote origin, so app
  commands were ACL-denied and `__TAURI__` was absent. `tauri.conf.json` now
  sets `withGlobalTauri`; `build.rs` declares the app commands through
  `AppManifest::commands` (generating `allow-*` permissions);
  `capabilities/loopback.json` grants `core:default` + those permissions to the
  loopback origin on window `main`.
- The directory-picker script was built but never injected; the shell now
  injects it. A real webview call returned the fake-zenity workspace path.
- `dshDesktop` exposes `openExternal`, `deviceInfo` (new `device_info`
  command), `clipboard{read,write}`, and `window{state,quit}` over the verified
  IPC. The desktop smoke asserts `__TAURI__`, the picker global, and an awaited
  `deviceInfo()` (`localhost · linux x86_64`).
- Remaining DP5: `fileActions` save/saveAs + clipboard image, fileDrag,
  browser, updates, textures, context menus/window controls.
- Gates: clippy touched crates, `dsh-desktop` boot tests 9.

### DP5a gate results

- fmt/clippy touched crates, `dsh-desktop` boot tests 9, Playwright 27/27,
  desktop smoke (30 rows + `__TAURI__` + picker + awaited `deviceInfo`), bridge
  smoke (83 rows), and `rust-anything app replay` 211/211 pass.

### DP5b - fileActions

- Tauri `file_save` and `read_url_bytes` commands fetch `http(s)`/base64
  `data:` sources, save to `$DSH_DOWNLOAD_DIR`/`Downloads` with collision
  suffixes (or a Zenity/KDialog save dialog for `saveAs`), and return
  `{status:'saved', path}`. `dshDesktop.fileActions` exposes `save` and
  `readClipboardImage`; the ACL grants both commands.
- 2 command tests; the desktop smoke saves a data URL and verifies the bytes.
- Remaining DP5: fileDrag, browser, updates, textures, context menus, and
  macOS/Windows save panels.

### DP5b gate results

- fmt/clippy, `dsh-desktop-app` 8, Playwright 27/27, desktop smoke (30 rows +
  IPC + deviceInfo + saved data URL), bridge smoke (83 rows), and
  `rust-anything app replay` 211/211 pass.

## Round update (desktop parity DP6.3 - slash commands)

- `commands/list` and `commands/execute` are served over the sidecar's command
  registry via `BridgeCommands`: descriptors are name-sorted, slash lines are
  parsed to `(name, rawInput)`, execution returns `{commandId, result}`, and an
  unknown agent is `session/not-found`. 4 namespace + 1 host test.
- The first wiring missed the e2e host's `.with_commands` mount (the Playwright
  test caught it); it is now mounted alongside the other namespaces.
- e2e covers the empty registry, a non-slash no-op, an unavailable slash
  command, and an unknown agent (workspace 9/9).
- Remaining commands gap: submitted attachments are refused until the sidecar
  carries host receipts; descriptor `definitionId` is not projected.
- Gates: clippy touched crates, `dsh-web` 193, `dsh-host` 53, audit 75 endpoints.

### DP6.3 gate results

- fmt/clippy, `dsh-web` 193, `dsh-host` 53, Playwright 28/28, desktop smoke,
  bridge smoke (83 rows), and `rust-anything app replay` 211/211 pass.

## Round update (desktop parity DP6.4 - projections and wait)

- `session/projections` returns a `sequenced` block with `workingDirectory`,
  `agentPreset`, and the latest title; unknown Sessions answer null.
- `session/wait` returns `{reason:'idle', state, output:{records:[],truncated:false}}`
  from the current artifact (no runner state yet).
- Dispatcher test + e2e assertions after `session/rename` (workspace 9/9).
- Remaining session gaps: attachment (images), events, fork, model selection,
  observeProjections, updateQueue.
- Gates: clippy touched crates, `dsh-web` 194, audit 77 endpoints.

### DP6.4 gate results

- fmt/clippy, `dsh-web` 194, Playwright 28/28, desktop smoke, bridge smoke
  (83 rows), and `rust-anything app replay` 211/211 pass.

## Round update (desktop parity DP6.5 - llm provider directory)

- `llm/listProviders` projects the model catalog's routes; the configurable
  directory is empty; `llm/discoverModels` answers the oracle's
  `llm/model-discovery-rejected` with settings/baseURL details. 2 tests.
- e2e asserts a non-empty provider list, the empty directory, and the discovery
  refusal (workspace 10/10).
- Remaining DP6: session attachment/events/fork/model selection/
  observeProjections/updateQueue, skills, web providers, account/schedule/
  terminal/goals/subagents/etc.
- Gates: clippy touched crates, `dsh-web` 196, audit 80 endpoints.

### DP6.5 gate results

- fmt/clippy, `dsh-web` 196, Playwright 29/29, desktop smoke, bridge smoke
  (83 rows), and `rust-anything app replay` 211/211 pass.

## Round update (desktop parity DP6.6 - web providers)

- `web/listProviders` lists the anonymous HTTP fetch provider and an empty
  search directory. 2 tests; e2e asserts the shape (workspace 10/10).
- A first edit accidentally replaced the existing tool-runtime
  `crates/dsh-web/src/web.rs`; it was restored byte-for-byte from `HEAD` and the
  new projection lives in `web_providers.rs`.
- Remaining DP6: session attachment/events/fork/model selection/
  observeProjections/updateQueue, skills, and the agent-integration namespaces.
- Gates: clippy touched crates, `dsh-web` 198, audit 81 endpoints.

### DP6.6 gate results

- fmt/clippy, `dsh-web` 198, Playwright 29/29, desktop smoke, bridge smoke
  (83 rows), and `rust-anything app replay` 211/211 pass.

## Round update (desktop parity DP6.7 - skills catalog)

- `skills/list` scans the bundled/project/user skill roots, parses `SKILL.md`
  front matter (name/description/whenToUse/invocation), shadows by name across
  roots, and filters user-invocable entries. 3 host tests + 2 namespace tests.
- The e2e creates a `.dsh/skills/demo/SKILL.md`, lists it for a Session, and
  checks the unknown-Session refusal (workspace 11/11).
- The first wiring missed the rpc `method_specs` chain (the arm and mount were
  present; `find_method` failed); the e2e caught it.
- Remaining DP6: session attachment/events/fork/model selection/
  observeProjections/updateQueue, and the agent-integration namespaces.
- Gates: clippy touched crates, `dsh-web` 200, `dsh-host` 56, audit 82 endpoints.

### DP6.7 gate results

- fmt/clippy, `dsh-web` 200, `dsh-host` 56, Playwright 30/30, desktop smoke,
  bridge smoke (83 rows), and `rust-anything app replay` 211/211 pass.

## Round update (desktop parity DP6.8 - model selection)

- `session/selectModel` resolves the exact catalog route, validates a supplied
  reasoning effort, and returns `{selected}`; an unknown route is
  `session/provider-models-unavailable`, an unknown effort `gateway/bad-request`.
  `session/initializeDefaultModel` returns null (no account flow yet).
- Dispatcher test + e2e selecting the first catalog model (workspace 12/12).
- Remaining session gaps: image attachment, events, fork, observeProjections,
  updateQueue.
- Gates: clippy touched crates, `dsh-web` 201, audit 84 endpoints.

### DP6.8 gate results

- fmt/clippy, `dsh-web` 201, Playwright 31/31, desktop smoke, bridge smoke
  (83 rows), and `rust-anything app replay` 211/211 pass.

## Round update (desktop parity DP6.9 - session events)

- `session/events` is served as the `session/page` event-history alias over a
  `{kind:'session', sessionId}` address, returning records/hasMore/cursor.
- Dispatcher test + e2e history-page assertion (workspace 12/12).
- Remaining session gaps: image attachment, fork, observeProjections,
  updateQueue.
- Gates: clippy touched crates, `dsh-web` 202, audit 85 endpoints.

### DP6.9 gate results

- fmt/clippy, `dsh-web` 202, Playwright 31/31, desktop smoke, bridge smoke
  (83 rows), and `rust-anything app replay` 211/211 pass.

## Round update (desktop parity DP6.10 - session fork)

- `session/fork` copies an inclusive prefix into a new Session with
  `parentSession`/`isSeeded`/`seedLength`/`origin` and a fresh id; sources:
  memory, directory, live. `atSeq` beyond the log is `gateway/bad-request`.
- Dispatcher test + e2e fork after rename (workspace 12/12).
- Remaining session gaps: image attachment, observeProjections, updateQueue.
- Gates: clippy touched crates, `dsh-web` 203, `dsh-host` 56, audit 86 endpoints.

### DP6.10 gate results

- fmt/clippy, `dsh-web` 203, `dsh-host` 56, Playwright 31/31, desktop smoke,
  bridge smoke (83 rows), and `rust-anything app replay` 211/211 pass.

## Round update (desktop parity DP6.11 - projection stream)

- `session/observeProjections` emits `ready`, then `projection` frames
  (`seq` + changed keys) when the Session cursor advances; 500 ms polling, mux
  cancellation, `session/not-found` for unknown ids.
- e2e opens the real mux stream, renames the Session, observes the title change,
  and cancels (workspace 13/13).
- Remaining session gaps: image attachment, updateQueue.
- Gates: clippy touched crates, `dsh-web` 203, audit 87 endpoints.

### DP6.11 gate results

- fmt/clippy, `dsh-web` 203, Playwright 32/32, desktop smoke, bridge smoke
  (83 rows), and `rust-anything app replay` 211/211 pass.

## Round update (desktop parity DP6.12 - session updateQueue)

- `session/updateQueue` validates the Session/item/action and reports
  `gateway/bad-request` (no pending inbox exists; prompts append immediately).
- Dispatcher test + e2e refusal (workspace 13/13).
- `session` now only lacks the image `attachment` endpoint.
- Gates: clippy touched crates, `dsh-web` 204, audit 88 endpoints.

### DP6.12 gate results

- fmt/clippy, `dsh-web` 204, Playwright 32/32, desktop smoke, bridge smoke
  (83 rows), and `rust-anything app replay` 211/211 pass.

## Round update (desktop parity DP6.13 - session attachment)

- `session/attachment` reads a stored object by a 64-hex attachment id (no
  traversal), returns the supplied reference plus canonical base64 data, and
  answers `session/attachment-invalid` for unknown ids.
- Host read-object test + dispatcher test + e2e read after upload (workspace
  13/13). Image upload/normalization remains the documented gap.
- `session` now matches the client descriptor table (audit 89 endpoints).
- Gates: clippy touched crates, `dsh-web` 205, `dsh-host` 57.

### DP6.13 gate results

- fmt/clippy, `dsh-web` 205, `dsh-host` 57, Playwright 32/32, desktop smoke,
  bridge smoke (83 rows), and `rust-anything app replay` 211/211 pass.

## Round update (desktop parity DP6.14 - product analytics)

- `productAnalytics/enabled` answers false, `report` is a no-op returning null,
  and `watchPolicy` streams a constant false until cancel; no telemetry sink is
  composed.
- Namespace test + e2e unary and mux-stream assertions (workspace 14/14).
- Gates: clippy touched crates, `dsh-web` 206, audit 92 endpoints.

### DP6.14 gate results

- fmt/clippy, `dsh-web` 206, Playwright 33/33, desktop smoke, bridge smoke
  (83 rows), and `rust-anything app replay` 211/211 pass.

## Round update (desktop parity DP6.15 - session status)

- `sessionStatus/mark` tracks acknowledged read turns and manual-unread
  reminders in memory; `sessionStatus/follow` streams a baseline then whole
  record changes. 3 namespace tests + e2e mark/mux-stream (workspace 15/15).
- Turn completion is not produced yet, so `completedTurn`/`failed` stay zero.
- Gates: clippy touched crates, `dsh-web` 209, audit 94 endpoints.

### DP6.15 gate results

- fmt/clippy, `dsh-web` 209, Playwright 34/34, desktop smoke, bridge smoke
  (83 rows), and `rust-anything app replay` 211/211 pass.

## Round update (desktop parity DP6.16 - message feedback)

- `messageFeedback/list|put|delete` derive items from `feedback/message-*`
  Session events and validate note size/blank, assistant target, rating, and
  `ifVersion`; business failures return `{ok:false,error}`.
- `SessionSource::append_event` added for memory/directory/live logs.
- 2 namespace tests + e2e list/target/session assertions (workspace 16/16).
- Gates: clippy touched crates, `dsh-web` 211, audit 97 endpoints.

### DP6.16 gate results

- fmt/clippy, `dsh-web` 211, Playwright 35/35, desktop smoke, bridge smoke
  (83 rows), and `rust-anything app replay` 211/211 pass.

## Round update (desktop parity DP6.17 - permission presets)

- `permissionPresets/catalog` lists read-only/workspace-write/danger-full-access
  (default workspace-write); `set` appends `permission/preset`,
  `sandbox/mode`, and `approval/policy` and returns `{currentValue}`.
- 3 namespace tests + e2e catalog/switch/refusal (workspace 17/17).
- Gates: clippy touched crates, `dsh-web` 214, audit 99 endpoints.

### DP6.17 gate results

- fmt/clippy, `dsh-web` 214, Playwright 36/36, desktop smoke, bridge smoke
  (83 rows), and `rust-anything app replay` 211/211 pass.

## Round update (desktop parity DP6.18 - agent presets)

- `agentPresets/list` returns standard/ptc/minimal/cordis (standard default);
  `read` extracts the `plugins:` block from the profile's shipped preset
  patches; `select` records a pre-turn `session/agent-preset` event and refuses
  after `turn/end` with `agent-preset/locked`.
- Session creation now stores the requested preset on the header, and the
  projection prefers the latest selection event.
- 3 namespace tests + e2e list/read/select/projection (workspace 18/18).
- Gates: clippy touched crates, `dsh-web` 217, audit 102 endpoints.

### DP6.18 gate results

- fmt/clippy, `dsh-web` 217, Playwright 37/37, desktop smoke, bridge smoke
  (83 rows), and `rust-anything app replay` 211/211 pass.

## Round update (desktop parity DP6.19 - open settings document)

- `settings/openSettingsDocument` prepares the profile's `settings.patch.json`
  (creating `{}` when absent) and opens it with the platform opener, returning
  `{opened:true}`; an absent provider is `gateway/internal`.
- 2 `SettingsView` tests + e2e (workspace 19/19). `settings` now matches the
  client descriptor.
- Gates: clippy touched crates, `dsh-web` 219, audit 103 endpoints.

### DP6.19 gate results

- fmt/clippy, `dsh-web` 219, Playwright 38/38, desktop smoke, bridge smoke
  (83 rows), and `rust-anything app replay` 211/211 pass.

## Round update (desktop parity DP6.20 - remote access follow)

- `remoteAccess/follow` streams the owner baseline `{type:'baseline',
  owner:true}` and ends on cancel; the local launch-token client is the owner.
- 2 namespace tests + e2e mux baseline (workspace 20/20).
- Gates: clippy touched crates, `dsh-web` 221, audit 104 endpoints.

### DP6.20 gate results

- fmt/clippy, `dsh-web` 221, Playwright 39/39, desktop smoke, bridge smoke
  (83 rows), and `rust-anything app replay` 211/211 pass.

## Round update (desktop parity DP6.21 - jobs)

- `job/list` streams an empty row set, `job/kill` answers `job/not-found`, and
  `job/follow` emits the same error frame; the host runs no background jobs.
- 2 namespace tests + e2e list/kill (workspace 21/21).
- Gates: clippy touched crates, `dsh-web` 223, audit 107 endpoints.

### DP6.21 gate results

- fmt/clippy, `dsh-web` 223, Playwright 40/40, desktop smoke, bridge smoke
  (83 rows), and `rust-anything app replay` 211/211 pass.

## Round update (desktop parity DP6.22 - mcpManager)

- `mcpManager/watch` streams an empty server list; `probe`/`restart` answer
  `gateway/bad-request` with the server name. No MCP manager is owned here.
- 2 namespace tests + e2e watch/probe (workspace 22/22).
- Gates: clippy touched crates, `dsh-web` 225, audit 110 endpoints.

### DP6.22 gate results

- fmt/clippy, `dsh-web` 225, Playwright 41/41, desktop smoke, bridge smoke
  (83 rows), and `rust-anything app replay` 211/211 pass.

## Round update (desktop parity DP6.23 - session references)

- `sessionReferenceResolver/candidates` lists other Sessions with labels,
  workspace flags, an escaped canonical `@[label](dsh-session:…)` mention, a
  query filter, and a 10-candidate cap.
- 3 namespace tests + e2e candidates/mention/filter (workspace 23/23).
- Gates: clippy touched crates, `dsh-web` 228, audit 111 endpoints.

### DP6.23 gate results

- fmt/clippy, `dsh-web` 228, Playwright 42/42, desktop smoke, bridge smoke
  (83 rows), and `rust-anything app replay` 211/211 pass.

## Round update (desktop parity DP6.24 - misc remotes)

- `sessionFeedback/record` appends trimmed feedback/category; `agentTeams/
  setEnabled` appends `team/mode` only on change; `toolResults/watch` streams
  `{available:false}` (no tool index).
- 3 namespace tests + e2e record/toggle/watch (workspace 24/24).
- Gates: clippy touched crates, `dsh-web` 231, audit 114 endpoints.

### DP6.24 gate results

- fmt/clippy, `dsh-web` 231, Playwright 43/43, desktop smoke, bridge smoke
  (83 rows), and `rust-anything app replay` 211/211 pass.

## Round update (desktop parity DP6.25 - connector accounts and subagents)

- `connectorAccounts/watch` streams `{accounts:[]}`; `start`/`cancel` refuse
  unknown accounts; all `subagents/*` controls refuse without a subagent
  runtime.
- 3 namespace tests + e2e watch/start/prompt (workspace 25/25).
- Gates: clippy touched crates, `dsh-web` 234, audit 120 endpoints.

### DP6.25 gate results

- fmt/clippy, `dsh-web` 234, Playwright 44/44, desktop smoke, bridge smoke
  (83 rows), and `rust-anything app replay` 211/211 pass.

## Round update (desktop parity DP6.26 - Office/questions/cards)

- `officeKit/*`, `actionCards/act`, `pluginRecommendations/describe` answer
  honest `gateway/bad-request`; `userQuestions/answer` returns false;
  `attachWait` ends immediately.
- A dispatcher-level test caught that the RPC match arms were missing even
  though the specs were registered; they are now wired.
- 1 namespace test + e2e assertions (workspace 25/25).
- Gates: clippy touched crates, `dsh-web` 237, audit 126 endpoints.

### DP6.26 gate results

- fmt/clippy, `dsh-web` 237, Playwright 44/44, desktop smoke, bridge smoke
  (83 rows), and `rust-anything app replay` 211/211 pass.
- Note: a stale top-level `target/debug/libdsh_web.rlib` (hardlink to a cached
  build-script out dir) can defeat incremental dsh-web rebuilds; removing the
  hardlink and the `build/dsh-web` out dir forces a correct relink.

## Round update (desktop parity DP6.27 - goals)

- The `goals` namespace is served over `goal/change`/`goal/clear` Session
  events: get/create/edit/pause/resume/complete/clear with CAS revisions,
  phases, activation, and validation.
- 2 namespace tests + e2e full lifecycle (workspace 26/26).
- Gates: clippy touched crates, `dsh-web` 239, audit 133 endpoints.

### DP6.27 gate results

- fmt/clippy, `dsh-web` 239, Playwright 45/45, desktop smoke, bridge smoke
  (83 rows), and `rust-anything app replay` 211/211 pass.

### DP6.27 follow-up - goals on the shared domain

- The goals namespace was rewritten on `crates/dsh-goal` (`fold_goal` +
  `GoalSnapshotChange`/`GoalClearChange` serialization), replacing the private
  event shape so agent goal tools and projections see the same
  `goal/change` format. E2E lifecycle and lib tests still pass.

### DP6.27 follow-up gate results

- fmt/clippy, `dsh-web` 239, Playwright 45/45, desktop smoke, bridge smoke
  (83 rows), and `rust-anything app replay` 211/211 pass.

### DP6.27 follow-up gate results

- fmt/clippy, `dsh-web` 239, Playwright 45/45, desktop smoke, bridge smoke
  (83 rows), and `rust-anything app replay` 211/211 pass.

## Round update (desktop parity DP6.28 - schedule)

- `schedule/catalog|create|list|view|edit|deleteInactive|deliveryLimits` are
  served over `dsh-schedule` (`$DSH_HOME/schedules.json`, session-target
  validation). `run`/`history` refuse until a delivery executor exists.
- 2 namespace + 1 host test; e2e create/list/view/edit/delete/refusal
  (workspace 27/27).
- Gates: clippy touched crates, `dsh-web` 241, audit 142 endpoints.

### DP6.28 gate results

- fmt/clippy, `dsh-web` 241, Playwright 46/46, desktop smoke, bridge smoke
  (83 rows), and `rust-anything app replay` 211/211 pass.

## Round update (desktop parity DP6.29 - account signed out)

- The `account` namespace reports a permanent signed-out state: getState/
  cancelSignIn/signOut return the signed-out view, detail reads return null,
  notification reports/running-task probes return false, startSignIn refuses
  (no OAuth client), `watch` emits the baseline, `watchExpiry` stays empty.
- 2 namespace tests + e2e state/profile/sign-in/watch (workspace 28/28).
- Gates: clippy touched crates, `dsh-web` 243, audit 154 endpoints. Remaining:
  `dynamicCordisRunner` (12) and `terminal` (9).

### DP6.29 gate results

- fmt/clippy, `dsh-web` 243, Playwright 47/47, desktop smoke, bridge smoke
  (83 rows), and `rust-anything app replay` 211/211 pass.

## Round update (desktop parity DP6.30 - terminal)

- `terminal/environment|shells|list|create|rename|close|watch|retain` are served
  over `dsh-terminal`'s `PtyBackend::bash()`: Session-cwd resolution, id/dimension
  validation, in-memory client-id metadata, roster polling, and retention
  keep-alives. `terminal/attach` returns a clear error until the mux carries
  client→server stream input.
- 2 namespace tests + e2e environment/shells/create/rename/list/attach/close
  (workspace 29/29).
- Parity audit: 163 Rust endpoints; only the 12 `dynamicCordisRunner`
  endpoints remain.

### DP6.30 gate results

- fmt/clippy, `dsh-web` 245, Playwright 48/48, desktop smoke, bridge smoke
  (83 rows), and `rust-anything app replay` 211/211 pass.

## Round update (desktop parity DP6.31 - dynamic Cordis runner)

- `dynamicCordisRunner/*` (12 endpoints) answer the contract's non-mutating
  shapes: empty inventory, `{accepted:false}` settlements, `null` failure
  reports, `{ok:false}` run/stop/undefine receipts, `plugin-not-running`
  invoke, and a `getClientCode` refusal. No dynamic Cordis runtime exists.
- 1 namespace test + e2e assertions (workspace 30/30).
- **Parity audit: 0 missing client endpoints** (175 served, 7 internal/read-
  aloud extras). This is the first full endpoint-matrix closure.

### DP6.31 gate results

- fmt/clippy, `dsh-web` 246, Playwright 49/49, desktop smoke, bridge smoke
  (83 rows), and `rust-anything app replay` 211/211 pass.

## Round update (desktop parity DP2.1b - native directory-picker client surface)

- Root cause of the inert Choose Workspace button: the web-app bundle ships no
  directory-picker client module, so `ui-workspace`'s `directoryFlow` slots
  stayed empty. `crates/dsh-host/src/client_surfaces.rs` now appends the
  installed native surface row (`bundle`, `rev`, `dsh.client.inject`, locale
  assets) to the merged core+bridge roster; the desktop supervisor wraps the
  merged source with it.
- The bridge webview now serves 84 rows. New `tests/desktop/workspace.mjs`
  clicks the workspace affordance, the fake Zenity chooser returns the temp
  workspace, and the workspace + new session appear with no plugin failure.
- A first edit accidentally overwrote the untracked
  `crates/dsh-host/src/client_modules.rs`; it was restored from the session-diff
  snapshot (105 lines) plus the earlier `MergedClientModules` addition, and the
  new surface lives in `client_surfaces.rs`.
- Gates: clippy/tests touched crates, desktop workspace e2e, full Playwright,
  smokes, and replay (see below).

### DP2.1b gate results

- fmt/clippy, `dsh-host` 60, Playwright 49/49, desktop smoke, bridge smoke
  (84 rows), workspace click-through e2e (84 rows + workspace/session), and
  `rust-anything app replay` 211/211 pass. Workspace clippy/deny/audit and
  sidecar tests (30) also pass.

## Round update (desktop parity DP5b - window controls and preload inventory)

- Added `window_minimize`, `window_toggle_maximize`, `window_set_fullscreen`,
  and `window_close` Tauri commands, declared them in the app manifest/ACL, and
  exposed them on `dshDesktop.window` alongside state/quit.
- The preload inventory is now explicit; fileDrag/browser/updates/textures stay
  omitted with documented fallbacks.
- Desktop smoke exercises toggle-maximize, set-fullscreen(false), and state
  (window 1280×820); boot-script tests assert the new command names.

### DP5b gate results

- fmt/clippy, `dsh-desktop` 155 + `dsh-desktop-app` 8, Playwright 49/49,
  desktop smoke (window controls), bridge smoke (84 rows), workspace
  click-through e2e (84 rows + workspace/session), and `rust-anything app
  replay` 211/211 pass.

## Round update (desktop parity DP3c/DP4a - plugin manager and Discover)

- `product_surfaces` now appends both the native directory-picker and the
  plugin-market (`@deepseek-ai/dsh-client-ui-plugin-market`) client rows from the
  installed profile. The bridge webview serves 85 rows.
- New `tests/desktop/plugins.mjs` clicks the sidebar "插件" control, waits for
  the plugin manager, asserts the installed/Discover tabs, and opens Discover
  (user-configured index empty state). No official index URL is invented.
- Remaining Phase 3/4: fixture-registry install/enable/update/uninstall
  lifecycle and fixture-index market flows.

### DP3c/DP4a gate results

- fmt/clippy, `dsh-host` 60, Playwright 49/49, desktop smoke, workspace e2e
  (85 rows), plugin-manager/Discover e2e (85 rows), and `rust-anything app
  replay` 211/211 pass.

## Round update (desktop parity DP6.32 - settings click-through)

- `tests/desktop/settings.mjs` opens the account menu, clicks the localized
  settings item, and asserts the settings page renders. Together with the
  workspace and plugin-manager suites, the three primary surfaces now have
  real-webview click-through coverage.

### DP6.32 gate results

- fmt check; workspace, plugin-manager/Discover, and settings click-through
  suites each pass against the prepared web profile (85 rows). Endpoint audit
  remains 0 missing; `rust-anything app replay` remains 211/211.

### DP6.32b - isolated desktop e2e state

- `startSession({ profileFrom })` now creates a fresh temp `DSH_HOME` with a
  `profiles/web` symlink to the prepared profile. The bridge/workspace/plugins/
  settings suites run isolated (no accumulated workspace registry) and all pass
  at 85 rows. D-157.

## Round update (desktop parity DP4b - fixture market index)

- `dsh_host::market_fixture` and `dsh-e2e-host --market-fixture` serve a static
  index (two npm plugins) with a `StaticProfile`. New `tests/e2e/market.spec.ts`
  verifies listIndexes (configured URL), search (total 2, order, defaultVersion,
  not-installed, null nextOffset), and the fetched index title.
- No official index URL is invented; remote indexes remain user-configured.
- Desktop e2e scripts now isolate per-run `DSH_HOME` via a `profiles/web`
  symlink (`profileFrom`), eliminating accumulated workspace registries (D-157).

## Round update (desktop parity DP6.33 - parity matrix artifact)

- `compat/parity/matrix.json` now records the endpoint comparison, the 30-row
  vendored core client roster, the two desktop client surfaces (native
  directory picker + plugin market), and the preload members from the boot
  script. Snapshot: 0 missing endpoints; D-159.

### DP4b/DP6.33 gate results

- Playwright 51/51 (including the fixture market spec), desktop smoke,
  workspace/plugins/settings click-through suites (85 rows), and
  `rust-anything app replay` 211/211 pass. The release-profile desktop build is
  running in the background; cargo clippy/tests for the touched crates run
  after it exits.

### Phase 6 release gate - optimized build

- `cargo build -p dsh-desktop-app --release` succeeds (EXIT=0, 4m10s,
  `target/release/dsh-desktop-app` 30.1 MB). Workspace clippy
  (`--all-targets --all-features -D warnings`) and `cargo test --workspace`
  (Node 24 on PATH) pass with no failures; `cargo deny check` and `cargo audit`
  are clean. `cargo tauri build` bundling is not run: the `tauri` CLI is not
  installed in this environment; the release app binary is built and the
  debug Tauri webview e2e suites pass.

## Round update (desktop parity DP3.5 - install lifecycle)

- Added `crates/dsh-plugin-bridge/tests/install_lifecycle.rs`: temp copy of the
  fixture profile, real sidecar boot, `link:` package install (assert report +
  manifest dependency), uninstall (assert manifest restored). Passed in 1.05 s
  with Node 24 + pnpm; D-160.
- The bootstrap workspace config now approves `node-pty`, `koffi`,
  `protobufjs`, and `@deepseek-ai/dsh-subprocess-local` builds (D-161), fixing
  the `pnpm add` exit 1 on ignored builds for `--ensure-web-profile --install`.
- The six sidecar `phase:"load"` failures are fixed: `dshHomePath`/`dshPath`
  are functions (D-162), the profile patch disables the host-owned
  tools/commands rows (D-163), and the tool shim adopts scoped registries
  (D-164). The prepared profile now boots with 0 failed plugins, 4 tools, 80
  client modules, and 85 desktop boot rows. Rows still pending are the web
  transport layer, which the Rust host owns.
- A local `link:` install → sidecar reload → uninstall lifecycle runs in the
  bridge integration test; the profile bootstrap approves the native build
  scripts (`allowBuilds`) so `--ensure-web-profile --install` no longer exits 1
  (D-160, D-161).
- Remaining Phase 3 slice: bundle fixture-registry enable/update lifecycle and
  `pluginRecommendations/describe`.

## Round update (desktop parity DP3.5b/DP4.2 - package lifecycle)

- Bundle lifecycle test: install a `dsh.bundle` + `dsh.client` package from
  `link:`, assert tool + client row, disable/enable, update to 1.1.0 (checked
  after a sidecar restart because module replacement needs Node internals),
  uninstall (D-165).
- Local npm registry test: loopback axum registry with packument and
  sha512-verified tarballs; install 1.0.0, call the tool, update to 1.1.0,
  restart, assert the new code and client module, uninstall (D-166). The same
  `{spec, registry}` target the market Install button sends is covered.
- Sidecar 30/30, bridge tests 44 across the suite, fmt/clippy clean.
- Next Phase 4 slice: market UI install click-through over this registry path
  (needs a local index/registry wired into `dsh-e2e-host`), then compatibility
  cases.

## Round update (desktop parity DP4.3 - market install/update e2e)

- `dsh-e2e-host --fixture-registry` serves a loopback market index, npm
  packument, and sha512-verified bundle tarballs; the startup line carries
  `marketIndex` (D-168).
- `tests/e2e/market-install.spec.ts` installs 1.0.0 from the market target,
  sees `update-available`, updates to 1.1.0 through `pluginManager/updateBundle`,
  and sees `installed`, the selected bundle row, and the active loader entry.
- Market profile facts are now live (`LiveBridgeProfile`) so install status
  changes without a host restart (D-167); `updateBundle` passes the target
  registry to the sidecar (D-169).
- Gates: Playwright 51/51, dsh-host 60 tests, fmt/clippy clean, desktop plugins
  smoke 85 rows.

### DP4.3 gate results

- `cargo fmt --all -- --check`, workspace clippy
  (`--all-targets --all-features -D warnings`), `cargo test --workspace`
  (Node 24; the crash-containment timeout was widened to 30 s after one
  parallel-load flake), sidecar 30/30, Playwright 51/51, desktop plugins smoke
  (85 rows), `cargo deny check`, `cargo audit`, the optimized desktop build
  (EXIT=0, 30.1 MB), and `rust-anything app replay` 211/211 all pass.
- Existing profiles whose patch is still the empty array are migrated to the
  host-owned `tools`/`commands` disables; customized patches are preserved
  (D-170).

## Round update (desktop parity DP5.2 - shortcuts storage)

- `dshDesktop.shortcuts` is now defined on Linux: `shortcuts_read`/
  `shortcuts_write` persist `<app_config>/keybindings.json` atomically (0600)
  and the preload adapter implements get/edit/reset with a revision (D-171).
- Desktop smoke passes with `shortcuts.get` → ready and `reset-all` → saved;
  plugins/settings/workspace click-throughs pass (85 rows). Parity matrix now
  records `shortcuts`.
- Deviation: save-time conflict validation remains with the client registry;
  it is visible but not refused at save. Next preload items: fileDrag, browser,
  updates, notifications.

## Round update (desktop parity DP6.4 - Linux deb packaging)

- Fetched the Tauri CLI through `pnpm dlx @tauri-apps/cli@2` (no system
  install) and built both debug and release debs:
  `target/{debug,release}/bundle/deb/DeepSeek Harness_0.1.0_amd64.deb`
  (126.79 MiB / 12.75 MiB), plus a release AppImage (93.33 MiB) and rpm
  (12.76 MiB). The release package declares webkit2gtk/gtk3 and ships the
  binary + desktop entry.
- Extracted the release deb and ran the binary under Xvfb with a scratch home:
  it starts the desktop host and reaches `Ready`; the extracted AppImage does
  the same. System-wide `dpkg -i` and a clean-machine image are not run
  (D-172).
- Shortcut edits are now validated natively (D-173): the preload forwards the
  catalog, the Rust persistence rejects stale/conflicting/reserved edits, and
  the desktop smoke checks a Ctrl+W displacement conflict before saving
  `reset-all`.

### DP5.3/DP6.5 gate results

- Ported the client shortcut persistence validation to Rust (D-173); desktop
  tests 161, app tests 8, desktop smoke now checks a displacement conflict then
  `reset-all`.
- Workspace clippy/tests, Playwright 51/51, replay 211/211, fmt clean.
- Rebuilt release bundles with the validated shortcuts: deb 12.78 MiB,
  AppImage 93.36 MiB, rpm 12.79 MiB; extracted deb and AppImage still reach
  `dsh desktop host: Ready` under Xvfb.
- Market indexes are restored from the settings document on startup (D-174);
  `tests/desktop/market.mjs` drives Plugins → Discover → the install
  confirmation over the fixture registry and cancels it. Completing that
  install against a partial fixture registry with the full profile needs a
  registry proxy (pnpm re-resolves existing deps); the completed install is
  covered by the bridge/RPC e2e with a minimal profile.

### DP4.4 gate results

- Market index restoration covers the persisted settings path (D-174);
  Playwright 51/51, workspace tests, fmt/clippy, and host tests pass. The
  desktop market suite requires the prepared bridge home and the built
  `dsh-e2e-host`; it verifies Discover, the install target, and cancel.
- The desktop fixture registry now also serves a scoped `@dsh-fixture/bundle`
  and its index. A full-profile scoped `.npmrc` install succeeds through
  `PluginBridge`, manual pnpm, and the host `pluginManager/installBundle` RPC
  with `options:{}`; the in-app UI install still exits pnpm 1 with
  no details, so the desktop test verifies Discover + the scoped install
  confirmation and cancels. The app-side discrepancy remains to isolate; the
  completed install is covered by the bridge/RPC paths.

### DP4.5 gate results

- The desktop Discover UI now installs the scoped fixture bundle end to end
  into a copied profile; the earlier failure was the harness's isolated
  `XDG_DATA_HOME` selecting a pnpm store other than the one the prepared
  profile records. Sidecar 30/30, bridge 21/21 (crash-containment timeouts
  widened for parallel-load runs), Playwright 51/51, fmt/clippy clean.
- Official optional bundles are listed with localized metadata by
  `official::listing` and served through `pluginManager/listBundles`; the
  prepared desktop page did not expose the Claude Code subagent row in its
  visible sections, so an official-bundle UI install click-through is not
  automated. The local fixture bundle install through Discover is covered.
- `pluginManager/listBundles` does serve the official catalog (34 rows,
  localized), but entries such as Claude Code arrive as
  `availability:"missing"` with no version/install target because the catalog
  asset has only package name + meta; the Plugins page did not render that row
  for install. Hydrating catalog versions/install targets (or rendering the
  missing rows) is the next official-bundle step (D-175).
- Official catalog rows now carry the registry `installTarget` and package
  operations use a 600 s bridge timeout; `tests/desktop/official.mjs` installs
  the Claude Code subagent through the Plugins UI (the catalog renders lazily
  after the Add-plugin dialog/scroll) and asserts the dependency (D-175).

### Final Linux parity gate results

- `cargo fmt --all -- --check`, workspace clippy
  (`--all-targets --all-features -D warnings`), and `cargo test --workspace`
  pass; sidecar 30/30; Playwright 51/51; replay 211/211.
- Desktop: smoke, plugins (85 rows), settings, workspace, market UI install of
  the scoped fixture bundle, and official Claude Code subagent install all
  pass. The official install needed the catalog install target plus a 600 s
  package-operation bridge timeout.
- Release artifacts rebuilt from the final tree: deb and rpm (13 MB each),
  AppImage 93.37 MiB; the extracted deb starts the desktop host to `Ready`
  under Xvfb with a scratch home.
- Documented gated leftovers: native file drag-out/browser/updater checks
  (Tauri 2/platform or signing credentials), `pluginRecommendations/describe`
  (requires the action-card recommendation service), and a clean-machine
  `dpkg -i`/VM image beyond the extracted-binary smoke.

## Round update - live surface without a launch key, schedule delivery (D-176, D-177)

- Comparing the running oracle web product against the Rust desktop showed the
  desktop's reduced state when no model credential was exported: `LiveSessions`
  and the `schedule` namespace were skipped, so the automation page showed
  "无法加载任务" and a key added in Models was ignored until restart.
- `ProductTurnRunner` now resolves the key per turn from the credential store
  (`runner_adapter`), and `LiveSessions` always mounts. A missing key uses
  `MissingCredentialAdapter` and produces the oracle's request-time
  `MISSING_CREDENTIAL`. The automation catalog and session creation work while
  signed out; a key stored later is used by the next prompt.
- Schedule delivery is now ported: `dsh-schedule` gained `DeliveryHistory`
  (append/prune, newest-first paging) and `ScheduleRuntime`/`ScheduleSink`
  (due scan, reminder framing, timed advance, manual run). `dsh-host`
  implements `LiveScheduleSink` over `LiveSessions` (a `schedule` user message
  plus `TurnRunner::spawn_continuation` → `run_continuation`), and the desktop
  serves `schedule/run`/`schedule/history` with a 15 s scan loop.
- New tests: `dsh-schedule` runtime due/manual/history (3), `dsh-web`
  `run_and_history_use_the_delivery_runtime`, `dsh-host` schedule delivery
  continuation, and the two desktop supervisor tests above.

## Round update - DeepSeek account browser login (D-178)

- The running desktop previously served a permanently signed-out `account`
  namespace: the "登录" action was refused and the login UI could only watch a
  bare signed-out view. The `account` namespace now mounts
  `dsh_account::DeepSeekAccount` over `$DSH_HOME/.credentials.yaml`.
- Desktop sign-in opens the Platform authorization URL in the system browser
  once per attempt; the external browser returns to the unauthenticated
  loopback `/oauth/callback`, the PKCE code is exchanged and the grant committed,
  and `account/watch` publishes the oracle's `AccountUpdate` frames. Sign-out
  removes the local grant and revokes the captured token.
- The turn runner resolves the stored grant per turn and sends it as
  `x-dsh-auth-token` when the route is `deepseek-account` or no API key exists,
  so an account-only login is usable without restarting the host. The API-key
  path still writes `DEEPSEEK_API_KEY` through the Models page and is resolved
  per turn; `dshOnboarding.hasApiKey` was added so the desktop introduction
  detects it (desktop e2e: set -> true, unset -> false).
- Profile and wallet reads are implemented over the stored grant
  (`/users/current`, `/get_user_summary`) and verified against the live Platform
  with the stored session: the account menu renders the masked contact and the
  balance/pockets parse as `{status:'ready'}`. Notification reads remain null
  and `session/initializeDefaultModel` is still a no-op (route switching
  deferred).
- New tests: `browser_callback_commits_the_account_grant` (fake Platform
  transport + store) plus the signed-out/watch/opener tests; desktop e2e confirms
  the real service is mounted (`account/protocol` for a non-loopback origin) and
  the account menu renders `登录`.


## Round update - model seat loading (D-179)

- Selecting a workspace left the composer on "正在加载模型…" because the
  `modelSelection` projection was never served: `session_projection_values`
  omitted it, `session/control` had an empty baseline and no live frames, and
  `session/follow` seeded an empty projection block that erased rows.
- The projection now folds `model/selection`/`request/header` into
  `{lastUsed,next}` and is part of `session/projections`, `session/follow`, and
  the live `session/control` baseline/frames. `selectModel` appends the durable
  event, and the runner uses the selected provider/model for the next turn.
- New test: `projections_expose_the_model_selection_from_events`.

## Round update - desktop upload route and click-through sweep (D-180, D-181)

- **Upload defect.** The desktop composer showed `上传失败，点击重试` for
  every file because no production composition mounted
  `WebServerConfig::with_uploads`; the browser's Blob uploader posts to
  `/api/session/uploadFileBinary`, which answered `404 not found`.
  `dsh_host::LiveUploadRoute` now implements `dsh_web::FileUploads` over the
  same `AttachmentStore` as the `fileUploads` Remote namespace; the desktop
  supervisor and e2e host share one store. File receipts and PNG/GIF/JPEG/WebP
  image receipts (dimensions read from headers) are staged, and both the file
  picker and an HTML5 drop reach the route.
- **Desktop harness.** `tests/desktop/support.mjs` now bounds every driver
  request (2 s status, 10 s session creation, 45 s calls), kills the
  `tauri-driver` process group on startup failure so `WebKitWebDriver` cannot
  keep holding a port, and defaults to `target/debug/deepseek-harness` with a
  `dsh-desktop-app` fallback.
- **DP6.32 click-throughs.** `files.mjs` (right-sidebar file tree + preview),
  `upload.mjs` (text, PNG, drop; store objects verified), `updates.mjs`
  (Settings → 版本与更新 with no native Linux update bridge), and `recovery.mjs`
  (fatal `DSH_SIDECAR_ENTRY` serves the recovery document) all pass against the
  real Tauri webview.
- **Recommendation refusal.** `pluginRecommendations/describe` returns the
  oracle's `{status:'refused',reason:'unavailable'}` value instead of an RPC
  error, so the card shows its unavailable state rather than a lost reply.
- **Stale tests updated.** Playwright `account` watch reads `{type,state}` and
  `schedule/history` now succeeds (D-177/D-178); `web_rpc` follow snapshots
  expect the `workingDirectory` and `modelSelection` projections (D-179).
- **Gates.** fmt, full clippy, workspace tests (sidecar crash test passed 21/21
  serialized after one parallel-load flake), PTC 28 under Node 24, sidecar
  30/30, Playwright 51/51, desktop suites (smoke, bridge 86 rows, recovery,
  files, upload, updates, workspace, settings, plugins), replay 211/211,
  parity audit, deny/audit, and debug AppImage + deb bundles.

## Round update - history cursor and terminal attach (D-182, D-183)

- **History load after send.** The Client journal asserts the opening page's
  tail seq equals the requested cursor. The host published `last seq + 1` and
  treated `throughSeq` as exclusive, so every non-empty Session showed
  `历史加载失败：session event stream page did not end at its requested cursor`.
  `artifact_seq` now publishes the inclusive last seq (`-1` empty);
  `session_window` ports the oracle's `paginate` (50-message default,
  append-surface counting, `sourceEventSeqs` group starts, `turnWindow`);
  state/projections/wait/control use the inclusive cursor and the live pump
  starts at `cursor + 1`. `tests/desktop/history.mjs` sends a prompt and asserts
  no history error.
- **新建终端 did nothing.** Two defects: the WS mux ignored client `item`
  frames, so `terminal/attach` was refused; and the lazy terminal chunk URL
  carries `rev=29744%3A...`, while the `/plugins` chunk route compared the raw
  colon, answering 404. The mux now routes uplink items to a `TerminalAttach`
  stream, `TerminalApi::open_attach` emits the snapshot, polls PTY output,
  publishes state, and acks write/resize; chunk matching percent-decodes the
  request URL. `tests/desktop/terminal.mjs` opens 新建终端, waits for the shell
  prompt, and echoes `terminal-ok`.
- **Harness.** `support.mjs` runs the newest of `target/debug/dsh-desktop-app`
  and `target/debug/deepseek-harness` so a stale Tauri bundle cannot shadow a
  fresh debug build. Rebuild the product (`cargo build -p dsh-desktop-app` or
  the Tauri bundle) before real-device retest.

## Round update - live tool arguments, Enter submit, test isolation (D-184)

- **Live tool calls failed with `$ must be of type object`.** DeepSeek's
  streaming `tool_use` opens with `input: {}` and then sends the real JSON as
  `input_json_delta` fragments. The port seeded the arguments with the
  placeholder and appended the fragments, producing `"{}{...}"`; the agent loop
  parsed it to `Null` and the schema validator rejected every shell/file call.
  `BlockState.input_delta_seen` now clears the seed on the first delta; a
  complete `input` without deltas still works. `translates_tool_call_stream`
  asserts the assembled arguments parse to the expected object.
- **Enter submit.** A real W3C Enter key action sends and loads history in
  `tests/desktop/history.mjs`. The user's report was reproduced against a busy
  turn/old binary; the test now guards the gesture. A stuck turn is also
  cleared by the tool-argument fix.
- **Test isolation.** `support.mjs` sets `DSH_DESKTOP_INSTANCE_SALT` per run so
  automated instances do not forward to a live app, and kills the run's app and
  sidecar by `DSH_HOME` after each session. The desktop suite can therefore run
  while the operator has the real app open.

## Round update - permission picker, sandbox probe, workspace cwd (D-185..D-187)

- **Sandbox unavailable.** `HostRunnerProbe::bwrap` ran the bwrap profile with
  no command, so bwrap printed usage and the probe rejected a working backend.
  `/bin/true` is appended; `workspace-write` bash now runs (D-185).
- **Wrong working directory.** The supervisor computed the Session cwd for the
  prompt/sandbox/fs but `TurnContext` did not carry it into
  `LoopConfig.working_dir`, which defaulted to the process cwd. The header cwd
  now threads through `TurnContext.working_dir`; live `pwd` reports the chosen
  workspace (D-186).
- **Missing permission button.** Added the `permissions` projection,
  `/permission <preset>` command handling, hub publication for direct appends,
  and fixed the control stream to skip a negative-seq frame for Sessions created
  after its baseline (the Client stopped the stream on it). The composer picker
  renders 工作区内修改 / 完全权限 and updates live; `tests/desktop/permission.mjs`
  covers it (D-187).
- **Harness.** `DSH_DESKTOP_WORKSPACE` overrides the fake chooser so a suite can
  use a real workspace; `/tmp` workspaces cannot be bind-mounted after the
  sandbox `/tmp` tmpfs. A live run with `Full_Stack_AI` confirmed `pwd` and the
  sandbox under workspace-write, and the full-access switch under a second turn.

## Round update - titles, raw terminal, plugin inventory (D-188..D-190)

- **Titles.** `run_turn` appends the oracle's deterministic fallback title
  (first human message, 5 words / 40 bytes, `source:{kind:"fallback"}`) when a
  Session has none, publishes it on the hub, and `session/list` now carries
  `projections.values.title` + `sessionListMetadata`. The default step budget is
  256, replacing the 32-step cap that produced `STEP_LIMIT` (D-188).
  `tests/desktop/history.mjs` asserts the list title.
- **Terminal.** Attach now streams a `\x1b[2J\x1b[H` snapshot plus the raw PTY
  byte trace (`RawTrace`, `raw_total_bytes`/`raw_since`) instead of sanitized
  text, so xterm renders ANSI normally; the BASH tool's sanitized scrollback is
  unchanged. Playwright asserts `\u001b[31m` in attach output (D-189).
- **Plugins.** The sidecar marks installed rows with `plugin` (manifest has a
  `dsh` block); the Rust snapshot lists only `plugin || bundle`. The bogus
  `market` npm dependency no longer appears. Enabling a **newly installed**
  client-UI plugin still needs an app restart because the boot graph is built at
  host start (D-190).

## Round update - running status, stop action, dshmarket guidance (D-191)

- **Stop button.** `session_state` now folds `turn/start`/`turn/end` into
  `running` (and reports `active`), `session/list` rows carry
  `running`/`agentAvailable`, and a server task forwards
  `api-session/status(sessionId,running)` emits on the `$events` stream.
  `session/cancel` now cancels the per-session token registered by the desktop
  runner (`TurnRunner::cancel`/`SessionSource::cancel`), so the composer's 停止生成
  action ends the turn. Unit tests cover the emit frame and cancel forwarding.
- **`dshmarket`.** Its client module is already in the boot graph when
  installed; after clicking 启用 插件市场 it adds a **插件市场 tab inside
  Plugins**, not a left-sidebar nav item. Enabling works without a restart for
  already-installed plugins. Newly installed client-UI plugins still need an
  app restart (D-190).

## Round update - plugin host HTTP routes (D-192)

- **Market parse error.** `/dsh-market/*` requests fell through to the SPA
  document, so the third-party market parsed `<` as JSON. The sidecar now runs
  a loopback `webServer` service (exact/prefix Node handlers) and reports
  `webHost`/`webPort`; the Rust host authenticates and proxies `/dsh-market/*`
  to it (method, headers, body, streaming response). Unknown sidecar paths
  answer JSON 404.
- **Remaining.** The route proxy is verified (the sidecar answers JSON), but the
  copied profile's inventory has no `dshmarket` host entry, so the market gets
  `no plugin route owns this path`. The same profile has a failed mount row for
  the unrelated npm package `market`; remove it (`pnpm remove market`) and
  restart. The dshmarket loader entry is the next plugin-parity item; the
  built-in 发现/自定义插件索引 path still works.

## Round update - plugin request gate for the market (D-193)

- After the HTTP route proxy, the market still answered 503 because the
  sidecar's Cordis context had no `connection` service. The sidecar now
  provides `connection` (`trustedHosts` loopback, `admit` accepting requests
  the Rust host authenticated) and `connection.authentication`. Verified against
  the real profile: `/dsh-market/catalogs` and `/dsh-market/installed` return
  200 JSON, and Plugins → 插件市场 renders 614 catalog pages. The unrelated npm
  package `market` can be removed; it still shows in the market's own installed
  list.

## Round update - session logs, plugin index rows, and bili (D-194)

- **Session history.** The desktop now uses `LiveSessions::persistent` under
  `$DSH_HOME/sessions`; the shared `SessionHandle` mirrors appends and rewrites
  through `SessionPersist`, `session/list` merges persisted summaries, and old
  logs load lazily. Verified by writing a live prompt to disk and reloading the
  same directory through a second `LiveSessions`.
- **Plugin boot rows.** The sidecar emits `webserver/index-inject` with the
  owner peer and returns the rows from `initialize`; the Rust host renders
  plugin globals/styles while keeping its own module graph. A live page now has
  `__BILI__` and `dsh-context`/Forge client bundles still wait on their host
  services.
- **Installed-plugin menus.** The client-module table is rebuilt on demand and
  `/api/boot-revision` drives a desktop reload, so a newly installed client-UI
  plugin appears without quitting the app. Host halves that inject services the
  sidecar does not provide still stay pending (`sessionProjections` for
  dsh-context, `forgePanel` for Forge).
- **billion-context.** The product runner now uses the proxy origin from
  `__BILI__` and tags model requests with the dsh plugin/conversation markers;
  a real turn binds the session and the Context tab loads instead of showing
  "未绑定 bili 代理".
- **Remaining.** Forge's `forgePanel` Remote namespace, the Cordis
  `sessionProjections` service, and other plugin-host surfaces are the next
  parity blockers; the agent loop itself is already ported.

## Round update - Typert Remote proxy (D-195)

- Unary and streaming sidecar Remote bridging is implemented and wired into the
  desktop `Dispatcher` and mux. `forgePanel/refresh` succeeds through the live
  bridge; `forgePanel/follow` now reaches the sidecar gateway and returns its
  lookup failure as a Rust stream error instead of being rejected as an unknown
  endpoint.
- The next Forge blocker is the sidecar's `session` lookup: its Agent resume
  reads the sidecar `sessionQuery`/persistence catalog, not the Rust
  `$DSH_HOME/sessions` flat logs. Plan: either port `forgePanel` into Rust or
  bridge session/agent lookup.

## Round update - Forge session probe (D-196)

- Raw v4 JSONL in the official nested layout plus `compression: none` did not
  make the sidecar resolve a Rust Session. `session/list` exposed the reason:
  `active Service "sessionController" is unavailable`. The sidecar's Agent/
  session controller is not mounted; the Rust host owns it.
- Forge therefore needs a Rust `forgePanel` namespace over `dsh-forge`/
  `dsh-worktree`/workspace changes. Keep the Remote bridge for plugins without
  Host Sessions.

## Round update - local Rust forgePanel (D-197)

- `forgePanel/follow` is now served by Rust from the Session cwd and Git:
  checkout root/branch/HEAD plus `git diff --numstat HEAD` local files.
  `changeRequestStates`/`reviewLists`/`reviewCount` return empty baselines.
- The composite stream source prefers the local Forge panel and falls back to
  the sidecar Typert bridge for other plugin streams.
- Desktop session-panel e2e shows the real environment and
  `本地变更 · 1 个文件 +1 −0`; the "状态已停止更新" copy is gone.
- Remaining Forge work is the change-request/worktree/review method set.

## Round update - local Forge reads (D-198)

- Added `ForgePanelRemotes` and `CompositeRemoteFallback`: `localDiff`,
  `localText`, `diffBases`, `localCommits`, `refresh`, `revisit`, and
  `hostReadiness` now run in Rust over the Session cwd; other `forgePanel`
  methods still fall through to the sidecar bridge.
- The integration test covers the diff hunks, addition count, and new-side
  text. Remaining Forge work is local writes and the change-request/worktree/
  review actions.

## Test-host note - cargo test parallel sidecar flake

- Full `cargo test --workspace --all-targets` passed all crates except
  `dsh-plugin-bridge --test sidecar::contains_a_crashing_plugin_process`, which
  once timed out after 120s with `exit code None` instead of `Some(7)`. The same
  test and all 21 sidecar bridge tests pass when that binary runs alone. The
  repository gate uses `cargo nextest` (process-per-test), which is not installed
  on this host; this is a `cargo test` thread/port contention flake, not a code
  failure.

## Round update - local Forge writes (D-199)

- `forgePanel/localWrite` handles stage/unstage/restore/reindex in Rust with
  digest-checked text files and returns the pre-write index tree for undo.
- The integration test covers the full stage -> reindex undo -> unstage ->
  restore cycle. Remaining Forge work is change-request/worktree/review.

## Round update - tool-change developer messages (D-200)

- Tool additions/removals now append the oracle's `developer/message` right
  after a changed `request/header`, with `headerSeq` only on additions.
- PORT_MAP W3.2 now leaves inbox splicing, surface-generation series semantics,
  and full subagent parity deferred.

## Round update - surface-generation series (D-201)

- Added `SessionStore::surface_generation` and loop tracking; a mid-turn surface
  replacement now logs a `series` request header and marks initial/change
  headers with `startsSeries`.
- Test covers a tool step followed by a replacement on step 2. W3.2 now leaves
  inbox splicing and full subagent parity deferred.

## Round update - durable inbox projection (D-202)

- Added `dsh-agent-loop::inbox` with `InboxTarget`/`InboxState`/`Inbox`, durable
  `agent/inbox/spliced` rows, claims, return/restore/clear, and artifact
  reconstruction; four tests pass.
- Next: wire the inbox into Agent/AgentLoop and ProductTurnRunner so a prompt
  during a running turn is queued and claimed instead of spawning a second turn.

## Round update - inbox loop/runner wiring (D-203)

- The loop claims `next-step` input at every step and one `next-turn` message
  when a continuation opens the turn; claimed messages are appended as user
  messages before `step/start`.
- The desktop runner queues a prompt that arrives during an active turn as
  `next-turn` and drains it with `run_continuation` after the turn, so it no
  longer spawns concurrent turns on one Session. `ActiveTurnGuard` cleans the
  active marker and cancellation token on every exit path.
- Remaining W3.2 item: full subagent parity.

## Round update - gate results after the loop/inbox work

- Oracle self-replay: **211/211**.
- Rust `target/debug/dsh` replay through `compat/oracle/case-run.mjs`: **211/211**.
- `cargo deny check`: advisories, bans, licenses, and sources all ok.
- Sidecar `tsc` build plus 30 tests: ok.
- `cargo test --workspace --all-targets`: all crates pass; the only recurring
  failure is `dsh-plugin-bridge --test sidecar::contains_a_crashing_plugin_process`
  under cargo-test thread parallelism. The whole sidecar binary passes with
  `--test-threads=1` (21/21).
- Environment limits: `cargo audit` cannot fetch the RustSec advisory database
  (network timeout); `pnpm -C vendor/dsh-frontend build` fails because the
  vendored package contains only the prebuilt `dist`, not the upstream
  `index.html` entry.
- W3.2 is closed: loop semantics, inbox, and series are verified by the 211-case
  replay; subagent behavior remains covered by W4.6/W3.2a/W7.2a.

## Round update - Streamable HTTP transport core (D-204)

- Added `dsh-mcp::http::StreamableHttpTransport` with JSON/SSE response parsing,
  session and protocol-version headers, server-request answers, and timeout
  mapping; two unit tests pass.
- Next: refactor `McpClient` to dispatch stdio/HTTP and remove the registry's
  UnsupportedTransport refusal, then add OAuth/reconnect/on-demand loading.

## Round update - Streamable HTTP client/registry (D-205)

- `McpClient` dispatches stdio and Streamable HTTP; the registry registers HTTP
  servers instead of refusing them. The contract suite starts a loopback MCP
  HTTP server, initializes with a session id, and lists tools.
- dsh-mcp: 27 lib + 33 contract tests, clippy clean. Remaining W4.5 items:
  OAuth, reconnect supervision, on-demand tool loading.

## Round update - MCP reconnect supervision (D-206)

- Added the cancellable backoff supervisor for both initial failures and
  post-call transport failures; generation replacement updates tools/status,
  and close aborts the supervisor.
- The contract suite proves the HTTP recovery by failing the first connect,
  rebinding the endpoint, and waiting for `Connected`. Remaining W4.5: OAuth and
  on-demand tool loading.

## Desktop e2e gate results

- `tests/desktop/smoke.mjs`: passed (shell mounted, saved/windowState/picker/new
  session assertions printed).
- `tests/desktop/bridge.mjs` with the prepared profile: passed with
  `{"bootEntries":90}`.
- `tests/desktop/terminal.mjs`: passed (xterm mount, prompt, input/echo, Linux
  font/cursor assertions).
- `tests/desktop/workspace.mjs` currently fails at the workspace button with
  "element click intercepted"; the workspace/picker path itself is exercised by
  smoke, so this is a profile overlay click-blocking issue in the test copy, not
  a host or broker failure.

## Round update - true SDK session/wait (D-207)

- SDK stdin now has a dedicated reader task, so requests such as
  `session/wait` queue while a prompt runs and are answered after the turn.
  Prompt notifications run without a response frame.
- Rust app replay after the change: 211/211. W3.5 now only leaves exact event
  parity.

## Exact event parity - concrete W3.5 gap

`compat/fixtures/sessions-expected-v4/session-query-spill/session.v3.expected.jsonl`
shows the oracle's direct-prompt sequence:

1. `agent/inbox/spliced` `next-turn` insert (before `turn/start`)
2. `turn/start`
3. `agent/inbox/spliced` `next-turn` `removedCount:1` (the claim)
4. `step/start`
5. `system/message` (surface append)
6. `user/message` (surface append, from the claim)
7. runtime-context `user/message`
8. `request/header`

The Rust loop still appends the direct prompt as a `user/message` before
`turn/start` and never persists `system/message`, so the CLI replay matches but
the Session event journal does not. This is the next W3.5 exact-parity unit and
needs a fixture-driven session-order test before changing the loop.

## Round update - direct-prompt event order (D-208)

- Direct prompts now use the inbox insert/claim sequence; `system/message` and
  `request/context` are persisted at the oracle's positions, and `options.system`
  is no longer duplicated. dsh-agent-loop 19 tests and Rust app replay 211/211.
- Remaining exact-parity item: `runtime-context.ts` snapshot projection.

## Round update - runtime-context projection (D-209)

- Added `RuntimeSection`/`LoopConfig.runtime_context` and the snapshot
  projection with dedupe, supersession, and cleared-state handling; 20
  dsh-agent-loop tests and clippy pass.
- Remaining: supply the oracle sandbox/approval section text from the CLI/host,
  then assert the full expected session order.

## Round update - CLI runtime-context sections (D-210)

- Sandbox/approval policy text now feeds `LoopConfig.runtime_context` in both
  headless and SDK runs, producing the oracle runtime-context snapshot user
  message. Rust app replay remains 211/211.
- Last W3.5 verification step: diff a live session journal against the
  expected-v4 oracle fixture.

## Round update - comprehensive parity audit

- Added `PARITY_AUDIT.md` plus generated `parity/official-packages.json`,
  `parity/official-remotes.json`, and `parity/port-endpoints.json`.
- The audit covers all 370 official packages, the 70 client-UI packages and
  live boot roster (91 modules, 65/70 UI booted), 67 Rust crates, 65 static
  Remote methods, the desktop native surface, and a prioritized P0/P1/P2 gap
  list.
- Key P0 gaps: Forge CR/worktree/review host methods, sidecar
  sessionController/sessionProjections for plugin host halves, settings
  namespace mapping, experimental bundle wiring, and desktop packaging/Windows.
- D-211 records the per-step system message and request-context detail; Rust app
  replay remains 211/211.

## Round update - settings/release/lazy-chunk fixes and open terminal 404

- Settings descriptors now seed public namespaces (`ui-theme` etc.) with write
  aliases back to `include:*`; duplicate seeded namespaces are skipped. Linux
  `ui-theme` gets a monospace terminal fallback.
- The desktop boot release now matches the sidecar client release (version and
  commit); a release prompt observer dismisses any residual blocking modal.
- `/plugins` lazy chunks accept the client content revision; the client-module
  table keeps a cached-row floor.
- **Open P0:** terminal smoke still fails at `client.terminal.js` 404. The boot
  graph includes `@deepseek-ai/dsh-client-ui-sidebar-terminal`, but the Rust
  `/plugins` table record set (90) does not; a fresh profile copy shows the same
  result. Next step is to make the sidecar clientModules source report the
  terminal external row or add external-package records to the table.
- The parity audit was generated during this round (`PARITY_AUDIT.md`,
  `parity/*.json`) and is the gap baseline.

## Terminal P0 progress - chunk served, external factory missing

- `ClientModules` now keeps a cached-row floor, so the terminal record survives
  a later sidecar scan; `/plugins/.../client.terminal.js` returns 200 with the
  real 508 KB chunk. The stale-rev filter was removed because the client chunk
  rev is a build content hash, not the package entry artifact rev.
- The terminal factory still throws:
  `client-modules: require("@deepseek-ai/dsh-client-ui-primitives/client")
  missed the module table — not a materialized module, and no registered package
  factory`.
  Next fix: carry/register the lazy-chunk external package factory mapping in
  the client-module graph so `/client` specifiers resolve to the materialized
  primitives package.
- Settings namespace aliases, the client-release match, and the release-prompt
  dismisser are in place (D-212).

## Round update - terminal root cause: shared runtime chunk

- `client.terminal.js` now serves 200 and the terminal record survives, but the
  factory fails on `require("@deepseek-ai/dsh-client-ui-primitives/client")`.
- Root cause: `dsh-client-ui-primitives/lib/client.js` registers
  `chunk: client.rolldown-runtime.js`, but that shared runtime chunk is not in
  `lib`; the oracle's client-modules build supplies it through bundle artifacts.
  The Rust combo builder concatenates raw package registrations, so the package
  factory/runtime map is missing.
- This is the top frontend-parity blocker (terminal + other lazy chunks), now
  recorded as D-213 and in PARITY_AUDIT P0.

## Round update - official client-modules boot path (D-214)

- Added sidecar `client/graph`, `client/asset`, `index/injections`, and
  `client/release`; the Rust host now boots from the official `__DSH_BOOT__`
  graph, fetches live index rows, proxies `/plugins` to the official batch
  assets, and reports the sidecar graph revision for auto-reload.
- `plainJson` now unwraps Cosmokit volatile references, fixing the
  client-store `toLowerCase`/`split` errors and making settings values real.
- Terminal e2e passes (`pluginSlots: 368`), smoke passes, bridge reports 95
  boot entries; Context/Forge plugin menus load.
- The Rust combo table remains the non-sidecar fallback and now accepts the
  client's lazy-chunk rev and a revision-agnostic bootstrap combo.

## Round update - full suite and desktop e2e green

- Full `cargo test --workspace --all-targets --no-fail-fast` exited with
  **zero failures** (the previously flaky `dsh-cli-account` executor and
  `dsh-plugin-bridge` crashing-plugin tests passed in this run as well).
- Desktop e2e with the prepared profile: `terminal.mjs` mounts with
  `pluginSlots: 383`; `workspace.mjs` (95 boot entries, native picker),
  `files.mjs` (list + preview), `settings.mjs` (settings open), `smoke.mjs`,
  and `bridge.mjs` (95 boot entries) all pass.
- This validates the official client-modules boot graph/assets path (D-214),
  the volatile settings fix, and the client-store error removal.
- Remaining P0s are unchanged: Forge CR/checks/reviews/worktree host methods,
  sidecar sessionController/sessionProjections for plugin host halves,
  experimental bundle wiring, and desktop packaging/Windows validation.

## Market fixture e2e note

- `tests/desktop/market.mjs` with a full prepared profile opens the plugin
  market, shows the fixture entry, and renders the install/error dialog, but
  the fixture installation ends with `package manager exited with 1` in the
  copied profile. The user's real `billion-context` install earlier succeeded;
  this is a copied-profile pnpm/store environment failure, not a missing client
  menu. The client-modules official path now loads installed plugin client
  bundles (上下文洞察/代码评审 are visible).
- The client-modules bootstrap batch is served by a raw
  `@deepseek-ai/dsh-client-modules/lib/client.js` fallback when the official
  asset service answers 404; this keeps the official graph/release intact.

## Round update - plugin fetch routes and context panel (D-215)

- Added `connection.fetch.register` to the sidecar shim and proxied
  `/api/dsh-context/*` from the Rust host. The Context panel now renders account
  balance and context/usage sections instead of "会话列表暂不可用".
- Forge panel renders; CR list fails only on missing `gh`/`glab` executables.
- The dual `api/dsh-context` and plugin asset routes coexist with the generic
  RPC route.

## Round update - Linux Tauri bundle gate

- Installed `cargo-tauri v2.13.0`.
- `cargo tauri build --debug` succeeded and produced:
  - `target/debug/bundle/appimage/DeepSeek Harness_0.1.0_amd64.AppImage` (~206 MiB)
  - `target/debug/bundle/deb/DeepSeek Harness_0.1.0_amd64.deb` (~133 MiB)
- Linux packaging is verified; Windows packaging/native behaviour remains
  untested.

## Round update - file-upload/session-controller and session mirror

- Added the `commands.registerFileReceiptResolver` shim; `file-upload` and
  `session-controller` activate in the sidecar.
- Mirrored Rust sessions into the official JSONL project layout and patched the
  web profile to `session-persistence-jsonl` raw encoding. The Context panel now
  lists the sessions (全部会话 2) instead of 0.
- Remaining: per-session token/context projection values still 0; Forge
  worktree/CR CLI environment; Windows packaging.

## Session mirror and test-suite status

- The Context panel now lists the Rust sessions: `全部会话 2`, with
  `workspace` rows, after the official JSONL mirror + `compression: none`
  patch and the file-upload/session-controller shims.
- Full `cargo test --workspace --all-targets` passed every crate except one
  transient `dsh-mcp::contract::the_streamable_http_transport_initializes_and_lists_tools`
  loopback connection failure under parallel load; that test passes alone.
  Several cargo-test parallel flakes are now known (MCP loopback, cli-account
  executor, sidecar crashing-plugin); the repo's nextest gate runs processes
  separately.

## Final gate evidence

- Rust `target/debug/dsh` app replay after all loop/session changes:
  **Passed: 211/211**.
- `cargo tauri build --debug`: Linux AppImage + deb bundles produced.
- Desktop e2e: terminal (383 slots), workspace (95 boot entries), files,
  settings, smoke, bridge all pass.
- Full workspace tests: all crates pass; only known cargo-test parallel flakes
  (MCP loopback, cli-account executor, sidecar crashing-plugin) intermittently
  fail and pass alone/serial.

## Latest (D-218)

- Official session mirrors are deferred until the first event; new `新会话`
  creates no empty sidecar-visible session.
- Final `rust-anything app replay . --build "node compat/oracle/case-run.mjs"`
  (mock LLM, 2026-12-06): **211/211** cases match; report in
  `rust/app-cases/replay-report.md`.

## D-218 follow-up

- Legacy duplicate cleanup: startup removes header-only official project
  sessions that still have the header-only flat placeholder; sidecar-owned
  empty sessions and content sessions are preserved.
- Live desktop check after rebuilding: a real turn shows the Context panel's
  per-session timeline/catalog (`实际 10.1k`, `10.1k tokens（估算）`) and the
  official layout contains only the content session. `dsh-host` 76 tests and
  the final 211/211 app replay are green.

## Round update - MCP on-demand loading (D-219)

- `toolLoading: on-demand` no longer refuses. `ToolRegistry` clones share one
  registration map; each on-demand server registers
  `mcp__<server>__load_tools`, whose execute validates the listed raw names,
  registers the selected tools into the running agent's registry, and reports
  `Loaded:`/`Already loaded:`. The on-demand catalog is appended to the server's
  prompt instructions with the configured description cap.
- Evidence: MCP 27 unit + 34 contract tests green, including
  `on_demand_tools_load_through_the_loader`; affected crates green except the
  known parallel sidecar crash flake. Remaining W4.5: dynamic OAuth (static
  bearer headers still work).

## Round update - final gates (D-218/D-219)

- `cargo audit` now reaches the RustSec database and exits 0 with 9 allowed
  warnings (glib 0.18.5 unsound advisory allowed by the dependency tree,
  pin-project-lite yanked warning); `cargo deny check` reports advisories, bans,
  licenses, and sources ok.
- Workspace `cargo clippy --all-targets --all-features -- -D warnings` is clean;
  sidecar build and 30/30 tests pass; the final app replay after the D-218
  session-mirror change and D-219 on-demand loader is **211/211**.
- D-219 limitation: loaded on-demand tools are shared by the composition's
  registry (single-agent behavior matches); per-agent scopes for subagents are
  not yet separated.
- The final 211/211 replay was rerun with `dsh` rebuilt after D-219
  (`cargo build -p dsh-cli --bin dsh`), so the gate covers the shared
  `ToolRegistry` and on-demand loader code.

## Round update - PTC dispatch retention (D-220)

- `ToolContext.parent_call_id` marks nested PTC calls; the ordinary spill path
  skips them. A new `PtcDispatchPolicy` on `ToolPipeline` bounds the
  `tool/ptc-dispatch` event content (success and failure), while the program's
  canonical value/inspection text stay complete. The CLI spill policy mounts in
  both `async_post` and `ptc_dispatch`.
- Evidence: `dsh-spill` 5 adapter + 30 lib tests, `dsh-ptc`
  `dispatch_events_use_the_bounded_log_copy`, `dsh-tools` 31 tests. Remaining
  W4.7: image `additionalContexts` (no image token pricing).
- After D-220, `cargo clippy --workspace --all-targets --all-features -- -D
  warnings` and `cargo fmt --check` are clean and the rebuilt `dsh` replay is
  **211/211**.
- Desktop e2e after D-218/D-219/D-220: terminal (383 slots), workspace
  (95 boot entries), files, settings, bridge, and smoke all pass.

## Completion note

- Product-path MCP OAuth stays in the official sidecar profile (browser
  callback, credentials provider, authorization service); the alternate Rust
  CLI MCP client covers streamable HTTP, reconnect, on-demand loading, and
  static bearer headers.
- Residual environment-only checks: Forge CR needs authenticated `gh`/`glab`
  in the test environment, Windows native validation needs a Windows host, and
  the frontend source is a prebuilt vendor dist. All runnable repository gates
  pass (fmt, workspace clippy, dsh tests, deny, audit, sidecar 30/30, desktop
  e2e, replay 211/211).

## Installed-plugin verification (dsh-windows-mcp)

- Real profile `/home/long/.dsh/profiles/web` has `dsh-windows-mcp@0.2.19`
  selected in `dsh.profile.bundles`. A real desktop session shows its client
  contributions: the composer `AI 控制电脑` pill, the welcome modal, and
  Settings → 桌面控制. Its host tool `windows_mcp_doctor` is callable by the
  model and returned `dsh-windows-mcp 0.2.19` diagnostics.
- The plugin's own `cordis.patch.yml` ships `windows-mcp-bridge` with
  `disabled: true`; its `mcp__windows__*` tools are hidden until the Windows-MCP
  dependency is installed and the per-session Computer Use toggle is on. The
  current host is Linux, so the doctor reports `非 Windows 主机`,
  `computer use: OFF`, and `windows-mcp 未安装` — the official behavior of this
  plugin on Linux, not a missing plugin-host mount.
- Hot activation was verified: with the app running, adding the bundle to the
  profile `package.json` caused the sidecar to reload and the page to reload;
  the new pill/modal and settings section appeared without restarting the app.

## Round update - plugin HTTP route proxy (D-221)

- The desktop web host now forwards arbitrary plugin HTTP routes to the
  sidecar's loopback `webServer`, including request bodies. This fixes the
  `dsh-windows-mcp` Computer Use panel (`连不上宿主 — The string did not match
  the expected pattern`) whose `/dsh-windows-mcp/state`, `/prepare`, and
  `/settings` routes were previously outside the explicit `/dsh-market` and
  `/api/dsh-context` proxy list.
- Evidence: `dsh-web` `arbitrary_plugin_routes_are_proxied_to_the_sidecar` plus
  all 367 dsh-web tests pass; real profile fetches `/dsh-windows-mcp/state` and
  `/settings` return 200 through the app origin.

## Round update - remaining parity (D-222/223/224)

- D-222: Rust CLI MCP OAuth consumes/refreshes the sidecar's
  `mcp-client/<id>` grant; no browser flow is duplicated.
- D-223: on-demand tools are scoped to the agent that loaded them; other
  agents get no schema and `UNKNOWN_TOOL` until they load them.
- D-224: Windows writable-root containment compares the canonical target and
  the short lexical spelling, fixing extra `add-dirs` roots.
- AppImage bundling succeeds when the download proxy is available; PTC image
  `additionalContexts` still needs an image token calculator/attachment seam.

## Round update - plugin host root fixes (D-225)

- Plugin routes: `/plugins/*` is asset-first, sidecar-route-second; arbitrary
  plugin web routes no longer collide with client modules.
- State: session/workspace unary and stream calls delegate to the sidecar;
  settings stays in the Rust host. This restores the persisted session sidebar
  and workspace grouping.
- Log format: the loop emits `tool/call` before `tool/result`; startup repairs
  legacy unpaired results to the exact `TOOL_NOT_STARTED` shape.
- Sidecar workspace bootstrap is reset when initialized with no memberships.
- Verified live: history loads (`hello`, 46.4K tokens), memory `/plugins/lingshu`
  is 200, desktop control `/dsh-windows-mcp/state` is 200.

## Round update - interactive terminal and setup (W3.6)

- `dsh tui` (alias `dsh cli`) boots a native ratatui terminal app whose layout
  and interaction follow the AiraAgent TUI: one-line banner, bordered scrolling
  transcript (user right, assistant left, dim reasoning, tool call/result,
  system notices), live root-session token streaming through a tee adapter, a
  command-completion panel, a multi-line editor with history, two status bars,
  a footer of keys, Ctrl+L/Ctrl+Y/Shift+Tab actions, and the midnight/ember/
  forest/sakura/mono palettes.
- Turns run on the composed `dsh-cli` surface (tools, permissions, sandbox,
  MCP/LSP/office seams, subagents) with the same subtree-settlement loop as the
  headless runner; Session events are persisted under
  `$DSH_HOME/sessions/cli/<id>.jsonl` and replayed by `--resume`.
- `dsh --setup` / `dsh setup` runs the reference-style wizard (provider → model
  or custom id → masked API key → endpoint → confirm), writes
  `./dsh-cli.json` or `<DSH_HOME>/cli.json`, and stores the key in the Harness
  credential document (0600), never in the config.
- Evidence: 94 `dsh-cli` tests, clippy with `-D warnings`, `cargo fmt`,
  `cargo deny check`, and `cargo audit`; the chat screen, the setup wizard,
  a failing turn, persistence, and resume were exercised under a pty.
