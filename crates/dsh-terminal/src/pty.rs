//! The pty backend: one real pseudo-terminal per session.
//!
//! Allocation goes through `portable-pty`, which owns the platform-specific
//! terminal syscalls (forkpty on Unix, ConPTY on Windows). A dedicated reader
//! thread pumps terminal output into the scrollback; the writer lives behind a
//! mutex so a send can write while a reader drains.
//!
//! # Windows (ConPTY)
//!
//! `portable-pty`'s Windows backend allocates a real ConPTY pseudoconsole and
//! starts the shell attached to it, so the child sees a console: it emits a
//! prompt, line-buffers its input, and answers `resize` with a real
//! `ResizePseudoConsole`. The oracle reaches the same facility through
//! `node-pty`'s ConPTY path with its bundled console host
//! (`useConptyDll: true`); this port uses the system ConPTY, so the prompt text
//! and console-host rendering are the host's instead of the bundled host's.
//!
//! Two Windows bounds are inherent to ConPTY and are reported, never hidden:
//! the shell is outside the Win32 Job containment the subprocess seam applies to
//! ordinary children (the oracle's own warning: "Windows ConPTY remains outside
//! Job containment"), and closing a session kills the shell process directly
//! rather than sweeping a process tree.

use std::io::{Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use portable_pty::{CommandBuilder, MasterPty, PtySize, native_pty_system};

use crate::scrollback::Scrollback;
use crate::shell::ShellLauncher;
use crate::{
    TerminalBackend, TerminalBackendSession, TerminalError, TerminalReadRequest,
    TerminalReadResult, TerminalSessionStatus, TerminalSpawnSpec,
};
use tokio_util::sync::CancellationToken;

/// Default retained scrollback per session.
pub const DEFAULT_SCROLLBACK_BYTES: usize = 2 * 1024 * 1024;

struct SessionState {
    scrollback: Scrollback,
    raw: RawTrace,
    status: TerminalSessionStatus,
}

/// Bounded raw terminal stream for the interactive terminal panel.
struct RawTrace {
    text: String,
    base: u64,
    cap: usize,
}

impl RawTrace {
    fn new(cap: usize) -> Self {
        Self {
            text: String::new(),
            base: 0,
            cap: cap.max(1),
        }
    }

    fn push(&mut self, chunk: &str) {
        self.text.push_str(chunk);
        if self.text.len() > self.cap {
            let mut cut = self.text.len() - self.cap;
            while cut < self.text.len() && !self.text.is_char_boundary(cut) {
                cut += 1;
            }
            self.text.drain(..cut);
            self.base += cut as u64;
        }
    }

    fn total(&self) -> u64 {
        self.base + self.text.len() as u64
    }

    fn since(&self, from: u64) -> String {
        let start = usize::try_from(from.saturating_sub(self.base))
            .unwrap_or(usize::MAX)
            .min(self.text.len());
        self.text[start..].to_owned()
    }
}

/// A backend allocating interactive shells in real terminals.
///
/// The Unix path is the oracle's shape: an interactive shell whose output is
/// line-buffered by the terminal and whose state persists for the session's
/// life. On Windows the same allocation goes through ConPTY; a host without a
/// usable ConPTY reports `PTY_UNAVAILABLE` from [`PtyBackend::spawn`].
pub struct PtyBackend {
    program: String,
    args: Vec<String>,
    scrollback_bytes: usize,
}

impl PtyBackend {
    /// Build a backend launching `program` with `args`.
    #[must_use]
    pub fn new(program: impl Into<String>, args: Vec<String>) -> Self {
        Self {
            program: program.into(),
            args,
            scrollback_bytes: DEFAULT_SCROLLBACK_BYTES,
        }
    }

    /// The platform shell: `bash --noprofile --norc -i`.
    #[must_use]
    pub fn bash() -> Self {
        Self::new(
            "bash",
            vec![
                "--noprofile".to_owned(),
                "--norc".to_owned(),
                "-i".to_owned(),
            ],
        )
    }

    /// One backend over a resolved launcher.
    #[must_use]
    pub fn from_launcher(launcher: &ShellLauncher) -> Self {
        Self::new(launcher.program.clone(), launcher.args.clone())
    }

    /// The platform's interactive shell: bash when one is resolvable, else the
    /// resolved Windows PowerShell, else `None` (the caller keeps its documented
    /// degradation).
    ///
    /// The persistent shell tool's command envelope is bash's, so that caller
    /// uses [`crate::interactive_bash`] directly and falls back to its state-carry
    /// backend when it answers `None`; this constructor is for a caller that can
    /// speak whichever interpreter the host provides.
    #[must_use]
    pub fn platform() -> Option<Self> {
        crate::shell::interactive_bash()
            .or_else(crate::shell::interactive_pwsh)
            .map(|launcher| Self::from_launcher(&launcher))
    }

    /// Override the retained scrollback budget.
    #[must_use]
    pub fn with_scrollback_bytes(mut self, bytes: usize) -> Self {
        self.scrollback_bytes = bytes.max(1);
        self
    }
}

impl TerminalBackend for PtyBackend {
    fn backend_type(&self) -> &str {
        "shell"
    }

    fn spawn(
        &self,
        spec: &TerminalSpawnSpec,
        signal: &CancellationToken,
    ) -> Result<Arc<dyn TerminalBackendSession>, TerminalError> {
        if signal.is_cancelled() {
            return Err(TerminalError::new(
                "PTY_SPAWN_CANCELLED",
                "terminal spawn cancelled before allocation",
            ));
        }
        let pty_system = native_pty_system();
        let pair = pty_system
            .openpty(PtySize {
                rows: spec.rows.max(1),
                cols: spec.cols.max(1),
                pixel_width: 0,
                pixel_height: 0,
            })
            .map_err(|error| {
                TerminalError::new(
                    "PTY_UNAVAILABLE",
                    format!("cannot allocate a terminal: {error}"),
                )
            })?;
        let mut command = CommandBuilder::new(&self.program);
        for arg in &self.args {
            command.arg(arg);
        }
        command.cwd(&spec.cwd);
        for (key, value) in &spec.env {
            command.env(key, value);
        }
        let child = pair.slave.spawn_command(command).map_err(|error| {
            TerminalError::new(
                "PTY_SPAWN_FAILED",
                format!("cannot start {:?}: {error}", self.program),
            )
        })?;
        drop(pair.slave);
        let reader = pair.master.try_clone_reader().map_err(|error| {
            TerminalError::new(
                "PTY_UNAVAILABLE",
                format!("cannot read the terminal: {error}"),
            )
        })?;
        let writer = pair.master.take_writer().map_err(|error| {
            TerminalError::new(
                "PTY_UNAVAILABLE",
                format!("cannot write to the terminal: {error}"),
            )
        })?;
        let session = Arc::new(PtySession {
            state: Mutex::new(SessionState {
                scrollback: Scrollback::new(self.scrollback_bytes),
                raw: RawTrace::new(self.scrollback_bytes),
                status: TerminalSessionStatus::Running,
            }),
            writer: Mutex::new(Some(writer)),
            child: Mutex::new(child),
            master: Mutex::new(Some(pair.master)),
            closed: AtomicBool::new(false),
        });
        // The reader thread owns its half of the terminal for the session's
        // life; it ends when the master reports EOF or the session closes. It
        // also answers the console host's terminal-protocol queries, without
        // which a ConPTY holds the child's output waiting for a cursor-position
        // report.
        let pump = session.clone();
        std::thread::spawn(move || {
            let mut reader = reader;
            let mut chunk = [0u8; 8192];
            let mut sanitizer = crate::sanitize::TerminalSanitizer::new();
            loop {
                match reader.read(&mut chunk) {
                    Ok(0) | Err(_) => break,
                    Ok(count) => {
                        let raw = String::from_utf8_lossy(&chunk[..count]);
                        pump.answer_terminal_queries(&raw);
                        let text = sanitizer.push(&raw);
                        if let Ok(mut state) = pump.state.lock() {
                            state.raw.push(&raw);
                            if !text.is_empty() {
                                state.scrollback.push(&text);
                            }
                        }
                    }
                }
                if pump.closed.load(Ordering::Acquire) {
                    break;
                }
            }
            let tail = sanitizer.flush();
            if !tail.is_empty()
                && let Ok(mut state) = pump.state.lock()
            {
                state.scrollback.push(&tail);
            }
            pump.stamp_exit();
        });
        Ok(session)
    }
}

struct PtySession {
    state: Mutex<SessionState>,
    writer: Mutex<Option<Box<dyn Write + Send>>>,
    child: Mutex<Box<dyn portable_pty::Child + Send + Sync>>,
    master: Mutex<Option<Box<dyn MasterPty + Send>>>,
    closed: AtomicBool,
}

impl PtySession {
    /// Answer the console host's terminal-protocol queries in one decoded chunk.
    ///
    /// A ConPTY asks its attached terminal for the cursor position before it
    /// releases the child's output; a full-screen program may additionally probe
    /// device attributes. The session is not a screen emulator, so it answers
    /// what an empty VT100-class terminal reports.
    fn answer_terminal_queries(&self, chunk: &str) {
        let replies = crate::sanitize::terminal_replies(chunk);
        if replies.is_empty() {
            return;
        }
        if let Ok(mut writer) = self.writer.lock()
            && let Some(writer) = writer.as_mut()
        {
            for reply in replies {
                let _ = writer.write_all(reply.as_bytes());
            }
            let _ = writer.flush();
        }
    }

    fn stamp_exit(&self) {
        let exited = match self.child.lock() {
            Ok(mut child) => match child.try_wait() {
                Ok(Some(status)) => TerminalSessionStatus::Exited {
                    exit_code: Some(status.exit_code() as i32),
                    signal: status.signal().map(str::to_owned),
                },
                _ => TerminalSessionStatus::Exited {
                    exit_code: None,
                    signal: None,
                },
            },
            Err(_) => TerminalSessionStatus::Exited {
                exit_code: None,
                signal: None,
            },
        };
        if let Ok(mut state) = self.state.lock() {
            if !state.status.is_exited() {
                state.status = exited;
            }
        }
    }
}

impl TerminalBackendSession for PtySession {
    fn write(&self, text: &str, submit: bool) -> Result<(), TerminalError> {
        if self.status().is_exited() {
            return Err(TerminalError::new(
                "PTY_SESSION_EXITED",
                "the terminal session already exited",
            ));
        }
        let payload = if submit {
            format!("{text}\n")
        } else {
            text.to_owned()
        };
        let Ok(mut writer) = self.writer.lock() else {
            return Err(TerminalError::new(
                "PTY_WRITE_FAILED",
                "the terminal writer is unavailable",
            ));
        };
        let Some(writer) = writer.as_mut() else {
            return Err(TerminalError::new(
                "PTY_SESSION_EXITED",
                "the terminal session already exited",
            ));
        };
        writer.write_all(payload.as_bytes()).map_err(|error| {
            TerminalError::new(
                "PTY_WRITE_FAILED",
                format!("cannot write to the terminal: {error}"),
            )
        })?;
        writer.flush().map_err(|error| {
            TerminalError::new(
                "PTY_WRITE_FAILED",
                format!("cannot flush the terminal: {error}"),
            )
        })?;
        Ok(())
    }

    fn read(&self, request: TerminalReadRequest) -> TerminalReadResult {
        let Ok(state) = self.state.lock() else {
            return TerminalReadResult::default();
        };
        let (text, total_lines, line_begin, line_end) =
            state.scrollback.read(request.offset, request.count.max(1));
        TerminalReadResult {
            text,
            total_lines,
            line_begin,
            line_end,
            truncated: state.scrollback.truncated(),
        }
    }

    fn status(&self) -> TerminalSessionStatus {
        if let Ok(mut child) = self.child.lock() {
            if let Ok(Some(status)) = child.try_wait() {
                let exited = TerminalSessionStatus::Exited {
                    exit_code: Some(status.exit_code() as i32),
                    signal: status.signal().map(str::to_owned),
                };
                if let Ok(mut state) = self.state.lock() {
                    if !state.status.is_exited() {
                        state.status = exited.clone();
                    }
                }
                return exited;
            }
        }
        self.state
            .lock()
            .map_or(TerminalSessionStatus::Running, |state| state.status.clone())
    }

    fn total_bytes(&self) -> u64 {
        self.state
            .lock()
            .map_or(0, |state| state.scrollback.total_bytes())
    }

    fn text_since(&self, from_byte: u64) -> String {
        self.state.lock().map_or_else(
            |_| String::new(),
            |state| state.scrollback.text_since(from_byte),
        )
    }

    fn raw_total_bytes(&self) -> u64 {
        self.state.lock().map_or(0, |state| state.raw.total())
    }

    fn raw_since(&self, from_byte: u64) -> String {
        self.state
            .lock()
            .map_or_else(|_| String::new(), |state| state.raw.since(from_byte))
    }

    fn resize(&self, cols: u16, rows: u16) -> Result<(), TerminalError> {
        if self.status().is_exited() {
            return Err(TerminalError::new(
                "PTY_SESSION_EXITED",
                "the terminal session already exited",
            ));
        }
        let Ok(master) = self.master.lock() else {
            return Err(TerminalError::new(
                "PTY_RESIZE_FAILED",
                "the terminal master is unavailable",
            ));
        };
        let Some(master) = master.as_ref() else {
            return Err(TerminalError::new(
                "PTY_RESIZE_FAILED",
                "the terminal master was released",
            ));
        };
        master
            .resize(PtySize {
                rows: rows.max(1),
                cols: cols.max(1),
                pixel_width: 0,
                pixel_height: 0,
            })
            .map_err(|error| {
                TerminalError::new(
                    "PTY_RESIZE_FAILED",
                    format!("cannot resize the terminal: {error}"),
                )
            })
    }

    fn close(&self, _reason: &str) {
        self.closed.store(true, Ordering::Release);
        // Release both ConPTY handles before reaping: the reader thread blocks
        // on the master, so the pseudoconsole must close for it to unwind (and
        // for Windows to release the shell's working-directory handle).
        if let Ok(mut writer) = self.writer.lock() {
            writer.take();
        }
        if let Ok(mut master) = self.master.lock() {
            master.take();
        }
        if let Ok(mut child) = self.child.lock() {
            let _ = child.kill();
            // Reap the child so the session leaves no zombie.
            let _ = child.wait();
        }
        if let Ok(mut state) = self.state.lock() {
            if !state.status.is_exited() {
                state.status = TerminalSessionStatus::Exited {
                    exit_code: None,
                    signal: None,
                };
            }
        }
    }
}
