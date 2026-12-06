//! Owner-scoped terminal service shared by the persistent shell tools.
//!
//! Ports the parts of `packages/terminal` that the persistent bash tool uses:
//! one backend-selected pseudo-terminal per owning agent, text transport with a
//! send operation, a line scrollback read, a session status, a resize, and an
//! awaited kill.
//!
//! The Unix path allocates a real pty (`forkpty` via `portable-pty`), so the
//! shell is interactive and line-buffered exactly as the oracle expects. On
//! Windows `portable-pty` allocates a real ConPTY pseudoconsole, so the
//! persistent shell is a live interactive terminal there too instead of the
//! per-call state-carry emulation; when the host has no usable terminal
//! implementation, or no bash for the bash-protocol tool, the spawn fails with
//! `PTY_UNAVAILABLE` or the caller keeps its documented degradation — never a
//! silent drop.

#![forbid(unsafe_code)]
#![allow(clippy::collapsible_if)]

mod pty;
mod sanitize;
mod scrollback;
mod service;
mod shell;
mod state_carry;
pub mod tools;

pub use pty::PtyBackend;
pub use sanitize::{TerminalSanitizer, normalize_terminal_text, terminal_replies};
pub use scrollback::Scrollback;
pub use service::TerminalService;
pub use shell::{
    ShellLauncher, candidate_exists, candidate_pwsh_paths, interactive_bash, interactive_pwsh,
    is_bash, program_on_path, resolve_pwsh_path,
};
pub use state_carry::StateCarryBackend;
pub use tools::{
    DEFAULT_MAX_RESULT_BYTES, MIN_MAX_RESULT_BYTES, TerminalCloseTool, TerminalConfig,
    TerminalListTool, TerminalOpenTool, TerminalReadTool, TerminalSendTool, TerminalSignalTool,
    TerminalTools, bound_terminal_text, render_list, render_read, render_send, render_spawn,
};

use std::path::PathBuf;

use tokio_util::sync::CancellationToken;

/// An owner-issued terminal session identity.
pub type TerminalSessionId = String;

/// One terminal failure with a stable machine code.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{code}: {message}")]
pub struct TerminalError {
    /// Stable machine code (`PTY_*`, `INIT_REJECTED`, —.
    pub code: String,
    /// Model-facing message.
    pub message: String,
}

impl TerminalError {
    /// Build a coded failure.
    #[must_use]
    pub fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
        }
    }
}

/// Session lifecycle reported by a backend.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TerminalSessionStatus {
    /// The session is accepting input.
    Running,
    /// The session's top-level process exited.
    Exited {
        /// Exit code when the platform reported one.
        exit_code: Option<i32>,
        /// Terminating signal name, when one was reported.
        signal: Option<String>,
    },
}

impl TerminalSessionStatus {
    /// Whether the top-level process exited.
    #[must_use]
    pub fn is_exited(&self) -> bool {
        matches!(self, Self::Exited { .. })
    }
}

/// Why a send's wait ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TerminalWaitReason {
    /// The session reads stdin again (a prompt) without completing the command.
    StdinRead,
    /// The top-level process exited.
    SessionExit,
    /// The caller's deadline fired while waiting.
    Timeout,
    /// Output stopped and the shell is presumed ready for more input.
    InferredIdle,
}

/// One spawn request handed to a backend.
#[derive(Clone, Debug)]
pub struct TerminalSpawnSpec {
    /// Backend type name (`shell`, `stub`, —.
    pub backend_type: String,
    /// Owner-local display name.
    pub name: Option<String>,
    /// Working directory.
    pub cwd: PathBuf,
    /// Extra environment entries.
    pub env: Vec<(String, String)>,
    /// Terminal columns.
    pub cols: u16,
    /// Terminal rows.
    pub rows: u16,
}

impl TerminalSpawnSpec {
    /// Build a spawn request for one backend type and directory.
    #[must_use]
    pub fn new(backend_type: impl Into<String>, cwd: PathBuf) -> Self {
        Self {
            backend_type: backend_type.into(),
            name: None,
            cwd,
            env: Vec::new(),
            cols: 120,
            rows: 40,
        }
    }
}

/// One send request.
#[derive(Clone, Debug, Default)]
pub struct TerminalSendRequest {
    /// Text to write; empty with `submit: false` re-polls the same session.
    pub text: String,
    /// Submit the text with a newline.
    pub submit: bool,
    /// Deadline for this send.
    pub signal: Option<CancellationToken>,
}

/// The settled outcome of one send.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TerminalSendResult {
    /// Everything produced since the send started.
    pub viewport: String,
    /// Why the wait ended.
    pub wait_reason: TerminalWaitReason,
    /// Session lifecycle after the wait.
    pub session_status: TerminalSessionStatus,
    /// The scrollback dropped older lines than this result can carry.
    pub truncated: bool,
}

/// One incremental read from a send operation.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TerminalOutputRead {
    /// Bytes produced since the previous read of this operation.
    pub delta: String,
    /// Older bytes were dropped by the scrollback bound.
    pub truncated: bool,
}

/// A line-scrollback read request. `offset` counts lines back from the newest.
#[derive(Clone, Copy, Debug, Default)]
pub struct TerminalReadRequest {
    /// Lines to skip from the newest line.
    pub offset: u64,
    /// Maximum lines to return.
    pub count: usize,
}

/// One scrollback page.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TerminalReadResult {
    /// Page text, lines joined by a single newline.
    pub text: String,
    /// Total lines the scrollback holds.
    pub total_lines: u64,
    /// Lines skipped from the newest line.
    pub line_begin: u64,
    /// `line_begin` plus the returned line count.
    pub line_end: u64,
    /// Older lines were dropped by the scrollback bound.
    pub truncated: bool,
}

/// A read-only session projection.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TerminalSnapshot {
    /// Session identity.
    pub session_id: TerminalSessionId,
    /// Owning session id.
    pub owner: String,
    /// Owner-local display name.
    pub name: Option<String>,
    /// Backend type name.
    pub backend_type: String,
    /// Top-level process id, when the platform reports one.
    pub pid: Option<u32>,
    /// Current lifecycle state.
    pub status: TerminalSessionStatus,
}

/// One allowed signal the tools may deliver to a foreground process group.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[allow(clippy::enum_variant_names)]
pub enum TerminalSignal {
    /// Interrupt the foreground process.
    SigInt,
    /// Ask the foreground process to terminate.
    SigTerm,
    /// Kill the foreground process.
    SigKill,
    /// Stop the foreground process.
    SigTstp,
    /// Hang up the foreground process.
    SigHup,
}

impl TerminalSignal {
    /// The wire name.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::SigInt => "SIGINT",
            Self::SigTerm => "SIGTERM",
            Self::SigKill => "SIGKILL",
            Self::SigTstp => "SIGTSTP",
            Self::SigHup => "SIGHUP",
        }
    }

    /// Parse a wire name.
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "SIGINT" => Some(Self::SigInt),
            "SIGTERM" => Some(Self::SigTerm),
            "SIGKILL" => Some(Self::SigKill),
            "SIGTSTP" => Some(Self::SigTstp),
            "SIGHUP" => Some(Self::SigHup),
            _ => None,
        }
    }
}

/// One delivered signal and its foreground process group.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TerminalSignalResult {
    /// Process group id the signal reached.
    pub target_pgid: i32,
}

/// A terminal backend that can allocate sessions of one type.
pub trait TerminalBackend: Send + Sync {
    /// Backend type name this implementation serves.
    fn backend_type(&self) -> &str;

    /// Allocate one terminal session.
    ///
    /// # Errors
    ///
    /// Returns a coded failure when allocation or the spawn fails.
    fn spawn(
        &self,
        spec: &TerminalSpawnSpec,
        signal: &CancellationToken,
    ) -> Result<std::sync::Arc<dyn TerminalBackendSession>, TerminalError>;
}

/// One live backend session.
pub trait TerminalBackendSession: Send + Sync {
    /// Write text to the terminal.
    ///
    /// # Errors
    ///
    /// Returns a coded failure when the session cannot accept input.
    fn write(&self, text: &str, submit: bool) -> Result<(), TerminalError>;

    /// Read one scrollback page.
    fn read(&self, request: TerminalReadRequest) -> TerminalReadResult;

    /// Current lifecycle state.
    fn status(&self) -> TerminalSessionStatus;

    /// Whether an execution this backend started is still in flight. Backends
    /// that cannot tell return `false`, leaving readiness to output quiescence.
    fn busy(&self) -> bool {
        false
    }

    /// Top-level process id, when the backend reports one.
    fn pid(&self) -> Option<u32> {
        None
    }

    /// Deliver one allowed signal to the foreground process group.
    ///
    /// # Errors
    ///
    /// Returns a coded failure when the backend cannot signal this session.
    fn signal(&self, signal: TerminalSignal) -> Result<TerminalSignalResult, TerminalError> {
        Err(TerminalError::new(
            "TERMINAL_SIGNAL_UNSUPPORTED",
            format!("this terminal backend cannot deliver {}", signal.as_str()),
        ))
    }

    /// Resize this session's terminal to `cols` × `rows`.
    ///
    /// The oracle's subprocess terminal handle resizes its pty for the desktop
    /// terminal panel; a backend whose transport cannot resize reports
    /// `TERMINAL_RESIZE_UNSUPPORTED` instead of silently keeping the old size.
    ///
    /// # Errors
    ///
    /// Returns a coded failure when the backend cannot resize this session.
    fn resize(&self, cols: u16, rows: u16) -> Result<(), TerminalError> {
        let _ = (cols, rows);
        Err(TerminalError::new(
            "TERMINAL_RESIZE_UNSUPPORTED",
            "this terminal backend cannot resize a session",
        ))
    }

    /// Absolute byte count of everything this session ever produced.
    fn total_bytes(&self) -> u64;

    /// Retained text produced after `from_byte`.
    fn text_since(&self, from_byte: u64) -> String;

    /// Absolute byte count of the raw stream with ANSI controls preserved.
    fn raw_total_bytes(&self) -> u64 {
        self.total_bytes()
    }

    /// Raw stream text after `from_byte`, with ANSI controls preserved.
    fn raw_since(&self, from_byte: u64) -> String {
        self.text_since(from_byte)
    }

    /// Close the session and release its terminal.
    fn close(&self, reason: &str);
}

/// One in-flight send: the write already happened, the wait is `done`.
pub struct TerminalSendOperation {
    session: std::sync::Arc<dyn TerminalBackendSession>,
    started: u64,
    signal: Option<CancellationToken>,
    cursor: std::sync::Mutex<u64>,
}

impl std::fmt::Debug for TerminalSendOperation {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("TerminalSendOperation")
            .field("started", &self.started)
            .finish_non_exhaustive()
    }
}

impl TerminalSendOperation {
    /// Build an operation for a write that already landed.
    #[must_use]
    pub fn new(
        session: std::sync::Arc<dyn TerminalBackendSession>,
        started: u64,
        signal: Option<CancellationToken>,
    ) -> Self {
        Self {
            session,
            started,
            signal,
            cursor: std::sync::Mutex::new(started),
        }
    }

    /// Read output produced since the previous read of this operation.
    #[must_use]
    pub fn read_output(&self) -> TerminalOutputRead {
        let mut cursor = self
            .cursor
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let total = self.session.total_bytes();
        if total <= *cursor {
            return TerminalOutputRead::default();
        }
        let delta = self.session.text_since(*cursor);
        *cursor = total;
        TerminalOutputRead {
            delta,
            truncated: false,
        }
    }

    /// Cancel this operation's wait. The backend ignores it after settlement.
    pub fn cancel(&self) -> bool {
        false
    }

    /// Wait until output quiesces, the session exits, or the deadline fires.
    ///
    /// # Errors
    ///
    /// Returns a coded failure only when the session reports one while waiting.
    pub async fn done(&self) -> Result<TerminalSendResult, TerminalError> {
        let quiet = std::time::Duration::from_millis(100);
        let poll = std::time::Duration::from_millis(25);
        let mut last_total = self.session.total_bytes();
        let mut last_change = std::time::Instant::now();
        loop {
            tokio::time::sleep(poll).await;
            let status = self.session.status();
            if status.is_exited() {
                return Ok(TerminalSendResult {
                    viewport: self.session.text_since(self.started),
                    wait_reason: TerminalWaitReason::SessionExit,
                    session_status: status,
                    truncated: false,
                });
            }
            if let Some(signal) = &self.signal {
                if signal.is_cancelled() {
                    return Ok(TerminalSendResult {
                        viewport: self.session.text_since(self.started),
                        wait_reason: TerminalWaitReason::Timeout,
                        session_status: status,
                        truncated: false,
                    });
                }
            }
            let total = self.session.total_bytes();
            if total != last_total {
                last_total = total;
                last_change = std::time::Instant::now();
                continue;
            }
            if last_change.elapsed() >= quiet {
                // The shell is ready once the command's process is gone and
                // its output has stopped. A backend that cannot report
                // in-flight work reports idle immediately.
                if !self.session.busy() {
                    return Ok(TerminalSendResult {
                        viewport: self.session.text_since(self.started),
                        wait_reason: TerminalWaitReason::InferredIdle,
                        session_status: status,
                        truncated: false,
                    });
                }
            }
        }
    }
}
