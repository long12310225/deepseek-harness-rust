//! Local bash executor over the subprocess seam.
//!
//! Ports `packages/shell/bash-local` plus the confinement half of
//! `packages/shell/bash-sandbox`: this executor owns command defaulting,
//! deadline and first-cause classification, the model-friendly terminal
//! environment (applied by the subprocess seam), and the model-facing
//! stdout/stderr merge for background reads. A mounted
//! [`dsh_sandbox::SandboxProvider`] confines the exact `bash -c` argv under the
//! per-call policy, and the settled run reports the selected backend's
//! enforcement, denial, and runner-failure facts.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use dsh_sandbox::{
    SANDBOX_UNAVAILABLE, SandboxExecutionPolicy, SandboxProvider, SandboxUnavailableError,
};
use dsh_subprocess::{
    CaptureConfig, SubprocessError, SubprocessHandle, SubprocessOutcome, SubprocessSpawnSpec,
    settled_handle,
};
use tokio_util::sync::CancellationToken;

use crate::types::{
    Expiry, SandboxFacts, SandboxInfo, Settlement, ShellExecRequest, ShellExecSpec, ShellExecution,
    ShellProcessStatus,
};

/// The largest timer delay a shell deadline can request (`2^31 - 1` ms).
pub const MAX_TIMER_DELAY_MS: u64 = 2_147_483_647;

/// Validated executor configuration.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExecutorConfig {
    /// Default working directory for commands; `None` uses the process cwd.
    pub cwd: Option<PathBuf>,
    /// Default foreground timeout in milliseconds.
    pub timeout_ms: u64,
    /// Upper bound for per-call timeout overrides.
    pub max_timeout_ms: u64,
    /// Per-stream in-memory output cap; overflow spills to a temp file.
    pub max_output_bytes: usize,
    /// Per-stream spill-file cap.
    pub max_spill_bytes: u64,
    /// Grace period for kill escalation.
    pub grace_ms: u64,
    /// Directory receiving spill files; `None` uses the system temp directory.
    pub spill_dir: Option<PathBuf>,
}

impl Default for ExecutorConfig {
    fn default() -> Self {
        Self {
            cwd: None,
            timeout_ms: 120_000,
            max_timeout_ms: 600_000,
            max_output_bytes: 64_000,
            max_spill_bytes: 64 * 1024 * 1024,
            grace_ms: 3_000,
            spill_dir: None,
        }
    }
}

impl ExecutorConfig {
    /// Reject a stored value this executor could not run with.
    ///
    /// # Errors
    ///
    /// Returns a message naming the field that cannot be used.
    pub fn validate(&self) -> Result<(), String> {
        for (name, value) in [
            ("timeoutMs", self.timeout_ms),
            ("maxTimeoutMs", self.max_timeout_ms),
            ("maxSpillBytes", self.max_spill_bytes),
            ("graceMs", self.grace_ms),
        ] {
            if value == 0 {
                return Err(format!(
                    "bash-local: {name} must be a positive finite number"
                ));
            }
        }
        if self.max_output_bytes == 0 {
            return Err("bash-local: maxOutputBytes must be a positive finite number".to_owned());
        }
        if self.grace_ms > MAX_TIMER_DELAY_MS {
            return Err(format!(
                "bash-local: graceMs must be no greater than {MAX_TIMER_DELAY_MS}"
            ));
        }
        Ok(())
    }
}

/// Local bash executor over the subprocess seam.
///
/// The executor owns command defaulting and process mechanics; a mounted
/// [`SandboxProvider`] owns confinement. A per-call `workspace-write` or
/// `read-only` policy is wrapped through that provider before the spawn, and a
/// confined policy with no provider fails closed — the command never runs
/// unconfined.
#[derive(Clone)]
pub struct LocalBashExecutor {
    config: ExecutorConfig,
    sandbox: Option<Arc<dyn SandboxProvider>>,
}

impl std::fmt::Debug for LocalBashExecutor {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("LocalBashExecutor")
            .field("config", &self.config)
            .field("sandbox", &self.sandbox.is_some())
            .finish()
    }
}

impl LocalBashExecutor {
    /// Build an executor with validated settings.
    ///
    /// # Errors
    ///
    /// Returns the validation message for unusable settings.
    pub fn new(config: ExecutorConfig) -> Result<Self, String> {
        config.validate()?;
        Ok(Self {
            config,
            sandbox: None,
        })
    }

    /// Mount the sandbox provider that confines every confined policy.
    #[must_use]
    pub fn with_sandbox(mut self, provider: Arc<dyn SandboxProvider>) -> Self {
        self.sandbox = Some(provider);
        self
    }

    /// Whether a sandbox provider is mounted.
    #[must_use]
    pub fn has_sandbox(&self) -> bool {
        self.sandbox.is_some()
    }

    /// This executor's configuration.
    #[must_use]
    pub fn config(&self) -> &ExecutorConfig {
        &self.config
    }

    /// Apply implementation-owned defaults and caps to a request before
    /// execution.
    ///
    /// # Errors
    ///
    /// Returns a message naming an out-of-range timeout or capture budget.
    pub fn resolve(&self, request: ShellExecRequest) -> Result<ShellExecSpec, String> {
        self.config.validate()?;
        let timeout_ms = clamp_timeout(
            request.timeout_ms,
            self.config.timeout_ms,
            self.config.max_timeout_ms,
        )?;
        let stdout_max_bytes = request
            .stdout_max_bytes
            .unwrap_or(self.config.max_output_bytes);
        if stdout_max_bytes == 0 {
            return Err(
                "bash-local: request.stdoutMaxBytes must be a positive finite number".to_owned(),
            );
        }
        Ok(ShellExecSpec {
            command: request.command,
            workdir: request
                .workdir
                .or_else(|| self.config.cwd.clone())
                .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))),
            timeout_ms,
            on_expiry: request.on_expiry.unwrap_or_default(),
            stdout_max_bytes,
            signal: request.signal,
            stdin: request.stdin,
            env: request.env,
            dsh_env: request.dsh_env,
            sandbox_policy: request.sandbox_policy,
        })
    }

    /// Prepare and spawn the command under its resolved deadline.
    ///
    /// A spawn that never produced a process still returns a handle: it settles
    /// `killed` with the provider note on stderr while [`ShellExecution::result`]
    /// carries the coded failure.
    ///
    /// # Errors
    ///
    /// Returns an invalid-argv failure; every other spawn problem is contained
    /// in the returned handle.
    pub async fn execute(&self, spec: ShellExecSpec) -> Result<ShellExecution, SubprocessError> {
        let timed_out = Arc::new(AtomicBool::new(false));
        let terminated = Arc::new(AtomicBool::new(false));
        if spec
            .signal
            .as_ref()
            .is_some_and(CancellationToken::is_cancelled)
        {
            // A pre-cancelled call never reaches the spawn; the settled handle
            // reports the kill on the same path as an aborted process.
            let handle = settled_handle(SubprocessOutcome::default(), None, None);
            terminated.store(true, Ordering::Release);
            return Ok(self.wrap(Arc::new(handle), spec, timed_out, terminated, None));
        }
        let spawn_token = CancellationToken::new();
        arm_deadline(&spec, &spawn_token, &timed_out);
        bridge_caller_signal(&spec, &spawn_token);

        let spill_dir = self
            .config
            .spill_dir
            .clone()
            .or_else(|| Some(std::env::temp_dir()));
        let (stdout, stderr) = spec.capture(
            self.config.max_output_bytes,
            self.config.max_spill_bytes,
            spill_dir,
        );
        let (program, args) = dsh_subprocess::bash_invocation(&spec.command);
        let mut argv = vec![program];
        argv.extend(args);
        let (argv, facts) = self.confine(spec.sandbox_policy.as_ref(), argv)?;
        let mut spawn_spec = SubprocessSpawnSpec::new(argv, spec.workdir.clone());
        spawn_spec.stdin = spec.stdin.clone();
        spawn_spec.env = spec.env.clone();
        spawn_spec.dsh_env = spec.dsh_env.clone();
        spawn_spec.stdout = stdout;
        spawn_spec.stderr = stderr;
        spawn_spec.grace_ms = self.config.grace_ms;
        // A launcher standing in for `bash` still reports the command the model
        // asked for.
        spawn_spec.display_program = Some("bash".to_owned());
        let handle = Arc::new(dsh_subprocess::spawn(spawn_spec)?);
        // The deadline and the caller's signal both terminate through the same
        // bridge, matching the seam's "kills when the signal fires" contract.
        if !spawn_token.is_cancelled() {
            let bridge = spawn_token.clone();
            let process = handle.clone();
            let terminated = terminated.clone();
            tokio::spawn(async move {
                bridge.cancelled().await;
                terminated.store(true, Ordering::Release);
                process.terminate();
            });
        } else {
            terminated.store(true, Ordering::Release);
            handle.terminate();
        }
        Ok(self.wrap(handle, spec, timed_out, terminated, facts))
    }

    /// Resolve the argv this execution spawns and the facts it is classified
    /// against.
    ///
    /// `danger-full-access` runs the caller's argv unwrapped and reports its
    /// mode with no enforcement fact. Every confined mode is wrapped through the
    /// mounted [`SandboxProvider`]; without one the call fails closed with the
    /// oracle's `SANDBOX_UNAVAILABLE` text, and a provider refusal keeps its own
    /// coded message (a missing/invalid writable root, or no usable backend).
    fn confine(
        &self,
        policy: Option<&SandboxExecutionPolicy>,
        argv: Vec<String>,
    ) -> Result<(Vec<String>, Option<SandboxFacts>), SubprocessError> {
        let Some(policy) = policy else {
            return Ok((argv, None));
        };
        let Some(mode) = policy.mode.confined() else {
            return Ok((argv, Some(SandboxFacts::Unconfined { mode: policy.mode })));
        };
        let Some(provider) = &self.sandbox else {
            return Err(SubprocessError::new(
                SANDBOX_UNAVAILABLE,
                SandboxUnavailableError::new(mode, None).message,
            ));
        };
        let confined_policy = policy.confined().expect("a confined mode has a policy");
        let confined = provider
            .confine(&argv, &confined_policy)
            .map_err(|error| SubprocessError::new(error.code(), error.message().to_owned()))?;
        let facts = SandboxFacts::Confined {
            mode,
            enforcement: confined.enforcement,
            denial_signatures: confined.denial_signatures,
            runner_failure_rules: confined.runner_failure_rules,
            // The program that establishes confinement is the first wrapped
            // element; a spawn rejection naming it is a sandbox problem.
            runner_program: confined
                .argv
                .first()
                .cloned()
                .unwrap_or_else(|| "sandbox".to_owned()),
        };
        Ok((confined.argv, Some(facts)))
    }

    fn wrap(
        &self,
        subprocess: Arc<SubprocessHandle>,
        spec: ShellExecSpec,
        timed_out: Arc<AtomicBool>,
        terminated: Arc<AtomicBool>,
        facts: Option<SandboxFacts>,
    ) -> ShellExecution {
        ShellExecution {
            subprocess,
            spec,
            status: Mutex::new(ShellProcessStatus::Running),
            exit_code: Mutex::new(None),
            signal: Mutex::new(None),
            sandbox: Mutex::new(None::<SandboxInfo>),
            sandbox_facts: Mutex::new(facts),
            sandbox_failure: Mutex::new(None),
            timed_out,
            terminated,
            stdout_offset: Mutex::new(0),
            stderr_offset: Mutex::new(0),
            settlement: Arc::new(Settlement::new()),
        }
    }
}

fn clamp_timeout(requested: Option<u64>, default: u64, max: u64) -> Result<u64, String> {
    match requested {
        None => Ok(default.min(max)),
        Some(0) => {
            Err("bash-local: request.timeoutMs must be a positive finite number, got 0".to_owned())
        }
        Some(value) => Ok(value.min(max)),
    }
}

fn arm_deadline(
    spec: &ShellExecSpec,
    spawn_token: &CancellationToken,
    timed_out: &Arc<AtomicBool>,
) {
    if spec.on_expiry != Expiry::Kill {
        return;
    }
    let token = spawn_token.clone();
    let flag = timed_out.clone();
    let timeout_ms = spec.timeout_ms.min(MAX_TIMER_DELAY_MS);
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(timeout_ms)).await;
        if !token.is_cancelled() {
            // First cause wins: the timeout marks the result before it cancels.
            flag.store(true, Ordering::Release);
            token.cancel();
        }
    });
}

fn bridge_caller_signal(spec: &ShellExecSpec, spawn_token: &CancellationToken) {
    let Some(caller) = spec.signal.clone() else {
        return;
    };
    if caller.is_cancelled() {
        spawn_token.cancel();
        return;
    }
    let token = spawn_token.clone();
    tokio::spawn(async move {
        caller.cancelled().await;
        token.cancel();
    });
}

/// Build a settled execution with no process, used for preparation timeouts.
#[must_use]
pub fn settled_execution(
    spec: ShellExecSpec,
    outcome: SubprocessOutcome,
    timed_out: bool,
) -> ShellExecution {
    let handle = settled_handle(outcome, None, None);
    ShellExecution {
        subprocess: Arc::new(handle),
        spec,
        status: Mutex::new(ShellProcessStatus::Killed),
        exit_code: Mutex::new(None),
        signal: Mutex::new(None),
        sandbox: Mutex::new(None),
        sandbox_facts: Mutex::new(None),
        sandbox_failure: Mutex::new(None),
        timed_out: Arc::new(AtomicBool::new(timed_out)),
        terminated: Arc::new(AtomicBool::new(true)),
        stdout_offset: Mutex::new(0),
        stderr_offset: Mutex::new(0),
        settlement: Arc::new({
            let settlement = Settlement::new();
            settlement.mark();
            settlement
        }),
    }
}

/// A capture budget shaped the way the executor requests it.
#[must_use]
pub fn capture_config(
    max_bytes: usize,
    max_spill_bytes: u64,
    spill_dir: Option<PathBuf>,
) -> CaptureConfig {
    CaptureConfig::new(max_bytes, max_spill_bytes, spill_dir)
}

#[cfg(test)]
mod tests {
    use super::*;
    use dsh_sandbox::ConfinedSandboxMode;

    #[test]
    fn validates_positive_numbers_and_the_grace_bound() {
        assert!(ExecutorConfig::default().validate().is_ok());
        let field_checks = [
            (
                ExecutorConfig {
                    timeout_ms: 0,
                    ..ExecutorConfig::default()
                },
                "timeoutMs",
            ),
            (
                ExecutorConfig {
                    max_timeout_ms: 0,
                    ..ExecutorConfig::default()
                },
                "maxTimeoutMs",
            ),
            (
                ExecutorConfig {
                    max_output_bytes: 0,
                    ..ExecutorConfig::default()
                },
                "maxOutputBytes",
            ),
            (
                ExecutorConfig {
                    max_spill_bytes: 0,
                    ..ExecutorConfig::default()
                },
                "maxSpillBytes",
            ),
            (
                ExecutorConfig {
                    grace_ms: MAX_TIMER_DELAY_MS + 1,
                    ..ExecutorConfig::default()
                },
                "graceMs must be no greater than",
            ),
        ];
        for (config, expected) in field_checks {
            assert!(config.validate().unwrap_err().contains(expected));
        }
    }

    #[test]
    fn resolve_defaults_and_caps() {
        let executor = LocalBashExecutor::new(ExecutorConfig {
            cwd: Some(PathBuf::from("/workspace")),
            timeout_ms: 1_000,
            max_timeout_ms: 2_000,
            ..ExecutorConfig::default()
        })
        .expect("config");
        let spec = executor
            .resolve(ShellExecRequest {
                command: "true".to_owned(),
                ..ShellExecRequest::default()
            })
            .expect("resolve");
        assert_eq!(spec.workdir, PathBuf::from("/workspace"));
        assert_eq!(spec.timeout_ms, 1_000);
        assert_eq!(spec.on_expiry, Expiry::Kill);
        assert_eq!(spec.stdout_max_bytes, 64_000);

        let spec = executor
            .resolve(ShellExecRequest {
                command: "true".to_owned(),
                timeout_ms: Some(99_999),
                ..ShellExecRequest::default()
            })
            .expect("resolve");
        assert_eq!(spec.timeout_ms, 2_000);

        let error = executor
            .resolve(ShellExecRequest {
                command: "true".to_owned(),
                timeout_ms: Some(0),
                ..ShellExecRequest::default()
            })
            .expect_err("invalid timeout");
        assert!(error.contains("request.timeoutMs"));
    }

    #[test]
    fn resolve_omits_absent_optional_fields() {
        let executor = LocalBashExecutor::new(ExecutorConfig {
            cwd: Some(PathBuf::from("/stub")),
            ..ExecutorConfig::default()
        })
        .expect("config");
        let spec = executor
            .resolve(ShellExecRequest {
                command: "true".to_owned(),
                ..ShellExecRequest::default()
            })
            .expect("resolve");
        assert!(spec.stdin.is_none());
        assert!(spec.env.is_none());
        assert!(spec.dsh_env.is_none());
        assert!(spec.signal.is_none());
        assert!(spec.sandbox_policy.is_none());
    }

    /// A provider whose wrap and failures the test decides.
    struct FakeSandbox {
        prefix: Vec<String>,
        enforcement: dsh_sandbox::SandboxEnforcement,
        denial_signatures: Vec<String>,
        rules: Vec<dsh_sandbox::RunnerFailureRule>,
        failure: Option<FakeFailure>,
        calls: Arc<std::sync::atomic::AtomicUsize>,
    }

    #[derive(Clone, Copy)]
    enum FakeFailure {
        Unavailable,
        InvalidRoot,
    }

    impl FakeSandbox {
        fn wrapping() -> Self {
            Self {
                prefix: vec!["bwrap".to_owned()],
                enforcement: dsh_sandbox::SandboxEnforcement::Full,
                denial_signatures: vec!["read-only file system".to_owned()],
                rules: vec![dsh_sandbox::RunnerFailureRule::new(vec![
                    "bwrap: ".to_owned(),
                ])],
                failure: None,
                calls: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            }
        }

        fn failing(failure: FakeFailure) -> Self {
            Self {
                failure: Some(failure),
                ..Self::wrapping()
            }
        }

        fn calls(&self) -> usize {
            self.calls.load(std::sync::atomic::Ordering::SeqCst)
        }
    }

    impl SandboxProvider for FakeSandbox {
        fn confine(
            &self,
            argv: &[String],
            policy: &dsh_sandbox::SandboxPolicy,
        ) -> Result<dsh_sandbox::ConfinedArgv, dsh_sandbox::SandboxError> {
            self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            match self.failure {
                None => {
                    let mut wrapped = self.prefix.clone();
                    wrapped.push("--".to_owned());
                    wrapped.extend(argv.iter().cloned());
                    Ok(dsh_sandbox::ConfinedArgv {
                        argv: wrapped,
                        enforcement: self.enforcement,
                        denial_signatures: self.denial_signatures.clone(),
                        runner_failure_rules: self.rules.clone(),
                    })
                }
                Some(FakeFailure::Unavailable) => Err(dsh_sandbox::SandboxError::Unavailable(
                    SandboxUnavailableError::new(policy.mode, None),
                )),
                Some(FakeFailure::InvalidRoot) => {
                    Err(dsh_sandbox::SandboxError::InvalidRoot(
                        dsh_sandbox::SandboxInvalidRootError {
                            code: dsh_sandbox::SANDBOX_INVALID_ROOT,
                            message: "Invalid additional writable directory \"/x\": expected an existing directory"
                                .to_owned(),
                        },
                    ))
                }
            }
        }
    }

    impl std::fmt::Debug for FakeSandbox {
        fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            formatter
                .debug_struct("FakeSandbox")
                .finish_non_exhaustive()
        }
    }

    fn executor_with(provider: Option<Arc<FakeSandbox>>) -> LocalBashExecutor {
        let executor = LocalBashExecutor::new(ExecutorConfig::default()).expect("config");
        match provider {
            Some(provider) => executor.with_sandbox(provider),
            None => executor,
        }
    }

    fn policy(mode: dsh_sandbox::SandboxMode) -> SandboxExecutionPolicy {
        SandboxExecutionPolicy::new(mode, "/ws")
    }

    #[test]
    fn no_policy_means_no_sandbox_facts() {
        let provider = Arc::new(FakeSandbox::wrapping());
        let executor = executor_with(Some(Arc::clone(&provider)));
        let (argv, facts) = executor
            .confine(None, vec!["bash".to_owned()])
            .expect("confine");
        assert_eq!(argv, vec!["bash".to_owned()]);
        assert!(facts.is_none());
        assert_eq!(provider.calls(), 0);
    }

    #[test]
    fn danger_full_access_runs_unwrapped_and_reports_its_mode() {
        let provider = Arc::new(FakeSandbox::wrapping());
        let executor = executor_with(Some(Arc::clone(&provider)));
        let (argv, facts) = executor
            .confine(
                Some(&policy(dsh_sandbox::SandboxMode::DangerFullAccess)),
                vec!["bash".to_owned()],
            )
            .expect("confine");
        assert_eq!(argv, vec!["bash".to_owned()]);
        // The provider is never consulted under full access.
        assert_eq!(provider.calls(), 0);
        let (info, failure) = facts.expect("facts").classify(Some(0), "");
        assert_eq!(
            info,
            SandboxInfo {
                mode: "danger-full-access".to_owned(),
                denied: false,
                enforcement: None,
                runner_failed: None,
            }
        );
        assert!(failure.is_none());
    }

    #[test]
    fn a_confined_policy_is_wrapped_and_carries_its_facts() {
        let provider = Arc::new(FakeSandbox::wrapping());
        let executor = executor_with(Some(Arc::clone(&provider)));
        let (argv, facts) = executor
            .confine(
                Some(&policy(dsh_sandbox::SandboxMode::ReadOnly)),
                vec!["bash".to_owned(), "-c".to_owned(), "true".to_owned()],
            )
            .expect("confine");
        assert_eq!(argv, vec!["bwrap", "--", "bash", "-c", "true"]);
        assert_eq!(provider.calls(), 1);
        let facts = facts.expect("facts");
        let (info, failure) = facts.classify(Some(1), "sh: /x: Read-only file system\n");
        assert_eq!(
            info,
            SandboxInfo {
                mode: "read-only".to_owned(),
                denied: true,
                enforcement: Some("full".to_owned()),
                runner_failed: None,
            }
        );
        assert!(failure.is_none());
    }

    #[test]
    fn a_confined_policy_without_a_provider_fails_closed() {
        let executor = executor_with(None);
        let error = executor
            .confine(
                Some(&policy(dsh_sandbox::SandboxMode::WorkspaceWrite)),
                vec!["bash".to_owned()],
            )
            .expect_err("no provider");
        assert_eq!(error.code, SANDBOX_UNAVAILABLE);
        assert_eq!(
            error.message,
            SandboxUnavailableError::new(ConfinedSandboxMode::WorkspaceWrite, None).message
        );
    }

    #[test]
    fn a_provider_refusal_keeps_its_code() {
        for (failure, code) in [
            (FakeFailure::Unavailable, SANDBOX_UNAVAILABLE),
            (FakeFailure::InvalidRoot, dsh_sandbox::SANDBOX_INVALID_ROOT),
        ] {
            let executor = executor_with(Some(Arc::new(FakeSandbox::failing(failure))));
            let error = executor
                .confine(
                    Some(&policy(dsh_sandbox::SandboxMode::WorkspaceWrite)),
                    vec!["bash".to_owned()],
                )
                .expect_err("refused");
            assert_eq!(error.code, code);
            if code == SANDBOX_UNAVAILABLE {
                assert!(error.message.contains("no sandbox backend is usable"));
            } else {
                assert!(
                    error
                        .message
                        .starts_with("Invalid additional writable directory")
                );
            }
        }
    }

    #[test]
    fn a_runner_failure_outranks_a_denial_and_carries_its_detail() {
        let facts = SandboxFacts::Confined {
            mode: ConfinedSandboxMode::ReadOnly,
            enforcement: dsh_sandbox::SandboxEnforcement::Full,
            denial_signatures: vec!["permission denied".to_owned()],
            runner_failure_rules: vec![dsh_sandbox::RunnerFailureRule::new(vec![
                "fake-runner: ".to_owned(),
            ])],
            runner_program: "fake-runner".to_owned(),
        };
        // Both a denial signature and a fatal runner line are present: the
        // command never ran, so this is a runner failure.
        let (info, failure) = facts.classify(
            Some(125),
            "Permission denied\nfake-runner: cannot open rule path: /x\n",
        );
        assert!(!info.denied);
        assert_eq!(info.runner_failed, Some(true));
        assert_eq!(
            failure,
            Some((
                ConfinedSandboxMode::ReadOnly,
                "fake-runner: cannot open rule path: /x".to_owned()
            ))
        );
    }

    #[test]
    fn a_signal_death_is_not_a_denial() {
        let facts = SandboxFacts::Confined {
            mode: ConfinedSandboxMode::WorkspaceWrite,
            enforcement: dsh_sandbox::SandboxEnforcement::Full,
            denial_signatures: vec!["permission denied".to_owned()],
            runner_failure_rules: Vec::new(),
            runner_program: "bwrap".to_owned(),
        };
        let (info, failure) = facts.classify(None, "Permission denied\n");
        assert!(!info.denied);
        assert!(failure.is_none());
    }
}
