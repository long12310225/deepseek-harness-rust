//! The model-facing `workflow` tool: run a JavaScript orchestration script that
//! fans out subagents and return the script's final value.
//!
//! Foreground execution awaits the run's result and always disposes it;
//! non-completed reasons become tool errors. `run_in_background` is absent from
//! the schema in this composition (the port has no jobs controller here), and a
//! call that still sends it is rejected with the oracle's text.

use crate::workflow::{
    WorkflowAgentEndInfo, WorkflowAgentInfo, WorkflowEngine, WorkflowError, WorkflowObserver,
    WorkflowResult, WorkflowResultInfo, WorkflowRunInfo, WorkflowStartRequest, WorkflowStopReason,
};
use dsh_tools::{Tool, ToolContext, ToolError, ToolOutput};
use serde_json::{Value, json};
use std::sync::Arc;

/// The script-authoring contract, embedded in the tool description.
pub const WORKFLOW_DESCRIPTION: &str = "Run a JavaScript workflow script that orchestrates subagents at scale. Use this for work that fans out across many independent pieces — an audit over many files, a migration, multi-angle research, adversarial verification of findings — where you write the orchestration as a script instead of delegating turn by turn.

Script-body hooks:
- `agent(prompt, opts?): Promise<any>` — run one subagent to completion. Without `opts.schema` it resolves to the child's final text; with `opts.schema` (an object-rooted JSON Schema using ONLY type/properties/required/additionalProperties/items/enum/const/oneOf) it resolves to the validated object. Resolves `null` when the child fails (filter with `.filter(Boolean)`). Other opts: `label` (display), `phase` (progress group), and independent `provider`/`model` LLM target overrides.
- `pipeline(items, ...stages): Promise<any[]>` — run each item through the stages independently with NO barrier between stages (prefer this for multi-stage work). Each stage receives `(prev, item, index)`. A stage throw drops that ITEM to `null` and skips its remaining stages.
- `parallel(thunks): Promise<any[]>` — run zero-argument functions concurrently and await ALL of them (a barrier; use only when a stage genuinely needs every prior result together). A throwing thunk resolves to `null`.
- `phase(title)` — start a progress phase; `log(message)` — narrate progress; `args` — the tool call's `args` input, verbatim.

Misused hooks (bad arguments, unknown options, unsupported schemas, tripped caps) end the whole script instead of producing `null`. The script has no filesystem, network, timer, or Node.js APIs; the agents do the work.";

/// The model-facing tool name.
pub const WORKFLOW_NAME: &str = "workflow";

/// Tool configuration.
#[derive(Clone, Debug)]
pub struct WorkflowToolConfig {
    /// The model-facing tool name to register.
    pub tool_name: String,
    /// Rendered-result ceiling, in characters.
    pub max_result_chars: usize,
    /// Expose `run_in_background`.
    pub enable_run_in_background: bool,
}

impl Default for WorkflowToolConfig {
    fn default() -> Self {
        Self {
            tool_name: WORKFLOW_NAME.to_owned(),
            max_result_chars: 50_000,
            enable_run_in_background: false,
        }
    }
}

/// The `workflow` tool.
pub struct WorkflowTool {
    engine: Arc<WorkflowEngine>,
    config: WorkflowToolConfig,
    parameters: Value,
    output_schema: Value,
}

impl std::fmt::Debug for WorkflowTool {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("WorkflowTool")
            .field("name", &self.config.tool_name)
            .field("engine", &self.engine)
            .finish()
    }
}

impl WorkflowTool {
    /// Build the tool around one engine.
    #[must_use]
    pub fn new(engine: Arc<WorkflowEngine>, config: WorkflowToolConfig) -> Self {
        let parameters = parameter_schema(config.enable_run_in_background);
        let output_schema = output_schema();
        Self {
            engine,
            config,
            parameters,
            output_schema,
        }
    }

    /// The engine this tool drives.
    #[must_use]
    pub fn engine(&self) -> &Arc<WorkflowEngine> {
        &self.engine
    }
}

fn parameter_schema(enable_run_in_background: bool) -> Value {
    let mut properties = json!({
        "script": {
            "type": "string",
            "description": "The plain JavaScript body, not TypeScript and without an `export const meta` statement; top-level await is allowed. End with `return <value>`; the JSON-serializable value is this tool's result.",
        },
        "meta": {
            "type": "object",
            "additionalProperties": true,
            "description": "The workflow identity as plain JSON, not code.",
            "required": ["name", "description"],
            "properties": {
                "name": {"type": "string", "description": "Short kebab-case workflow name."},
                "description": {"type": "string", "description": "One-line description of what the workflow does."},
                "whenToUse": {"type": "string", "description": "Optional guidance on when this workflow applies."},
                "phases": {
                    "type": "array",
                    "description": "Optional phase declarations matched by phase() calls.",
                    "items": {
                        "type": "object",
                        "additionalProperties": true,
                        "required": ["title"],
                        "properties": {
                            "title": {"type": "string", "description": "The phase title phase() calls match by exact string."},
                            "detail": {"type": "string", "description": "Optional one-line description of the phase."},
                            "provider": {"type": "string", "description": "Optional provider override this phase is expected to use."},
                            "model": {"type": "string", "description": "Optional model override this phase is expected to use."},
                        },
                    },
                },
            },
        },
        "args": {
            "type": "object",
            "additionalProperties": true,
            "description": "Optional JSON input exposed to the script as the `args` global (wrap a bare list as a field, e.g. {\"files\": [...]}).",
        },
    });
    if enable_run_in_background {
        properties["run_in_background"] = json!({
            "type": "boolean",
            "description": "Run as a background job: return a job id immediately instead of waiting; the return value arrives with the completion notice.",
        });
    }
    json!({
        "type": "object",
        "properties": properties,
        "required": ["script", "meta"],
    })
}

fn output_schema() -> Value {
    json!({
        "oneOf": [
            {
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "kind": {"type": "string", "const": "background"},
                    "jobId": {"type": "string"},
                    "runId": {"type": "string"},
                },
                "required": ["kind", "jobId", "runId"],
            },
            {
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "kind": {"type": "string", "const": "foreground"},
                    "runId": {"type": "string"},
                    "agentsStarted": {"type": "integer"},
                    "result": {},
                },
                "required": ["kind", "runId", "agentsStarted", "result"],
            },
        ],
    })
}

/// Render the run's outcome text: the meta name, agent count, and the JSON value.
#[must_use]
pub fn render_result(name: &str, agents_started: u64, value: &Value, max_chars: usize) -> String {
    let rendered = serde_json::to_string_pretty(value).unwrap_or_else(|_| "null".to_owned());
    let clipped = if rendered.chars().count() > max_chars {
        let retained: String = rendered.chars().take(max_chars).collect();
        let remaining = rendered.chars().count() - max_chars;
        format!("{retained}\n… [truncated: {remaining} more characters]")
    } else {
        rendered
    };
    let plural = if agents_started == 1 { "" } else { "s" };
    format!(
        "workflow \"{name}\" completed ({agents_started} agent{plural}).\nReturn value:\n{clipped}"
    )
}

/// Map a non-completed stop reason onto the tool error the model sees.
#[must_use]
pub fn stop_reason_error(result: &WorkflowResult) -> Option<ToolError> {
    match result.stop_reason {
        WorkflowStopReason::Completed => None,
        WorkflowStopReason::Cancelled => Some(ToolError::new(
            "CANCELLED",
            match result.error.as_ref() {
                Some(reason) => format!("workflow run was cancelled ({reason})"),
                None => "workflow run was cancelled".to_owned(),
            },
        )),
        WorkflowStopReason::Error => Some(ToolError::new(
            result
                .error_code
                .map_or("RUN_FAILED", crate::workflow::WorkflowErrorCode::as_str),
            format!(
                "workflow run failed: {}",
                result
                    .error
                    .clone()
                    .unwrap_or_else(|| "unknown error".to_owned())
            ),
        )),
    }
}

/// Record a run's durable `tool-workflow/*` events in the calling session.
struct SessionRecorder {
    session: dsh_session::SessionHandle,
}

impl WorkflowObserver for SessionRecorder {
    fn start(&self, info: &WorkflowRunInfo) {
        let _ = self.session.append(
            "tool-workflow/run-start",
            json!({"runId": info.id, "name": info.meta.name}),
            None,
            Vec::new(),
        );
    }

    fn agent_start(&self, info: &WorkflowRunInfo, agent: &WorkflowAgentInfo) {
        let mut data = json!({
            "runId": info.id,
            "seq": agent.seq,
            "label": agent.label,
            "childId": agent.child_id,
        });
        if let Some(phase) = agent.phase.as_ref() {
            data["phase"] = json!(phase);
        }
        let _ = self
            .session
            .append("tool-workflow/agent-start", data, None, Vec::new());
    }

    fn agent_end(&self, info: &WorkflowRunInfo, agent: &WorkflowAgentEndInfo) {
        let _ = self.session.append(
            "tool-workflow/agent-end",
            json!({
                "runId": info.id,
                "seq": agent.info.seq,
                "outcome": agent.outcome.as_str(),
            }),
            None,
            Vec::new(),
        );
    }

    fn end(&self, info: &WorkflowRunInfo, result: &WorkflowResultInfo) {
        let _ = self.session.append(
            "tool-workflow/run-end",
            json!({"runId": info.id, "stopReason": result.stop_reason.as_str()}),
            None,
            Vec::new(),
        );
    }
}

#[async_trait::async_trait]
impl Tool for WorkflowTool {
    fn name(&self) -> &str {
        &self.config.tool_name
    }

    fn description(&self) -> &str {
        WORKFLOW_DESCRIPTION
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
        if arguments.get("run_in_background").and_then(Value::as_bool) == Some(true) {
            return Err(ToolError::new(
                "INVALID_ARGS",
                "run_in_background is disabled for this tool",
            ));
        }
        let script = arguments
            .get("script")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let meta = arguments.get("meta").cloned().unwrap_or(Value::Null);
        let args = arguments.get("args").cloned();
        let observer: Option<Arc<dyn WorkflowObserver>> = context.session.as_ref().map(|session| {
            Arc::new(SessionRecorder {
                session: session.clone(),
            }) as Arc<dyn WorkflowObserver>
        });
        let run = self
            .engine
            .start(WorkflowStartRequest {
                script,
                meta,
                args,
                subagent_provider: None,
                max_total_agents: None,
                cwd: context.working_dir.clone(),
                signal: Some(context.signal.clone()),
                observer,
            })
            .map_err(|error| workflow_tool_error(&error))?;
        let name = run.meta.name.clone();
        let result = run.result().await;
        run.dispose().await;
        if let Some(error) = stop_reason_error(&result) {
            return Err(error);
        }
        let content = render_result(
            &name,
            result.agents_started,
            &result.value,
            self.config.max_result_chars,
        );
        let value = json!({
            "kind": "foreground",
            "runId": run.id,
            "agentsStarted": result.agents_started,
            "result": result.value,
        });
        Ok(ToolOutput::new(
            value,
            vec![json!({"type": "text", "text": content})],
        ))
    }
}

fn workflow_tool_error(error: &WorkflowError) -> ToolError {
    ToolError::new(error.code_str(), error.message.clone())
}
