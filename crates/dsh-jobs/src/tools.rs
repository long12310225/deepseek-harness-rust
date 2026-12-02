//! Model-facing `job_output`, `job_list`, and `job_kill` tools over the
//! registry.
//!
//! Ports `packages/jobs/tool-jobs/src/index.ts`. Completion notices delivered
//! to an agent's inbox, wait release on user steer, and the durable
//! `job/registered` / `job/settled` session events belong to the agent-inbox
//! and session-event work (Wave 3.2/W4.6); the tool surface here is complete.

use std::sync::Arc;

use dsh_tools::{Tool, ToolContext, ToolError, ToolOutput, ToolRegistry, object_schema};
use serde_json::{Value, json};

use crate::render::{fit_with_suffix, public_job, render_model_delta, status_line};
use crate::{JobRegistry, JobView, KillOutcome};

/// Default `job_output` wait when `wait: true` names no timeout.
pub const DEFAULT_WAIT_TIMEOUT_MS: u64 = 30_000;
/// Hard cap on any single `job_output` wait.
pub const MAX_WAIT_TIMEOUT_MS: u64 = 600_000;

fn invalid_arguments(message: impl Into<String>) -> ToolError {
    ToolError::new("INVALID_ARGS", message)
}

/// The public projection shared by the three job-control schemas.
#[must_use]
pub fn public_job_schema() -> Value {
    object_schema(
        &[
            ("id", json!({"type": "string"})),
            ("kind", json!({"type": "string"})),
            ("label", json!({"type": "string"})),
            (
                "status",
                json!({
                    "type": "string",
                    "enum": ["running", "stopping", "completed", "killed", "failed"],
                }),
            ),
            ("detail", json!({"type": "string"})),
            ("startedAt", json!({"type": "integer"})),
            ("finishedAt", json!({"type": "integer"})),
        ],
        &["id", "kind", "label", "status", "startedAt"],
    )
}

/// The public projection of one job as plain JSON.
#[must_use]
pub fn public_job_value(job: &JobView) -> Value {
    let snapshot = public_job(job);
    let mut value = json!({
        "id": snapshot.id,
        "kind": snapshot.kind,
        "label": snapshot.label,
        "status": snapshot.status,
        "startedAt": snapshot.started_at,
    });
    let object = value.as_object_mut().expect("object");
    if let Some(detail) = snapshot.detail {
        object.insert("detail".to_owned(), Value::String(detail));
    }
    if let Some(finished_at) = snapshot.finished_at {
        object.insert("finishedAt".to_owned(), json!(finished_at));
    }
    value
}

fn validate_job_id(arguments: &Value) -> Result<String, ToolError> {
    let raw = arguments
        .get("job_id")
        .and_then(Value::as_str)
        .ok_or_else(|| invalid_arguments("job_id must be a string"))?;
    if raw.is_empty() {
        return Err(invalid_arguments(format!(
            "invalid job_id: expected a non-empty string, got {}",
            json!(raw)
        )));
    }
    Ok(raw.to_owned())
}

fn caller(context: &ToolContext) -> Option<&str> {
    context.session_id.as_deref()
}

fn text_content(text: String) -> Vec<Value> {
    vec![json!({"type": "text", "text": text})]
}

/// `job_output` tool.
pub struct JobOutputTool {
    jobs: Arc<JobRegistry>,
}

impl JobOutputTool {
    /// Build the tool.
    #[must_use]
    pub fn new(jobs: Arc<JobRegistry>) -> Self {
        Self { jobs }
    }
}

#[async_trait::async_trait]
impl Tool for JobOutputTool {
    fn name(&self) -> &str {
        "job_output"
    }

    fn description(&self) -> &str {
        "Read a background job: output since the previous read for stream jobs, or the result of a finished final-output job."
    }

    fn parameters(&self) -> Value {
        object_schema(
            &[
                (
                    "job_id",
                    json!({
                        "type": "string",
                        "description": "Job id returned by the tool that started the background work.",
                    }),
                ),
                (
                    "wait",
                    json!({
                        "type": "boolean",
                        "description": "Block until the job finishes or the timeout expires; a timed-out wait leaves the job running. Defaults to false.",
                    }),
                ),
                (
                    "timeout_ms",
                    json!({
                        "type": "number",
                        "description": "Max wait in milliseconds with wait: true. Defaults to and is capped by configuration.",
                    }),
                ),
            ],
            &["job_id"],
        )
    }

    fn output_schema(&self) -> Value {
        object_schema(
            &[
                ("text", json!({"type": "string"})),
                ("job", public_job_schema()),
            ],
            &["text", "job"],
        )
    }

    async fn execute(
        &self,
        arguments: &Value,
        context: &ToolContext,
    ) -> Result<ToolOutput, ToolError> {
        let job_id = validate_job_id(arguments)?;
        let timeout_ms = match arguments.get("timeout_ms") {
            None | Some(Value::Null) => None,
            Some(value) => match value.as_f64() {
                Some(number) if number.is_finite() && number > 0.0 => {
                    Some(number.round().min(u64::MAX as f64) as u64)
                }
                _ => {
                    return Err(invalid_arguments(format!(
                        "invalid timeout_ms: expected a positive number of milliseconds, got {}",
                        json!(value)
                    )));
                }
            },
        };
        let owner = caller(context);
        if arguments.get("wait").and_then(Value::as_bool) == Some(true) {
            let wait_ms = timeout_ms
                .unwrap_or(DEFAULT_WAIT_TIMEOUT_MS)
                .min(MAX_WAIT_TIMEOUT_MS);
            match self
                .jobs
                .wait(&job_id, wait_ms, owner, Some(&context.signal))
                .await
            {
                Ok(_) => {}
                Err(error) if error.code == "ABORTED" => {
                    return Err(ToolError::new("ABORTED", "tool call cancelled"));
                }
                Err(error) => return Err(error.into()),
            }
        }
        let read = self.jobs.read(&job_id, owner)?;
        let mut body = render_model_delta(&read.chunks, read.lossy, &read.job.output.spill_paths);
        if let Some(result) = &read.result {
            if !body.is_empty() && !body.ends_with('\n') {
                body.push('\n');
            }
            body.push_str(result);
        }
        let job = public_job(&read.job);
        let value_text = body;
        let rendered = if value_text.is_empty() {
            "(no new output)".to_owned()
        } else {
            value_text.clone()
        };
        let base = rendered.strip_suffix('\n').unwrap_or(&rendered).to_owned();
        let text = fit_with_suffix(
            &base,
            &format!("\n{}", status_line(&job)),
            read.job.output_limit_bytes,
            "\n[output truncated]",
        );
        Ok(ToolOutput::new(
            json!({"text": value_text, "job": public_job_value(&read.job)}),
            text_content(text),
        ))
    }
}

/// `job_list` tool.
pub struct JobListTool {
    jobs: Arc<JobRegistry>,
}

impl JobListTool {
    /// Build the tool.
    #[must_use]
    pub fn new(jobs: Arc<JobRegistry>) -> Self {
        Self { jobs }
    }
}

#[async_trait::async_trait]
impl Tool for JobListTool {
    fn name(&self) -> &str {
        "job_list"
    }

    fn description(&self) -> &str {
        "List your background jobs (running and finished) with their ids, kinds, and statuses."
    }

    fn parameters(&self) -> Value {
        object_schema(&[], &[])
    }

    fn output_schema(&self) -> Value {
        json!({"type": "array", "items": public_job_schema()})
    }

    async fn execute(
        &self,
        _arguments: &Value,
        context: &ToolContext,
    ) -> Result<ToolOutput, ToolError> {
        let jobs = self.jobs.list(caller(context));
        let text = if jobs.is_empty() {
            "(no background jobs)".to_owned()
        } else {
            jobs.iter()
                .map(|job| {
                    format!(
                        "{} [{}] {} —{}",
                        job.id,
                        job.kind,
                        job.status.as_str(),
                        job.label
                    )
                })
                .collect::<Vec<_>>()
                .join("\n")
        };
        let value = Value::Array(jobs.iter().map(public_job_value).collect());
        Ok(ToolOutput::new(value, text_content(text)))
    }
}

/// `job_kill` tool.
pub struct JobKillTool {
    jobs: Arc<JobRegistry>,
}

impl JobKillTool {
    /// Build the tool.
    #[must_use]
    pub fn new(jobs: Arc<JobRegistry>) -> Self {
        Self { jobs }
    }
}

#[async_trait::async_trait]
impl Tool for JobKillTool {
    fn name(&self) -> &str {
        "job_kill"
    }

    fn description(&self) -> &str {
        "Request cancellation of a running background job."
    }

    fn parameters(&self) -> Value {
        object_schema(
            &[
                (
                    "job_id",
                    json!({
                        "type": "string",
                        "description": "Job id returned by the tool that started the background work.",
                    }),
                ),
                (
                    "reason",
                    json!({
                        "type": "string",
                        "description": "Optional short reason, recorded in the log and forwarded to the job.",
                    }),
                ),
            ],
            &["job_id"],
        )
    }

    fn output_schema(&self) -> Value {
        object_schema(
            &[
                (
                    "outcome",
                    json!({
                        "type": "string",
                        "enum": ["cancellation-requested", "already-finished"],
                    }),
                ),
                ("job", public_job_schema()),
            ],
            &["outcome", "job"],
        )
    }

    async fn execute(
        &self,
        arguments: &Value,
        context: &ToolContext,
    ) -> Result<ToolOutput, ToolError> {
        let job_id = validate_job_id(arguments)?;
        let owner = caller(context);
        let reason = arguments.get("reason").and_then(Value::as_str);
        let outcome = self.jobs.kill(&job_id, owner, reason)?;
        let job = self.jobs.get(&job_id, owner)?;
        let public = public_job(&job);
        let (outcome_text, text) = match outcome {
            KillOutcome::AlreadyFinished => (
                "already-finished",
                format!(
                    "job {} had already finished {}",
                    public.id,
                    status_line(&public)
                ),
            ),
            KillOutcome::Requested => (
                "cancellation-requested",
                format!("requested cancellation of job {}", public.id),
            ),
        };
        let text = fit_with_suffix(&text, "", job.output_limit_bytes, "\n[result truncated]");
        Ok(ToolOutput::new(
            json!({"outcome": outcome_text, "job": public_job_value(&job)}),
            text_content(text),
        ))
    }
}

/// Register the three job-control tools.
///
/// # Errors
///
/// Returns the registry rejection message for an unsupported schema or a
/// duplicate tool name.
pub fn register_tools(registry: &mut ToolRegistry, jobs: Arc<JobRegistry>) -> Result<(), String> {
    registry.register(Arc::new(JobOutputTool::new(jobs.clone())))?;
    registry.register(Arc::new(JobListTool::new(jobs.clone())))?;
    registry.register(Arc::new(JobKillTool::new(jobs)))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        JobChannel, JobHooks, JobOutcome, JobOutputSource, JobRegistryConfig, JobSourceRead,
        JobSpec,
    };
    use dsh_tools::ToolPipeline;
    use std::path::Path;

    struct TextSource {
        text: String,
        channel: Option<JobChannel>,
    }

    impl JobOutputSource for TextSource {
        fn channel(&self) -> Option<JobChannel> {
            self.channel
        }

        fn read(&self, from_byte: u64) -> JobSourceRead {
            if from_byte > 0 {
                return JobSourceRead::default();
            }
            JobSourceRead {
                text: self.text.clone(),
                next_offset: self.text.len() as u64,
                lossy: false,
                spill_path: None,
            }
        }
    }

    fn context(dir: &Path, session: &str) -> ToolContext {
        let mut context = ToolContext::new("call", dir);
        context.session_id = Some(session.to_owned());
        context
    }

    async fn registry_with(text: &str, exit_code: i32) -> (Arc<JobRegistry>, String) {
        let registry = Arc::new(JobRegistry::new());
        let source = TextSource {
            text: text.to_owned(),
            channel: Some(JobChannel::Stdout),
        };
        let id = registry
            .start(JobSpec {
                kind: "bash".to_owned(),
                label: "echo hi".to_owned(),
                owner: None,
                output_limit_bytes: None,
                output: vec![Arc::new(source)],
                run: Box::new(move |_handle| JobHooks {
                    cancel: Arc::new(|_| {}),
                    done: Box::pin(async move {
                        let mut outcome = JobOutcome::completed(format!("exit code: {exit_code}"));
                        outcome.exit_code = Some(exit_code);
                        outcome
                    }),
                }),
            })
            .expect("start");
        registry.wait(&id, 5_000, None, None).await.expect("settle");
        (registry, id)
    }

    #[tokio::test]
    async fn job_output_renders_delta_then_status() {
        let (registry, id) = registry_with("hello\n", 0).await;
        let tool = JobOutputTool::new(registry);
        let output = tool
            .execute(
                &json!({"job_id": id}),
                &context(Path::new("."), "session-a"),
            )
            .await
            .expect("output");
        assert_eq!(
            output.content[0]["text"],
            "hello\n[status: completed, exit code: 0]"
        );
        assert_eq!(output.value["text"], "hello\n");
        assert_eq!(output.value["job"]["status"], "completed");
        assert_eq!(output.value["job"]["detail"], "exit code: 0");
        assert_eq!(output.value["job"]["kind"], "bash");

        // The cursor consumed the delta: a second read has no new output.
        let output = tool
            .execute(
                &json!({"job_id": id}),
                &context(Path::new("."), "session-a"),
            )
            .await
            .expect("output");
        assert_eq!(
            output.content[0]["text"],
            "(no new output)\n[status: completed, exit code: 0]"
        );
    }

    #[tokio::test]
    async fn job_output_validates_ids_and_waits() {
        let (registry, id) = registry_with("x", 0).await;
        let tool = JobOutputTool::new(registry);
        let error = tool
            .execute(&json!({"job_id": ""}), &context(Path::new("."), "s"))
            .await
            .expect_err("empty id");
        assert_eq!(error.code, "INVALID_ARGS");
        assert_eq!(
            error.message,
            "invalid job_id: expected a non-empty string, got \"\""
        );
        let error = tool
            .execute(
                &json!({"job_id": id, "timeout_ms": -1}),
                &context(Path::new("."), "s"),
            )
            .await
            .expect_err("bad timeout");
        assert_eq!(error.code, "INVALID_ARGS");
        assert!(
            error
                .message
                .starts_with("invalid timeout_ms: expected a positive number")
        );
        let output = tool
            .execute(
                &json!({"job_id": id, "wait": true}),
                &context(Path::new("."), "s"),
            )
            .await
            .expect("wait");
        assert!(
            output.content[0]["text"]
                .as_str()
                .unwrap()
                .contains("[status:")
        );
    }

    #[tokio::test]
    async fn job_list_reports_ids_kinds_and_statuses() {
        let (registry, id) = registry_with("x", 0).await;
        let tool = JobListTool::new(registry);
        let output = tool
            .execute(&json!({}), &context(Path::new("."), "s"))
            .await
            .expect("list");
        assert_eq!(
            output.content[0]["text"],
            format!("{id} [bash] completed —echo hi")
        );
        assert_eq!(output.value[0]["id"], id.as_str());
    }

    #[tokio::test]
    async fn job_list_reports_an_empty_registry() {
        let registry = Arc::new(JobRegistry::new());
        let tool = JobListTool::new(registry);
        let output = tool
            .execute(&json!({}), &context(Path::new("."), "s"))
            .await
            .expect("list");
        assert_eq!(output.content[0]["text"], "(no background jobs)");
        assert_eq!(output.value, json!([]));
    }

    #[tokio::test]
    async fn job_kill_renders_requested_cancellation_and_settled_jobs() {
        let registry = Arc::new(JobRegistry::new());
        let (release, wait) = tokio::sync::watch::channel(false);
        let mut wait = wait;
        let id = registry
            .start(JobSpec {
                kind: "bash".to_owned(),
                label: "sleep 60".to_owned(),
                owner: None,
                output_limit_bytes: None,
                output: Vec::new(),
                run: Box::new(move |_handle| JobHooks {
                    cancel: Arc::new(move |_reason| {
                        let _ = release.send(true);
                    }),
                    done: Box::pin(async move {
                        let _ = wait.changed().await;
                        JobOutcome::killed("signal: SIGTERM")
                    }),
                }),
            })
            .expect("start");
        let tool = JobKillTool::new(registry.clone());
        let output = tool
            .execute(
                &json!({"job_id": id, "reason": "stale"}),
                &context(Path::new("."), "s"),
            )
            .await
            .expect("kill");
        assert_eq!(
            output.content[0]["text"],
            format!("requested cancellation of job {id}")
        );
        assert_eq!(output.value["outcome"], "cancellation-requested");
        registry.wait(&id, 5_000, None, None).await.expect("settle");
        let output = tool
            .execute(&json!({"job_id": id}), &context(Path::new("."), "s"))
            .await
            .expect("kill again");
        assert_eq!(output.value["outcome"], "already-finished");
        assert!(
            output.content[0]["text"]
                .as_str()
                .unwrap()
                .starts_with(&format!("job {id} had already finished [status: killed"))
        );
    }

    #[tokio::test]
    async fn ownership_is_enforced_through_the_tools() {
        let registry =
            Arc::new(JobRegistry::with_config(JobRegistryConfig::default()).expect("cfg"));
        let id = registry
            .start(JobSpec {
                kind: "bash".to_owned(),
                label: "owned".to_owned(),
                owner: Some("session-a".to_owned()),
                output_limit_bytes: None,
                output: Vec::new(),
                run: Box::new(|_handle| JobHooks {
                    cancel: Arc::new(|_| {}),
                    done: Box::pin(async { JobOutcome::completed("exit code: 0") }),
                }),
            })
            .expect("start");
        let _ = registry.wait(&id, 5_000, Some("session-a"), None).await;
        let tool = JobOutputTool::new(registry);
        let error = tool
            .execute(
                &json!({"job_id": id}),
                &context(Path::new("."), "session-b"),
            )
            .await
            .expect_err("fenced");
        assert_eq!(error.code, "JOB_FOREIGN_SESSION");
        assert_eq!(
            error.message,
            format!("job {id} belongs to another session")
        );
        // A context without a session can never read an owned job.
        let anonymous = ToolContext::new("call", Path::new("."));
        let error = tool
            .execute(&json!({"job_id": id}), &anonymous)
            .await
            .expect_err("fenced");
        assert_eq!(error.code, "JOB_FOREIGN_SESSION");
    }

    #[test]
    fn tools_register_with_supported_schemas() {
        let registry = Arc::new(JobRegistry::new());
        let mut tools = ToolRegistry::new();
        register_tools(&mut tools, registry).expect("register");
        assert_eq!(tools.names(), vec!["job_kill", "job_list", "job_output"]);
        assert!(tools.get("job_output").is_some());
        let _ = ToolPipeline::default();
    }
}
