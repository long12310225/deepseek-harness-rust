//! Cancellable Git commands under the calling Session's file policy, whose
//! stdout is collected within a bound.
//!
//! Ports `packages/experimental/worktree/src/process.ts`. The oracle streams
//! `git worktree list` and `git status` fields; this port collects them under a
//! generous bound because `dsh-subprocess` exposes offset readers rather than a
//! per-field stream. A listing larger than that bound reports
//! `WORKTREE_OUTPUT_TOO_LARGE` instead of silently truncating.

use crate::config::WorktreeConfig;
use crate::error::WorktreeError;
use dsh_sandbox::{SandboxExecutionPolicy, SandboxProvider};
use dsh_subprocess::{CaptureConfig, SubprocessSpawnSpec};
use std::collections::BTreeMap;
use std::path::Path;
use std::time::Duration;
use tokio_util::sync::CancellationToken;

/// Bound for a streamed listing's stdout (the oracle leaves stdout unbounded
/// but bounds stderr and termination).
const STREAMED_STDOUT_BYTES: usize = 64 * 1024 * 1024;

/// Inherited repository, attribute-tree, command-line configuration, and
/// replacement-ref selectors a Git child must not observe.
const GIT_ENV: [&str; 16] = [
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_COMMON_DIR",
    "GIT_INDEX_FILE",
    "GIT_OBJECT_DIRECTORY",
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_CONFIG",
    "GIT_CONFIG_PARAMETERS",
    "GIT_CONFIG_COUNT",
    "GIT_CEILING_DIRECTORIES",
    "GIT_PREFIX",
    "GIT_SHALLOW_FILE",
    "GIT_GRAFT_FILE",
    "GIT_REPLACE_REF_BASE",
    "GIT_ATTR_SOURCE",
    "GIT_NAMESPACE",
];

/// Complete bounded stdout and the exit code of one command.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommandOutput {
    /// Captured stdout.
    pub stdout: String,
    /// Exit code that was allowed.
    pub exit_code: i32,
}

/// One Git invocation: configuration, confinement, and cancellation.
pub(crate) struct CommandRunner<'a> {
    config: &'a WorktreeConfig,
    sandbox: Option<&'a dyn SandboxProvider>,
    policy: SandboxExecutionPolicy,
    signal: Option<&'a CancellationToken>,
}

impl<'a> CommandRunner<'a> {
    pub(crate) fn new(
        config: &'a WorktreeConfig,
        sandbox: Option<&'a dyn SandboxProvider>,
        policy: SandboxExecutionPolicy,
        signal: Option<&'a CancellationToken>,
    ) -> Self {
        Self {
            config,
            sandbox,
            policy,
            signal,
        }
    }

    /// The configured Git executable with hooks and the filesystem monitor
    /// disabled, followed by `args`.
    pub(crate) fn git_argv(&self, args: &[String]) -> Vec<String> {
        let mut argv = vec![
            self.config.git_command.clone(),
            "-c".to_owned(),
            "core.hooksPath=/dev/null".to_owned(),
            "-c".to_owned(),
            "core.fsmonitor=false".to_owned(),
        ];
        argv.extend(args.iter().cloned());
        argv
    }

    /// Run one command and collect its bounded stdout.
    pub(crate) async fn run(
        &self,
        cwd: &Path,
        args: &[String],
        allowed_exit_codes: &[i32],
        env: &BTreeMap<String, String>,
    ) -> Result<CommandOutput, WorktreeError> {
        let (outcome, stdout, stderr) = self
            .execute(cwd, self.git_argv(args), self.config.max_output_bytes, env)
            .await?;
        if stdout.truncated {
            return Err(WorktreeError::OutputTooLarge(
                "worktree command output exceeds maxOutputBytes".to_owned(),
            ));
        }
        let exit_code = classify_exit(&outcome, &stderr.text, allowed_exit_codes)?;
        Ok(CommandOutput {
            stdout: stdout.text,
            exit_code,
        })
    }

    /// Run one command and pass each NUL-terminated stdout field to
    /// `on_field`; false ends the iteration. Returns true when a handler ended
    /// it, false when the command exited successfully first.
    pub(crate) async fn scan(
        &self,
        cwd: &Path,
        args: &[String],
        mut on_field: impl FnMut(&str) -> bool,
    ) -> Result<bool, WorktreeError> {
        let env = BTreeMap::new();
        let (outcome, stdout, stderr) = self
            .execute(cwd, self.git_argv(args), STREAMED_STDOUT_BYTES, &env)
            .await?;
        if stdout.truncated {
            return Err(WorktreeError::OutputTooLarge(
                "worktree command output exceeds maxOutputBytes".to_owned(),
            ));
        }
        let mut stopped = false;
        let mut fields: Vec<&str> = stdout.text.split('\0').collect();
        // An unterminated remainder is ignored, so an empty output has no
        // fields and an entry-terminating empty field stays.
        if fields.last() == Some(&"") {
            fields.pop();
        }
        for field in fields {
            if !on_field(field) {
                stopped = true;
                break;
            }
        }
        if stopped {
            return Ok(true);
        }
        classify_exit(&outcome, &stderr.text, &[0])?;
        Ok(false)
    }

    async fn execute(
        &self,
        cwd: &Path,
        argv: Vec<String>,
        stdout_bytes: usize,
        env: &BTreeMap<String, String>,
    ) -> Result<
        (
            dsh_subprocess::SubprocessOutcome,
            dsh_subprocess::CollectedOutput,
            dsh_subprocess::CollectedOutput,
        ),
        WorktreeError,
    > {
        let argv = self.confine(argv)?;
        let mut spec = SubprocessSpawnSpec::new(argv, cwd.to_path_buf());
        spec.stdout = CaptureConfig::new(stdout_bytes, 0, None);
        spec.stderr = CaptureConfig::new(self.config.max_output_bytes, 0, None);
        spec.grace_ms = self.config.grace_ms;
        spec.unset_env = GIT_ENV.iter().map(|name| (*name).to_owned()).collect();
        let mut environment = BTreeMap::from([
            ("GIT_TERMINAL_PROMPT".to_owned(), "0".to_owned()),
            ("GIT_LFS_SKIP_SMUDGE".to_owned(), "1".to_owned()),
            ("GIT_NO_LAZY_FETCH".to_owned(), "1".to_owned()),
        ]);
        environment.extend(env.iter().map(|(key, value)| (key.clone(), value.clone())));
        spec.env = Some(environment);
        let handle = dsh_subprocess::spawn(spec).map_err(|error| {
            WorktreeError::CommandFailed(format!("worktree command failed: {}", error.message))
        })?;
        let deadline = Duration::from_millis(self.config.timeout_ms);
        let outcome = tokio::select! {
            biased;
            () = wait_cancel(self.signal) => {
                handle.terminate();
                handle.wait_for_exit().await;
                return Err(WorktreeError::Cancelled);
            }
            outcome = tokio::time::timeout(deadline, async {
                let outcome = handle.done().await;
                handle.wait_for_exit().await;
                outcome
            }) => {
                match outcome {
                    Ok(outcome) => outcome,
                    Err(_) => {
                        handle.terminate();
                        handle.wait_for_exit().await;
                        return Err(WorktreeError::Timeout(format!(
                            "worktree command exceeded {}ms; inspect the repository before retrying",
                            self.config.timeout_ms,
                        )));
                    }
                }
            }
        };
        if let Some(failure) = handle.failure() {
            return Err(WorktreeError::CommandFailed(format!(
                "worktree command failed: {}",
                failure.message
            )));
        }
        Ok((
            outcome,
            handle.observed.stdout.collected(),
            handle.observed.stderr.collected(),
        ))
    }

    fn confine(&self, argv: Vec<String>) -> Result<Vec<String>, WorktreeError> {
        let Some(policy) = self.policy.confined() else {
            return Ok(argv);
        };
        let Some(provider) = self.sandbox else {
            return Err(WorktreeError::Foreign {
                code: "SANDBOX_UNAVAILABLE".to_owned(),
                message: "worktree: a confined command needs the host sandbox provider".to_owned(),
            });
        };
        provider
            .confine(&argv, &policy)
            .map(|confined| confined.argv)
            .map_err(|error| WorktreeError::Foreign {
                code: error.code().to_owned(),
                message: error.message().to_owned(),
            })
    }
}

fn classify_exit(
    outcome: &dsh_subprocess::SubprocessOutcome,
    stderr: &str,
    allowed_exit_codes: &[i32],
) -> Result<i32, WorktreeError> {
    if let Some(code) = outcome.exit_code
        && allowed_exit_codes.contains(&code)
    {
        return Ok(code);
    }
    let described = outcome
        .signal
        .clone()
        .or_else(|| outcome.exit_code.map(|code| code.to_string()))
        .unwrap_or_else(|| "null".to_owned());
    Err(WorktreeError::CommandFailed(format!(
        "worktree command failed ({described}): {}",
        stderr.trim()
    )))
}

async fn wait_cancel(signal: Option<&CancellationToken>) {
    match signal {
        Some(token) => token.cancelled().await,
        None => std::future::pending::<()>().await,
    }
}
