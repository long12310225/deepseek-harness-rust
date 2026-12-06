//! The managed recognition-process lifecycle.
//!
//! Ports the process half of `recognizer.ts`: spawn the private worker with a
//! token, wait for its bounded readiness frame, keep its diagnostics bounded,
//! and terminate it within a grace period.

use std::ffi::OsString;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::io::{AsyncReadExt as _, BufReader};
use tokio::process::{Child, Command};
use tokio_util::sync::CancellationToken;

use crate::transport::{ReadinessError, read_ready};

/// One worker launch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkerCommand {
    /// Executable that hosts the recognizer.
    pub program: PathBuf,
    /// Executable arguments.
    pub args: Vec<OsString>,
    /// Child working directory.
    pub cwd: PathBuf,
    /// Bearer token the worker expects on transcripts.
    pub token: String,
    /// Longest accepted readiness frame.
    pub readiness_limit: usize,
    /// Longest retained stderr diagnostic text.
    pub max_log_bytes: usize,
    /// Deadline for readiness.
    pub prepare_timeout: Duration,
    /// Termination grace before a kill.
    pub grace: Duration,
}

/// Why a worker did not start.
#[derive(Debug, thiserror::Error)]
pub enum WorkerStartError {
    /// The executable could not be spawned.
    #[error("cannot start the speech worker: {0}")]
    Spawn(std::io::Error),
    /// Readiness was malformed, oversized, or the process exited.
    #[error("{0}")]
    Readiness(#[from] ReadinessError),
    /// Readiness did not arrive before the deadline.
    #[error("SPEECH_PREPARE_TIMEOUT after {0}ms")]
    Timeout(u64),
}

/// One ready worker process.
pub struct WorkerProcess {
    child: Child,
    port: u16,
    token: String,
    logs: Arc<Mutex<Vec<u8>>>,
    grace: Duration,
}

impl std::fmt::Debug for WorkerProcess {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("WorkerProcess")
            .field("port", &self.port)
            .finish_non_exhaustive()
    }
}

impl WorkerProcess {
    /// Base URL of the worker's loopback HTTP server.
    #[must_use]
    pub fn url(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }

    /// Bearer token for transcript requests.
    #[must_use]
    pub fn token(&self) -> &str {
        &self.token
    }

    /// Retained stderr diagnostics.
    #[must_use]
    pub fn logs(&self) -> Vec<u8> {
        self.logs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// Whether the child has already exited.
    pub fn exited(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(Some(_)))
    }

    /// Stop the worker within the configured grace, killing it when needed.
    ///
    /// # Errors
    ///
    /// The wait or kill failure.
    pub async fn stop(mut self) -> Result<(), std::io::Error> {
        if self.child.try_wait()?.is_none() {
            match tokio::time::timeout(self.grace, self.child.wait()).await {
                Ok(result) => {
                    result?;
                }
                Err(_elapsed) => {
                    self.child.kill().await?;
                    self.child.wait().await?;
                }
            }
        }
        Ok(())
    }
}

/// Spawn one worker and wait for its readiness frame.
///
/// # Errors
///
/// A spawn failure, malformed or missing readiness, caller cancellation, or
/// the preparation deadline.
pub async fn start_worker(
    command: &WorkerCommand,
    cancellation: &CancellationToken,
) -> Result<WorkerProcess, WorkerStartError> {
    let mut child = Command::new(&command.program)
        .args(&command.args)
        .current_dir(&command.cwd)
        .env("DSH_SPEECH_TOKEN", &command.token)
        .env("ELECTRON_RUN_AS_NODE", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(WorkerStartError::Spawn)?;
    let Some(stdout) = child.stdout.take() else {
        return Err(WorkerStartError::Spawn(std::io::Error::other(
            "speech worker stdout is unavailable",
        )));
    };
    let logs = Arc::new(Mutex::new(Vec::new()));
    if let Some(mut stderr) = child.stderr.take() {
        let logs = Arc::clone(&logs);
        let limit = command.max_log_bytes;
        tokio::spawn(async move {
            let mut buffer = [0_u8; 4096];
            loop {
                match stderr.read(&mut buffer).await {
                    Ok(0) | Err(_) => break,
                    Ok(read) => {
                        let mut retained = logs
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                        let room = limit.saturating_sub(retained.len());
                        retained.extend_from_slice(&buffer[..read.min(room)]);
                    }
                }
            }
        });
    }
    let mut reader = BufReader::new(stdout);
    let readiness = tokio::time::timeout(
        command.prepare_timeout,
        read_ready(&mut reader, command.readiness_limit, cancellation),
    )
    .await;
    let port = match readiness {
        Ok(Ok(port)) => port,
        Ok(Err(error)) => {
            let _ = child.kill().await;
            return Err(WorkerStartError::Readiness(error));
        }
        Err(_elapsed) => {
            let _ = child.kill().await;
            return Err(WorkerStartError::Timeout(
                command.prepare_timeout.as_millis() as u64,
            ));
        }
    };
    Ok(WorkerProcess {
        child,
        port,
        token: command.token.clone(),
        logs,
        grace: command.grace,
    })
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    fn command(script: &str) -> WorkerCommand {
        WorkerCommand {
            program: PathBuf::from("/bin/sh"),
            args: vec!["-c".into(), script.into()],
            cwd: std::env::temp_dir(),
            token: "secret-token".to_owned(),
            readiness_limit: 64,
            max_log_bytes: 32,
            prepare_timeout: Duration::from_secs(2),
            grace: Duration::from_millis(50),
        }
    }

    #[tokio::test]
    async fn starts_a_worker_and_reads_its_readiness() {
        let token = CancellationToken::new();
        let worker = start_worker(&command("printf '{\"port\":54321}\\n'; sleep 5"), &token)
            .await
            .expect("worker");
        assert_eq!(worker.url(), "http://127.0.0.1:54321");
        assert_eq!(worker.token(), "secret-token");
        worker.stop().await.expect("stop");
    }

    #[tokio::test]
    async fn refuses_a_malformed_readiness_frame() {
        let token = CancellationToken::new();
        let error = start_worker(&command("printf 'not-json\\n'; sleep 5"), &token)
            .await
            .expect_err("readiness");
        assert!(matches!(error, WorkerStartError::Readiness(_)));
    }

    #[tokio::test]
    async fn times_out_without_readiness() {
        let token = CancellationToken::new();
        let error = start_worker(&command("sleep 5"), &token)
            .await
            .expect_err("timeout");
        assert!(matches!(error, WorkerStartError::Timeout(2_000)));
    }

    #[tokio::test]
    async fn retains_only_the_log_bound() {
        let token = CancellationToken::new();
        let worker = start_worker(
            &command("printf '0123456789abcdefghijklmnopqrstuvwxyz' >&2; printf '{\"port\":1}\\n'; sleep 5"),
            &token,
        )
        .await
        .expect("worker");
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(worker.logs().len() <= 32);
        worker.stop().await.expect("stop");
    }
}
