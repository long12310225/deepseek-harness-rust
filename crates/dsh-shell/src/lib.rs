//! Foreground bash execution for the `bash` tool.

#![forbid(unsafe_code)]
#![allow(clippy::collapsible_if)]

use dsh_tools::{Tool, ToolContext, ToolError, ToolOutput, object_schema};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;
use tokio::process::Command;

/// Shell execution limits.
#[derive(Clone, Copy, Debug)]
pub struct ShellConfig {
    /// Default per-call timeout.
    pub default_timeout_ms: u64,
    /// Maximum accepted timeout.
    pub max_timeout_ms: u64,
    /// Bytes kept from the tail of each stream.
    pub max_output_bytes: usize,
}

impl Default for ShellConfig {
    fn default() -> Self {
        Self {
            default_timeout_ms: 120_000,
            max_timeout_ms: 600_000,
            max_output_bytes: 50 * 1024,
        }
    }
}

/// The `bash` tool.
pub struct BashTool {
    config: ShellConfig,
    jobs: Option<std::sync::Arc<dsh_jobs::JobRegistry>>,
}

impl BashTool {
    /// Build the tool.
    #[must_use]
    pub fn new(config: ShellConfig) -> Self {
        Self { config, jobs: None }
    }

    /// Attach a background job registry.
    #[must_use]
    pub fn with_jobs(mut self, jobs: std::sync::Arc<dsh_jobs::JobRegistry>) -> Self {
        self.jobs = Some(jobs);
        self
    }
}

fn invalid_arguments(message: impl Into<String>) -> ToolError {
    ToolError::new("INVALID_ARGUMENTS", message)
}

fn tail(text: &[u8], cap: usize) -> (String, bool) {
    if text.len() <= cap {
        return (String::from_utf8_lossy(text).into_owned(), false);
    }
    (
        String::from_utf8_lossy(&text[text.len() - cap..]).into_owned(),
        true,
    )
}

fn resolve_workdir(context: &ToolContext, workdir: Option<&str>) -> Result<PathBuf, ToolError> {
    let Some(workdir) = workdir else {
        return Ok(context.working_dir.clone());
    };
    let path = Path::new(workdir);
    let candidate = if path.is_absolute() {
        path.to_path_buf()
    } else {
        context.working_dir.join(path)
    };
    let candidate = candidate.canonicalize().map_err(|error| {
        ToolError::new("FS_NOT_FOUND", format!("cannot resolve workdir: {error}"))
    })?;
    let root = context
        .working_dir
        .canonicalize()
        .unwrap_or_else(|_| context.working_dir.clone());
    if !candidate.starts_with(&root) {
        return Err(ToolError::new(
            "FS_PERMISSION_DENIED",
            format!("workdir {} is outside the workspace", candidate.display()),
        ));
    }
    Ok(candidate)
}

#[async_trait::async_trait]
impl Tool for BashTool {
    fn name(&self) -> &str {
        "bash"
    }

    fn description(&self) -> &str {
        "Execute a bash command and return its stdout/stderr."
    }

    fn parameters(&self) -> Value {
        object_schema(
            &[
                (
                    "description",
                    json!({"type": "string", "description": "Short active-voice description."}),
                ),
                (
                    "command",
                    json!({"type": "string", "description": "The bash command to execute."}),
                ),
                (
                    "timeoutMs",
                    json!({"type": "number", "description": "Timeout in milliseconds."}),
                ),
                (
                    "workdir",
                    json!({"type": "string", "description": "Working directory."}),
                ),
                (
                    "run_in_background",
                    json!({"type": "boolean", "description": "Run as a background job."}),
                ),
            ],
            &["description", "command"],
        )
    }

    fn output_schema(&self) -> Value {
        object_schema(
            &[
                (
                    "exitCode",
                    json!({"oneOf": [{"type": "number"}, {"type": "null"}]}),
                ),
                ("stdout", json!({"type": "string"})),
                ("stderr", json!({"type": "string"})),
                ("timedOut", json!({"type": "boolean"})),
            ],
            &["exitCode", "stdout", "stderr", "timedOut"],
        )
    }

    async fn execute(
        &self,
        arguments: &Value,
        context: &ToolContext,
    ) -> Result<ToolOutput, ToolError> {
        let description = arguments
            .get("description")
            .and_then(Value::as_str)
            .filter(|value| !value.trim().is_empty())
            .ok_or_else(|| invalid_arguments("description must be a non-empty string"))?;
        let _ = description;
        let command_text = arguments
            .get("command")
            .and_then(Value::as_str)
            .ok_or_else(|| invalid_arguments("command must be a string"))?;
        if arguments.get("run_in_background").and_then(Value::as_bool) == Some(true) {
            let Some(jobs) = &self.jobs else {
                return Err(ToolError::new(
                    "UNSUPPORTED",
                    "background jobs are not configured",
                ));
            };
            let workdir =
                resolve_workdir(context, arguments.get("workdir").and_then(Value::as_str))?;
            let id = jobs.start(command_text, &workdir).await?;
            let message = format!("[job started: {id}]");
            return Ok(ToolOutput::new(
                json!({
                    "exitCode": null,
                    "stdout": message,
                    "stderr": "",
                    "timedOut": false,
                }),
                vec![json!({"type": "text", "text": message})],
            ));
        }
        let workdir = resolve_workdir(context, arguments.get("workdir").and_then(Value::as_str))?;
        let timeout_ms = arguments
            .get("timeoutMs")
            .and_then(Value::as_u64)
            .unwrap_or(self.config.default_timeout_ms)
            .min(self.config.max_timeout_ms);

        let mut command = Command::new("bash");
        command
            .arg("-c")
            .arg(command_text)
            .current_dir(&workdir)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .env("DSH_WORKSPACE", &context.working_dir)
            .env("DSH_CALL_ID", &context.call_id);
        if let Some(session) = &context.session_id {
            command.env("DSH_SESSION_ID", session);
        }
        if let Some(agent) = &context.agent_id {
            command.env("DSH_AGENT_ID", agent);
        }
        if context.signal.is_cancelled() {
            return Err(ToolError::new("ABORTED", "tool call cancelled"));
        }

        let child = command.spawn().map_err(|error| {
            ToolError::new("SHELL_SPAWN_FAILED", format!("cannot spawn bash: {error}"))
        })?;
        let output = tokio::select! {
            result = tokio::time::timeout(Duration::from_millis(timeout_ms), child.wait_with_output()) => result,
            _ = context.signal.cancelled() => {
                return Err(ToolError::new("ABORTED", "tool call cancelled"));
            }
        };
        let (stdout, stderr, exit_code, timed_out) = match output {
            Ok(Ok(output)) => (output.stdout, output.stderr, output.status.code(), false),
            Ok(Err(error)) => {
                return Err(ToolError::new(
                    "SHELL_EXEC_FAILED",
                    format!("bash failed: {error}"),
                ));
            }
            Err(_) => (Vec::new(), Vec::new(), None, true),
        };
        let (stdout, stdout_truncated) = tail(&stdout, self.config.max_output_bytes);
        let (stderr, stderr_truncated) = tail(&stderr, self.config.max_output_bytes);
        let mut body = stdout.clone();
        if !stderr.is_empty() {
            if !body.is_empty() && !body.ends_with('\n') {
                body.push('\n');
            }
            body.push_str("[stderr]\n");
            body.push_str(&stderr);
        }
        if body.is_empty() {
            body.push_str("(no output)");
        }
        if stdout_truncated || stderr_truncated {
            body.push_str("\n[output truncated]");
        }
        if timed_out {
            if !body.ends_with('\n') {
                body.push('\n');
            }
            body.push_str(&format!("[timed out after {timeout_ms}ms]"));
        } else if let Some(code) = exit_code {
            if code != 0 {
                if !body.ends_with('\n') {
                    body.push('\n');
                }
                body.push_str(&format!("[exit code: {code}]"));
            }
        }
        Ok(ToolOutput::new(
            json!({
                "exitCode": exit_code,
                "stdout": stdout,
                "stderr": stderr,
                "timedOut": timed_out,
            }),
            vec![json!({"type": "text", "text": body})],
        ))
    }
}

/// Register the foreground shell tools.
pub fn register_tools(
    registry: &mut dsh_tools::ToolRegistry,
    config: ShellConfig,
) -> Result<(), String> {
    register_tools_with_jobs(registry, config, None)
}

/// Register the shell tools with an optional background job registry.
pub fn register_tools_with_jobs(
    registry: &mut dsh_tools::ToolRegistry,
    config: ShellConfig,
    jobs: Option<std::sync::Arc<dsh_jobs::JobRegistry>>,
) -> Result<(), String> {
    let mut tool = BashTool::new(config);
    if let Some(jobs) = jobs {
        tool = tool.with_jobs(jobs);
    }
    registry.register(std::sync::Arc::new(tool))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    fn context(dir: &Path) -> ToolContext {
        ToolContext::new("call", dir)
    }

    #[tokio::test]
    async fn runs_and_reports_exit_code() {
        let dir = tempfile::tempdir().expect("tempdir");
        let tool = BashTool::new(ShellConfig::default());
        let output = tool
            .execute(
                &json!({"description": "Print", "command": "printf hi"}),
                &context(dir.path()),
            )
            .await
            .expect("run");
        assert_eq!(output.value["stdout"], "hi");
        assert_eq!(output.value["exitCode"], 0);

        let output = tool
            .execute(
                &json!({"description": "Fail", "command": "exit 3"}),
                &context(dir.path()),
            )
            .await
            .expect("run");
        assert_eq!(output.value["exitCode"], 3);
        assert!(
            output.content[0]["text"]
                .as_str()
                .unwrap()
                .contains("[exit code: 3]")
        );
    }

    #[tokio::test]
    async fn times_out() {
        let dir = tempfile::tempdir().expect("tempdir");
        let tool = BashTool::new(ShellConfig::default());
        let output = tool
            .execute(
                &json!({"description": "Sleep", "command": "sleep 2", "timeoutMs": 50}),
                &context(dir.path()),
            )
            .await
            .expect("run");
        assert_eq!(output.value["timedOut"], true);
    }

    #[tokio::test]
    async fn workdir_cannot_escape() {
        let dir = tempfile::tempdir().expect("tempdir");
        let tool = BashTool::new(ShellConfig::default());
        let error = tool
            .execute(
                &json!({"description": "Escape", "command": "true", "workdir": ".."}),
                &context(dir.path()),
            )
            .await
            .expect_err("denied");
        assert_eq!(error.code, "FS_PERMISSION_DENIED");
        let _ = Arc::new(());
    }
}
