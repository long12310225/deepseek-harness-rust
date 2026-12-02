//! Host readiness, teardown escalation, and the host's failure diagnostic.
//!
//! Oracle: `apps/desktop/src/host-process.ts`. The Oracle spawns the Web host as
//! an Electron Node-mode child and supervises it over IPC. The Rust port runs
//! the same host in-process ([`crate::supervisor`]), so the parts that survive
//! the carrier are the *contract*: which address the shell may navigate to,
//! how a teardown escalates from graceful shutdown to SIGTERM to SIGKILL, the
//! exit diagnostic the fatal dialog prints, and the control-request deadlines.

/// Cap on the retained stderr diagnostic (`MAX_HOST_DIAGNOSTIC_CHARS`).
pub const MAX_HOST_DIAGNOSTIC_CHARS: usize = 64 * 1024;

/// How long a requested shutdown may take before the host is terminated
/// (`host-process.ts`: `exitsWithin(exited, 10_000)`).
pub const GRACEFUL_EXIT_MS: u64 = 10_000;

/// How long SIGTERM may take before the host is killed
/// (`exitsWithin(exited, 5_000)` after `child.kill('SIGTERM')`).
pub const TERMINATE_EXIT_MS: u64 = 5_000;

/// How long SIGKILL may take before teardown fails
/// (`exitsWithin(exited, 5_000)` after `child.kill('SIGKILL')`).
pub const KILL_EXIT_MS: u64 = 5_000;

/// Quit inspection deadline (`QUIT_INSPECTION_DEADLINE_MS`); a slower host
/// counts as unknown work and the shell asks before quitting.
pub const QUIT_INSPECTION_DEADLINE_MS: u64 = 2_000;

/// Update task-inspection deadline (`control(..., 10_000, …)`).
pub const UPDATE_TASKS_DEADLINE_MS: u64 = 10_000;

/// File-drag authorization deadline (`control(..., 12_000, …)`).
pub const FILE_DRAG_DEADLINE_MS: u64 = 12_000;

/// Host failure that arrived before or after readiness.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostFailure {
    /// The message the host chose to show.
    pub message: String,
    /// The host's complete inspected error, when it supplied one.
    pub diagnostic: Option<String>,
}

impl HostFailure {
    /// A failure carrying no separate inspected error.
    #[must_use]
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            diagnostic: None,
        }
    }

    /// The failure with the host's inspected error attached.
    #[must_use]
    pub fn with_diagnostic(mut self, diagnostic: impl Into<String>) -> Self {
        self.diagnostic = Some(diagnostic.into());
        self
    }
}

/// Whether an address is one the shell may navigate its window to.
///
/// `isOwnedHostUrl`: HTTP(S), loopback `127.0.0.1` only, no credentials, path
/// `/`, no query, no fragment. A host that answers anything else never gets a
/// window, so a captured or misrouted URL cannot point the shell elsewhere.
#[must_use]
pub fn is_owned_host_url(value: &str) -> bool {
    let Ok(url) = url::Url::parse(value) else {
        return false;
    };
    matches!(url.scheme(), "http" | "https")
        && url.host_str() == Some("127.0.0.1")
        && url.username().is_empty()
        && url.password().is_none()
        && url.path() == "/"
        && url.query().is_none()
        && url.fragment().is_none()
}

/// The diagnostic suffix one child exit contributes: the trimmed stderr tail,
/// when the host wrote one.
#[must_use]
pub fn exit_diagnostic(stderr: &str) -> String {
    let trimmed = stderr.trim();
    if trimmed.is_empty() {
        String::new()
    } else {
        format!(": {trimmed}")
    }
}

/// The message one host exit reports, porting the oracle's `close` handler.
///
/// A non-zero, non-null code reports `dsh desktop host exited with <code>`;
/// every other exit `dsh desktop host stopped`; both append the trimmed stderr
/// diagnostic when the host wrote one.
#[must_use]
pub fn exit_message(code: Option<i32>, stderr: &str) -> String {
    let suffix = exit_diagnostic(stderr);
    match code {
        Some(code) if code != 0 => format!("dsh desktop host exited with {code}{suffix}"),
        _ => format!("dsh desktop host stopped{suffix}"),
    }
}

/// The message one exit reports after an *intentional* stop.
///
/// A stop the shell requested already knows the exit was not a failure, so the
/// oracle routes it to the same `fail` path only when the exit was unexpected:
/// `stopping` suppresses the failure report. This helper names the diagnostic a
/// supervisor records for a stop that did not complete gracefully.
#[must_use]
pub fn unclean_exit_message(
    exit_code: Option<i32>,
    signal: Option<&str>,
    shutdown_acknowledged: bool,
    graceful_deadline_exceeded: bool,
) -> String {
    format!(
        "desktop update: Host did not complete graceful task teardown (exit {}, signal {}, shutdown acknowledged {}, graceful deadline exceeded {})",
        exit_code.map_or_else(|| "null".to_owned(), |code| code.to_string()),
        signal.unwrap_or("null"),
        shutdown_acknowledged,
        graceful_deadline_exceeded,
    )
}

/// A diagnostic that keeps only the most recent [`MAX_HOST_DIAGNOSTIC_CHARS`]
/// characters, exactly like the oracle's `(this.stderr + chunk).slice(-MAX)`.
#[derive(Debug, Default)]
pub struct DiagnosticTail {
    text: String,
}

impl DiagnosticTail {
    /// An empty tail.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Append one stderr chunk, dropping the oldest characters beyond the cap.
    pub fn push(&mut self, chunk: &str) {
        self.text.push_str(chunk);
        if self.text.len() > MAX_HOST_DIAGNOSTIC_CHARS {
            let mut cut = self.text.len() - MAX_HOST_DIAGNOSTIC_CHARS;
            while !self.text.is_char_boundary(cut) {
                cut += 1;
            }
            self.text.replace_range(..cut, "");
        }
    }

    /// The retained diagnostics.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.text
    }
}

/// The stderr diagnostic the fatal dialog may print for one host lifetime.
impl std::fmt::Display for DiagnosticTail {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.text)
    }
}

/// One step of the teardown escalation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StopPhase {
    /// Ask the host to shut down; wait at most [`GRACEFUL_EXIT_MS`].
    AwaitGraceful,
    /// The graceful deadline expired; send SIGTERM and wait
    /// [`TERMINATE_EXIT_MS`].
    AwaitTerminate,
    /// The termination deadline expired; send SIGKILL and wait
    /// [`KILL_EXIT_MS`].
    AwaitKill,
    /// The host exited; `graceful` is false once the shell had to signal it.
    Complete {
        /// Whether the host exited within its graceful deadline.
        graceful: bool,
    },
    /// The host exited and did not come back from SIGKILL.
    Failed,
}

impl StopPhase {
    /// Start a teardown: request shutdown, then wait for the graceful exit.
    #[must_use]
    pub const fn start() -> Self {
        Self::AwaitGraceful
    }

    /// The deadline of the current phase, when it is waiting.
    #[must_use]
    pub const fn deadline_ms(self) -> Option<u64> {
        match self {
            Self::AwaitGraceful => Some(GRACEFUL_EXIT_MS),
            Self::AwaitTerminate => Some(TERMINATE_EXIT_MS),
            Self::AwaitKill => Some(KILL_EXIT_MS),
            Self::Complete { .. } | Self::Failed => None,
        }
    }

    /// The host exited in this phase.
    #[must_use]
    pub const fn on_exited(self) -> Self {
        match self {
            Self::AwaitGraceful => Self::Complete { graceful: true },
            Self::AwaitTerminate | Self::AwaitKill => Self::Complete { graceful: false },
            Self::Complete { .. } | Self::Failed => self,
        }
    }

    /// The current phase's deadline expired: escalate one tier.
    #[must_use]
    pub const fn on_timeout(self) -> Self {
        match self {
            Self::AwaitGraceful => Self::AwaitTerminate,
            Self::AwaitTerminate => Self::AwaitKill,
            Self::AwaitKill | Self::Complete { .. } | Self::Failed => Self::Failed,
        }
    }

    /// Whether the phase is still waiting for the host.
    #[must_use]
    pub const fn is_waiting(self) -> bool {
        self.deadline_ms().is_some()
    }

    /// Whether the host exited without a shell-initiated signal.
    #[must_use]
    pub const fn is_graceful(self) -> bool {
        matches!(self, Self::Complete { graceful: true })
    }
}

/// The host was unavailable to a control request.
#[must_use]
pub fn host_unavailable(operation: &str) -> String {
    format!("{operation}: Host is unavailable")
}

/// The control request for one deadline.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HostControl {
    /// Update task admission (`update-tasks`; 10s deadline).
    UpdateTasks,
    /// Quit inspection (`quit-inspection`; 2s deadline).
    QuitInspection,
    /// Session file-drag authorization (`file-drag-resource`; 12s deadline).
    FileDragResource,
}

impl HostControl {
    /// The deadline the oracle gives this request.
    #[must_use]
    pub const fn deadline_ms(self) -> u64 {
        match self {
            Self::UpdateTasks => UPDATE_TASKS_DEADLINE_MS,
            Self::QuitInspection => QUIT_INSPECTION_DEADLINE_MS,
            Self::FileDragResource => FILE_DRAG_DEADLINE_MS,
        }
    }

    /// The operation name the unavailable/deadline messages use.
    #[must_use]
    pub const fn operation(self) -> &'static str {
        match self {
            Self::UpdateTasks => "desktop update",
            Self::QuitInspection => "desktop quit",
            Self::FileDragResource => "file drag",
        }
    }

    /// The message a request reports when it misses its deadline.
    #[must_use]
    pub const fn deadline_message(self) -> &'static str {
        match self {
            Self::UpdateTasks => "desktop update: task inspection timed out",
            Self::QuitInspection => "desktop quit: inspection timed out",
            Self::FileDragResource => "File drag authorization timed out",
        }
    }

    /// The message a request reports when the host answers with a different
    /// control response.
    #[must_use]
    pub const fn mismatched_response_message(self) -> &'static str {
        match self {
            Self::UpdateTasks => "desktop update: Host answered with a different control response",
            Self::QuitInspection => "desktop quit: Host answered with a different control response",
            Self::FileDragResource => "Host returned a different control response",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_only_the_owned_loopback_origin() {
        assert!(is_owned_host_url("http://127.0.0.1:3080/"));
        assert!(is_owned_host_url("http://127.0.0.1:3080"));
        assert!(is_owned_host_url("https://127.0.0.1:443/"));
        assert!(is_owned_host_url("http://127.0.0.1/"));
    }

    #[test]
    fn refuses_every_other_shape() {
        for value in [
            "",
            "not a url",
            "http://localhost:3080/",
            "http://[::1]:3080/",
            "http://0.0.0.0:3080/",
            "http://example.test/",
            "ws://127.0.0.1:3080/",
            "file:///tmp/index.html",
            "http://user@127.0.0.1:3080/",
            "http://user:secret@127.0.0.1:3080/",
            "http://127.0.0.1:3080/app",
            "http://127.0.0.1:3080/?token=x",
            "http://127.0.0.1:3080/#top",
        ] {
            assert!(!is_owned_host_url(value), "{value}");
        }
    }

    #[test]
    fn reports_the_exit_with_its_stderr_tail() {
        assert_eq!(exit_message(Some(7), ""), "dsh desktop host exited with 7");
        assert_eq!(
            exit_message(Some(7), "plugin crashed\n"),
            "dsh desktop host exited with 7: plugin crashed"
        );
        assert_eq!(exit_message(Some(0), ""), "dsh desktop host stopped");
        assert_eq!(exit_message(None, "  "), "dsh desktop host stopped");
        assert_eq!(
            exit_message(None, "signal 11\n"),
            "dsh desktop host stopped: signal 11"
        );
    }

    #[test]
    fn keeps_only_the_recent_diagnostic() {
        let mut tail = DiagnosticTail::new();
        tail.push("discarded-prefix");
        for _ in 0..20_000 {
            tail.push("0123456789");
        }
        assert!(!tail.as_str().contains("discarded-prefix"));
        assert_eq!(tail.as_str().len(), MAX_HOST_DIAGNOSTIC_CHARS);
        tail.push("recent-failure");
        assert!(tail.as_str().ends_with("recent-failure"));
    }

    #[test]
    fn escalates_graceful_then_terminate_then_kill_then_failure() {
        let graceful = StopPhase::start();
        assert_eq!(graceful, StopPhase::AwaitGraceful);
        assert_eq!(graceful.deadline_ms(), Some(10_000));
        let terminate = graceful.on_timeout();
        assert_eq!(terminate, StopPhase::AwaitTerminate);
        assert_eq!(terminate.deadline_ms(), Some(5_000));
        let kill = terminate.on_timeout();
        assert_eq!(kill, StopPhase::AwaitKill);
        assert_eq!(kill.deadline_ms(), Some(5_000));
        assert_eq!(kill.on_timeout(), StopPhase::Failed);
        assert_eq!(StopPhase::Failed.on_timeout(), StopPhase::Failed);
        assert_eq!(StopPhase::Failed.deadline_ms(), None);
    }

    #[test]
    fn records_whether_the_exit_was_graceful() {
        assert_eq!(
            StopPhase::AwaitGraceful.on_exited(),
            StopPhase::Complete { graceful: true }
        );
        assert_eq!(
            StopPhase::AwaitTerminate.on_exited(),
            StopPhase::Complete { graceful: false }
        );
        assert_eq!(
            StopPhase::AwaitKill.on_exited(),
            StopPhase::Complete { graceful: false }
        );
        assert!(StopPhase::AwaitGraceful.on_exited().is_graceful());
        assert!(!StopPhase::AwaitKill.on_exited().is_graceful());
        assert!(StopPhase::AwaitGraceful.is_waiting());
        assert!(!StopPhase::Failed.is_waiting());
    }

    #[test]
    fn names_the_unclean_teardown_the_way_the_update_gate_reports_it() {
        assert_eq!(
            unclean_exit_message(Some(17), None, false, false),
            "desktop update: Host did not complete graceful task teardown (exit 17, signal null, shutdown acknowledged false, graceful deadline exceeded false)"
        );
        assert_eq!(
            unclean_exit_message(None, Some("SIGKILL"), true, true),
            "desktop update: Host did not complete graceful task teardown (exit null, signal SIGKILL, shutdown acknowledged true, graceful deadline exceeded true)"
        );
    }

    #[test]
    fn control_requests_carry_their_own_deadlines_and_messages() {
        assert_eq!(HostControl::UpdateTasks.deadline_ms(), 10_000);
        assert_eq!(HostControl::QuitInspection.deadline_ms(), 2_000);
        assert_eq!(HostControl::FileDragResource.deadline_ms(), 12_000);
        assert_eq!(
            host_unavailable("file drag"),
            "file drag: Host is unavailable"
        );
        assert_eq!(
            host_unavailable(HostControl::QuitInspection.operation()),
            "desktop quit: Host is unavailable"
        );
        assert_eq!(
            HostControl::QuitInspection.mismatched_response_message(),
            "desktop quit: Host answered with a different control response"
        );
    }
}
