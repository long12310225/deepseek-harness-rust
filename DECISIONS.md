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

## D-046 - Connector locale tables are static per-language arrays

`dsh-connector-feishu::locales` and `dsh-connector-wecom::locales` port the
oracle `locales.ts` tables.

- **Static arrays.** Each language is a `static [(&str,&str); N]`; lookup is a
  linear scan (the tables hold 30–43 keys). The English table is the required
  fallback, matching the oracle's `dictionaries.en`.
- **Interpolation.** `text(language, key, param)` replaces `{name}` and `{id}`
  with the single presenter parameter; an absent parameter leaves the
  placeholder as written. The connector presenters pass the app id, bot id, or
  user name as that parameter.
- **Host resolution.** `dictionaries()` returns a `BTreeMap` for
  `dsh-cli-account::account_text`; the connector `presentation` callbacks take a
  `Text` function, so a host can resolve the active language here without the
  connector depending on a browser locale service.
- **Skill providers.** The Feishu and WeCom `skills.rs` providers were already
  ported and remain the composition point; no new provider was needed for the
  locale unit.

## D-047 - Plugin update planning is pure; execution stays with the host

`crates/dsh-plugin-manager::update` ports the eligibility and planning half of
the oracle's `updateBundle`.

- **Pure decisions.** `update_refusal` receives installed-bundle facts and
  returns either a target (registry copy with its parsed spec, or a Git copy
  pinned to a full commit) or the oracle's diagnostic. It touches no registry,
  Git host, or profile file.
- **Local plan checks.** `plan_git_update` requires a pinned spec in the saved
  repository directory; `plan_registry_update` refuses a caller Git spec and
  returns the exact `name@version` spec with `saveExact`. The oracle's registry
  existence/bundle/compatibility checks and the Git reachability check run after
  these local refusals and remain host-side.
- **Versions.** Both installed and target versions are parsed with the semver
  crate after stripping a leading `v`/`V`, matching `semver.valid`/`semver.gt`;
  an invalid or non-newer target keeps the oracle's
  `{version} is not a version newer than the installed {from}` text.
- **Execution deferred.** pnpm remove/install/restore, HMR removal/restore,
  build approvals, progress events, the client UI's upgrade flow, and mounting
  the market service in a product host are not part of this unit.

## D-048 - The fixture host mounts an empty market; the desktop shell stays static

The market service and `pluginMarket/*` API are mounted on the browser fixture
host.

- **Empty default indexes.** The oracle's market config defaults `indexes` to an
  empty list; the fixture host mounts the service with that default and a
  `plugin-market` settings namespace. A test asserts `listIndexes` returns `[]`;
  the UI adds sources through `setIndexes`, which persists to the same settings
  store.
- **Static profile facts.** `StaticProfile::default()` reports no installed
  bundles and the crate version as the runtime version. The e2e host does not
  read the real profile tree yet; listing annotations therefore show
  not-installed statuses until a profile-backed `ProfileFacts` is composed.
- **Desktop shell.** `dsh-desktop`'s `WebHost` still starts a static/auth-only
  `WebServerConfig`; it mounts no sessions, settings, credentials, or market.
  Adding the same composition there belongs to the product-host unit, not this
  fixture wiring.
- **Upgrade execution.** W7.4m plans an update; the pnpm remove/install/restore
  flow, build approvals, progress events, and the client UI's upgrade call
  remain for the host that owns the plugin manager (the Node sidecar or its
  Rust proxy).

## D-049 - Spill uses an async post-execute policy mounted from the CLI

- **Async seam.** `ToolPipeline.async_post` holds `AsyncPostToolPolicy`
  implementations that receive the call, result, and `ToolContext` and run
  after every synchronous `post` policy. The sync trait is unchanged, so
  existing pipelines and tests are unaffected.
- **Adapter.** `dsh-spill::SpillToolPolicy` owns the budget and an
  `Arc<dyn SpillStore>`; it builds a short-lived `SpillPolicy` per call. `read`
  results are skipped to avoid a read → spill → read loop. A successful bound
  replaces content; any failure keeps the inline content and calls the warning
  sink with the policy's reason.
- **Mount.** `dsh-cli::spill::mount_from_env` appends the policy when
  `DSH_SPILL_MAX_INLINE_TOKENS` is set; `DSH_SPILL_ROOT` overrides the store
  root. The same `Arc<ToolPipeline>` is shared by root and child loops, so the
  policy applies to every tool call in the surface.
- **Not ported.** The oracle's PTC dispatch-log copies, nested-call skips, and
  registry-owned value replacements remain specific to those call sites; the
  single `bound_tool_result` replacement is the shared path.

## D-050 - request/header logging uses a canonical JSON envelope

- **Envelope.** The loop serializes `provider`, `model`, optional
  `maxTokens`/`temperature`/`reasoningEffort`/`stop`, and the ordered tool
  schemas into `{"header":{"config":…,"tools":…}}`. An empty tool list is
  omitted so equality matches request construction. The compaction
  `routed_request` reader already consumes this shape.
- **Reasons.** `initial`/`resume` come from the first request's baseline
  presence, `change` from JSON inequality, and `series` from an unchanged
  header at a later turn's first step. `startsSeries` is attached to
  initial/resume/change at step 1 only.
- **Baseline.** `SessionHandle::latest_event_data("request/header")` reads the
  latest envelope from the shared log; the loop tracks a per-instance
  `request_header_logged` flag with an atomic so `run_turn(&self)` stays
  concurrent-safe.
- **Deferred.** The oracle's tool-addition/removal `developer/message` events and
  the surface-generation forced series are not written; the port has no
  surface-generation counter at this layer. JSON equality is otherwise
  equivalent to `headerEquals` for the canonical shape.

## D-051 - The SDK app composes the full surface per prompt

- **Composition.** `run_sdk_prompt` now builds an `Arc<dyn LlmAdapter>` and calls
  `wiring::compose_selected` with the same `SurfaceRequest` the headless app
  uses: base tools, delegation/team, compaction, environment-selected
  MCP/LSP/Office, prompt sections, and the spill policy mounted from
  `DSH_SPILL_MAX_INLINE_TOKENS`.
- **Lifetime.** The surface owns the `SubagentManager` and service handles, so it
  is disposed after each prompt. Tools and services are therefore recreated on
  the next prompt; the Agent, session log, and working directory persist in
  `SdkState`.
- **Deferred.** A per-session surface that survives prompts, a real
  `session/wait`/continuation, and exact SDK event-stream parity with the oracle
  remain.

## D-052 - The CLI starts the plugin sidecar from environment paths

- **Environment seam.** `DSH_SIDECAR_ENTRY` enables the bridge; it requires
  `DSH_PROFILE_DIR`, with optional `DSH_SIDECAR_NODE` and
  `DSH_HARNESS_VERSION`. The profile is referenced by explicit directory, not by
  a Harness-home name, because the port does not own a profile root yet.
- **Composition order.** The bridge starts before `compose_selected`; its live
  tools are registered into the mutable registry before the `ToolRegistrySlot`
  is published, so root and child loops see them. `ToolSurface::dispose` shuts
  the sidecar down after draining the subagent manager; bridge tools are then
  dropped with the registry.
- **Hot reload deferred.** The registry is fixed after publish; a sidecar
  inventory change from a reload is not reflected until the W7.5 dynamic
  registry unit.
- **SDK.** The SDK prompt passes no bridge; each prompt already composes a fresh
  surface, and a per-session sidecar would need explicit lifetime ownership.

## D-053 - Published tool registries are interior-mutable; reloads resync coarsely

- **RwLock registry.** `ToolRegistry` holds `RwLock<BTreeMap<String, Arc<dyn
  Tool>>>`; mutation methods take `&self`. This preserves the existing call
  sites (a `&mut` still coerces) and lets a published `Arc<ToolRegistry>` accept
  sidecar tools after the slot is published. Reads clone the tool `Arc` under
  the read lock before any await, so the async execute path stays `Send`.
- **Reload stream.** The CLI subscribes to `PluginBridge::reloads()` before the
  initial registration. Each reload removes the names it installed and
  registers the bridge's current tool set; `ReloadStream` emits after the
  bridge pump applied the inventory, avoiding the raw-notification race.
- **Coarse resync.** The whole sidecar tool set is replaced on each reload
  rather than applying the `ReloadEvent` delta. Tool in-process state is
  therefore lost across a reload; a per-tool diff is a follow-up. The brief
  window where sidecar tools are absent is accepted because a reload already
  changes the live inventory.
- **Lifetime.** The reload task is aborted in `ToolSurface::dispose` before the
  bridge shuts down; the bridge owns the tool disposers and the registry drops
  its `Arc`s with the surface.

## D-054 - Native file drag uses a host sink seam

- **Seam.** `NativeDragSink::start_drag(path)` is the only native operation the
  export layer needs. `DragFiles::take_for_native_drag` performs the retained
  take first (starting the 60 s delivery grace) and then calls the sink, so the
  file survives the native receiver's open race.
- **Unsupported shell.** `UnsupportedNativeDrag` returns a clear message instead
  of pretending a drag started. This build's Tauri shell has no drag-out
  plugin, so the binding is deferred; the staged file/request/name logic and the
  seam are complete and tested.
- **Failure behavior.** A sink refusal leaves the file in the prepared state
  with its grace scheduled; callers see the sink's message and do not retry
  blindly.

## D-055 - Plugin update executes as remove+install+restore in the sidecar

- **Execution location.** The oracle's `updateBundle` runs in the profile's
  plugin-manager plugin; the port's sidecar host owns package operations, so
  `plugins/update` composes the existing `uninstallPlugin`/`installPlugin`
  primitives there. The Rust update planner stays authoritative for eligibility
  and version checks; the sidecar executes the approved target.
- **No intermediate reload.** `updatePlugin` calls the package primitives
  directly and returns; the `plugins/update` handler reloads the host once after
  success. A failed update restores the saved spec before returning, so the
  loaded tree still matches the profile.
- **Restore spec.** The manifest stores a registry range (`^1.0.0`), not a full
  spec, so restore uses `name@range` unless the saved value already looks like a
  complete git/path/URL spec. A restore failure throws one `InstallError` whose
  message includes both the update and restore failures.
- **Deferred.** The client UI's upgrade call and the profile `pluginManager`
  Remote proxy are not ported; the Rust bridge API is ready for that proxy.

## D-056 - Settings accepts standard JSON Schema from `settings/describe`

- **Shape.** The sidecar reports each namespace's schema as standard JSON
  Schema (`type`/`properties`/`required`/`items`/`additionalProperties`/`enum`/
  `const`/`anyOf`/`default`), not the local `Schema` envelope. The new parser
  maps that projection into the typed `Schema` the settings service walks.
- **Metadata.** `default` is copied, object-level `required` marks its child
  nodes, `volatile`/`x-volatile` sets the volatile flag, and `role`/`x-role`
  maps `secret`/`credential-ref`. Unknown node kinds become `Any`; `$ref` and
  `definitions` are deliberately not resolved.
- **Not wired yet.** The host must still create `NamespaceSpec`s from the bridge
  descriptors and route writes back to the profile patch, since the sidecar's
  `settings/update` is intentionally unsupported.

## D-057 - Bridge descriptors seed local settings namespaces; live implies volatile

- **Seeding.** A sidecar `settings/describe` row becomes a `NamespaceSpec` with
  `Schema::from_standard_json` and the descriptor's value as the composition
  base. The host can compose these before opening the store, so the settings
  UI sees the profile namespaces without the sidecar owning writes.
- **Volatile mapping.** The descriptor's `applies: "live"` means the namespace's
  fields can change without remounting; the seeder marks the schema root volatile
  so `volatile_form` includes the namespace. A `restart` descriptor stays
  non-volatile and is omitted from the form, matching the oracle.
- **Write path deferred.** Updates still write the local settings document.
  The sidecar's `settings/update` is intentionally unsupported; the config
  editor must write the profile patch and reload for writes to reach the
  sidecar plugins.

## D-058 - Sidecar startup is shared; the fixture host seeds profile settings

- **One starter.** The environment contract and `start`/`start_from_env` live in
  `dsh-plugin-bridge`; `dsh-cli::sidecar` re-exports them. The entry requires a
  profile directory, and optional node/version overrides remain.
- **Fixture host.** `dsh-e2e-host` starts the sidecar when configured, reads
  `settings/describe`, and opens its local settings store with the fixture
  namespaces plus the sidecar descriptors (W8.1b's volatile mapping). The
  sidecar handle lives until the server exits.
- **Read-only seeding.** The sidecar intentionally does not implement
  `settings/update`; writes still go to the local settings document. A config
  editor that writes the profile patch and reloads the sidecar is the remaining
  W8.1 write path. Market annotations still use the static profile facts, not
  the sidecar inventory.

## D-059 - Market annotations seed from sidecar bundle names, not full manifest facts

- **What the bridge exposes.** `ProfileInfo` lists selected bundle names but not
  installed versions, update sources, or exact-version exemptions. The fixture
  host therefore annotates each bundle as installed with availability
  `installation`; the optional fields remain `None`.
- **Static fallback.** Without a sidecar, the e2e host keeps
  `StaticProfile::default()` (no bundles). `market_with_profile` is the shared
  composition point for richer facts later.
- **Remaining.** A profile-manifest payload (versions, sources, exemptions) and
  the `pluginManager` Remote proxy are needed for full listing/update parity.

## D-060 - The sidecar profile payload carries installed package facts

- **Shape.** `ProfileInfo.installed` lists direct dependencies plus selected
  bundles with `version`, `source`, and `bundle`. The Rust field is defaulted so
  an older payload still deserializes.
- **Market mapping.** Bundle rows use availability `installation`, plain
  dependencies `profile`; a git/URL source yields update kind `git`, every other
  source `registry`. Versions and sources are passed through.
- **Remaining.** Exact-version compatibility exemptions are still absent from
  the payload (the bridge `Exemptions` map stays empty in the fixture host), and
  the client `pluginManager` Remote proxy is still open.

## D-061 - The sidecar profile payload carries exact-version exemptions

- **Source.** The sidecar reads `<profile>/compatibility.json` directly and
  includes only records whose values are string arrays; a missing or malformed
  file yields an empty map, as the Rust compatibility reader's warning path does.
- **Transport.** `ProfileInfo.exemptions` is a defaulted
  `BTreeMap<String, Vec<String>>`, so older payloads still deserialize and the
  market's `ProfileFacts` can return it unchanged.
- **Remaining.** The compatibility file's warnings are not transported; only the
  granted exemptions are needed for listing annotations today.

## D-062 - Bundle listing ports the package/selection/removal core first

- **Facts.** `list_bundles` unions recorded dependencies, the profile's selected
  bundles, installation-shipped packages, the official catalog, and readable
  installed manifests. It reports availability (`installation`/`profile`/
  `missing`), version/description, selection, optional/official, removable and
  `management-required`, and the W7.4m update kind.
- **Source reconstruction.** A recorded registry range (`^1.0.0`) becomes the
  full `name@range` spec; git/path/URL/alias values are kept verbatim. This is
  what `update_refusal` expects and what the UI passes to an update.
- **Deferred.** Manifest meta translations, bundle rows/overrides, catalog
  platform checks, `listedByDefault`, and the compatibility error field are not
  read. The web `pluginManager` route and the UI's other methods remain.

## D-063 - pluginManager/listBundles is served by the web host over a bundle source

- **Namespace.** `dsh-web::plugin_manager` declares `pluginManager/listBundles`
  and returns the raw `BundleInfo[]` value; the remote wrapper adds the
  `{ok,value}` envelope. `PluginManagerApi::unavailable` keeps the namespace
  unmounted for hosts without a profile source.
- **Source.** The e2e host converts the sidecar's installed rows into a
  `ProfileSnapshot` and calls `list_bundles` with an empty listing context, so
  installation/catalog/protected facts are not yet supplied.
- **Freshness.** The sidecar `ProfileInfo` is the initialize snapshot; a later
  install/update does not refresh it, so the listing reflects the profile at
  boot. A future profile-refresh or per-call manifest read removes the restart
  requirement.
- **Remaining.** Only `listBundles` is routed; enable/disable, install requests,
  detail, version listing, and remove are still missing from the Remote surface.

## D-064 - Published versions come from the package manager's JSON view

- **Query.** `plugins/versions` runs `view <name> versions --json` through the
  configured package-manager invocation, with stderr captured separately so the
  JSON stdout is parseable. The operation timeout and output caps match the
  install runner.
- **Shape.** The sidecar returns the registry's version strings verbatim; the
  Rust side owns semver ordering/filtering and compatibility. A single string
  and an array are both accepted, and a non-string entry is refused.
- **Remaining.** The web `pluginManager/listVersions`/`updateBundle` routes and
  the UI's upgrade call are not yet ported; the version list does not carry
  deprecation/bundle/compatibility facts.

## D-065 - listVersions/updateBundle are served with partial version facts

- **Version list.** The web route filters the sidecar's `pnpm view` versions by
  semver against the installed version and returns the oracle's `listed`
  envelope. `bundle` is optimistically `true`; `tags`, `publishedAt`,
  `deprecated`, and compatibility are not available from the current query, and
  `registry` is `null` (pnpm's configured registry).
- **Update.** The route validates freshness, then delegates to the bridge's
  `plugins/update`; the bridge report becomes the oracle's
  `{changed, application, stage, target, version}` result. Failures become a
  failed `ChangeResult` with `operation-error` rather than an RPC failure.
- **Not emitted.** `plugin-manager/update-state` progress events and request
  cancellation are not wired. The sidecar `ProfileInfo` snapshot is not refreshed
  after an update, so a following `listBundles` may still show the old version
  until restart.
- **Remaining methods.** enable/disable, install requests, detail, remove, and
  registries are still absent from the Remote surface.

## D-066 - The bridge refreshes profile facts after a package operation

- **Sidecar method.** `profile/describe` returns `{profile: ProfileInfo}` from
  the host's current composition; package handlers reload before answering, so
  the payload carries the new dependency/bundle state.
- **Bridge.** The initialize profile stays immutable for `profile()`; a
  `Mutex<Option<ProfileInfo>>` override is written by `refresh_profile()` and
  read by `profile_snapshot()`. Install, uninstall, repair, and update call the
  refresh after a successful operation; a refresh failure is ignored so it
  cannot turn a completed package operation into an error.
- **Consumers.** The e2e bundle source uses `profile_snapshot()`, so listings
  are fresh after an install/update. `initialize_result().profile` remains the
  boot snapshot for callers that need it.

## D-067 - Bundle enable/disable writes the profile selection and reloads

- **Write.** `plugins/set-bundle-enabled` edits `dsh.profile.bundles` through the
  sidecar manifest helpers, rejects a package that is not installed or declares
  no `dsh.bundle`, and reloads after a write. A no-op selection change still
  reloads (the handler is uniform) but reports `changed: false`.
- **Wire.** The sidecar returns `{ok, change, ...inventory}`; the Rust bridge
  parses `change` and refreshes `profile_snapshot`. The web route maps it to
  `{changed, application: "applied", stage: "enable", target, enabled, bundle?}`
  so the UI's `ChangeResult` contract is satisfied.
- **Remaining.** Plugin-row enable (patch entry selection), install requests,
  detail, remove, and registries are not routed.

## D-068 - removeBundle reuses the bridge uninstall

- **Route.** `pluginManager/removeBundle` takes `name`, calls the source's
  `remove`, and translates success/failure to the oracle's `ChangeResult`. The
  source owns the package-manager call so a host without the bridge reports the
  action unavailable.
- **E2E source.** It calls `PluginBridge::uninstall` with pnpm's default
  invocation and lets the bridge refresh the profile snapshot; a package failure
  becomes `{changed: false, application: failed, stage: remove,
  error: {code: operation-error}}`.
- **Remaining.** Install requests/progress, bundle detail, plugin-row enable, and
  registry facts are still missing.

## D-069 - listPlugins projects the sidecar's live rows

- **Projection.** Each sidecar `PluginRow` becomes
  `{entryId: id, moduleName: name, enabled, fiberPhase, patchId: id}`.
  `enabled` is false only for `disabled`/`disposed`; `loading`, `unloading`,
  `active`, and `failed` map directly, other states map to `pending`.
- **Optimistic IDs.** `patchId` is the live entry id, so the UI can offer a
  toggle; rows the host cannot address would need the oracle's
  `readOnlyReason: unaddressable`, which the sidecar does not report yet.
- **Remaining.** Plugin-row enable writes, install requests/progress, detail,
  and registries are not routed.

## D-070 - registries answers null until the host reads registry configuration

- **Default.** The web route returns the oracle shape with no configured
  registry, an empty fallback list, and `resolved: null`; the profile host can
  override the source method once it reads plugin-manager config or pnpm's own
  registry.
- **Why.** The sidecar protocol has no registry-configuration or `pnpm config
  get registry` query yet; returning null matches the oracle's "could not be
  read" state rather than inventing a registry.

## D-071 - installBundle is synchronous until the request/progress system lands

- **Route.** `pluginManager/installBundle` accepts the oracle's spec and options
  fields (`enabled`, `saveExact`, `registry`), forwards them to the source, and
  returns a `ChangeResult`. `requestId` and `approvedBuilds` are accepted by the
  UI but ignored here.
- **Execution.** The e2e source uses the bridge's install request; the sidecar
  reloads as part of install. If `enabled` is false and the install added a
  bundle, the source calls `setBundleEnabled(false)` and the bridge refreshes
  the profile snapshot. A failure is a failed `ChangeResult`, not an RPC error.
- **Not ported.** Install progress events, `waitForInstall`, `cancelInstall`,
  build-script approval, and the install log stream remain; detail and
  plugin-row enable are also still missing.

## D-072 - waitForInstall reads a synchronous install cache

- **Cache.** `installBundle` stores its result under `options.requestId` when one
  is supplied. `waitForInstall` returns that value or null, matching the UI's
  recovery path for a lost reply.
- **Cancel.** The install request is synchronous, so `cancelInstall` always
  answers `not-running`; there is no phase to cancel. The oracle's `installing`/
  `cancelling` progress and `too-late` states need the asynchronous request
  system.
- **Remaining.** Progress events, real cancellation, bundle detail, and
  plugin-row enable are not ported.

## D-073 - Bundle detail starts with the installed README

- **Local half.** `plugins/bundle-detail` reads the installed package's README
  (Markdown/plain by filename) and bounds it to 1 MiB. It refuses an uninstalled
  name with the install-failure code and answers `{status: none}` when no README
  exists.
- **Wire.** The bridge forwards the raw `BundleDetail` value; the web route
  `pluginManager/readBundleDetail` ignores the language/options fields for now
  and returns that value.
- **Remaining.** `meta.detail` language chains, detail images, and npm-file
  documents (offered versions) are not ported.

## D-074 - Plugin-row enablement appends or updates a YAML override

- **Writer.** `plugins/set-plugin-enabled` parses `cordis.patch.yml`, updates a
  map with the entry id whose keys are only `id`/`disabled`, or appends
  `{id, disabled: !enabled}`. Bundles and home layers are untouched; the Loader
  applies later patches, so the override wins.
- **YAML dependency.** The sidecar declares `yaml` directly (it was already in
  the workspace lock as an include-package dependency) so the document API is
  available under pnpm's isolation.
- **Simplified.** The oracle removes an override that matches the composed
  default and preserves comments/anchors; the port keeps one override per row.
  Disabling a row whose dependents still load can leave those rows `failed`
  rather than `disabled`, which the tests accept as not-active.

## D-075 - Install-spec inspection is local-first

- **Path specs.** The sidecar reads the package manifest, checks the profile's
  selected/dependency names, and validates `dsh.bundle`; accepted results carry
  name/version/description and `bundle: true`.
- **Registry/git/tarball.** Without a registry lookup these are accepted with
  `bundle: null`; the install's own sidecar validation remains authoritative.
  Known names are still refused as `already-installed`, and a tarball path must
  exist.
- **Remaining.** Registry metadata (bundle, version) and the npm
  `bundle: boolean` determination are not read during inspection.

## D-076 - chrono is accepted with an unmaintained-advisory exception

- **Advisory.** RUSTSEC-2026-0543 marks `chrono` unmaintained; it has no
  security impact and no fixed upgrade. `dsh-schedule` (calendar arithmetic) and
  `dsh-session-query` (timestamp formatting) use it pervasively, so a migration
  to `jiff`/`time` is a separate, larger unit.
- **Gate configuration.** `deny.toml` and `.cargo/audit.toml` ignore exactly
  that advisory; `cargo deny check` passes and `cargo audit` exits 0. The other
  unmaintained/yanked warnings cargo-audit reports (including `glib` through
  Tauri) are allowed by its default warning mode.
- **Follow-up.** Replace chrono with a maintained date/time crate once the
  schedule/session-query callees are ported to its API.

## D-077 - Settings writes persist through the Loader and a web write hook

- **Sidecar write.** `settings/update` uses the Loader entry identified by the
  namespace, merges the partial config, and calls `Entry::update`, which
  persists the options through the parent tree and restarts the entry as
  needed. This is the oracle config-editor behavior rather than a raw YAML
  patch.
- **Bridge freshness.** After a successful update the bridge re-reads
  `settings/describe` into `LiveState.settings`; the notification only carries
  the revision, so the value must be re-read.
- **Web hook.** `SettingsView::with_write_hook` receives the patch after a
  successful `Update`; the e2e host spawns `PluginBridge::update_settings` for
  `include:*` namespaces. The local settings document remains the UI's read
  source, and the hook's async failure is contained (not surfaced to the
  original HTTP write).
- **Not forwarded.** `settings/replace` and `settings/mutate` do not invoke the
  hook; the desktop product host still mounts a static shell.

## D-078 - Bundle detail uses the Rust plugin-detail reader in the profile host

- **Wire shape.** The oracle's `BundleDetail` is `{status: found, origin:
  locale|readme, path, markdown}` or `{status: none}`; the earlier
  `mediaType`/`document` fields were a port mistake and are removed.
- **Profile host.** The e2e/product source reads the installed package through
  `dsh-plugin-detail`: `language_chain` from the requested language, locale
  `meta.detail` files first, then the README, bounded to 1 MiB. The sidecar's
  `plugins/bundle-detail` remains a README-only fallback for hosts without the
  Rust reader.
- **Remaining.** Detail images (`readBundleImage`) and npm-file documents are
  still not served.

## D-079 - Replace and mutate settings writes forward a full section

- **Sidecar.** `settings/replace` sets the Loader entry's config to the provided
  section; `settings/update` merges. Both persist through `Entry::update` and
  reload.
- **Hook modes.** The settings write hook receives `Update` with the patch,
  `Replace` with the section, and `Mutate` with the resulting user section as
  `Replace`; the e2e host calls `update_settings` or `replace_settings` on the
  bridge accordingly.
- **Semantics.** Mutate is resolved against the local store first, then the
  whole user section replaces the sidecar config; a concurrent sidecar change is
  not re-merged. This matches the local store's authority for the UI.

## D-080 - Market profile facts carry the shipped runtime version

- **Why.** `BridgeProfile::runtime_version` previously fell back to
  `CARGO_PKG_VERSION` (0.1.0), which is not the Harness version compatibility
  checks use. The e2e host now passes its `PRODUCT_VERSION`
  (0.2.3-alpha.3), and the facts are built from `profile_snapshot()` so a
  post-install update is reflected.
- **Scope.** A host with a different shipped version supplies it at
  construction; no global version constant is assumed.

## D-081 - A shared dsh-host crate composes the product services

- **Extraction.** Settings, credentials, market, plugin-manager namespace, and
  the profile snapshot live in `dsh-host`; the e2e fixture re-exports them and
  keeps its home-based wrappers.
- **Desktop.** `WebHostConfig::with_host_home(Some(home))` makes the desktop
  host start the env-configured sidecar, seed settings from its descriptors,
  and mount settings/credentials/market/plugin-manager. Without a home the
  static/auth-only shell remains. The Tauri shell passes
  `default_host_home()` (`$DSH_HOME` or `~/.dsh`).
- **Lifetime.** The bridge is stored beside the web handle and shut down on
  `stop`.
- **Remaining.** The desktop has no live session source/turn runner (the e2e
  `LiveSessions` is still fixture-only), so the chat surface is not composed.

## D-082 - The desktop chat runner is environment-credentialed and tool-empty

- **Shared source.** `dsh-host` owns `LiveSessions` and the `TurnRunner` trait;
  `run_turn` runs the agent loop and publishes events to the web hub. The e2e
  and desktop hosts differ only in their runner.
- **Desktop runner.** It builds a `DeepSeekAdapter` from
  `DeepSeekConfig::from_env()` with `DEEPSEEK_MODEL`/`DEEPSEEK_PROVIDER`
  overrides and mounts `LiveSessions` when configured; otherwise the host keeps
  `MemorySessions` (prompt append only). The tool registry/pipeline is empty,
  so chat works but tools are not mounted.
- **Remaining.** Resolve the credential the Models page writes through the
  credentials service, compose the full surface/tools/prompt sections, and add
  the remaining UI long tail.

## D-083 - The desktop runner resolves the onboarding credential

- **Resolution.** `dsh-host::resolve_credential` opens the local credential
  provider over `$DSH_HOME` and resolves one reference through keychain,
  document, and environment layers.
- **Desktop.** The runner uses `DEEPSEEK_API_KEY_REF` (default
  `DEEPSEEK_API_KEY`) and builds a standard DeepSeek config from the resolved
  key; when the store has none it falls back to `DeepSeekConfig::from_env()`.
  This connects the Models page's credential write to chat.
- **Remaining.** The profile's `apiKeyEnv` and model-route fields are not read
  yet (the reference is a fixed default), and the runner still has an empty
  tool surface.

## D-084 - The desktop runner reads the profile model route

- **Route.** `runner_route` prefers the `llm-deepseek` settings namespace
  (or any `llm-*` namespace): `models[0]` selects the model, `apiKeyEnv` the
  credential reference, and the namespace suffix the provider. Environment
  variables override the fallbacks when the namespace is absent.
- **Credential.** The reference is resolved from `$DSH_HOME`'s credential store
  first; `DeepSeekConfig::from_env()` remains the fallback.
- **Remaining.** Base URL/context window are not read from the model catalog,
  and the runner still uses an empty tool registry/pipeline.

## D-085 - The desktop runner composes the full local surface per prompt

- **Composition.** Each turn builds permissions/sandbox/fs, mounts spill, and
  calls `compose_selected` with the environment selection before running the
  turn; the surface is disposed after the turn, mirroring the SDK app's
  per-prompt surface.
- **Shared loop.** `dsh_host::run_turn` accepts a `TurnContext` carrying the
  adapter, route, registry, pipeline, Session, cursor, prompt, source, and hub.
  The e2e fixture uses an empty registry/pipeline; the desktop uses the composed
  surface.
- **Sidecar tools.** The desktop runner passes `bridge: None`: the host-lifetime
  plugin bridge is not yet registered in the per-prompt surface because
  `ToolSurface::dispose` would shut the shared bridge down. An ownership flag or
  a bridge-tool projection is the follow-up.

## D-086 - Bridge ownership is explicit per surface

- **Flag.** `SurfaceRequest.bridge_owned` controls whether `ToolSurface::dispose`
  shuts down the shared plugin bridge. The CLI's process-lifetime surface owns
  it; per-prompt surfaces (SDK/desktop) register the current bridge tools but
  leave the bridge alive.
- **Desktop.** The runner holds the host bridge and passes it to every
  per-prompt composition; each surface registers the live sidecar tools and its
  reload task, aborted on dispose. Tools therefore refresh per turn.
- **Remaining.** Install/update progress events, detail images/npm documents,
  native drag, child settlement, GitLab UI, and STT host/inference remain.

## D-087 - Client modules come from the sidecar inventory

- **Sidecar.** `dsh.client` packages resolve `exports[./client]` (string or
  import/default/require) against the package directory; a package without it is
  skipped with a diagnostic. The row includes the absolute bundle path.
- **Host.** `dsh-host` builds web client-module rows from the bridge inventory,
  deriving the revision from the bundle's size and mtime, and mounts them on the
  web server. Both e2e and desktop hosts do this when a bridge exists.
- **Assets.** `exports[./assets/*]` resolves to the package directory and is
  carried through the bridge row to the web row. The entry's
  `__unstable_enable_client_isolation` mode maps to the web `ClientIsolation`.
  The npm-offered bundle manifest remains.

## D-088 - PTC and the sidecar require Node 24 on PATH

- **Toolchain.** Node 24.23.0 is installed through `pnpm env use --global 24`
  and lives at `/home/long/.local/share/pnpm/bin`. The system Node 22 lacks
  TypeScript type stripping, so PTC's script runtime fails there.
- **Gates.** With Node 24 on PATH, `cargo test -p dsh-ptc` passes 28 tests,
  `cargo test --workspace` passes 2357 single-threaded, and the sidecar
  build/test passes 29/29. With Node 22, the workspace passes 2329 excluding PTC
  and the sidecar build still succeeds with an engine warning.
- **Frontend.** The reduced vendored frontend still cannot be source-built; the
  prebuilt `dist` is served. This is a repository-vendor limitation, not a Node
  version issue.

## D-089 - Forwarded events broadcast and the bare-shell fixture

- **Delivery.** The oracle keeps a delivery table per forwarded event and sends
  a new `waterfall` to every answering Client generation; a Client that opens
  later receives the pending events, and the first answer settles the event for
  all. `dsh-web::RemoteEvents` now does the same instead of choosing one map
  entry: `PendingEvent.client_ids` lists the generations, `open` replays pending
  frames, `close` drops only that generation's delivery, and `resolve` accepts
  any generation the event reached. A stale tab can no longer swallow an
  approval (mux unit test covers broadcast, replay, and settle).
- **Fixture.** The e2e host's `--no-client-modules` flag composes
  `EmptyClientModules` instead of merely skipping the bridge source, because
  `WebServerConfig` otherwise serves `client-modules.json` beside the dist and
  the product UI still mounts. The bare host is what the boot missing-preload
  and approval-transport specs use; the shared host publishes the bridge rows
  and exercises the mounted product UI, matching the oracle's split between a
  composed host and the shell's own failure view.
- **Toolchain.** The Playwright suite's dependencies live in
  `tools/playwright` and `tools/mock-llm` and are installed with `npm ci`; both
  `node_modules` trees are git-ignored. `npm test` in `tools/playwright` runs
  all 14 specs.

## D-090 - App replay runs through the normalizer with a repaired manifest

- **Invocation.** The working gate is the one `compat/README.md` documents:
  start `tools/mock-llm`, set `DSH_CASE_BIN` to the absolute Rust binary (a
  relative path breaks because `case-run.mjs` runs in each case's scratch
  directory), and replay with `--build "node compat/oracle/case-run.mjs"`.
  Replaying the binary directly skips the Node crash-framing filter and the
  recorded credentials/turn behavior.
- **Manifest.** `rust/app-cases/rust-anything.cases.json` held stale digests for
  197 cases and marked no `stdout` wildcard although 19 expected stdout files
  contain `[..]`. Both were recomputed from the checked-in case files; no
  expected output file was changed. `211/211` now pass.
- **Failed-turn stdout.** The oracle prints the folded final text (empty when no
  assistant message was committed) and a newline before reporting a failed
  turn. `dsh --profile headless` printed only stderr on `LoopError::Llm`, so 18
  missing-credential trap cases lost their blank stdout line. The CLI now
  prints the text before the error diagnostic in the non-JSON path, matching
  `io.stdout.write(outcome.text + '\n')`.


## D-091 - Version listings carry ordered publication times and dist-tags

- **Sidecar.** `plugins/versions` asks for `versions time dist-tags` and accepts
  the three shapes pnpm prints (one string, a bare version array, or the
  multi-field object). Dist-tags are returned as an ordered array of
  `{tag, version}` so registry order survives the JSON boundary.
- **Bridge.** `VersionList` carries `publishedAt` and `Vec<DistTag>`;
  `dsh-host` forwards both into `dsh_web::VersionListing`.
- **Web.** `pluginManager/listVersions` adds `publishedAt` and the tags that
  point at each version, caps newer versions at the oracle's default 20, and
  reports the remainder as `omitted`.
- **Remaining.** Each version's `deprecated`, `bundle`, and DSH compatibility
  still need the per-version manifest query; this unit does not guess them.


## D-092 - Version listings evaluate bundle, deprecation, and compatibility

- **Sidecar.** `plugins/version-facts` runs `pnpm view <name>@<version> name
  version engines peerDependencies deprecated dsh --json`, accepts the object or
  the last array entry, and returns the raw `engines`/`peerDependencies`,
  a non-empty deprecation message, and whether `dsh.bundle` is an object.
- **Host.** `dsh-host` rebuilds the manifest from those facts and calls the
  ported `preflight::evaluate` with `bridge.harness_version()` and
  `bridge.version_exemptions()`. An unexempted issue becomes the oracle's
  `{name, version, runtimeVersion, requirements}` projection.
- **Web.** `PluginManagerSource::version_facts` defaults to a compatible
  `bundle: true` result for hosts without registry access; `listVersions`
  lowers `bundle` and adds `deprecated`/`incompatible` from the source.


## D-093 - Installed-bundle detail images reuse the detail file contract

- **Route.** `GET /api/plugin-manager/detail-file?bundle=&document=&path=` mirrors
  the market image route: auth through the index admission, GET/HEAD only,
  `no-store`, `nosniff`, sandbox CSP, 400 `invalid` for missing parameters, 404
  `not found` for an absent image, and the detail-failure statuses otherwise.
- **Source.** `BundleSource::detail_image` defaults to `None`; `dsh-host` reads
  the document-relative path through the profile's `local_files` root with the
  oracle's 5 MiB image bound and returns the resolved media type. The document
  path includes the `node_modules/<bundle>` prefix the host's
  `readBundleDetail` returns, so the image path is already profile-relative.
- **Remaining.** Offered bundles read from npm file CDNs still need the
  `sources` route parameter and an `NpmFiles` source.


## D-094 - The root outlives its subagent tree

- **Manager.** `SubagentManager::subtree_running` checks a descendant's
  `ChildStatus::Running` recursively; `wait_for_subtree_settlement` waits on a
  `Notify` fired after `settle` appends the settlement message, and cancellation
  returns `Cancelled`.
- **Loop.** `AgentLoop::continue_turn` runs a turn over the Session's existing
  user input (the settlement notice) without appending a new prompt; the
  original `run_turn` is the same path with the initial prompt append.
- **Hosts.** The headless CLI and `dsh-host::runner` both loop while the subtree
  is running or a `subagent-settled` user message appears after the last
  `turn/end`, then finish the outer turn. The e2e live runner mounts no
  delegation manager and keeps the one-turn path.


## D-095 - The SDK runtime projects subagent lifecycles

- **Sink.** `run_sdk_prompt` installs a manager lifecycle sink that records
  notifications; `subagent.started` carries the parent/child session ids for
  every activation, and `subagent.finished` is emitted only when `local` and
  carries provider, `agentId`/`childSessionId`, `status` (`ok` only for
  `completed`), `stopReason`, and `lastAssistantMessage` when present.
- **Ordering.** The port's SDK transport already buffers `session.event`
  notifications until the turn ends; the lifecycle notifications are drained
  and written before those events. The SDK prompt also uses the W3.2a tree-idle
  continuation so settlements complete before the turn result.


## D-096 - The desktop host mounts read-aloud over the profile credentials

- **Composition.** `dsh_host::read_aloud_at(home, LiveSessions)` opens
  `<home>/.credentials.yaml` as the `DeepSeekAuth` credential source, builds
  the DeepSeek TTS provider with the default provider id, registers it in
  `TextToSpeech`, and calls `ReadAloudApi::with_source` with the profile
  sessions. The desktop WebHost mounts the result with `with_read_aloud`.
- **Test.** A host composition test builds the API over an empty temporary
  home and `MemorySessions` and asserts the controller is mounted; the debug
  AppImage/deb rebuild with the new provider dependencies.


## D-097 - Official bundle membership comes from the pinned name tables

- **Data.** `dsh_plugin_manager::official` ports the oracle's name-only
  `official-bundles` exports: on-demand and connector catalogs, shipped optional
  bundles, protected/hidden/desktop-only sets, extension/More/experimental
  orders, and the default profile list.
- **Listing.** `listing_context` marks the optional bundles as installation
  owned and optional, and the on-demand/connector names as an official catalog,
  so `list_bundles` produces `official` rows with installation/missing
  availability before profile metadata exists.
- **Remaining.** The generated catalog's localized titles, descriptions, and
  icons, and the row-level injection of `PROTECTED_PLUGINS`, are later units.


## D-098 - Offered catalog entries carry their generated display metadata

- **Data.** The oracle's generated on-demand/connector `meta` objects (localized
  titles/descriptions and data-URI icons) are embedded as
  `crates/dsh-plugin-manager/assets/official-catalog.json`.
- **Shape.** `BundleMeta` has localized `title`/`description` maps and an
  optional `icon`; `BundleInfo.meta` is present only for official catalog rows,
  so both the list and detail payloads expose the oracle's shape.
- **Remaining.** Shipped optional bundles read their locale/title/icon from their
  own package metadata, which is a separate localization unit.


## D-099 - Installed bundle metadata comes from its locale directory

- **Reader.** `dsh_host::installed_plugin_meta` reads the installed
  `package.json` and `locale/{de,en,es,fr,ja,pt,ru,zh}.json` files through the
  profile's `LocalFiles`. Locale `meta.title`/`meta.description` become the
  maps, with the manifest name/description as the English fallback.
- **Icon.** A relative manifest `icon` is read within the package, limited to
  256 KiB and SVG/PNG/JPEG/WebP, and emitted as a data URI; absolute or
  parent-escaping paths are ignored.
- **Listing.** Rows without catalog metadata and with a non-missing
  availability are enriched in the host's `listBundles`; catalog rows keep the
  generated metadata from D-098.


## D-100 - Linux mounts the desktop runtime with a DOM shortcut adapter

- **Failure.** The vendored client marks the webview as `desktop` from
  `<html data-platform>` and `dsh-client-shortcuts` throws
  `Desktop keyboard bridge unavailable` when `window.dshDesktop.keyboard` is
  absent, which cascaded into the required layout/sidebar/chat entries and the
  `Failed to load plugins` panel.
- **Linux fix.** The Tauri initialization script now defines
  `dshDesktop.protocolVersion = 1` and a no-op `keyboard.subscribe`/
  `closeWindow` only on Linux. Linux passes `native = false` to the client's
  keyboard installer, so DOM gestures still dispatch; the capability merely
  satisfies startup. The Playwright desktop-runtime case mounts the shell with
  this bridge and asserts the product UI appears.
- **Deferred.** macOS and Windows require the native keyboard collector and
  keep the startup refusal until that bridge is ported; the Linux-only guard
  avoids silently disabling their native input path.

## D-106 - The desktop composes both directory-picker capabilities

- **Oracle.** `directory-picker-auto` samples the host once at boot and mounts
  exactly one backend: `native` (OS chooser) or `browse` (in-app listing and
  child creation). The controller refuses a verb the composed backend cannot
  serve (`directory-picker/unavailable` with the served `capability`).
- **Port.** `crates/dsh-directory-picker` carries the pure seam: the native
  plan/pick (`native.rs`), the bounded browse listing and child creation over
  the local filesystem (`browse.rs`), the backend resolver (`resolve.rs`), and
  the client-safe listing types. `dsh-web` serves the `directoryPicker`
  namespace over the same crate, so the host never depends on the desktop
  shell.
- **Composition.** The desktop supervisor mounts both capabilities together so
  the client's Choose Workspace (`directoryPicker/pick`) and a browser client's
  in-app listing (`list`/`createDirectory`) both work without a second boot
  path. The capability refusal is still produced when only one backend is
  mounted (the fixture host composes browse only).
- **Deviations.** Names order by Rust string comparison instead of
  `localeCompare`; OS error text is Rust's; and `pick` runs synchronously on
  the dispatch thread (a dialog blocks that request, as the Tauri command
  does). The targeted path, symlink, truncation, and error-code behavior
  mirrors `directory-picker-browse` and `directory-picker.host` specs.

## D-107 - The desktop owns a shipped web profile and its package set

- **Oracle.** `PROFILE_TEMPLATES.web` is
  `['@deepseek-ai/dsh-base', '@deepseek-ai/dsh-web-app']`; the profile template
  sets `autoInstallPeers: false` because bundles resolve from the installation's
  own `node_modules` via app-boot's loader interception.
- **Port.** `crates/dsh-host/src/profile.rs` writes the same four files
  (`package.json`, `pnpm-workspace.yaml`, `cordis.yml`, `cordis.patch.yml`),
  upgrades an old manifest without dropping user fields, and reports packages
  missing under the hoisted `node_modules`.
- **Install set.** Because the Rust desktop has no separate `@deepseek-ai/dsh`
  installation process, the profile hosts the installation: the bootstrap
  installs `@deepseek-ai/dsh` (whose closure provides `dsh-base`, `dsh-web-app`,
  cordis, the loader, and the tools) plus the `dsh-web-app` peer
  `@deepseek-ai/dsh-shell-env`, and writes `autoInstallPeers: true` so pnpm
  resolves the peer closure (`dsh-error`, `dsh-scope`, …). Verified on
  0.2.3-alpha.3: the sidecar composes the full web profile (222 plugins,
  ~80 client modules).
- **Default start.** The shell locates the sidecar entry (dev tree, then the
  app resource directory) and passes a `DesktopSidecar` to the host; the
  supervisor bootstraps `$DSH_HOME/profiles/web` and starts the bridge by
  default. `DSH_SIDECAR_ENTRY`/`DSH_PROFILE_DIR` remain a developer override.
  Installing missing packages is gated on `DSH_BOOTSTRAP_INSTALL=1` so a
  first-launch network install does not block the window; a prepared profile
  (shipped or pre-installed) starts with no gate.

## D-108 - Serve the core client roster merged with the sidecar rows

- **Problem.** The sidecar's `client/modules` returns plugin-provided browser
  modules only; it does not include the frontend's core roster
  (`dsh-client-connection`, `dsh-client-modules`, `dsh-typert-registry`, the
  renderer, …). Serving those rows alone left `connection` and `remote`
  unprovided, so `dsh-api-gateway`, `dsh-api-remotes`, `locale`, and the whole
  shell stayed pending: "web boot: 4 required entries did not activate".
- **Fix.** `dsh_host::merged_client_modules` returns the vendored
  `client-modules.json` roster first and appends the sidecar rows, de-duplicated
  by id with the sidecar row winning. The desktop and e2e host use it whenever a
  bridge is configured.
- **Evidence.** With the merged roster the real Tauri webview boots the web
  profile: 83 boot rows (30 core + 53 plugin rows after de-duplication), the
  shell mounts, and no "Failed to load plugins" panel appears
  (`tests/desktop/bridge.mjs`, opt-in). The merge unit test covers ordering and
  de-duplication.

## D-109 - Workspace registry and Session create/rename

- **Oracle.** `SessionCommands.create` rejects `workspaceId` + `cwd` together,
  resolves the Workspace path or `cwd`/default, creates a Session, then attaches
  it; `rename` normalizes the title (strip OSC/CSI/ESC/control/directional
  characters, collapse whitespace, cap at `maxTitleBytes: 80`) and appends a
  `session/title` event. `WorkspaceRegistry` canonicalizes the directory with
  `realpath`, keys by canonical path, titles by basename, prepends new
  workspaces, and keeps registry-global archive/pin sets plus per-workspace
  session order; `workspace/follow` streams a baseline then increments.
- **Port.** `crates/dsh-web/src/workspace.rs` owns the `workspace` namespace,
  argument validation, failure mapping, and the baseline/increment stream;
  `crates/dsh-host/src/workspace.rs` owns the durable registry. Session create
  and rename are new `SessionSource` methods implemented by `MemorySessions`,
  `SessionDirectory`, and `LiveSessions`; the dispatcher resolves the workspace
  path, creates the Session with that cwd, and attaches it.
- **Deviations.** The registry persists one atomic JSON document
  (`$DSH_HOME/workspaces.json`) instead of a storage-domain KV table. Archive
  activity checks (`workspace/session-active`) are not composed, so a listed
  Session archives directly. `follow` is served over the real mux stream with a
  broadcast channel; a lagged reader receives a fresh `replace` baseline.
- **Evidence.** 8 registry tests (identity, ISO instants, order, attach
  validation, archive/pin, persistence, broadcast), 7 namespace tests, 3 RPC
  create/rename tests, and `tests/e2e/workspace.spec.ts` (2/2) driving
  `workspace/create` → `session/create` → `session/rename` → archive/delete on
  the real host. The existing approval spec now asserts the composed operations.

## D-110 - workspaceFiles text/list/stat over the Session workspace root

- **Oracle.** A `workspaceFileScopeId` names a Session; the host derives the
  workspace root from that Session (sandbox workspace root, else the stored
  header cwd). `list` speaks workspace-relative paths with a `{name, type,
  size?}` child shape and an entry cap; `stat` reports `{absolutePath, version,
  bytes}`; `read` returns `{…stat, offset, text, lines, eof}` with 1-based
  lines, a final-newline rule, a `maxLines` cap, NUL/UTF-8 text rejection, and
  an opaque freshness token.
- **Port.** `crates/dsh-web/src/workspace_files.rs` owns the namespace and
  argument decoding; `crates/dsh-host/src/workspace_files.rs`
  (`LiveWorkspaceFiles`) resolves the scope through `SessionSource::artifact`,
  joins relative paths against the header `cwd`, and reads with `std::fs`.
  `workspaceFiles/readBytes` remains the binary sibling in `workspace_bytes`.
- **Deviations.** The oracle's sandbox policy and `outside-workspace`
  confinement are not composed yet; `search` and `changes` are still absent
  (DP2.3b). The version token is `"<size>:<mtime_nanos>"`; the oracle token is
  equally opaque. `list` rejects an empty path like the oracle, so the client
  passes the absolute workspace root.
- **Evidence.** 6 host tests (listing/type/size, truncation, stat, paging and
  EOF, binary/oversize rejection, absolute paths and unknown scope), 3
  namespace tests, and `tests/e2e/workspace.spec.ts` (3/3) driving
  `workspaceFiles/list|stat|read` after a real `session/create`.

## D-111 - workspaceFiles search over a bounded native walk

- **Oracle.** `workspaceFiles/search` trims the query (blank → `gateway/bad-request`),
  resolves the workspace root, lists files with ripgrep, matches names
  (case-insensitive substring) or `/`-joined paths when the query contains `/`,
  infers ancestor directories of matches, sorts by depth then path, and caps
  results (`maxResults`) and discovery (`maxEntries`), reporting `truncated`
  and `incomplete`.
- **Port.** `LiveWorkspaceFiles::search` walks the workspace with `std::fs`,
  applies literal exclusions (a name at any depth, or a path/subtree), honors
  `includeHidden`, and always excludes `.git`. Matches are de-duplicated by
  path and sorted by `(depth, path)`; the caps default to 512 results and
  100000 files and are overridable for tests.
- **Deviations.** The port does not parse `.gitignore`/global excludes or run
  ripgrep, so `respectGitignore` currently only governs `.git` (which is always
  excluded) and `incomplete` reflects the file cap rather than an rg exit.
  Symlinked entries are skipped like ripgrep. This is sufficient for the file
  tree's search box; a full ignore-rule port is DP6 work.
- **Evidence.** 4 host search tests (case-insensitive name + inferred ancestor,
  path query, exclusions/hidden/VCS, truncation/incompleteness) and the
  `workspaceFiles/search` assertions in `tests/e2e/workspace.spec.ts`.

## D-112 - workspaceFiles/changes as a version-diff watch stream

- **Oracle.** `workspaceFiles/changes(workspaceFileScopeId, path)` emits
  `{kind:'ready'}` after the watcher initializes, then a
  `{kind:'change', change:{absolutePath, version}|{absolutePath, absent}}`
  frame for each filesystem observation of that target.
- **Port.** `LiveWorkspaceFiles::changes` resolves the scope/target, takes an
  initial version, opens an `mpsc` channel with a `CancellationToken`, and
  spawns a task that emits `ready` then polls the target every 400 ms. A file's
  version is `size:mtime`; a directory's is a hash of its sorted
  `name:size:mtime` child rows, so child edits that change size or mtime are
  observed. A target that disappears produces `absent: true`; reappearance
  produces a present frame. `WorkspaceFilesApi::open_changes` forwards frames
  onto the mux; the server cancels the task on `end`/`cancel`/socket close.
- **Deviation.** The oracle consumes `fs/observed` from a native watcher; this
  port polls, so latency is up to 400 ms and an edit that preserves both size
  and mtime is missed. No `watch-unsupported` path is needed.
- **Evidence.** 2 host tests (ready → present change → absent; missing target
  and unknown scope) and `tests/e2e/workspace.spec.ts` driving a real WebSocket
  mux watch while the test edits and removes the file.

## D-113 - fileReferences/list over the Agent workspace

- **Oracle.** `fileReferences/list(agentId, query)` returns at most 20
  `{path, kind}` candidates for `@` completion. A bare query ranks a bounded
  (50000-entry) workspace index; a query with `/` lists the live directory and
  ranks its children; hidden entries are skipped unless the query is explicit
  (starts with `.` or contains `/.`); excluded directory basenames (`.git`,
  `node_modules`, `dist`, `build`, `out`, `coverage`, `target`, …) are never
  traversed or offered; scoring is name exact/prefix/includes, then path
  includes, then subsequence; ties sort directory-first, then shorter path,
  then text.
- **Port.** `crates/dsh-host/src/file_references.rs` (`LiveFileReferences`)
  resolves `agentId` through `SessionSource::artifact` cwd, walks the index or
  the requested directory with `std::fs`, skips symlinks, and implements the
  oracle's score/tie rules. `crates/dsh-web/src/file_references.rs` owns the
  namespace and argument decoding.
- **Deviation.** No cross-query index cache/invalidation; each bare query
  walks up to the entry cap. An unknown Agent answers
  `gateway/lookup-not-found` with `{field:"agentId"}` (the oracle's lookup
  error shape).
- **Evidence.** 6 host tests (name/path ranking, empty root order, directory
  queries, hidden rules, subsequence, caps/unknown agent), 3 namespace tests,
  and `fileReferences/list` assertions in `tests/e2e/workspace.spec.ts`.

## D-114 - Bootstrap repair CLI and the product recovery document

- **Plan Phase 1.** A missing or broken web profile must not leave a silent
  half-working shell. The desktop needs a first-launch install path and a
  product-level recovery surface instead of the client UI.
- **Repair CLI.** `dsh-status --ensure-web-profile [--install] [--version <v>]`
  writes/upgrades `$DSH_HOME/profiles/web` and, with `--install`, runs
  `bootstrap_web_profile` through pnpm (`DSH_PNPM`/`DSH_SIDECAR_NODE`
  overridable). It prints `{ok, profile, installed}` on success and
  `{ok:false, error}` with the exact `pnpm add` command on failure, exiting 1.
  `dsh_host::profile::PRODUCT_VERSION` is now the single version source.
- **Recovery surface.** `WebServerConfig::with_recovery(RecoveryPage)` serves a
  minimal escaped HTML document at the document route with HTTP 503 instead of
  the shell. The desktop supervisor sets it when bridge startup fails for any
  reason other than missing packages; a missing package (install disabled) is a
  documented degraded static shell, so the DP0.3 smoke and a first launch
  without network still render.
- **Evidence.** `dsh-status` arg test, supervisor fatal/degraded classifier
  test, recovery-page escaping test, and a real-server test asserting `/`
  answers 503 with the repair command and not the shell. The CLI was run against
  the prepared `/tmp/dshweb2home` (`ok:true`) and an empty home (`ok:false`
  with the exact pnpm command).

## D-115 - Plugin-manager version exemptions

- **Oracle.** `pluginManager/listVersionExemptions()` returns
  `{exemptions, warnings}` from the profile compatibility file;
  `setVersionExemption(packageVersion, runtimeVersion, enabled, acceptRisk?)`
  validates the exact identity, requires `acceptRisk` for grants, rejects a
  grant for a runtime other than the running one, rewrites
  `compatibility.json`, and returns a `ChangeResult`.
- **Port.** The bridge already had `read_profile_compatibility` and
  `set_version_exemption`; this round exposed them:
  `PluginBridge::compatibility()` and
  `PluginBridge::set_version_exemption_for(package_version, runtime_version,
  enabled, accept_risk)` (the existing method still grants for the harness
  version). `BundleSource` gained `version_exemptions`/
  `set_version_exemption`; `PluginManagerApi` serves the two endpoints with the
  oracle's argument names, and `BridgeBundleSource` returns
  `{exemptions, warnings}` and a successful `ChangeResult`.
- **Deviation.** The returned `ChangeResult` reports `application: "applied"`;
  the oracle's change pipeline may report `restart-required` for startup-only
  profiles and re-evaluate live plugins. Our host writes the file and the next
  bridge start applies it.
- **Evidence.** A namespace test covering list, set, and missing-argument
  refusal; the bridge's existing preflight tests cover validation, risk
  acknowledgement, runtime mismatch, and rewritability. `pluginManager` now has
  no missing client endpoints.

## D-116 - pluginInventory/list projected from the sidecar loader

- **Oracle.** `pluginInventory/list()` returns
  `{entries: [{entryId, moduleName, enabled, fiberPhase, diagnostic?, meta?}],
  managementAvailable, agentPresets?}` read directly from the Cordis loader.
- **Port.** `crates/dsh-host/src/plugin_inventory.rs` maps the bridge's
  `PluginRow`s (`id`, `name`, `state`) to `entryId`, `moduleName`, `enabled`,
  and `fiberPhase`. `disabled` rows are `enabled:false` with a null phase;
  `pending`/`loading`/`active`/`failed`/`unloading` map directly. With no
  bridge the projection is `{entries: [], managementAvailable: false}` so the
  namespace is always exported. `crates/dsh-web/src/plugin_inventory.rs` owns
  the method spec and dispatch.
- **Deviation.** Bundle `meta`, the failed-row `diagnostic`, and
  `agentPresets` are not projected yet: the sidecar rows do not carry them.
  `managementAvailable` is true exactly when a bridge/plugin manager is
  mounted.
- **Evidence.** 2 mapping tests (phases/disabled, empty unmanaged), 2 namespace
  tests, and `tests/e2e/plugin-inventory.spec.ts` asserting the empty snapshot
  on the real host.

## D-117 - workspace/initializeDefault

- **Oracle.** `workspace/initializeDefault()` asks the registry to register the
  account's Documents directory when it exists and returns `{workspace}` or
  `undefined`; repeat calls return the same registration.
- **Port.** `WorkspaceStore` owns a `documents` path (default
  `$HOME/Documents`, overridable with `with_documents`). The source's
  `initialize_default` returns `None` when the directory is absent or not a
  directory, otherwise registers it through the same canonical
  `create` path. `WorkspaceApi` serves `workspace/initializeDefault` with no
  arguments and returns `{"workspace": …}` or JSON `null`.
- **Deployment.** The desktop uses `$HOME/Documents`; the e2e host uses
  `<harness home>/Documents` so the fixture controls the default directory.
- **Evidence.** 2 host tests (existing directory is registered idempotently;
  missing directory yields none), a namespace null test, and
  `tests/e2e/workspace.spec.ts` asserting real registration and idempotence.

## D-118 - pluginRegistryProbe/fastest

- **Oracle.** `pluginRegistryProbe/fastest()` races
  `https://registry.npmjs.org/-/ping` and
  `https://registry.npmmirror.com/-/ping`, returns the first successful
  registry root (`new URL('/', endpoint).href`), returns `null` when disabled
  or every registry fails, and caches the winner/unavailable answer for five
  minutes.
- **Port.** `crates/dsh-web/src/plugin_registry_probe.rs` races the endpoints
  with `FuturesUnordered` (dropping the losers cancels the requests), exposes
  `LiveRegistryProbe` with a configurable endpoint list/timeout for tests, and
  caches with an `Arc<Mutex<Option<(Option<String>, Instant)>>>`. The
  namespace answers `null` when disabled or when the probe errors.
- **Deployment.** The desktop mounts the live probe; the e2e host mounts it
  disabled unless `DSH_REGISTRY_PROBE=1`, so CI never depends on the public
  network.
- **Evidence.** 3 namespace tests (winner + cache single call, disabled/error →
  null, unknown endpoint) and registry-root extraction; the e2e spec asserts
  `null` on the disabled host.

## D-119 - Verbatim file attachments and prompt receipt admission

- **Oracle.** `fileUploads/upload(agent, {data, name?})` decodes canonical
  base64, stores the bytes content-addressed (sha256), returns
  `{receiptId, file:{attachmentId,name,bytes}}`, and stages the receipt under
  the receiving Agent. `session/prompt` content may carry
  `{type:'file', receiptId}`; the host resolves receipts to the durable
  `FileAttachmentRef` before appending the user message, and an unknown/foreign
  receipt is `session/attachment-invalid`.
- **Port.** `crates/dsh-host/src/attachments.rs` stores objects under
  `$DSH_HOME/attachments/objects/<sha256>`, sanitizes the leaf name, mints
  UUID receipts scoped to the Agent (Session id), and exposes
  `LiveFileUploads`. `crates/dsh-web/src/file_uploads.rs` owns the method spec
  and dispatch; the dispatcher's `session/prompt` arm resolves file receipts
  via `resolve_prompt_content` and both `append_prompt` and the host
  `content_blocks` accept the resolved `file` block.
- **Deviation.** Image uploads and `session/attachment` (image reads with
  normalization) are not implemented; the composer's file attach works,
  images keep the web fallback. Receipts are process-local (the oracle's are
  Session-staged too) and objects are never garbage-collected yet.
- **Evidence.** 3 store tests (content addressing/idempotent objects, name
  sanitization, bad base64), 2 namespace tests, prompt-resolution and
  append-file tests, and `tests/e2e/workspace.spec.ts` uploading base64,
  resolving a receipt in `session/prompt`, checking the stored object bytes,
  and rejecting an unknown receipt (6/6 in the file).

## D-120 - session/search over the durable Session index

- **Oracle.** `session/search({query})` trims the query, rejects empty, >500
  UTF-16 units, or NUL with `gateway/bad-request`, then returns up to 20
  `{sessionId, snippet}` hits with `hasMore` from user/assistant messages,
  best first, without resuming an Agent.
- **Port.** `SessionSource::search` is implemented by `MemorySessions` (message
  bodies), `SessionDirectory` (the FTS5 `SessionIndex`), and `LiveSessions`
  (in-memory snapshots). The dispatcher normalizes the query and serves
  `session/search`; `SessionDirectory` filters current-surface user/assistant
  rows and asks for a small over-fetch so filtering does not under-fill.
- **Bug fixed.** Locally appended `user/message` events lacked `"role":"user"`,
  so `derive_surface_messages` rejected them and the FTS index never saw the
  text. `append_prompt` now writes the role, which also fixes message
  projection for the index and any role-tagged consumer.
- **Deviation.** `LiveSessions`/`MemorySessions` use a case-insensitive
  substring rather than FTS ranking; `SessionDirectory` uses the real FTS
  index. Raw FTS syntax in a query is accepted and an invalid expression is
  reported as `gateway/bad-request`.
- **Evidence.** 2 in-memory/FTS tests, a dispatcher test (hit + blank refusal),
  and `tests/e2e/workspace.spec.ts` searching a real prompted message (7/7 in
  the file).

## D-121 - Host path opening for Session workspace actions

- **Oracle.** `session/canOpenWorkspacePath()` reports whether the deployment
  can hand a Session workspace path to a native desktop.
  `session/openWorkspacePath({path, action?, application?})` verifies the Host
  path, then opens or reveals it with the native file manager;
  `session/workspacePathApplications({path})` lists file handlers and answers
  empty when desktop opening is unavailable.
- **Port.** `crates/dsh-web/src/path_actions.rs` plans `xdg-open` (Linux),
  `open`/`open -R` (macOS), and `explorer /select,` / `cmd /C start` (Windows),
  verifies a non-empty absolute existing path (`gateway/bad-request`), spawns
  the opener without waiting, and returns `{opened:true}`. Application
  discovery is not composed yet, so the application list is `[]` and opening
  with an explicit application answers `gateway/bad-request`.
- **Deviation.** Revealing a file opens its parent directory on Linux (no
  file-manager-specific selection API); the oracle may select the item.
- **Evidence.** 4 planner/validation tests and the e2e assertions for
  `canOpenWorkspacePath`, the empty application list, and a missing-path
  refusal (workspace spec 8/8).

## D-122 - Desktop native IPC for the loopback document

- **Oracle.** The Electron preload exposes `dshDesktop` only to the trusted
  application frame: window/keyboard capabilities, the directory picker, file
  actions, and related native bridges.
- **Tauri v2 model.** The webview loads `http://127.0.0.1:<port>`, which is a
  remote origin for Tauri; without a capability the ACL refuses app commands
  (`directory_pick not allowed`). Two pieces were missing: `app.withGlobalTauri`
  (so `window.__TAURI__` exists) and an app-command ACL.
- **Port.** `tauri.conf.json` enables `withGlobalTauri`; `build.rs` declares the
  app commands through `AppManifest::commands`, generating `allow-*`
  permissions; `capabilities/loopback.json` grants `core:default` plus those
  permissions to `http://127.0.0.1:*`/`http://localhost:*` on window `main`.
  The shell injects the directory-picker script (it was previously built but
  never injected) and `desktop_api_script` now exposes `openExternal`,
  `deviceInfo`, `clipboard{read,write}`, and `window{state,quit}` over the
  verified IPC.
- **Native additions.** A `device_info` command returns
  `host · platform arch`.
- **Evidence.** The desktop smoke asserts `__TAURI__`, the picker global, and a
  real awaited `deviceInfo()` (`localhost · linux x86_64`); a direct debug run
  returned the fake-zenity workspace path through `__DSH_DIRECTORY_PICKER__.pick()`.
  The boot-script test asserts the exposed command names.
- **Remaining DP5.** `fileActions` (save/saveAs + clipboard image),
  `fileDrag`, `browser`, `updates`, `textures`, context menus, and window
  controls beyond the current command set.

## D-123 - Desktop fileActions save and clipboard-image reads

- **Oracle.** `dshDesktop.fileActions.save({url,name?,mediaType?,mode})`
  returns `{status:'cancelled'}`, `{status:'requested'}`, or
  `{status:'saved', path}`; `readClipboardImage(url)` returns original bytes
  and MIME. `mode:'download'` writes without a picker; `saveAs` shows one.
- **Port.** Tauri commands `file_save` and `read_url_bytes` fetch the source
  host-side (`http(s)` and base64 `data:` URLs; blob URLs are not readable by
  the host and answer an error), sanitize the leaf name, write to
  `$DSH_DOWNLOAD_DIR`/`$HOME/Downloads` with collision suffixes for `download`,
  or use a Zenity/KDialog save dialog for `saveAs`. The preload exposes them as
  `dshDesktop.fileActions.save` / `.readClipboardImage` (bytes converted to a
  `Uint8Array`), and the app-command ACL grants `allow-file-save` /
  `allow-read-url-bytes`.
- **Deviation.** `saveAs` uses Zenity/KDialog on Linux; macOS/Windows return
  `cancelled` until their native save panels are ported. `requested` (a
  download handoff that does not save immediately) is not produced.
- **Evidence.** 2 command tests (data-URL decoding; name sanitization and
  collision suffixes) and the desktop smoke calling
  `fileActions.save({url:'data:text/plain;base64,aGk=',name:'smoke.txt'})`,
  asserting `{status:'saved'}` and the saved bytes `hi`.

## D-124 - commands/list and commands/execute over the sidecar

- **Oracle.** `commands/list(agentId)` returns name-sorted immutable
  descriptors; `commands/execute(agentId, line, submittedAttachments)` parses a
  slash line, dispatches the handler, logs `command/run`/`command/done`, and
  returns `{commandId, result}` or `undefined` for syntax/unknown names.
- **Port.** `crates/dsh-web/src/commands.rs` owns the namespace and line
  parsing; `crates/dsh-host/src/commands.rs` (`BridgeCommands`) projects the
  bridge's `commands()` descriptors and dispatches through
  `PluginBridge::execute_command`. The dispatcher validates the agent through
  `SessionSource::artifact` and answers `session/not-found` for an unknown id,
  mints a `commandId`, and normalizes a bare result to
  `{kind:'success', text}`.
- **Deviations.** Command attachments are rejected
  (`gateway/bad-request`) because the sidecar command call does not carry the
  host's staged receipts yet. The sidecar's bridge failure is mapped to
  `commands/not-found` only when its message says not found/unknown; other
  failures are `gateway/internal`. Descriptors omit the oracle's
  `definitionId` (the bridge does not expose it).
- **Evidence.** 4 namespace tests (list/execute, non-slash no-op, failure
  mapping, parser), 1 host no-bridge test, the registration test, and
  `tests/e2e/workspace.spec.ts` listing an empty registry, no-op dispatch, the
  unavailable slash command, and an unknown agent (9/9 in the file).

## D-125 - session/projections and session/wait

- **Oracle.** `session/projections({sessionId})` returns a `sequenced` block
  (`asOfSeq` + projection values) for an attached Session, cached hints during
  migration, or null when absent. `session/wait({sessionId,…})` returns
  `{reason:'idle'|'input-required'|'timeout', state, output}`.
- **Port.** `session/projections` returns
  `{kind:'sequenced', asOfSeq: cursor, values}` with the header
  `workingDirectory`/`agentPreset` and the latest `session/title` title; an
  unknown Session answers null. `session/wait` answers `idle` with the current
  `session/state` and an empty bounded output, because the Rust host has no
  in-flight turn state yet.
- **Deviation.** Projection coverage is the three keys above; the oracle's
  model/goal/image-limit projections and migration hints are not computed.
  `wait` never blocks: it is a passive snapshot until the agent runner exposes
  running state.
- **Evidence.** A dispatcher test (sequenced title/cwd + idle wait) and the
  e2e assertions after `session/rename` (workspace spec 9/9).

## D-126 - llm provider directory

- **Oracle.** `llm/listProviders()` returns registered `{id,name}` routes;
  `listConfigurableProviders()` returns the dormant directory
  (`{provider,displayName,settingsNs,settingsPath,…}`); `discoverModels`
  interrogates an adapter-registered discovery or throws
  `llm/model-discovery-rejected` with `{settingsNs, baseURL?}`.
- **Port.** `crates/dsh-web/src/llm.rs` projects `listProviders` from
  `dsh-model-catalog` (`ProviderInfo {id,name}`), answers an empty configurable
  directory (the shipped catalog declares no dormant routes), and refuses
  discovery with the oracle's code/message/details. The dispatcher mounts the
  three endpoints directly (no host state).
- **Deviation.** No adapter I/O: `discoverModels` never succeeds, and the
  configurable directory stays empty until the catalog carries settings
  namespaces.
- **Evidence.** 2 namespace tests and the e2e provider/discovery assertions
  (workspace 10/10).

## D-127 - web/listProviders

- **Oracle.** `web/listProviders()` returns `{search, fetch}` arrays of
  registered `{id, title?, description?}` providers; availability does not
  filter the lists.
- **Port.** `crates/dsh-web/src/web_providers.rs` answers
  `{search: [], fetch: [{id:"http", description:{en,zh}}]}`: the host composes
  the anonymous HTTP(S) fetch provider and no search provider. The existing
  `crates/dsh-web/src/web.rs` tool runtime is untouched (a first edit
  accidentally overwrote it; it was restored byte-for-byte from `HEAD`).
- **Deviation.** Search providers are empty; a deployment that mounts a search
  provider must extend this projection.
- **Evidence.** 2 namespace tests and the e2e assertion (workspace 10/10).

## D-128 - skills/list over the local filesystem provider

- **Oracle.** `skills/list({sessionId})` inspects the Session cwd, scans the
  project/user/bundled skill roots, parses `SKILL.md` front matter, and returns
  user-invocable `{name, path?, description, whenToUse?, modelInvocable}`
  entries; an unknown Session is `session/not-found` and an absent registry is
  `gateway/internal`.
- **Port.** `crates/dsh-host/src/skills.rs` scans, in priority order, the
  bundled root (`$DSH_BUNDLED_SKILL_DIR`), `<cwd>/.dsh/skills`,
  `<cwd>/.agents/skills`, `$DSH_HOME/skills`, and `~/.agents/skills` up to four
  levels deep, skips symlinks/hidden dirs, parses the top-level front matter
  keys plus the nested `invocation.{modelInvocable,userInvocable}`, filters
  `userInvocable: false`, and lets the first root to name a skill shadow later
  ones. `crates/dsh-web/src/skills.rs` owns the method and `{skills}` wrapper.
- **Deviation.** The parser handles inline YAML scalars (quoted or plain) and
  the `invocation` block; block scalars, anchors, and provider-specific
  metadata are not parsed. A skill whose directory lacks `SKILL.md` is ignored.
- **Evidence.** 3 host tests (root priority/shadowing/filtering, unknown
  Session, front-matter parsing), 2 namespace tests, and the e2e demo skill
  (workspace 11/11).

## D-129 - session/selectModel and initializeDefaultModel

- **Oracle.** `selectModel({sessionId, provider, model, reasoningEffort?})`
  resolves the selection and returns `{selected}`; `initializeDefaultModel()`
  saves the first account model when no provider API key exists and returns
  void.
- **Port.** `selectModel` verifies the Session exists, resolves the exact route
  through `dsh-model-catalog`, validates a supplied reasoning effort against the
  route's efforts, and returns `{selected:{provider,model,reasoningEffort?}}`.
  An unknown route/model is `session/provider-models-unavailable` with
  `{provider}`; an unknown effort is `gateway/bad-request`.
  `initializeDefaultModel` is a no-op returning `null`.
- **Deviation.** The selection is not durably persisted on the Session or the
  account default yet; the client shows the accepted selection for the open
  view only. The account-provider default flow awaits the account namespace.
- **Evidence.** A dispatcher test (catalog selection, unknown route,
  initialize) and the e2e model-catalog selection (workspace 12/12).

## D-130 - session/events history page

- **Oracle.** `session/events({address:{kind:'session',sessionId},…})` is the
  event-page alias of `session/page`: a `SessionEventsPage`
  (`records`, `hasMore`, `cursor`) over a durable Session address.
- **Port.** The dispatcher serves `session/events` through the existing
  `session/page` handler and spec shape (`request` with `address`); the host's
  existing `{records, hasMore, cursor}` response is already the events page.
- **Deviation.** `subagent` addresses are refused by `address_session_id`
  (no subagent catalog); `turnWindow` is ignored by the page handler.
- **Evidence.** A dispatcher test (prompt → one record, cursor 1) and the e2e
  history-page assertion after a prompt (workspace 12/12).

## D-131 - session/fork

- **Oracle.** `fork({sessionId, atSeq?, allowMigration?, origin?})` creates a
  child Session from an inclusive source prefix (default: the log end),
  returns `{sessionId}`, and marks the child seeded with its parent.
- **Port.** `SessionSource::fork` is implemented by `MemorySessions`,
  `SessionDirectory`, and `LiveSessions` through a shared `fork_artifact`:
  copy the header (new UUID id, fresh createdAt, `parentSession` = source,
  `isSeeded: true`, `seedLength`, optional `origin`), copy events `0..=atSeq`
  (default the full log), and set `inheritedEventCount`. A cut beyond the log
  answers `gateway/bad-request`.
- **Deviation.** `allowMigration` is ignored (no migration state);
  `atSeq` defaults to the full log rather than the latest completed turn.
- **Evidence.** A dispatcher test (full fork cursor 2 with the copied title,
  `atSeq:0` child cursor 1, beyond-log refusal) and the e2e fork after rename
  (workspace 12/12).

## D-132 - session/observeProjections stream

- **Oracle.** `session/observeProjections({sessionId})` emits `{type:'ready'}`
  then `{type:'projection', seq, changes:[{key,val}]}` for each committed event
  that changes a client-visible projection.
- **Port.** `Dispatcher::open_projections` sends `ready`, polls the Session
  artifact every 500 ms, and on a cursor advance diffs the projection values
  (cwd/agentPreset/title) against the previous set, emitting only changed keys
  as a `projection` frame. The server cancels the task on end/cancel/socket
  close; unknown Sessions answer `session/not-found`.
- **Deviation.** Polling replaces the index's change feed, so latency is up to
  500 ms; the projection key set remains the three keys from D-125.
- **Evidence.** The e2e opens the real mux stream, renames the Session, and
  observes `{seq:1, changes:[title]}`, then cancels (workspace 13/13).

## D-133 - session/updateQueue

- **Oracle.** `updateQueue({sessionId, itemId, action:{kind:'edit'|'remove'|'steer',
  content?}})` mutates one pending live-Agent inbox item and returns
  `{accepted:true}`.
- **Port.** The endpoint validates the Session, `itemId`, and the action kind,
  then answers `gateway/bad-request` with
  `{sessionId,itemId,kind}` because this host has no pending inbox: prompts
  append to the log immediately and no turn queue exists yet.
- **Deviation.** Once the agent runner exposes running turns and a queue, this
  endpoint should apply the edit/remove/steer to that queue instead of
  refusing.
- **Evidence.** A dispatcher test (no-pending refusal, unknown Session
  conflict, invalid kind) and the e2e refusal assertion (workspace 13/13).

## D-134 - session/attachment reads stored objects

- **Oracle.** `attachment({sessionId, attachment:ImageAttachmentRef})` reads one
  durable image blob, verifies id/format/bytes/dimensions, and returns the
  supplied reference plus base64 `data`.
- **Port.** `FileUploadsSource::read` (and `AttachmentStore::read_object`)
  reads a stored object only for a 64-hex-char id (no traversal); the
  dispatcher returns `{attachment, data}` with canonical base64 and answers
  `session/attachment-invalid` for an unstored id.
- **Deviation.** Image normalization/dimension verification and the image
  upload route are not implemented; the endpoint serves any object stored by
  `fileUploads/upload` and preserves the caller's reference fields, so images
  work once their upload path lands.
- **Evidence.** A host read-object test (safe ids + traversal rejection), a
  dispatcher test (base64 + invalid id), and the e2e attachment read after a
  real upload (workspace 13/13).

## D-135 - productAnalytics is off

- **Oracle.** The Desktop app may mount `productAnalytics` with a telemetry
  sink: `enabled()`, `report(event)` (no-op when disabled), and a
  `watchPolicy` stream of the current boolean policy.
- **Port.** The Rust host has no telemetry destination, so the namespace is
  mounted disabled: `enabled` returns false, `report` accepts and drops the
  event (returns null), and `watchPolicy` streams a constant false then waits
  for cancellation. This avoids sending unsolicited analytics.
- **Deployment.** Enabling analytics requires a sink and a product decision;
  the namespace shape is ready for that.
- **Evidence.** A namespace test and the e2e unary + mux-stream assertions
  (workspace 14/14).

## D-136 - sessionStatus read records

- **Oracle.** `sessionStatus/mark(sessionId, action)` advances the acknowledged
  read turn (`acknowledge`) or raises/keeps a manual-unread reminder, and
  `sessionStatus/follow` streams a baseline of `{sessionId, completedTurn,
  failed, readTurn, manualUnread}` plus whole-record changes.
- **Port.** `crates/dsh-web/src/session_status.rs` keeps the records in memory
  (shared `Arc<Mutex<BTreeMap>>`), validates the action, updates the read
  turn/manual flag, broadcasts `changed`, and streams the baseline + changes
  with a lagging reader receiving a fresh baseline. The dispatcher validates
  the Session; the server cancels the follow task on end/cancel/close.
- **Deviation.** Turn completion is not produced yet, so `completedTurn` and
  `failed` stay at their initial values and `acknowledge` therefore cannot
  advance `readTurn`; `unread` works immediately.
- **Evidence.** 3 namespace tests (mark, validation, follow baseline/change/end)
  and the e2e mark + mux-stream assertion (workspace 15/15).

## D-137 - messageFeedback over Session log events

- **Oracle.** `messageFeedback/put` validates the note (non-blank, ≤8192 UTF-8
  bytes), requires an append-origin assistant message, checks `ifVersion`
  against the current item, appends `feedback/message-put`, and returns
  `{ok:true,value:item}` or `{ok:false,error:{code,…}}`; `delete` version-checks
  then appends `feedback/message-delete`; `list` derives current items.
- **Port.** `crates/dsh-web/src/message_feedback.rs` derives items from the
  Session artifact, validates the note/rating/target/version, and writes the
  same events through the new `SessionSource::append_event` (memory, directory,
  live). Business failures are result values, not RPC failures.
- **Deviation.** The assistant-target check accepts an `assistant/message` whose
  `message.id` or `id` matches; feedback is not mirrored to a separate durable
  cache, but it is durable in the log. Concurrent writers are serialized by the
  store lock rather than the oracle's per-session operation tail.
- **Evidence.** 2 namespace tests (put/list/delete + version conflict; note
  blank/too-large, target and session misses) and the e2e list/target/session
  assertions (workspace 16/16).

## D-138 - permissionPresets catalog and switch

- **Oracle.** `permissionPresets/catalog` returns the configured preset options
  (`read-only`, `workspace-write`, `danger-full-access` in the base+web
  bundles), the same list as default options, and the composition default;
  `set({sessionId, preset})` refuses an unknown preset or non-live Session and
  appends `permission/preset` plus the sandbox/approval knob events, returning
  the current selection.
- **Port.** `crates/dsh-web/src/permission_presets.rs` serves the catalog with
  the three base presets (`defaultPreset: workspace-write`) and appends the
  three events through `SessionSource::append_event`, returning
  `{currentValue}`. Unknown names/sessions answer `gateway/bad-request`.
- **Deviation.** The catalog is static (no live `auto` contribution or user
  settings); persisted-only sessions are accepted because the host cannot
  distinguish them from live ones, and the projection is not yet read back (the
  returned value is the written preset).
- **Evidence.** 3 namespace tests (catalog, event sequence/knobs,
  unknown preset/session) and the e2e catalog + switch + refusal (workspace
  17/17).

## D-139 - agentPresets roster, document, and switch

- **Oracle.** `agentPresets/list` returns the declared roster ordered by `order`
  then id with `isDefault`; `read({agentPreset})` returns the child-plugin list
  YAML (or `agent-preset/not-found` with the available ids); `select(agent,
  agentPreset)` refuses after the conversation has started
  (`agent-preset/locked`) and recomposes the Agent's plugin tree.
- **Port.** `crates/dsh-web/src/agent_presets.rs` serves the four web-bundle
  presets (`standard` default, `ptc`, `minimal`, `cordis`), extracts the
  `plugins:` block from the profile's shipped `presets/<id>.patch.yml` for
  `read`, and for `select` appends a `session/agent-preset` event when the log
  has no `turn/end` (otherwise `agent-preset/locked`). Session creation now
  records the requested preset on the header, and the projection reads the
  latest selection event over the header value.
- **Deviation.** The roster is static (no user-defined presets), `select` does
  not recompose the sidecar plugin tree (only records the selection), and the
  read content is empty when the shipped patch directory is absent.
- **Evidence.** 3 namespace tests (roster/read/not-found, select + lock,
  `plugins:` extraction) and the e2e list/read/select/projection assertion
  (workspace 18/18).

## D-140 - settings/openSettingsDocument

- **Oracle.** `openSettingsDocument()` awaits the provider's `prepareDocument`,
  opens the resulting path in the Host text editor, and returns `{opened:true}`;
  preparation/open failures are `gateway/internal`, cancellation
  `gateway/cancelled`.
- **Port.** `SettingsView::prepare_document` returns the composed store's
  `settings.patch.json`, creating the directory and an empty `{}` document when
  absent (or the absent-provider diagnostic). The dispatcher plans and spawns
  the platform opener through `path_actions` and returns `{opened:true}`.
- **Deviation.** No cancellation plumbing (synchronous call); the opener is the
  OS default rather than a configurable text editor.
- **Evidence.** 2 `SettingsView` tests (prepare creates the document; absent
  provider refuses) and the e2e `opened:true` assertion (workspace 19/19).

## D-141 - remoteAccess follow (owner baseline)

- **Oracle.** `remoteAccess/follow` streams `{type:'baseline', owner:true}` for
  the owner principal, or `{type:'baseline', owner:false, grants}` plus
  upsert/remove frames for a non-owner.
- **Port.** The launch-token client is the owner, so `crates/dsh-web/src/remote_access.rs`
  emits `{type:'baseline', owner:true}` and waits for cancellation via the mux
  stream. No per-resource grants exist to publish.
- **Deviation.** No non-owner principals or grant/revoke publishing; a future
  shared/remote principal needs the grants model.
- **Evidence.** 2 namespace tests (unknown unary, owner baseline + end) and the
  e2e mux baseline assertion (workspace 20/20).

## D-142 - job namespace (no background jobs)

- **Oracle.** `job/list` streams `{type:'rows', jobs}` for a Session's visible
  background jobs, `job/follow` streams one job's output/settlement, and
  `job/kill` admits a human cancellation or answers `job/not-found`.
- **Port.** `crates/dsh-web/src/jobs.rs` streams one empty `rows` frame for
  `job/list`, answers `job/not-found` with `{sessionId, jobId}` for
  `job/kill`, and emits the same error frame for `job/follow`. The Rust host
  runs no background shell jobs.
- **Deviation.** Once the sidecar tool runtime owns jobs, these should proxy
  the registry; until then a job can never exist.
- **Evidence.** 2 namespace tests (kill miss, empty list stream) and the e2e
  list/kill assertions (workspace 21/21).

## D-143 - mcpManager without a manager

- **Oracle.** `mcpManager/watch` streams the managed server views,
  `restart(name)` remounts one configured/registered server (unknown throws),
  and `probe(name)` connects/list/close and returns an `McpProbeResult`.
- **Port.** The Rust host owns no MCP manager (the sidecar's MCP plugins do), so
  `watch` streams an empty list and `probe`/`restart` answer
  `gateway/bad-request` with `{name}` for an unknown server.
- **Deviation.** No MCP servers can be configured or managed from this host
  until the sidecar manager is proxied.
- **Evidence.** 2 namespace tests (unknown probe/restart, empty watch) and the
  e2e watch/probe assertions (workspace 22/22).

## D-144 - sessionReferenceResolver candidates

- **Oracle.** `candidates(agent, query)` lists other Sessions with
  `{sessionId, label, displayTitle?, cwd?, sameWorkspace, createdAt, mention}`,
  same-workspace first, text-ranked, and the canonical
  `@[label](dsh-session:<base64url(JSON id)>)` mention.
- **Port.** `crates/dsh-web/src/session_references.rs` lists the Session source,
  excludes the requesting agent, derives the label from the latest
  `session/title` (else the id), filters by a case-insensitive query over
  label/id/cwd, sorts same-workspace then label/id, limits to 10, and encodes
  the mention exactly (`URL_SAFE_NO_PAD` of `serde_json` id, label escaped).
- **Deviation.** No projection-cache title lookup (reads each listed log), and
  candidate ranking is same-workspace then label rather than the oracle's fuzzy
  text-index order.
- **Evidence.** 3 namespace tests (order/exclusion/mention, query filter,
  unknown agent) and the e2e candidates/mention/filter (workspace 23/23).

## D-145 - sessionFeedback, agentTeams, and toolResults

- **Oracle.** `sessionFeedback/record` appends a `feedback/record` event and
  returns `{ok:true,value:{recorded:true}}` (or a `session-not-found` result
  union); `agentTeams/setEnabled` appends `team/mode` only on a change;
  `toolResults/watch` streams `{available:false}` until a tool result is
  indexed.
- **Port.** `crates/dsh-web/src/misc_remotes.rs` appends the feedback event
  (trimmed text, optional category), toggles `team/mode` for a live Session,
  and streams a constant `{available:false}` for the tool-result watch. The
  host never indexes tool results.
- **Deviation.** Session feedback is text/category only (no anonymous user
  id), Team mode has no root/subagent check, and tool results are never
  available until an agent/tool index is composed.
- **Evidence.** 3 namespace tests and the e2e record/toggle/watch assertions
  (workspace 24/24).

## D-146 - connectorAccounts and subagents without runtimes

- **Oracle.** `connectorAccounts/watch` streams registered account operations,
  `start`/`cancel` drive one account; `subagents/prompt`,
  `interruptByUser`, and `selectModelByUser` control a local child Session.
- **Port.** `crates/dsh-web/src/unavailable_remotes.rs` streams
  `{accounts:[]}` for the connector watch, answers
  `gateway/bad-request` (`{key}`) for unknown connector controls, and refuses
  all three subagent controls with a "no subagent runtime" diagnostic.
- **Deviation.** No connector accounts or subagent runtime exist until the
  sidecar plugins are proxied; this is honest unavailability rather than a
  silent no-op.
- **Evidence.** 3 namespace tests and the e2e watch/start/prompt assertions
  (workspace 25/25).

## D-147 - officeKit, userQuestions, actionCards, pluginRecommendations

- **Oracle.** `officeKit` renders Office documents and reports a generation;
  `userQuestions/answer` replies to a live ask (`attachWait` streams the
  remaining time); `actionCards/act` and `pluginRecommendations/describe`
  resolve recommendation cards.
- **Port.** `crates/dsh-web/src/unavailable_remotes.rs` answers
  `gateway/bad-request` for the Office renderer and both card endpoints (the
  card id is in details), `false` for `userQuestions/answer` (no pending
  question), and ends the `attachWait` stream immediately.
- **Deviation.** No document renderer, ask registry, or recommendation catalog
  is composed; these answer honest unavailability rather than fabricate data.
- **Evidence.** 1 namespace test (Office/cards/answer) plus the e2e
  answer/Office/card assertions (workspace 25/25). A dispatcher-level test
  caught the missing RPC dispatch arms for these four endpoints.

## D-148 - goals lifecycle over Session events

- **Oracle.** `goals/get` returns the current `GoalView` (snapshot + rounds,
  timestamps, activation); `create` returns `{ref}`; `edit`/`pause`/`resume`/
  `complete` are compare-and-set mutations returning the view; `clear` writes a
  tombstone and returns the next `GoalRef`.
- **Port.** `crates/dsh-web/src/goals.rs` folds `goal/change`/`goal/clear`
  Session events, enforces the CAS revision per mutation, applies the phase
  transitions (`active` → `paused`/`complete`, `paused`/`blocked` → `active`),
  and derives `activation` from the durable phase (`armed` while active).
  Errors: `goal/not-found`, `goal/stale-revision`, `goal/invalid-transition`,
  `goal/already-current`, `gateway/bad-request`.
- **Deviation.** `roundsStarted` stays zero because admitted goal-round user
  messages are not folded yet; the `goal` session projection is not exposed
  through `session/projections`.
- **Evidence.** 2 namespace tests (full lifecycle, validation/stale ref) and
  the e2e create/get/pause/resume/complete/clear (workspace 26/26).

### D-148 follow-up - goals use the shared domain format

The `goals` namespace now folds and writes through `dsh_goal`
(`fold_goal`, `GoalSnapshotChange::to_value`, `GoalClearChange::to_value`), so
its `goal/change` data is the same `{kind,version,operation,goal,roundsStarted,
createdAt,updatedAt}` shape the goal tools and any projection consume. The wire
view remains flat (`GoalSnapshot` fields + rounds/timestamps/activation).

## D-149 - schedule namespace over dsh-schedule

- **Oracle.** `schedule/create|list|catalog|view|edit|deleteInactive|
  deliveryLimits` manage host-wide durable tasks (typed timing, targets,
  optimistic `updatedAt`); `run` delivers one task now; `history` pages saved
  deliveries.
- **Port.** `crates/dsh-host/src/schedule.rs` opens
  `$DSH_HOME/schedules.json` through `ScheduleService` and validates `session`
  targets against `SessionSource` (creation advertised). `crates/dsh-web/src
  /schedule_api.rs` maps the seven management endpoints, including
  `ScheduleTiming::from_value`, the target union, the catalog projection, and
  `schedule/input-invalid` mapping. `run`/`history` answer
  `gateway/bad-request` (no delivery executor exists yet).
- **Deviation.** No ticker/delivery loop, so tasks never fire and `run` is
  unavailable; `session` targets validate existence but archive/delegation
  checks are not composed.
- **Evidence.** 2 namespace tests + 1 host test and the e2e
  create/list/view/edit/delete/refusal (workspace 27/27).

## D-150 - account is signed out

- **Oracle.** `account/getState` reports `signed-out` or `credential-stored`
  with an optional sign-in attempt and usage/top-up links; profile/balance/
  notifications return null while signed out; `startSignIn` runs the OAuth
  flow; `watch` streams the view and `watchExpiry` emits credential expiries.
- **Port.** `crates/dsh-web/src/account_api.rs` answers the signed-out view
  (`attempt:null`, empty link strings), null detail reads, `false` for
  notification reports/running-task probes, the same view for cancel/sign-out,
  and an explicit `gateway/bad-request` for `startSignIn` (no OAuth client).
  `watch` emits one signed-out frame then idles; `watchExpiry` has no replay.
- **Deviation.** No DeepSeek Platform client, links, or sign-in; the account
  panel shows signed out and sign-in fails with a clear diagnostic.
- **Evidence.** 2 namespace tests and the e2e state/profile/sign-in/watch
  assertions (workspace 28/28).

## D-151 - terminal roster and PTY allocation

- **Oracle.** `terminal/environment|shells|list|create|rename|close|watch|
  retain` manage Session-scoped PTYs (client-generated ids, dimensions,
  titles, retention keep-alive); `attach` carries a bidirectional
  frame/input RemoteStream.
- **Port.** `crates/dsh-web/src/terminal_api.rs` registers
  `dsh_terminal::PtyBackend::bash()`, resolves the cwd from the Session,
  validates ids/dimensions, allocates through `TerminalService::spawn_session`,
  tracks client-id metadata in memory, maps snapshots to `WebTerminalInfo`,
  polls the roster for `watch`, and emits `{type:'retained'}` keep-alives.
  Limits mirror the controller defaults (4096 input bytes, 2 MiB buffered,
  500×200, 1000 scrollback). `attach` answers `gateway/invocation-unavailable`
  because the mux has no client→server stream input frame (D-151).
- **Deviation.** No interactive attach/render stream yet; titles/shell/control
  metadata is process-local; retention quota and sandbox-mode fields are not
  modelled.
- **Evidence.** 2 namespace tests and the e2e environment/shells/create/rename/
  list/attach-refusal/close (workspace 29/29).

## D-152 - dynamicCordisRunner without a dynamic Cordis runtime

- **Oracle.** `dynamicCordisRunner/*` runs process-local dynamic Cordis
  plugins (host/client halves, approvals, invoke, inspect) over a registry.
- **Port.** `crates/dsh-web/src/dynamic_runner.rs` answers the contract's
  non-mutating shapes: `inventory` `[]`, `resolveRequestRun`/
  `resolveInspectQuery` `{accepted:false}`, `syncInspectManifest`/failure
  reports `null`, `runHostHalf` `{ok:false,message}`, `invoke`
  `{ok:false,code:'plugin-not-running',…}`, settle/stop/undefine
  `{ok:false,reason:'plugin-missing',…}`, and `getClientCode`
  `gateway/bad-request`.
- **Deviation (architectural).** The Rust host has no Cordis runtime, so no
  dynamic plugin can be defined or run; this closes the client descriptor
  matrix with honest unavailability rather than a silent no-op.
- **Evidence.** A namespace test and the e2e inventory/resolve/invoke/stop/
  sync/getClientCode assertions (workspace 30/30). **The parity audit now
  reports 0 missing client endpoints.**

## D-153 - Desktop activates the native directory-picker client surface

- **Problem.** Serving `directoryPicker` on the host was not enough: the
  web-app bundle lists no directory-picker client module, so
  `ui-workspace`'s directory-flow slots stayed empty and the Choose Workspace
  button did nothing (`flowAvailable` false).
- **Port.** `crates/dsh-host/src/client_surfaces.rs` appends the installed
  `@deepseek-ai/dsh-client-ui-directory-picker-native` row (bundle, version,
  `dsh.client.inject`, locale assets) to the merged core+bridge roster when the
  profile carries it. The desktop supervisor wraps the merged source with
  `directory_picker_surface(modules, profile/node_modules)`. The native surface
  uses `__DSH_DIRECTORY_PICKER__` when present, else the remote
  `uiWorkspace.pickDirectory()`, and registers all three directory-flow slots.
- **Evidence.** The bridge webview now serves 84 rows including the surface;
  `tests/desktop/workspace.mjs` clicks the workspace affordance, the fake
  Zenity chooser returns the temp workspace, and the workspace appears with a
  new session (no plugin-failure panel). `bridge.mjs` remains the roster smoke.
- **Recovery note.** A first edit accidentally overwrote the untracked
  `crates/dsh-host/src/client_modules.rs`; it was restored byte-for-byte from
  the session-diff snapshot, and the new surface lives in its own module.

## D-154 - Window controls on `dshDesktop.window`

- **Preload inventory.** `dshDesktop` now exposes `protocolVersion`,
  `keyboard`, `openExternal`, `deviceInfo`, `clipboard{read,write}`,
  `fileActions{save,readClipboardImage}`, and
  `window{state,quit,minimize,toggleMaximize,setFullscreen,close}`.
  `fileDrag`, `browser`, `updates`, and `textures` remain omitted: their client
  modules fall back to web behavior and the Linux shell has no native
  implementation for them yet.
- **Port.** Tauri commands `window_minimize`, `window_toggle_maximize`,
  `window_set_fullscreen`, and `window_close` are declared through
  `AppManifest::commands`, granted in `capabilities/loopback.json`, and invoked
  from the injected script (only when `__TAURI__` exists).
- **Evidence.** The desktop smoke calls `toggleMaximize`, `setFullscreen(false)`,
  and `state()` and asserts boolean/state results (`localhost · linux x86_64`,
  window state 1280×820). Boot-script tests assert the command names.

## D-155 - Plugin manager and Discover UI in the desktop product

- **Problem.** The plugin-manager client UI was served by the bridge profile,
  but the plugin-market client surface (`@deepseek-ai/dsh-client-ui-plugin-market`)
  was not in the roster, so the Discover tab never mounted.
- **Port.** `product_surfaces` appends both the native directory-picker and the
  plugin-market client rows when the installed profile carries them (generic
  `append_surface`). The plugin manager page is reachable from the sidebar
  "插件" control and renders installed bundles plus the Discover tab.
- **Evidence.** The bridge webview serves 85 rows including the market surface;
  `tests/desktop/plugins.mjs` clicks the plugin affordance, asserts the
  installed/Discover tabs, and opens Discover (user-configured index empty
  state). No official index URL is invented; the immutable official bundle
  catalog remains the built-in marketplace.

## D-156 - Settings page click-through e2e

- **Oracle.** The account menu carries a settings entry; the settings page
  exposes general/appearance/models/plugins sections.
- **Port.** `tests/desktop/settings.mjs` opens the account menu in the real
  Tauri webview, clicks the localized settings item by role/text, and asserts
  the settings page renders (general/appearance/models/plugins vocabulary).
- **Evidence.** The run passes against the prepared web profile (``settings:
  open``). Together with `workspace.mjs` and `plugins.mjs` this covers the three
  primary user surfaces.

## D-157 - Desktop e2e isolates per-run Harness state

- **Problem.** The prepared `/tmp/dshweb2home` accumulated `workspaces.json`
  across runs, so clicking Choose Workspace opened the workspace picker listing
  stale workspaces instead of creating the deterministic new workspace.
- **Port.** `startSession({ profileFrom })` creates a fresh temp `DSH_HOME` and
  symlinks `profiles/web` to the prepared installed profile. The bridge, client
  surfaces, and sidecar resolve through the symlink, while the workspace
  registry, attachments, schedules, and settings remain per-run.
- **Evidence.** `bridge.mjs`, `workspace.mjs`, `plugins.mjs`, and `settings.mjs`
  all pass with no `DSH_HOME` override (85 rows; workspace/session; Discover;
  settings).

## D-158 - Deterministic plugin-market fixture

- **Oracle/plan.** The market Discover flow is verified against a fixture index
  (list/search/detail/versions) without inventing an official index URL.
- **Port.** `dsh_host::market_fixture(settings)` mounts `PluginMarket` over a
  static index body and a `StaticProfile`; `dsh-e2e-host --market-fixture` (and
  `startHost({marketFixture:true})`) selects it. The fixture advertises two npm
  plugins (`dsh-a@1.0.0`, `dsh-b@2.0.0`).
- **Evidence.** `tests/e2e/market.spec.ts` lists the configured index, searches
  the fixture (total 2, order, default version, `not-installed` status, null
  `nextOffset`), and observes the fetched index title. The official catalog
  remains the built-in marketplace; remote indexes are user-configured.

## D-159 - Parity matrix artifact covers modules, surfaces, and preload

- **Plan Phase 6.** The parity matrix must cover host endpoints, client
  modules, desktop preload members, and product surfaces.
- **Port.** `compat/parity/audit.mjs` now also extracts the vendored core
  client-module roster (30 rows), the desktop `PRODUCT_SURFACES` (native
  directory picker + plugin market), and the `dshDesktop` preload members from
  the boot script, and writes them into `compat/parity/matrix.json`.
- **Current snapshot.** 168 client endpoints vs 175 Rust endpoints (0 missing,
  7 internal/readAloud extras), 30 core client modules, 2 desktop surfaces,
  preload `{clipboard, deviceInfo, fileActions, keyboard, openExternal,
  protocolVersion, window}`.

## D-160 - Install lifecycle test against the real sidecar

- `crates/dsh-plugin-bridge/tests/install_lifecycle.rs` copies the checked-in
  fixture profile to a temp dir, boots the real sidecar, installs a local
  `link:` package (`dsh-fixture-install@1.0.0`) through
  `plugins/install`, asserts `InstallReport.package_name/version` and the
  profile manifest dependency, then uninstalls through `plugins/uninstall` and
  asserts the manifest is restored. The fixture is a plain mounting package, so
  no registry, network, or native build is involved; the test skips when Node
  24 or pnpm is absent.
- The test runs in the normal `cargo test -p dsh-plugin-bridge` gate and passed
  in 1.05 s.

## D-161 - Bootstrap profile approves the native build scripts

- The shipped `PROFILE_WORKSPACE_CONFIG` now carries:
  `allowBuilds: {'@deepseek-ai/dsh-subprocess-local': true, koffi: true,
  node-pty: true, protobufjs: true}`. Without it `pnpm add` exits 1 on
  `ERR_PNPM_IGNORED_BUILDS` while installing `@deepseek-ai/dsh`, so
  `dsh-status --ensure-web-profile --install` and the desktop bootstrap
  install would fail after a long resolve.
- `crates/dsh-host/src/profile.rs` tests assert the keys are present.
- Remaining sidecar readiness gap (not a bootstrap failure): six include
  plugins (`session-persistence-jsonl`, `storage-json`, `commands`, `tools`,
  `tool-registry-native`, `office-kit`) report `phase:"load"` failures, so the
  sidecar inventory shows 0 tools even though the native builds now exist.
  Direct ESM import of each module succeeds; the failure is in their Cordis
  apply/service context. The install/remove path is unaffected; follow-up.

## D-162 - Sidecar path services are functions

- `PluginHost.initialize` provided `dshHomePath` as the home **string**, but the
  oracle's profile configs interpolate `!!js dshHomePath('sessions')` and
  `!!js dshPath('cache', ...)`. The loader then threw
  `TypeError: dshHomePath is not a function` for `storage-json`,
  `session-persistence-jsonl`, `tool-registry-native`, and `office-kit`.
- The sidecar now provides both helpers as functions: `dshHomePath(...segments)`
  joins onto the requested home, and `dshPath(location, ...segments)` honors
  `{category, dshHome}`. Verified against `/tmp/dshweb2-copy`: all four load.

## D-163 - Bootstrap patch disables host-owned service rows

- The shipped profile composition mounts `@deepseek-ai/dsh-tools` and
  `@deepseek-ai/dsh-commands`, while the sidecar installs its own `tools` and
  `commands` shims for the Rust host. Both register the service at the root and
  the real plugins failed with `service "tools"/"commands" has been registered`.
- `PROFILE_PATCH_CONFIG` now disables the `tools` and `commands` rows. Plugins
  injecting either service still get the sidecar shim, so their registrations
  reach the Rust host; the real providers (which contribute no `dsh.client`
  surface) are not mounted. Existing profiles need the same patch added by hand
  (the bootstrap writes the file only when absent).

## D-164 - Tool shim adopts scoped registries

- `@deepseek-ai/dsh-tool-registry-native` calls `ctx.tools.setRoot(new
  NativeToolRegistry())` and `tool-agent-team` calls `ctx.tools.include(local)`.
  The shim only had `register/list/call`, so both failed.
- `ToolsService` now implements `setRoot(root)` and `include(registry)` by
  adopting every definition the source's `getAll()` returns into its flat map
  (ignoring duplicates and invalid candidates). The Rust host still executes
  tools; the root is kept for descriptor inventory only.
- Result on the prepared profile: failed plugins 6 → 0, tools 0 → 4,
  client modules 78 → 80. Remaining pending rows are the web transport layer
  (`web-startup`, `webserver`, `connection`, …), which the Rust host owns.

## D-165 - Bundle install/enable/update/uninstall lifecycle test

- `crates/dsh-plugin-bridge/tests/install_lifecycle.rs` now also installs a
  fixture **bundle** (`dsh.bundle.patch` + `dsh.client` + `./client` export)
  from a `link:` spec, asserts the bundle lands in `dsh.profile.bundles`, its
  tool appears and answers through `tools/call`, and its client-module row is
  in the inventory. It then disables and re-enables the layer (row/tool absent
  and restored), and uninstalls it (manifest dependency and bundle selection
  restored).
- Update semantics: the sidecar documents that a changed entry point applies
  after a **restart** (module hot replacement needs Node's internal ESM loader),
  so the test updates to a v1.1.0 bundle and re-boots the bridge over the same
  profile before asserting the new greeting. The loader reload itself still
  toggles entries.

## D-166 - Local fixture npm registry install and update

- `crates/dsh-plugin-bridge/tests/registry_install.rs` starts a loopback axum
  registry (packument plus sha512-verified tarballs built in memory) and drives
  the real sidecar's pnpm path: install `dsh-fixture-bundle@1.0.0` from the
  registry, call its tool, update to `1.1.0` through `plugins/update`, reboot
  the sidecar, assert the new tool code and the client-module row, then
  uninstall. No network, published package, or external registry is used.
- This is the exact `{spec, registry}` shape the plugin market's Install button
  sends, so the market's install target is exercised end to end at the bridge
  layer. The remaining market gap is the UI click-through over this path.

## D-167 - Market profile facts read the live bridge

- `dsh_host::LiveBridgeProfile` implements `ProfileFacts` over
  `Arc<PluginBridge>` and reads `profile_snapshot()` per query. The desktop
  supervisor and the e2e host now mount it instead of a startup snapshot, so a
  market install/update/remove changes `installation.status` and version facts
  without restarting the host.
- `PluginBridge::apply_snapshot` also writes a reload's `profile` payload into
  the profile override, so `profile_snapshot()` reflects the bundle selection
  immediately after an install.

## D-168 - Fixture npm registry and market install/update e2e

- `dsh-e2e-host --fixture-registry` serves `/fixture/index.json`, a packument,
  and sha512-verified tarballs for `dsh-fixture-bundle` 1.0.0/1.1.0 on loopback,
  and prints `marketIndex` in its startup JSON.
- `tests/e2e/market-install.spec.ts` starts that host with a copied sidecar
  fixture profile, sets the index, searches, installs 1.0.0 from the market
  target, sees `update-available`, updates to 1.1.0 through
  `pluginManager/updateBundle`, and sees `installed`, a selected bundle row,
  and an active loader entry. This is the market contract through the real
  sidecar and pnpm, with no network.

## D-169 - updateBundle honors the target registry

- `BridgeBundleSource::update` ignored the `registry` argument and called
  `PluginBridge::update`, which always used pnpm's configured registry. It now
  builds `UpdateParams` with the registry and calls `update_with`, so a market
  entry whose source names a registry updates from that registry.

## D-170 - Existing default profile patches gain the host-owned disables

- `ensure_profile` upgraded only absent files, so a profile created before
  D-163 kept `cordis.patch.yml: []` and the sidecar still failed on the real
  tools/commands services. `upgrade_default_patch` now replaces a patch whose
  only content is an empty array (comments and whitespace ignored) with the
  shipped default; any patch carrying a user entry is left untouched.
- Test: an empty patch gains `- id: tools`/`- id: commands`; a custom entry is
  preserved across a second ensure.

## D-171 - Device-local desktop shortcut storage on Linux

- The client's shortcuts service requires `dshDesktop.shortcuts` on the desktop
  runtime; the preload only defined `keyboard` (a no-op collector), so the
  settings page reported the shortcut config as unreadable.
- Added Tauri commands `shortcuts_read`/`shortcuts_write` over
  `<app_config_dir>/keybindings.json` (validated JSON, atomic replace, 0600 on
  Unix) and a preload adapter with `get/edit/recording/subscribe`. The adapter
  stores the document with a revision and applies `set`/`reset`/`reset-all`
  under `desktop:linux`; `subscribe` stays a no-op because Linux has no native
  shortcut collector, matching the existing `keyboard` stub.
- Deviation: save-time conflict/reserved-key validation is not ported; the
  client registry still computes `issue`/`conflicts` from the saved document,
  so a conflict is visible, but the adapter reports `saved`. Follow-up: port
  `ShortcutPersistence.edit` validation to Rust or the preload.
- Desktop smoke asserts `shortcuts.get([])` returns `ready` with a revision and
  `reset-all` returns `saved`; the parity matrix now records `shortcuts`.

## D-172 - Linux deb packaging and extracted-binary smoke

- The `tauri` CLI is available through `pnpm dlx @tauri-apps/cli@2`
  (2.13.0); it does not need a system install. `tauri build --debug
  --bundles deb` and `tauri build --bundles deb` (release) both succeed.
- Artifacts: debug and release debs (`126.79 MiB` / `12.78 MiB`), a release
  AppImage (`93.36 MiB`), and a release rpm (`12.79 MiB`). The release deb
  declares `libwebkit2gtk-4.1-0` and `libgtk-3-0`, ships
  `usr/bin/deepseek-harness` and `usr/share/applications/DeepSeek Harness.desktop`.
  AppImage and rpm use Tauri's bundled tooling; `rpmbuild` is not installed on
  the host.
- Extracted the release deb to `/tmp/dsh-deb-root` and ran the binary under
  Xvfb with a scratch `DSH_HOME`: it started the desktop host and printed
  `dsh desktop host: Ready` (killed after 12 s; the missing-profile diagnostic
  is the expected bootstrap state). This is the packaging/clean-binary smoke;
  a system-wide `dpkg -i` and a full machine image were not run.
- All three Linux formats build without a system Tauri CLI. The deb and the
  extracted AppImage both start the desktop host to `Ready` under Xvfb.

## D-173 - Shortcut edits validate conflicts and reservations natively

- Ported the client `ShortcutPersistence` edit path to
  `dsh-desktop/src/native/shortcuts.rs`: physical-code normalization, schema
  v1/v2 document validation, reserved/modifier checks for `desktop:linux`,
  fixed-action reservations, overlap detection, `set`/`reset`/`reset-all`,
  revision/sequence persistence, and the `conflict`/`stale`/`unreadable`/
  `write-failed`/`not-ready` results.
- The Tauri boundary now exposes `shortcuts_get(definitions)` and
  `shortcuts_edit(definitions, edit, revision)`; the preload adapter caches the
  catalog and forwards edits. The commands own `<app_config>/keybindings.json`.
- Tests cover normalization, reserved/modifier issues, first-get persistence,
  stale revisions, displacement conflicts, reset-all, and future documents.
  The desktop smoke additionally checks a `page.save` → Ctrl+W edit returns
  `conflict` with `page.close`, then `reset-all` saves.
- D-171's validation deviation is closed.

## D-174 - Market indexes survive restart; desktop Discover install dialog

- `market_with_profile` constructed `MarketConfig::default()` and never read
  the stored `plugin-market.indexes`, so a configured source disappeared on the
  next launch even though `setIndexes` persisted it. `SettingsView::user_section`
  now exposes the stored section and `market_with_profile` seeds the service
  with those URLs. Test: `restores_configured_market_indexes_from_settings`.
- `tests/desktop/market.mjs` starts the loopback fixture registry, copies the
  prepared profile, writes the scoped index through the harness settings file,
  opens Plugins → Discover, finds the fixture entry, confirms
  `@dsh-fixture/bundle@1.1.0`, and waits for the scoped dependency in the
  profile manifest.
- The fixture registry also serves a **scoped** `@dsh-fixture/bundle` with a
  scoped market index whose source has no `registry` field. A manual install in
  a full prepared-profile copy with
  `@dsh-fixture:registry=http://127.0.0.1:PORT/` in `.npmrc` succeeds
  (`pnpm add @dsh-fixture/bundle@1.1.0 --save-exact`, exit 0), proving the
  full-profile registry path works when the scope is configured and no global
  `--registry` overrides it.
- A full-profile install through `PluginBridge` with the scoped `.npmrc`
  succeeds (`exit_code: Some(0)`, `bundle: Some("@dsh-fixture/bundle")`,
  3.07 s), as does the same `pnpm add` from a shell. The host RPC
  `pluginManager/installBundle` with `options:{}` over the same profile also
  returns `application: "applied"`, `version: "1.1.0"`, and writes the
  dependency, so the host/sidecar path is proven. The desktop UI run initially
  failed with `ERR_PNPM_UNEXPECTED_STORE` because the desktop harness isolates
  `XDG_DATA_HOME` while the prepared profile records `/tmp/.pnpm-store` in
  `node_modules/.modules.yaml`. Overriding `XDG_DATA_HOME` to the real data
  home for the install run makes the in-app UI install complete and write
  `@dsh-fixture/bundle: 1.1.0` into the copied profile; the market test now
  performs that install instead of cancelling.

## D-175 - Official catalog rows hydrate an install target; official UI install

- `pluginManager/listBundles` now attaches the oracle's registry
  `installTarget` (`<name>@<runtime version>`) to official on-demand rows that
  are not installed (`with_official_install_targets`); a listing test covers
  the Claude Code row with `spec: "@deepseek-ai/dsh-subagent-claude-code@0.2.3-alpha.3"`.
- Official installs can exceed the bridge's generic 30 s request timeout;
  `plugins/install|uninstall|update|repair` now use a 600 s package-operation
  timeout. Without it the official UI install failed with "the plugin host did
  not answer plugins/install within 30000ms".
- `tests/desktop/official.mjs` opens Plugins, expands the "More" catalog
  (the page renders it lazily after the Add-plugin dialog/scroll), finds the
  Claude Code subagent row, starts the install, and asserts
  `@deepseek-ai/dsh-subagent-claude-code: 0.2.3-alpha.3` in the copied profile
  manifest. It passes with the rebuilt app.
- The official row's display metadata was already served (D-175 predecessor);
  this unit makes the row installable and verifies the install.

## D-176 - The live surface mounts without a startup credential

- **Oracle behavior.** The web product creates Sessions, lists automation tasks,
  and renders the live shell while signed out; a missing model key surfaces as
  a request-time `MISSING_CREDENTIAL` failure when a turn runs.
- **Port defect.** `dsh-desktop`'s `product_runner` returned `None` when no
  credential was resolvable at launch, so `LiveSessions`, `with_sessions`, and
  the `schedule` namespace were never mounted. The product then showed an empty
  session list and the automation page's "无法加载任务" error until the process
  was restarted with a key in the environment. A key stored from the Models
  page after launch was ignored.
- **Port fix.** `ProductTurnRunner` now stores the Harness home and credential
  reference and resolves the key per turn (`runner_adapter`), so a key written
  by the Models page works without a restart. `LiveSessions` is always mounted;
  a turn without a key uses `MissingCredentialAdapter`, which returns the
  oracle's `MISSING_CREDENTIAL` failure at request time.
- **Evidence.** `supervisor::tests::a_missing_key_is_a_request_time_failure`
  and `serves_sessions_and_schedule_before_a_key_is_stored` (schedule/list and
  session/create succeed with no key); the rebuilt desktop app renders the
  automation catalog instead of the retry error while signed out.

## D-177 - Schedule delivery runtime and saved history

- **Oracle surface.** `schedule/run` delivers a reminder now without consuming
  the occurrence; due active tasks are delivered and advanced; `schedule/history`
  pages saved receipts newest-first with a retention window and cap.
- **Port.** `dsh-schedule::runtime::{ScheduleRuntime, ScheduleSink}` scans the
  catalog for due active tasks, frames the reminder with
  `render_reminder_framing`, delivers into the host Session source, records the
  receipt (advancing timed tasks) or a manual receipt (keeping `scheduledAt`),
  and pages saved history. `dsh-schedule::store` gained `DeliveryHistory` and
  the oracle's append/prune rules (`DEFAULT_DELIVERY_HISTORY_DAYS` 30,
  `DEFAULT_DELIVERY_HISTORY_RECORDS` 200). `dsh-host::LiveScheduleSink` appends
  a `schedule` user message, wakes the runner from that message
  (`TurnRunner::spawn_continuation` → `run_continuation`), and creates reserved
  or fresh Sessions through the live Session source.
- **Wiring.** The desktop mounts `ScheduleApi::with_runtime` and starts a loop
  that scans every 15 s; `schedule/run` and `schedule/history` are served.
- **Deviations.** The oracle arms an exact next-occurrence timer, batches due
  recurring tasks that share a Session, enforces the delivery-floor intervals,
  and stores the receipt's real message identity; this port polls every 15 s,
  delivers each task separately, does not yet apply the floor, and returns the
  persisted entry from the manual run. The Session source is in-memory, so only
  live Sessions are valid delivery targets (the UI creates them in the same
  host).

## D-178 - DeepSeek account browser login and API-key onboarding

- **Oracle behavior.** `account/startSignIn` creates a PKCE attempt and returns
  `waiting-browser` with an authorization URL; the desktop main process opens
  that URL with the system browser (`shell.openExternal`), the Platform redirects
  to the loopback `/oauth/callback`, the account service exchanges the code once
  and commits the grant, and `account/watch` emits a `credentials-changed`
  `AccountUpdate`. A model request on the account route sends the grant as
  `x-dsh-auth-token`. The desktop onboarding also exposes
  `dshOnboarding.hasApiKey()` so an API-key login completes the introduction.
- **Port defect.** `dsh-web`'s `account` namespace was a permanent signed-out
  stub: `startSignIn` was refused, no callback route existed, and `watch` sent a
  bare `AccountView` rather than the oracle's `{type,state}` update. The desktop
  never injected `dshOnboarding`, so the API-key onboarding could not detect a
  stored key.
- **Port fix.** `dsh-web::AccountApi` now mounts `DeepSeekAccount`; it serves
  `getState`, `startSignIn`, `cancelSignIn`, `signOut`, `hasRunningAccountTasks`,
  the `watch`/`watchExpiry` updates, and the unauthenticated
  `/oauth/callback` route (unauthenticated by design; the PKCE state is the guard). On `loginSource=desktop` it opens the authorization
  URL once per attempt with `xdg-open`/`open`/`cmd /C start`. The desktop
  composition mounts the service over `$DSH_HOME/.credentials.yaml`
  (`dsh-host::compose_account`), and the turn runner resolves the stored grant
  per turn (`x-dsh-auth-token`) so an account-only login works without a
  restart. `dshOnboarding.hasApiKey` reads the native credential store (the
  `onboarding_has_api_key` Tauri command, declared in `build.rs` and the
  loopback capability), so a Models-page API key completes the desktop
  introduction.
- **Details.** `account/getProfile` and `account/getBalance` now read
  `GET /auth-api/v0/users/current` and `/api/v0/users/get_user_summary` with the
  stored token, projecting the oracle's `{status,value}` shapes
  (`crates/dsh-account/src/details.rs`). A 401/40003 expires the grant and
  returns null; a malformed payload becomes `{status:'failed'}`. Notification
  reads remain null (a separate unit).
- **Deviations.** `session/initializeDefaultModel` remains a no-op, so the
  runner uses the account token when the route is `deepseek-account` or when no
  API key exists (with both configured, the API key wins until route switching
  is ported). Account sign-out revokes through the service's captured token. The
  default Messages endpoint is corrected to the oracle's
  `https://api.deepseek.com/anthropic` (previously the adapter default omitted
  the `/anthropic` root), matching `messagesApiRoot` for both credential kinds.


## D-179 - Model selection projection and the Session control stream

- **Oracle behavior.** The model seat reads
  `binding.session.projections.faceOf('modelSelection')`; while that projection
  is `undefined` it renders "正在加载模型…". The Host computes the projection
  from `model/selection` and `request/header` events, serves it in the
  `session/control` baseline and live `projection` frames, and includes the
  complete block in `session/follow` snapshots. `selectModel` appends a durable
  `model/selection` event.
- **Port defect.** `session_projection_values` omitted `modelSelection`,
  `session/control` returned an empty baseline with no live frames, and
  `session/follow` seeded the client projection store with an empty block (which
  deletes rows at or below its cursor). `selectModel` validated and returned a
  selection without appending anything. Result: after choosing a workspace the
  model seat waited forever for a projection that never arrived.
- **Port fix.** The projection folds `model/selection` and `request/header`
  (including the adapter-defaulted effort rule) into `{lastUsed,next}` for
  every Session and is included in `session/projections`, `session/follow`, and
  the new `session/control` baseline. `open_control` streams baseline plus
  live `projection` frames by diffing every Session's values at the committed
  cursor. `SessionSource::select_model` appends `model/selection`
  (MemorySessions and LiveSessions implementations). `ProductTurnRunner` reads
  the latest `model/selection` and uses that provider/model for the turn.
- **Evidence.** `projections_expose_the_model_selection_from_events` covers the
  empty projection, the append, the follow snapshot block, and the control
  baseline.

## D-180 - Raw-byte upload route composed; header-read image dimensions

- **Oracle behavior.** The browser's background uploader posts Blob bodies to
  `POST /api/session/uploadFileBinary?sessionId=..[&name=..][&mediaType=..]`
  with `content-type: application/octet-stream`; the route admits the content
  type, the optional image media type, and the image byte bound, then stages the
  bytes under the receiving Session. A file receipt is
  `{receiptId,file:{attachmentId,name,bytes}}`; an image receipt adds
  `mediaType`, intrinsic `width`/`height`, and the optional name. The
  base64 `fileUploads/upload` Remote method is only the fallback for
  `Uint8Array` bodies; a browser `File` always takes the raw route.
- **Port defect.** `dsh-web::upload` implemented and tested the route, but no
  production composition mounted it: neither the desktop supervisor nor the
  e2e host called `WebServerConfig::with_uploads`, so the route answered
  `404 not found`. The desktop composer showed `上传失败，点击重试` for every
  file, and no attachment was staged.
- **Port fix.** `dsh_host::LiveUploadRoute` implements `dsh_web::FileUploads`
  over the same `AttachmentStore` as the Remote namespace, sharing object
  storage and receipts. `AttachmentStore` gained decoded `store_file` /
  `store_image` entry points; the file receipt omits `mediaType` as the oracle
  does. `image_dimensions` reads intrinsic PNG/GIF/JPEG/WebP headers (including
  VP8, VP8L, and VP8X). The desktop supervisor and the e2e host now build one
  store and mount both `.with_file_uploads(..)` and `.with_uploads(..)`.
- **Evidence.** 7 `dsh-host` attachment tests (content addressing, receipt
  ownership, file/image route receipts, header dimensions for all four formats,
  corrupt-image refusal). `tests/desktop/upload.mjs` drives the real Tauri
  webview: the Worker posts a 17-byte text file and a 1×1 PNG, both answer 200,
  the text card reaches `TXT 17B`, the image thumbnail renders, and both
  SHA-256 objects exist under `$DSH_HOME/attachments/objects`.
- **Deviations.** The oracle decodes the raster to validate it and obtain
  dimensions; the port reads only the header and does not re-encode, so a
  corrupt body with a valid header can stage. A body whose header cannot be
  read is refused with `session/attachment-invalid` and
  `details.reason = "INVALID_IMAGE"` (the oracle surfaces its native decoder's
  failure). Image receipts always carry a sanitized `name` (`file` when none was
  supplied); the oracle omits the name when absent.

## D-181 - Recommendation cards report the oracle's unavailable refusal

- **Oracle behavior.** `pluginRecommendations/describe(agent, cardId)` answers a
  `RecommendationDetails` value. When the card is known but no install target
  resolves, it answers `{"status":"refused","reason":"unavailable"}`; only an
  unknown proposal answers `reason:"unknown"`. The client maps a value refusal
  to the card's unavailable state while keeping the proposal's recorded text.
- **Port defect.** The endpoint answered an RPC error
  (`gateway/bad-request`), which the client treats as a lost reply (`undefined`),
  so an absent recommendation service was indistinguishable from a transport
  failure and the card could not show its refusal state.
- **Port fix.** `pluginRecommendations/describe` now returns the value
  `{"status":"refused","reason":"unavailable"}`. The recommendation catalog and
  connector lookup service remain uncomposed, so every card is non-installable
  and the Plugins page still owns installation.
- **Evidence.** `dsh-web` unit test
  `recommendation_describe_reports_the_unavailable_service`.

## D-182 - Session journal cursors are inclusive last-event sequences

- **Oracle behavior.** `SessionObservation.cursor` is the last event seq (or
  `-1` for an empty log). `session/follow`'s opening `snapshot.cursor` and
  `projections.asOfSeq` are that value; the Client journal asserts the opening
  page's tail record seq equals it. `session/page`/`session/events` treat
  `throughSeq` as an inclusive cut (`end = throughSeq + 1`) and `beforeSeq` as
  an exclusive log offset; the message budget defaults to 50, counts only
  append-surface `user/message`/`assistant/message` events, and a `turnWindow`
  may cut at an earlier `turn/start`. `session/state` reports the same inclusive
  cursor.
- **Port defect.** The host used "one past the last event" as the cursor
  everywhere (`artifact_cursor`) and treated `throughSeq` as an exclusive
  offset, while its page budget cut raw events. A Client opening a Session after
  sending a message therefore saw a page whose tail was one less than the
  requested cursor and rendered
  `历史加载失败：session event stream page did not end at its requested cursor`.
- **Port fix.** Added `artifact_seq` (inclusive, `-1` empty) and rewrote
  `session_window` to the oracle's `paginate`, including the 50-message default,
  append-surface counting, `sourceEventSeqs` group starts, and `turnWindow`.
  `session/follow` snapshots, `session/page`/`session/events`, `session/state`,
  `session/wait`, `session/projections`, `session/control`, and
  `observeProjections` now publish the inclusive cursor. The live Session pump
  starts after `snapshot.cursor + 1`; `observeEvent` returns that next seq and
  its state frames report the event's inclusive seq.
- **Evidence.** `dsh-web` unit/integration tests cover the opening-tail
  invariant, `throughSeq: -1`, an inclusive `throughSeq`, and a cut beyond the
  log (`gateway/bad-request`). `tests/desktop/history.mjs` sends a prompt through
  the real Tauri webview and asserts no `历史加载失败` appears.

## D-183 - Terminal attach over the WebSocket uplink; percent-encoded chunk URLs

- **Oracle behavior.** `terminal/attach(agentId, id)` is a bidirectional
  Remote stream. The Host emits `snapshot` (sequence, serialized screen, info,
  writable, optional inputWindow), ordered `output` frames, `state`, and one
  `ack` per client input sequence; the Client uplink carries `write`/`resize`
  commands numbered from one. `terminal/create` allocates the PTY that attach
  follows. Lazy client-module chunks are requested as
  `plugins/<id>/client.<name>.js?rev=<rev>`; the browser percent-encodes a `:`
  in the revision query as `%3A`.
- **Port defect.** `terminal/attach` answered a refusal because the mux ignored
  client `item` frames, so 新建终端 opened a tab that never mounted a terminal.
  Separately, the `/plugins` chunk route compared the raw `?rev=` string, so the
  browser's `%3A` form answered 404; the terminal body's lazy bundle failed to
  load and the tab stayed empty.
- **Port fix.** The WS mux records a `TerminalAttach` stream with an uplink
  channel, routes client `item` frames to it, and cancels it with `end`/
  `cancel`/socket close. `TerminalApi::open_attach` emits a baseline snapshot
  from the retained scrollback, polls `text_since` every 50 ms for output,
  publishes status changes, applies `write`/`resize` with limit checks, and
  acknowledges each sequence (`not-running` refusal after exit). The port keeps
  line-oriented sanitized output instead of an xterm emulator, the documented
  terminal bound. `client_modules` percent-decodes request URLs before matching
  the chunk revision.
- **Evidence.** `client_modules` unit test
  `chunk_revision_accepts_browser_percent_encoding`; `terminal_api` tests for
  unknown terminals; `tests/desktop/terminal.mjs` opens 新建终端, waits for the
  xterm and shell prompt, types `echo terminal-ok`, and sees the output.

## D-184 - Streamed tool_use seeds are replaced by the first input_json_delta

- **Oracle behavior.** The DeepSeek Messages stream opens a `tool_use` block
  with `input: {}` and then streams the real JSON through `input_json_delta`
  `partial_json` fragments. The assembled tool-call arguments are the fragments
  only; the placeholder object is not part of them. The agent loop parses those
  arguments into the object it validates against the tool schema.
- **Port defect.** `dsh-llm-deepseek` serialized the opening placeholder as
  `"{}"` and then appended every `input_json_delta` fragment, producing
  `"{}{\"command\":...}"`. The agent loop's `serde_json::from_str` failed and
  fell back to `Value::Null`, so every shell/file tool answered
  `invalid arguments: $ must be of type object` and the model retried in place.
- **Port fix.** `BlockState` tracks `input_delta_seen`; the first
  `input_json_delta` clears the seeded placeholder before appending. A stream
  that carries a complete `input` without deltas keeps that input, so both
  streaming and non-streaming shapes work. The agent loop is unchanged.
- **Evidence.** `dsh-llm-deepseek` `translates_tool_call_stream` now parses the
  assembled block's `arguments` and asserts `{"command":"echo hi"}`. The
  composer Enter path is additionally covered by `tests/desktop/history.mjs`,
  which submits with a real W3C Enter key action.

## D-185 - The bwrap probe runs a command after its profile

- **Oracle behavior.** The local sandbox selects its backend by functionally
  probing candidates. The bwrap rung builds the profile arguments and then
  executes a command through them; only a successful wrapped command proves the
  backend usable.
- **Port defect.** `HostRunnerProbe::bwrap` ran `bwrap <profile>` with no
  command. bwrap printed its usage and exited nonzero, so the probe rejected a
  working backend; every `workspace-write` shell call failed with
  `SANDBOX_UNAVAILABLE ... no sandbox backend is usable on this host`.
- **Port fix.** The probe appends `/bin/true` after the profile. The
  functional test `the_host_probe_detects_a_working_bwrap` asserts detection
  when bwrap is installed, and a live desktop run executes `pwd` under
  workspace-write.

## D-186 - Session working directory threads into the agent loop and tools

- **Oracle behavior.** A Session's `cwd` (the chosen workspace) is the base for
  the system-prompt environment block, the shell `pwd`, relative tool paths, the
  filesystem/sandbox roots, and `.kilo/skills`.
- **Port defect.** The desktop supervisor computed the Session cwd for the
  system prompt, sandbox, filesystem, and skills, but the host `TurnContext` did
  not carry it into `LoopConfig.working_dir`. `AgentLoopConfig::default` fell
  back to the process cwd, so after `cargo run --bin dsh-desktop-app` the BASH
  tool ran in the repository instead of the workspace the user chose.
- **Port fix.** `TurnContext` has `working_dir`; the desktop supervisor passes
  the Session header's `cwd`, `drive` assigns
  `LoopConfig.working_dir`, and the e2e host passes its process cwd. A live run
  with the workspace `Full_Stack_AI` now reports
  `/home/long/work/my_github/Full_Stack_AI` from `pwd`.

## D-187 - Permission selector projection, command, and control-stream fixes

- **Oracle behavior.** The composer permission picker renders only when the
  Session `permissions` projection and the process `permissionPresets/catalog`
  exist. It submits `/permission <preset>`; the host appends
  `permission/preset`, `sandbox/mode`, and `approval/policy`. Projection changes
  arrive over the Host-wide `session/control` stream; a Session created after
  the baseline receives its first projections from the follow opening.
- **Port defect.** The `permissions` projection was absent, so the picker
  returned null and no button appeared. `/permission` was not handled by the
  Rust command path, and direct knob appends did not publish to the event hub.
  The control stream also sent a `projection` frame with `seq = -1` for a
  Session created after its baseline; the Client treated that out-of-order
  frame as fatal and stopped the stream, so later permission changes never
  reached the picker.
- **Port fix.** `session_projection_values` folds the latest
  `permission/preset` into `{currentValue}` (default `workspace-write`);
  `commands/execute` intercepts `/permission <preset>` and writes the knobs
  (`SessionSource::select_permission`); direct appends publish on the hub; the
  control stream records newly appearing Sessions without emitting a negative
  sequence and then reports later changes. `LiveSessions` also pins the first
  turn's default selection so the projection exists before the picker opens.
- **Evidence.** `dsh-web` dispatcher test writes `/permission
  danger-full-access` and reads the projection; `tests/desktop/permission.mjs`
  opens the composer picker, confirms 完全权限, and observes the trigger update.

## D-188 - Fallback session titles and a long-turn step budget

- **Oracle behavior.** `dsh-session-title` always derives a deterministic
  fallback title from the first human message (5 words / 40 UTF-8 bytes) and
  appends `session/title` with `source:{kind:"fallback"}`; an optional provider
  may refine it later. The session list carries projection hints
  (`title`, `sessionListMetadata`) so the sidebar can render without opening the
  Session. The agent loop has no small hard step cap in the visible product.
- **Port defect.** No title event or list projection was produced, so Sessions
  stayed 未命名. The loop's `max_steps` was 32, which aborted longer tool turns
  with `STEP_LIMIT`.
- **Port fix.** `dsh-host::run_turn` appends the oracle's fallback title after
  the turn when the Session has no title, publishes it on the hub, and
  `session/list` now includes `projections:{kind:"sequenced",asOfSeq,values}`
  with `title` and `sessionListMetadata`. The default step budget is 256 (a
  safety ceiling; the visible oracle has no equivalent 32-step cap).
- **Evidence.** `dsh-host` `fallback_title` test; `tests/desktop/history.mjs`
  asserts the sidebar list title `hello from the desktop history`;
  `dsh-agent-loop` asserts the 256 default.

## D-189 - Terminal attach streams the raw ANSI byte trace

- **Oracle behavior.** The terminal panel is an xterm; attach output is the raw
  PTY stream (ANSI controls preserved), and the opening snapshot is a serialized
  screen.
- **Port defect.** Attach polled the sanitized line-oriented scrollback (built
  for the BASH tool), stripped ANSI controls, and replayed plain text, so the
  xterm showed garbled/missing cursor and colour state.
- **Port fix.** `PtySession` keeps a bounded `RawTrace` beside the sanitized
  scrollback; `TerminalBackendSession`/`TerminalService` expose
  `raw_total_bytes`/`raw_since`; attach sends `\x1b[2J\x1b[H` plus the retained
  raw trace as its snapshot and polls raw bytes for `output`. The BASH tool
  keeps the sanitized scrollback unchanged.
- **Evidence.** Playwright `allocates and lists a Session terminal` writes
  `printf '\033[31mred\033[0m\n'` and asserts the attach output contains
  `\u001b[31m`; `tests/desktop/terminal.mjs` still echoes input.

## D-190 - Only DSH plugin packages are listed in the plugin manager

- **Oracle behavior.** The plugin inventory lists packages that declare a `dsh`
  manifest block (plugins/bundles). An arbitrary npm dependency is not a plugin
  and cannot be enabled.
- **Port defect.** `profileInstalled` marked every direct dependency as an
  installable row. A user-installed unrelated package named `market` appeared
  with an 启用 button and failed when toggled.
- **Port fix.** The sidecar adds `plugin` (manifest has a `dsh` record) to each
  installed row; the Rust snapshot filters rows to `plugin || bundle`. The bogus
  `market` row no longer appears; official bundles and connectors remain.
- **Bound.** Enabling a **newly installed** plugin that adds client UI still
  needs a host/app restart in the port because the client-module boot graph is
  built when the host starts; already-installed client modules are present at
  startup. This is the remaining plugin hot-reload gap.

## D-191 - Running status and the composer stop action

- **Oracle behavior.** The Client's send button becomes 停止生成 while the
  addressed Agent is running. It learns the state from `session/list.running`
  and forwarded `api-session/status(sessionId, running)` emits on the `$events`
  stream. The stop action calls `session/cancel({sessionId})`, which cancels the
  running turn; `session/state` reports `active` (agent present) and `running`.
- **Port defect.** `session_state` hardcoded `active:false, running:false`, the
  `$events` stream only carried waterfall requests (no `emit`), and
  `session/cancel` returned `accepted` without cancelling anything. The button
  never became a stop button and would not have stopped a turn.
- **Port fix.** `session_running` folds the last `turn/start`/`turn/end`;
  `session/state` and the live observe-state frames report it; `session/list`
  rows carry `running`/`agentAvailable`; a server task subscribes to the Session
  hub and forwards `{"type":"emit","event":"api-session/status","args":[id,running]}`
  to every `$events` client; `RemoteEvents::emit` writes that frame.
  `TurnRunner::cancel`/`SessionSource::cancel` cancel the per-session token the
  desktop runner registers, and `session/cancel` delegates to it.
- **Evidence.** `dsh-host` cancel-forwarding test; `dsh-web` emit-frame test and
  running/state test updates; `session/list` projection test.

## D-192 - Plugin-host HTTP routes: loopback sidecar server + Rust proxy

- **Architecture.** Plugins such as the third-party `dshmarket` mount Node
  `http` handlers through the Cordis `webServer` service. The oracle serves
  them from its own web server; the port's browser listener is Rust, so those
  routes had nowhere to run and unknown `/dsh-market/*` paths fell through to
  the SPA document (`text/html`), which the market parsed as JSON:
  `Unrecognized token '<'`.
- **Port fix.** The sidecar now starts a loopback `WebServerService`
  (`register({kind,path,handler})`, exact/prefix dispatch), provides it as
  `webServer` before loading the profile tree, reports `webHost`/`webPort` in
  `initialize`, and the Rust host mounts `/dsh-market` + `/dsh-market/{*rest}`
  behind the normal launch/cookie admission and proxies method, headers, body,
  and a streaming response to that port. Unknown sidecar paths answer JSON 404
  instead of HTML.
- **Remaining gap.** The route plumbing works (a manual GET reaches the sidecar
  and returns JSON), but the copied profile's sidecar inventory does not mount
  the `dshmarket` host entry, so `/dsh-market/catalogs` answers "no plugin route
  owns this path". The same profile contains a failed mount row for the
  unrelated npm package `market`, which should be removed. Diagnosing the
  dshmarket loader entry is the next plugin-parity unit; the built-in 发现 /
  自定义插件索引 path remains usable.

## D-193 - The sidecar publishes the Host request gate for plugin routes

- **Oracle behavior.** Plugin routes read the browser-facing Host's request
  gate from the Cordis `connection` service (`requestRejection` or
  `admit`). A host that has not registered it must fail closed; the market
  answers 503 "DSH's login check is not ready or failed".
- **Port defect.** The sidecar provided `webServer` but no `connection`, so
  every `/dsh-market/*` request answered 503 even after the proxy was in place.
- **Port fix.** After starting the route server, the sidecar provides
  `connection` (`trustedHosts` loopback, `admit` accepting every request that
  the Rust host already authenticated and admitted) and
  `connection.authentication`. The Rust proxy performs the launch/cookie
  admission before forwarding, so the sidecar's loopback route server never
  sees unauthenticated browser traffic.
- **Evidence.** A desktop run against the real profile returns
  `200 application/json` for `/dsh-market/catalogs` and
  `/dsh-market/installed`, and the Plugins → 插件市场 tab renders the catalog
  (614 pages) with no 插件目录加载失败.

## D-194 - Desktop Session logs, plugin boot rows, and the bili proxy

- **Symptoms.** Reopening the desktop lost the conversation; newly installed
  client-UI plugins showed no menus; billion-context's Context tab said the dsh
  process was not bound to the bili proxy; the Forge panel said status updates
  had stopped.
- **Causes.** `LiveSessions` kept every `SessionHandle` in memory and never
  wrote the JSONL log. The Rust host rendered the index without the sidecar's
  `webserver/index-inject` rows, so `__BILI__` and other plugin globals were
  absent. The client-module table was fixed when the web server started, so a
  newly installed module needed a whole host restart. The desktop LLM adapter
  also posted straight to DeepSeek, bypassing the compression proxy that
  billion-context starts.
- **Fix.** `SessionHandle` accepts a `SessionPersist` sink; the host's
  `LiveSessions::persistent` opens `$DSH_HOME/sessions`, writes each append (and
  rewrites on compaction), merges persisted summaries in `session/list`, and
  lazily loads old logs. The sidecar collects `webserver/index-inject` with an
  owner peer and returns it from `initialize`; the Rust host renders those rows
  while filtering the boot graph and remote-access rows it owns. The web host
  rebuilds the client-module table when its source rows change,
  `/api/boot-revision` exposes the revision, and the desktop reloads the page
  when it differs. When `__BILI__` carries an origin, the product runner wraps
  `https://api.deepseek.com/anthropic` through it and sends
  `x-bili-plugin: dsh`, the conversation id, and the model.
- **Evidence.** `dsh-session` 11, `dsh-host` 71, `dsh-desktop` 170 tests;
  sidecar 30; live desktop check writes two JSONL logs containing the prompt and
  a real "hi" turn answers while the Context tab stops showing the unbound/404
  copy.
- **Remaining gap.** The desktop does not mount the `forgePanel` Remote
  namespace, and the sidecar does not provide services such as
  `sessionProjections`; plugins that inject those services (Forge,
  `dsh-context`) stay pending even though their client bundles are packaged.

## D-195 - Typert Remote proxy for sidecar plugins

- **Gap.** The browser-facing Remote gateway is served by Rust, while plugin
  Host halves register their Remote methods in the sidecar's active
  `typertGateway`. Forge (`forgePanel`) and other plugin namespaces therefore
  failed as `gateway/invocation-unavailable` even though their host plugins were
  mounted.
- **Bridge.** The sidecar now serves `remote/invoke` through
  `ctx.typertGateway.invoke` and `remote/stream/open|cancel` through
  `ctx.typertGateway.stream`, relaying stream values as `remote/stream`
  notifications. The Rust bridge exposes `invoke_remote`, `open_remote_stream`,
  `cancel_remote_stream`, and a stream broadcast. `dsh-web` gained
  `RemoteFallback` and `RemoteStreams`; undeclared unary endpoints go through the
  fallback and undeclared stream endpoints become `StreamState::Plugin` frames
  in the mux. The desktop wires both adapters from the live bridge.
- **Evidence.** Live probe against the real profile: `forgePanel/refresh`
  returns success; `changesLens`/`localDiff` reach descriptor validation; a
  `forgePanel/follow` stream reaches the gateway and returns its
  `gateway/lookup-not-found` frame through the Rust stream source. dsh-web 258,
  dsh-host 71, plugin-bridge 20, sidecar 30 tests and clippy pass.
- **Remaining.** The sidecar's `session` lookup resolves through its own
  `sessionQuery`/Agent controller, which cannot see the Rust `LiveSessions`
  logs. Forge's `follow` therefore still fails after the stream opens. Closing
  this needs either a Rust-side `forgePanel` implementation or a session/agent
  bridge that makes Rust Sessions resumable in the sidecar; a flat JSONL file
  alone is not enough because the sidecar's JSONL persistence has a different
  catalog layout.

## D-196 - Forge sessions cannot be bridged through the sidecar controller

- **Probe.** A raw v4 Session was written in the official JSONL layout under
  `--tmp-kilo-forge-probe-workspace--/probe/session.v4.jsonl`, with the profile
  patch setting `session-persistence-jsonl` to `compression: none`. The sidecar
  still failed `forgePanel/follow` with `lookup provider "session" did not
  resolve`, and `session/list` reported `active Service "sessionController" is
  unavailable`.
- **Conclusion.** The sidecar's session controller/Agent stack is not active;
  the Rust host owns it. Feeding files cannot make Forge's `session` lookup
  resolve, and mounting the sidecar controller would duplicate the agent runtime
  and contend for the same Session writer. The remaining path is a Rust
  `forgePanel` implementation over the existing Forge/Worktree/Workspace
  services, not a sidecar bridge.
- **State.** Unary and streaming Remote plumbing remains useful for plugins that
  do not need a Host Session (for example `forgePanel/refresh` succeeds through
  the sidecar). The Forge panel itself stays unavailable until the Rust
  namespace is implemented.

## D-197 - Local Rust forgePanel stream

- **Problem.** D-196 showed the sidecar cannot resolve a Rust Session, so the
  official `forgePanel/follow` panel stream always failed and the session panel
  displayed "status stopped updating".
- **Implementation.** `dsh-host` now serves `forgePanel/follow` locally from the
  Rust Session cwd: `GitRunner` reads the root, branch, HEAD, and
  `git diff --numstat HEAD`, and emits a `ForgePanelState` with a ready checkout
  and local changed files. `changeRequestStates`, `reviewLists`, and
  `reviewCount` emit empty baselines; cancellation ends the stream.
  `CompositeRemoteStreams` prefers this local source for `forgePanel` and falls
  back to the sidecar bridge for other plugin streams.
- **Evidence.** `dsh-host` integration test
  `follows_local_git_changes_without_the_sidecar` asserts a ready checkout and
  `a.txt` in the local files. Desktop e2e against a git workspace shows the
  session panel Environment section with `workspace … master`, `项目目录`, and
  `本地变更 · 1 个文件 +1 −0`; the stale status copy is gone.
- **Remaining.** Change-request/worktree/review methods are still sidecar
  Remote calls; the panel's local checkout/changes surface is now real, while
  those remote actions remain a follow-up.

## D-198 - Local Forge panel reads

- **Implementation.** `dsh-host::forge_panel::ForgePanelRemotes` serves the
  session-scoped local reads without the sidecar: `localDiff` runs
  `git diff --numstat` for the `uncommitted`/`unstaged`/`staged`/`branch` scopes
  and builds `ForgeDiffFile` rows with `compare_text` hunks (the same camelCase
  shape the client expects), SHA-256 digests, added/deleted totals, and binary
  detection; `localText` reads the new side; `diffBases` lists local and remote
  refs; `localCommits` lists the fork-point range; `refresh`/`revisit` settle,
  and `hostReadiness` reports that no code-host provider is configured in this
  build. `CompositeRemoteFallback` prefers these local methods and delegates
  every other namespace to the sidecar bridge.
- **Evidence.** The `forge_panel` integration test now also asserts the
  `uncommitted` diff for `a.txt` has one addition and non-empty hunks, and that
  `localText` returns `"one\ntwo\n"`. Clippy passes.
- **Remaining.** `localWrite` (stage/unstage/restore) and the change-request,
  worktree, and review method set are still delegated to the sidecar and need
  Rust implementations.

## D-199 - Local Forge writes

- **Implementation.** `forgePanel/localWrite` now runs in Rust:
  `stage` verifies each reader digest against the current working file (text
  files only), runs `git add --`, and returns the pre-write index tree as
  `undo`; `unstage` runs `git restore --staged --`; `restore` verifies the
  digest and runs `git checkout --`; `reindex` runs
  `git restore --source=<tree> --staged --` for the client's undo. Paths are
  rejected when absolute or containing `..`.
- **Evidence.** The `forge_panel` integration test stages `a.txt`, verifies the
  cached diff, undoes the stage through `reindex` with the returned tree,
  unstages, restores the working tree, and asserts the file returns to `one\n`.
  Clippy passes.
- **Remaining.** Change-request, worktree, and review methods are still
  delegated to the sidecar and need Rust implementations.

## D-200 - Tool-change developer messages

- **Gap.** W3.2 deferred the oracle's `developer/message` that announces tool
  additions and removals when a request header's tool set changes.
- **Implementation.** After logging a new `request/header`, the loop compares
  the previous header's tool names with the current ones. Additions and
  removals become one `developer/message` (`source.kind: tool-registry`,
  `content: [{type: tool-addition|tool-removal, toolName}]`) with `turn`/`step`;
  `headerSeq` is included when at least one tool was added, matching the oracle.
  The message is appended with `surfaceOp: append` and is visible to the next
  derived request.
- **Evidence.** `records_tool_changes_as_developer_messages` runs one turn with
  an empty registry and one with `Echo`, then asserts the developer message's
  source, tool-addition content, turn, headerSeq, and its presence in
  `derive_messages`.

## D-201 - Surface-generation request series

- **Gap.** The loop only marked a series at the first step of a turn. A surface
  replacement during a turn (for example compaction rewriting the visible
  surface) must start a new request series even when the canonical header is
  unchanged.
- **Implementation.** `SessionStore::surface_generation` counts `Replace`
  surface operations. `AgentLoop` tracks the last generation and, when it
  changes, appends a `request/header` with reason `series` even on a later step;
  the existing initial/change headers gain `startsSeries` when the surface
  changed, while the series row itself omits it, matching the oracle.
- **Evidence.** `a_surface_replacement_starts_a_series_mid_turn` runs a
  tool-calling first step whose pre-step hook replaces the surface on step 2,
  then asserts two headers (`initial`, then `series`), no `startsSeries` on the
  series row, and a surface generation of one.

## D-202 - Durable inbox projection

- **Gap.** W3.2 deferred the oracle's durable inbox: `next-turn`/`next-step`
  queues, step claims, return/restore, and the `agent/inbox/spliced` event.
- **Implementation.** `dsh-agent-loop::inbox` now ports the queue/claim
  semantics: append/prepend/replace/remove/splice, `claim` (all next-step plus
  one next-turn), `return_claims`, `restore_interrupted`, `clear`, duplicate-id
  rejection, the `step/start` claim settlement, `turn/end` interruption
  handling, `session/end-seed` claim clearing, and reconstruction from a Session
  artifact.
- **Evidence.** Four unit tests cover claim durability and return, step/start
  settlement, persisted reconstruction, and duplicate rejection.
- **Remaining.** `Agent`/`AgentLoop` and the desktop `ProductTurnRunner` still
  append prompts directly instead of claiming from this inbox; full inbox
  wiring and subagent parity remain.

## D-203 - Inbox loop and runner wiring

- **Implementation.** The agent loop now reconstructs the durable inbox at each
  step, claims all `next-step` input (plus one `next-turn` message at step 1 of
  a continuation), and appends the claimed messages as `user/message` rows
  before `step/start`. `ProductTurnRunner` keeps an active-session set: a prompt
  that arrives while its Session is running is appended to the inbox as
  `next-turn` instead of spawning a concurrent turn; after the active turn it
  drains the inbox with `run_continuation`, reusing the surface until no pending
  input remains. An `ActiveTurnGuard` clears the active marker and cancellation
  token even on early returns.
- **Evidence.** `claims_next_step_input_at_the_step_boundary` queues a message,
  runs a turn, asserts the message becomes a `user/message`, and reconstructs
  the inbox with an empty `next-step`. dsh-agent-loop 18 tests, dsh-desktop 170
  tests, and clippy pass. A direct concurrent-prompt RPC test is still
  outstanding; the live picker test was blocked by an intercepted workspace
  click, not by the runner.
- **Remaining.** Full subagent parity.

## D-204 - Streamable HTTP MCP transport core

- **Implementation.** `dsh-mcp::http::StreamableHttpTransport` POSTs JSON-RPC
  messages with `Accept: application/json, text/event-stream`, parses a JSON
  message or an SSE `data:` stream, captures `Mcp-Session-Id`, sends
  `Mcp-Protocol-Version` after negotiation, answers server requests with
  method-not-found/ping, and maps 202/204 to an empty response, non-2xx to a
  wire error, and timeouts to `McpError::Timeout`.
- **Evidence.** Two unit tests using a loopback HTTP responder cover a JSON
  response plus session capture and an SSE response. `dsh-mcp` fmt/clippy/tests
  pass.
- **Remaining.** `McpClient` and the registry still refuse Streamable HTTP;
  OAuth, automatic reconnect, and on-demand tool loading also remain.

## D-205 - Streamable HTTP MCP client and registry integration

- **Implementation.** `McpClient` now dispatches `write_message`/`request`/
  abort/liveness/close between optional stdio pipes and the Streamable HTTP
  transport; the initialize handshake and tool/resource calls are shared. The
  negotiated protocol revision is set on the HTTP transport, the registry no
  longer refuses `McpTransport::StreamableHttp`, and `McpServer::register`
  connects and lists tools over HTTP.
- **Evidence.** The contract test starts a loopback HTTP responder, registers a
  streamable-http server through `McpRegistry`, completes initialize (with
  `Mcp-Session-Id`), and asserts a connected server with the expected empty tool
  list. dsh-mcp now has 27 lib + 33 contract tests passing and clippy is clean.
- **Remaining.** OAuth, automatic reconnect supervision, and on-demand tool
  loading.

## D-206 - MCP reconnect supervision

- **Implementation.** `McpServer` owns a cancellable reconnect supervisor.
  Initial registration failures and transport failures from `call_tool` start it;
  it backs off from `initial_delay_ms` to `max_delay_ms`, publishes
  `Connecting { attempt }`, runs a fresh `initialize`/`tools/list` attempt, and
  publishes the new tool generation on success. Exhaustion sets
  `Failed { GaveUp }`; a new failure aborts the previous supervisor. `close`
  cancels and aborts the task. Last-known tools stay listed during the outage.
- **Evidence.** A contract test drops the HTTP listener, registers a
  Streamable HTTP server (initial failure), rebinds the listener, and observes
  the server become connected within five seconds. dsh-mcp 27 lib + 34 contract
  tests pass; clippy is clean.
- **Remaining.** OAuth and on-demand tool loading.

## D-207 - True SDK session/wait

- **Gap.** The SDK server read stdin only between requests, so a
  `session/wait` sent while a turn ran could never be observed; the method
  returned `{}` immediately.
- **Implementation.** `run_sdk` now reads stdin in a separate task and feeds
  the main request loop through a channel. A `session/wait` request therefore
  queues behind the active `session/prompt` and is answered only after the turn
  completes. A `session/prompt` sent as a JSON-RPC notification runs the turn
  without writing a response (`run_sdk_prompt` returns `Option<Value>`), while a
  request still receives its response.
- **Evidence.** The Rust `target/debug/dsh` app replay remains **211/211**, and
  dsh-cli check/clippy are clean.
- **Remaining.** W3.5 exact event parity.

## D-208 - Direct-prompt event order and request context

- **Implementation.** A direct prompt is now inserted into the durable inbox as
  `next-turn` before `turn/start`; step 1 claims it (`agent/inbox/spliced`
  `removedCount:1`), appends `step/start`, persists a `system/message` when the
  surface has none, then appends the claimed `user/message`. `options.system`
  is only used as a fallback when no system message is on the surface (the
  adapter extracts system messages otherwise). Each logged `request/header` is
  followed by `request/context` with provider/model.
- **Evidence.** `logs_the_oracle_prompt_sequence` asserts the full
  inbox/turn/step/system/user/header/context order; dsh-agent-loop 19 tests and
  the Rust 211-case app replay pass.
- **Remaining.** The oracle's `runtime-context.ts` snapshot projection
  (`<system-reminder>Current runtime context…`) is not ported yet.

## D-209 - Runtime-context snapshot projection

- **Implementation.** `LoopConfig.runtime_context` carries named
  `RuntimeSection { name, text }` contributions. At step 1 the loop compares
  them with the latest active `user/message` whose source is
  `runtime-context`/`snapshot`; when they differ it appends a snapshot user
  message with the contribution list, using the supersession intro or the
  cleared reminder for an empty list. Identical sections are not re-appended.
- **Evidence.** `projects_runtime_context_only_when_it_changes` runs two
  identical-section turns (one message), then a changed-section turn (two
  messages), and asserts the source sections/content. dsh-agent-loop 20 tests
  and clippy pass.
- **Remaining.** The CLI/host do not yet supply the sandbox/approval section
  text; wiring it is deliberately separate so the recorded 211-case SDK/CLI
  output is only changed together with the oracle section service.

## D-210 - CLI runtime-context sections

- **Implementation.** `PermissionSetup::runtime_context` renders the oracle's
  `sandbox:policy` (read-only/workspace-write/danger-full-access) and
  `approval:policy` (ask/never) sections. The headless and SDK loop configs
  populate `LoopConfig.runtime_context` before the pipeline is moved.
- **Evidence.** The Rust `target/debug/dsh` app replay stays **211/211** after
  the runtime-context user message and snapshot events are added.
- **Remaining.** Compare a live session journal against the
  `sessions-expected-v4` oracle file to close the last exact-event-parity
  verification gap.

## D-211 - Per-step system message and request-context detail

- **Implementation.** The loop now appends a `system/message` at every step
  (the oracle's in-history system-prompt update), keeps only the latest system
  message at the front of the routed request, and writes
  `systemPromptUpdate: in-history|none` into `request/context`.
- **Evidence.** `logs_a_system_message_at_every_step` asserts two system
  messages for a tool step; dsh-agent-loop 21 tests and the Rust 211-case app
  replay pass.

## D-212 - Settings namespace aliases, release prompt, lazy chunks

- **Settings.** Bridge descriptors keep their sidecar loader id for write-back
  but seed the public namespace (`ui-theme`, not `include:ui-theme`) so client
  theme/settings readers see the values. The Linux `ui-theme` base gets
  `terminalFontFamily: monospace` when empty. Namespaces already seeded by the
  Rust host (`llm-deepseek`, plugin-market) are not duplicated.
- **Release prompt.** The boot release version now comes from the sidecar's
  client-modules release and the web-app package; the boot commit is
  `DSH_CLIENT_COMMIT_HASH`/the client release when available. The desktop also
  installs a MutationObserver that dismisses the client's blocking host-release
  modal, keeping the pinned boot graph.
- **Lazy chunks.** `/plugins/<package>/client.<name>.js` now accepts the
  client bundle's content revision as well as the package entry revision; the
  path/package validation remains authoritative. The client-module table keeps
  cached rows as a floor so a later sidecar scan cannot drop a booted module.
- **Open defect.** The terminal lazy chunk still receives a 404 because the
  sidecar's live client-module scan can omit
  `@deepseek-ai/dsh-client-ui-sidebar-terminal`; the boot graph lists the
  module, but the `/plugins` record set does not contain it. This is the next
  P0 to fix; the audit/HANDOFF record it explicitly.

## D-213 - Client-module shared runtime chunk gap

- **Finding.** The terminal record and chunk now survive the sidecar scan and
  `client.terminal.js` serves 200 (508 KB). Its factory still throws because
  `@deepseek-ai/dsh-client-ui-primitives/client` is unresolved. The primitives
  `lib/client.js` registration names `chunk: client.rolldown-runtime.js`, but
  that runtime chunk is absent from `lib`; the oracle's client-modules build
  provides it through the bundle artifacts. The Rust `/plugins` combo builder
  concatenates raw package registrations, so the shared runtime/factory map is
  missing.
- **Impact.** Terminal and other lazy client chunks that require primitives
  (Forge panels and similar) cannot materialize, even though the chunk HTTP
  route is correct.
- **Next.** Use the official client-modules graph/batches for the served
  artifacts, or implement its shared-runtime chunk/package-factory mapping in
  the Rust table. This is now the top frontend-parity blocker.

## D-214 - Official client-modules graph and assets

- **Root cause.** Serving raw package `client.js` registrations from the Rust
  combo builder omitted the client-modules shared runtime/package factories
  (`client.rolldown-runtime.js`), so lazy chunks such as the terminal factory
  failed on `require("@deepseek-ai/dsh-client-ui-primitives/client")`. The
  settings descriptor values also serialized volatile references as `{}`,
  causing client-store `toLowerCase`/`split` failures.
- **Implementation.** The sidecar now exposes `client/graph`,
  `client/asset`, `index/injections`, and `client/release`; `plainJson` unwraps
  Cosmokit volatile references. The Rust host uses the sidecar's structured
  index rows (live, per request), boots from the official `__DSH_BOOT__`
  graph, proxies `/plugins` batch/chunk/assets to the official client-modules
  service, and uses the sidecar graph revision for `/api/boot-revision`. The
  Rust combo table remains the fallback when no sidecar is present; a
  revision-agnostic combo lookup covers the bootstrap script.
- **Evidence.** `tests/desktop/terminal.mjs` now reports
  `{"workspace":"workspace","terminal":"mounted","input":"terminal-ok","pluginSlots":368}`;
  `smoke.mjs` passes; `bridge.mjs` reports 95 boot entries; the previous
  client-store console errors are gone. dsh-web/dsh-host/dsh-desktop tests and
  clippy pass.
- **Impact.** The terminal and lazy client chunks (including plugin panels) now
  materialize through the official client-modules path instead of raw
  package registrations.

## D-215 - Plugin HTTP fetch routes through the sidecar

- **Gap.** Plugins such as `dsh-context` register browser-facing POST routes
  through `connection.fetch.register` and expose `/api/dsh-context/*`. The
  sidecar's `connection` shim only had `trustedHosts`/`admit`, so the routes
  never mounted and the Context panel showed "会话列表暂不可用"
  (`{"error":"no plugin route owns this path"}`).
- **Implementation.** The sidecar's `connection` service now provides
  `fetch.register`: it mounts the plugin's Web-Fetch handler on the loopback
  `WebServerService`, converts the Node request/response, honors the route's
  method list, and returns the Web `Response` body/status/headers. The Rust host
  proxies `/api/dsh-context` and `/api/dsh-context/{*rest}` to that sidecar
  server before the generic `/api/{namespace}/{method}` RPC route.
- **Evidence.** A live desktop session now loads the Context panel with the
  DeepSeek account balance, usage/date range, token/耗时/项目分布/技能/工具/命令
  sections. The Forge panel also loads; its change-request list reports
  `spawn gh ENOENT`/`spawn glab ENOENT` because `gh`/`glab` are not installed,
  not because the panel or host route is missing.
- **Remaining.** The Context panel's session list is still 0 because the
  sidecar's session query has no Rust Sessions (session bridge remains). Forge
  CR needs `gh`/`glab` (or a non-CLI provider) in the environment.

## D-216 - File-upload and session-controller activation

- **Gap.** `include:file-upload` failed to load because the sidecar's
  `CommandsService` shim lacked `registerFileReceiptResolver`, leaving
  `fileUploads` unprovided and `include:session-controller` pending forever.
- **Fix.** Added an idempotent `registerFileReceiptResolver` shim (the Rust host
  handles receipts itself). `file-upload` is now active, `session-controller`
  no longer waits on `fileUploads`, and the session/agent/query stack can run.
- **Evidence.** Pipeline probe: `include:file-upload state=active`; the
  session-controller pending diagnostic is gone.

## D-217 - Rust sessions visible to the sidecar

- **Implementation.** `DirectoryPersist` mirrors every session to the official
  `session-persistence-jsonl` project layout
  (`$DSH_HOME/sessions/--<project>--/<encoded-id>/session.v4.jsonl`) in addition
  to the Rust flat catalog. The web-profile bootstrap appends
  `session-persistence-jsonl` config with `compression: none` and the same root
  (idempotent; a user row is preserved).
- **Evidence.** Unit test `mirrors_a_session_into_the_official_jsonl_layout`
  passes. A live desktop turn makes the Context panel report **全部会话 2** and
  list `workspace` sessions instead of 0/“会话列表暂不可用”.
- **Remaining.** The panel's per-session token/context projections still show
  zero in the test turn; a projection/query refresh pass and model-token event
  visibility remain.

## D-218 - Defer the official mirror until a session has events

- **Gap.** `session/create` wrote a header-only `session.v4.jsonl` into the
  official project layout. The sidecar's session query therefore listed the
  Rust placeholder and the sidecar's own session for one conversation, and the
  Context panel opened the empty placeholder with zero token/context data.
- **Fix.** `DirectoryPersist::write_full` writes the flat Rust catalog always,
  but the official layout only when the artifact already has events. The first
  later event seeds the official file with its header plus that event, so the
  sidecar only sees sessions with content and the flat host catalog is
  unchanged.
- **Evidence.** `crates/dsh-host` tests
  `a_session_without_events_does_not_appear_in_the_official_layout`,
  `mirrors_a_session_into_the_official_jsonl_layout`, and
  `persists_and_reloads_a_session_log`, and
  `removes_legacy_empty_official_mirrors` pass. A live desktop turn with a real
  DeepSeek key now leaves the empty placeholder only in the flat Rust catalog;
  the official layout contains just the content session and the Context panel
  reports `实际 10.1k`, `10.1k tokens（估算）`, and the full timeline/catalog
  for that session (no empty session to select).
- **Cleanup.** `LiveSessions::persistent` removes old header-only official
  project sessions that still have a matching header-only flat catalog (the
  pre-D-218 duplicate). Sidecar-owned empty sessions have no flat catalog and
  are preserved, as are sessions with events. The flat host catalog is never
  deleted.

## D-219 - MCP on-demand tool loading

- **Gap.** `toolLoading: on-demand` was refused at registration even though the
  config and catalog cap were parsed. The oracle keeps the server's tools out of
  the registry, lists them in a prompt catalog, and registers a `load_tools`
  loader in the server namespace.
- **Implementation.** `ToolRegistry` clones now share one `Arc<RwLock<…>>`, so
  the loader registers tools into the same registry the running agent reads.
  `McpToolLoader` registers `mcp__<server>__load_tools`; its execute validates
  the requested raw names against the server's current generation, reports
  unknown names like the oracle, registers the selected `McpTool`s, and reports
  `Loaded:`/`Already loaded:`. `McpServer::instructions` appends the on-demand
  catalog (first description line, whitespace collapsed, capped by
  `catalogDescriptionMaxLength`). `McpRegistry::tools` excludes on-demand tools
  until loaded; `register_tools` installs one loader per on-demand server.
- **Evidence.** `crates/dsh-mcp/tests/contract.rs`
  `on_demand_tools_load_through_the_loader` covers catalog, unknown name, first
  load, executing the loaded tool, and already-loaded reporting. All 27 unit and
  34 contract MCP tests pass; clippy is clean; affected crates
  (dsh-tools/agent-loop/ptc/cli/plugin-bridge/host) pass except the known
  parallel `sidecar::contains_a_crashing_plugin_process` flake.
- **Product boundary.** Dynamic OAuth (authorization-code/refresh) stays in
  the active official sidecar profile, which owns the browser callback,
  credentials provider, and authorization service; the alternate Rust CLI MCP
  client supports static bearer headers through the streamable-http `headers`
  config. D-223 adds per-agent visibility to the shared registry; the product
  path continues to use the official sidecar client.

## D-220 - PTC dispatch-log retention and nested-call skip

- **Gap.** W4.7 still skipped nested PTC results with the ordinary result
  policy and stored the full nested content in `tool/ptc-dispatch`, while the
  oracle leaves text-only nested results to a separate dispatch-log retention
  path.
- **Implementation.** `ToolContext` now carries `parent_call_id`; `dispatch.rs`
  sets it for every nested call. `SpillToolPolicy` skips nested results in the
  ordinary post-execute path. `dsh-tools` adds `PtcDispatchPolicy` and
  `ToolPipeline::ptc_dispatch`; `dispatch.rs` bounds both successful and failed
  `tool/ptc-dispatch` event content through it, while the program's canonical
  value and inspection text remain complete. `SpillToolPolicy` implements the
  dispatch policy with the oracle's `dispatch` spill source label; the CLI
  mounts one shared policy in both `async_post` and `ptc_dispatch`.
- **Evidence.** `dsh-spill` 5 adapter tests (including
  `leaves_ptc_nested_results_to_the_dispatch_log_path` and
  `bounds_a_ptc_dispatch_log_copy`) and 30 lib tests pass; `dsh-ptc`
  `dispatch_events_use_the_bounded_log_copy` passes; `dsh-tools` 31 tests pass.

## D-221 - Proxy arbitrary plugin HTTP routes through the app origin

- **Gap.** The browser-facing Rust web host only proxied `/dsh-market` and
  `/api/dsh-context` to the sidecar's loopback plugin web server. Routes owned
  by other installed plugins, such as `dsh-windows-mcp`'s
  `/dsh-windows-mcp/state`, `/prepare`, and `/settings`, fell through to the
  client-asset/SPA handler. The Computer Use panel's state request therefore
  failed and the pill reported `连不上宿主 — The string did not match the
  expected pattern.`
- **Fix.** The web router now has a generic fallback handler that serves real
  client assets (index, `/assets`, `/plugins`, existing static files) and
  proxies every other non-API path, method, headers, and body to the sidecar's
  plugin web server. Unknown plugin paths still return the sidecar's 404; when
  no plugin web server is mounted, the original API-404/SPA behavior is kept.
  Unknown `/api/...` paths are proxied only when a plugin server exists.
- **Evidence.** New `dsh-web` test
  `arbitrary_plugin_routes_are_proxied_to_the_sidecar` covers GET state, POST
  body forwarding, and a missing plugin path; all 259 lib + 108 integration
  `dsh-web` tests pass. In the real desktop profile,
  `fetch('/dsh-windows-mcp/state')` and `/settings` return 200 through the app
  origin; `/dsh-market` still returns the sidecar's no-route 404.

## D-222 - MCP OAuth grant consumption and refresh

- **Gap.** The alternate Rust CLI MCP client only accepted static bearer
  headers; the oracle's Streamable HTTP client consumes and refreshes a stored
  `mcp-client/<id>` OAuth grant.
- **Implementation.** `OAuthConfig` mirrors the oracle's `oauth` fields
  (`credentialKey`, `clientId`, `scope`, `requestTimeoutMs`,
  `authorizationTimeoutMs`) and is validated only for Streamable HTTP.
  `OAuthTokenSource` reads the same `$DSH_HOME/.credentials.yaml` grant the
  desktop/sidecar authorizes, sends `Authorization: Bearer …`, refreshes an
  expired grant through the grant's `metadata.token_endpoint` with the
  refresh-token grant, persists the rotated tokens atomically, and returns
  `MCP_AUTHORIZATION_REQUIRED` when no grant is stored. Interactive browser
  authorization remains the official sidecar's responsibility.
- **Evidence.** `dsh-mcp` unit tests cover a live grant, a missing grant, and an
  expired grant refreshed through a loopback token endpoint with the rotated
  refresh token persisted; config tests cover parsing and stdio rejection. All
  31 lib + 34 contract MCP tests pass.

## D-223 - Per-agent on-demand tool scope

- **Gap.** D-219 registered on-demand tools in the shared registry, so a child
  agent saw a tool only another agent had loaded.
- **Implementation.** `Tool::visible_to` defaults to true; `ToolRegistry`
  exposes `schemas_for(agent_id)` and refuses an invisible call with
  `UNKNOWN_TOOL`; the loop requests schemas for the current `AgentId`.
  `McpTool` can carry an agent allow-list; the loader now tracks loaded tools
  per server and adds the calling agent, reporting `Loaded` for a new agent and
  `Already loaded` for a repeat.
- **Evidence.** The on-demand contract test now asserts agent A sees/executes
  the tool, agent B cannot see or call it, and B can load it independently
  (then executes it). `dsh-tools` 31, `dsh-agent-loop` 21, and MCP 31+34 tests
  pass.

## D-224 - Windows canonical writable-root containment

- **Gap.** `Fs::resolve_write_target` compared the lexical model path with
  canonical roots. On Windows the roots carry `\\?\` and the long form of an
  8.3 component (`RUNNER~1`), so a granted extra root was rejected.
- **Fix.** The write target is canonicalized (or its existing ancestor is)
  before containment and compared in both spellings; the fresh canonical path
  is still what the fence checks and the mutation uses. The add-dirs test now
  runs its filesystem/fence assertion on every host again.
- **Evidence.** `dsh-fs` 53, `dsh-fs-sandbox` 14, and the `dsh-cli` add-dirs
  test pass.

## D-225 - Single plugin-origin routing and unified session/workspace state

- **Root cause.** The official host serves client-module assets and plugin
  `webServer` routes from one router, and plugin web routes are arbitrary
  (`/plugins/lingshu/meta`, `/dsh-windows-mcp/state`). The Rust web host used a
  fixed proxy list and reserved `/plugins/` for client modules, so the memory
  plugin's metadata/tier reads and the desktop-control state request never
  reached the sidecar. Separately, session/workspace RPCs were answered by the
  Rust host while the official client and plugins expected the sidecar's state;
  the split caused missing history and inconsistent workspace membership.
- **Routing fix.** `/plugins/*` tries the client-module asset source first and
  then the sidecar plugin `webServer` on 404. Other unclaimed paths already use
  the generic plugin proxy. Client-module boot no longer conflicts with a
  plugin route that shares the namespace.
- **State fix.** Unary and streaming `session/*` and `workspace/*` RPCs are
  delegated to the sidecar's Typert gateway when a bridge is composed, so the
  client's session list, history, prompt, and workspace membership use one
  official store. `settings/*` stays in the Rust host because the desktop
  profile settings/runner still own that surface.
- **Persistence fix.** The Rust agent loop now writes `tool/call` before every
  `tool/result`, matching the V4 session lifecycle. Older logs written without
  the pair are repaired on startup into the exact `TOOL_NOT_STARTED` result the
  format accepts. The sidecar workspace `initialized` flag is reset when every
  membership is empty so its bootstrap can re-group sessions after persistence
  loads.
- **Evidence.** `dsh-web` 260 lib + 108 integration, `dsh-host` 78,
  `dsh-agent-loop` 21, `dsh-cli` 67 tests pass. Real home: the sidebar now lists
  both sessions and opens the 46.4K-token `hello` conversation after repair;
  `/plugins/lingshu/meta` returns 200 JSON and the memory panel no longer shows
  a read failure; `/dsh-windows-mcp/state` returns 200.

## D-226 - Windows uses WebView2 accelerators plus a renderer fallback

- **Failure.** W6.4b injected `dshDesktop` only on Linux, so a Windows window
  carried `<html data-platform="win32">` without `dshDesktop.keyboard`. The
  client's `ShortcutsService` throws `Desktop keyboard bridge unavailable` for
  that combination, which cascaded into `Failed to load plugins`.
- **Native owner.** WebView2's `AcceleratorKeyPressed` reports Ctrl/Alt chords
  and keys that do not map to a character (Escape, arrows, function keys, …),
  but not plain printable keys. The Tauri shell registers the event with
  `with_webview` on every window creation, maps `ScanCode`/`IsExtendedKey` to a
  W3C `code` (virtual key only when the scan code is absent), and routes it
  through `dsh_desktop::native::keyboard::Router` — a port of the oracle's
  `beforeInput` (`held`/`consumed`, single and two-key match, repeat and key-up
  rules). A handled event calls `SetHandled(true)` and emits
  `dsh-desktop:shortcuts-input`; the preload forwards it to the client's
  `installNativeKeyboard` subscription.
- **Renderer fallback.** Because the client disables its DOM dispatcher when a
  native keyboard bridge exists, `windows_keyboard_script` also installs a
  capture-phase `keydown`/`keyup` handler for plain printable keys and two-key
  chords. It reads the same `__DSH_DESKTOP_SHORTCUT_STATE__` revision/key set
  the `shortcuts_get`/`shortcuts_edit` commands publish, and clears state on
  blur, modifier keys, revision changes, and recording.
- **Storage.** `shortcuts::get`/`edit` take the host `Platform` and use the
  `desktop:windows` profile. Scoped desktop `binding_issue` returns `None`
  (so Ctrl+C and two-key chords are accepted), and the first edit promotes the
  document to schema version 2; Linux keeps its reserved-key rules and version
  1. Both commands return `{snapshot, keys}` / `{result, keys}` for the preload,
  and the client-visible result shape is unchanged.
- **Unsafe boundary.** `desktop/src-tauri` moved from `forbid(unsafe_code)` to
  `deny(unsafe_code)`; only `keyboard/com.rs` carries
  `#[allow(unsafe_code)]`, and `dsh-desktop` remains `forbid`. macOS still gets
  no `dshDesktop` and keeps the documented startup refusal.
- **Known limits.** AltGr (Ctrl+Alt) input can match a binding and be consumed;
  iframe/webview keys are routed as the main frame; native menu (`kind: 'menu'`)
  input stays out of scope because Windows has no visible native menu.

## D-227 - Windows quits on close and uses the Harness portable runtime

- **Close quits.** The first Windows build hid the window to the tray on
  `CloseRequested`; a terminal-launched `cargo run` then kept the process and
  the terminal alive after the user closed the only window. Linux already
  exited; Windows now does the same (`app.exit(0)`, which closes the host and
  ends the process). macOS keeps the hide-until-reopened behavior.
- **Runtime discovery.** The official installer drops a portable Node/pnpm
  under `$DSH_HOME/dsh-runtimes/*/dependencies`. A PATH `node` can be absent or
  a version-manager shim (the Windows host had a shim that refused to run), so
  `DesktopSidecar` now prefers that runtime when `DSH_SIDECAR_ENTRY`/
  `DSH_SIDECAR_NODE` do not name one. `install_bundles` also invokes a
  `pnpm.cjs` through the runtime's Node instead of relying on a `.cjs` shell
  association.
- **Profile provisioning.** Before the host starts, the desktop ensures
  `profiles/web` carries `@deepseek-ai/dsh` and `@deepseek-ai/dsh-shell-env`
  (transitively the base/web-app bundles) using the runtime pnpm. The install is
  one-shot: it runs only while a prerequisite package is missing, and a failure
  is logged and leaves the profile as-is so the host's existing `missing
  packages` degradation (not the recovery page) still applies.
- **Build allowlist and peer closure.** An existing profile written by the
  official app may carry `autoInstallPeers: false` and a stale lock; the
  bootstrap upgrades it to the self-hosted settings, adds the build allowlist
  and the published cordis override, drops the stale lock, and reconciles the
  peer closure (D-228).

## D-228 - Windows web-profile parity: peers, sessions, paths, and installs

- **Profile migration.** An official-app `profiles/web` kept
  `autoInstallPeers: false` and resolved the peer closure from its installation,
  so the self-hosted profile failed most server plugins (`dsh-error`,
  `dsh-scope`, `cordis-plugin-group`, and the rest of the peers were absent).
  `ensure_profile` now upgrades the workspace to `autoInstallPeers: true`,
  appends `allowBuilds`, pins `@deepseek-ai/cordis` to the published alpha via
  `overrides`/`peerDependencyRules`, and the desktop bootstrap removes a stale
  lock and runs `pnpm install` when the peer closure is missing. New profiles
  install the closure through the same `pnpm add`.
- **Session store split.** The sidecar's raw JSONL provider originally read
  `$DSH_HOME/sessions`, which also holds the official app's `.jsonl.zstd`
  artifacts; the provider rejected the mixed compression and failed
  `@deepseek-ai/dsh-workspace` (`session artifact uses .jsonl.zstd`). The Rust
  host now mirrors official raw logs under `$DSH_HOME/sessions/rust`, and the
  profile points `session-persistence-jsonl` at that root. The flat Rust
  catalog stays in `$DSH_HOME/sessions`.
- **Auth shim.** The Node `authentication-token` plugin calls
  `connection.createPeer`, which the Rust host's connection shim does not
  implement. The profile disables it like `tools`/`commands`; the Rust host owns
  authentication.
- **Windows path wire format.** Host APIs now strip the `\\?\` verbatim prefix
  from canonical workspace paths, return `/`-joined relative listing paths and
  skills paths, join directory-picker entries and `createDirectory` with `/`,
  and return `absolutePath` as the native root plus a `/`-joined relative
  target. `can_open`/`plan_open` accept Rust's `windows`/`macos` platform names
  in addition to the oracle's `win32`/`darwin` aliases, so workspace/settings
  path opening works on Windows.
- **Terminal teardown.** `PtySession::close` now drops the writer and master
  before reaping the ConPTY child, and the terminal e2e test retries cleanup.
  The attach-frame color assertion is scoped to non-Windows because ConPTY does
  not settle the attach write into executed output reliably yet; shell
  creation/listing/close still run on Windows.
- **Evidence.** Windows web e2e 52/52 (real Rust host + headless Chromium),
  sidecar 32/32, `dsh-desktop` 189, `dsh-host` 81+integration, full workspace
  clippy `-D warnings`. A real-profile headless boot (official app's
  `profiles/web` migrated in place) reports zero failed plugins, renders the
  full shell (`New session`, workspaces, plugins), and answers
  `workspace/initializeDefault`, `workspace/create`, `session/create`, and
  `pluginManager/listBundles` successfully.

## D-229 - Windows native directory picker

- **Desktop.** `directory_pick` no longer calls the platform refusal table. It
  uses `tauri-plugin-dialog` (2.7.3): an async command runs
  `set_title(DIALOG_TITLE).set_parent(&window).blocking_pick_folder()` inside
  `tauri::async_runtime::spawn_blocking`, so the Windows backend opens the
  in-process `IFileOpenDialog` parented to the shell window without blocking the
  main thread. The returned `FilePath` goes through `simplified().into_path()`
  to strip a `\\?\` prefix before the JSON answer.
- **Host path.** `dsh-directory-picker` now plans a Windows chooser for
  `directoryPicker/pick` as well: `powershell.exe -NoProfile -NonInteractive
  -STA -WindowStyle Hidden -Command` running a WinForms
  `FolderBrowserDialog` with the oracle's title. A missing PowerShell reports
  `MISSING_WINDOWS_CHOOSER`; the old `WINDOWS_UNSUPPORTED` refusal is gone.
  The `dsh-desktop` decision table delegates its Windows tier to the shared
  binding.
- **Why a plugin.** W11.1 deferred the in-process `IFileOpenDialog` binding;
  the official Tauri dialog plugin already owns that backend (and its
  `tauri-plugin-fs` `FilePath` type), so the desktop no longer needs a
  hand-written COM layer. The plugin's frontend commands are not exposed to the
  loopback document; only the Rust API is called from `directory_pick`.
- **Tests.** Shared picker plan/output/cancel/missing-PowerShell tests (21 in
  `dsh-directory-picker`), the desktop decision-table Windows plan test
  (`dsh-desktop` 190), `dsh-desktop-app` 7, web e2e 52/52, and full workspace
  clippy `-D warnings`. The actual OS dialog is manual-only because it blocks on
  a human choice.

## D-230 - A runtime pnpm launcher for the sidecar's plugin manager

- **Failure.** The profile's `@deepseek-ai/dsh-plugin-manager` package installs
  bundles itself with `execa(options.command ?? "pnpm", …)`; it does not read
  `DSH_PNPM`. On Windows the PATH `pnpm` is a version-manager shim, so the
  install died in Node's CJS loader (`MODULE_NOT_FOUND`, `requireStack: []`)
  and the profile's `.plugin-manager` log only held the command line.
- **Launcher.** `DesktopSidecar::ensure_pnpm_wrapper` writes
  `$DSH_HOME/.dsh-desktop/bin/pnpm.cmd` (or a `pnpm` shell script) that runs the
  Harness runtime's Node and `pnpm.cjs`; `start_bridge` prepends that directory
  to the sidecar's `PATH` after the runtime Node directory. `DSH_PNPM` still
  serves the Rust bridge's own install path. The launcher is rewritten only when
  its content changes, and on Unix it is marked executable.
- **Evidence.** The launcher answers `pnpm 11.28.5` and
  `pnpm view @furongjun1999/dsh-memory@0.11.4`. With the launcher on the
  real-profile host PATH, `pluginManager/installBundle` for that package
  returned `application: applied`, `version: 0.11.4`, and the profile's
  `dependencies` and `dsh.profile.bundles` both gained
  `@furongjun1999/dsh-memory`. The sidecar then booted 181 active plugins, 86
  client modules, and zero failures. `dsh-desktop` 190, `dsh-desktop-app` 7,
  shared picker 21, web e2e 52/52, and workspace clippy pass.

## D-231 - Backfill the sidecar mirror after the sessions/rust split

- **Failure.** D-228 moved the sidecar's `session-persistence-jsonl` root to
  `$DSH_HOME/sessions/rust`, but the Rust host only wrote that project layout
  for Sessions that appended after the update. Sessions already in the flat
  catalog kept their mirror under the old `$DSH_HOME/sessions/<project>` root,
  so plugin history routes (for example dsh-context's `/api/dsh-context/history`
  and the fleet detail) answered `session "<id>" not found` and the UI showed
  "历史数据加载失败，点击重试".
- **Backfill.** `LiveSessions::persistent` now derives a missing `rust` mirror
  from each root-level flat catalog log before the directory opens, skipping
  header-only Sessions and leaving the official app's `.jsonl.zstd` projects
  alone. A Session whose mirror is missing when the next event appends also
  copies the already-complete flat log instead of writing a header plus one
  event, so the mirror cannot regress to a truncated log.
- **Evidence.** A seeded `$DSH_HOME` with the pre-split layout returned
  `gateway/internal: session "5bb59662-…" not found` from the history route
  before the change; after the backfill the same request returns the events.
  `dsh-host` 82 tests (including the new backfill case) and crate clippy pass.

## D-232 - `tool/call` is log-only and carries no surface metadata

- **Failure.** The agent loop recorded `tool/call` with the assistant message's
  sequence in `sourceEventSeqs`. The V4 surface permits that field only on
  `system/message`, `developer/message`, `user/message`, `assistant/message`,
  and `tool/result`, so the sidecar rejected every session that had run a tool:
  `session event "tool/call" is not surface-eligible and cannot carry
  sourceEventSeqs`. An automation task then failed with "历史加载失败".
- **Producer.** `dsh-agent-loop` appends `tool/call` with no surface metadata;
  only its `tool/result` cites the call sequence, as the oracle does.
  `SessionStore::append` now rejects surface fields on log-only event types and
  `sourceEventSeqs` on `assistant/message`, matching the oracle's validator.
- **Repair.** `dsh_host::repair_session_store` strips the forbidden fields from
  existing flat logs and official mirrors. The desktop calls it before starting
  the sidecar, and `LiveSessions::persistent` calls it for other hosts, so the
  sidecar never reads a log the old writer produced.
- **Evidence.** A session log with 21 bad `tool/call` events loaded after the
  repair; `dsh-session`, `dsh-agent-loop`, and `dsh-host` tests plus crate
  clippy pass.

## D-233 - Keep the pre-split mirror for plugins that scan it

- **Failure.** D-228 moved the sidecar's project mirror to
  `$DSH_HOME/sessions/rust`, but `dsh-remote` recovers a Session cwd by scanning
  `$DSH_HOME/sessions/<project>/<session>/session.<format>.jsonl`. Sessions
  written after the split were invisible to that fallback, so IDE mode's
  resource manager refused with "Session workspace context is unavailable or
  mismatched" (403) when the live `sessions` service did not answer.
- **Compatibility copy.** The host now writes the same V4 artifact to both the
  sidecar's `rust` path and the pre-split project path, and backfills both from
  the flat catalog. The sidecar still reads only `sessions/rust`, so the mixed
  compression issue D-228 fixed does not return.
- **Evidence.** A session that only existed under `sessions/rust` now has a
  `sessions/<project>/<session>/session.v4.jsonl` header with its cwd; the
  backfill test covers recreating a deleted compatibility mirror.

## D-234 - Port pnpm's pending build approval for plugin installs

- **Failure.** pnpm 11 blocks dependency install scripts and exits 1. Installing
  `@deepseek-ai/dsh-feishu` therefore failed with `plugin install failed:
  package manager exited with 1`; `@larksuite/cli`'s postinstall was the
  blocked script. The port classified the run as `build-blocked` but never
  recorded the pending key, could not accept an approval, and killed a long
  postinstall after a fixed 120 seconds.
- **Approval.** The sidecar ports the oracle's `allowBuilds` policy handling:
  it records blocked keys as undecided, accepts `approvedBuilds` on install,
  and returns `pendingBuilds` with the failure. The bridge, `pluginManager`
  namespace, and host forward `approvedBuilds`, `pendingBuilds`, and the
  package result, so the official client offers **Allow these scripts and
  retry**.
- **Bound.** A package operation is now terminated after 10 minutes without
  output (the oracle's default), not after 120 seconds total, so a postinstall
  that keeps printing progress can finish. Registry queries keep their 120
  second total bound.
- **Evidence.** The first Feishu install recorded
  `@larksuite/cli@1.0.97`; the approved retry installed the bundle, left
  `pnpm-workspace.yaml` with `"@larksuite/cli@1.0.97": true`, produced the
  `lark-cli` binary, and `pnpm install` then exited 0.

## D-235 - Close advertised tool calls when a step aborts

- **Failure.** The agent loop streamed an assistant message with tool calls,
  then observed cancellation and ended the step without recording `tool/call`
  or `tool/result`. The V4 validator rejected the Session with `step/end leaves
  unresolved tool call`, so the automation task could not load its history
  even after D-232 removed the surface-metadata error.
- **Producer.** On cancellation, every call still pending from the assistant
  message now receives its `tool/call` and an error `tool/result`
  (`ABORTED_BEFORE_DISPATCH`) before `step/end`, matching the oracle's skipped
  batch settlement.
- **Repair.** Existing logs get a conservative repair: an advertised call with
  neither a recorded start nor a result is removed from its assistant message
  (a text block keeps an otherwise empty message valid). Calls that started
  are left to their recorded lifecycle.
- **Evidence.** The automation Session with two unstarted calls now answers
  history requests with 200 and 12 request rows; the agent-loop cancellation
  test and the dsh-host repair test pass.

## D-236 - Publish `schedule/changed` when the Host schedule mutates

- **Failure.** The automation page subscribes to `schedule/changed` to refetch
  its catalog. The Rust Host created, edited, and deleted tasks without
  publishing that forwarded event, so a task created while the page was open
  never appeared there even though `schedule/catalog` returned it.
- **Notification.** After the web server starts, the desktop connects the
  `ScheduleService` change listener to the forwarded-event hub, emitting
  `schedule/changed` to every connected client. The service already calls the
  listener after create, edit, delete, and delivery-state writes.
- **Evidence.** The existing `schedule-f1a9cee2-…` task is returned by
  `schedule/catalog` and `schedule/list`; the page only needed a refresh. The
  desktop crate compiles with the new listener.

## D-237 - Forward connector account remotes to the sidecar

- **Failure.** The Rust host declared `connectorAccounts` with an empty watch
  stream and refused `start`/`cancel` (D-146's uncomposed namespace). The
  Plugins page therefore showed no account section or Connect/Sign in button
  for Feishu, Tencent Meeting, Notion, Linear, or Tencent Docs, even though the
  sidecar's `ConnectorAccounts` service had registered them.
- **Forwarding.** `connectorAccounts/watch` now opens the sidecar Remote stream
  whenever a plugin bridge is present, and `connectorAccounts/start` and
  `cancel` invoke the sidecar Remote. The empty stub stays as the fallback for
  hosts without a sidecar. The method declarations remain so discovery and the
  no-bridge behavior are unchanged.
- **Evidence.** A headless desktop seeded with this profile returned an
  operation id for the Feishu `check`; Tencent Meeting answered that another
  account operation was in progress because the forwarded watch stream had
  already started its check. Neither is the old `not registered` refusal.

## D-238 - Do not let the RPC route shadow plugin GET routes

- **Failure.** The `/api/{namespace}/{method}` route was POST-only. A plugin's
  `GET /api/skill-center/list` matched that route and Axum answered
  `405 Method Not Allowed`, so the skill center page showed
  `加载失败：HTTP 405` and never reached the sidecar route table.
- **Dispatch.** The route now uses `any`: a declared RPC endpoint stays
  POST-only (other methods still answer 405 with `Allow: POST`), while an
  undeclared two-segment namespace is proxied to the sidecar plugin route
  table when one is mounted. Without a sidecar route table an undeclared POST
  still goes through the RPC dispatcher so the existing
  `gateway/invocation-unavailable` reply is preserved.
- **Evidence.** `GET /api/skill-center/list` returns 200 with the skill groups;
  `GET /api/session/modelCatalog` still returns 405 and its POST returns 200;
  `dsh-web` tests and clippy pass.

## D-239 - Open `window.open` authorization pages in the system browser

- **Failure.** Connector account sign-in is driven by the official client:
  `dsh-client-ui-connector-account` calls `window.open(url, '_blank')` for the
  authorization page. The desktop webview did not route `window.open` to a
  system browser, so Tencent Meeting and Feishu sign-in stayed in place with
  no browser opening. The Connect button itself belongs to the plugin's
  account presentation, not to this port.
- **Bridge.** The desktop boot script now replaces `window.open` for absolute
  `http(s)` URLs and forwards them to `dshDesktop.openExternal`, which invokes
  the existing `open_external` Tauri command. Other targets still use the
  native implementation.
- **Evidence.** A headless desktop reports `dshDesktop.windowOpen === true`;
  stubbing `openExternal` captures the authorization URL and `window.open`
  returns `null`. The desktop boot-script test asserts the bridge is present.

## D-240 - Try a POST RPC before a plugin HTTP route

- **Regression.** D-238 sent every undeclared two-segment namespace to the
  sidecar plugin route table. `forgePanel/revisit` is an undeclared RPC served
  by the local fallback, so the plugin proxy answered 404 and the code-review
  panel toasted "刷新失败" on every focus refresh.
- **Ordering.** An undeclared POST now goes through the RPC dispatcher first.
  Only when the envelope says `gateway/invocation-unavailable` does the same
  request continue to the sidecar plugin route table. GET/HEAD still go
  straight to the plugin table, and declared RPC methods stay POST-only.
- **Evidence.** `forgePanel/revisit`, `refresh`, and `hostReadiness` return
  `ok`; `GET /api/skill-center/list` still returns 200; RPC GET stays 405 and
  POST stays 200; `dsh-web` tests and clippy pass.

## D-241 - Bridge the browser answerer for `ask_user_question`

- **Failure.** The desktop composed `QuestionService::new()` with no channel,
  so the `ask_user_question` tool failed closed with
  `no user-questions answerer accepted the request`; the client also lacked the
  `userQuestions` projection that renders the answer card, so the model's
  question only appeared in the thinking text.
- **Channel.** `BrowserQuestionChannel` implements `QuestionChannel`, keys each
  pending request by its tool call, and waits for a browser answer; it validates
  the batch with `answer_batch_problem`. The desktop registers the timed ask
  tool with `-1` (wait indefinitely) over this channel instead of the legacy
  no-channel tool.
- **Projection and answer.** `session/projections` now folds pending
  `ask_user_question` calls into `userQuestions.active`, and
  `userQuestions/answer` is handled locally by `CompositeRemoteFallback`,
  settling the waiting tool call.
- **Tests.** Channel answer/validation tests, the projection test, and the
  existing RPC tests pass; `dsh-host`, `dsh-interaction`, `dsh-web`,
  `dsh-desktop` and `dsh-cli` clippy pass.

## D-242 - Use the saved default model for a fresh Session's first turn

- **Failure.** A new Session carries no `model/selection` event. The selector
  displayed the catalog default from `storages/model-default.json`
  (`deepseek-account/deepseek-flash`), but the first turn fell back to the
  runner route (`settings`' first `llm-*` model, `deepseek/deepseek-chat`).
  Its `request/header` then recorded a model the catalog does not offer, so the
  selector looked cleared after sending.
- **Fallback.** `ProductTurnRunner` now falls back to
  `stored_default_model(home)` when the Session has no selection, so the first
  `request/header` and the `modelSelection` projection agree with the model the
  selector showed. An explicit `model/selection` still wins.
- **Evidence.** A fresh Session's first prompt records
  `{"provider":"deepseek-account","model":"deepseek-flash"}` instead of
  `deepseek/deepseek-chat`; the new unit test reads the saved default.

## D-243 - Tell the Rust agent where the Tencent Meeting CLI lives

- **Failure.** The Tencent Meeting plugin is installed, its guide is downloaded,
  and the user signed the shared `tmeet` CLI in. The Rust agent still probed
  for `wemeet`/`tencent-meeting` on PATH, found no skill named
  `tencent-meeting` (the `skill` tool listed only `jupyter-notebook`), and asked
  for AppID/AppSecret or browser login. The plugin normally teaches the model
  those paths through the sidecar `cliAccounts` section, which the Rust host
  does not compose.
- **Context.** `ProductTurnRunner` now appends a Tencent Meeting section to the
  system prompt when the plugin and its platform `tmeet` executable are
  installed: the absolute executable path, the downloaded
  `tmeet-skill/SKILL.md` guide path, and an explicit "do not request API keys"
  instruction. The CLI sign-in is the user's shared terminal login.
- **Evidence.** A unit test builds a fake profile/cache and asserts the section
  names the platform executable and guide. A live trace otherwise showed the
  agent asking for credentials.

## D-244 - Agent capabilities come from the sidecar, not per-plugin host code

- **Root cause.** The Rust host re-composed the agent surface while the sidecar
  owned the plugin capability registries (`skills`, `upstreamSkills`,
  `cliAccounts`, `systemPrompt`). Every plugin feature therefore needed a
  bespoke Rust shim (the Tencent Meeting prompt was the latest example).
- **Capability bridge.** The sidecar now answers `capabilities/list` with the
  skill summaries from `ctx.skills` and the required runtime context assembled
  by `ctx.systemPrompt`; `capabilities/skill` returns one skill body. The Rust
  bridge exposes both, and the desktop registers a `SidecarSkills` provider in
  the same `SkillRegistry` as the workspace providers. It also appends the
  runtime context (for example the absolute `tmeet` path) to the system prompt,
  retrying briefly while a CLI account check settles.
- **Removed shim.** The Tencent-specific system-prompt builder is gone; plugin
  skills such as `tencent-meeting` and `feishu` now appear through the shared
  registry, and the CLI path comes from `cliAccounts` for every plugin.
- **Evidence.** A live Session lists `tencent-meeting`/`feishu` in the `skill`
  tool and its system prompt contains the generic
  `Tencent Meeting CLI: run tmeet by its absolute path …` context. The mapping
  test lives with `SidecarSkills`.

## D-245 - Project pending questions as `continued`, not `open`

- **Failure.** The Client only creates an `open` question card from a forwarded
  `user-questions/request` waterfall. The Rust host's channel has no sidecar
  waterfall, so the projection marked the call `open`; the Client rendered only
  the collapsed tool row and the user could not answer.
- **Fix.** `userQuestions.active` projects an unanswered `ask_user_question`
  call as `state: "continued"`. The Client's continued path creates the card
  with `userQuestions/answer`, which reaches `BrowserQuestionChannel`; the
  answer settles the waiting tool.
- **Evidence.** A headless desktop now renders the question text, options,
  `跳过`/`提交` controls, and advances between questions; the live ask probe
  settles a waiting tool call with `{"answers":[{"id":"what","selected":["A"]}]}`.

## D-246 - Guarantee the conventional skill directories exist

- **Failure.** The third-party skill center reads `~/.dsh/skills` and
  `~/.workbuddy/skills` with `scandir`; a missing directory surfaced as
  `目录不可用：ENOENT`, while the Rust catalog silently tolerated it.
- **Guarantee.** `ensure_skill_directories` creates `$DSH_HOME/skills` and
  `~/.agents/skills` before the sidecar starts, plus `~/.workbuddy/skills` when
  the skill-center plugin is installed. `LiveSkills::new` calls it for other
  hosts. Scanners now see an empty store instead of an error.
- **Evidence.** The unit test creates a fake home/profile and asserts all three
  roots; the user's existing directories were created immediately.

## D-247 - The sidecar webServer implements the official callback contract

- **Failure.** MCP OAuth failed with the generic `MCP OAuth request failed`.
  The sidecar's `webServer` shim exposed only `register`, but the MCP client
  calls `webServer.getOrigin()` to build its redirect URI and answers the
  callback through the `webserver/request` waterfall. `getOrigin` was missing
  and the waterfall was never dispatched, so every MCP authorization died
  before producing an authorization URL.
- **Fix.** The shim now takes the Cordis context, returns
  `http://127.0.0.1:<port>` from `getOrigin()`, and runs
  `ctx.waterfall('webserver/request', req, res, next)` before route dispatch;
  `next` continues to the existing plugin route table.
- **Evidence.** The Tencent Docs attempt now advances from `starting` to
  `waiting-browser` with a `docs.qq.com/scenario/open-claw.html` authorization
  URL whose redirect is `http://127.0.0.1:<sidecar>/mcp/oauth/callback/…`.
  Notion/Linear/Tencent Docs share this MCP OAuth path.

## D-248 - Proxy plugin Fetch routes before the RPC payload envelope

- **Failure.** `@xmanrui/dsh-im` registers `/api/dsh-im/weixin` through the
  connection Fetch registry and calls it with
  `{ method, payload }`. The two-segment route tried the RPC dispatcher first,
  whose payload decoder requires exactly `{ args }`, so the IM page showed
  `无法读取微信状态 … Remote payload must contain exactly one plain-object args field`.
- **Ordering.** An undeclared POST now goes to the sidecar plugin route table
  first. Only the sidecar's exact `{"error":"no plugin route owns this path"}`
  404 continues to the RPC dispatcher. Declared RPC methods stay RPC-only, and
  plugin routes that answer their own 404 are returned unchanged.
- **Evidence.** A new `web_rpc` test serves a custom Fetch route and the exact
  no-route 404: the custom `{ method, payload }` body reaches the plugin route,
  while `forgePanel/revisit` still falls back to a `server-response`. This
  covers every plugin using `connection.fetch.register`.

## D-249 - Keep one loopback origin so plugin WebView storage survives restarts

- **Failure.** The desktop host bound port 0 (an ephemeral loopback port), so
  every restart changed the page origin. Plugin UI state written to
  `localStorage`/IndexedDB — the memory guide flag, CDP fold settings, and the
  same pattern in other plugins — is scoped to the origin and therefore reset.
  Server-side plugin data in `$DSH_HOME` already persisted, which made the
  resets look plugin-specific.
- **Origin.** The shell now persists one loopback port in its configuration
  directory (`host-port`) and reuses it on later launches. If the stored port
  is occupied the host falls back to an ephemeral port for that run without
  overwriting the file. The launch-token cookie authority and WebView storage
  origin are stable.
- **Evidence.** Two consecutive launches reused port 46339 and left the port
  file unchanged; a unit test checks the persisted port. Storage written under
  older random origins is not migrated, so the first run after this change
  starts those plugin pages fresh once; later restarts keep the state.

## D-250 - Count untracked and branch changes in the environment row

- **Failure.** The Rust `forgePanel/follow` snapshot built `local` from
  `git diff --numstat HEAD` alone. That sees tracked uncommitted edits but not
  untracked files or commits made on the branch, so the environment area's
  "本地变更" row could stay at 0 while the checkout had changes.
- **Summary.** The panel now finds the branch base (upstream or
  `origin/main`/`origin/master` merge-base, falling back to HEAD), diffs the
  base against the working tree, and appends untracked non-ignored files with
  their line counts. The local changes view still reads per-scope diffs through
  `forgePanel/localDiff`.
- **Evidence.** A test creates a branch commit, a worktree edit and an untracked
  file; the panel state reports both files and the expected additions.
  Ignored files and changes inside nested repositories/submodules remain
  outside the outer checkout by design.
## D-251 - Drag the Linux titlebar out of a maximized window

- **Failure.** The Linux custom titlebar relied on Tauri's
  `data-tauri-drag-region`. That starts a compositor move, which does nothing
  while the window is maximized; the persisted window state was
  `maximized: true`, so the window could not be moved by dragging after a
  restart.
- **Handler.** The titlebar now performs the drag itself: on left mousedown it
  reads `window_state`, unmaximizes when the window is maximized, then invokes
  the new `window_start_dragging` command. Buttons and double-click keep their
  existing actions.
- **Evidence.** The desktop boot-script tests assert the drag handler and
  command registration; the binary test suite (8) and the build pass. The
  window can also still be restored with the built-in maximize button.
## D-252 - Start unmaximized and let the native titlebar drag move the window

- **Regression.** D-251's mousedown handler trusted the shell's persisted
  `maximized` flag and awaited `window_state` before `startDragging`. The flag
  was true while the window itself was not actually maximized, so the handler
  first maximized it and then started a drag the compositor ignored; removing
  `data-tauri-drag-region` also removed the synchronous native move that had
  worked for a normal window.
- **Fix.** The shell ignores a persisted `maximized` flag at startup, so a
  restart produces a movable window. The titlebar restores
  `data-tauri-drag-region` together with `-webkit-app-region: drag` (buttons
  stay `no-drag`), and on mousedown only asks the actual
  `window_is_maximized` command; it unmaximizes a maximized window and leaves
  the native handler to move the window. `startDragging` remains available as
  a command but is no longer awaited before the move.
- **Evidence.** The boot-script tests (8) pass and the desktop build succeeds;
  the next restart starts a normal window, and the persisted state is written
  back from the actual window on exit.

## D-253 - Pin the 0.3.0-rc.2 upgrade to the oracle branch head

- **Decision.** The Wave 12 upgrade tracks the oracle branch
  `dsh-v0.3.0-rc.2` at HEAD `5cbf6b8d614020bb10f4c1343b0f26c61a40767f`
  (version `0.3.0-rc.2`), not the release tag `3c8592f541`. The branch head
  contains later master-sync merges with a slightly different tree; the
  published npm packages remain `0.3.0-rc.2`.
- **Consequences.** `VERSION.md`, `AGENTS.md`, `parity/official-packages.json`
  and `vendor/dsh-frontend` record the branch commit. If the published
  frontend or oracle tool differs from upstream source behavior, fixtures
  recorded from the source tree win and the divergence is documented.
- **Evidence.** `git rev-parse refs/heads/dsh-v0.3.0-rc.2` and
  `git diff --stat refs/tags/dsh-v0.3.0-rc.2..refs/heads/dsh-v0.3.0-rc.2`;
  `vendor/dsh-frontend/package.json` version `0.3.0-rc.2`;
  `node compat/parity/check-pin.mjs` verifies the pin across the repo.
