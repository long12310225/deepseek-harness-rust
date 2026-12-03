//! Local subprocess execution, environment handling, and process-tree cleanup.
//!
//! This crate is the Rust face of the oracle's `ctx.subprocess` seam
//! (`packages/subprocess/subprocess`): one spawn primitive over a fully
//! specified argv, offset-based non-consuming stream readers over collected
//! stdio, bounded in-memory retention with whole-stream spill files, the
//! model-friendly terminal environment, and the parent-environment scrub.
//!
//! Executable lookup, shell semantics, deadlines, protocol framing, terminal
//! readiness, and presentation belong to consumers — the shell executor owns
//! command defaulting and the deadline, and `dsh-jobs` owns lifecycle state.
//!
//! ## Managed process range
//!
//! Each spawn leads its own process group on POSIX and owns that group as its
//! managed range, so termination reaches the descendants a command started
//! instead of only the direct child. [`SubprocessHandle::terminate`] runs the
//! oracle's ladder: `SIGTERM` to the group, a wait bounded by `grace_ms`, then
//! `SIGKILL` to the group. The forced tier is skipped as soon as the range is
//! observed empty, and it still runs when the direct child settled first and
//! left survivors in the group.
//!
//! Windows has no process groups: the tree is force-terminated through
//! `taskkill /PID <pid> /T /F`, which is the oracle's own documented fallback.
//! The native Job Object path needs the Win32 API, which a crate that forbids
//! unsafe code and has no Win32 binding cannot call; a force-terminated child
//! reports exit code 1 and no signal, the fact the job vocabulary calls
//! `killed before exit`.
//!
//! [`SubprocessHandle::done`] reports the direct child's exit facts (a POSIX
//! signal name or an exit code), while [`SubprocessHandle::wait_for_exit`]
//! separately proves the whole range quiescent. Dropping a handle never kills
//! the range: the owning composition decides when a command ends.

#![forbid(unsafe_code)]
#![allow(clippy::collapsible_if)]

use std::collections::BTreeMap;
use std::io::Write;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::process::Child;
use tokio::sync::Notify;

/// Prefix of every harness-managed environment variable.
pub const DSH_ENV_PREFIX: &str = "DSH_";

/// Model-friendly environment overrides merged first into a spawn's explicit
/// environment, so a trusted caller's own entry still wins.
pub const ENV_OVERRIDES: &[(&str, &str)] = &[
    ("NO_COLOR", "1"),
    ("TERM", "dumb"),
    ("PAGER", "cat"),
    ("GIT_PAGER", "cat"),
];

/// Credential-shaped environment names are never forwarded to children
/// implicitly; a deliberately supplied entry survives because the explicit
/// layers merge after the scrub.
#[must_use]
pub fn is_sensitive_env_name(name: &str) -> bool {
    let upper = name.to_ascii_uppercase();
    upper.contains("KEY")
        || upper.contains("PASSWORD")
        || upper.contains("SECRET")
        || upper.contains("TOKEN")
}

/// The ambient parent environment minus credential-shaped names and minus all
/// `DSH_*` names, in stable name order.
#[must_use]
pub fn scrubbed_parent_env() -> BTreeMap<String, String> {
    let mut env = BTreeMap::new();
    for (key, value) in std::env::vars() {
        if is_sensitive_env_name(&key) || key.to_ascii_uppercase().starts_with(DSH_ENV_PREFIX) {
            continue;
        }
        env.insert(key, value);
    }
    env
}

/// A managed `DSH_*` environment snapshot: sorted by variable name, as the
/// oracle's registry freezes it.
pub type DshEnvironment = BTreeMap<String, String>;
/// Ordinary caller-supplied environment entries.
pub type CallerEnvironment = BTreeMap<String, String>;

/// The complete child environment: the ambient scrub, then the terminal
/// overrides, then the caller's entries, then the managed `DSH_*` snapshot.
#[must_use]
pub fn merged_environment(
    caller: Option<&CallerEnvironment>,
    dsh: Option<&DshEnvironment>,
) -> BTreeMap<String, String> {
    let mut env = scrubbed_parent_env();
    for (key, value) in ENV_OVERRIDES {
        env.insert((*key).to_owned(), (*value).to_owned());
    }
    if let Some(caller) = caller {
        for (key, value) in caller {
            env.insert(key.clone(), value.clone());
        }
    }
    if let Some(dsh) = dsh {
        for (key, value) in dsh {
            env.insert(key.clone(), value.clone());
        }
    }
    env
}

/// Collect-mode budgets for one stream.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CaptureConfig {
    /// Bytes retained in memory (the tail when the stream overflows).
    pub max_bytes: usize,
    /// Bytes written to the whole-stream spill file; `0` disables the file.
    pub max_spill_bytes: u64,
    /// Directory receiving spill files; `None` keeps everything in memory.
    pub spill_dir: Option<PathBuf>,
}

impl CaptureConfig {
    /// Build a capture budget.
    #[must_use]
    pub fn new(max_bytes: usize, max_spill_bytes: u64, spill_dir: Option<PathBuf>) -> Self {
        Self {
            max_bytes,
            max_spill_bytes,
            spill_dir,
        }
    }
}

/// One non-consuming offset read.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct OutputRead {
    /// Text captured since the requested offset (the whole retained tail when lossy).
    pub text: String,
    /// Whole-stream offset to resume from.
    pub next_offset: u64,
    /// The requested offset slid out of the retained window.
    pub lossy: bool,
    /// Whole-stream spill file this stream currently keeps.
    pub spill_path: Option<String>,
}

/// A finished stream projection for a foreground run.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CollectedOutput {
    /// Retained text.
    pub text: String,
    /// Truncation dropped bytes the text cannot include.
    pub truncated: bool,
    /// Whole-stream spill file, when one was kept.
    pub spill_path: Option<String>,
}

struct StreamInner {
    bytes: Vec<u8>,
    earliest: u64,
    total: u64,
    spill: Option<std::fs::File>,
    spill_path: Option<String>,
    spill_bytes: u64,
    spill_exceeded: bool,
}

/// One collected stream: bounded memory retention plus the whole-stream spill
/// file. Offsets are absolute UTF-8 byte offsets.
pub struct StreamBuffer {
    config: CaptureConfig,
    inner: Mutex<StreamInner>,
}

impl std::fmt::Debug for StreamBuffer {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("StreamBuffer")
            .field("max_bytes", &self.config.max_bytes)
            .finish_non_exhaustive()
    }
}

impl StreamBuffer {
    /// Build an empty collected stream.
    #[must_use]
    pub fn new(config: CaptureConfig) -> Self {
        Self {
            config,
            inner: Mutex::new(StreamInner {
                bytes: Vec::new(),
                earliest: 0,
                total: 0,
                spill: None,
                spill_path: None,
                spill_bytes: 0,
                spill_exceeded: false,
            }),
        }
    }

    /// Append produced bytes and advance the stream's absolute offset.
    pub fn push(&self, chunk: &[u8]) {
        if chunk.is_empty() {
            return;
        }
        let Ok(mut inner) = self.inner.lock() else {
            return;
        };
        inner.total += chunk.len() as u64;
        inner.bytes.extend_from_slice(chunk);
        while inner.bytes.len() > self.config.max_bytes {
            let excess = inner.bytes.len() - self.config.max_bytes;
            inner.bytes.drain(..excess);
            inner.earliest += excess as u64;
        }
        if !inner.spill_exceeded {
            self.write_spill(&mut inner, chunk);
        }
    }

    /// Append produced text.
    pub fn push_text(&self, text: &str) {
        self.push(text.as_bytes());
    }

    fn write_spill(&self, inner: &mut StreamInner, chunk: &[u8]) {
        let Some(dir) = self.config.spill_dir.as_deref() else {
            return;
        };
        if self.config.max_spill_bytes == 0 {
            return;
        }
        if inner.spill.is_none() {
            if std::fs::create_dir_all(dir).is_err() {
                return;
            }
            let name = format!(
                "dsh-spill-{}-{}.log",
                std::process::id(),
                uuid::Uuid::new_v4().simple()
            );
            let path = dir.join(name);
            match std::fs::File::create(&path) {
                Ok(file) => {
                    inner.spill = Some(file);
                    inner.spill_path = Some(path.to_string_lossy().into_owned());
                }
                Err(_) => return,
            }
        }
        let remaining = self
            .config
            .max_spill_bytes
            .saturating_sub(inner.spill_bytes);
        let take = chunk
            .len()
            .min(usize::try_from(remaining).unwrap_or(usize::MAX));
        if let Some(file) = inner.spill.as_mut() {
            let _ = file.write_all(&chunk[..take]);
            let _ = file.flush();
        }
        inner.spill_bytes += take as u64;
        if take < chunk.len() {
            // The file cannot hold the complete stream, so it no longer names
            // where the full output went: withdraw it.
            inner.spill_exceeded = true;
            inner.spill_path = None;
            inner.spill = None;
        }
    }

    /// Read everything captured since `from_byte` without consuming it.
    #[must_use]
    pub fn read_from(&self, from_byte: u64) -> OutputRead {
        let Ok(inner) = self.inner.lock() else {
            return OutputRead {
                next_offset: from_byte,
                ..OutputRead::default()
            };
        };
        let spill_path = inner.spill_path.clone();
        if from_byte >= inner.total {
            return OutputRead {
                text: String::new(),
                next_offset: inner.total,
                lossy: false,
                spill_path,
            };
        }
        let lossy = from_byte < inner.earliest;
        let start = from_byte.saturating_sub(inner.earliest) as usize;
        let text = String::from_utf8_lossy(&inner.bytes[start..]).into_owned();
        OutputRead {
            text,
            next_offset: inner.total,
            lossy,
            spill_path,
        }
    }

    /// The settled projection a foreground result carries.
    #[must_use]
    pub fn collected(&self) -> CollectedOutput {
        let read = self.read_from(0);
        CollectedOutput {
            text: read.text,
            truncated: read.lossy,
            spill_path: read.spill_path,
        }
    }
}

/// The two non-consuming readers a background producer observes.
#[derive(Clone)]
pub struct ObservedStreams {
    /// Captured stdout.
    pub stdout: Arc<StreamBuffer>,
    /// Captured stderr (the spawn-failure note after a rejected spawn).
    pub stderr: Arc<StreamBuffer>,
}

impl std::fmt::Debug for ObservedStreams {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("ObservedStreams").finish()
    }
}

/// Exit facts of one settled child process.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SubprocessOutcome {
    /// Exit code when the process exited normally.
    pub exit_code: Option<i32>,
    /// Terminating signal name, when the platform reported one.
    pub signal: Option<String>,
}

/// One subprocess failure with a stable machine code.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{code}: {message}")]
pub struct SubprocessError {
    /// Stable machine code (`SUBPROCESS_*`).
    pub code: String,
    /// Model-facing message.
    pub message: String,
}

impl SubprocessError {
    /// Build a coded failure.
    #[must_use]
    pub fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
        }
    }

    /// The request names no program.
    #[must_use]
    pub fn invalid_argv() -> Self {
        Self::new(
            "SUBPROCESS_INVALID_ARGV",
            "invalid argv: the request names no program",
        )
    }

    /// Classify a spawn rejection for the consumer that reports it, naming the
    /// program in the message the way the oracle's `subprocessSpawnFailure` does.
    #[must_use]
    pub fn spawn_failure(error: &std::io::Error, program: &str) -> Self {
        let detail = spawn_failure_detail(error, program);
        if is_not_found(error) {
            Self::new(
                "SUBPROCESS_SPAWN_NOT_FOUND",
                format!(
                    "cannot start {program:?}: the program or the working directory does not exist ({detail})"
                ),
            )
        } else {
            Self::new(
                "SUBPROCESS_SPAWN_FAILED",
                format!("cannot start {program:?}: {detail}"),
            )
        }
    }
}

fn is_not_found(error: &std::io::Error) -> bool {
    matches!(
        error.kind(),
        std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
    )
}

fn spawn_failure_detail(error: &std::io::Error, program: &str) -> String {
    if is_not_found(error) {
        // The oracle reads the platform errno's string code; `ENOENT` is the
        // POSIX name for both a missing program and a missing working
        // directory, and is the text its consumer pins.
        format!("spawn {program} ENOENT")
    } else {
        format!("spawn {program}: {error}")
    }
}

/// A fully specified spawn request; this seam applies no defaults.
#[derive(Clone, Debug)]
pub struct SubprocessSpawnSpec {
    /// Exact argv; the first element names the program.
    pub argv: Vec<String>,
    /// Working directory.
    pub cwd: PathBuf,
    /// Bytes written to the child's stdin, then closed.
    pub stdin: Option<String>,
    /// Ordinary environment entries, merged after the scrub and overrides.
    pub env: Option<CallerEnvironment>,
    /// Managed `DSH_*` snapshot, merged last.
    pub dsh_env: Option<DshEnvironment>,
    /// Names removed from the merged environment just before spawn, for
    /// callers that must clear inherited repository/configuration selectors.
    pub unset_env: Vec<String>,
    /// Stdout capture budget.
    pub stdout: CaptureConfig,
    /// Stderr capture budget.
    pub stderr: CaptureConfig,
    /// Grace period between the graceful and forced termination tiers.
    ///
    /// POSIX: `SIGTERM` reaches the managed process group first, and `SIGKILL`
    /// waits at most this long for the range to drain. Windows has no graceful
    /// signal tier, so termination is forced at once.
    pub grace_ms: u64,
    /// Program name for failure messages when the executed argv is a launcher
    /// standing in for the logical command (the WSL shim standing in for
    /// `bash`, for example). Defaults to the argv's first element.
    pub display_program: Option<String>,
}

impl SubprocessSpawnSpec {
    /// Build a spec without any extra environment.
    #[must_use]
    pub fn new(argv: Vec<String>, cwd: PathBuf) -> Self {
        Self {
            argv,
            cwd,
            stdin: None,
            env: None,
            dsh_env: None,
            unset_env: Vec::new(),
            stdout: CaptureConfig::new(64_000, 64 * 1024 * 1024, None),
            stderr: CaptureConfig::new(64_000, 64 * 1024 * 1024, None),
            grace_ms: 3_000,
            display_program: None,
        }
    }
}

/// The program named by the argv, for failure messages.
#[must_use]
pub fn program_name(spec: &SubprocessSpawnSpec) -> String {
    spec.argv.first().cloned().unwrap_or_default()
}

/// How often a bounded range wait re-probes the managed range.
///
/// The wait polls because no portable kernel notification covers a process
/// group; 15 ms is the oracle's `sleepTick` cadence.
const RANGE_POLL_INTERVAL: Duration = Duration::from_millis(15);

/// One termination tier of the managed-range ladder.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TerminateTier {
    /// POSIX `SIGTERM`: the tier the grace period covers before escalation.
    Graceful,
    /// POSIX `SIGKILL`, or the Windows forced tree termination.
    Force,
}

/// Identity and liveness of one spawn's managed process range.
///
/// POSIX: the process group the child leads (`process_group(0)`), holding the
/// direct child plus every descendant that stayed in it. Windows: the child's
/// process tree, force-terminated through `taskkill /T`.
#[derive(Debug)]
struct ManagedRange {
    /// Root process id, when the spawn published one.
    pid: Option<u32>,
    /// Set once the range was observed empty. Tier delivery stops there, so a
    /// reused process-group id can never receive a later signal.
    gone: AtomicBool,
    /// Last member the Linux process table proved executing; `0` when unknown.
    ///
    /// Re-checking one remembered member keeps a long-lived group at a single
    /// file read per poll instead of a process-table walk.
    #[cfg(target_os = "linux")]
    live_member: std::sync::atomic::AtomicU32,
}

impl ManagedRange {
    fn new(pid: Option<u32>) -> Self {
        Self {
            pid,
            gone: AtomicBool::new(false),
            #[cfg(target_os = "linux")]
            live_member: std::sync::atomic::AtomicU32::new(0),
        }
    }

    /// The POSIX process group this spawn leads, when it published one.
    #[cfg(unix)]
    fn group(&self) -> Option<nix::unistd::Pid> {
        let pid = i32::try_from(self.pid?).ok()?;
        if pid <= 0 {
            return None;
        }
        Some(nix::unistd::Pid::from_raw(pid))
    }

    /// Whether the managed range still holds a live process.
    ///
    /// `direct_settled` is the direct child's exit fact. POSIX ignores it while
    /// the group still answers, because the group is the wider range; Windows
    /// has no groups, so the direct child's exit is the containment boundary
    /// there — exactly the oracle's win32 fallback liveness.
    #[cfg(unix)]
    fn alive(&self, direct_settled: bool) -> bool {
        use nix::sys::signal::{Signal, killpg};
        if self.gone.load(Ordering::Acquire) {
            return false;
        }
        let Some(group) = self.group() else {
            return false;
        };
        match killpg(group, None::<Signal>) {
            Ok(()) => {}
            Err(nix::errno::Errno::ESRCH) => {
                // Confirmed absence is permanent: nothing may be signalled
                // through this group id from now on.
                self.gone.store(true, Ordering::Release);
                return false;
            }
            // A permission failure still proves the group exists; reporting it
            // as gone would claim quiescence the range has not shown.
            Err(_) => return true,
        }
        // An unreaped zombie keeps the group probe succeeding after every live
        // member is gone, so Linux's state column is the only proof of
        // quiescence. It is worth reading only once the direct child settled.
        #[cfg(target_os = "linux")]
        {
            if direct_settled {
                if let Some(live) = self.linux_group_has_live_member(group.as_raw()) {
                    return live;
                }
            }
        }
        #[cfg(not(target_os = "linux"))]
        let _ = direct_settled;
        true
    }

    #[cfg(windows)]
    fn alive(&self, direct_settled: bool) -> bool {
        // Windows offers no process group to probe, so the direct child's exit
        // is the only containment evidence the taskkill fallback has.
        if self.pid.is_none() || direct_settled {
            self.gone.store(true, Ordering::Release);
            return false;
        }
        !self.gone.load(Ordering::Acquire)
    }

    /// Deliver one termination tier to the whole range.
    ///
    /// Contained like the oracle's group signalling: delivery races range exit
    /// and may run from a timer, so a vanished group, a permission failure, or
    /// a missing `taskkill` binary must not break idempotent teardown.
    #[cfg(unix)]
    fn signal(&self, tier: TerminateTier) {
        use nix::sys::signal::{Signal, kill, killpg};
        if self.gone.load(Ordering::Acquire) {
            return;
        }
        let Some(group) = self.group() else {
            return;
        };
        let signal = match tier {
            TerminateTier::Graceful => Signal::SIGTERM,
            TerminateTier::Force => Signal::SIGKILL,
        };
        match killpg(group, signal) {
            Ok(()) => {}
            Err(nix::errno::Errno::ESRCH) => {
                self.gone.store(true, Ordering::Release);
            }
            // The group rejects the group signal (EPERM); the direct child is
            // still addressable on its own, the oracle's group-then-child
            // fallback.
            Err(_) => {
                let _ = kill(group, signal);
            }
        }
    }

    #[cfg(windows)]
    fn signal(&self, tier: TerminateTier) {
        if self.gone.load(Ordering::Acquire) {
            return;
        }
        let Some(pid) = self.pid else {
            return;
        };
        // Windows has no graceful signal tier: both rungs force-terminate the
        // tree, the same effect the oracle's fallback gets from any signal.
        match tier {
            TerminateTier::Graceful | TerminateTier::Force => taskkill_process_tree(pid),
        }
    }

    /// Whether one Linux process group still has an executing member.
    ///
    /// `None` means `/proc` could not answer, so the caller keeps the group
    /// probe's verdict rather than inventing quiescence.
    #[cfg(target_os = "linux")]
    fn linux_group_has_live_member(&self, group: i32) -> Option<bool> {
        let known = self.live_member.load(Ordering::Relaxed);
        if known != 0 {
            if let Some((member_group, state)) = read_proc_stat(known) {
                if member_group == group && !matches!(state, 'Z' | 'X' | 'x') {
                    return Some(true);
                }
            }
        }
        let entries = std::fs::read_dir("/proc").ok()?;
        let mut matched = false;
        for entry in entries.flatten() {
            let name = entry.file_name();
            let Some(name) = name.to_str() else {
                continue;
            };
            if name.is_empty() || !name.bytes().all(|byte| byte.is_ascii_digit()) {
                continue;
            }
            let Ok(pid) = name.parse::<u32>() else {
                continue;
            };
            let Some((member_group, state)) = read_proc_stat(pid) else {
                // A process can exit between the listing and the read.
                continue;
            };
            if member_group != group {
                continue;
            }
            matched = true;
            if !matches!(state, 'Z' | 'X' | 'x') {
                self.live_member.store(pid, Ordering::Relaxed);
                return Some(true);
            }
        }
        // No group entry at all is a torn read, not proof of absence.
        if matched { Some(false) } else { None }
    }
}

/// Terminate one Windows process tree with `taskkill /T /F`.
///
/// This is the oracle's documented non-native tree termination. A Job Object
/// would also contain breakaway descendants and die with its owner, but owning
/// one needs the Win32 API, which this crate cannot call under
/// `#![forbid(unsafe_code)]` and without a Win32 binding in the workspace.
/// Containment mirrors POSIX group signalling: delivery races tree exit, so an
/// absent tree, a nonzero status, or a missing `taskkill` binary must not break
/// idempotent teardown. `CREATE_NO_WINDOW` keeps the helper from flashing a
/// console over the host UI.
#[cfg(windows)]
fn taskkill_process_tree(pid: u32) {
    use std::os::windows::process::CommandExt;
    if pid == 0 {
        return;
    }
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let pid = pid.to_string();
    let _ = std::process::Command::new("taskkill")
        .args(["/PID", pid.as_str(), "/T", "/F"])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .status();
}

/// Parse one `/proc/<pid>/stat` line into its process-group id and state.
///
/// The `comm` field is parenthesized and may itself contain spaces or `)`, so
/// the remaining fields start after the last `)`.
///
/// Not Linux-gated so the parser is unit-tested on every host; only the Linux
/// probe above calls it in production code.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn proc_stat_group_and_state(stat: &str) -> Option<(i32, char)> {
    let close = stat.rfind(')')?;
    if stat.find('(')? >= close {
        return None;
    }
    let mut fields = stat.get(close + 1..)?.split_whitespace();
    let mut state_chars = fields.next()?.chars();
    let state = state_chars.next()?;
    if state_chars.next().is_some() {
        return None;
    }
    let _parent_pid = fields.next()?;
    let group = fields.next()?.parse::<i32>().ok()?;
    Some((group, state))
}

/// Read one process's `(process-group id, state)` from `/proc`.
#[cfg(target_os = "linux")]
fn read_proc_stat(pid: u32) -> Option<(i32, char)> {
    let text = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    proc_stat_group_and_state(&text)
}

/// One live child process with its captured streams.
///
/// Dropping the handle does not kill the child: the owning composition decides
/// when a process ends, and `dsh-jobs` teardown cancels producers explicitly.
pub struct SubprocessHandle {
    /// Non-consuming readers over the captured streams.
    pub observed: ObservedStreams,
    completion: Arc<Completion>,
    /// The spawn's managed process range, shared with its termination sweep.
    range: Arc<ManagedRange>,
    terminate: Mutex<Option<tokio::sync::oneshot::Sender<()>>>,
}

impl std::fmt::Debug for SubprocessHandle {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("SubprocessHandle").finish()
    }
}

#[derive(Default)]
struct CompletionState {
    outcome: Option<SubprocessOutcome>,
    failure: Option<SubprocessError>,
}

struct Completion {
    state: Mutex<CompletionState>,
    notify: Notify,
}

impl Completion {
    fn new() -> Self {
        Self {
            state: Mutex::new(CompletionState::default()),
            notify: Notify::new(),
        }
    }

    fn set(&self, outcome: SubprocessOutcome, failure: Option<SubprocessError>) {
        if let Ok(mut state) = self.state.lock() {
            state.outcome = Some(outcome);
            state.failure = failure;
        }
        self.notify.notify_waiters();
    }

    /// Whether the direct child's exit facts were published.
    fn is_settled(&self) -> bool {
        self.state
            .lock()
            .map(|state| state.outcome.is_some())
            .unwrap_or(false)
    }

    async fn wait(&self) -> CompletionState {
        loop {
            // Register for the notification before observing the state so a
            // settlement that lands between the two is not missed.
            let notified = self.notify.notified();
            if let Ok(state) = self.state.lock() {
                if state.outcome.is_some() {
                    return CompletionState {
                        outcome: state.outcome.clone(),
                        failure: state.failure.clone(),
                    };
                }
            }
            notified.await;
        }
    }
}

impl SubprocessHandle {
    /// Await the exit facts; never rejects (a spawn failure settles as killed
    /// with an empty outcome and the error on [`SubprocessHandle::failure`]).
    pub async fn done(&self) -> SubprocessOutcome {
        self.completion.wait().await.outcome.unwrap_or_default()
    }

    /// The retained provider failure, present exactly for a spawn that never
    /// produced a process.
    #[must_use]
    pub fn failure(&self) -> Option<SubprocessError> {
        self.completion
            .state
            .lock()
            .ok()
            .and_then(|state| state.failure.clone())
    }

    /// Await the exit facts, rejecting for a spawn that never produced a
    /// process — the projection the shell executor's `result()` surfaces.
    pub async fn outcome(&self) -> Result<SubprocessOutcome, SubprocessError> {
        let state = self.completion.wait().await;
        match state.failure {
            Some(failure) => Err(failure),
            None => Ok(state.outcome.unwrap_or_default()),
        }
    }

    /// Start this provider's termination procedure against the managed range.
    ///
    /// One request per handle: `true` when it was accepted, `false` once a
    /// request was already made or the range's control task stopped serving
    /// this handle. Escalation runs in the background — the graceful tier now,
    /// the forced tier after `grace_ms` — so a caller that must prove the tree
    /// empty awaits [`SubprocessHandle::wait_for_exit`] afterwards. Requesting
    /// termination after the direct child settled still sweeps the survivors it
    /// left in the group.
    pub fn terminate(&self) -> bool {
        let Ok(mut slot) = self.terminate.lock() else {
            return false;
        };
        match slot.take() {
            Some(sender) => sender.send(()).is_ok(),
            None => false,
        }
    }

    /// Force-terminate the managed range without the grace ladder, for a host
    /// exit that cannot await anything.
    ///
    /// This is the oracle's `terminateForHostExit`: one forced sweep, no timer
    /// and no wait, so it proves no quiescence. It delivers nothing when the
    /// range is already observed empty.
    pub fn terminate_for_host_exit(&self) {
        if !self.range.alive(self.completion.is_settled()) {
            return;
        }
        self.range.signal(TerminateTier::Force);
    }

    /// Await the whole managed range, not only the direct child.
    ///
    /// Resolves once the range is observed empty: the direct child is reaped
    /// and every descendant still in its process group (POSIX) or process tree
    /// (Windows) is gone. A caller that owns a deadline bounds this future
    /// itself with `tokio::time::timeout`, the Rust projection of the oracle's
    /// abortable `waitForExit`; a timed-out wait leaves the range under its
    /// existing owner. Polling keeps the task alive until the range really
    /// exits, so an awaited teardown cannot report quiescence and orphan the
    /// survivors it promised to reap.
    pub async fn wait_for_exit(&self) {
        while self.range.alive(self.completion.is_settled()) {
            tokio::time::sleep(RANGE_POLL_INTERVAL).await;
        }
    }
}

/// Build a handle for an execution that never spawned a process (a
/// cancellation or deadline that fired before the spawn, or a synthetic
/// settled result). The handle is already settled.
#[must_use]
pub fn settled_handle(
    outcome: SubprocessOutcome,
    failure: Option<SubprocessError>,
    stderr_note: Option<&str>,
) -> SubprocessHandle {
    let buffer = CaptureConfig::new(64_000, 0, None);
    let stderr = Arc::new(StreamBuffer::new(buffer));
    if let Some(note) = stderr_note {
        stderr.push_text(note);
    }
    let completion = Arc::new(Completion::new());
    completion.set(outcome, failure);
    SubprocessHandle {
        observed: ObservedStreams {
            stdout: Arc::new(StreamBuffer::new(CaptureConfig::new(64_000, 0, None))),
            stderr,
        },
        completion,
        range: Arc::new(ManagedRange::new(None)),
        terminate: Mutex::new(None),
    }
}

/// Spawn one managed child process from a fully specified spec.
///
/// The child leads the managed process range the returned handle terminates
/// (see the module docs). The handle publishes the process immediately; a spawn
/// rejection is contained into a settled-killed handle whose stderr reader
/// carries the `subprocess failed before reporting an outcome: …` note and
/// whose [`SubprocessHandle::outcome`] rejects with the coded failure.
///
/// # Errors
///
/// Returns [`SubprocessError::invalid_argv`] when `argv` is empty; every other
/// failure is reported through the handle so a consumer never has to contain a
/// spawn error twice.
pub fn spawn(spec: SubprocessSpawnSpec) -> Result<SubprocessHandle, SubprocessError> {
    if spec.argv.is_empty() {
        return Err(SubprocessError::invalid_argv());
    }
    let stdout = Arc::new(StreamBuffer::new(spec.stdout.clone()));
    let stderr = Arc::new(StreamBuffer::new(spec.stderr.clone()));
    let observed = ObservedStreams {
        stdout: stdout.clone(),
        stderr: stderr.clone(),
    };
    let completion = Arc::new(Completion::new());
    let (terminate_tx, terminate_rx) = tokio::sync::oneshot::channel();

    let program = spec.argv[0].clone();
    let display = spec
        .display_program
        .clone()
        .unwrap_or_else(|| program.clone());
    let mut command = tokio::process::Command::new(&program);
    command
        .args(&spec.argv[1..])
        .current_dir(&spec.cwd)
        .stdin(if spec.stdin.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(false);
    // A fresh process group makes the child the leader of the range this handle
    // terminates: POSIX offers no other portable way to signal every descendant
    // a command starts. The child stays in this session, so it must not rely on
    // a controlling terminal.
    #[cfg(unix)]
    command.process_group(0);
    command.env_clear();
    let mut environment = merged_environment(spec.env.as_ref(), spec.dsh_env.as_ref());
    for key in &spec.unset_env {
        // A caller that deliberately supplies the name keeps it; the unset
        // list clears only inherited selectors, matching the oracle's
        // `{ ...GIT_ENV, ...env }` spread order.
        let caller_supplies = spec
            .env
            .as_ref()
            .is_some_and(|environment| environment.contains_key(key));
        if !caller_supplies {
            environment.remove(key);
        }
    }
    for (key, value) in environment {
        command.env(key, value);
    }

    let stdin_bytes = spec.stdin.clone();
    let child = command.spawn();
    let mut child: Child = match child {
        Ok(child) => child,
        Err(error) => {
            let failure = SubprocessError::spawn_failure(&error, &display);
            // The provider's stage-neutral note is the whole stderr stream.
            stderr.push_text(&format!(
                "subprocess failed before reporting an outcome: {}",
                failure.message
            ));
            completion.set(SubprocessOutcome::default(), Some(failure));
            return Ok(SubprocessHandle {
                observed,
                completion,
                range: Arc::new(ManagedRange::new(None)),
                terminate: Mutex::new(None),
            });
        }
    };

    let child_stdout = child.stdout.take();
    let child_stderr = child.stderr.take();
    let child_stdin = child.stdin.take();
    if let Some(mut stdin) = child_stdin {
        let bytes = stdin_bytes.unwrap_or_default();
        tokio::spawn(async move {
            if !bytes.is_empty() {
                let _ = stdin.write_all(bytes.as_bytes()).await;
            }
            let _ = stdin.shutdown().await;
        });
    }
    if let Some(stream) = child_stdout {
        tokio::spawn(pump(stream, stdout));
    }
    if let Some(stream) = child_stderr {
        tokio::spawn(pump(stream, stderr));
    }

    let pid = child.id();
    let grace = Duration::from_millis(spec.grace_ms.max(1));
    let range = Arc::new(ManagedRange::new(pid));
    let settled = completion.clone();
    tokio::spawn(async move {
        let outcome = settle_child(&mut child).await;
        settled.set(outcome, None);
    });
    // The sweep owns the termination request for the handle's lifetime, so a
    // request that arrives after the direct child settled still reaches the
    // survivors it left behind.
    tokio::spawn(sweep_range_on_termination(
        range.clone(),
        completion.clone(),
        terminate_rx,
        grace,
    ));

    Ok(SubprocessHandle {
        observed,
        completion,
        range,
        terminate: Mutex::new(Some(terminate_tx)),
    })
}

async fn pump<R>(mut stream: R, buffer: Arc<StreamBuffer>)
where
    R: AsyncRead + Unpin + Send + 'static,
{
    let mut chunk = [0u8; 8192];
    loop {
        match stream.read(&mut chunk).await {
            Ok(0) | Err(_) => break,
            Ok(count) => buffer.push(&chunk[..count]),
        }
    }
}

/// Await the direct child and report its exit facts.
///
/// The managed range is deliberately not part of this settlement: the oracle's
/// `done` is the direct command's outcome, and whole-range quiescence is
/// [`SubprocessHandle::wait_for_exit`]. A wait error settles as an empty
/// outcome because the provider has nothing reportable to say.
async fn settle_child(child: &mut Child) -> SubprocessOutcome {
    match child.wait().await {
        Ok(status) => exit_facts(&status),
        Err(_) => SubprocessOutcome::default(),
    }
}

/// Drive the termination ladder for one managed process range.
///
/// One request starts the ladder: the graceful tier is delivered once, the
/// grace period then covers the whole range (not only the direct child), and
/// escalation is cancelled the moment the range is observed empty. When the
/// grace expires with a live member the forced tier sweeps the range, and the
/// task then waits for it to quiesce so [`SubprocessHandle::wait_for_exit`]
/// observes the same boundary.
///
/// A receiver error means the handle was dropped without a termination request:
/// dropping a handle never kills the range.
async fn sweep_range_on_termination(
    range: Arc<ManagedRange>,
    completion: Arc<Completion>,
    terminate: tokio::sync::oneshot::Receiver<()>,
    grace: Duration,
) {
    if terminate.await.is_err() {
        return;
    }
    if !range.alive(completion.is_settled()) {
        // The range vanished before the request, so deliver nothing: a reused
        // process-group id must never receive this handle's signal.
        return;
    }
    range.signal(TerminateTier::Graceful);
    let deadline = tokio::time::Instant::now() + grace;
    loop {
        if !range.alive(completion.is_settled()) {
            return;
        }
        if tokio::time::Instant::now() >= deadline {
            break;
        }
        tokio::time::sleep(RANGE_POLL_INTERVAL).await;
    }
    range.signal(TerminateTier::Force);
    while range.alive(completion.is_settled()) {
        tokio::time::sleep(RANGE_POLL_INTERVAL).await;
    }
}

#[cfg(unix)]
fn exit_facts(status: &std::process::ExitStatus) -> SubprocessOutcome {
    use std::os::unix::process::ExitStatusExt;
    match status.signal() {
        Some(signal) => SubprocessOutcome {
            exit_code: None,
            signal: Some(signal_name(signal)),
        },
        None => SubprocessOutcome {
            exit_code: status.code(),
            signal: None,
        },
    }
}

#[cfg(not(unix))]
fn exit_facts(status: &std::process::ExitStatus) -> SubprocessOutcome {
    SubprocessOutcome {
        exit_code: status.code(),
        signal: None,
    }
}

/// The program and arguments that run `command` in a model-facing bash.
///
/// On Unix (and on Windows hosts with a native bash such as Git Bash) this is
/// `bash -c <command>`, exactly as the oracle spawns it. When the `bash` on
/// `PATH` is the WSL launcher stub, the stub re-interprets `$` constructs in
/// its command line before the distro's shell sees them, so the command must
/// travel through `wsl -e bash -c`, which passes argv verbatim. Detecting the
/// stub keeps native bash installations on the oracle path.
#[must_use]
pub fn bash_invocation(command: &str) -> (String, Vec<String>) {
    #[cfg(windows)]
    {
        if is_wsl_launcher() {
            return (
                "wsl".to_owned(),
                vec![
                    "-e".to_owned(),
                    "bash".to_owned(),
                    "-c".to_owned(),
                    command.to_owned(),
                ],
            );
        }
    }
    ("bash".to_owned(), vec!["-c".to_owned(), command.to_owned()])
}

/// Whether the first `bash.exe` on `PATH` is the WSL launcher stub under
/// `%SystemRoot%\System32`.
#[cfg(windows)]
fn is_wsl_launcher() -> bool {
    let Ok(system_root) = std::env::var("SystemRoot") else {
        return false;
    };
    let stub = PathBuf::from(system_root).join("System32").join("bash.exe");
    if !stub.is_file() {
        return false;
    }
    let Some(path) = std::env::var_os("PATH") else {
        return false;
    };
    for directory in std::env::split_paths(&path) {
        let candidate = directory.join("bash.exe");
        if candidate.is_file() {
            let resolved = candidate.canonicalize().unwrap_or(candidate);
            let stub = stub.canonicalize().unwrap_or(stub);
            return resolved == stub;
        }
    }
    false
}

/// POSIX signal name used by the model-facing `[killed by signal: …]` marker.
#[must_use]
pub fn signal_name(signal: i32) -> String {
    let name = match signal {
        1 => "SIGHUP",
        2 => "SIGINT",
        3 => "SIGQUIT",
        4 => "SIGILL",
        5 => "SIGTRAP",
        6 => "SIGABRT",
        7 => "SIGBUS",
        8 => "SIGFPE",
        9 => "SIGKILL",
        10 => "SIGUSR1",
        11 => "SIGSEGV",
        12 => "SIGUSR2",
        13 => "SIGPIPE",
        14 => "SIGALRM",
        15 => "SIGTERM",
        17 => "SIGCHLD",
        18 => "SIGCONT",
        20 => "SIGTSTP",
        23 => "SIGURG",
        28 => "SIGWINCH",
        _ => return format!("signal {signal}"),
    };
    name.to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    fn temp_dir() -> PathBuf {
        let dir = std::env::temp_dir().join(format!("dsh-subprocess-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).expect("temp dir");
        dir
    }

    fn spec(dir: &Path, argv: &[&str]) -> SubprocessSpawnSpec {
        SubprocessSpawnSpec {
            stdout: CaptureConfig::new(64_000, 1_000_000, Some(dir.to_path_buf())),
            stderr: CaptureConfig::new(64_000, 1_000_000, Some(dir.to_path_buf())),
            ..SubprocessSpawnSpec::new(
                argv.iter().map(|part| (*part).to_owned()).collect(),
                dir.to_path_buf(),
            )
        }
    }

    #[test]
    fn scrub_drops_sensitive_and_dsh_names() {
        assert!(is_sensitive_env_name("DEEPSEEK_API_KEY"));
        assert!(is_sensitive_env_name("github_token"));
        assert!(!is_sensitive_env_name("PATH"));
        let env = scrubbed_parent_env();
        assert!(env.keys().all(|key| !is_sensitive_env_name(key)));
        assert!(
            env.keys()
                .all(|key| !key.to_ascii_uppercase().starts_with(DSH_ENV_PREFIX))
        );
    }

    #[test]
    fn explicit_layers_merge_after_the_scrub() {
        let mut caller = BTreeMap::new();
        caller.insert("PATH".to_owned(), "/explicit".to_owned());
        caller.insert("NO_COLOR".to_owned(), "0".to_owned());
        let mut dsh = DshEnvironment::new();
        dsh.insert("DSH_SHELL".to_owned(), "1".to_owned());
        let env = merged_environment(Some(&caller), Some(&dsh));
        assert_eq!(env.get("PATH").map(String::as_str), Some("/explicit"));
        // The caller's own entry wins over the terminal override.
        assert_eq!(env.get("NO_COLOR").map(String::as_str), Some("0"));
        assert_eq!(env.get("TERM").map(String::as_str), Some("dumb"));
        // Managed facts merge last and are never scrubbed.
        assert_eq!(env.get("DSH_SHELL").map(String::as_str), Some("1"));
    }

    #[test]
    fn stream_buffer_is_offset_based_and_lossy() {
        let buffer = StreamBuffer::new(CaptureConfig::new(4, 0, None));
        buffer.push_text("abcdef");
        let read = buffer.read_from(0);
        assert_eq!(read.text, "cdef");
        assert!(read.lossy);
        assert_eq!(read.next_offset, 6);
        let read = buffer.read_from(4);
        assert_eq!(read.text, "ef");
        assert!(!read.lossy);
        let read = buffer.read_from(6);
        assert_eq!(read.text, "");
        assert_eq!(read.next_offset, 6);
    }

    #[test]
    fn stream_buffer_keeps_a_spill_file_until_it_overflows() {
        let dir = temp_dir();
        let buffer = StreamBuffer::new(CaptureConfig::new(4, 100, Some(dir.clone())));
        buffer.push_text("abcdef");
        let read = buffer.read_from(0);
        assert!(read.lossy);
        let spill = read.spill_path.expect("spill path");
        assert_eq!(std::fs::read_to_string(&spill).expect("spill"), "abcdef");

        let buffer = StreamBuffer::new(CaptureConfig::new(4, 3, Some(dir)));
        buffer.push_text("abcdef");
        assert_eq!(buffer.read_from(0).spill_path, None);
    }

    #[test]
    fn proc_stat_lines_parse_through_the_parenthesized_comm() {
        // `pid (comm) state ppid pgrp …`; only the state and group matter here.
        assert_eq!(
            proc_stat_group_and_state("1234 (bash) S 1 1234 1234 0 -1"),
            Some((1234, 'S'))
        );
        // `comm` may contain spaces and a closing parenthesis of its own.
        assert_eq!(
            proc_stat_group_and_state("77 (a) b) R 6 77 77 0"),
            Some((77, 'R'))
        );
        assert_eq!(
            proc_stat_group_and_state("5 (zombie) Z 1 42 42 0"),
            Some((42, 'Z'))
        );
        // Malformed lines answer no verdict instead of a guessed group.
        assert_eq!(proc_stat_group_and_state("5 (broken"), None);
        assert_eq!(proc_stat_group_and_state("5 () S"), None);
        assert_eq!(proc_stat_group_and_state("5 (x) S"), None);
    }

    #[test]
    fn a_range_without_a_published_pid_is_never_alive() {
        let range = ManagedRange::new(None);
        assert!(!range.alive(false));
        assert!(!range.alive(true));
        // Signalling an unpublished range is contained, not a panic.
        range.signal(TerminateTier::Graceful);
        range.signal(TerminateTier::Force);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn spawn_reports_exit_code_and_streams() {
        let dir = temp_dir();
        let handle = spawn(spec(
            &dir,
            &["bash", "-c", "echo out; echo err >&2; exit 3"],
        ))
        .expect("spawn");
        let outcome = handle.done().await;
        assert_eq!(outcome.exit_code, Some(3));
        assert_eq!(handle.observed.stdout.read_from(0).text, "out\n");
        assert_eq!(handle.observed.stderr.read_from(0).text, "err\n");
        assert_eq!(handle.observed.stdout.collected().text, "out\n");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn terminate_and_grace_escalation_settle_the_child() {
        let dir = temp_dir();
        let mut spawn_spec = spec(&dir, &["bash", "-c", "sleep 30"]);
        spawn_spec.grace_ms = 200;
        let handle = spawn(spawn_spec).expect("spawn");
        assert!(handle.terminate());
        let outcome = handle.done().await;
        assert_eq!(outcome.signal.as_deref(), Some("SIGTERM"));
        assert!(!handle.terminate());
    }

    #[tokio::test]
    async fn spawn_failure_is_contained_into_the_stderr_note() {
        let dir = temp_dir();
        let missing = dir.join("missing-workdir");
        let handle = spawn(spec(&missing, &["bash", "-c", "true"])).expect("handle");
        let failure = handle.outcome().await.expect_err("spawn failure");
        assert_eq!(failure.code, "SUBPROCESS_SPAWN_NOT_FOUND");
        assert!(failure.message.contains("ENOENT"));
        let note = handle.observed.stderr.read_from(0).text;
        assert!(note.starts_with("subprocess failed before reporting an outcome: "));
        assert_eq!(handle.done().await.exit_code, None);
    }
}
