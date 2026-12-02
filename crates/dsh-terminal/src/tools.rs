//! Model-facing persistent terminal tools.
//!
//! Ports `@deepseek-ai/dsh-tool-terminal`: the six tools (`terminal_open`,
//! `terminal_send`, `terminal_read`, `terminal_signal`, `terminal_close`,
//! `terminal_list`), their owner isolation (the calling Agent), the bounded
//! single-text results, and the exact model-facing renderings.

use std::sync::Arc;

use dsh_tools::{Tool, ToolContext, ToolError, ToolOutput};
use serde_json::{Value, json};

use crate::{
    TerminalError, TerminalReadRequest, TerminalSendRequest, TerminalService, TerminalSignal,
    TerminalSnapshot, TerminalSpawnSpec, TerminalWaitReason,
};

/// Default cap for one complete model-facing terminal result.
pub const DEFAULT_MAX_RESULT_BYTES: usize = 256 * 1024;

/// Smallest cap that preserves registry-issued terminal ids in creation
/// acknowledgements.
pub const MIN_MAX_RESULT_BYTES: usize = 64;

/// The marker appended when a result is cut.
const TRUNCATED: &str = "\n[output truncated]";

/// Model-facing terminal tool configuration.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TerminalConfig {
    /// Expose `run_in_background` and accept background sends.
    pub enable_run_in_background: bool,
    /// Maximum UTF-8 bytes in one complete terminal result.
    pub max_result_bytes: usize,
}

impl Default for TerminalConfig {
    fn default() -> Self {
        Self {
            enable_run_in_background: true,
            max_result_bytes: DEFAULT_MAX_RESULT_BYTES,
        }
    }
}

impl TerminalConfig {
    /// Validate the configuration, failing loud like the oracle.
    ///
    /// # Errors
    ///
    /// Returns the deployment diagnostic for an unusable result cap.
    pub fn validate(self) -> Result<Self, String> {
        if self.max_result_bytes < MIN_MAX_RESULT_BYTES {
            return Err(format!(
                "tool-terminal: maxResultBytes must be a safe integer of at least {MIN_MAX_RESULT_BYTES}"
            ));
        }
        Ok(self)
    }
}

fn byte_length(text: &str) -> usize {
    text.len()
}

/// Retain the first `max_bytes` of `text` on a UTF-8 boundary.
fn retain_head(text: &str, max_bytes: usize) -> String {
    if byte_length(text) <= max_bytes {
        return text.to_owned();
    }
    let mut end = max_bytes;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_owned()
}

/// Retain the last `max_bytes` of `text` on a UTF-8 boundary.
fn retain_tail(text: &str, max_bytes: usize) -> String {
    if byte_length(text) <= max_bytes {
        return text.to_owned();
    }
    let mut start = text.len() - max_bytes;
    while start < text.len() && !text.is_char_boundary(start) {
        start += 1;
    }
    text[start..].to_owned()
}

/// Bound one complete terminal acknowledgement while preserving UTF-8 cuts.
#[must_use]
pub fn bound_terminal_text(text: &str, max_bytes: usize) -> String {
    if byte_length(text) <= max_bytes {
        return text.to_owned();
    }
    let marker_bytes = byte_length(TRUNCATED);
    if marker_bytes >= max_bytes {
        return retain_tail(TRUNCATED, max_bytes);
    }
    format!("{}{TRUNCATED}", retain_head(text, max_bytes - marker_bytes))
}

fn fit_with_suffix(content: &str, suffix: &str, max_bytes: usize) -> String {
    let fixed_bytes = byte_length(suffix);
    if fixed_bytes >= max_bytes {
        return retain_tail(suffix, max_bytes);
    }
    format!("{}{suffix}", retain_tail(content, max_bytes - fixed_bytes))
}

fn fit_with_prefix(prefix: &str, content: &str, max_bytes: usize) -> String {
    let fixed = format!("{prefix}{TRUNCATED}");
    let fixed_bytes = byte_length(&fixed);
    if fixed_bytes >= max_bytes {
        return retain_head(&fixed, max_bytes);
    }
    format!(
        "{prefix}{}{TRUNCATED}",
        retain_tail(content, max_bytes - fixed_bytes)
    )
}

fn bound_body_with_suffix(
    content: &str,
    metadata: &str,
    upstream_truncated: bool,
    max_bytes: usize,
) -> String {
    let suffix = format!(
        "{metadata}{}",
        if upstream_truncated { TRUNCATED } else { "" }
    );
    let complete = format!("{content}{suffix}");
    if byte_length(&complete) <= max_bytes {
        return complete;
    }
    fit_with_suffix(content, &format!("{metadata}{TRUNCATED}"), max_bytes)
}

/// The wire name of one wait reason.
#[must_use]
pub fn wait_reason_name(reason: TerminalWaitReason) -> &'static str {
    match reason {
        TerminalWaitReason::StdinRead => "stdin_read",
        TerminalWaitReason::SessionExit => "session_exit",
        TerminalWaitReason::Timeout => "timeout",
        TerminalWaitReason::InferredIdle => "inferred_idle",
    }
}

fn status_value(snapshot: &TerminalSnapshot) -> Value {
    match &snapshot.status {
        crate::TerminalSessionStatus::Running => json!({"kind": "running"}),
        crate::TerminalSessionStatus::Exited { exit_code, signal } => json!({
            "kind": "exited",
            "exitCode": exit_code,
            "signal": signal,
        }),
    }
}

fn status_text(snapshot_status: &Value) -> String {
    if snapshot_status["kind"] == "running" {
        return "running".to_owned();
    }
    let code = match &snapshot_status["exitCode"] {
        Value::Null => "null".to_owned(),
        other => other.to_string(),
    };
    let signal = match &snapshot_status["signal"] {
        Value::Null => "null".to_owned(),
        Value::String(text) => text.clone(),
        other => other.to_string(),
    };
    format!("exited code={code} signal={signal}")
}

/// Render one created session and its bounded startup output.
#[must_use]
pub fn render_spawn(snapshot: &TerminalSnapshot, motd: &str, max_bytes: usize) -> String {
    let label = match &snapshot.name {
        Some(name) => format!("{} ({name})", snapshot.session_id),
        None => snapshot.session_id.clone(),
    };
    let prefix = format!(
        "started terminal session {label} [type: {}]\n",
        snapshot.backend_type
    );
    let motd = if motd.is_empty() {
        "(no startup output)"
    } else {
        motd
    };
    let complete = format!("{prefix}{motd}");
    if byte_length(&complete) <= max_bytes {
        complete
    } else {
        fit_with_prefix(&prefix, motd, max_bytes)
    }
}

/// Render one settled interactive send.
#[must_use]
pub fn render_send(
    viewport: &str,
    wait_reason: TerminalWaitReason,
    session_status: &Value,
    upstream_truncated: bool,
    max_bytes: usize,
) -> String {
    let output = if viewport.is_empty() {
        "(no new output)"
    } else {
        viewport
    };
    let metadata = format!(
        "\n[wait: {}]\n[session: {}]",
        wait_reason_name(wait_reason),
        status_text(session_status)
    );
    bound_body_with_suffix(output, &metadata, upstream_truncated, max_bytes)
}

/// Render one bounded historical page.
#[must_use]
pub fn render_read(
    text: &str,
    total_lines: u64,
    line_begin: u64,
    line_end: u64,
    upstream_truncated: bool,
    max_bytes: usize,
) -> String {
    let output = if text.is_empty() {
        "(no retained output)"
    } else {
        text
    };
    let metadata = format!("\n[lines: {line_begin}-{line_end} of {total_lines}]");
    bound_body_with_suffix(output, &metadata, upstream_truncated, max_bytes)
}

/// Render owner-visible live sessions.
#[must_use]
pub fn render_list(sessions: &[TerminalSnapshot], max_bytes: usize) -> String {
    if sessions.is_empty() {
        return "(no terminal sessions)".to_owned();
    }
    let text = sessions
        .iter()
        .map(|session| {
            let name = session
                .name
                .as_ref()
                .map(|name| format!(" ({name})"))
                .unwrap_or_default();
            let pid = session
                .pid
                .map(|pid| format!(" pid={pid}"))
                .unwrap_or_default();
            format!(
                "{}{name} [{}] {}{pid}",
                session.session_id,
                session.backend_type,
                status_text(&status_value(session)),
            )
        })
        .collect::<Vec<_>>()
        .join("\n");
    bound_body_with_suffix(&text, "", false, max_bytes)
}

/// The shared tool state.
pub struct TerminalTools {
    service: Arc<TerminalService>,
    config: TerminalConfig,
}

impl std::fmt::Debug for TerminalTools {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("TerminalTools")
            .field("config", &self.config)
            .finish_non_exhaustive()
    }
}

impl TerminalTools {
    /// Build the shared tool state with the shipped configuration.
    #[must_use]
    pub fn new(service: Arc<TerminalService>) -> Self {
        Self {
            service,
            config: TerminalConfig::default(),
        }
    }

    /// Build the shared tool state with an explicit configuration.
    ///
    /// # Errors
    ///
    /// Returns the deployment diagnostic for an unusable result cap.
    pub fn with_config(
        service: Arc<TerminalService>,
        config: TerminalConfig,
    ) -> Result<Self, String> {
        Ok(Self {
            service,
            config: config.validate()?,
        })
    }

    /// The configuration these tools run with.
    #[must_use]
    pub fn config(&self) -> TerminalConfig {
        self.config
    }

    /// The service the tools act through.
    #[must_use]
    pub fn service(&self) -> &Arc<TerminalService> {
        &self.service
    }

    fn owner(context: &ToolContext) -> Result<String, ToolError> {
        context
            .agent_id
            .clone()
            .or_else(|| context.session_id.clone())
            .ok_or_else(|| {
                ToolError::new(
                    "TOOL_CONTEXT_UNAVAILABLE",
                    "terminal tools require an initiating agent",
                )
            })
    }

    fn max_bytes(&self) -> usize {
        self.config.max_result_bytes
    }
}

fn text_content(text: String) -> Vec<Value> {
    vec![json!({"type": "text", "text": text})]
}

fn session_id_arg(arguments: &Value) -> Result<String, ToolError> {
    let id = arguments
        .get("sessionId")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if id.is_empty() {
        return Err(ToolError::new(
            "INVALID_ARGS",
            "sessionId must be a non-empty string",
        ));
    }
    Ok(id.to_owned())
}

fn integer_argument(arguments: &Value, key: &str) -> Option<u64> {
    arguments.get(key).and_then(Value::as_u64)
}

fn error_value(error: TerminalError) -> ToolError {
    ToolError::new(error.code, error.message)
}

/// The `terminal_open` tool.
pub struct TerminalOpenTool {
    tools: Arc<TerminalTools>,
}

impl TerminalOpenTool {
    /// Build the tool over one shared surface.
    #[must_use]
    pub fn new(tools: Arc<TerminalTools>) -> Self {
        Self { tools }
    }
}

#[async_trait::async_trait]
impl Tool for TerminalOpenTool {
    fn name(&self) -> &str {
        "terminal_open"
    }

    fn description(&self) -> &str {
        "Create a persistent, owner-isolated terminal session from a registered backend type. \
         Use this for shell or REPL state that must survive across tool calls."
    }

    fn parameters(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "type": {
                    "type": "string",
                    "description": "Registered terminal backend type, usually \"shell\"."
                },
                "name": {
                    "type": "string",
                    "description": "Optional owner-local display name such as \"main\" or \"gdb\"."
                },
                "cwd": {
                    "type": "string",
                    "description": "Initial working directory, relative to the Session current directory when not absolute."
                }
            },
            "required": ["type"]
        })
    }

    fn output_schema(&self) -> Value {
        json!({
            "type": "object",
            "additionalProperties": false,
            "properties": {
                "sessionId": {"type": "string"},
                "name": {"type": "string"},
                "type": {"type": "string"},
                "pid": {"type": "integer"},
                "status": session_status_schema(),
                "motd": {"type": "string"}
            },
            "required": ["sessionId", "type", "status", "motd"]
        })
    }

    async fn execute(
        &self,
        arguments: &Value,
        context: &ToolContext,
    ) -> Result<ToolOutput, ToolError> {
        let backend_type = arguments
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if backend_type.is_empty() {
            return Err(ToolError::new(
                "INVALID_ARGS",
                "type must be a non-empty string",
            ));
        }
        let owner = TerminalTools::owner(context)?;
        let mut spec = TerminalSpawnSpec::new(backend_type, context.working_dir.clone());
        spec.name = arguments
            .get("name")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned);
        if let Some(cwd) = arguments.get("cwd").and_then(Value::as_str) {
            spec.cwd = context.working_dir.join(cwd);
        }
        let (session_id, snapshot) = self
            .tools
            .service
            .spawn_session(&owner, &spec, &context.signal)
            .map_err(error_value)?;
        let motd = self
            .tools
            .service
            .read(
                &owner,
                &session_id,
                TerminalReadRequest {
                    offset: 0,
                    count: 500,
                },
            )
            .map(|read| read.text)
            .unwrap_or_default();
        let mut value = json!({
            "sessionId": snapshot.session_id,
            "type": snapshot.backend_type,
            "status": status_value(&snapshot),
            "motd": motd,
        });
        if let Some(name) = &snapshot.name {
            value["name"] = Value::String(name.clone());
        }
        if let Some(pid) = snapshot.pid {
            value["pid"] = json!(pid);
        }
        let rendered = render_spawn(&snapshot, &motd, self.tools.max_bytes());
        Ok(ToolOutput::new(value, text_content(rendered)))
    }
}

/// The `terminal_send` tool.
pub struct TerminalSendTool {
    tools: Arc<TerminalTools>,
    description: String,
}

impl TerminalSendTool {
    /// Build the tool over one shared surface.
    #[must_use]
    pub fn new(tools: Arc<TerminalTools>) -> Self {
        let background = tools.config.enable_run_in_background;
        let description =
            "Send text to a persistent terminal. By default Enter is submitted and the call waits \
             for a prompt, stdin wait, output silence, timeout, or session exit."
                .to_owned()
                + if background {
                    " Background mode returns a job id for job_output/job_kill."
                } else {
                    ""
                };
        Self { tools, description }
    }
}

#[async_trait::async_trait]
impl Tool for TerminalSendTool {
    fn name(&self) -> &str {
        "terminal_send"
    }

    fn description(&self) -> &str {
        &self.description
    }

    fn parameters(&self) -> Value {
        let mut properties = serde_json::Map::new();
        properties.insert(
            "sessionId".to_owned(),
            json!({
                "type": "string",
                "description": "Terminal session id returned by terminal_open or terminal_list."
            }),
        );
        properties.insert(
            "text".to_owned(),
            json!({"type": "string", "description": "UTF-8 text to write to the terminal."}),
        );
        properties.insert(
            "submit".to_owned(),
            json!({
                "type": "boolean",
                "description": "Submit Enter after text (default true). Set false for control characters or incomplete REPL input."
            }),
        );
        if self.tools.config.enable_run_in_background {
            properties.insert(
                "run_in_background".to_owned(),
                json!({
                    "type": "boolean",
                    "description": "Return a job id immediately; collect with job_output or stop with job_kill."
                }),
            );
        }
        json!({
            "type": "object",
            "properties": properties,
            "required": ["sessionId", "text"]
        })
    }

    fn output_schema(&self) -> Value {
        json!({"oneOf": [
            {
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "kind": {"type": "string", "const": "background"},
                    "jobId": {"type": "string"}
                },
                "required": ["kind", "jobId"]
            },
            {
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "kind": {"type": "string", "const": "foreground"},
                    "viewport": {"type": "string"},
                    "waitReason": {
                        "type": "string",
                        "enum": ["stdin_read", "inferred_idle", "timeout", "session_exit"]
                    },
                    "sessionStatus": session_status_schema(),
                    "truncated": {"type": "boolean"}
                },
                "required": ["kind", "viewport", "waitReason", "sessionStatus", "truncated"]
            }
        ]})
    }

    async fn execute(
        &self,
        arguments: &Value,
        context: &ToolContext,
    ) -> Result<ToolOutput, ToolError> {
        let owner = TerminalTools::owner(context)?;
        let session_id = session_id_arg(arguments)?;
        let submit = arguments
            .get("submit")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        if arguments.get("run_in_background").and_then(Value::as_bool) == Some(true) {
            if !self.tools.config.enable_run_in_background {
                return Err(ToolError::new(
                    "INVALID_ARGS",
                    "run_in_background is disabled by tool-terminal configuration (enableRunInBackground: false)",
                ));
            }
            return Err(ToolError::new(
                "TOOL_CONTEXT_UNAVAILABLE",
                "background terminal sends require @deepseek-ai/dsh-jobs and @deepseek-ai/dsh-tool-jobs",
            ));
        }
        let text = arguments
            .get("text")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let operation = self
            .tools
            .service
            .start_send(
                &owner,
                &session_id,
                &TerminalSendRequest {
                    text: text.to_owned(),
                    submit,
                    signal: Some(context.signal.clone()),
                },
            )
            .map_err(error_value)?;
        let result = operation.done().await.map_err(error_value)?;
        if context.signal.is_cancelled() {
            return Err(ToolError::new("ABORTED", "terminal send aborted"));
        }
        let (_, snapshot) = {
            let sessions = self.tools.service.list(&owner);
            let status = sessions
                .iter()
                .find(|snapshot| snapshot.session_id == session_id)
                .map(|snapshot| snapshot.status.clone())
                .unwrap_or(crate::TerminalSessionStatus::Exited {
                    exit_code: None,
                    signal: None,
                });
            (
                (),
                TerminalSnapshot {
                    session_id: session_id.clone(),
                    owner: owner.clone(),
                    name: None,
                    backend_type: String::new(),
                    pid: None,
                    status,
                },
            )
        };
        let session_status = status_value(&snapshot);
        let value = json!({
            "kind": "foreground",
            "viewport": result.viewport,
            "waitReason": wait_reason_name(result.wait_reason),
            "sessionStatus": session_status,
            "truncated": result.truncated,
        });
        let rendered = render_send(
            result.viewport.as_str(),
            result.wait_reason,
            &session_status,
            result.truncated,
            self.tools.max_bytes(),
        );
        Ok(ToolOutput::new(value, text_content(rendered)))
    }
}

/// The `terminal_read` tool.
pub struct TerminalReadTool {
    tools: Arc<TerminalTools>,
}

impl TerminalReadTool {
    /// Build the tool over one shared surface.
    #[must_use]
    pub fn new(tools: Arc<TerminalTools>) -> Self {
        Self { tools }
    }
}

#[async_trait::async_trait]
impl Tool for TerminalReadTool {
    fn name(&self) -> &str {
        "terminal_read"
    }

    fn description(&self) -> &str {
        "Read a bounded page of retained output from a persistent terminal without sending input."
    }

    fn parameters(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "sessionId": {"type": "string", "description": "Terminal session id."},
                "offset": {"type": "number", "description": "Newest-relative line offset (default 0)."},
                "count": {"type": "number", "description": "Requested line count (default 500; backend caps apply)."}
            },
            "required": ["sessionId"]
        })
    }

    fn output_schema(&self) -> Value {
        json!({
            "type": "object",
            "additionalProperties": false,
            "properties": {
                "text": {"type": "string"},
                "totalLines": {"type": "integer"},
                "lineBegin": {"type": "integer"},
                "lineEnd": {"type": "integer"},
                "truncated": {"type": "boolean"}
            },
            "required": ["text", "totalLines", "lineBegin", "lineEnd", "truncated"]
        })
    }

    async fn execute(
        &self,
        arguments: &Value,
        context: &ToolContext,
    ) -> Result<ToolOutput, ToolError> {
        let owner = TerminalTools::owner(context)?;
        let session_id = session_id_arg(arguments)?;
        let offset = integer_argument(arguments, "offset").unwrap_or(0);
        let count = integer_argument(arguments, "count").unwrap_or(500);
        let result = self
            .tools
            .service
            .read(
                &owner,
                &session_id,
                TerminalReadRequest {
                    offset,
                    count: usize::try_from(count).unwrap_or(usize::MAX),
                },
            )
            .map_err(error_value)?;
        let value = json!({
            "text": result.text,
            "totalLines": result.total_lines,
            "lineBegin": result.line_begin,
            "lineEnd": result.line_end,
            "truncated": result.truncated,
        });
        let rendered = render_read(
            result.text.as_str(),
            result.total_lines,
            result.line_begin,
            result.line_end,
            result.truncated,
            self.tools.max_bytes(),
        );
        Ok(ToolOutput::new(value, text_content(rendered)))
    }
}

/// The `terminal_signal` tool.
pub struct TerminalSignalTool {
    tools: Arc<TerminalTools>,
}

impl TerminalSignalTool {
    /// Build the tool over one shared surface.
    #[must_use]
    pub fn new(tools: Arc<TerminalTools>) -> Self {
        Self { tools }
    }
}

#[async_trait::async_trait]
impl Tool for TerminalSignalTool {
    fn name(&self) -> &str {
        "terminal_signal"
    }

    fn description(&self) -> &str {
        "Send an allowed signal to the current foreground process group of a persistent terminal."
    }

    fn parameters(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "sessionId": {"type": "string", "description": "Terminal session id."},
                "signal": {
                    "type": "string",
                    "enum": ["SIGINT", "SIGTERM", "SIGKILL", "SIGTSTP", "SIGHUP"],
                    "description": "Signal to deliver. Shell-targeted SIGKILL is rejected; use terminal_close."
                }
            },
            "required": ["sessionId", "signal"]
        })
    }

    fn output_schema(&self) -> Value {
        json!({
            "type": "object",
            "additionalProperties": false,
            "properties": {
                "delivered": {"type": "boolean", "const": true},
                "targetPgid": {"type": "integer"}
            },
            "required": ["delivered", "targetPgid"]
        })
    }

    async fn execute(
        &self,
        arguments: &Value,
        context: &ToolContext,
    ) -> Result<ToolOutput, ToolError> {
        let owner = TerminalTools::owner(context)?;
        let session_id = session_id_arg(arguments)?;
        let raw = arguments
            .get("signal")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let Some(signal) = TerminalSignal::parse(raw) else {
            return Err(ToolError::new(
                "INVALID_ARGS",
                format!(
                    "signal must be one of SIGINT, SIGTERM, SIGKILL, SIGTSTP, SIGHUP (got {raw:?})"
                ),
            ));
        };
        let result = self
            .tools
            .service
            .signal(&owner, &session_id, signal)
            .map_err(error_value)?;
        let value = json!({"delivered": true, "targetPgid": result.target_pgid});
        let rendered = format!(
            "delivered {} to foreground process group {}",
            signal.as_str(),
            result.target_pgid
        );
        Ok(ToolOutput::new(value, text_content(rendered)))
    }
}

/// The `terminal_close` tool.
pub struct TerminalCloseTool {
    tools: Arc<TerminalTools>,
}

impl TerminalCloseTool {
    /// Build the tool over one shared surface.
    #[must_use]
    pub fn new(tools: Arc<TerminalTools>) -> Self {
        Self { tools }
    }
}

#[async_trait::async_trait]
impl Tool for TerminalCloseTool {
    fn name(&self) -> &str {
        "terminal_close"
    }

    fn description(&self) -> &str {
        "Close one persistent terminal and wait until its captured owned process tree is gone."
    }

    fn parameters(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "sessionId": {"type": "string", "description": "Terminal session id."}
            },
            "required": ["sessionId"]
        })
    }

    fn output_schema(&self) -> Value {
        json!({
            "type": "object",
            "additionalProperties": false,
            "properties": {
                "sessionId": {"type": "string"},
                "outcome": {"type": "string", "enum": ["closed", "already-closing"]}
            },
            "required": ["sessionId", "outcome"]
        })
    }

    async fn execute(
        &self,
        arguments: &Value,
        context: &ToolContext,
    ) -> Result<ToolOutput, ToolError> {
        let owner = TerminalTools::owner(context)?;
        let session_id = session_id_arg(arguments)?;
        let closed = self
            .tools
            .service
            .kill_owned(&owner, &session_id, "terminal_close")
            .map_err(error_value)?;
        let value = json!({
            "sessionId": session_id,
            "outcome": if closed { "closed" } else { "already-closing" }
        });
        let rendered = if closed {
            format!("closed terminal session {session_id}")
        } else {
            format!("terminal session {session_id} was already closing")
        };
        Ok(ToolOutput::new(value, text_content(rendered)))
    }
}

/// The `terminal_list` tool.
pub struct TerminalListTool {
    tools: Arc<TerminalTools>,
}

impl TerminalListTool {
    /// Build the tool over one shared surface.
    #[must_use]
    pub fn new(tools: Arc<TerminalTools>) -> Self {
        Self { tools }
    }
}

#[async_trait::async_trait]
impl Tool for TerminalListTool {
    fn name(&self) -> &str {
        "terminal_list"
    }

    fn description(&self) -> &str {
        "List persistent terminal sessions owned by the current agent."
    }

    fn parameters(&self) -> Value {
        json!({"type": "object", "properties": {}})
    }

    fn output_schema(&self) -> Value {
        json!({
            "type": "array",
            "items": {
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "sessionId": {"type": "string"},
                    "name": {"type": "string"},
                    "type": {"type": "string"},
                    "pid": {"type": "integer"},
                    "status": session_status_schema()
                },
                "required": ["sessionId", "type", "status"]
            }
        })
    }

    async fn execute(
        &self,
        _arguments: &Value,
        context: &ToolContext,
    ) -> Result<ToolOutput, ToolError> {
        let owner = TerminalTools::owner(context)?;
        let sessions = self.tools.service.list(&owner);
        let value = Value::Array(sessions.iter().map(snapshot_value).collect());
        let rendered = render_list(&sessions, self.tools.max_bytes());
        Ok(ToolOutput::new(value, text_content(rendered)))
    }
}

fn snapshot_value(snapshot: &TerminalSnapshot) -> Value {
    let mut object = serde_json::Map::new();
    object.insert(
        "sessionId".to_owned(),
        Value::String(snapshot.session_id.clone()),
    );
    if let Some(name) = &snapshot.name {
        object.insert("name".to_owned(), Value::String(name.clone()));
    }
    object.insert(
        "type".to_owned(),
        Value::String(snapshot.backend_type.clone()),
    );
    if let Some(pid) = snapshot.pid {
        object.insert("pid".to_owned(), json!(pid));
    }
    object.insert("status".to_owned(), status_value(snapshot));
    Value::Object(object)
}

fn session_status_schema() -> Value {
    json!({"oneOf": [
        {
            "type": "object",
            "additionalProperties": false,
            "properties": {
                "kind": {"type": "string", "const": "running"}
            },
            "required": ["kind"]
        },
        {
            "type": "object",
            "additionalProperties": false,
            "properties": {
                "kind": {"type": "string", "const": "exited"},
                "exitCode": {"oneOf": [{"type": "integer"}, {"type": "null"}]},
                "signal": {"oneOf": [{"type": "string"}, {"type": "null"}]}
            },
            "required": ["kind", "exitCode", "signal"]
        }
    ]})
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snapshot(name: Option<&str>, pid: Option<u32>) -> TerminalSnapshot {
        TerminalSnapshot {
            session_id: "term-1".to_owned(),
            owner: "agent".to_owned(),
            name: name.map(ToOwned::to_owned),
            backend_type: "shell".to_owned(),
            pid,
            status: crate::TerminalSessionStatus::Running,
        }
    }

    #[test]
    fn bounds_one_complete_result_with_the_truncation_marker() {
        assert_eq!(bound_terminal_text("hello", 64), "hello");
        let bounded = bound_terminal_text(&"x".repeat(200), 64);
        assert!(bounded.ends_with("[output truncated]"));
        assert_eq!(bound_terminal_text("héllo", 6), "héllo");
        // A cut never splits a UTF-8 sequence.
        let bounded = bound_terminal_text(&"é".repeat(100), 65);
        assert!(bounded.ends_with("[output truncated]"));
        assert!(bounded.starts_with('é'));
    }

    #[test]
    fn renders_a_created_session_and_its_startup_output() {
        let created = snapshot(Some("main"), Some(7));
        assert_eq!(
            render_spawn(&created, "prompt$ ", 1024),
            "started terminal session term-1 (main) [type: shell]\nprompt$ "
        );
        assert_eq!(
            render_spawn(&snapshot(None, None), "", 1024),
            "started terminal session term-1 [type: shell]\n(no startup output)"
        );
    }

    #[test]
    fn renders_a_settled_send_with_wait_and_session_markers() {
        let running = json!({"kind": "running"});
        assert_eq!(
            render_send(
                "hello",
                TerminalWaitReason::InferredIdle,
                &running,
                false,
                1024
            ),
            "hello\n[wait: inferred_idle]\n[session: running]"
        );
        assert_eq!(
            render_send(
                "",
                TerminalWaitReason::SessionExit,
                &json!({"kind": "exited", "exitCode": 3, "signal": null}),
                false,
                1024
            ),
            "(no new output)\n[wait: session_exit]\n[session: exited code=3 signal=null]"
        );
        let bounded = render_send(
            &"y".repeat(200),
            TerminalWaitReason::Timeout,
            &running,
            false,
            80,
        );
        assert!(bounded.contains("[wait: timeout]"));
        assert!(bounded.ends_with("[output truncated]"));
    }

    #[test]
    fn renders_a_bounded_page_with_line_metadata() {
        assert_eq!(
            render_read("one\ntwo", 10, 3, 5, false, 1024),
            "one\ntwo\n[lines: 3-5 of 10]"
        );
        assert_eq!(
            render_read("", 0, 0, 0, false, 1024),
            "(no retained output)\n[lines: 0-0 of 0]"
        );
    }

    #[test]
    fn renders_owner_sessions_or_the_empty_marker() {
        assert_eq!(render_list(&[], 1024), "(no terminal sessions)");
        let mut exited = snapshot(Some("gdb"), None);
        exited.status = crate::TerminalSessionStatus::Exited {
            exit_code: None,
            signal: Some("SIGTERM".to_owned()),
        };
        let listing = render_list(&[snapshot(None, None), exited], 1024);
        assert_eq!(
            listing,
            "term-1 [shell] running\nterm-1 (gdb) [shell] exited code=null signal=SIGTERM"
        );
    }

    #[test]
    fn rejects_an_unusable_result_cap() {
        let config = TerminalConfig {
            max_result_bytes: MIN_MAX_RESULT_BYTES - 1,
            ..TerminalConfig::default()
        };
        assert_eq!(
            config.validate().expect_err("too small"),
            "tool-terminal: maxResultBytes must be a safe integer of at least 64"
        );
    }
}
