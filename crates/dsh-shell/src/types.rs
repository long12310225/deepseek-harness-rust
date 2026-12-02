//! Execution types for the bash executor seam.
//!
//! Ports `packages/shell/shell/src/types.ts`. The seam covers foreground
//! commands and background process handles; job ids, ownership, polling, and
//! notices belong to `dsh-jobs`, keeping executors independent of sessions.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

use dsh_sandbox::{
    ConfinedSandboxMode, RunnerFailureRule, SandboxEnforcement, SandboxExecutionPolicy,
    SandboxMode, classify_runner_failure, matches_signature,
};
use dsh_subprocess::{CaptureConfig, CollectedOutput, DshEnvironment, ObservedStreams};
use tokio_util::sync::CancellationToken;

pub use dsh_subprocess::DSH_ENV_PREFIX;

/// What the executor does when the deadline expires.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Expiry {
    /// Stop the command and classify the result `timed_out` (the default).
    #[default]
    Kill,
    /// Arm no deadline at all; the caller's signal and [`ShellExecution::kill`]
    /// are the only ways to stop the command.
    None,
}

/// Sandbox facts for one run, present iff a sandboxing executor handled it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SandboxInfo {
    /// The mode the command actually ran under.
    pub mode: String,
    /// Whether the sandbox denied a file operation.
    pub denied: bool,
    /// How completely the selected runner enforced the requested mode.
    pub enforcement: Option<String>,
    /// Whether the sandbox runner failed before the command could run.
    pub runner_failed: Option<bool>,
}

/// Per-process confinement facts retained until settlement.
///
/// Providers may vary enforcement and denial dialect between overlapping calls,
/// so a process carries its own facts; a shared "latest wrap" value would
/// classify a process against the wrong backend. Unconfined processes still
/// carry their mode, so the reported facts name what actually ran.
#[derive(Clone, Debug)]
pub(crate) enum SandboxFacts {
    /// No backend was consulted (`danger-full-access`).
    Unconfined {
        /// The mode this process ran under.
        mode: SandboxMode,
    },
    /// A sandbox runner wrapped this process's argv.
    Confined {
        /// The confining mode this process ran under.
        mode: ConfinedSandboxMode,
        /// The selected backend's enforcement completeness.
        enforcement: SandboxEnforcement,
        /// The selected backend's denial dialect.
        denial_signatures: Vec<String>,
        /// The selected backend's structured runner-failure rules.
        runner_failure_rules: Vec<RunnerFailureRule>,
        /// The program that establishes confinement (the wrapped `argv[0]`), so
        /// a spawn rejection can be attributed to the runner by name.
        runner_program: String,
    },
}

impl SandboxFacts {
    /// Classify one settled run.
    ///
    /// Runner failure outranks denial because the command did not run in that
    /// case, and the matched fatal line — not an informational line that
    /// preceded it — becomes the refusal detail.
    pub(crate) fn classify(
        &self,
        exit_code: Option<i32>,
        stderr: &str,
    ) -> (SandboxInfo, Option<(ConfinedSandboxMode, String)>) {
        match self {
            Self::Unconfined { mode } => (
                SandboxInfo {
                    mode: mode.as_str().to_owned(),
                    denied: false,
                    enforcement: None,
                    runner_failed: None,
                },
                None,
            ),
            Self::Confined {
                mode,
                enforcement,
                denial_signatures,
                runner_failure_rules,
                runner_program: _,
            } => {
                if let Some(detail) =
                    classify_runner_failure(exit_code, stderr, runner_failure_rules)
                {
                    return (
                        SandboxInfo {
                            mode: mode.as_str().to_owned(),
                            denied: false,
                            enforcement: Some(enforcement.as_str().to_owned()),
                            runner_failed: Some(true),
                        },
                        Some((*mode, detail)),
                    );
                }
                (
                    SandboxInfo {
                        mode: mode.as_str().to_owned(),
                        denied: matches_signature(exit_code, stderr, denial_signatures),
                        enforcement: Some(enforcement.as_str().to_owned()),
                        runner_failed: None,
                    },
                    None,
                )
            }
        }
    }
}

/// A caller's execution request: `workdir` and `timeoutMs` are optional and
/// filled by [`crate::LocalBashExecutor::resolve`] from the implementation's
/// config.
#[derive(Clone, Debug, Default)]
pub struct ShellExecRequest {
    /// Command handed to `bash -c`.
    pub command: String,
    /// Working directory override (default: implementation-configured).
    pub workdir: Option<PathBuf>,
    /// Timeout override in milliseconds (implementations cap it).
    pub timeout_ms: Option<u64>,
    /// Deadline policy at `timeout_ms` expiry (default `Kill`).
    pub on_expiry: Option<Expiry>,
    /// Foreground stdout capture budget in bytes.
    pub stdout_max_bytes: Option<usize>,
    /// Abort signal — implementations kill the command when it fires.
    pub signal: Option<CancellationToken>,
    /// Bytes to write to the command's stdin, then close it.
    pub stdin: Option<String>,
    /// Ordinary environment entries, merged after the credential scrub.
    pub env: Option<BTreeMap<String, String>>,
    /// Harness-owned `DSH_*` variables for this execution, merged last.
    pub dsh_env: Option<DshEnvironment>,
    /// The file-effect policy this execution runs under, when a policy owner
    /// resolved one. `danger-full-access` runs unwrapped; every confined mode
    /// requires a sandbox provider.
    pub sandbox_policy: Option<SandboxExecutionPolicy>,
}

/// A resolved execution spec: [`crate::LocalBashExecutor::resolve`] fills and
/// caps the required fields. Under `on_expiry: None` the resolved `timeout_ms`
/// arms no timer and is only echoed into [`ShellRunResult::timeout_ms`].
#[derive(Clone, Debug)]
pub struct ShellExecSpec {
    /// Command handed to `bash -c`.
    pub command: String,
    /// Resolved working directory.
    pub workdir: PathBuf,
    /// Resolved timeout.
    pub timeout_ms: u64,
    /// Deadline policy.
    pub on_expiry: Expiry,
    /// Resolved stdout capture budget.
    pub stdout_max_bytes: usize,
    /// Abort signal.
    pub signal: Option<CancellationToken>,
    /// Bytes written to stdin before closing it.
    pub stdin: Option<String>,
    /// Ordinary environment entries.
    pub env: Option<BTreeMap<String, String>>,
    /// Managed `DSH_*` snapshot, merged last.
    pub dsh_env: Option<DshEnvironment>,
    /// The resolved file-effect policy, when one applies to this execution.
    pub sandbox_policy: Option<SandboxExecutionPolicy>,
}

impl ShellExecSpec {
    /// Capture budgets for this spec's two streams.
    #[must_use]
    pub fn capture(
        &self,
        stderr_max_bytes: usize,
        max_spill_bytes: u64,
        spill_dir: Option<PathBuf>,
    ) -> (CaptureConfig, CaptureConfig) {
        (
            CaptureConfig::new(
                self.stdout_max_bytes.max(1),
                max_spill_bytes,
                spill_dir.clone(),
            ),
            CaptureConfig::new(stderr_max_bytes.max(1), max_spill_bytes, spill_dir),
        )
    }
}

/// The outcome of a foreground run, including timeout during preparation.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ShellRunResult {
    /// Exit code; absent when preparation expired or the process died by signal.
    pub exit_code: Option<i32>,
    /// Terminating signal, when one was reported.
    pub signal: Option<String>,
    /// The executor's own timeout was the first cause to cut the command short.
    pub timed_out: bool,
    /// The caller's signal was the first cause to kill the command.
    pub aborted: bool,
    /// The effective timeout applied to this run (after defaulting/capping).
    pub timeout_ms: u64,
    /// Collected stdout.
    pub stdout: CollectedOutput,
    /// Collected stderr.
    pub stderr: CollectedOutput,
    /// Sandbox execution facts, absent for an unsandboxed executor.
    pub sandbox: Option<SandboxInfo>,
}

/// Lifecycle of a background process.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShellProcessStatus {
    /// Still running.
    Running,
    /// Exited normally.
    Completed,
    /// Stopped by a signal or the harness.
    Killed,
}

/// One incremental [`ShellExecution::read_output`] read.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ShellProcessRead {
    /// Output produced since the previous read (stderr in a marked section).
    pub delta: String,
    /// Truncation dropped unread bytes the delta cannot include.
    pub lossy: bool,
    /// Full stdout spill file, when stdout truncation occurred and a path is safe.
    pub stdout_spill_path: Option<String>,
    /// Full stderr spill file, when stderr truncation occurred and a path is safe.
    pub stderr_spill_path: Option<String>,
}

/// The one execution handle: the live process plus the foreground projection.
///
/// `result()` rejects only for infrastructure failures (a spawn that never
/// produced a process); nonzero exits, timeout kills, and abort kills resolve
/// with a descriptive result. The handle stays valid after the caller stops
/// waiting.
pub struct ShellExecution {
    pub(crate) subprocess: Arc<dsh_subprocess::SubprocessHandle>,
    pub(crate) spec: ShellExecSpec,
    pub(crate) status: std::sync::Mutex<ShellProcessStatus>,
    pub(crate) exit_code: std::sync::Mutex<Option<i32>>,
    pub(crate) signal: std::sync::Mutex<Option<String>>,
    pub(crate) sandbox: std::sync::Mutex<Option<SandboxInfo>>,
    /// The facts this process is classified against once it settles.
    pub(crate) sandbox_facts: std::sync::Mutex<Option<SandboxFacts>>,
    /// The runner-failure refusal, retained for the foreground projection.
    pub(crate) sandbox_failure: std::sync::Mutex<Option<(ConfinedSandboxMode, String)>>,
    pub(crate) timed_out: Arc<std::sync::atomic::AtomicBool>,
    pub(crate) terminated: Arc<std::sync::atomic::AtomicBool>,
    pub(crate) stdout_offset: std::sync::Mutex<u64>,
    pub(crate) stderr_offset: std::sync::Mutex<u64>,
    pub(crate) settlement: Arc<Settlement>,
}

pub(crate) struct Settlement {
    notify: tokio::sync::Notify,
    settled: std::sync::atomic::AtomicBool,
}

impl Settlement {
    pub(crate) fn new() -> Self {
        Self {
            notify: tokio::sync::Notify::new(),
            settled: std::sync::atomic::AtomicBool::new(false),
        }
    }

    pub(crate) fn is_settled(&self) -> bool {
        self.settled.load(std::sync::atomic::Ordering::Acquire)
    }

    pub(crate) fn mark(&self) {
        self.settled
            .store(true, std::sync::atomic::Ordering::Release);
        self.notify.notify_waiters();
    }
}

impl std::fmt::Debug for ShellExecution {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ShellExecution")
            .field("command", &self.spec.command)
            .field("status", &self.status())
            .finish_non_exhaustive()
    }
}

impl ShellExecution {
    /// Non-consuming offset readers over the captured streams.
    #[must_use]
    pub fn observed(&self) -> &ObservedStreams {
        &self.subprocess.observed
    }

    /// Process lifecycle state.
    #[must_use]
    pub fn status(&self) -> ShellProcessStatus {
        *self
            .status
            .lock()
            .unwrap_or_else(|error| error.into_inner())
    }

    /// Exit code once finished (`None` for a signal kill or while running).
    #[must_use]
    pub fn exit_code(&self) -> Option<i32> {
        *self
            .exit_code
            .lock()
            .unwrap_or_else(|error| error.into_inner())
    }

    /// Terminating signal name, when signal-killed.
    #[must_use]
    pub fn signal(&self) -> Option<String> {
        self.signal
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clone()
    }

    /// Sandbox facts stamped once a confined process settles.
    #[must_use]
    pub fn sandbox(&self) -> Option<SandboxInfo> {
        self.sandbox
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clone()
    }

    /// The resolved spec this execution runs under.
    #[must_use]
    pub fn spec(&self) -> &ShellExecSpec {
        &self.spec
    }

    /// Read output produced since the previous read (consuming).
    #[must_use]
    pub fn read_output(&self) -> ShellProcessRead {
        let mut stdout_offset = self
            .stdout_offset
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let mut stderr_offset = self
            .stderr_offset
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let out = self.observed().stdout.read_from(*stdout_offset);
        let err = self.observed().stderr.read_from(*stderr_offset);
        *stdout_offset = out.next_offset;
        *stderr_offset = err.next_offset;
        let separator = if !out.text.is_empty() && !out.text.ends_with('\n') {
            "\n"
        } else {
            ""
        };
        let mut delta = out.text;
        if !err.text.is_empty() {
            delta.push_str(separator);
            delta.push_str("[stderr]\n");
            delta.push_str(&err.text);
        }
        ShellProcessRead {
            delta,
            lossy: out.lossy || err.lossy,
            stdout_spill_path: out.spill_path,
            stderr_spill_path: err.spill_path,
        }
    }

    /// Terminate the managed range. Returns `false` when it had already
    /// finished; idempotent.
    pub fn kill(&self) -> bool {
        if matches!(self.status(), ShellProcessStatus::Completed) {
            return false;
        }
        self.terminated
            .store(true, std::sync::atomic::Ordering::Release);
        let killed = self.subprocess.terminate();
        if killed {
            *self
                .status
                .lock()
                .unwrap_or_else(|error| error.into_inner()) = ShellProcessStatus::Killed;
        }
        killed
    }

    /// Await settlement and stamp the exit facts. Never rejects.
    pub async fn done(&self) {
        let outcome = self.subprocess.done().await;
        if self.settlement.is_settled() {
            return;
        }
        let termination_requested = self.terminated.load(std::sync::atomic::Ordering::Acquire);
        let status = if termination_requested || outcome.signal.is_some() {
            ShellProcessStatus::Killed
        } else {
            ShellProcessStatus::Completed
        };
        *self
            .status
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = status;
        *self
            .exit_code
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = outcome.exit_code;
        *self
            .signal
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = outcome.signal;
        // Stamp the sandbox facts before the handle settles: a consumer reads
        // them from the process, and the foreground projection may turn a runner
        // failure into a coded refusal.
        self.stamp_sandbox(outcome.exit_code);
        self.settlement.mark();
    }

    /// Attribute a spawn rejection to the confinement runner.
    ///
    /// The subprocess seam contains a spawn rejection in the handle, and its
    /// message names the DISPLAY program (`bash`). A confined run whose runner
    /// executable could not be started is a sandbox problem, not a command
    /// failure — the oracle's `isRunnerSpawnFailure` — so the refusal is recoded
    /// and its detail names the runner. The caller-owned working directory is
    /// ruled out independently: an unenterable cwd is the caller's problem.
    fn attribute_runner_spawn_failure(
        &self,
        error: dsh_subprocess::SubprocessError,
    ) -> dsh_subprocess::SubprocessError {
        let facts = self
            .sandbox_facts
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        let Some(SandboxFacts::Confined {
            mode,
            runner_program,
            ..
        }) = facts
        else {
            return error;
        };
        if !self.spec.workdir.is_dir() || error.code != "SUBPROCESS_SPAWN_NOT_FOUND" {
            return error;
        }
        let detail = format!(
            "cannot start {}: the program or the working directory does not exist",
            dsh_sandbox::json_string(&runner_program)
        );
        dsh_subprocess::SubprocessError::new(
            dsh_sandbox::SANDBOX_UNAVAILABLE,
            dsh_sandbox::SandboxUnavailableError::new(mode, Some(&detail)).message,
        )
    }

    /// Classify this process's run against the facts captured at spawn time.
    fn stamp_sandbox(&self, exit_code: Option<i32>) {
        let facts = self
            .sandbox_facts
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clone();
        let Some(facts) = facts else {
            return;
        };
        let stderr = self.observed().stderr.collected().text;
        let (info, failure) = facts.classify(exit_code, &stderr);
        *self
            .sandbox
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = Some(info);
        *self
            .sandbox_failure
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = failure;
    }

    /// Foreground projection: settles when the process closes, with split
    /// collected streams and first-cause `timed_out`/`aborted` classification.
    ///
    /// # Errors
    ///
    /// Rejects for infrastructure failures (a spawn that never produced a
    /// process) and for a sandbox runner that failed before the command could
    /// run (`SANDBOX_UNAVAILABLE`).
    pub async fn result(&self) -> Result<ShellRunResult, dsh_subprocess::SubprocessError> {
        self.done().await;
        if let Some(failure) = self.subprocess.failure() {
            return Err(self.attribute_runner_spawn_failure(failure));
        }
        // A runner that failed before executing the wrapped command is a sandbox
        // problem, not a command failure: the foreground projection refuses with
        // the coded `SANDBOX_UNAVAILABLE` text instead of reporting an exit.
        if let Some((mode, detail)) = self
            .sandbox_failure
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clone()
        {
            return Err(dsh_subprocess::SubprocessError::new(
                dsh_sandbox::SANDBOX_UNAVAILABLE,
                dsh_sandbox::SandboxUnavailableError::new(mode, Some(&detail)).message,
            ));
        }
        let timed_out = self.timed_out.load(std::sync::atomic::Ordering::Acquire);
        let caller_aborted = self
            .spec
            .signal
            .as_ref()
            .is_some_and(CancellationToken::is_cancelled);
        let stdout = self.observed().stdout.collected();
        let stderr = self.observed().stderr.collected();
        Ok(ShellRunResult {
            exit_code: self.exit_code(),
            signal: self.signal(),
            timed_out,
            aborted: caller_aborted && !timed_out,
            timeout_ms: self.spec.timeout_ms,
            stdout,
            stderr,
            sandbox: self.sandbox(),
        })
    }
}
