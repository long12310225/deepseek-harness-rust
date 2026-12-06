//! Bounded execution of one connector CLI executable with streamed lines,
//! output caps, timeouts, and process ownership.
//!
//! Ports `packages/connector/cli-account/src/executor.ts`. The port runs a
//! direct child with `kill_on_drop`; a descendant that inherits the pipes is
//! handled by the post-exit drain timeout, not by killing a whole process
//! group (D-045).

use std::collections::VecDeque;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use async_trait::async_trait;
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

use crate::error::CliAccountError;
use crate::types::{CliCommandExecutor, CliCommandResult, CliLineSink, CliRunOptions, CliStream};

const STDERR_TAIL_BYTES: u64 = 4096;
const MAX_OUTPUT_BYTES: u64 = 1_048_576;
const AUTHORIZATION_TIMEOUT_MS: u64 = 600_000;
const DRAIN_AFTER_EXIT_MS: u64 = 2_000;
const TIMEOUT_CODE: &str = "CLI_ACCOUNT_TIMEOUT";
const OUTPUT_CODE: &str = "CLI_ACCOUNT_OUTPUT";

/// The program and executable one executor owns.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProcessExecutorOptions {
    /// Name the CLI's guides run it by, used in diagnostics.
    pub program: String,
    /// Absolute path of the executable.
    pub executable: PathBuf,
    /// Deadline in milliseconds for commands that do not wait for the user.
    pub command_timeout_ms: u64,
}

/// Runs one plugin's CLI program and owns each command until its process
/// exits.
pub struct ProcessExecutor {
    options: ProcessExecutorOptions,
    lifetime: CancellationToken,
    pending: Arc<AtomicUsize>,
    pending_notify: Arc<Notify>,
}

impl ProcessExecutor {
    /// Build an executor for one managed CLI executable.
    #[must_use]
    pub fn new(options: ProcessExecutorOptions) -> Self {
        Self {
            options,
            lifetime: CancellationToken::new(),
            pending: Arc::new(AtomicUsize::new(0)),
            pending_notify: Arc::new(Notify::new()),
        }
    }

    async fn execute(
        &self,
        args: &[String],
        signal: &CancellationToken,
        options: CliRunOptions,
    ) -> Result<CliCommandResult, CliAccountError> {
        let timeout_ms = if options.awaits_user {
            AUTHORIZATION_TIMEOUT_MS
        } else {
            self.options.command_timeout_ms
        };
        let line = self.command_line(args);
        let mut command = tokio::process::Command::new(&self.options.executable);
        command
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        if let Some(home) = home_directory() {
            command.current_dir(home);
        }
        // Process creation can transiently fail with EAGAIN under a loaded
        // host. Retry the few retryable kinds briefly instead of reporting a
        // spawn failure for a command that never ran.
        let mut child = {
            let mut attempts = 0_u32;
            loop {
                match command.spawn() {
                    Ok(child) => break child,
                    Err(error)
                        if attempts < 5
                            && matches!(
                                error.kind(),
                                std::io::ErrorKind::Interrupted
                                    | std::io::ErrorKind::WouldBlock
                                    | std::io::ErrorKind::ExecutableFileBusy
                            ) =>
                    {
                        attempts += 1;
                        tokio::time::sleep(Duration::from_millis(20)).await;
                    }
                    Err(error) => {
                        return Err(CliAccountError::new(
                            "CLI_ACCOUNT_SPAWN",
                            format!(
                                "could not start {}: {error}",
                                self.options.executable.display()
                            ),
                        ));
                    }
                }
            }
        };
        let Some(stdout) = child.stdout.take() else {
            return Err(CliAccountError::new(
                "CLI_ACCOUNT_SPAWN",
                "the process has no stdout pipe",
            ));
        };
        let Some(stderr) = child.stderr.take() else {
            return Err(CliAccountError::new(
                "CLI_ACCOUNT_SPAWN",
                "the process has no stderr pipe",
            ));
        };
        let out_state = Arc::new(Mutex::new(StreamState::new(MAX_OUTPUT_BYTES, Keep::Head)));
        let err_state = Arc::new(Mutex::new(StreamState::new(STDERR_TAIL_BYTES, Keep::Tail)));
        let out_task = tokio::spawn(read_stream(
            stdout,
            CliStream::Stdout,
            Arc::clone(&out_state),
            options.on_line.clone(),
        ));
        let err_task = tokio::spawn(read_stream(
            stderr,
            CliStream::Stderr,
            Arc::clone(&err_state),
            options.on_line,
        ));
        let status = tokio::select! {
            biased;
            () = signal.cancelled() => {
                let _ = child.kill().await;
                abort_readers(&out_task, &err_task);
                return Err(CliAccountError::cancelled(&self.options.program));
            }
            () = self.lifetime.cancelled() => {
                let _ = child.kill().await;
                abort_readers(&out_task, &err_task);
                return Err(CliAccountError::cancelled(&self.options.program));
            }
            () = tokio::time::sleep(Duration::from_millis(timeout_ms)) => {
                let _ = child.kill().await;
                abort_readers(&out_task, &err_task);
                return Err(CliAccountError::new(
                    TIMEOUT_CODE,
                    format!("{line} timed out after {timeout_ms}ms"),
                ));
            }
            status = child.wait() => status.map_err(|error| {
                CliAccountError::new("CLI_ACCOUNT_SPAWN", format!("could not wait for {line}: {error}"))
            })?,
        };
        let out_abort = out_task.abort_handle();
        let err_abort = err_task.abort_handle();
        let drained = tokio::time::timeout(Duration::from_millis(DRAIN_AFTER_EXIT_MS), async {
            let _ = out_task.await;
            let _ = err_task.await;
        })
        .await;
        if drained.is_err() {
            out_abort.abort();
            err_abort.abort();
        }
        let out = lock(&out_state).finish();
        let err = lock(&err_state).finish();
        #[cfg(unix)]
        if let Some(signal) = std::os::unix::process::ExitStatusExt::signal(&status) {
            return Err(CliAccountError::new(
                OUTPUT_CODE,
                format!("{line} exited with {signal}"),
            ));
        }
        if out.overflowed {
            return Err(CliAccountError::new(
                OUTPUT_CODE,
                format!("{line} output exceeded {MAX_OUTPUT_BYTES} bytes"),
            ));
        }
        Ok(CliCommandResult {
            exit_code: status.code(),
            stdout: out.text,
            stderr: err.text,
        })
    }
}

#[async_trait]
impl CliCommandExecutor for ProcessExecutor {
    async fn run(
        &self,
        args: &[String],
        signal: &CancellationToken,
        options: CliRunOptions,
    ) -> Result<CliCommandResult, CliAccountError> {
        if self.lifetime.is_cancelled() {
            return Err(CliAccountError::cancelled(&self.options.program));
        }
        self.pending.fetch_add(1, Ordering::AcqRel);
        let result = self.execute(args, signal, options).await;
        self.pending.fetch_sub(1, Ordering::AcqRel);
        self.pending_notify.notify_waiters();
        result
    }

    async fn dispose(&self) {
        self.lifetime.cancel();
        loop {
            let notified = self.pending_notify.notified();
            if self.pending.load(Ordering::Acquire) == 0 {
                return;
            }
            notified.await;
        }
    }

    fn command_line(&self, args: &[String]) -> String {
        let mut line = self.options.program.clone();
        for arg in args {
            line.push(' ');
            line.push_str(arg);
        }
        line
    }
}

fn abort_readers(out: &tokio::task::JoinHandle<()>, err: &tokio::task::JoinHandle<()>) {
    out.abort();
    err.abort();
}

fn home_directory() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
}

#[derive(Clone, Copy)]
enum Keep {
    Head,
    Tail,
}

struct StreamState {
    max_bytes: u64,
    keep: Keep,
    head: Vec<u8>,
    tail: VecDeque<u8>,
    overflowed: bool,
    line: Vec<u8>,
    skipping: bool,
    after_carriage_return: bool,
}

struct Finished {
    text: String,
    overflowed: bool,
}

impl StreamState {
    fn new(max_bytes: u64, keep: Keep) -> Self {
        Self {
            max_bytes,
            keep,
            head: Vec::new(),
            tail: VecDeque::new(),
            overflowed: false,
            line: Vec::new(),
            skipping: false,
            after_carriage_return: false,
        }
    }

    fn push(&mut self, bytes: &[u8]) -> Vec<String> {
        match self.keep {
            Keep::Head => {
                if !self.overflowed {
                    self.head.extend_from_slice(bytes);
                    if self.head.len() as u64 > self.max_bytes {
                        self.overflowed = true;
                    }
                }
            }
            Keep::Tail => {
                self.tail.extend(bytes);
                let limit = usize::try_from(self.max_bytes).unwrap_or(usize::MAX);
                while self.tail.len() > limit {
                    self.tail.pop_front();
                }
            }
        }
        let mut lines = Vec::new();
        for byte in bytes {
            if self.after_carriage_return && *byte == b'\n' {
                self.after_carriage_return = false;
                continue;
            }
            match *byte {
                b'\r' => {
                    self.finish_line(&mut lines);
                    self.after_carriage_return = true;
                }
                b'\n' => {
                    self.finish_line(&mut lines);
                    self.after_carriage_return = false;
                }
                other => {
                    self.after_carriage_return = false;
                    if !self.skipping {
                        self.line.push(other);
                        if self.line.len() as u64 > self.max_bytes {
                            self.skipping = true;
                            self.line.clear();
                        }
                    }
                }
            }
        }
        lines
    }

    fn finish_line(&mut self, lines: &mut Vec<String>) {
        if !self.skipping {
            lines.push(String::from_utf8_lossy(&self.line).into_owned());
        }
        self.line.clear();
        self.skipping = false;
    }

    fn finish(&mut self) -> Finished {
        if !self.line.is_empty() && !self.skipping {
            self.finish_line(&mut Vec::new());
        }
        let text = match self.keep {
            Keep::Head => String::from_utf8_lossy(&self.head).into_owned(),
            Keep::Tail => {
                let bytes: Vec<u8> = self.tail.iter().copied().collect();
                let start = bytes
                    .iter()
                    .position(|byte| (byte & 0xc0) != 0x80)
                    .unwrap_or(0);
                String::from_utf8_lossy(&bytes[start..]).into_owned()
            }
        };
        Finished {
            text,
            overflowed: self.overflowed,
        }
    }
}

async fn read_stream<R>(
    mut reader: R,
    name: CliStream,
    state: Arc<Mutex<StreamState>>,
    on_line: Option<CliLineSink>,
) where
    R: AsyncRead + Unpin,
{
    let mut buffer = [0_u8; 8192];
    loop {
        let read = match reader.read(&mut buffer).await {
            Ok(0) => break,
            Ok(read) => read,
            Err(_) => break,
        };
        let lines = lock(&state).push(&buffer[..read]);
        if let Some(callback) = &on_line {
            for line in lines {
                callback(name, &line);
            }
        }
    }
    let rest = {
        let mut state = lock(&state);
        if !state.line.is_empty() && !state.skipping {
            let line = String::from_utf8_lossy(&state.line).into_owned();
            state.line.clear();
            Some(line)
        } else {
            None
        }
    };
    if let (Some(callback), Some(line)) = (on_line, rest) {
        callback(name, &line);
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}
