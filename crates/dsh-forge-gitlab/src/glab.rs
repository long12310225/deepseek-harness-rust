//! Runs the GitLab CLI with a scrubbed, non-interactive environment that cannot
//! redirect it to another host.
//!
//! Ports `packages/experimental/forge-gitlab/src/glab.ts`.

use std::process::Stdio;
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncReadExt as _, AsyncWriteExt as _};
use tokio::process::Command;
use tokio_util::sync::CancellationToken;

/// Variables that make `glab` choose another host, repository, remote, or
/// credentials; sensitive names are already absent from the scrubbed parent.
pub const REDIRECTING: [&str; 15] = [
    "GITLAB_HOST",
    "GITLAB_URI",
    "GL_HOST",
    "GITLAB_API_HOST",
    "GITLAB_REPO",
    "GITLAB_GROUP",
    "GITLAB_HEAD_REPO",
    "GLAB_REMOTE_ALIAS",
    "GIT_REMOTE_URL_VAR",
    "GIT_REMOTE_ALIAS",
    "REMOTE_ALIAS",
    "REMOTE_NICKNAME",
    "GIT_REMOTE_NICKNAME",
    "GLAB_ENABLE_CI_AUTOLOGIN",
    "GITLAB_CI",
];

/// Runs `glab` with literal arguments; rejects when it cannot run to an exit code.
#[async_trait::async_trait]
pub trait GlabRunner: Send + Sync {
    /// Run one invocation.
    ///
    /// # Errors
    ///
    /// The executable cannot start, the deadline elapses, a stream exceeds its
    /// bound, or the caller cancels.
    async fn run(
        &self,
        args: &[String],
        input: Option<Vec<u8>>,
        cancellation: &CancellationToken,
    ) -> Result<GlabOutput, GlabError>;
}

/// A `GlabRunner` over the resolved executable.
#[derive(Clone, Debug)]
pub struct CliGlab {
    /// Executable and limits.
    pub config: GlabConfig,
}

impl CliGlab {
    /// Build the runner from one configuration.
    #[must_use]
    pub fn new(config: GlabConfig) -> Self {
        Self { config }
    }
}

#[async_trait::async_trait]
impl GlabRunner for CliGlab {
    async fn run(
        &self,
        args: &[String],
        input: Option<Vec<u8>>,
        cancellation: &CancellationToken,
    ) -> Result<GlabOutput, GlabError> {
        run_glab(&self.config, args, input, cancellation).await
    }
}

/// Complete output of one `glab` invocation that ran to an exit code.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GlabOutput {
    /// Process exit code.
    pub exit_code: i32,
    /// Standard output, final newline included.
    pub stdout: String,
    /// Standard error.
    pub stderr: String,
}

/// Resolved executable and limits for `glab`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GlabConfig {
    /// Executable name or absolute host path.
    pub glab_command: String,
    /// Deadline for one invocation.
    pub timeout_ms: u64,
    /// Most captured bytes per output stream.
    pub max_output_bytes: usize,
}

/// Why one `glab` invocation did not return an exit code.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum GlabError {
    /// The executable could not start.
    #[error("glab could not start: {0}")]
    Unavailable(String),
    /// The invocation outlived the deadline and was killed.
    #[error("glab {command} timed out after {millis}ms")]
    Timeout {
        /// The first argument, after the literal `glab`.
        command: String,
        /// The configured deadline.
        millis: u64,
    },
    /// One output stream exceeded its bound and the child was killed.
    #[error("glab {command} output exceeds maxOutputBytes")]
    OutputLimit {
        /// The first argument.
        command: String,
    },
    /// The caller withdrew the invocation.
    #[error("glab invocation cancelled")]
    Cancelled,
    /// The child could not be read or waited on.
    #[error("glab {command} failed: {message}")]
    Failed {
        /// The first argument.
        command: String,
        /// The failure diagnostic.
        message: String,
    },
}

/// Run one `glab` invocation.
///
/// The child inherits the scrubbed parent environment without the redirecting
/// names, runs in the OS temporary directory, and disables prompts, update
/// checks, telemetry, pagers, and colors. A final newline is kept because a raw
/// file read prints content.
///
/// # Errors
///
/// The executable cannot start, the deadline elapses, a stream exceeds its
/// bound, the caller cancels, or the child cannot be read.
pub async fn run_glab(
    config: &GlabConfig,
    args: &[String],
    input: Option<Vec<u8>>,
    cancellation: &CancellationToken,
) -> Result<GlabOutput, GlabError> {
    let command = args.first().cloned().unwrap_or_default();
    let mut child = Command::new(&config.glab_command);
    child
        .args(args)
        .env_clear()
        .envs(
            dsh_subprocess::scrubbed_parent_env()
                .into_iter()
                .filter(|(name, _)| !REDIRECTING.contains(&name.as_str())),
        )
        .env("GLAB_NO_PROMPT", "1")
        .env("GLAB_CHECK_UPDATE", "false")
        .env("GLAB_SEND_TELEMETRY", "false")
        .env("GLAB_PAGER", "cat")
        .env("NO_COLOR", "1")
        .env("GLAB_COLOR", "never")
        .current_dir(std::env::temp_dir())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .stdin(if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .kill_on_drop(true);
    let mut spawned = child
        .spawn()
        .map_err(|error| GlabError::Unavailable(error.to_string()))?;
    let max = config.max_output_bytes;
    let mut task = tokio::spawn(async move {
        let mut stdout = spawned.stdout.take();
        let mut stderr = spawned.stderr.take();
        let mut stdin = spawned.stdin.take();
        let reading = async {
            if let (Some(mut stdin), Some(input)) = (stdin.take(), input) {
                stdin.write_all(&input).await?;
                stdin.shutdown().await?;
            }
            let stdout = read_stream(stdout.take().expect("stdout"), max);
            let stderr = read_stream(stderr.take().expect("stderr"), max);
            let waited = async { spawned.wait().await.map_err(StreamFailure::from) };
            let (status, stdout, stderr) = tokio::try_join!(waited, stdout, stderr)?;
            Ok::<_, StreamFailure>(GlabOutput {
                exit_code: status.code().unwrap_or(-1),
                stdout,
                stderr,
            })
        };
        reading.await
    });
    tokio::select! {
        biased;
        () = cancellation.cancelled() => {
            task.abort();
            Err(GlabError::Cancelled)
        }
        () = tokio::time::sleep(Duration::from_millis(config.timeout_ms)) => {
            task.abort();
            Err(GlabError::Timeout { command, millis: config.timeout_ms })
        }
        result = &mut task => match result {
            Err(error) => Err(GlabError::Failed { command, message: error.to_string() }),
            Ok(Err(StreamFailure::OutputLimit)) => Err(GlabError::OutputLimit { command }),
            Ok(Err(StreamFailure::Io(message))) => Err(GlabError::Failed { command, message }),
            Ok(Ok(output)) => Ok(output),
        },
    }
}

enum StreamFailure {
    OutputLimit,
    Io(String),
}

impl From<std::io::Error> for StreamFailure {
    fn from(error: std::io::Error) -> Self {
        Self::Io(error.to_string())
    }
}

async fn read_stream<R>(reader: R, max: usize) -> Result<String, StreamFailure>
where
    R: AsyncRead + Unpin,
{
    let mut reader = reader;
    let mut capture = Vec::new();
    let mut buffer = vec![0_u8; 16 * 1024];
    loop {
        let read = reader.read(&mut buffer).await?;
        if read == 0 {
            break;
        }
        if capture.len() + read > max {
            return Err(StreamFailure::OutputLimit);
        }
        capture.extend_from_slice(&buffer[..read]);
    }
    Ok(String::from_utf8_lossy(&capture).into_owned())
}
