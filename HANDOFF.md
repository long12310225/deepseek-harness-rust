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
4. `dsh-cli`: headless `--json`, stdin tasks, `--session-id/--cwd/--model/
   --provider`, and the `dsh <profile>` grammar. All curated recorded cases
   pass with `rust-anything app replay . --build target/debug/dsh --case ...`.
5. SDK profile: newline JSON-RPC `initialize`, `session/prompt`,
   `session/wait`, `shutdown`, `session.event`/`session.status` notifications.

Deferred: inbox splicing, permission/sandbox session events in SDK, exact SDK
event ordering, session persistence/resume.

Wave 4 is in progress:

1. `dsh-fs` is complete for the standard set: `read`, `write`, `edit`,
   `apply_patch`, `glob`, `grep`, workspace confinement, and tests.
2. `dsh-shell`/`dsh-jobs`: foreground `bash`, background `run_in_background`,
   `job_output`, `job_kill`, timeouts, cancellation, and tests. Persistent
   bash/PTY remains.
3. `dsh-skill`: `SKILL.md` discovery and the `skill` list/load tool.
4. `dsh-web`: `web_fetch` with URL validation/truncation; `web_search` requires
   a provider and fails explicitly without one.
5. CLI headless and SDK register fs, bash, jobs, skill, and web tools.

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
