//! Runs the GitHub CLI with a scrubbed, non-interactive environment.
//!
//! Ports `packages/experimental/forge-github/src/gh.ts`. One invocation gets a
//! deadline and per-stream output bound; the child is killed when either is
//! exceeded or the caller cancels.

use std::process::Stdio;
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncReadExt as _, AsyncWriteExt as _};
use tokio::process::Command;
use tokio_util::sync::CancellationToken;

/// Complete output of one `gh` invocation that ran to an exit code.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GhOutput {
    /// Process exit code.
    pub exit_code: i32,
    /// Standard output without its final newline.
    pub stdout: String,
    /// Standard error without its final newline.
    pub stderr: String,
}

/// Resolved executable and limits for `gh`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GhConfig {
    /// Executable name or absolute host path.
    pub gh_command: String,
    /// Deadline for one invocation.
    pub timeout_ms: u64,
    /// Most captured bytes per output stream.
    pub max_output_bytes: usize,
}

/// Why one `gh` invocation did not return an exit code.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum GhError {
    /// The executable could not start.
    #[error("gh could not start: {0}")]
    Unavailable(String),
    /// The invocation outlived the deadline and was killed.
    #[error("gh {command} timed out after {millis}ms")]
    Timeout {
        /// The first argument, after the literal `gh`.
        command: String,
        /// The configured deadline.
        millis: u64,
    },
    /// One output stream exceeded its bound and the child was killed.
    #[error("gh {command} output exceeds maxOutputBytes")]
    OutputLimit {
        /// The first argument, after the literal `gh`.
        command: String,
    },
    /// The caller withdrew the invocation.
    #[error("gh invocation cancelled")]
    Cancelled,
    /// The child could not be read or waited on.
    #[error("gh {command} failed: {message}")]
    Failed {
        /// The first argument.
        command: String,
        /// The failure diagnostic.
        message: String,
    },
}

/// Run one `gh` invocation.
///
/// The child inherits the scrubbed parent environment, so variables whose names
/// name a key, password, secret, or token never reach it, and `gh` authenticates
/// from its own credential store. Prompts, update notices, pagers, and colors
/// are disabled.
///
/// # Errors
///
/// The executable cannot start, the deadline elapses, a stream exceeds its
/// bound, the caller cancels, or the child cannot be read.
pub async fn run_gh(
    config: &GhConfig,
    args: &[String],
    input: Option<Vec<u8>>,
    cancellation: &CancellationToken,
) -> Result<GhOutput, GhError> {
    let command = args.first().cloned().unwrap_or_default();
    let mut child = Command::new(&config.gh_command);
    child
        .args(args)
        .env_clear()
        .envs(dsh_subprocess::scrubbed_parent_env())
        .env("GH_PROMPT_DISABLED", "1")
        .env("GH_NO_UPDATE_NOTIFIER", "1")
        .env("GH_PAGER", "")
        .env("NO_COLOR", "1")
        .env("CLICOLOR", "0")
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
        .map_err(|error| GhError::Unavailable(error.to_string()))?;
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
            Ok::<_, StreamFailure>(GhOutput {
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
            Err(GhError::Cancelled)
        }
        () = tokio::time::sleep(Duration::from_millis(config.timeout_ms)) => {
            task.abort();
            Err(GhError::Timeout { command, millis: config.timeout_ms })
        }
        result = &mut task => match result {
            Err(error) => Err(GhError::Failed { command, message: error.to_string() }),
            Ok(Err(StreamFailure::OutputLimit)) => Err(GhError::OutputLimit { command }),
            Ok(Err(StreamFailure::Io(message))) => Err(GhError::Failed { command, message }),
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
    let mut text = String::from_utf8_lossy(&capture).into_owned();
    if text.ends_with('\n') {
        text.pop();
        if text.ends_with('\r') {
            text.pop();
        }
    }
    Ok(text)
}
