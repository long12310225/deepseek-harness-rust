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

## D-035 - Skill registry port is global-layer only

`crates/dsh-skill` ports the provider registry of
`packages/skill/skill/src/index.ts` with one global layer.

- **Scope layers are deferred.** The oracle files a registration into the
  calling context's scope layer and merges the viewing scope's chain over the
  global layer; the port has no `dsh-scope` yet, so every registration and read
  uses the global layer. Rank, registration order, local order, duplicate
  first-wins, caching, and invalidation are unchanged within that layer. A later
  scope unit can add layers without changing the provider contract or the
  upstream adapter.
- **Locators are a closed enum.** The oracle's `locator` is `unknown` and
  `metadata` arbitrary. The port uses
  `SkillLocator::{Opaque(String), Runtime(Box<SkillDefinition>)}` so a runtime
  candidate can be loaded without downcasting; provider candidates use an opaque
  string and ignore it when they return their own definition, as the upstream
  provider does. Metadata is `serde_json::Value`.
- **Registrations dispose explicitly.** `SkillProviderRegistration` and
  `RuntimeSkillRegistration` have `dispose`; dropping a handle does not remove
  the contribution, matching the oracle's disposer-function contract. This lets
  `SkillRegistry::discover` compose the filesystem provider for the registry's
  lifetime without retaining a handle.
- **Cancellation is a code.** A lookup uses `CancellationToken` and reports
  `CANCELLED`; the oracle rethrows the `AbortSignal` reason, which has no Rust
  equivalent here.
- **Upstream adapter.** `dsh-upstream-skills` now depends on `dsh-skill`.
  `register_upstream` starts the oracle's load-time download, `start_with`
  bridges the registration's control token to the download and invalidates the
  catalog when it settles, and `UpstreamSkillHandle::dispose` withdraws the
  provider and cancels the download. The handle's `install` joins the download
  and invalidates after success; cancelling a caller waiting behind an existing
  background download still does not abort that download, a pre-existing
  deviation of `UpstreamRegistration::install` recorded with that unit.

## D-036 - LSP startup composition uses a JSON table seam

`dsh-lsp` ports the `lsp-stdio` configuration table and provider registration;
the host supplies the table through `DSH_LSP_CONFIG`.

- **Seam.** The oracle's Cordis profile gives `lsp-stdio` a `servers` table at
  load. The port has no profile plugin loader yet, so `dsh-cli` reads the same
  JSON document from `DSH_LSP_CONFIG`, like `DSH_MCP_CONFIG` and
  `DSH_COMPACTION_CONFIG`. A future profile loader can hand the document to
  `LocalLspServers` without changing the composition path.
- **Defaults and validation.** `LocalLspConfig` deserializes camelCase with a
  container-level default, so a missing field takes the oracle default. The
  `servers` member itself is required; a malformed document is
  `LSP_INVALID_CONFIG` with `lsp-stdio: invalid config: …`, an empty table,
  empty id, or out-of-range bound keeps the oracle's `lsp-stdio:` diagnostic.
- **All-or-nothing setup.** Every entry is validated and every executable
  resolved before any route is published. A registry conflict releases the
  routes installed so far. The oracle does this through one Cordis effect; the
  port's `LocalLspComposition` holds the registrations and disposes every
  provider on `dispose`.
- **Executables.** Explicit paths now require a regular file with a Unix execute
  bit and otherwise report `is not an executable file`; PATH candidates that are
  not executable are skipped. Windows keeps the existence check because it has
  no executable mode bit.
- **Prompt text.** `dsh-cli` appends `LSP_PROMPT_TEXT` when the tool is mounted.
  The oracle registers a named system-prompt section with an order and
  retirement text; the port's string builder has no section registry yet, so the
  text is appended after the delegation/Team guidance and before MCP
  instructions.

## D-037 - Document tool core uses typed formats and JSON content blocks

`crates/dsh-tool-document` ports the pure `tool-document` modules before the
Office kit and tool registrations.

- **Typed format enums.** `OfficeConversionFormat`, `OfficeRecalculationFormat`,
  `DocumentRenderer`, and `OfficeToolName` are Rust enums with the oracle's wire
  spellings. The tool schema can reject an unknown format before runtime checks;
  the checks still produce the oracle's `INVALID_ARGS` text for cross-parameter
  rules the schema subset cannot express.
- **Argument errors.** `args_error` builds `ToolError { code: "INVALID_ARGS" }`
  with `invalid arguments: <violations joined by "; ">`, matching
  `ToolArgsError`. `check_parameter_names` iterates the JSON object in insertion
  order (`serde_json` uses `preserve_order`), so the first undeclared key is the
  one reported.
- **OfficeKit code mapping is string-based.** The office-kit crate does not
  exist yet, so `tool_error_code_for_kit_code` accepts the oracle's wire string
  and answers `None` for an unknown value rather than inventing a class. Once
  the kit lands it can expose the typed code and delegate here.
- **Content is `Vec<Value>`.** The port's `ToolOutput` carries JSON content
  blocks, so the projections emit the oracle's `{type:"text"}` /
  `{type:"image", attachment:{…}}` shapes directly instead of the typed LLM
  `ContentBlock`; the field names and ordering match the oracle.
- **Deferred.** The Office kit output store/queue/engines and the tool
  registrations with skill activation are W9.3bh/W9.3bi.

## D-038 - Office kit output store is async and uses typed cancellation

`crates/dsh-office-kit` ports the output store and bounded reads before the
queue/engines.

- **Construction is async.** The oracle's constructor starts a sweep promise
  that saves await; `OutputStore::new` is async and completes the sweep before
  returning. The first save therefore sees the same swept state, and a sweep
  failure is warned rather than failing construction.
- **Timers are detached.** Each save spawns a detached Tokio sleep task holding
  a `Weak` to the store; on expiry it removes the path if the store is still
  alive. Removing an entry does not abort the sleeping task (aborting the
  current task would cancel its own state update); the task wakes later and
  finds no entry. `dispose` waits for in-progress removals through a pending
  counter + `Notify`, not through timer cancellation.
- **No `O_NOFOLLOW`.** The nix dependency is built without the flag feature, so
  the port rejects links with `symlink_metadata` and the opened file's metadata
  instead of an open-time flag. This leaves the same observable behavior for
  the tested cases, but a link swapped in between the metadata check and the
  open is not rejected by the kernel.
- **Codes outside the oracle vocabulary.** Cancellation uses `cancelled` and raw
  filesystem failures use `io`; consumers translate them. The eleven classified
  OfficeKit codes keep the oracle spellings and messages.
- **Bounded reads use a blocking worker.** `read_output` runs the
  open/stat/chunked-read sequence on `spawn_blocking` and re-checks the
  cancellation token between 64 KiB chunks; the oracle reads asynchronously.
  The growth/shrink checks and PDF/PNG validation match the oracle order.
- **Failure injection is test-only.** A `#[cfg(test)]` flag makes directory
  removal fail so the budget-retention/retry path is covered without mocking
  the filesystem.

## D-039 - Office queue uses async traits, boxed draining, and shared format enums

`crates/dsh-office-kit::queue` ports the conversion queue before the engines.

- **Shared vocabulary.** The conversion/recalculation format and renderer enums
  and the queue request/result types live in `dsh-office-kit::types`;
  `dsh-tool-document` re-exports the three format enums instead of keeping a
  second definition. This matches the oracle's package direction.
- **Async traits.** `OfficeKitSource::read` and `OfficeConverter::convert` are
  `async_trait` methods taking a `CancellationToken`. The oracle uses
  `AbortSignal`; the port reports cancellation as the `cancelled` OfficeKit code
  and consumers translate it.
- **Boxed drain.** The queue's drain path spawns job tasks that, on completion,
  schedule another drain. A plain recursive `async fn` produces a cyclic opaque
  future type that the compiler cannot prove `Send`, so `drain` returns
  `Pin<Box<dyn Future<Output = ()> + Send>>`; job tasks live in a `JoinSet`
  behind a mutex, and `dispose` takes the set and joins it.
- **Reader delivery.** Each reader owns a `oneshot` receiver; job completion
  sends a cloned result (or the failure) to every remaining reader. A cache hit
  is delivered through a pre-filled oneshot with sentinel job/reader ids that
  cancellation ignores.
- **Operation identity.** Cache source keys and content digests use a
  deterministic `OfficeOperation::identity()` string instead of
  `JSON.stringify`; the values are internal to the port.
- **No finished state.** Jobs are removed from the job map when they settle or
  are failed; there is no separate `Finished` state to leave behind.
- **Deferred.** Poppler/LibreOffice execution and the provider cache (W9.3bj),
  and the tool registrations/activation (W9.3bk).

## D-040 - Poppler runs over a private temp file and bounded stdout

`crates/dsh-office-kit::poppler` ports the Poppler renderer before the
LibreOffice engine.

- **Private temp file instead of binary stdin.** The port's `dsh-subprocess`
  seam accepts text stdin with collected binary-lossy stdout; Poppler needs
  binary PDF input. The renderer writes the authorized PDF to a private
  `NamedTempFile` (0600, removed when the call ends) and passes its path to
  `pdfinfo`/`pdftoppm`. The oracle streams the PDF through stdin so the
  execution world never touches a host path; the port's Poppler runs locally,
  so the path is acceptable. A future binary-stdin seam can remove the file
  without changing the renderer's selection/limit logic.
- **Bounded collected stdout.** `pdftoppm` output is read into memory up to the
  request's remaining byte budget; exceeding it returns `output-too-large`
  without waiting for the process (the child is killed on drop). The oracle
  splits PNGs incrementally; the port parses the complete collected stream with
  the same chunk/signature checks and error messages.
- **Sequential stream reads.** Stdout is read to completion, then stderr (small
  and bounded), instead of racing both; this keeps the async state small. A
  process that fills stderr while stdout is still open would block, but Poppler
  stderr is bounded by the capture budget in practice.
- **Deadline and cancellation.** `render_pdf` wraps the whole render in
  `tokio::time::timeout`; cancellation is a `CancellationToken` checked by each
  process run. Children use `kill_on_drop(true)`, so a timed-out or cancelled
  call does not leave Poppler running.
- **Executable lookup.** `resolve_executable` is a local copy of the LSP
  resolver's POSIX/Windows rules (explicit paths must be executable files;
  PATH candidates are probed). A future shared subprocess resolver can replace
  it.
- **Deferred.** The Office kit provider cache and LibreOffice engine (W9.3bl)
  and the tool registrations/activation (W9.3bk).

## D-041 - Office provider targets an engine seam; the native Kit binding is absent

`crates/dsh-office-kit::provider` ports the provider composition around a
`DocumentEngine` seam.

- **Native LibreOffice is explicitly unavailable.** The oracle loads
  `@deepseek-ai/libreoffice-kit` at run time; the port cannot bind that native
  package here. `UnavailableEngine` returns `unavailable` with the oracle's
  install hint, so LibreOffice previews/conversions fail loudly while Poppler
  PDF rendering, queueing, storage, and the tool layer can be exercised. A
  native adapter can implement the same trait later.
- **Compilation is engine-agnostic.** The queue already enforces the
  configured concurrency; the port exposes one shared engine handle instead of
  the oracle's reusable converter slots. A native adapter that needs a pool can
  own it behind the trait without changing the provider or queue.
- **Renderer selection matches the oracle.** A requested backend is checked for
  availability (poppler rejects non-PDF input before any read); without a
  request, configured candidates before the last are tried for availability, and
  the last is used unchecked so its operation reports the real failure. Only the
  engine availability check and `locate_poppler` participate; a backend that
  fails after starting does not fall back.
- **Scratch I/O is a private Host directory.** Inputs are written 0600 into a
  private `tempdir` and removed when the operation returns; engine outputs are
  read through the bounded readers. The oracle shares no file with the engine
  because Kit runs in the same process; the port's seam is process-agnostic.
- **Image containment.** Engine image paths may be relative to the output
  directory; the provider joins and canonicalizes them and rejects anything
  outside (including the directory itself), matching the oracle's
  `relative`/`isAbsolute` guard.
- **Default output directory.** `dsh-home-paths` is not ported, so
  `OfficeKitConfig::default` uses the OS temporary directory; a host must supply
  an explicit absolute `outputDirectory` for durable storage.
- **Not ported.** The interactive editor, `discoverRuntime`, and the remote
  workspace-file preview need host services (editor binding, workspace files,
  fs) that are not in this unit.

## D-042 - Document tools use a configured image mode and local-FS authorization

`crates/dsh-tool-document::tools` ports the three tool definitions before the
CLI mount.

- **Static registration.** The oracle adds the tools after a successful Office
  skill load or a recorded request-header declaration. The port has no
  per-agent dynamic tool set, so the tools are ordinary `Tool` implementations;
  the CLI mount (W9.3bm) decides when to register them. `activation_skills`
  remains in `DocumentToolConfig` for that decision.
- **No attachment service.** The oracle saves rendered PNGs through
  `ctx.attachments` and checks the model's image modality. The port's
  `DocumentImageMode::Omit` returns `MODEL_DOES_NOT_SUPPORT_IMAGES` before
  rendering (matching a model without image input, and the DeepSeek adapter has
  no image support). `Files` writes PNGs to a configured directory with SHA-256
  attachment ids and adds a `path` to the attachment block, an extension the
  port's spill/compaction can use. Both are explicit; no silent image loss.
- **Local-FS authorization.** The oracle uses `fs`/`workspaceFiles`. The port
  canonicalizes the input under the tool working directory, requires a regular
  file, reads one byte, records `len:mtime`, and re-reads with before/after
  version checks. Missing inputs are `FS_NOT_FOUND`, directories
  `FS_NOT_REGULAR_FILE`, and changes `OFFICE_SOURCE_CHANGED`.
- **Output owner.** `ToolContext` has no subagent tree service, so the output
  owner is the configured `output_owner` or the calling session id, falling back
  to `session` for standalone calls. A subagent-root resolver can replace this
  without changing the tool contract.
- **Host paths.** Converted-file paths are the provider's absolute Host paths;
  the oracle translates them into the execution world. The port has no remote
  execution-world mapping, so the `OFFICE_UNSUPPORTED_REMOTE_WORKSPACE` check is
  not applied.
- **Error vocabulary.** Kit codes map through `tool_error_code_for_kit_code`;
  `cancelled` maps to `CANCELLED`; an unclassified `io` failure maps to
  `OFFICE_CONVERSION_FAILED`. The `cannot <verb> "<path>": …` prefix and hints
  follow the oracle.

## D-043 - Document tools mount through env seams; activation is static

`dsh-cli` mounts the ported document tools when `DSH_OFFICE_TOOLS` selects
them.

- **Environment seam.** The oracle composes `tool-document` from the Cordis
  profile. The port has no profile plugin loader yet, so the CLI reads
  `DSH_OFFICE_TOOLS` (switch), `DSH_OFFICE_OUTPUT_DIR` (absolute directory,
  default `$TMP/dsh-office-kit`), and `DSH_OFFICE_IMAGES` (`omit`/`allow`).
  This matches the MCP/LSP/compaction seams and can be replaced by profile
  composition without changing the tools.
- **Static registration.** The tool registry is immutable for a surface and has
  no per-agent add/remove operation. The oracle adds the tools after an Office
  skill load or a recorded request-header declaration. The port registers all
  three when selected; `DocumentToolConfig::activation_skills` is retained for a
  future dynamic activation unit. A resumed Session therefore gets the tools
  whenever the deployment selects them, not only after a recorded declaration.
- **Unavailable engine.** The CLI builds `OfficeKit` over `UnavailableEngine`,
  so conversion/recalculation and LibreOffice image rendering fail with
  `OFFICE_UNAVAILABLE` and the oracle hint; PDF image rendering still uses
  Poppler from PATH. A native adapter can be injected through the same
  `DocumentEngine` seam.
- **Image mode.** `DSH_OFFICE_IMAGES=allow` writes PNGs under
  `<output>/attachments` and returns attachment blocks; the default `omit`
  refuses render with `MODEL_DOES_NOT_SUPPORT_IMAGES`, matching the current
  DeepSeek adapter, which has no image input. No image is silently dropped.
- **Disposal.** The Office surface owns the provider, so `ToolSurface::dispose`
  stops the queue, joins conversions, removes saved outputs, and disposes the
  engine.

## D-044 - Connector CLI runtime uses string kinds/phases and a command seam

`crates/dsh-cli-account` ports the CLI account runtime before the concrete
process executor.

- **Strings instead of TS unions.** `kind`, `phase`, and command identifiers are
  `String`s, so the runtime stays non-generic in those dimensions; the
  connectors map their enums at the boundary. The oracle's compile-time union
  safety is lost, but every value is still compared and reported verbatim.
- **Typed cancellation/busy/disposed errors.** The JS runtime throws plain
  errors and relies on the abort reason. The port uses
  `CliAccountError { code, message }` with `CLI_ACCOUNT_BUSY`,
  `CLI_ACCOUNT_DISPOSED`, and `CLI_ACCOUNT_CANCELLED`; `start` returns an error
  instead of throwing.
- **Observer panics are contained.** `observe` listeners are `Fn() + Send +
  Sync`; a panic is caught with `catch_unwind`, logged as
  `<name>: account observer failed`, and does not stop other listeners or the
  operation. The warning never includes the panic payload.
- **Trusted links.** `offer` parses with `url::Url`, requires `https`, no user
  or password, and a configured host or `.subdomain`; it stores `url.as_str()`
  and clears it on stage and cancellation. Late offers after cancellation or
  settlement return false.
- **Executor seam.** The runtime holds `Arc<dyn CliCommandExecutor>`; the
  concrete streaming process runner is W9.3bo. The control records the command
  before calling the executor and fills the exit code only when the executor
  returns one, so lookup/spawn failures keep a null exit code.
- **Context registration is host-side.** `cli_path_context_text` is ported for
  both dialects, but the system-prompt context registration (named, ordered,
  `ready`-gated) belongs to the CLI host and is not wired here.
- **Locales.** `account_text` consumes caller-provided dictionaries and requires
  an `en` entry for the fallback; the real locale tables are W9.3bo.

## D-045 - Connector CLI executor runs a direct child with streamed lines

`crates/dsh-cli-account::executor` ports the concrete CLI process runner.

- **Direct child, kill on drop.** The oracle uses the subprocess runtime's managed
  range and terminates a whole process group. The port uses `tokio::process`
  with `kill_on_drop(true)` and `child.kill()`; a descendant that inherits the
  pipes is handled only by the 2 s post-exit drain bound, not by a group kill.
  A future managed-subprocess streaming mode can replace this without changing
  the executor trait.
- **Streamed line splitting.** Lines end at `\n`, `\r\n`, or a lone `\r`, with
  `\r\n` split across reads handled by an `after_carriage_return` flag; a line
  longer than the stream's cap is skipped whole. The unterminated rest is
  emitted at stream end.
- **Output caps.** Stdout keeps the first 1 MiB and fails the command when more
  arrives; stderr keeps the last 4 KiB, cut at a UTF-8 boundary. Both caps match
  the oracle constants.
- **Deadline and cancellation.** Commands use the configured deadline or the
  fixed 10-minute user-facing deadline; caller and executor cancellation kill
  the child and abort readers. The post-exit join gets 2 s, after which readers
  are aborted and the accumulated partial output is used.
- **Error codes.** Spawn, timeout, signal/output, and cancellation use
  `CLI_ACCOUNT_SPAWN`, `CLI_ACCOUNT_TIMEOUT`, `CLI_ACCOUNT_OUTPUT`, and
  `CLI_ACCOUNT_CANCELLED`; nonzero exits are returned normally for the caller to
  interpret.
- **Deferred.** The Feishu/WeCom locale dictionaries and skill providers are
  W9.3bp.

## D-036 - Connector entries are packaged in the binary

The oracle passes an absolute `SKILL.md` path to the skill registry. The Rust
connectors embed the same entry text with `include_str!` and register it through
`UpstreamRegistration::from_entry` / `register_upstream_entry`, because the
packaged files are not extracted to disk on every run. The candidate and
definition use the provider label (and, for WeCom, a synthetic
`skills/wecom/SKILL.md` locator) with no filesystem path; the body is complete,
and neither connector needs relative resources because the guides are either in
the installed CLI or the downloaded pin directory.

The Plugins-page locale dictionaries remain in the browser client bundles. The
Rust connector crates expose copy keys through a `Text` callback, so duplicating
the eight-language tables in the host would create a second, unused source of
truth.

## D-037 - Forge watch settlement starts with the brief branch

`dsh-forge::watch` ports only the brief-level half of `settle` until the
snapshot type and provider bridge exist. The timing, failure, announced-change,
join, and refresh behavior is the same; a snapshot poll will add its update
alongside the brief update without changing this state machine. Time is passed
as epoch milliseconds rather than read from the clock, and arithmetic saturates
instead of overflowing.

## D-038 - Forge service starts with a minimal provider bridge

The oracle's `ForgeProvider` names every snapshot, review, viewer, and action
method. The port's trait currently carries only the methods the registry,
description, URL mapping, readiness, and head lookup need. Adding a provider
method later extends the trait without changing admission or dispatch rules.

The registry is keyed by the `Forge` family enum, while hosts are compared
case-insensitively as the oracle does. `ForgeRegistration` disposes on drop as
well as on an explicit call, because Rust has no callable effect handle; a
replacement keeps the same handle, and a later dispose removes whichever
provider the family currently serves.

## D-039 - Forge fetch parts return batch indices

`parts_of` returns index lists into the caller's batch instead of owning watch
handles, so the polling loop can read and settle its own watch state without
cloning it into a helper. Host grouping preserves first appearance by scanning
the accumulated host list (batches are small) rather than sorting, matching the
oracle's `Map.groupBy` order. A provider with no bound yields one part; an empty
batch yields no parts.

## D-040 - Snapshot delivery uses a cadence subset

`ChangeRequestSnapshot` currently carries only the fields cadence and the first
delivery need. The oracle's snapshot also carries reviews, checks, merge rules,
and issue links; those fields will be added with the provider methods that read
them, and the wire type will grow without changing the settlement functions,
which read only `brief()`. The reference field is serialized as `ref` to match
the oracle's wire name while remaining a Rust keyword-safe identifier.

## D-041 - Watch registry time is an argument

`WatchRegistry` takes epoch milliseconds as an argument rather than reading the
clock, so the polling loop owns time and the tests replay the oracle's fake
timers. The registry also owns poll bookkeeping: `begin_poll` marks a watch in
flight and clears its due time, and the `settle_*` methods clear it, apply the
cadence, store the latest snapshot, and deliver updates. Listener panics are
caught and ignored, standing in for the oracle's logged warning without a
logger dependency.

## D-042 - Polling is one pass, not a service loop

`poll_once` performs the same selection and per-part reads as the oracle's
`poll`/`fetch` but returns after the current due lanes settle; it does not own a
timer, the in-flight lane set, or registration generations. A later service
loop will call it on a schedule, track lanes, and discard results from a
replaced registration. Time is supplied by a mutable clock closure so the
selection time and each part's settle time are distinct when a caller needs
them, while tests can hold time fixed.

## D-043 - Provider changes wake watches through the due time

The oracle sets every watch of a changed family due at `Date.now()`. The
registry API has no clock in `register`/`replace`/`dispose`, so `wake_forge`
sets the due time to 0, which every real epoch millisecond exceeds and which the
polling pass treats as due now. This keeps mutation paths clock-free and
deterministic. `pollDue` is one pass, not the oracle's per-lane concurrent
fetch; the future run loop will add timer pacing and lane tracking on top of
the same selected batches.

## D-044 - The forge loop is one runner with generation checks

The oracle runs one fetch task per lane and tracks in-flight lanes. The port's
`run` is a single loop that performs one pass at a time; this keeps ordering and
shutdown simple and cannot poll a lane twice concurrently. Provider changes are
detected with a per-family generation counter: `poll_once` captures the
generation before a part's read, abandons the part (clearing `reading` without
settling) when it changed, and the registration wake leaves the watches due.
The loop is woken by `Notify::notify_one`, whose stored permit closes the race
between a change and the next sleep.

## D-045 - Forge actions use a capability flag plus default refusals

The oracle checks whether an optional provider method exists (`provider.rerunChecks?.bind`).
Rust trait methods always exist, so `ForgeProvider::supports(ForgeAction)` names
the optional capabilities, and the trait's default method returns the oracle's
refusal when called without support. Required actions (`markReady`, `merge`)
use defaults too, which keeps existing test providers compiling while a real
provider overrides them. `ForgeService` refreshes a watched request after an
action, even when the host returned a failure, matching `act`'s post-call
refresh.

## D-046 - Reviewer candidate listing keeps the coded failure

The oracle returns either candidates or a `ForgeFailure` for
`reviewerCandidates`, unlike the action methods that return `undefined` or an
action failure. The port mirrors that with `ReviewerCandidates::{Listed,
Failure}` and still throws `ForgeError` when no provider serves the family.
Automatic merge is represented as one struct with optional method/head fields
instead of a tagged union; the provider adapter that consumes it validates the
enabled case.

## D-047 - Forge reads return a coded value or failure

Reads such as `fetchChecks` and `diff` return either a value or a `ForgeFailure`
in the oracle, distinct from an action's `undefined`/failure and from a missing
provider's throw. `ReadResult<T>` carries that shape, while a missing provider
still returns `ForgeError`. `fetch_checks` uses the fetch deadline; `diff` has
no deadline of its own and instead nudges a watched poll when the host reports
the head as stale.

## D-048 - Missing commit reads are not a failure

The oracle returns `undefined` from `commits` when the provider has no commit
reader, distinguishing that from a coded failure. The port's `reads_commits`
capability flag makes `ForgeService::commits` return `Ok(None)`, while a
provider that reads commits returns a `ReadResult` value or failure.

## D-049 - Viewer reads share the coded-read result

`ForgeService::list_for_viewer` and `count_for_viewer` return
`ReadResult<T>`: a listed value or a `ForgeFailure` with `unsupported` for a
provider that offers no viewer lists, an unlisted host, or an unoffered list.
A missing family still returns `ForgeError`, matching the oracle's throw.
`viewer_sources` sorts by family name for deterministic output; registration
order is not observable to callers in the port.

## D-050 - Viewed marks follow the read/action split

`viewedFiles` returns a value, a coded failure, or nothing when the provider
keeps no marks; the port uses `Option<ReadResult<ForgeViewedFiles>>`.
`setViewed` is an action and returns `Option<ForgeActionFailure>`, refusing a
provider without the capability before any call. The oracle announces a saved
mark through `forge/review-changed`; the port records that as a later
host-event unit because it has no event bus or announcement channel yet.

## D-051 - Description reads keep label and image metadata

`ChangeRequestDescription` preserves the oracle's label truncation flag, the
private-to-loadable image address map with its expiry, and the creation time,
because clients render those fields and the provider adapters will populate
them from host-specific payloads. The service only checks the capability and
forwards the coded result; it does not resolve images itself.

## D-052 - Activity items flatten their kind

The oracle's activity item is an intersection of shared `at`/`actor` fields with
a discriminated union. The port models the shared fields on
`ChangeRequestActivityItem` and flattens a `ChangeRequestActivityKind` enum
tagged by `kind`, with kebab-case variants and camelCase fields, so the wire
shape matches without duplicating `at`/`actor` in every variant.

## D-053 - Review writes keep the flattened kind and a struct result

`ForgeReviewWrite` carries `headSha` with a flattened, tagged
`ForgeReviewWriteKind`, so the wire shape matches the oracle's intersection
type. `ForgeReviewWriteResult` is a struct with `ok` plus optional code/message,
serializing to `{ok:true}` or `{ok:false,code,message}`. The service refreshes a
watch after a taken write or a non-unsupported failure, nudges instead on
`stale`, and does not refresh an unsupported provider, matching `writeReview`.

## D-054 - Comment and comparison follow action/read shapes

`addComment` is an action: it refreshes a watched change request after the
attempt and refuses a provider without the capability with the oracle's text.
`compare` and `mergeBase` are reads and return `ReadResult<String>`; a provider
that reads no commits gets the oracle's `unavailable` refusal for comparison,
and a provider without merge-base support gets its `unsupported` refusal.

## D-055 - Review submission refreshes unconditionally

The oracle calls `refresh(ref)` after every `submitReview`, whether the host
took the publication or returned a failure, and only announces a taken one.
The port does the same refresh and defers the announcement with the other
forge events. `ForgeReviewResult` serializes `{ok,url}` on success and
`{ok:false,code,message}` on failure via skipped optional fields.

## D-056 - Forge events are a local synchronous channel

The oracle announces through the Cordis event bus (`ctx.parallel`). The port
owns a small synchronous `ForgeEvents` channel on the service: listeners receive
the typed event, a panic is caught and ignored like the oracle's logged warning,
and the unsubscribe handle removes the listener. Provider adapters and the web
client can bridge this channel to the host's event transport without the forge
crate depending on a specific bus.

## D-057 - GitHub URL parsing is its own crate

The GitHub adapter's request-building and parsing layer lives in
`dsh-forge-github`, separate from the provider-neutral `dsh-forge` service, so
the service does not depend on GitHub URL rules and other hosts can supply
their own. Rust's regex crate has no negative lookahead, so the scp-like match
is accepted and then rejected when the path begins with `//`, which reproduces
the oracle's `(?!\/\/)` rule.

## D-058 - The gh runner owns the child lifetime

`run_gh` spawns the child with `kill_on_drop` inside a tracked task and races
that task against the deadline and caller cancellation; aborting the task drops
the child and kills it. Output is read concurrently from both pipes with a
shared per-stream bound, and a stream that exceeds the bound fails the whole
invocation. The parent environment comes from `dsh-subprocess`'s scrub so the
same sensitive-name rules apply as elsewhere in the port.

## D-059 - GitHub config validates without a schema crate

The oracle validates through `schemastery`. The port's `GitHubConfig::validate`
applies the same bounds and messages directly, including JavaScript's
safe-integer ceiling and the `host[:port]` grammar, so a future settings layer
can construct the plain struct without depending on a schema library.

## D-060 - GitHub command selection accepts parsed arguments

The oracle rule participates in `forge-session`'s shell compiler. That compiler
is not ported yet, so `commands.rs` exposes the selection functions over
already parsed operands and option values plus the caller's environment. This
keeps the GitHub-specific rules testable now and lets the future compiler pass
its output directly. Empty `GH_HOST` is treated as an invalid host, matching the
oracle's `HOST` test.

## D-061 - Comparison retries only on the unknown-flag failure

`read_comparison` reproduces the oracle's narrow retry: the option-less read
happens only when the first failure message starts with
`unknown flag: --allow-escape-sequences`, so a real GitHub refusal is not sent
twice. The reader is a trait so the provider can inject its output-limited `gh`
call and tests can inspect the exact argument vectors.

## D-062 - Commit listing parses JSON without a schema crate

The oracle validates pages with Zod. The port's `page_of` walks the
`serde_json::Value` directly and returns `None` for any missing or wrongly typed
field, distinguishing only the documented `repository`/`pullRequest` null cases
as "not found". The pagination state machine, head/count pinning, and cursor
reuse match the oracle.

## D-063 - Viewed reads share the GraphQL reader and page rules

`read_viewed` reads through `commits::GraphqlReader`, parses the JSON directly
instead of with Zod, and keeps the oracle's page/limit/head/cursor rules. The
files are a `BTreeMap<String, ForgeViewedState>`; unlike a JavaScript object it
has no prototype chain, so paths such as `__proto__` need no special handling.
The mark/unmark mutation documents are ported now even though the write path
waits for the pull-request node lookup.

## D-064 - Mutations are classified exactly as the oracle does

`send_mutation` treats a non-null payload as applied even beside field errors;
otherwise all GraphQL errors must carry a refusal type for `failed`, and any
other error type or unconfirmed exit is `unknown`. A nonzero exit is `failed`
only when its stderr carries the HTTP refusal-status pattern, and an
unavailable `gh` is `failed` because nothing ran. The mutation is never
retried. `write_viewed` reads the pull-request node and head first, so a moved
head is refused before the mutation is sent.

## D-065 - Review writes never retry

`submit_github_review` sends the mutation once. A failure before the write is
`failed`; after the write it is `unknown` unless GitHub reports a known HTTP
refusal. The receipt must be an https URL on the repository host, otherwise the
outcome is `unknown`. Cancellation follows the oracle: before the write it
propagates as an error, during it the result is `unknown`.

## D-066 - Review thread writes follow the oracle's pending-review rules

A reply with `pending: false` fails while the user has a pending review because
GitHub would attach it there. A pending reply starts an empty review first and
keeps it if the reply then fails, matching the oracle. Submit and discard act
only on the pending review id the check reported. The check's target lookup
must name the same pull request; otherwise the write fails before any mutation.

## D-067 - Description expiry is formatted without a date crate

The oracle uses `new Date(seconds * 1000).toISOString()`. The port converts
epoch seconds with the civil-from-days algorithm and formats the UTC
`YYYY-MM-DDTHH:MM:SS.000Z` string directly, so the crate does not add a
date-time dependency. JWT payloads decode with base64url without padding; a
token that is not JSON or carries no numeric `exp` yields no expiry while its
image mapping remains.

## D-068 - Activity mapping follows GitHub's timeline union

The port parses the timeline entries directly from JSON. An unknown or
malformed entry fails the whole read as `unexpected`, as the oracle's
discriminated-union schema does, while a known pending review maps to no item.
Issue comments take their author from `author`, commits from
`commit.author.user`, and the remaining events from `actor`.

## D-069 - Viewer rows map from the search fields directly

The port parses each search row from JSON and skips a row that is not a
`PullRequest` or whose owner/name cannot be addressed, matching the oracle's
`safeParse` loop. `ChecksRollup::None` now represents GitHub's missing rollup;
the app treats it like any other non-pending state for cadence.

## D-070 - Overview operations use the shared node and writer seams

Review requests, branch updates, and auto-merge read the pull-request node and
head before writing, so a moved head refuses before any mutation. The enable
path re-reads the head after a `failed` answer because GitHub's refusal carries
no moved-head status; only a `stale` re-read replaces the failure. Reviewer
candidates list suggestions only for an empty query and otherwise search
assignable accounts, matching the oracle.

## D-071 - Head lookup failures are errors, commit reads are optional

`mapHeadResponse` throws in the oracle, so the port returns `HeadLookupError`
for a malformed response or an invisible repository. The head/base commit read
returns `Option`, matching `mapPullRequestCommitsResponse`, because the caller
treats a missing pair as "no comparison available" rather than an error.

## D-072 - Review thread reads stop at the byte bound

The port measures each page as the UTF-8 length of its reserialized JSON, the
same accounting as `Buffer.byteLength(JSON.stringify(body))`. A comment page or
following thread page that would pass `maxOutputBytes` returns the threads read
so far as truncated; the first page is not byte-checked separately because the
oracle's reader already bounds it upstream. Current placement uses the root
comment's commit, while `original` uses the root's original commit.

## D-073 - Brief mapping keeps the cadence subset

`ChangeRequestBrief` is the port's cadence fact set. `map_brief_response`
validates the oracle brief fields (URL, title, state, draft, mergeability,
review decision) and keeps the three cadence facts; the richer URL/title/draft
facts are not yet carried because no ported consumer reads them. Snapshot
selection is generated for all future snapshot fields even before the full
snapshot mapper exists.

## D-074 - Snapshot checks use a first-page merge helper

The check types and snapshot fields are now present. `map_check_page_response`
merges one continuation page by identity and keeps first-appearance order; the
future snapshot mapper will seed that merge with the first rollup page. The
snapshot's summary fallback (any incomplete list uses GitHub's rollup) is not
yet wired because the full snapshot mapper is still pending.

## D-075 - Snapshot mapping reads the first page

The snapshot mapper currently publishes the first page of review threads and
checks and reports their continuation flags; the asynchronous continuation
reader (`SnapshotPages`) is the next unit. Reviewers merge requested accounts
with latest/opinionated reviews as the oracle does, and merge methods put the
viewer's default first. An unknown auto-merge method omits the auto-merge
object rather than inventing a method.

## D-076 - Check continuation merges by name in the port

GitHub's snapshot merge keys runs by workflow identity; the continuation helper
has already lost those internal keys, so it merges a later check by name in
first-appearance order. The first-page mapper still dedupes by the full run
identity, so repeated polls stay stable; a future refactor can carry the keys
through continuation. A page without a next cursor while still truncated fails
the target.

## D-077 - Thread continuation counts rather than materializes

The snapshot mapper only needs the unresolved count and truncation state from
later thread pages, so `ThreadPages` returns counts instead of full thread
nodes. This keeps the continuation helper small and avoids re-running the full
thread mapping, at the cost of not carrying later threads into a snapshot (the
snapshot type does not expose them). The provider glue can chain the check and
thread continuation helpers or merge their page reads.

## D-078 - Provider glue shares one GraphQL transport

`GitHubGraphql` implements both the reader and writer seams over the same
`GhRunner`, so provider reads and mutations use one output/error classifier.
`GitHubProvider` currently overrides the methods needed by the ported service
surface; the remaining review/viewer/overview/description/activity/viewed
methods keep their trait defaults until their service dispatch is wired. Diff
reads the base commit when the caller has no latest snapshot base.

## D-079 - Provider overrides reuse the ported units

Each provider override is a thin admission/transport layer over an already
tested unit (`submit_github_review`, `write_github_review`, `read_viewed`,
`read_viewer_list`, `request_github_reviews`, `read_comparison`, and so on).
The shared `act` helper maps a `gh` refusal to the oracle's action codes; a
successful add-comment must show a saved comment id or the outcome is
`unknown`. Snapshot continuation is not yet chained into `fetch`, so the
provider currently publishes the first thread/check page with its truncation
flags.

## D-080 - Fetch completes both snapshot continuations

`map_snapshot_response_with_pages` applies thread continuation first, then
check continuation to the same result map, so a single provider fetch publishes
complete unresolved/check counts and truncation flags. `ProviderPages` maps the
GraphQL thread page into the count-only `ThreadCountPage` and the check page
through the existing check mapper.

## D-081 - Provider batches preserve reference order

`batches` groups by host first appearance and chunks each host group, matching
the oracle's status-query grouping without a map's hash order. All queries are
built before the first request, so an invalid address fails the call before any
network use, as the oracle does. A refused batch is published as a coded failure
for each of its references only.

## D-082 - GitLab URL rules are a separate crate

`dsh-forge-gitlab` mirrors the GitHub adapter's separation: URL/validation and
configuration live apart from the provider-neutral service. The crate currently
reuses the `dsh-forge` reference types with `Forge::GitLab`; the GitLab CLI and
API adapters will build on this layer.

## D-083 - The GitLab runner keeps final newlines

Unlike the GitHub runner, `run_glab` keeps the final newline because a raw-file
read prints content. Its environment additionally removes the names that
redirect `glab` to another host, repository, remote, or credentials, and it runs
in the OS temporary directory so no checkout's remotes choose a host.

## D-084 - GitLab API transport is one-shot for writes

`GitLabApi::write` sends a write once. A 401 or credentials diagnostic is
`unauthenticated`, another 4xx is `failed`, and a 5xx, missing status, timeout,
or output-limit run is `unknown` because GitLab may have applied it. A mutation
is `failed` when its payload or GraphQL errors list messages, and `unknown` when
the answer confirms nothing.

## D-085 - GitLab commits read the pages holding the oldest entries

GitLab lists merge-request commits newest first with an `X-Total` count, so the
port starts at the page holding position `total - limit` and reverses the
selected entries. A missing `X-Total` falls back to the first page length, and
an empty listing is `unavailable` rather than an empty list.

## D-086 - GitLab descriptions rewrite uploads in place

GitLab writes uploads in Markdown as `/uploads/<uuid>/<file>`; the port rewrites
the link target or HTML `src` to `https://<host>/-/project/<project number>/…`
using the numeric tail of the project's global id. The description body is
otherwise returned as stored, and `images` stays empty because GitLab's
addresses need no session token.

## D-087 - GitLab position parsing validates hunk counts

The port parses hunks itself and rejects a hunk whose `+`/`-`/context lines do
not match its declared counts, which is what the oracle's `parsePatch` throws
on. A `-0,0`/`+0,0` empty side is normalized to start at line 1 so the line
code matches GitLab's zero-based empty side.

## D-088 - GitLab closing issues come from their page URLs

`closing_issues_of` parses each REST issue's `web_url` with the shared issue-URL
parser, so the repository identity (including nested groups and other hosts)
comes from the page rather than the merge request. Entries whose URL is not an
issue/work-item page are dropped, and the limit applies after that filtering.

## D-089 - GitLab review requests append and re-request

`request_gitlab_reviews` reads the current reviewers and `allowsMultipleReviewers`
first, refuses a team reviewer and a second reviewer when GitLab permits only
one, appends new usernames with `APPEND`, and asks existing reviewers again with
`mergeRequestReviewerRereview`. A branch update accepts only `rebase`, and
automatic merge maps GitLab's `merge-head is not at the anticipated SHA` to
`stale`.

## D-090 - GitLab viewer lists skip unusable rows without changing totals

A row whose project path GitLab cannot address or whose merge request has no
head commit is left out of `items` but remains counted in `total`, matching the
oracle. A response that does not parse as the list shape fails the whole read as
`unavailable`; an answer without `currentUser` is `unauthenticated`.

## D-091 - GitLab command selection takes parsed arguments

As with GitHub, the forge-session shell compiler is not ported, so
`commands.rs` exposes selection over parsed operands and option values. A
repository value that is not a full project URL falls back to the `glab mr
view` lookup, matching the compiler's binding; compiler-only rejections (such
as a full issue URL where a project belongs) are out of this layer's scope.

## D-092 - GitLab collapsed files are not text-diffed yet

The oracle compares a collapsed or too-large file's text at both commits to
build its diff. This port returns `unknown`-free `unavailable` with
`GitLab omitted the diff for <path>` instead, because generating the unified
diff needs a text-diff dependency. Every other version/compare behavior,
including path ordering and headers, is ported.

## D-093 - GitLab activity parses its own ISO times

Activity ordering needs comparable times across `Z` and offset forms, so the
port parses ISO 8601 with the civil-day arithmetic instead of relying on string
order or a date-time crate. A time without an offset is treated as UTC, and a
`Z`/offset suffix adjusts to UTC.

## D-094 - GitLab checks carry the pipeline rerun id

The oracle's check carries a provider check id (`gid://gitlab/Ci::Pipeline/<n>`)
for a rerun. This port's `ChangeRequestCheck` rerun is a database id, so
`pipeline_id` extracts the numeric id from that global id and `check_of` stores
it. A malformed or out-of-range global id yields no rerun.

## D-095 - GitLab status query is data-shape only

`status_query` produces the same aliased document as the oracle, but the
snapshot mapper that consumes its answer is not ported yet. `needs_merge_check`
reads `mergeStatusEnum` from a raw node, so a caller can decide to recheck
conflicts before the mapper lands.

## D-096 - GitLab snapshots keep the oracle's merge facts

`snapshot_of` maps the GitLab-specific merge status, fast-forward setting,
squash flags, auto-merge strategies and permissions into the shared snapshot
shape. Auto-merge is represented only while enabled because
`ChangeRequestAutoMerge` does not carry the oracle's `canEnable`/`canDisable`
flags; those remain a host/UI concern. `dsh-forge` snapshots gained
`reviewDecision` for both providers.

## D-097 - GitLab provider starts with the read/action surface

`GitLabProvider` wires the ported modules into `ForgeProvider`. Snapshot fetch
uses the first jobs page and marks it truncated rather than reading later pages,
and a too-large multi-status answer fails its references instead of being split.
Review submission/thread writes keep the trait defaults until `writes.ts` and
`review.ts` are ported.

## D-098 - Check reads complete jobs, polls do not

`fetch` (the poll path) uses `POLL_JOBS` and the first jobs page, while
`fetch_checks` uses `JOB_PAGE` and walks every later page under the same head and
byte bound. This matches the oracle's `allJobs` split and keeps a poll cheap.

## D-099 - GitLab review ids are validated strings

The shared forge contract uses string ids. `note_of` accepts a positive
published or `draft-` comment id up to 18 digits, and `discussion_of` accepts
only a 40-hex discussion id, so a draft thread id or an id the provider never
issued cannot be written to.

## D-100 - GitLab review writes keep the oracle's rollback rules

A refused review writes draft notes first, so a later refusal rolls back only
the drafts this attempt created; an approval is not rolled back and a retry does
not repeat it. A refused publication re-reads the drafts: if all remain it rolls
them back, and if one is gone it reports `unknown` because comments may be
public. Positions come from the ported `text_position` over the version's file
map supplied by the `VersionFiles` seam.

## D-101 - GitLab review reads work without version files

`GitLabProvider::read_review` supplies a `VersionFilePatch` that returns no
patch, so an outdated thread's hunk is `null`; `write_review`/`submit_review`
supply no version file map, so a write that needs a text position is refused.
The discussion/thread mapping, permissions, drafts, approvals, and current
positions are complete. A later diff-version file reader fills both seams.

## D-102 - GitLab version files use GitLab's own diffs

`version_files` keeps GitLab's per-file `diff` as-is and indexes each file by
both old and new path. A collapsed or too-large file therefore has an empty
diff and cannot be positioned; the oracle would compare its texts, which remains
the documented gap. The provider's review read/write hooks share this reader.

## D-103 - GitLab fallback patches use similar

The oracle's `textPatch` uses the JavaScript `diff` package. The port uses
`similar::TextDiff::unified_diff` with a three-line context and the same
`---`/`+++` names. Version and comparison patches fall back to text comparison
for a collapsed/too-large file, and the `VersionFiles` map used by comment
positions uses the same fallback, so a position inside a collapsed file is
placed from its text comparison.

## D-104 - GitLab reruns read checks through the provider

The port's `rerun_gitlab_checks` takes the head and check list instead of a read
callback; `GitLabProvider` calls `fetch_checks` first and maps a read failure to
the corresponding action code. Each failed pipeline is retried with one REST
`POST …/pipelines/<id>/retry`; a pipeline with any pending job is skipped, and
the first refusal returns immediately.

## D-105 - GitLab too-large status answers are halved iteratively

The recursive async split is implemented as an explicit pending stack in
`fetch`: a chunk whose every result is `too-large` is split into two and pushed
back, so no async recursion is required. The order of insertion is not
observable to the service, which keys results by change request.
