//! A language server spawned from a spec, with a live stdin/stdout connection,
//! a bounded stderr tail, and managed-range termination.
//!
//! Ports the spawn half of `packages/lsp/lsp-stdio/src/connection.ts` and the
//! provider's process mechanics. On Unix the child leads a fresh process group;
//! `terminate` sends SIGTERM to the group, waits the grace period, then sends
//! SIGKILL. Other platforms rely on dropping the connection and the child's
//! kill-on-drop; their managed-range signaling remains a W11.3 follow-up.

use crate::connection::{ConnectionConfig, DefaultServerRequests, LspConnection};
use crate::error::LspError;
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;
use tokio::io::AsyncReadExt;
use tokio::process::{Child, Command};
use tokio::sync::Notify;
use tokio::time::timeout;

/// How to launch one language server.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LspProcessSpec {
    /// Resolved executable path (no shell).
    pub command: String,
    /// Arguments passed to the executable.
    pub args: Vec<String>,
    /// Child working directory (the canonical workspace).
    pub cwd: PathBuf,
    /// Explicit child environment overrides, merged after the ambient scrub.
    pub env: BTreeMap<String, String>,
    /// Largest single framed message accepted from the server.
    pub max_message_bytes: usize,
    /// Largest stderr tail retained for diagnostics.
    pub max_stderr_bytes: usize,
    /// SIGTERM→SIGKILL window.
    pub kill_grace_ms: u64,
    /// Static answer to every `workspace/configuration` item.
    pub configuration: Value,
}

impl Default for LspProcessSpec {
    fn default() -> Self {
        Self {
            command: String::new(),
            args: Vec::new(),
            cwd: std::env::current_dir().unwrap_or_default(),
            env: BTreeMap::new(),
            max_message_bytes: 16_000_000,
            max_stderr_bytes: 1_000_000,
            kill_grace_ms: 2_000,
            configuration: Value::Null,
        }
    }
}

/// One live language server and its JSON-RPC connection.
pub struct LspProcess {
    connection: LspConnection,
    pid: Option<u32>,
    stderr: Arc<Mutex<Vec<u8>>>,
    exited: Arc<AtomicBool>,
    exit_notify: Arc<Notify>,
    grace: Duration,
}

impl std::fmt::Debug for LspProcess {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("LspProcess")
            .field("pid", &self.pid)
            .field("exited", &self.exited.load(Ordering::SeqCst))
            .finish_non_exhaustive()
    }
}

impl LspProcess {
    /// Spawn the server and bind a connection to its stdin/stdout.
    ///
    /// # Errors
    ///
    /// `LSP_SPAWN_FAILED` when the child cannot be started.
    pub fn spawn(spec: LspProcessSpec) -> Result<Self, LspError> {
        let mut command = Command::new(&spec.command);
        command
            .args(&spec.args)
            .current_dir(&spec.cwd)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .kill_on_drop(true);
        #[cfg(unix)]
        command.process_group(0);
        command.env_clear();
        for (key, value) in dsh_subprocess::merged_environment(Some(&spec.env), None) {
            command.env(key, value);
        }
        let mut child = command.spawn().map_err(|error| {
            LspError::spawn_failed(format!("language server process failed: {error}"))
        })?;
        let pid = child.id();
        let stdin = child.stdin.take().ok_or_else(|| {
            LspError::spawn_failed("lsp-stdio: subprocess dropped a piped stdin stream")
        })?;
        let stdout = child.stdout.take().ok_or_else(|| {
            LspError::spawn_failed("lsp-stdio: subprocess dropped a piped stdout stream")
        })?;
        let stderr = child.stderr.take().ok_or_else(|| {
            LspError::spawn_failed("lsp-stdio: subprocess dropped a piped stderr stream")
        })?;
        let connection = LspConnection::with_handler(
            stdout,
            stdin,
            ConnectionConfig {
                max_message_bytes: spec.max_message_bytes,
            },
            Arc::new(DefaultServerRequests {
                configuration: spec.configuration,
            }),
        );
        let stderr_buffer = Arc::new(Mutex::new(Vec::new()));
        let stderr_target = Arc::clone(&stderr_buffer);
        let max_stderr = spec.max_stderr_bytes;
        tokio::spawn(async move {
            pump_stderr(stderr, stderr_target, max_stderr).await;
        });
        let exited = Arc::new(AtomicBool::new(false));
        let exit_notify = Arc::new(Notify::new());
        let waiter_state = Arc::clone(&exited);
        let waiter_notify = Arc::clone(&exit_notify);
        tokio::spawn(async move {
            let _ = wait_child(child).await;
            waiter_state.store(true, Ordering::SeqCst);
            waiter_notify.notify_waiters();
        });
        Ok(Self {
            connection,
            pid,
            stderr: stderr_buffer,
            exited,
            exit_notify,
            grace: Duration::from_millis(spec.kill_grace_ms.max(1)),
        })
    }

    /// The JSON-RPC connection to the server.
    #[must_use]
    pub fn connection(&self) -> &LspConnection {
        &self.connection
    }

    /// The retained stderr tail (UTF-8 lossy).
    #[must_use]
    pub fn stderr_tail(&self) -> String {
        String::from_utf8_lossy(&self.stderr.lock().unwrap_or_else(PoisonError::into_inner))
            .into_owned()
    }

    /// The child's process id, when the platform reported one.
    #[must_use]
    pub fn pid(&self) -> Option<u32> {
        self.pid
    }

    /// Whether the direct child has fully exited.
    #[must_use]
    pub fn exited(&self) -> bool {
        self.exited.load(Ordering::SeqCst)
    }

    /// Wait until the direct child exits.
    pub async fn wait(&self) {
        self.wait_exit().await;
    }

    /// Terminate the managed range: SIGTERM, the grace period, then SIGKILL.
    pub async fn terminate(&self) {
        if self.exited() {
            return;
        }
        signal_group(self.pid, Signal::Term);
        if timeout(self.grace, self.wait_exit()).await.is_err() {
            signal_group(self.pid, Signal::Kill);
            let _ = timeout(self.grace.max(Duration::from_millis(50)), self.wait_exit()).await;
        }
    }

    async fn wait_exit(&self) {
        loop {
            let notified = self.exit_notify.notified();
            if self.exited() {
                return;
            }
            notified.await;
        }
    }
}

impl Drop for LspProcess {
    fn drop(&mut self) {
        if !self.exited() {
            signal_group(self.pid, Signal::Kill);
        }
    }
}

async fn pump_stderr(
    mut stream: tokio::process::ChildStderr,
    buffer: Arc<Mutex<Vec<u8>>>,
    max: usize,
) {
    let mut chunk = [0u8; 8192];
    loop {
        match stream.read(&mut chunk).await {
            Ok(0) | Err(_) => return,
            Ok(count) => {
                let mut buffer = buffer.lock().unwrap_or_else(PoisonError::into_inner);
                buffer.extend_from_slice(&chunk[..count]);
                if buffer.len() > max {
                    let excess = buffer.len() - max;
                    buffer.drain(..excess);
                }
            }
        }
    }
}

async fn wait_child(mut child: Child) -> std::io::Result<std::process::ExitStatus> {
    child.wait().await
}

#[derive(Clone, Copy)]
enum Signal {
    Term,
    Kill,
}

#[cfg(unix)]
fn signal_group(pid: Option<u32>, signal: Signal) {
    use nix::sys::signal::{Signal as NixSignal, killpg};
    use nix::unistd::Pid;
    let Some(pid) = pid else {
        return;
    };
    let signal = match signal {
        Signal::Term => NixSignal::SIGTERM,
        Signal::Kill => NixSignal::SIGKILL,
    };
    let _ = killpg(Pid::from_raw(pid as i32), signal);
}

#[cfg(not(unix))]
fn signal_group(_pid: Option<u32>, _signal: Signal) {}
