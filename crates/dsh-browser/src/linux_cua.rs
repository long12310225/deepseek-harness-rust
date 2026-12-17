//! Linux Computer Use tools backed by the bundled native helper and the
//! function-body Node program runtime.
//!
//! `cua_run_code` runs TypeScript with a `cua` object wired to the native
//! helper. `cua_get_api_reference` returns the provider's operation guidance,
//! and `cua_reset` drops the helper connection so the next program starts from
//! a fresh native state.

use crate::computer::{CUA_GET_API_REFERENCE, CUA_RESET, CUA_RUN_CODE};
use base64::Engine as _;
use dsh_ptc::{
    NodePtcConfig, NodePtcRuntime, PtcAbortSignal, PtcBindingNamespace, PtcBindingResolution,
    PtcFailureKind, PtcRunRequest, PtcRuntime, PtcTimeoutChoice, binding_fn, failure_message,
    render_run_output, run_code_flavor,
};
use dsh_tools::{Tool, ToolContext, ToolError, ToolOutput, object_schema};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::sync::Mutex;
use uuid::Uuid;

/// The reference text returned by `cua_get_api_reference`.
const REFERENCE: &str = include_str!("../assets/cua_reference.txt");
/// Program prelude exposing the `cua` object on top of the raw binding.
const PROGRAM_PREFIX: &str = include_str!("../assets/cua_program_prefix.js");

const CUA_PROGRAM_DESCRIPTION: &str = "Run a TypeScript program to observe and operate desktop applications. The global cua object is ready to use; retain application and window objects across calls. Call other session tools directly outside cua_run_code. Use inspect(...values) to display selected text and images.";

const CUA_REFERENCE_DESCRIPTION: &str = "Return the complete `cua` API reference that every cua_run_code program must follow: methods, signatures, and operating rules. Call it before the first cua_run_code program of a conversation, and again whenever the reference is no longer in your context or a program fails on an unknown `cua` method. It only reads: nothing on the desktop or in the program environment changes.";

const CUA_RESET_DESCRIPTION: &str = "Discard the program environment of this connection: every variable, import, and application or window object held by earlier cua_run_code calls. A running cua_run_code program is cancelled. Application access grants and the desktop applications themselves are unaffected; the next cua_run_code call starts a fresh environment. Use it when the environment has become unusable or its retained state must not carry into the next task.";

/// One spawned native helper process with newline JSON framing.
struct HelperProcess {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    next_id: u64,
}

impl HelperProcess {
    async fn spawn(helper: &Path) -> Result<Self, ToolError> {
        let mut command = Command::new(helper);
        command
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .kill_on_drop(true);
        let mut child = match command.spawn() {
            Ok(child) => child,
            Err(error) if error.kind() == std::io::ErrorKind::PermissionDenied => {
                let mut fallback = Command::new("python3");
                fallback
                    .arg(helper)
                    .stdin(std::process::Stdio::piped())
                    .stdout(std::process::Stdio::piped())
                    .stderr(std::process::Stdio::piped())
                    .kill_on_drop(true);
                fallback.spawn().map_err(|fallback_error| {
                    ToolError::new(
                        "CUA_UNAVAILABLE",
                        format!(
                            "Linux CUA helper could not be started at {}: {fallback_error}",
                            helper.display()
                        ),
                    )
                })?
            }
            Err(error) => {
                return Err(ToolError::new(
                    "CUA_UNAVAILABLE",
                    format!(
                        "Linux CUA helper could not be started at {}: {error}",
                        helper.display()
                    ),
                ));
            }
        };
        let stdin = child.stdin.take().ok_or_else(|| {
            ToolError::new("CUA_UNAVAILABLE", "Linux CUA helper has no stdin pipe")
        })?;
        let stdout = child.stdout.take().ok_or_else(|| {
            ToolError::new("CUA_UNAVAILABLE", "Linux CUA helper has no stdout pipe")
        })?;
        if let Some(stderr) = child.stderr.take() {
            tokio::spawn(async move {
                let mut lines = BufReader::new(stderr).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    eprintln!("[cua-linux] {line}");
                }
            });
        }
        Ok(Self {
            child,
            stdin,
            stdout: BufReader::new(stdout),
            next_id: 1,
        })
    }

    async fn kill(&mut self) {
        let _ = self.child.kill().await;
        let _ = self.child.wait().await;
    }

    async fn request(&mut self, method: &str, params: Value) -> Result<Value, ToolError> {
        let id = self.next_id;
        self.next_id += 1;
        let frame = json!({
            "id": format!("cua-{id}"),
            "method": method,
            "params": params,
        });
        self.stdin
            .write_all(frame.to_string().as_bytes())
            .await
            .map_err(|error| {
                ToolError::new(
                    "CUA_UNAVAILABLE",
                    format!("Linux CUA helper write failed: {error}"),
                )
            })?;
        self.stdin.write_all(b"\n").await.map_err(|error| {
            ToolError::new(
                "CUA_UNAVAILABLE",
                format!("Linux CUA helper write failed: {error}"),
            )
        })?;
        self.stdin.flush().await.map_err(|error| {
            ToolError::new(
                "CUA_UNAVAILABLE",
                format!("Linux CUA helper flush failed: {error}"),
            )
        })?;
        let expected = format!("cua-{id}");
        loop {
            let mut line = String::new();
            let read =
                tokio::time::timeout(Duration::from_secs(120), self.stdout.read_line(&mut line))
                    .await
                    .map_err(|_| {
                        ToolError::new(
                            "CUA_TIMEOUT",
                            format!("Linux CUA helper timed out on {method}"),
                        )
                    })?
                    .map_err(|error| {
                        ToolError::new(
                            "CUA_UNAVAILABLE",
                            format!("Linux CUA helper read failed: {error}"),
                        )
                    })?;
            if read == 0 {
                return Err(ToolError::new(
                    "CUA_UNAVAILABLE",
                    format!("Linux CUA helper exited before answering {method}"),
                ));
            }
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let Ok(frame) = serde_json::from_str::<Value>(trimmed) else {
                continue;
            };
            if frame.get("type").and_then(Value::as_str) == Some("prepare") {
                continue;
            }
            let frame_id = frame.get("id").and_then(Value::as_str);
            let is_error = frame.get("error").is_some();
            if is_error
                && (frame_id == Some(expected.as_str())
                    || frame_id == Some("open")
                    || frame_id == Some("capabilities"))
            {
                let code = frame
                    .pointer("/error/code")
                    .and_then(Value::as_str)
                    .unwrap_or("CUA_UNAVAILABLE");
                let message = frame
                    .pointer("/error/message")
                    .and_then(Value::as_str)
                    .unwrap_or("Linux CUA helper failed");
                return Err(ToolError::new(code, message));
            }
            if frame_id == Some(expected.as_str()) {
                return Ok(frame.get("result").cloned().unwrap_or(Value::Null));
            }
        }
    }
}

/// Shared Linux helper connection for one tool surface.
pub struct LinuxCua {
    helper: PathBuf,
    process: Mutex<Option<HelperProcess>>,
}

impl LinuxCua {
    /// Create a helper client for the provider executable at `helper`.
    #[must_use]
    pub fn new(helper: PathBuf) -> Self {
        Self {
            helper,
            process: Mutex::new(None),
        }
    }

    /// Send one raw helper method request.
    pub async fn request(&self, method: &str, params: Value) -> Result<Value, ToolError> {
        let mut process = self.process.lock().await;
        if process.is_none() {
            *process = Some(HelperProcess::spawn(&self.helper).await?);
        }
        let result = match process.as_mut() {
            Some(helper) => helper.request(method, params).await,
            None => Err(ToolError::new(
                "CUA_UNAVAILABLE",
                "Linux CUA helper is unavailable",
            )),
        };
        if let Err(error) = &result
            && (error.code == "CUA_UNAVAILABLE" || error.code == "CUA_TIMEOUT")
            && let Some(helper) = process.as_mut()
        {
            helper.kill().await;
            *process = None;
        }
        result
    }

    async fn raw_binding(&self, arguments: Value) -> Result<PtcBindingResolution, String> {
        let method = arguments
            .get("method")
            .and_then(Value::as_str)
            .ok_or_else(|| "cua: method must be a string".to_owned())?
            .to_owned();
        let params = arguments
            .get("params")
            .cloned()
            .filter(|value| !value.is_null())
            .unwrap_or_else(|| json!({}));
        let value = self
            .request(&method, params)
            .await
            .map_err(|error| format!("{}: {}", error.code, error.message))?;
        let value = if method == "screenshot" {
            save_screenshot(value)
        } else {
            value
        };
        Ok(PtcBindingResolution::value(value))
    }

    /// Kill the helper and release its native state.
    pub async fn reset(&self) {
        let mut process = self.process.lock().await;
        if let Some(mut helper) = process.take() {
            let _ = helper.request("releaseHeldInputs", json!({})).await;
            helper.kill().await;
        }
    }
}

/// Store a screenshot result as a temporary PNG and expose the image descriptor
/// the `cua` bridge expects.
fn save_screenshot(value: Value) -> Value {
    let Some(data) = value.get("data").and_then(Value::as_str) else {
        return value;
    };
    let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(data) else {
        return value;
    };
    let directory = std::env::temp_dir().join("dsh-cua-screenshots");
    if std::fs::create_dir_all(&directory).is_err() {
        return value;
    }
    let id = Uuid::new_v4().to_string();
    let extension = match value.get("mimeType").and_then(Value::as_str) {
        Some("image/jpeg") => "jpg",
        Some("image/webp") => "webp",
        _ => "png",
    };
    let path = directory.join(format!("{id}.{extension}"));
    if std::fs::write(&path, bytes).is_err() {
        return value;
    }
    let width = value
        .get("pixelWidth")
        .or_else(|| value.get("width"))
        .cloned()
        .unwrap_or(json!(0));
    let height = value
        .get("pixelHeight")
        .or_else(|| value.get("height"))
        .cloned()
        .unwrap_or(json!(0));
    json!({
        "type": "image",
        "attachmentId": id,
        "path": path.to_string_lossy(),
        "width": width,
        "height": height,
        "mimeType": value.get("mimeType").cloned().unwrap_or(json!("image/png")),
        "windowId": value.get("windowId").cloned().unwrap_or(Value::Null),
        "bounds": value.get("bounds").cloned().unwrap_or(Value::Null),
        "coordinateSpace": value.get("coordinateSpace").cloned().unwrap_or(Value::Null),
    })
}

/// Build the Linux CUA tool set.
pub fn linux_cua_tools(
    cua: Arc<LinuxCua>,
    node: NodePtcConfig,
) -> Result<Vec<Arc<dyn Tool>>, String> {
    let runtime =
        Arc::new(NodePtcRuntime::new(node).map_err(|error| format!("cua-runtime-node: {error}"))?);
    Ok(vec![
        Arc::new(CuaReferenceTool),
        Arc::new(CuaResetTool {
            cua: Arc::clone(&cua),
        }),
        Arc::new(CuaRunCodeTool {
            cua,
            runtime,
            description: CUA_PROGRAM_DESCRIPTION.to_owned(),
            parameters: program_parameters(),
            output_schema: program_output_schema(),
        }),
    ])
}

fn empty_parameters() -> Value {
    object_schema(&[], &[])
}

fn content_output_schema() -> Value {
    crate::tools::content_output_schema()
}

fn program_parameters() -> Value {
    let flavor = run_code_flavor(dsh_ptc::PtcProgramFormat::FunctionBody);
    let mut properties = json!({
        "code": {
            "type": "string",
            "description": flavor.code_description,
        },
        "description": {
            "type": "string",
            "description": dsh_ptc::RUN_CODE_DESCRIPTION_PARAM_DESCRIPTION,
        },
    });
    properties["timeoutMs"] = json!({
        "type": "number",
        "description": "Positive elapsed-time budget in milliseconds, including nested tool and approval waits. Default 120000; capped at 600000. Zero does not disable the deadline.",
    });
    json!({
        "type": "object",
        "properties": properties,
        "required": ["code", "description"],
    })
}

fn program_output_schema() -> Value {
    json!({
        "type": "object",
        "additionalProperties": false,
        "properties": {
            "logs": {
                "type": "array",
                "items": {"type": "string"},
            },
            "outputTruncated": {"type": "boolean"},
        },
        "required": ["logs"],
    })
}

struct CuaReferenceTool;

#[async_trait::async_trait]
impl Tool for CuaReferenceTool {
    fn name(&self) -> &str {
        CUA_GET_API_REFERENCE
    }

    fn description(&self) -> &str {
        CUA_REFERENCE_DESCRIPTION
    }

    fn parameters(&self) -> Value {
        empty_parameters()
    }

    fn output_schema(&self) -> Value {
        content_output_schema()
    }

    async fn execute(
        &self,
        _arguments: &Value,
        _context: &ToolContext,
    ) -> Result<ToolOutput, ToolError> {
        let content = vec![json!({"type": "text", "text": REFERENCE})];
        Ok(ToolOutput::new(json!({"content": content}), content))
    }
}

struct CuaResetTool {
    cua: Arc<LinuxCua>,
}

#[async_trait::async_trait]
impl Tool for CuaResetTool {
    fn name(&self) -> &str {
        CUA_RESET
    }

    fn description(&self) -> &str {
        CUA_RESET_DESCRIPTION
    }

    fn parameters(&self) -> Value {
        empty_parameters()
    }

    fn output_schema(&self) -> Value {
        content_output_schema()
    }

    async fn execute(
        &self,
        _arguments: &Value,
        _context: &ToolContext,
    ) -> Result<ToolOutput, ToolError> {
        self.cua.reset().await;
        let content = vec![json!({
            "type": "text",
            "text": "Computer Use program state reset. The next cua_run_code call starts a fresh environment."
        })];
        Ok(ToolOutput::new(json!({"content": content}), content))
    }
}

struct CuaRunCodeTool {
    cua: Arc<LinuxCua>,
    runtime: Arc<NodePtcRuntime>,
    description: String,
    parameters: Value,
    output_schema: Value,
}

#[async_trait::async_trait]
impl Tool for CuaRunCodeTool {
    fn name(&self) -> &str {
        CUA_RUN_CODE
    }

    fn description(&self) -> &str {
        &self.description
    }

    fn parameters(&self) -> Value {
        self.parameters.clone()
    }

    fn output_schema(&self) -> Value {
        self.output_schema.clone()
    }

    async fn execute(
        &self,
        arguments: &Value,
        context: &ToolContext,
    ) -> Result<ToolOutput, ToolError> {
        let description = arguments
            .get("description")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if description.trim().is_empty() {
            return Err(ToolError::new(
                "INVALID_ARGS",
                "invalid description: expected a non-empty string",
            ));
        }
        let timeout = match arguments.get("timeoutMs") {
            None | Some(Value::Null) => PtcTimeoutChoice::Default,
            Some(value) => {
                let Some(ms) = value.as_u64() else {
                    return Err(ToolError::new(
                        "INVALID_ARGS",
                        "invalid timeoutMs: expected a positive finite number",
                    ));
                };
                if ms == 0 {
                    return Err(ToolError::new(
                        "INVALID_ARGS",
                        "invalid timeoutMs: expected a positive finite number",
                    ));
                }
                PtcTimeoutChoice::Ms(ms)
            }
        };
        let code = arguments
            .get("code")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let program = format!("{PROGRAM_PREFIX}\n{code}");

        let abort = PtcAbortSignal::new();
        let watcher = watch_cancellation(context.signal.clone(), abort.clone());
        let cua = Arc::clone(&self.cua);
        let mut functions = BTreeMap::new();
        functions.insert(
            "cua".to_owned(),
            binding_fn(move |args: Value| {
                let cua = Arc::clone(&cua);
                async move { cua.raw_binding(args).await }
            }),
        );
        let bindings = vec![PtcBindingNamespace {
            global: "tools".to_owned(),
            functions,
            error_class: None,
        }];
        let spec = match self.runtime.resolve(PtcRunRequest {
            program,
            discard_completion: true,
            bindings,
            cwd: Some(context.working_dir.clone()),
            timeout_ms: timeout,
            signal: Some(abort.clone()),
        }) {
            Ok(spec) => spec,
            Err(error) => {
                watcher.abort();
                return Err(ToolError::new(error.code, error.message));
            }
        };
        let result = self.runtime.run(spec).await;
        watcher.abort();
        if let Some(error) = result.error.as_ref() {
            if error.kind == PtcFailureKind::Abort && context.signal.is_cancelled() {
                let truncation = if result.output_truncated {
                    "\nOutput was truncated."
                } else {
                    ""
                };
                return Err(ToolError::new(
                    "ABORTED",
                    format!("tool call aborted{truncation}"),
                ));
            }
            return Err(ToolError::new(
                "CODE_RUN_FAILED",
                failure_message(&result, None),
            ));
        }
        let logs = result.text_output();
        let mut value = json!({"logs": logs});
        if result.output_truncated {
            value["outputTruncated"] = json!(true);
        }
        let content = render_run_output(CUA_RUN_CODE, &logs, &result);
        Ok(ToolOutput::new(value, content))
    }
}

fn watch_cancellation(
    token: tokio_util::sync::CancellationToken,
    abort: PtcAbortSignal,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        token.cancelled().await;
        abort.cancel("tool call aborted");
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node_config() -> NodePtcConfig {
        NodePtcConfig {
            node_executable: std::env::var_os("DSH_NODE")
                .map_or_else(|| PathBuf::from("node"), PathBuf::from),
            ..NodePtcConfig::default()
        }
    }

    fn tools(helper: PathBuf) -> Vec<Arc<dyn Tool>> {
        linux_cua_tools(Arc::new(LinuxCua::new(helper)), node_config()).expect("tools")
    }

    #[tokio::test]
    async fn reference_tool_returns_the_api_guidance() {
        let tools = tools(PathBuf::from("/nonexistent/dsh-cua-linux"));
        let reference = tools
            .iter()
            .find(|tool| tool.name() == CUA_GET_API_REFERENCE)
            .expect("reference tool");
        let output = reference
            .execute(&json!({}), &ToolContext::new("call-ref", "."))
            .await
            .expect("reference output");
        let text = output.content[0]["text"].as_str().expect("text");
        assert!(text.contains("cua.getCapabilities"));
        assert!(text.contains("Linux notes"));
    }

    #[tokio::test]
    async fn program_tool_exposes_cua_and_captures_inspect() {
        let tools = tools(PathBuf::from("/nonexistent/dsh-cua-linux"));
        let run = tools
            .iter()
            .find(|tool| tool.name() == CUA_RUN_CODE)
            .expect("program tool");
        let dir = tempfile::tempdir().expect("tempdir");
        let context = ToolContext::new("call-run", dir.path());
        let output = run
            .execute(
                &json!({
                    "code": "inspect(typeof cua); inspect('hello')",
                    "description": "check cua global",
                }),
                &context,
            )
            .await
            .expect("program output");
        let logs = output.value["logs"].as_array().expect("logs");
        let joined: String = logs
            .iter()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>()
            .join("");
        assert!(joined.contains("object"), "logs: {joined}");
        assert!(joined.contains("hello"), "logs: {joined}");
    }

    #[tokio::test]
    async fn program_tool_reports_helper_failure_when_display_is_missing() {
        let helper = match std::env::var_os("DSH_CUA_LINUX_HELPER") {
            Some(path) => PathBuf::from(path),
            None => return,
        };
        let tools = tools(helper);
        let run = tools
            .iter()
            .find(|tool| tool.name() == CUA_RUN_CODE)
            .expect("program tool");
        let dir = tempfile::tempdir().expect("tempdir");
        let context = ToolContext::new("call-caps", dir.path());
        let arguments = json!({
            "code": "inspect(await cua.getCapabilities()); inspect(await cua.listApps())",
            "description": "read capabilities",
        });
        match run.execute(&arguments, &context).await {
            Ok(output) => {
                let logs = output.value["logs"].as_array().expect("logs");
                let joined: String = logs
                    .iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join("");
                assert!(joined.contains("linux"), "logs: {joined}");
            }
            Err(error) => {
                // Without an X11 DISPLAY the helper refuses before answering.
                assert!(
                    error.message.contains("DISPLAY") || error.message.contains("CUA_UNAVAILABLE"),
                    "unexpected error: {}: {}",
                    error.code,
                    error.message
                );
            }
        }
        let reset = tools
            .iter()
            .find(|tool| tool.name() == CUA_RESET)
            .expect("reset tool");
        reset
            .execute(&json!({}), &context)
            .await
            .expect("reset output");
    }
}
