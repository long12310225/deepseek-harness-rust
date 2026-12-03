# Decisions

Append-only record of choices that constrain later work.

## D-001 - Delivery shape

Tauri 2 desktop app plus `dsh --profile headless`, `dsh --profile sdk`, and
`dsh --profile sdk-minimal`. No standalone `dsh web`, no ACP, no Electron.

## D-002 - Pinned upstream sources

- `deepseek-harness` @ `841f76d3c51966375ebed9b25512ebce4ac02079` (read-only oracle)
- `rust-anything` @ `cca76873d2c3bd7a5becbb8f7e522588ff59aa07`

## D-003 - UI reuse

Keep the original React 19 + Vite web client. Vendor `apps/web` plus its
workspace dependency closure and serve its `dist/` from the Rust web host over
loopback. Do not scaffold Leptos.

## D-004 - Plugin compatibility boundary

Plugins run in the Node sidecar on original Cordis. Rust exposes services,
events, tools, and commands over newline-delimited JSON-RPC. Rust types never
cross into the JS host.

## D-005 - Session source of truth

Session format is the only model-visible context. The current writer is V4;
read V0-V4, write V4, never overwrite committed generations. `deriveMessages()`
is the single source of model history.

## D-006 - Host bootstrap seed

Bootstrap the Rust host service inventory from
`packages/bundle/sdk-minimal/cordis.patch.yml`, then add desktop/web rows.
Do not start from the 570-line base bundle.

## D-007 - Platform order

macOS (arm64/x64) and Linux x86_64 first; Windows x64 is wave 11. Unsupported
platform paths are explicit disabled rows with a reason, never silent drops.

## D-008 - Linux build environment

Installed Tauri 2 Linux build dependencies on this host: `libwebkit2gtk-4.1-dev`,
`libgtk-3-dev`, `libayatana-appindicator3-dev`, `librsvg2-dev`, `patchelf`,
`libxdo-dev`. `bwrap` is present. Landlock availability is still unverified.

## D-009 - Node toolchain

The upstream oracle requires Node `^24.22.3 || >=26.13.1`; the system Node is
22.22.1. Use a local Node 24 toolchain for oracle builds and sidecar work
rather than changing the system Node. Record the exact version in
`.kilo/TOOLS.md`.

## D-010 - Frontend vendoring mode

Vendor source at the pinned commit, then build once and commit `dist/` for
Tauri. Treat any source change as a vendored patch, never a rewrite.

## D-011 - MSRV raised to 1.89 for Tauri and SQLite security updates

The plan started at MSRV 1.85. `cargo deny` reports RUSTSEC-2026-0009 (`time`
0.3.45) and RUSTSEC-2026-0194/0195 (`quick-xml` 0.38.4 via `plist` 1.8.0).
The patched releases (`time` 0.3.47, `plist` 1.10.5) require Rust 1.88.
`cargo audit` then reported RUSTSEC-2026-0459 (SQLite CVE-2026-119375 via
`libsqlite3-sys` 0.35.0); the fixed `rusqlite` 0.43 / `libsqlite3-sys` 0.40
requires Rust 1.89, so the workspace MSRV is 1.89. Do not silence these
advisories; keep the fixed versions.

## D-012 - Session migration oracle from published packages

The source monorepo does not build its host libraries out of the box and the
bundled `dsh` CLI does not expose the session format APIs. The published
`@deepseek-ai/dsh-session-format-*@0.2.3-alpha.3` packages do. Use them to
generate `compat/fixtures/sessions-expected-v4/` for every V0-V3 fixture, then
compare the Rust migration against that corpus. Snapshots tokenize `{{cwd}}`
and `{{tools}}`; the oracle substitutes an absolute cwd and either the
`tool-schemas.expected.json` initial set or a one-tool fixture, then
re-tokenizes before writing the expectation. Never relax a mismatch.

## D-013 - App-case recordings normalize the carrier's crash framing

`rust-anything app record` captured the oracle's uncaught-exception output
verbatim, so 117 of the 196 trap cases asserted `file:///…` source headers,
stack frames with build-specific line numbers, and the `Node.js vX` trailer:
none of it is product behavior, none of it can be reproduced by a Rust binary,
and the paths name the recording machine. App cases are recorded and replayed
through `compat/oracle/case-run.mjs`, which removes that framing from stderr on
both sides (`DSH_CASE_BIN` names the command to run) and keeps the diagnostic
itself. The corpus is re-recorded on the Windows host with the `app-cwd`
normalizer for the harness's per-run temporary workspace path; the oracle
reproduces the recording 211/211. Do not edit a recorded case by hand.

## D-014 - Local oracle runtime on the Windows host

The host's `D:\.nodejs` executables are corepack proxies; `npx @deepseek-ai/dsh`
and `pnpm` fail there ("Node.js v27.0.0-alpha.0.2.0 is not installed"). The
oracle runs from `tools/oracle/node_modules/@deepseek-ai/dsh/lib/bin.js` under
the real `D:\nvm\v24.22.1\node.exe`, and the pinned
`@deepseek-ai/dsh-llm-mock-server@0.2.3-alpha.3` (success text
`Hello from mock.`) from `tools/mock-llm/serve.mjs` on port 8000. Both packages
are installed with plain `npm install` and are not vendored.

## D-015 - Tools reach the session through a shared handle

`dsh-session` exposes `SessionHandle` (`Arc<Mutex<SessionStore>>`) and
`dsh-tools::ToolContext` carries `session: Option<SessionHandle>`. Every
model-visible event a tool produces (for example `todo/write`) is appended
through that handle inside `execute`; the agent loop passes the agent's own
handle into the context. Locks are short and never held across an `.await`.

## D-016 - Preset sandbox wiring and the Windows degradation

`dsh-cli::permission::SandboxSetup` is the one place a selected preset becomes
enforcement. It builds the per-call `SandboxExecutionPolicy` (the workspace root
plus every `--add-dir` grant, canonicalized like the fence's own derivation), and
mounts the host's `LocalSandboxProvider` for the shell. `read-only` and
`workspace-write` also fence the filesystem tools with
`SandboxWriteFence::fixed(policy)`; `danger-full-access` leaves both unfenced
(the shell still receives its policy, which resolves unconfined and reports
`sandbox.mode = danger-full-access`, matching the oracle's canonical result).

- The fs and shell tools get the same `--add-dir` roots, so "the write tool
  cannot write /tmp but bash can" cannot arise from this wiring.
- The policy is mounted as a `FixedSandboxPolicy`, not a per-session resolver:
  the port pins the preset for the run (`permission/preset` + `sandbox/mode`
  are log-only), and no session-scoped mode override exists yet. A later
  session-mode unit can replace the resolver without touching the tool.
- The bash tool advertises `sandbox_permissions`/`justification` exactly when a
  sandboxing executor is mounted (the oracle's `ctx.shell.sandboxMode` rule),
  and a request is resolved through `dsh_permissions::escalation::
  approve_escalation` over the composition's `ApprovalService`. Repeating the
  standing mode stays a no-op; widening is one-shot and audited. The mounted
  policy resolver is required: a provider without one refuses the composition
  instead of running unconfined.
- Remaining oracle deviation: the filesystem tools do not yet advertise or
  resolve escalation (writing files under a wider approved mode is a separate
  per-call policy seam in `dsh-fs`). `SandboxWriteFence` therefore keeps
  `escalation_advertised = false`, so an `FS_SANDBOX_DENIED` carries the shared
  marker without a retry hint the schema cannot honor. Owner: a future
  fs-escalation unit (W5.4 follow-up).

Windows has no ACL restricted-token rung in this port (W11.1), so the sandbox
chain is empty there. A confined preset (`read-only`, `workspace-write`, and the
`workspace-write` default) therefore selects an explicit, documented
degradation: no provider, no fence, and no escalation fields, i.e. exactly the
pre-wiring unconfined behavior. When — and only when — a tool actually ran, the
CLI prints one stderr line:

`dsh: warning: this run selected a confined sandbox preset, but the Windows ACL
restricted-token rung (W11.1) is not ported, so the file tools and bash ran
unconfined; see DECISIONS.md (D-016)`

The "a tool ran" gate (`tool/result` in the session log) keeps the recorded
app-case corpus byte-identical: its 211 cases invoke no tool, so no case gains a
stderr line. `danger-full-access` never degrades (it promises no boundary), and
POSIX hosts never degrade — a missing backend there still fails closed with
`SANDBOX_UNAVAILABLE` at execution time.

## D-017 - The Windows rung is ported: ACL restricted token + ConPTY

D-016's Windows degradation is retired. `crates/dsh-sandbox` now carries the ACL
restricted-token rung and `crates/dsh-terminal` runs Windows persistent shells on
a real ConPTY. The oracle is
`packages/sandbox/sandbox-windows-acl` (token/ACL/runner/grant), the win32 chain
of `packages/sandbox/sandbox-local`, `packages/subprocess/win32-process` (spawn),
`packages/subprocess/subprocess-local` (node-pty ConPTY), and
`packages/shell/pwsh-local/src/resolve.ts` (shell resolution).

### The confinement contract

- **Token.** A `WRITE_RESTRICTED | DISABLE_MAX_PRIVILEGE` restricted token built
  from the current process token, whose restricting-SID list is
  `[logon SID, EVERYONE]` under `read-only` and
  `[logon SID, EVERYONE, workspace SID, temp SID]` under `workspace-write`. The
  logon SID plus `EVERYONE` are the keep-alive group (without them early DLL init
  dies with `0xC0000142` and CNG fails). `Authenticated Users`, `INTERACTIVE`, and
  `LOCAL` are absent from both lists, closing the CIM/WMI and `Public` tree
  escapes. The token is lowered to Low integrity (`S-1-16-4096`), and its default
  DACL gains one full-access ACE for a restricting SID so newly created objects
  (stdio pipes, sync objects) pass their own write check.
- **Write roots.** Each granted directory gets three edits in ONE
  `SetNamedSecurityInfoW` call: the capability-SID allow ACE with mask
  `(FILE_GENERIC_WRITE | DELETE | FILE_DELETE_CHILD) & ~STANDARD_RIGHTS_WRITE`
  (`WRITE_DAC`/`WRITE_OWNER` excluded, so a confined child cannot rewrite the
  allowlist), a Deny ACE removing the ambient `FILE_DELETE_CHILD` right from
  `EVERYONE` (container-inherited only), and an inheritable Low no-write-up
  mandatory label. The exact ACE + deny + label together are the idempotent skip,
  so a re-grant does not re-propagate the tree. Grants are read-merge-write under
  an exclusive per-path `LockFileEx` lock at
  `<temp>\dsh-acl-locks\<sha256(lowercased path)[..16]>.lock`.
- **Capability SIDs.** `workspaceWriteSid(root) = S-1-4-x-y` derived from
  SHA-256 of the canonical workspace path (one identity per workspace per
  machine, so the workspace ACE is a cross-session reuse cache);
  `tempWriteSid(dir) = S-1-4-x-y-1` from SHA-256 of `"temp\0" + dir`, so sibling
  sessions sharing a workspace cannot enter one another's private temp tree.
  Standing workspace ACEs are never revoked (the reuse cache); private-temp ACEs
  are revoked when the provider is dropped.
- **The /tmp equivalent.** `workspace-write` grants the workspace root plus a
  private temp directory (`<TEMP>\dsh-<random>`, its own SID); the runner rewrites
  its own `TMP`/`TEMP` to it before spawning, so the child inherits it. The
  ambient temp root is never granted. A temp root inside the workspace is refused
  before any ACL change with `SANDBOX_INVALID_TEMP_ROOT`.
- **Launch.** The seam spawns `windows-acl-run` (a `[[bin]]` of `dsh-sandbox`,
  resolved beside the running executable — never through `PATH`), which creates
  the token and starts the wrapped argv with the caller's inherited stdio inside a
  kill-on-close Job, then mirrors the child's full-width exit code. The argv
  contract is the oracle's:
  `[runner, --workspace <dir>, --temp <dir>, --mode <m>, [--write-sid <s>, --temp-write-sid <s>], -- <argv…>]`.
  With both SIDs the caller owns the DACLs (`manage_dacls = false`); without them
  the runner creates, grants, and removes its own private temp child directory.
- **Facts and failure texts.** `SandboxEnforcement::Partial` — the oracle's
  `STATIC_ENFORCEMENT['windows-acl']`, never `Full`: `EVERYONE` stays in both
  lists, NTFS hard links alias a granted file to a path outside the workspace,
  reads stay unconfined, and an AppContainer-ACL'd tree is unreadable to the
  Low-integrity child. Denial dialect: `access is denied`, `access to the path`,
  `permission denied`, `operation not permitted`. Runner failure is exit-gated on
  `127` with the fatal line `windows-acl-run: `. Preparation failures carry the
  oracle's texts and codes: `SANDBOX_PREPARATION_FAILED` (with the four step names
  `workspace and temp directory resolution`, `workspace grant`, `private temp
  directory creation`, `temp grant materialization`) and `SANDBOX_INVALID_TEMP_ROOT`.
  Every path fails closed; nothing falls back to an unrestricted spawn.

### Chain wiring

`SandboxPlatform::chain()` returns `[Runner::WindowsAcl]` for Windows, so
`select_runner`/`build_confined_wrap`/`LocalSandboxProvider::confine` produce the
runner wrap, and `SandboxSetup` in `dsh-cli` now degrades only when
`platform.chain().is_empty()` instead of whenever the platform is Windows. On
Windows a confined preset therefore mounts the provider and the filesystem fence;
the D-016 warning is replaced by `NO_SANDBOX_RUNG_DEGRADATION`
(`…but this platform has no sandbox backend rung…`), which only a chain-less
platform can print. A Windows host whose `windows-acl-run` is missing still fails
closed with `SANDBOX_UNAVAILABLE` at execution time rather than running
unconfined.

### ConPTY terminal

`PtyBackend` now allocates a real ConPTY on Windows through `portable-pty` and is
registered as the persistent shell's `shell` backend whenever an interactive bash
is resolvable (on this host the WSL `bash.exe`), so working directory, exported
environment, functions, and aliases persist in one live shell instead of the
per-call state-carry emulation. Additions that made it usable:

- terminal-protocol replies (`ESC[6n` → `ESC[1;1R`, primary/secondary DA), without
  which ConPTY holds the child's output waiting for a cursor-position report;
- the oracle's streaming sanitizer (`TerminalSanitizer` + `normalizeTerminalText`)
  so scrollback text carries no CSI/OSC noise;
- runtime `resize` on the backend session and the service (the oracle's
  subprocess terminal `resize`), plus the existing kill-through-`close`.

`state-carry` remains the backend when no interactive bash exists (and stays
registered as `pipe`), which is the only remaining degradation on Windows.

### Windows shell resolution

Ports the oracle's `resolvePwshPath`: explicit `pwshPath` → `%ProgramFiles%\
PowerShell\7\pwsh.exe` → `PATH` entries → `%SystemRoot%\System32\
WindowsPowerShell\v1.0\powershell.exe` → bare `pwsh`. No `pwsh` terminal backend
is mounted: this port's persistent shell speaks bash's command envelope
(`printf`, `eval --`, `$?`), so a PowerShell/Cmd shell would break the tool's
contract; `interactive_pwsh()` keeps the resolution for a future pwsh tool.

### Remaining degradation and gaps

- **Packaging (W11.2).** `windows-acl-run.exe` must ship beside `dsh.exe`. It is
  built from `crates/dsh-sandbox` (`[[bin]]`), but no installer copies it yet; a
  host without it fails closed instead of confining.
- **ConPTY is outside Job containment.** A ConPTY child is not a member of the
  subprocess seam's kill-on-close Job (the oracle's own warning), so a killed
  terminal session terminates the shell process directly, not an arbitrary
  descendant tree.
- **No console isolation and no AppContainer mode.** Children share the host
  console; the rung is a write-restriction, not an AppContainer/package-SID
  sandbox.
- **Reads, network, and process visibility stay unconfined** — inherent to
  restricted tokens, and part of why the rung reports `partial`.
- **Filesystem-tool escalation is still absent** (D-016's remaining deviation):
  `SandboxWriteFence::escalation_advertised` stays `false`; the Windows fence is
  the same path-based fence as POSIX, and process writes are governed by the token.
- **Prompt/readiness is quiescence-based.** The port does not emulate a screen
  (the oracle feeds `@xterm/headless`); a send settles on output quiescence, top
  level exit, or the caller's deadline.
- **`canonical_path` spelling.** Windows capability SIDs derive from the port's
  own canonical root spelling (`\\?\`-prefixed), which is self-consistent: the
  grant and the token always agree, but two different spellings of one workspace
  derive two identities (self-healing, one extra tree propagation).
