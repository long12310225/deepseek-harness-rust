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
