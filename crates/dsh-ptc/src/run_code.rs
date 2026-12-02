//! The model-facing `run_code` tool: one program per call, executed by the
//! mounted [`PtcRuntime`], with every tool the registry offers bound as
//! `await tools.name(args)`.
//!
//! Model-visible text is the oracle's: the description composes the runtime's
//! program-format flavor, its `executionInstructions`, and the session-directory
//! sentence; the result renders captured output plus the truncation and sandbox
//! notices.

use crate::dispatch::{PtcCallLimits, ToolBindings};
use crate::runtime::PtcRuntime;
use crate::types::{
    PtcAbortSignal, PtcFailureKind, PtcOutput, PtcProgramFormat, PtcRunRequest, PtcRunResult,
    PtcTimeoutChoice,
};
use dsh_tools::{Tool, ToolContext, ToolError, ToolOutput, ToolPipeline, ToolRegistry};
use serde_json::{Value, json};
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

/// The model-facing name of the PTC mode tool.
pub const RUN_CODE_NAME: &str = "run_code";

/// The `description` parameter's description, shared by every program format.
pub const RUN_CODE_DESCRIPTION_PARAM_DESCRIPTION: &str = "Clear, concise description of what this program does in active voice, 5-10 words (shown in the UI). Examples: \"Count TODO markers across packages\"; \"Read failing test and its fixture\"; \"Rename config key in every cordis.yml\".";

/// Tool and `code`-parameter text for one program format.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RunCodeFlavor {
    /// The tool `description` the model sees for this language.
    pub description: &'static str,
    /// The `code` parameter's description.
    pub code_description: &'static str,
}

/// Select the flavor matching the runtime's program format.
#[must_use]
pub fn run_code_flavor(format: PtcProgramFormat) -> RunCodeFlavor {
    match format {
        PtcProgramFormat::FunctionBody => RunCodeFlavor {
            description: "Execute a TypeScript program against the available tools. Takes two required arguments: `code`, the BODY of an async function (erasable syntax only; top-level `await` and `return` work), and `description`, a short summary of what the program does. Call tools as `await tools.name(args)` per the declarations in the system prompt. Show selected text and images with inspect(...values).",
            code_description: "The program: the body of an async TypeScript function.",
        },
        _ => RunCodeFlavor {
            description: "Execute a TypeScript program against the available tools. Takes two required arguments: `code`, the program to execute, and `description`, a short summary of what the program does. Call tools as `await tools.name(args)` per the declarations in the system prompt. Show selected text and images with inspect(...values).",
            code_description: "The TypeScript program to execute, following this tool's execution instructions.",
        },
    }
}

/// The `run_code` tool.
pub struct RunCodeTool {
    runtime: Arc<dyn PtcRuntime>,
    registry: Arc<ToolRegistry>,
    pipeline: Arc<ToolPipeline>,
    limits: PtcCallLimits,
    description: String,
    parameters: Value,
    output_schema: Value,
}

impl std::fmt::Debug for RunCodeTool {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("RunCodeTool")
            .field("name", &RUN_CODE_NAME)
            .field("runtime", &self.runtime)
            .finish()
    }
}

impl RunCodeTool {
    /// Build the tool for one runtime and the registry whose tools its programs
    /// may call.
    ///
    /// # Errors
    ///
    /// Returns the invalid-limits diagnostic.
    pub fn new(
        runtime: Arc<dyn PtcRuntime>,
        registry: Arc<ToolRegistry>,
        pipeline: Arc<ToolPipeline>,
        limits: PtcCallLimits,
    ) -> Result<Self, String> {
        limits.validate()?;
        let flavor = run_code_flavor(runtime.program_format());
        let instructions = runtime.execution_instructions();
        let mut description = flavor.description.to_owned();
        if !instructions.is_empty() {
            description.push(' ');
            description.push_str(instructions);
        }
        description.push_str(
            " Each program starts in the Session's current directory. Running programs keep their initial directory.",
        );
        description.push_str(&escalation_guidance(runtime.sandbox_mode()));
        let parameters = parameter_schema(flavor.code_description, runtime.timeout());
        Ok(Self {
            runtime,
            registry,
            pipeline,
            limits,
            description,
            parameters,
            output_schema: output_schema(),
        })
    }

    /// The tool's description exactly as the model receives it.
    #[must_use]
    pub fn rendered_description(&self) -> &str {
        &self.description
    }
}

/// The model-facing guidance appended when a runtime supports sandbox escalation.
#[must_use]
pub fn escalation_guidance(sandbox_mode: Option<&str>) -> String {
    if sandbox_mode.is_none() {
        return String::new();
    }
    " A sandbox escalation approves this complete program for one execution only. Nested tools retain their own policies and approvals. Request wider access only after evidence of a denial. Earlier effects may already have completed: inspect them before explicitly retrying. Programs are never replayed automatically.".to_owned()
}

fn parameter_schema(code_description: &str, timeout: Option<crate::runtime::PtcTimeout>) -> Value {
    let mut properties = json!({
        "code": {"type": "string", "description": code_description},
        "description": {"type": "string", "description": RUN_CODE_DESCRIPTION_PARAM_DESCRIPTION},
    });
    if let Some(timeout) = timeout {
        properties["timeoutMs"] = json!({
            "type": "number",
            "description": format!(
                "Positive elapsed-time budget in milliseconds, including nested tool and approval waits. Default {}; capped at {}. Zero does not disable the deadline.",
                timeout.default_ms, timeout.max_ms
            ),
        });
    }
    json!({
        "type": "object",
        "properties": properties,
        "required": ["code", "description"],
    })
}

fn output_schema() -> Value {
    json!({
        "type": "object",
        "additionalProperties": false,
        "properties": {
            "logs": {
                "type": "array",
                "items": {"type": "string"},
            },
            "outputTruncated": {"type": "boolean"},
            "sandbox": {
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "mode": {"type": "string", "enum": ["read-only", "workspace-write", "danger-full-access"]},
                    "denied": {"type": "boolean"},
                    "enforcement": {"type": "string", "enum": ["full", "partial"]},
                },
                "required": ["mode", "denied"],
            },
        },
        "required": ["logs"],
    })
}

/// Render captured text, the applied file policy, and truncation notices.
#[must_use]
pub fn render_run_output(tool_name: &str, logs: &[String], result: &PtcRunResult) -> Vec<Value> {
    let mut content = Vec::new();
    let joined: String = logs.concat();
    if !joined.is_empty() {
        content.push(json!({"type": "text", "text": joined}));
    }
    let mut details: Vec<String> = Vec::new();
    if result.output_truncated {
        details.push(
            "Program completed. Output was truncated; read current state for missing information without repeating completed actions."
                .to_owned(),
        );
    }
    if let Some(sandbox) = result.sandbox.as_ref() {
        if sandbox.enforcement.as_deref() == Some("partial") {
            details.push("File sandbox enforcement is partial on this host.".to_owned());
        }
        if sandbox.denied {
            details.push(format!(
                "The {} file sandbox denied an operation.",
                sandbox.mode
            ));
        }
    }
    if !details.is_empty() {
        content.push(json!({"type": "text", "text": details.join("\n")}));
    }
    if content.is_empty() {
        content.push(
            json!({"type": "text", "text": format!("({tool_name} completed with no output)")}),
        );
    }
    content
}

/// Compose the model-facing failure message for a failed program.
#[must_use]
pub fn failure_message(result: &PtcRunResult, limit_message: Option<&str>) -> String {
    let error = result
        .error
        .as_ref()
        .cloned()
        .unwrap_or(crate::types::PtcRunFailure::new(
            PtcFailureKind::Exception,
            "unknown error",
        ));
    let logs = result.text_output();
    let has_images = result
        .output
        .iter()
        .any(|entry| matches!(entry, PtcOutput::Image(_)));
    let logs_text = if logs.is_empty() || has_images {
        String::new()
    } else {
        format!("\nCaptured output:\n{}", logs.concat())
    };
    let sandbox_text = result.sandbox.as_ref().map_or_else(String::new, |sandbox| {
        let separator = if logs_text.ends_with('\n') { "" } else { "\n" };
        let enforcement = sandbox
            .enforcement
            .as_ref()
            .map_or_else(String::new, |enforcement| {
                format!("; enforcement: {enforcement}")
            });
        let denied = if sandbox.denied {
            "; operation denied"
        } else {
            ""
        };
        format!(
            "{separator}File sandbox: {}{enforcement}{denied}.",
            sandbox.mode
        )
    });
    let failure_text = match limit_message {
        Some(limit) if limit != error.message => format!("{limit}\n{}", error.message),
        _ => error.message.clone(),
    };
    let truncation = if result.output_truncated {
        "\nOutput was truncated."
    } else {
        ""
    };
    format!(
        "code run failed ({}): {failure_text}{logs_text}{sandbox_text}{truncation}",
        error.kind.as_str()
    )
}

#[async_trait::async_trait]
impl Tool for RunCodeTool {
    fn name(&self) -> &str {
        RUN_CODE_NAME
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
                if self.runtime.timeout().is_none() {
                    return Err(ToolError::new(
                        "INVALID_ARGS",
                        "timeoutMs is not available for this PTC runtime",
                    ));
                }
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

        let abort = PtcAbortSignal::new();
        let watcher = watch_cancellation(context.signal.clone(), abort.clone());
        let bindings = ToolBindings::new(
            Arc::clone(&self.registry),
            Arc::clone(&self.pipeline),
            context.clone(),
            RUN_CODE_NAME,
        );
        let spec = self.runtime.resolve(PtcRunRequest {
            program: code,
            discard_completion: true,
            bindings: Vec::new(),
            cwd: Some(context.working_dir.clone()),
            timeout_ms: timeout,
            signal: Some(abort.clone()),
        });
        let mut spec = match spec {
            Ok(spec) => spec,
            Err(error) => {
                watcher.abort();
                return Err(ToolError::new(error.code, error.message));
            }
        };
        let allowance = self.limits.allowance(spec.timeout_ms);
        let namespace = bindings.namespace(
            RUN_CODE_NAME,
            allowance,
            self.limits.max_sub_calls_per_minute,
            abort.clone(),
        );
        spec.bindings = vec![namespace];
        let result = self.runtime.run(spec).await;
        watcher.abort();

        let limit_message = abort.reason().filter(|reason| {
            result
                .error
                .as_ref()
                .is_some_and(|error| error.kind == PtcFailureKind::Abort)
                && reason.contains("exceeded its limit of")
        });
        if let Some(error) = result.error.as_ref() {
            if error.kind == PtcFailureKind::Abort
                && context.signal.is_cancelled()
                && limit_message.is_none()
            {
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
                failure_message(&result, limit_message.as_deref()),
            ));
        }

        let logs = result.text_output();
        let mut value = json!({"logs": logs});
        if result.output_truncated {
            value["outputTruncated"] = json!(true);
        }
        if let Some(sandbox) = result.sandbox.as_ref() {
            value["sandbox"] = json!({
                "mode": sandbox.mode,
                "denied": sandbox.denied,
                "enforcement": sandbox.enforcement,
            });
        }
        let content = render_run_output(RUN_CODE_NAME, &logs, &result);
        Ok(ToolOutput::new(value, content))
    }
}

/// Cancel the run when the tool call's own signal fires.
fn watch_cancellation(
    token: CancellationToken,
    abort: PtcAbortSignal,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        token.cancelled().await;
        abort.cancel("tool call aborted");
    })
}
