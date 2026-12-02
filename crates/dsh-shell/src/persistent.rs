//! The model-facing persistent `bash` tool over the owner-scoped terminal
//! seam.
//!
//! Ports `packages/shell/tool-bash-persistent`. One shell per owning agent is
//! created lazily, initialized with `stty -echo; set +H`, and reused for every
//! later call, so state (the current directory and exported environment
//! variables) persists. Each command is wrapped in unique start/end markers so
//! its output, exit code, and completion are recoverable from the terminal
//! scrollback.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use dsh_terminal::PtyBackend;
use dsh_terminal::{
    StateCarryBackend, TerminalError, TerminalReadRequest, TerminalSendRequest, TerminalService,
    TerminalSessionId, TerminalSessionStatus, TerminalSpawnSpec, TerminalWaitReason,
};
use dsh_tools::{Tool, ToolContext, ToolError, ToolOutput, object_schema};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

/// Default model-facing description.
pub const DEFAULT_DESCRIPTION: &str = "Run commands in a persistent bash shell. State, including the current directory and exported environment variables, persists across calls for this agent.";

const TRUNCATED_MESSAGE: &str = "<response clipped><NOTE>To save on context only part of this file has been shown to you. You should retry this tool after you have searched inside the file with `grep -n` in order to find the line numbers of what you are looking for.</NOTE>";
const LOST_PREFIX_MESSAGE: &str = "<response clipped><NOTE>The beginning of this command output was dropped by the terminal scrollback limit. The following text is the earliest retained output.</NOTE>\n";
const SHELL_RESET_MESSAGE: &str = "The persistent bash shell was reset; the next bash call starts from the workspace with a fresh current directory and environment.";
const TIMEOUT_STATUS_MARKER: &str = "[Command timed out or OOM]";
const SCROLLBACK_PAGE_LINES: usize = 1_000;
const POLL_INTERVAL_MS: u64 = 25;

/// Configuration for the persistent Bash tool.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PersistentBashConfig {
    /// PTY backend used for each owner-isolated persistent shell.
    pub backend_type: String,
    /// Wall-clock limit for one command.
    pub timeout_ms: u64,
    /// Maximum returned command-output characters before clipping.
    pub max_output_chars: usize,
    /// Model-facing tool description.
    pub description: String,
}

impl Default for PersistentBashConfig {
    fn default() -> Self {
        Self {
            backend_type: "shell".to_owned(),
            timeout_ms: 300_000,
            max_output_chars: 16_000,
            description: DEFAULT_DESCRIPTION.to_owned(),
        }
    }
}

impl PersistentBashConfig {
    /// Reject settings the tool could not run with.
    ///
    /// # Errors
    ///
    /// Returns a message naming the unusable field.
    pub fn validate(&self) -> Result<(), String> {
        if self.backend_type.trim().is_empty() {
            return Err("tool-bash-persistent: backendType must be non-empty".to_owned());
        }
        if self.timeout_ms == 0 {
            return Err(
                "tool-bash-persistent: timeoutMs must be a positive safe integer".to_owned(),
            );
        }
        if self.max_output_chars == 0 {
            return Err(
                "tool-bash-persistent: maxOutputChars must be a positive safe integer".to_owned(),
            );
        }
        if self.description.trim().is_empty() {
            return Err("tool-bash-persistent: description must be non-empty".to_owned());
        }
        Ok(())
    }
}

/// One owner's live shell plus the per-owner creation lock.
#[derive(Default)]
pub struct PersistentShellRegistry {
    terminals: Arc<TerminalService>,
    backend_type: String,
    live: Mutex<HashMap<String, TerminalSessionId>>,
    creating: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    lifecycle: CancellationToken,
}

impl std::fmt::Debug for PersistentShellRegistry {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let count = self.live.lock().map(|live| live.len()).unwrap_or(0);
        formatter
            .debug_struct("PersistentShellRegistry")
            .field("shells", &count)
            .finish_non_exhaustive()
    }
}

impl PersistentShellRegistry {
    /// Build a registry over one terminal service and backend type.
    #[must_use]
    pub fn new(terminals: Arc<TerminalService>, backend_type: impl Into<String>) -> Self {
        Self {
            terminals,
            backend_type: backend_type.into(),
            live: Mutex::new(HashMap::new()),
            creating: Mutex::new(HashMap::new()),
            lifecycle: CancellationToken::new(),
        }
    }

    /// The terminal service backing this registry.
    #[must_use]
    pub fn terminals(&self) -> &Arc<TerminalService> {
        &self.terminals
    }

    fn live_id(&self, owner: &str) -> Option<TerminalSessionId> {
        self.live
            .lock()
            .ok()
            .and_then(|live| live.get(owner).cloned())
    }

    fn creation_lock(&self, owner: &str) -> Arc<tokio::sync::Mutex<()>> {
        let Ok(mut creating) = self.creating.lock() else {
            return Arc::new(tokio::sync::Mutex::new(()));
        };
        creating
            .entry(owner.to_owned())
            .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
            .clone()
    }

    /// The owner's shell, created on first use.
    ///
    /// # Errors
    ///
    /// Returns `INIT_REJECTED` when the shell cannot be initialized and the
    /// backend's own coded failure otherwise.
    pub async fn get(
        &self,
        owner: &str,
        cwd: PathBuf,
        signal: &CancellationToken,
    ) -> Result<TerminalSessionId, TerminalError> {
        if let Some(id) = self.live_id(owner) {
            return Ok(id);
        }
        let lock = self.creation_lock(owner);
        let _guard = lock.lock().await;
        if let Some(id) = self.live_id(owner) {
            return Ok(id);
        }
        let combined = CancellationToken::new();
        let bridge = combined.clone();
        let upstream = signal.clone();
        let lifecycle = self.lifecycle.clone();
        tokio::spawn(async move {
            tokio::select! {
                () = upstream.cancelled() => bridge.cancel(),
                () = lifecycle.cancelled() => bridge.cancel(),
            }
        });
        let spec = TerminalSpawnSpec::new(self.backend_type.clone(), cwd);
        let spawned = self.terminals.spawn(owner, &spec, &combined);
        let id = match spawned {
            Ok(id) => id,
            Err(error) => {
                self.reset(owner, "persistent bash initialization failed");
                return Err(error);
            }
        };
        if let Ok(mut live) = self.live.lock() {
            live.insert(owner.to_owned(), id.clone());
        }
        // Suppress input echo and history expansion, which would otherwise
        // rewrite `!` sequences or discard the wrapper line before bash parses
        // it. The prompt stays the backend's own.
        let setup = self.terminals.start_send(
            owner,
            &id,
            &TerminalSendRequest {
                text: "stty -echo; set +H".to_owned(),
                submit: true,
                signal: Some(combined.clone()),
            },
        );
        let done = match setup {
            Ok(operation) => operation.done().await,
            Err(error) => {
                self.reset(owner, "persistent bash initialization failed");
                return Err(error);
            }
        };
        match done {
            Ok(result)
                if !result.session_status.is_exited()
                    && result.wait_reason != TerminalWaitReason::Timeout =>
            {
                Ok(id)
            }
            _ => {
                self.reset(owner, "persistent bash initialization failed");
                Err(TerminalError::new(
                    "INIT_REJECTED",
                    "persistent bash shell did not accept initialization",
                ))
            }
        }
    }

    /// Close and forget the owner's shell.
    pub fn reset(&self, owner: &str, reason: &str) {
        let id = self
            .live
            .lock()
            .ok()
            .and_then(|mut live| live.remove(owner));
        if let Some(id) = id {
            let _ = self.terminals.kill(owner, &id, reason);
        }
    }

    /// The owner's shell id and lifecycle, when one exists.
    #[must_use]
    pub fn status(&self, owner: &str) -> Option<(TerminalSessionId, TerminalSessionStatus)> {
        let id = self.live_id(owner)?;
        let status = self.terminals.status(owner, &id)?;
        Some((id, status))
    }

    /// Close every shell this registry owns.
    pub fn dispose(&self) {
        self.lifecycle.cancel();
        let live: Vec<(String, TerminalSessionId)> = self
            .live
            .lock()
            .map(|mut live| live.drain().collect())
            .unwrap_or_default();
        for (owner, id) in live {
            let _ = self
                .terminals
                .kill(&owner, &id, "tool-bash-persistent disposed");
        }
    }
}

struct CommandMarkers {
    start: String,
    end: String,
}

fn markers() -> CommandMarkers {
    let nonce = uuid::Uuid::new_v4();
    CommandMarkers {
        start: format!("__DSH_PERSISTENT_BASH_START_{nonce}__"),
        end: format!("__DSH_PERSISTENT_BASH_END_{nonce}:"),
    }
}

fn quote_for_bash(value: &str) -> String {
    let escaped = value
        .replace('\\', "\\\\")
        .replace('\'', "\\'")
        .replace('\r', "\\r")
        .replace('\n', "\\n");
    format!("$'{escaped}'")
}

fn wrap_command(command: &str, marker: &CommandMarkers) -> String {
    // One physical line: an interactive bash prints PS2 for embedded newlines
    // before executing the buffer, leaking prompts and marker source text.
    format!(
        "printf '%s\\n' {}; eval -- {}; __dsh_persistent_bash_status=$?; printf '%s%s\\n' {} \"$__dsh_persistent_bash_status\"",
        quote_for_bash(&marker.start),
        quote_for_bash(command),
        quote_for_bash(&marker.end),
    )
}

fn trim_trailing_newlines(text: &str) -> String {
    text.trim_end_matches(['\r', '\n']).to_owned()
}

fn strip_leading_newline(text: &str) -> &str {
    text.strip_prefix("\r\n")
        .or_else(|| text.strip_prefix('\n'))
        .unwrap_or(text)
}

#[derive(Debug, PartialEq, Eq)]
struct CapturedOutput {
    text: String,
    incomplete: bool,
    exit_code: Option<i32>,
}

fn command_output(snapshot: &str, marker: &CommandMarkers) -> Option<CapturedOutput> {
    let end = snapshot.rfind(&marker.end)?;
    let rest = &snapshot[end + marker.end.len()..];
    let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
    let exit_code = digits.parse::<i32>().ok()?;
    let start_marker = snapshot[..end].rfind(&marker.start);
    let start = match start_marker {
        Some(index) => index + marker.start.len(),
        None => 0,
    };
    let body = trim_trailing_newlines(strip_leading_newline(&snapshot[start..end]));
    Some(CapturedOutput {
        text: body,
        incomplete: start_marker.is_none(),
        exit_code: Some(exit_code),
    })
}

fn partial_output(
    snapshot: &str,
    marker: &CommandMarkers,
    fallback: &str,
    fallback_truncated: bool,
) -> CapturedOutput {
    if let Some(start_marker) = snapshot.rfind(&marker.start) {
        return CapturedOutput {
            text: trim_trailing_newlines(strip_leading_newline(
                &snapshot[start_marker + marker.start.len()..],
            )),
            incomplete: false,
            exit_code: None,
        };
    }
    let fallback_start = fallback.rfind(&marker.start);
    let after_start = match fallback_start {
        Some(index) => strip_leading_newline(&fallback[index + marker.start.len()..]),
        None => fallback,
    };
    let before_end = match after_start.rfind(&marker.end) {
        Some(index) => &after_start[..index],
        None => after_start,
    };
    CapturedOutput {
        text: trim_trailing_newlines(before_end),
        incomplete: fallback_truncated || fallback_start.is_none(),
        exit_code: None,
    }
}

/// Truncate to `max_chars` characters without splitting a surrogate pair;
/// Rust strings cannot hold half a character, so this is a plain character
/// bound.
fn truncate_plain(content: &str, max_chars: usize) -> String {
    content.chars().take(max_chars).collect()
}

fn maybe_truncate(content: &str, max_output_chars: usize, incomplete: bool) -> String {
    let length = content.chars().count();
    if length <= max_output_chars && !incomplete {
        return content.to_owned();
    }
    if length <= max_output_chars {
        return format!("{content}{TRUNCATED_MESSAGE}");
    }
    format!(
        "{}{TRUNCATED_MESSAGE}",
        truncate_plain(content, max_output_chars)
    )
}

fn append_status_marker(content: &str, marker: Option<&str>) -> String {
    match marker {
        None => content.to_owned(),
        Some(marker) => {
            if content.is_empty() {
                marker.to_owned()
            } else {
                format!("{content}\n{marker}")
            }
        }
    }
}

fn render_captured(output: &CapturedOutput, max_output_chars: usize) -> String {
    let rendered = maybe_truncate(&output.text, max_output_chars, output.incomplete);
    let with_prefix = if output.incomplete && !output.text.is_empty() {
        format!("{LOST_PREFIX_MESSAGE}{rendered}")
    } else {
        rendered
    };
    let marker = output
        .exit_code
        .map(|code| format!("[Command finished with exit code {code}]"));
    append_status_marker(&with_prefix, marker.as_deref())
}

fn render_shell_exit_status(content: &str, exit_code: Option<i32>, signal: Option<&str>) -> String {
    let marker = match (signal, exit_code) {
        (Some(signal), _) => format!("[shell killed by signal: {signal}]"),
        (None, Some(code)) => format!("[shell exited: code {code}]"),
        (None, None) => "[shell exited]".to_owned(),
    };
    append_status_marker(content, Some(&marker))
}

/// The persistent `bash` tool.
pub struct PersistentBashTool {
    config: PersistentBashConfig,
    shells: Arc<PersistentShellRegistry>,
    queues: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
}

impl PersistentBashTool {
    /// Build the tool with the platform's terminal backend.
    ///
    /// The persistent shell speaks bash's command envelope, so the terminal
    /// backend is a real interactive bash whenever one is available — a pty on
    /// Unix, a ConPTY on Windows. A Windows host without an interactive bash
    /// (no WSL launcher on `PATH`) keeps the state-carry backend: each command
    /// then runs in a fresh `bash -c` that carries the working directory and
    /// exported environment across calls, and functions, aliases, and
    /// non-exported variables do not survive. That is the documented
    /// degradation, and it is reported as such rather than disguised as a pty.
    ///
    /// # Errors
    ///
    /// Returns the configuration validation message.
    pub fn new(config: PersistentBashConfig) -> Result<Self, String> {
        let terminals = Arc::new(TerminalService::new());
        match dsh_terminal::interactive_bash() {
            Some(launcher) => {
                let _ = terminals.register_backend(Arc::new(PtyBackend::from_launcher(&launcher)));
            }
            None => {
                let _ = terminals.register_backend(Arc::new(StateCarryBackend::named("shell")));
            }
        }
        let _ = terminals.register_backend(Arc::new(StateCarryBackend::named("pipe")));
        Self::with_service(config, terminals)
    }

    /// Build the tool over an externally composed terminal service.
    ///
    /// # Errors
    ///
    /// Returns the configuration validation message.
    pub fn with_service(
        config: PersistentBashConfig,
        terminals: Arc<TerminalService>,
    ) -> Result<Self, String> {
        config.validate()?;
        let shells = Arc::new(PersistentShellRegistry::new(
            terminals,
            config.backend_type.clone(),
        ));
        Ok(Self {
            config,
            shells,
            queues: Mutex::new(HashMap::new()),
        })
    }

    /// The shell registry, exposed for teardown.
    #[must_use]
    pub fn shells(&self) -> &Arc<PersistentShellRegistry> {
        &self.shells
    }

    fn queue(&self, owner: &str) -> Arc<tokio::sync::Mutex<()>> {
        let Ok(mut queues) = self.queues.lock() else {
            return Arc::new(tokio::sync::Mutex::new(()));
        };
        queues
            .entry(owner.to_owned())
            .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
            .clone()
    }

    async fn retained_scrollback(
        &self,
        owner: &str,
        id: &str,
        latest: Option<dsh_terminal::TerminalReadResult>,
    ) -> (String, bool) {
        let latest = match latest {
            Some(latest) => latest,
            None => match self.shells.terminals().read(
                owner,
                id,
                TerminalReadRequest {
                    offset: 0,
                    count: SCROLLBACK_PAGE_LINES,
                },
            ) {
                Ok(latest) => latest,
                Err(_) => return (String::new(), false),
            },
        };
        let mut pages: Vec<String> = if latest.text.is_empty() {
            Vec::new()
        } else {
            vec![latest.text.clone()]
        };
        let mut offset = latest.line_end;
        let mut truncated = latest.truncated;
        loop {
            if offset >= latest.total_lines {
                break;
            }
            let Ok(page) = self.shells.terminals().read(
                owner,
                id,
                TerminalReadRequest {
                    offset,
                    count: SCROLLBACK_PAGE_LINES,
                },
            ) else {
                break;
            };
            truncated |= page.truncated;
            if !page.text.is_empty() {
                pages.insert(0, page.text.clone());
            }
            if page.text.is_empty() || page.line_end <= offset {
                break;
            }
            if page.line_end >= page.total_lines {
                break;
            }
            offset = page.line_end;
        }
        (pages.join("\n"), truncated)
    }

    async fn respond_to_session_exit(
        &self,
        owner: &str,
        id: &str,
        status: &TerminalSessionStatus,
        marker: &CommandMarkers,
        fallback: &str,
        fallback_truncated: bool,
    ) -> String {
        let (snapshot, _) = self.retained_scrollback(owner, id, None).await;
        self.shells.reset(owner, "persistent bash shell exited");
        let partial = partial_output(&snapshot, marker, fallback, fallback_truncated);
        let rendered = render_captured(&partial, self.config.max_output_chars);
        let (exit_code, signal) = match status {
            TerminalSessionStatus::Exited { exit_code, signal } => (*exit_code, signal.clone()),
            TerminalSessionStatus::Running => (None, None),
        };
        let head = render_shell_exit_status(&rendered, exit_code, signal.as_deref());
        [head, SHELL_RESET_MESSAGE.to_owned()]
            .into_iter()
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>()
            .join("\n")
    }

    async fn execute_command(
        &self,
        owner: &str,
        cwd: PathBuf,
        command: &str,
        upstream: &CancellationToken,
    ) -> Result<String, ToolError> {
        let command_token = CancellationToken::new();
        let timed_out = Arc::new(AtomicBool::new(false));
        {
            let token = command_token.clone();
            let flag = timed_out.clone();
            let timeout = self.config.timeout_ms;
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_millis(timeout)).await;
                flag.store(true, Ordering::Release);
                token.cancel();
            });
        }
        {
            let token = command_token.clone();
            let upstream = upstream.clone();
            tokio::spawn(async move {
                upstream.cancelled().await;
                token.cancel();
            });
        }
        let id = match self.shells.get(owner, cwd, &command_token).await {
            Ok(id) => id,
            Err(error) => {
                // Initialization owns rollback; only this caller's
                // cancellation becomes ABORTED.
                if upstream.is_cancelled() {
                    return Err(ToolError::new("ABORTED", "tool call aborted"));
                }
                return Err(ToolError::new(error.code, error.message));
            }
        };
        let marker = markers();
        let wrapped = wrap_command(command, &marker);
        let mut first = true;
        let mut fallback = String::new();
        let mut fallback_truncated = false;

        loop {
            // The shell may flip to exited between iterations (a fast `exit`
            // can settle the previous send while its exit event is in flight).
            if let Some(status) = self.shells.terminals().status(owner, &id) {
                if status.is_exited() {
                    return Ok(self
                        .respond_to_session_exit(
                            owner,
                            &id,
                            &status,
                            &marker,
                            &fallback,
                            fallback_truncated,
                        )
                        .await);
                }
            }
            let operation = match self.shells.terminals().start_send(
                owner,
                &id,
                &TerminalSendRequest {
                    text: if first {
                        wrapped.clone()
                    } else {
                        String::new()
                    },
                    submit: first,
                    signal: Some(command_token.clone()),
                },
            ) {
                Ok(operation) => operation,
                Err(error) => {
                    self.shells.reset(owner, "persistent bash send failed");
                    return Err(ToolError::new(error.code, error.message));
                }
            };
            first = false;
            let result = match operation.done().await {
                Ok(result) => result,
                Err(error) => {
                    self.shells.reset(owner, "persistent bash send failed");
                    return Err(ToolError::new(error.code, error.message));
                }
            };
            let incremental = operation.read_output();
            fallback = if incremental.delta.is_empty() {
                result.viewport.clone()
            } else {
                format!("{fallback}{}", incremental.delta)
            };
            fallback_truncated |= incremental.truncated || result.truncated;
            let latest = self.shells.terminals().read(
                owner,
                &id,
                TerminalReadRequest {
                    offset: 0,
                    count: SCROLLBACK_PAGE_LINES,
                },
            );
            let latest_page = latest.clone().unwrap_or_default();
            if command_token.is_cancelled() {
                if timed_out.load(Ordering::Acquire) {
                    let (snapshot, _) = self.retained_scrollback(owner, &id, latest.ok()).await;
                    let partial = partial_output(&snapshot, &marker, &fallback, fallback_truncated);
                    let rendered = render_captured(&partial, self.config.max_output_chars);
                    self.shells
                        .reset(owner, "persistent bash command timed out");
                    let seconds = ((self.config.timeout_ms as f64) / 1000.0).round() as i64;
                    return Ok([
                        format!("Your command timed out after {seconds} seconds or experienced an OOM error. Below is partial output:"),
                        append_status_marker(&rendered, Some(TIMEOUT_STATUS_MARKER)),
                        SHELL_RESET_MESSAGE.to_owned(),
                    ]
                    .join("\n"));
                }
                self.shells.reset(owner, "persistent bash command aborted");
                return Err(ToolError::new("ABORTED", "tool call aborted"));
            }
            let latest = latest_page;
            if latest.text.contains(&marker.end) {
                let (snapshot, _) = self
                    .retained_scrollback(owner, &id, Some(latest.clone()))
                    .await;
                if let Some(complete) = command_output(&snapshot, &marker) {
                    return Ok(render_captured(&complete, self.config.max_output_chars));
                }
            }
            if result.session_status.is_exited() {
                return Ok(self
                    .respond_to_session_exit(
                        owner,
                        &id,
                        &result.session_status,
                        &marker,
                        &fallback,
                        fallback_truncated,
                    )
                    .await);
            }
            if result.wait_reason == TerminalWaitReason::StdinRead {
                let (snapshot, _) = self
                    .retained_scrollback(owner, &id, Some(latest.clone()))
                    .await;
                let partial = partial_output(&snapshot, &marker, &fallback, fallback_truncated);
                return Ok(render_captured(&partial, self.config.max_output_chars));
            }
            tokio::time::sleep(Duration::from_millis(POLL_INTERVAL_MS)).await;
        }
    }
}

#[async_trait::async_trait]
impl Tool for PersistentBashTool {
    fn name(&self) -> &str {
        "bash"
    }

    fn description(&self) -> &str {
        &self.config.description
    }

    fn parameters(&self) -> Value {
        object_schema(
            &[(
                "command",
                json!({
                    "type": "string",
                    "description": "The bash command to run. Relative path is preferred in the command.",
                }),
            )],
            &["command"],
        )
    }

    fn output_schema(&self) -> Value {
        json!({"type": "string"})
    }

    async fn execute(
        &self,
        arguments: &Value,
        context: &ToolContext,
    ) -> Result<ToolOutput, ToolError> {
        let command = arguments
            .get("command")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        if command.trim().is_empty() {
            return Err(ToolError::new(
                "INVALID_ARGS",
                "invalid arguments: command must be a non-empty string",
            ));
        }
        let Some(owner) = context.session_id.clone() else {
            return Err(ToolError::new(
                "TOOL_CONTEXT_UNAVAILABLE",
                "bash requires an owning agent session",
            ));
        };
        if context.signal.is_cancelled() {
            return Err(ToolError::new("ABORTED", "tool call aborted"));
        }
        let queue = self.queue(&owner);
        let _guard = queue.lock().await;
        if context.signal.is_cancelled() {
            return Err(ToolError::new("ABORTED", "tool call aborted"));
        }
        let text = self
            .execute_command(
                &owner,
                context.working_dir.clone(),
                &command,
                &context.signal,
            )
            .await?;
        Ok(ToolOutput::new(
            Value::String(text.clone()),
            vec![json!({"type": "text", "text": text})],
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_validation_names_the_field() {
        let error = PersistentBashConfig {
            backend_type: " ".to_owned(),
            ..PersistentBashConfig::default()
        }
        .validate()
        .unwrap_err();
        assert_eq!(error, "tool-bash-persistent: backendType must be non-empty");
        let error = PersistentBashConfig {
            timeout_ms: 0,
            ..PersistentBashConfig::default()
        }
        .validate()
        .unwrap_err();
        assert_eq!(
            error,
            "tool-bash-persistent: timeoutMs must be a positive safe integer"
        );
        let error = PersistentBashConfig {
            max_output_chars: 0,
            ..PersistentBashConfig::default()
        }
        .validate()
        .unwrap_err();
        assert_eq!(
            error,
            "tool-bash-persistent: maxOutputChars must be a positive safe integer"
        );
        let error = PersistentBashConfig {
            description: " ".to_owned(),
            ..PersistentBashConfig::default()
        }
        .validate()
        .unwrap_err();
        assert_eq!(error, "tool-bash-persistent: description must be non-empty");
    }

    #[test]
    fn markers_are_unique_per_command() {
        let first = markers();
        let second = markers();
        assert!(first.start.starts_with("__DSH_PERSISTENT_BASH_START_"));
        assert!(first.start.ends_with("__"));
        assert!(first.end.starts_with("__DSH_PERSISTENT_BASH_END_"));
        assert!(first.end.ends_with(':'));
        assert_ne!(first.start, second.start);
    }

    #[test]
    fn the_wrapper_stays_on_one_physical_line() {
        let marker = markers();
        let wrapped = wrap_command("echo a; echo b", &marker);
        assert!(!wrapped.contains('\n'));
        assert!(wrapped.contains("eval -- $'echo a; echo b'"));
        assert!(wrapped.contains(&quote_for_bash(&marker.start)));
        assert!(wrapped.contains("__dsh_persistent_bash_status=$?"));
    }

    #[test]
    fn quoting_escapes_backslashes_quotes_and_newlines() {
        assert_eq!(quote_for_bash("a'b\\c\nd"), "$'a\\'b\\\\c\\nd'");
    }

    #[test]
    fn extracts_output_and_exit_code_between_the_markers() {
        let marker = CommandMarkers {
            start: "__START__".to_owned(),
            end: "__END__:".to_owned(),
        };
        let snapshot = "prompt\n__START__\nhello\n__END__:7\nprompt";
        let captured = command_output(snapshot, &marker).expect("captured");
        assert_eq!(captured.text, "hello");
        assert_eq!(captured.exit_code, Some(7));
        assert!(!captured.incomplete);
        // A missing start marker still recovers, flagged incomplete.
        let torn = command_output("hello\n__END__:0\n", &marker).expect("captured");
        assert_eq!(torn.text, "hello");
        assert!(torn.incomplete);
    }

    #[test]
    fn renders_command_exit_and_shell_exit_markers() {
        let output = CapturedOutput {
            text: "hello".to_owned(),
            incomplete: false,
            exit_code: Some(0),
        };
        assert_eq!(
            render_captured(&output, 100),
            "hello\n[Command finished with exit code 0]"
        );
        let silent = CapturedOutput {
            text: String::new(),
            incomplete: false,
            exit_code: Some(7),
        };
        assert_eq!(
            render_captured(&silent, 100),
            "[Command finished with exit code 7]"
        );
        assert_eq!(
            render_shell_exit_status("hello", Some(9), None),
            "hello\n[shell exited: code 9]"
        );
        assert_eq!(
            render_shell_exit_status("", None, Some("SIGTERM")),
            "[shell killed by signal: SIGTERM]"
        );
        assert_eq!(render_shell_exit_status("", None, None), "[shell exited]");
    }

    #[test]
    fn clipping_marks_the_omission_and_keeps_the_prefix_notice() {
        let long = CapturedOutput {
            text: "x".repeat(50),
            incomplete: false,
            exit_code: Some(0),
        };
        let rendered = render_captured(&long, 10);
        assert!(rendered.starts_with(&"x".repeat(10)));
        assert!(rendered.contains("<response clipped>"));
        let incomplete = CapturedOutput {
            text: "tail".to_owned(),
            incomplete: true,
            exit_code: None,
        };
        let rendered = render_captured(&incomplete, 100);
        assert!(rendered.starts_with("<response clipped>"));
        assert!(rendered.contains("beginning of this command output was dropped"));
    }

    #[test]
    fn partial_output_falls_back_to_the_incremental_read() {
        let marker = CommandMarkers {
            start: "__START__".to_owned(),
            end: "__END__:".to_owned(),
        };
        let partial = partial_output("no markers here", &marker, "__START__\nbody\n", false);
        assert_eq!(partial.text, "body");
        assert!(!partial.incomplete);
        let lost = partial_output("", &marker, "orphan", true);
        assert_eq!(lost.text, "orphan");
        assert!(lost.incomplete);
    }
}
