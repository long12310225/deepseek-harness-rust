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

## D-018 - Git market/detail cache runs in-process

`crates/dsh-plugin-market::repository_cache` ports the oracle's bare partial
clone cache. Two deviations are deliberate:

- The oracle serializes operations on a repository with both an in-process
  promise chain and a lock file shared across processes (Web and Desktop on one
  profile). The port keeps the in-process async lock only; a second process
  reading the same cache directory is unsupported. The cache directory is
  profile-scoped in every composition that mounts it.
- The oracle lets a non-remote Git command failure escape as a plain error
  (which `readEntryDetail` reports as an internal failure) while its cache seam
  throws `DetailFailure` only for repository outcomes. The port's
  `RepositoryCache` trait returns `DetailFailure`, so a local command failure
  (missing ref, disk error, timeout of a local command) is reported as
  `DetailFailureReason::Invalid` with the Git diagnostic. Remote fetch failures
  keep the oracle's `network`/`denied` classification.
- Eviction skips the repository whose lock is held, so a repository larger than
  the whole cache budget is not deleted in the middle of its own read; the next
  eviction pass retries it after the operation ends.

Git index bodies (`git+https`/`git+ssh`) now read through the same cache;
`HttpMarketFetcher::with_git_cache` must be mounted for them, otherwise the
fetcher keeps the explicit "Git index reads require the mounted repository
cache" refusal.

## D-019 - Read-aloud TTS registry ownership

`dsh-text-to-speech` ports the provider registry and `dsh-read-aloud::service`
the Remote controller. Two deviations are explicit:

- `configure` validates the selected provider and voice and stores the choice
  in memory. The oracle persists it through the settings service and its profile
  entry; that entry is composed by the host (Wave 7/8), so persistence stays a
  host wiring step. A host that mounts settings writes the same `voice` field
  and calls `configure`.
- A `RegistrationHandle` owns the provider registration but dropping it does
  not withdraw the provider, matching the oracle's disposer function. Explicit
  `dispose` (or registry disposal) cancels the provider lifetime and joins its
  calls; a lost handle therefore leaves the provider registered until the
  registry is disposed.
- Providers stream into a bounded `mpsc` channel and must stop when the sink
  closes; the registry turns a returned classified error into the terminal
  stream error. This replaces the JS async-iterator contract with the same
  observable chunk order and failure class.

## D-020 - DeepSeek TTS reads credentials through a seam

`crates/dsh-text-to-speech-deepseek` ports
`packages/experimental/text-to-speech-deepseek`. The provider reaches the
credential layer through `SynthesisAuthorizer`, which `DeepSeekAuth`
implements, instead of depending on a mounted account service in its
constructor. The oracle's order, configured checks, unresolved diagnostics, and
`api-key-invalid` mapping are preserved.

- **Release seam.** `DeepSeekAuth::authorize` returns the crate's own
  `DeepSeekAuthorization`; the port maps it to `AuthorizedCall` (endpoint,
  headers, revocation signal, rejection closure) so another host or test can
  supply authorization without a credential store. The account branch keeps the
  oracle's "reject the sign-in on HTTP 401" callback.
- **Cancellation.** The oracle merges the caller's `AbortSignal` with the
  credential's revocation signal. The port selects on both directly
  (`request::stopped`) rather than spawning a merge task, so no signal task
  outlives the request.
- **Transport wording.** Network and HTTP-client failures are rendered with the
  Rust client's message and first source, for example `error sending request for
  url (...) (client error (...))`. The oracle renders Node's
  `fetch failed (<cause>)`; the classification
  (`service-unavailable` and the `Cloud synthesis request failed:` prefix) is
  unchanged. The client refuses redirects; a `3xx` is reported as a transport
  failure, matching `fetch(..., {redirect: 'error'})`.
- **Availability ownership.** `DeepSeekRegistration` wraps the registry handle:
  `dispose` stops the credential availability source before withdrawing the
  provider, matching the oracle plugin's disposer. The availability source still
  starts unavailable and publishes only settled inspections.

## D-021 - Read-aloud reads the current Session artifact

`SessionReplies` serves the read-aloud controller from the host's
`SessionSource` instead of the oracle's live-session flush followed by a
persistence `open` read.

- **Flush is a source hook.** `SessionSource::flush` defaults to a no-op, so the
  in-memory and durable directories need no change. `SessionReplies` calls it
  before every reply read, and a future live Agent source overrides it to commit
  its newest events, matching the oracle's flush-before-open ordering.
- **Whole-log adaptation.** The reply lookup windows the artifact in memory
  (`StoredEvent` vectors) rather than issuing storage reads per window. The
  windowing and cancellation rules are unchanged; only the backing read is
  cheaper for the in-memory directory.
- **Stream lifecycle.** Read-aloud streams are producer tasks on the mux. They
  are cancelled by the client's `end`/`cancel`, by socket close, and by server
  shutdown, and they report a classified `readAloud/*` error as the terminal
  frame without an `end`.

## D-022 - STT recognition server runs inference off the async runtime

`crates/dsh-speech-to-text::server` ports the worker's loopback HTTP contract
with two deliberate implementation choices:

- The synchronous `Transcriber` runs on `spawn_blocking`, so a long native
  inference does not stall the worker's HTTP runtime. The oracle calls it
  directly in the Node request callback; the observable response and error
  shapes are unchanged.
- `RecognitionServer` owns the spawned `axum::serve` task and aborts it on
  `shutdown` or drop. The process exits when its main task ends, matching the
  oracle's process-lifetime listener without a graceful-close wait.

## D-023 - Upstream skill archives use flate2 and tar

`crates/dsh-upstream-skills` adds `flate2` and `tar` rather than calling an
external `tar` binary. Extraction stays in process, applies the oracle's path,
type, duplicate, size, and license checks before writing, and never extracts
links or special files.

- **Lossy path text.** Archive entry paths are read through
  `Path::to_string_lossy`; a path that is not UTF-8 becomes a replacement-char
  path and then fails the segment checks or the keep comparison rather than
  being extracted under unexpected bytes.
- **Synchronous writes.** `write_files` uses `std::fs` rather than async file
  I/O. It runs in the host's download task and writes only the already verified
  kept files.

## D-024 - Bounded archive downloads

`fetch_archive` retains the compressed response and then extracts in memory
instead of streaming the archive into the parser. The retained bound is
`clamp(max_bytes * 16, 8 MiB, 64 MiB)`, where `max_bytes` is the pinned kept
size. This keeps the port's memory use bounded for a hostile or broken
response while still allowing compression ratios well above typical skill
sets; a full streaming bridge can replace it without changing the public
result. One prefix's timeout is applied per attempt, and caller cancellation
is checked before the request, while reading the body, and before trying the
next prefix.

## D-025 - File-drag requests use JSON byte arrays

The desktop IPC in the oracle transfers a `Uint8Array` through Electron's
structured clone. The Tauri bridge is JSON, so `request_of` accepts `bytes` as
an array of `0..=255` integers. A future binary IPC carrier can add a base64
form without changing the naming or resource validation.

Filename suffixes come from `mime_guess`, whose database gives the preferred
extension and the compatible-extension set. The oracle uses the JavaScript
`mime` package; both agree on the tested common types, and the port's rule is
unchanged: explicit suffix wins, a compatible suffix survives, a known
conflicting suffix is replaced, and an unknown MIME type never rejects a name.

## D-026 - Drag exports use a shared inner state

`DragFiles` holds its state behind one `Arc<Inner>` with a `std::sync::Mutex`
and a `Notify` rather than a `tokio::sync::Mutex`. Locks are held only for map
and counter updates, never across filesystem awaits, and `dispose` waits for
in-flight `prepare` calls through the counter/notification instead of tracking
join handles. A prepare future the caller drops is cancelled; callers awaiting
export creation are the ones the shell tracks, matching the IPC handler's
awaited write. Removal is idempotent and best-effort in `dispose`, as in the
oracle's cleanup pass.

## D-027 - Borrowed file identity uses the platform metadata available

The oracle compares Node `Stats` fields. The port compares file type, byte
size, modified and created times, then on Unix device, inode, ctime, and ctime
nanoseconds. A non-Unix build compares only the portable fields, because Rust's
standard metadata has no file identifier there; a future Windows build can add
the volume/file index from `std::os::windows::fs::MetadataExt`. The digest
check is still authoritative for content, and the before/after comparison only
rejects a file that changed while it was hashed.

## D-028 - STT readiness reads a stream, not a subprocess handle

`read_ready` takes any `AsyncBufRead` instead of the oracle's subprocess stdout
event target. This keeps the frame parser independent of the process host and
testable with an in-memory reader. The oracle races readiness against the
child's exit and appends its stderr tail to the failure; the port reports EOF as
`Speech worker exited before readiness`, and the future process host can read
the retained stderr tail when it composes the message. `read_transcript` retains
at most `limit` body bytes before delegating to the existing parser.

## D-029 - Upstream entry frontmatter uses serde_yaml_ng

The oracle parses the entry's YAML frontmatter with the `yaml` package. The
port uses the workspace's `serde_yaml_ng` and accepts only the fields it reads,
matching the oracle's behavior of ignoring additional mapping members. A
malformed mapping, a missing frontmatter block, a non-string name/description,
an invalid skill name, or an empty description all produce the same diagnostic,
with the provider name and entry path.

`read_entry` is synchronous because it reads one small packaged file during
registration; the download path remains asynchronous.

## D-030 - STT queue uses a fair mutex gate

The oracle chains jobs onto a promise `tail`. The port uses a
`tokio::sync::Mutex` guard, whose lock queue is FIFO, to serialize work while a
counter enforces `maxPending`. Admission increments the counter before waiting
for the gate, so a queued job counts toward the bound exactly like the oracle's
`pending`. A cancelled waiter decrements the counter and never acquires the
gate. Idle cleanup is a spawned task that rechecks the pending count and
provider lifetime before running, so a job admitted after the timer starts
suppresses the cleanup even if its abort races the spawn.

`idle_timeout: None` models the oracle's `idleTimeoutMs <= 0` case, where no
cleanup is scheduled.

## D-031 - Inference uses one absolute deadline

`transcribe_http` computes one `Instant` and applies `sleep_until` to both the
request send and the transcript read, so the configured inference timeout bounds
the whole call rather than each phase. The timeout text is the oracle's
`SPEECH_INFERENCE_TIMEOUT after {ms}ms`. Cancellation is checked before the
request and during the read; dropping the read future closes the response body.

The port does not stop the worker on an inference failure itself; that belongs
to the yet-to-be-ported worker host, which owns start/stop and publishes the
standby transition.

## D-032 - Upstream registration receives its cache paths

The oracle resolves the shared cache through `dshCachePath` and a profile's pin
directory through the profile context. The port takes both as explicit
`LocationRequest` inputs (`cache_root`, `profile_pins`) so this crate stays
independent of the launcher's home-path policy and can be tested with temporary
directories. A configured `skillsDir` is resolved against the current directory
and lexically normalized, matching `path.resolve` for the paths a plugin
supplies; its existence is checked, as in the oracle.

## D-033 - Upstream publish renames a hidden sibling staging directory

`publish` follows the oracle's staging/rename protocol so a reader never sees a
partially written pin. The staging name is `.<pin>-<uuid>` beside the
destination. The write is synchronous (`std::fs`) inside the async function: the
files are already in memory and the copy is small; a future streaming writer can
move it to blocking I/O without changing the protocol. A failed rename is
treated as success only when the destination is now a directory, matching the
oracle's "another process published first" rule.

Pruning is synchronous and best-effort per pin; it returns only a directory-read
failure, while each removal failure is handed to the caller's warning callback.

## D-034 - Registration installs are serialized through a gate

The oracle joins a running download and starts a new one after failure. The port
serializes `install` with a `tokio::sync::Mutex` gate and rechecks `installed`
after acquiring it, so concurrent installers of the same registration do one
download and the rest return with the files in place. Caller cancellation is
checked before waiting for the gate and again inside `download_skill_set` and
`publish`.

`UpstreamLocation::configured` records whether a configured `skillsDir` supplied
the directory, letting `install` reproduce the oracle's "skillsDir is no longer
a directory" refusal without re-resolving the path. Prune failures are warned
per pin; only reading the pin directory fails the install.
