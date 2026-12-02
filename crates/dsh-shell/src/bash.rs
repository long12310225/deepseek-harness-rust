//! The model-facing `bash` tool over the shell executor and the job registry.
//!
//! Ports `packages/shell/tool-bash/src/index.ts`. While a job registry is
//! composed, every call registers its process with it as it starts:
//! `run_in_background` returns the id at once, and a foreground call that
//! reaches its timeout is promoted to a background job when
//! `promote_on_timeout` is set, returning the same id and the output so far.
//! Without a registry the tool is foreground-only and the executor's deadline
//! kills the command.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use dsh_interaction::ApprovalService;
use dsh_jobs::{
    CancelFn, JobChannel, JobError, JobHooks, JobOutcome, JobOutputSource, JobRegistry,
    JobSourceRead, JobSpec, JobStatus,
};
use dsh_permissions::{
    ESCALATION_TARGETS, EscalationApproval, EscalationRequest, PermissionMode, approve_escalation,
    validate_escalation_args,
};
use dsh_sandbox::{SandboxExecutionPolicy, SandboxMode, SandboxProvider};
use dsh_subprocess::SubprocessError;
use dsh_tools::{Tool, ToolContext, ToolError, ToolOutput, object_schema};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use crate::env::{DshEnvConfig, collect_dsh_env};
use crate::executor::{ExecutorConfig, LocalBashExecutor};
use crate::render::{
    render_job_read_with_escalation, render_promoted, render_result_with_escalation, ring_delta,
};
use crate::types::{
    Expiry, SandboxInfo, ShellExecRequest, ShellExecSpec, ShellExecution, ShellProcessStatus,
    ShellRunResult,
};

/// Configuration for the `bash` tool plugin.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShellConfig {
    /// Default per-call timeout handed to the executor.
    pub default_timeout_ms: u64,
    /// Maximum accepted timeout.
    pub max_timeout_ms: u64,
    /// Bytes kept from the tail of each stream.
    pub max_output_bytes: usize,
    /// Bytes kept in each stream's whole-output spill file.
    pub max_spill_bytes: u64,
    /// SIGTERM-to-SIGKILL grace period.
    pub grace_ms: u64,
    /// Default working directory (the session working directory overrides it).
    pub cwd: Option<PathBuf>,
    /// Directory receiving spill files; `None` uses the system temp directory.
    pub spill_dir: Option<PathBuf>,
    /// DeepSeek Harness home exposed as `DSH_HOME`.
    pub dsh_home: Option<PathBuf>,
    /// Executable exposed as `DSH_NODE_EXECUTABLE`.
    pub node_executable: Option<String>,
    /// Expose `run_in_background` while a job registry is composed (default
    /// true); disabled calls are also rejected.
    pub enable_run_in_background: bool,
    /// Keep a foreground command that reaches its timeout running as a
    /// background job instead of killing it (default true).
    pub promote_on_timeout: bool,
}

impl Default for ShellConfig {
    fn default() -> Self {
        Self {
            default_timeout_ms: 120_000,
            max_timeout_ms: 600_000,
            max_output_bytes: 64_000,
            max_spill_bytes: 64 * 1024 * 1024,
            grace_ms: 3_000,
            cwd: None,
            spill_dir: None,
            dsh_home: None,
            node_executable: None,
            enable_run_in_background: true,
            promote_on_timeout: true,
        }
    }
}

impl ShellConfig {
    /// Executor settings derived from this tool configuration.
    #[must_use]
    pub fn executor_config(&self) -> ExecutorConfig {
        ExecutorConfig {
            cwd: self.cwd.clone(),
            timeout_ms: self.default_timeout_ms,
            max_timeout_ms: self.max_timeout_ms,
            max_output_bytes: self.max_output_bytes,
            max_spill_bytes: self.max_spill_bytes,
            grace_ms: self.grace_ms,
            spill_dir: self.spill_dir.clone(),
        }
    }

    /// Reject settings the executor cannot run with.
    ///
    /// # Errors
    ///
    /// Returns the validation message naming the unusable field.
    pub fn validate(&self) -> Result<(), String> {
        self.executor_config().validate()
    }
}

/// Resolves the file-effect policy a `bash` call runs under.
///
/// The policy owner (a preset deployment, or a session's logged `sandbox/mode`)
/// resolves the calling session's mode and working directory at every call, so
/// the tool asks per execution rather than capturing one mode at mount time.
/// [`FixedSandboxPolicy`] is the deployment-wide case.
pub trait SandboxPolicyResolver: Send + Sync + std::fmt::Debug {
    /// The policy for one tool execution, or `None` for an unconfined
    /// composition that mounts no policy at all.
    fn resolve(&self, context: &ToolContext) -> Option<SandboxExecutionPolicy>;
}

/// A resolver that always answers with the same policy.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FixedSandboxPolicy(pub SandboxExecutionPolicy);

impl SandboxPolicyResolver for FixedSandboxPolicy {
    fn resolve(&self, _context: &ToolContext) -> Option<SandboxExecutionPolicy> {
        Some(self.0.clone())
    }
}

/// The `bash` tool.
pub struct BashTool {
    config: ShellConfig,
    executor: LocalBashExecutor,
    jobs: Option<Arc<JobRegistry>>,
    description: String,
    sandbox_policy: Option<Arc<dyn SandboxPolicyResolver>>,
    escalation_approval: Option<Arc<ApprovalService>>,
}

impl BashTool {
    /// Build the tool.
    ///
    /// # Errors
    ///
    /// Returns the configuration validation message.
    pub fn new(config: ShellConfig) -> Result<Self, String> {
        let executor = LocalBashExecutor::new(config.executor_config())?;
        Ok(Self {
            config,
            executor,
            jobs: None,
            description: bash_description(),
            sandbox_policy: None,
            escalation_approval: None,
        })
    }

    /// Attach a background job registry.
    #[must_use]
    pub fn with_jobs(mut self, jobs: Arc<JobRegistry>) -> Self {
        self.jobs = Some(jobs);
        self
    }

    /// Mount the sandbox provider that confines a confined policy.
    #[must_use]
    pub fn with_sandbox_provider(mut self, provider: Arc<dyn SandboxProvider>) -> Self {
        self.executor = self.executor.clone().with_sandbox(provider);
        self
    }

    /// Mount the policy resolver whose answer each call runs under.
    #[must_use]
    pub fn with_sandbox_policy(mut self, resolver: Arc<dyn SandboxPolicyResolver>) -> Self {
        self.sandbox_policy = Some(resolver);
        self
    }

    /// Mount the approval service a `sandbox_permissions` escalation asks.
    ///
    /// Escalation is only advertised while a sandboxing executor is mounted;
    /// this service is what resolves the one-shot grant for the wider retry.
    #[must_use]
    pub fn with_escalation_approval(mut self, approval: Arc<ApprovalService>) -> Self {
        self.escalation_approval = Some(approval);
        self
    }

    /// Whether this composition advertises the escalation fields.
    ///
    /// The oracle's rule is the executor capability, not the standing mode: a
    /// mounted sandboxing executor means the tool can offer a wider retry, so
    /// `sandbox_permissions`/`justification` are advertised even under
    /// `danger-full-access` (where no wider mode exists and a request is
    /// refused as unreachable).
    #[must_use]
    pub fn escalation_advertised(&self) -> bool {
        self.executor.has_sandbox()
    }

    /// Whether this composition exposes `run_in_background`.
    #[must_use]
    pub fn background_advertised(&self) -> bool {
        self.jobs.is_some() && self.config.enable_run_in_background
    }

    fn promote(&self) -> bool {
        self.background_advertised() && self.config.promote_on_timeout
    }

    fn dsh_env_config(&self) -> DshEnvConfig {
        DshEnvConfig {
            dsh_home: self.config.dsh_home.clone(),
            node_executable: self.config.node_executable.clone(),
            profile: None,
        }
    }

    /// The file-effect policy this execution runs under, when one is mounted.
    fn sandbox_policy(&self, context: &ToolContext) -> Option<SandboxExecutionPolicy> {
        self.sandbox_policy
            .as_ref()
            .and_then(|resolver| resolver.resolve(context))
    }

    /// Resolve a `sandbox_permissions` request through the approval seam.
    ///
    /// The standing policy is the call's effective mode. A request that repeats
    /// or narrows it is a no-op (the shared choreography returns it without an
    /// ask); a strictly wider target requires a one-shot approval and applies to
    /// this call only. Every refusal is the coded escalation error, so the
    /// registry records it rather than running the command at a narrower mode.
    async fn escalated_policy(
        &self,
        args: &BashArgs,
        context: &ToolContext,
        standing: Option<SandboxExecutionPolicy>,
    ) -> Result<Option<SandboxExecutionPolicy>, ToolError> {
        let Some(requested) = args.sandbox_permissions.as_deref() else {
            return Ok(standing);
        };
        // A reason without a mode is a pairing error `validate_args` already
        // reported; an omitted reason is a plain call.
        let Some(justification) = args.justification.as_deref() else {
            return Ok(standing);
        };
        let Some(standing) = standing else {
            return Err(ToolError::new(
                dsh_permissions::SANDBOX_ESCALATION_UNAVAILABLE,
                format!(
                    "sandbox escalation to \"{requested}\" requires approval, but no sandbox \
                     policy is composed"
                ),
            ));
        };
        let approved = approve_escalation(
            EscalationRequest {
                requested_mode: requested,
                justification,
                effective_mode: permission_mode(standing.mode),
                subject: "command",
            },
            EscalationApproval {
                service: self.escalation_approval.as_deref(),
                session: context.session.as_ref(),
                call_id: &context.call_id,
                tool_name: "bash",
                signal: Some(&context.signal),
            },
        )
        .await
        .map_err(|error| ToolError::new(error.code, error.message))?;
        Ok(Some(SandboxExecutionPolicy {
            mode: sandbox_mode(approved),
            ..standing
        }))
    }

    fn description_text(&self) -> &str {
        &self.description
    }

    fn parameter_schema(&self) -> Value {
        let promote = self.promote();
        let timeout_description = if promote {
            "Timeout in milliseconds. The executor applies its configured default and cap; on expiry the command moves to the background as a job instead of being killed."
        } else {
            "Timeout in milliseconds. The executor applies its configured default and cap, and kills the command on expiry."
        };
        let mut properties: Vec<(&str, Value)> = vec![
            (
                "description",
                json!({
                    "type": "string",
                    "description": "Clear, concise description of what this command does in active voice, 5-10 words (shown in the UI). Examples: \"ls\" → \"List files in current directory\"; \"git status\" → \"Show working tree status\"; \"npm install\" → \"Install package dependencies\".",
                }),
            ),
            (
                "command",
                json!({"type": "string", "description": "The bash command to execute."}),
            ),
            (
                "timeoutMs",
                json!({"type": "number", "description": timeout_description}),
            ),
            (
                "workdir",
                json!({
                    "type": "string",
                    "description": "Working directory for this command. Defaults to the session workspace; a relative path is resolved against it.",
                }),
            ),
        ];
        if self.background_advertised() {
            properties.push((
                "run_in_background",
                json!({
                    "type": "boolean",
                    "description": "Run in the background and return a job id immediately (collect with job_output, stop with job_kill). No timeout applies.",
                }),
            ));
        }
        if self.escalation_advertised() {
            // Advertised only with a sandboxing executor: a request the tool
            // cannot honour would otherwise be a field the schema offers and the
            // composition rejects.
            properties.push((
                "sandbox_permissions",
                json!({
                    "type": "string",
                    "enum": ESCALATION_TARGETS,
                    "description": dsh_permissions::sandbox_permissions_description("command"),
                }),
            ));
            properties.push((
                "justification",
                json!({
                    "type": "string",
                    "description": justification_description("command"),
                }),
            ));
        }
        object_schema(&properties, &["description", "command"])
    }
}

/// The oracle's `justification` parameter description for one enforcing family.
fn justification_description(subject: &str) -> String {
    format!(
        "Required with sandbox_permissions: one sentence for the user explaining why this exact \
         {subject} needs the wider access. Use the language of the user’s current request."
    )
}

/// The permission-mode spelling of a per-call sandbox policy's mode.
fn permission_mode(mode: SandboxMode) -> PermissionMode {
    match mode {
        SandboxMode::ReadOnly => PermissionMode::ReadOnly,
        SandboxMode::WorkspaceWrite => PermissionMode::WorkspaceWrite,
        SandboxMode::DangerFullAccess => PermissionMode::DangerFullAccess,
    }
}

/// The sandbox mode an approved permission mode selects.
fn sandbox_mode(mode: PermissionMode) -> SandboxMode {
    match mode {
        PermissionMode::ReadOnly => SandboxMode::ReadOnly,
        PermissionMode::WorkspaceWrite => SandboxMode::WorkspaceWrite,
        PermissionMode::DangerFullAccess => SandboxMode::DangerFullAccess,
    }
}

fn bash_description() -> String {
    let prefix = dsh_subprocess::DSH_ENV_PREFIX;
    format!(
        "Execute a bash command (`bash -c`) and return its stdout/stderr. \
         Each call runs in a fresh shell; pass `workdir` instead of using `cd`. \
         Managed `${prefix}*` variables expose current harness environment facts. \
         Long output is truncated to its tail; the full output is saved to a file whose path is reported when available. \
         Provide `description` before `command` in the arguments. \
         Before any delete or move, verify that the resolved absolute target path is the intended one; never run it against a computed path you have not checked. \
         An unset variable expands to an empty string, so guard variables in such paths with `${{VAR:?}}`. \
         Commands may run under a file sandbox; a blocked file operation is reported as `[sandbox: file access denied under <mode> mode]`, a policy denial: do not retry another way."
    )
}

fn tail_schema() -> Value {
    object_schema(
        &[
            ("text", json!({"type": "string"})),
            ("truncated", json!({"type": "boolean"})),
            ("spillPath", json!({"type": "string"})),
        ],
        &["text", "truncated"],
    )
}

fn bash_output_schema() -> Value {
    let background = object_schema(
        &[
            ("kind", json!({"type": "string", "const": "background"})),
            ("jobId", json!({"type": "string"})),
            ("cwd", json!({"type": "string"})),
        ],
        &["kind", "jobId", "cwd"],
    );
    let promoted = object_schema(
        &[
            ("kind", json!({"type": "string", "const": "promoted"})),
            ("cwd", json!({"type": "string"})),
            ("jobId", json!({"type": "string"})),
            ("timeoutMs", json!({"type": "number"})),
            ("output", json!({"type": "string"})),
        ],
        &["kind", "cwd", "jobId", "timeoutMs", "output"],
    );
    let foreground = object_schema(
        &[
            ("kind", json!({"type": "string", "const": "foreground"})),
            ("cwd", json!({"type": "string"})),
            (
                "exitCode",
                json!({"oneOf": [{"type": "integer"}, {"type": "null"}]}),
            ),
            (
                "signal",
                json!({"oneOf": [{"type": "string"}, {"type": "null"}]}),
            ),
            ("timedOut", json!({"type": "boolean"})),
            ("aborted", json!({"type": "boolean"})),
            ("stopped", json!({"type": "string"})),
            ("timeoutMs", json!({"type": "number"})),
            ("stdout", tail_schema()),
            ("stderr", tail_schema()),
            (
                "sandbox",
                object_schema(
                    &[
                        ("mode", json!({"type": "string"})),
                        ("denied", json!({"type": "boolean"})),
                        ("enforcement", json!({"type": "string"})),
                        ("runnerFailed", json!({"type": "boolean"})),
                    ],
                    &["mode", "denied"],
                ),
            ),
        ],
        &[
            "kind",
            "cwd",
            "exitCode",
            "signal",
            "timedOut",
            "aborted",
            "timeoutMs",
            "stdout",
            "stderr",
        ],
    );
    json!({"oneOf": [background, promoted, foreground]})
}

/// Parsed tool arguments; `execute` validates value constraints the parameter
/// schema cannot express.
#[derive(Clone, Debug, Default)]
struct BashArgs {
    command: String,
    description: String,
    timeout_ms: Option<u64>,
    workdir: Option<String>,
    run_in_background: bool,
    sandbox_permissions: Option<String>,
    justification: Option<String>,
}

fn invalid_arguments(detail: &str) -> ToolError {
    ToolError::new("INVALID_ARGUMENTS", format!("invalid arguments: {detail}"))
}

fn parse_args(arguments: &Value) -> Result<BashArgs, ToolError> {
    let command = arguments
        .get("command")
        .and_then(Value::as_str)
        .ok_or_else(|| invalid_arguments("missing required property \"command\""))?
        .to_owned();
    let description = arguments
        .get("description")
        .and_then(Value::as_str)
        .ok_or_else(|| invalid_arguments("missing required property \"description\""))?
        .to_owned();
    let timeout_ms = match arguments.get("timeoutMs") {
        None | Some(Value::Null) => None,
        Some(value) => match value.as_f64() {
            Some(number) if number.is_finite() && number > 0.0 => {
                Some(number.round().min(u64::MAX as f64) as u64)
            }
            _ => {
                return Err(invalid_arguments(&format!(
                    "invalid timeoutMs: expected a positive number, got {}",
                    json!(value)
                )));
            }
        },
    };
    Ok(BashArgs {
        command,
        description,
        timeout_ms,
        workdir: arguments
            .get("workdir")
            .and_then(Value::as_str)
            .map(str::to_owned),
        run_in_background: arguments.get("run_in_background").and_then(Value::as_bool)
            == Some(true),
        sandbox_permissions: arguments
            .get("sandbox_permissions")
            .and_then(Value::as_str)
            .map(str::to_owned),
        justification: arguments
            .get("justification")
            .and_then(Value::as_str)
            .map(str::to_owned),
    })
}

/// Validate the value constraints the parameter schema cannot express.
///
/// The order is the oracle's: reject fields this composition does not advertise,
/// then the background opt-out, then the escalation pairing relative to the
/// call's effective mode (repeating it needs no justification).
fn validate_args(
    args: &BashArgs,
    enable_run_in_background: bool,
    escalation_advertised: bool,
    effective_mode: Option<SandboxMode>,
) -> Result<(), ToolError> {
    if args.command.trim().is_empty() {
        return Err(invalid_arguments(
            "invalid command: expected a non-empty string",
        ));
    }
    if args.description.trim().is_empty() {
        return Err(invalid_arguments(
            "invalid description: expected a non-empty string",
        ));
    }
    let justification_given = args
        .justification
        .as_deref()
        .is_some_and(|value| !value.trim().is_empty());
    if !escalation_advertised && (args.sandbox_permissions.is_some() || justification_given) {
        return Err(invalid_arguments(
            "sandbox_permissions and justification are not available in this composition (no sandboxing executor to escalate)",
        ));
    }
    if !enable_run_in_background && args.run_in_background {
        return Err(invalid_arguments(
            "run_in_background is disabled for this deployment (enableRunInBackground: false)",
        ));
    }
    // Repeating the standing mode is a no-op that needs neither a reason nor an
    // approval.
    if args.sandbox_permissions.is_some()
        && args.sandbox_permissions.as_deref() == mode_name(effective_mode)
    {
        return Ok(());
    }
    let justification = match (
        args.sandbox_permissions.as_deref(),
        args.justification.as_deref(),
    ) {
        (None, Some(value)) if value.trim().is_empty() => None,
        _ => args.justification.as_deref(),
    };
    validate_escalation_args(args.sandbox_permissions.as_deref(), justification)
        .map_err(|error| ToolError::new(error.code, error.message))?;
    Ok(())
}

/// The stable spelling of a mode, when one is known.
fn mode_name(mode: Option<SandboxMode>) -> Option<&'static str> {
    mode.map(SandboxMode::as_str)
}

/// Resolve a relative per-call override against the session's current
/// directory.
#[must_use]
pub fn resolve_workdir(model_workdir: Option<&str>, session_cwd: &Path) -> PathBuf {
    match model_workdir {
        None => session_cwd.to_path_buf(),
        Some(value) => {
            let path = Path::new(value);
            if path.is_absolute() {
                path.to_path_buf()
            } else {
                session_cwd.join(path)
            }
        }
    }
}

fn tool_aborted() -> ToolError {
    ToolError::new("ABORTED", "tool call aborted")
}

fn launch_failure(error: SubprocessError) -> ToolError {
    ToolError::new(error.code, error.message)
}

fn launch_failure_job(error: JobError) -> ToolError {
    ToolError::new(error.code, error.message)
}

fn collected_json(output: &dsh_subprocess::CollectedOutput) -> Value {
    let mut value = json!({"text": output.text, "truncated": output.truncated});
    if let Some(spill) = &output.spill_path {
        value["spillPath"] = json!(spill);
    }
    value
}

fn sandbox_json(sandbox: &SandboxInfo) -> Value {
    let mut value = json!({"mode": sandbox.mode, "denied": sandbox.denied});
    if let Some(enforcement) = &sandbox.enforcement {
        value["enforcement"] = json!(enforcement);
    }
    if let Some(runner_failed) = sandbox.runner_failed {
        value["runnerFailed"] = json!(runner_failed);
    }
    value
}

fn canonical_result(result: &ShellRunResult, cwd: &str, stopped: Option<&str>) -> Value {
    let mut value = json!({
        "kind": "foreground",
        "cwd": cwd,
        "exitCode": result.exit_code,
        "signal": result.signal,
        "timedOut": result.timed_out,
        "aborted": result.aborted,
        "timeoutMs": result.timeout_ms,
        "stdout": collected_json(&result.stdout),
        "stderr": collected_json(&result.stderr),
    });
    if let Some(sandbox) = &result.sandbox {
        value["sandbox"] = sandbox_json(sandbox);
    }
    if let Some(stopped) = stopped {
        value["stopped"] = json!(stopped);
    }
    value
}

fn text_output(value: Value, text: String, cwd: &str) -> ToolOutput {
    let mut output = ToolOutput::new(value, vec![json!({"type": "text", "text": text})]);
    output.meta = Some(json!({"cwd": cwd}));
    output
}

/// A registered command: its id, the process once the starter spawned it, the
/// reason an outside kill gave, and the original failure of a registration
/// whose process never published.
#[derive(Clone)]
struct StartedJob {
    id: String,
    process: Arc<Mutex<Option<Arc<ShellExecution>>>>,
    stopped: Arc<Mutex<Option<String>>>,
    failure: Arc<Mutex<Option<SubprocessError>>>,
}

impl StartedJob {
    fn process(&self) -> Option<Arc<ShellExecution>> {
        self.process
            .lock()
            .ok()
            .and_then(|slot| slot.as_ref().cloned())
    }

    fn stopped(&self) -> Option<String> {
        self.stopped
            .lock()
            .ok()
            .and_then(|slot| slot.as_ref().cloned())
    }

    fn failure(&self) -> Option<SubprocessError> {
        self.failure
            .lock()
            .ok()
            .and_then(|slot| slot.as_ref().cloned())
    }
}

/// One non-consuming offset reader over a started process's captured stream.
struct ProcessSource {
    channel: JobChannel,
    process: Arc<Mutex<Option<Arc<ShellExecution>>>>,
}

impl JobOutputSource for ProcessSource {
    fn channel(&self) -> Option<JobChannel> {
        Some(self.channel)
    }

    fn read(&self, from_byte: u64) -> JobSourceRead {
        let Some(process) = self
            .process
            .lock()
            .ok()
            .and_then(|slot| slot.as_ref().cloned())
        else {
            // Preparation has not published a process yet: nothing to read.
            return JobSourceRead {
                text: String::new(),
                next_offset: from_byte,
                lossy: false,
                spill_path: None,
            };
        };
        let read = match self.channel {
            JobChannel::Stderr => process.observed().stderr.read_from(from_byte),
            _ => process.observed().stdout.read_from(from_byte),
        };
        JobSourceRead {
            text: read.text,
            next_offset: read.next_offset,
            lossy: read.lossy,
            spill_path: read.spill_path,
        }
    }
}

fn process_sources(
    process: Arc<Mutex<Option<Arc<ShellExecution>>>>,
) -> Vec<Arc<dyn JobOutputSource>> {
    vec![
        Arc::new(ProcessSource {
            channel: JobChannel::Stdout,
            process: process.clone(),
        }),
        Arc::new(ProcessSource {
            channel: JobChannel::Stderr,
            process,
        }),
    ]
}

/// Map a settled background process onto the job-outcome vocabulary.
fn process_outcome(process: &ShellExecution, escalation_advertised: bool) -> JobOutcome {
    let mut outcome = if process.status() == ShellProcessStatus::Killed {
        JobOutcome::killed(match process.signal() {
            Some(signal) => format!("signal: {signal}"),
            None => "killed before exit".to_owned(),
        })
    } else {
        let code = process.exit_code().unwrap_or(0);
        let mut outcome = JobOutcome::completed(format!("exit code: {code}"));
        outcome.exit_code = Some(code);
        outcome
    };
    // A settled background process has no error channel left, so its sandbox
    // facts join the detail: a failed runner is a sandbox problem (the command
    // did not run), and a denial is a policy denial.
    if let Some(sandbox) = process.sandbox() {
        if sandbox.runner_failed == Some(true) {
            outcome.detail = Some(format!(
                "{}; [sandbox: the sandbox runner itself failed under {} mode — the command did not run; this is a sandbox problem, not a command failure]",
                outcome.detail.unwrap_or_default(),
                sandbox.mode
            ));
        } else if sandbox.denied {
            outcome.detail = Some(format!(
                "{}; [sandbox: file access denied under {} mode]",
                outcome.detail.unwrap_or_default(),
                sandbox.mode
            ));
            if escalation_advertised {
                outcome.detail = Some(format!(
                    "{}; {}",
                    outcome.detail.unwrap_or_default(),
                    dsh_permissions::escalation_hint_marker("command")
                ));
            }
        }
    }
    outcome
}

/// Adapt asynchronous shell preparation after job admission without exposing a
/// partial process.
fn process_job(
    executor: LocalBashExecutor,
    spec: ShellExecSpec,
    token: CancellationToken,
    process: Arc<Mutex<Option<Arc<ShellExecution>>>>,
    failure: Arc<Mutex<Option<SubprocessError>>>,
    escalation_advertised: bool,
) -> JobHooks {
    let cancel_token = token.clone();
    let cancel_process = process.clone();
    let cancel: CancelFn = Arc::new(move |_reason| {
        if cancel_token.is_cancelled() {
            return;
        }
        cancel_token.cancel();
        if let Some(process) = cancel_process
            .lock()
            .ok()
            .and_then(|slot| slot.as_ref().cloned())
        {
            process.kill();
        }
    });

    let done_token = token;
    let done_process = process;
    let done_failure = failure;
    let done = Box::pin(async move {
        let mut job_spec = spec;
        job_spec.signal = Some(done_token.clone());
        let execution = match executor.execute(job_spec).await {
            Ok(execution) => Arc::new(execution),
            Err(error) => {
                // A kill that arrived before publication is a killed job, not
                // a failure; anything else keeps its own identity.
                if done_token.is_cancelled() {
                    return JobOutcome::killed(error.message);
                }
                if let Ok(mut slot) = done_failure.lock() {
                    *slot = Some(error.clone());
                }
                return JobOutcome::failed(error.message);
            }
        };
        if let Ok(mut slot) = done_process.lock() {
            *slot = Some(execution.clone());
        }
        if done_token.is_cancelled() {
            execution.kill();
        }
        execution.done().await;
        process_outcome(&execution, escalation_advertised)
    });

    JobHooks { cancel, done }
}

impl BashTool {
    fn start_job(
        &self,
        jobs: &Arc<JobRegistry>,
        args: &BashArgs,
        context: &ToolContext,
        spec: &ShellExecSpec,
    ) -> Result<StartedJob, ToolError> {
        let process: Arc<Mutex<Option<Arc<ShellExecution>>>> = Arc::new(Mutex::new(None));
        let stopped: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
        let failure: Arc<Mutex<Option<SubprocessError>>> = Arc::new(Mutex::new(None));
        let token = CancellationToken::new();
        let executor = self.executor.clone();
        let job_spec = spec.clone();
        let job_process = process.clone();
        let job_failure = failure.clone();
        let job_stopped = stopped.clone();
        let cancel_token = token.clone();
        let cancel_process = process.clone();
        let escalation_advertised = self.escalation_advertised();
        let id = jobs.start(JobSpec {
            kind: "bash".to_owned(),
            label: args.command.clone(),
            owner: context.session_id.clone(),
            output_limit_bytes: None,
            output: process_sources(process.clone()),
            run: Box::new(move |_handle| {
                let mut hooks = process_job(
                    executor,
                    job_spec,
                    cancel_token,
                    job_process,
                    job_failure,
                    escalation_advertised,
                );
                // An outside kill (the human's, `job_kill`, this call's own
                // abort) records its reason: it is what the model reads.
                let inner_cancel = hooks.cancel;
                let stopped = job_stopped;
                let process = cancel_process;
                hooks.cancel = Arc::new(move |reason| {
                    if let Some(reason) = reason.clone() {
                        if let Ok(mut slot) = stopped.lock() {
                            *slot = Some(reason);
                        }
                    }
                    inner_cancel(reason);
                    if let Some(process) =
                        process.lock().ok().and_then(|slot| slot.as_ref().cloned())
                    {
                        process.kill();
                    }
                });
                hooks
            }),
        })?;
        Ok(StartedJob {
            id,
            process,
            stopped,
            failure,
        })
    }

    /// Wait on a registered foreground command until it settles or the
    /// timeout passes.
    async fn wait_on_job(
        &self,
        jobs: &Arc<JobRegistry>,
        attached: StartedJob,
        context: &ToolContext,
        spec: &ShellExecSpec,
    ) -> Result<ToolOutput, ToolError> {
        let owner = context.session_id.clone();
        let owner = owner.as_deref();
        let timeout_ms = spec.timeout_ms;
        let view = match jobs
            .wait(&attached.id, timeout_ms, owner, Some(&context.signal))
            .await
        {
            Ok(view) => view,
            Err(error) if error.code == "ABORTED" => {
                // The model's call is over, so the command goes with it.
                let _ = jobs.kill(&attached.id, owner, Some("tool call aborted"));
                if let Ok(settled) = jobs.wait(&attached.id, timeout_ms, owner, None).await {
                    if settled.status.is_terminal() {
                        let _ = jobs.remove(&attached.id, owner);
                    }
                }
                return Err(tool_aborted());
            }
            Err(error) => return Err(launch_failure_job(error)),
        };
        if matches!(view.status, JobStatus::Running | JobStatus::Stopping) {
            if attached.process().is_none() {
                // The wait expired while preparation still ran: nothing is
                // running to keep, so this is the deadline's preparation
                // timeout with the settled empty result it would have given.
                let _ = jobs.kill(&attached.id, owner, Some("timed out during preparation"));
                let _ = jobs.wait(&attached.id, timeout_ms, owner, None).await;
                let _ = jobs.remove(&attached.id, owner);
                let result = ShellRunResult {
                    exit_code: None,
                    signal: None,
                    timed_out: true,
                    aborted: false,
                    timeout_ms,
                    stdout: dsh_subprocess::CollectedOutput::default(),
                    stderr: dsh_subprocess::CollectedOutput::default(),
                    sandbox: None,
                };
                let cwd = spec.workdir.to_string_lossy().into_owned();
                let text =
                    render_result_with_escalation(&result, None, self.escalation_advertised());
                return Ok(text_output(
                    canonical_result(&result, &cwd, None),
                    text,
                    &cwd,
                ));
            }
            // The wait timed out and the job keeps running. One consuming read
            // seeds the result, so `job_output` continues exactly here.
            let read = jobs.read(&attached.id, owner)?;
            let output = render_job_read_with_escalation(
                &ring_delta(&read.chunks),
                read.lossy,
                &read.job.output.spill_paths,
                attached
                    .process()
                    .and_then(|process| process.sandbox())
                    .as_ref(),
                self.escalation_advertised(),
            );
            let cwd = spec.workdir.to_string_lossy().into_owned();
            let value = json!({
                "kind": "promoted",
                "cwd": cwd,
                "jobId": attached.id,
                "timeoutMs": timeout_ms,
                "output": output,
            });
            let text = render_promoted(&attached.id, timeout_ms, &output);
            return Ok(text_output(value, text, &cwd));
        }
        // Settled while the call waited: the model never saw the id, so the
        // record leaves the registry with this result.
        let _ = jobs.remove(&attached.id, owner);
        let Some(process) = attached.process() else {
            return Err(match attached.failure() {
                Some(error) => launch_failure(error),
                None => ToolError::new(
                    "SHELL_EXEC_FAILED",
                    view.detail
                        .unwrap_or_else(|| "the command never started".to_owned()),
                ),
            });
        };
        let result = process.result().await.map_err(launch_failure)?;
        let stopped = attached.stopped();
        let cwd = spec.workdir.to_string_lossy().into_owned();
        let text = render_result_with_escalation(
            &result,
            stopped.as_deref(),
            self.escalation_advertised(),
        );
        Ok(text_output(
            canonical_result(&result, &cwd, stopped.as_deref()),
            text,
            &cwd,
        ))
    }

    fn request(
        &self,
        args: &BashArgs,
        workdir: PathBuf,
        dsh_env: BTreeMap<String, String>,
        on_expiry: Expiry,
        signal: Option<CancellationToken>,
        sandbox_policy: Option<SandboxExecutionPolicy>,
    ) -> ShellExecRequest {
        ShellExecRequest {
            command: args.command.clone(),
            workdir: Some(workdir),
            timeout_ms: args.timeout_ms,
            on_expiry: Some(on_expiry),
            stdout_max_bytes: None,
            signal,
            stdin: None,
            env: None,
            dsh_env: Some(dsh_env),
            sandbox_policy,
        }
    }
}

#[async_trait::async_trait]
impl Tool for BashTool {
    fn name(&self) -> &str {
        "bash"
    }

    fn description(&self) -> &str {
        self.description_text()
    }

    fn parameters(&self) -> Value {
        self.parameter_schema()
    }

    fn output_schema(&self) -> Value {
        bash_output_schema()
    }

    async fn execute(
        &self,
        arguments: &Value,
        context: &ToolContext,
    ) -> Result<ToolOutput, ToolError> {
        let args = parse_args(arguments)?;
        // A mounted sandboxing executor without its policy resolver would run
        // unconfined while advertising confinement; refuse the composition
        // instead of silently dropping the boundary.
        if self.executor.has_sandbox() && self.sandbox_policy.is_none() {
            return Err(ToolError::new(
                "SHELL_CONFIGURATION",
                "the mounted bash executor confines but no sandbox policy is mounted",
            ));
        }
        let standing = self.sandbox_policy(context);
        validate_args(
            &args,
            self.config.enable_run_in_background,
            self.escalation_advertised(),
            standing.as_ref().map(|policy| policy.mode),
        )?;
        let sandbox_policy = self.escalated_policy(&args, context, standing).await?;
        let workdir = resolve_workdir(args.workdir.as_deref(), &context.working_dir);
        let dsh_env = collect_dsh_env(context, &self.dsh_env_config());

        if args.run_in_background {
            let Some(jobs) = &self.jobs else {
                return Err(ToolError::new(
                    "TOOL_CONTEXT_UNAVAILABLE",
                    "background jobs unavailable: load @deepseek-ai/dsh-jobs and @deepseek-ai/dsh-tool-jobs",
                ));
            };
            if context.signal.is_cancelled() {
                return Err(tool_aborted());
            }
            let request = self.request(&args, workdir, dsh_env, Expiry::None, None, sandbox_policy);
            let spec = self
                .executor
                .resolve(request)
                .map_err(|message| ToolError::new("SHELL_CONFIGURATION", message))?;
            let attached = self.start_job(jobs, &args, context, &spec)?;
            let cwd = spec.workdir.to_string_lossy().into_owned();
            return Ok(text_output(
                json!({"kind": "background", "jobId": attached.id, "cwd": cwd}),
                format!("started background job {}", attached.id),
                &cwd,
            ));
        }

        if let Some(jobs) = &self.jobs {
            if self.promote() {
                let request = self.request(
                    &args,
                    workdir.clone(),
                    dsh_env.clone(),
                    Expiry::None,
                    None,
                    sandbox_policy.clone(),
                );
                let spec = self
                    .executor
                    .resolve(request)
                    .map_err(|message| ToolError::new("SHELL_CONFIGURATION", message))?;
                match self.start_job(jobs, &args, context, &spec) {
                    Ok(attached) => return self.wait_on_job(jobs, attached, context, &spec).await,
                    Err(error) => {
                        // Admission refused: run under the deadline kill.
                        eprintln!(
                            "bash: job registration refused, running in the foreground with the timeout kill instead: {error}"
                        );
                    }
                }
            }
        }

        let request = self.request(
            &args,
            workdir,
            dsh_env,
            Expiry::Kill,
            Some(context.signal.clone()),
            sandbox_policy,
        );
        let spec = self
            .executor
            .resolve(request)
            .map_err(|message| ToolError::new("SHELL_CONFIGURATION", message))?;
        let execution = self
            .executor
            .execute(spec.clone())
            .await
            .map_err(launch_failure)?;
        let result = execution.result().await.map_err(launch_failure)?;
        if result.aborted {
            return Err(tool_aborted());
        }
        let cwd = spec.workdir.to_string_lossy().into_owned();
        let text = render_result_with_escalation(&result, None, self.escalation_advertised());
        Ok(text_output(
            canonical_result(&result, &cwd, None),
            text,
            &cwd,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn description_pins_the_oracle_wording() {
        let text = bash_description();
        assert!(
            text.starts_with("Execute a bash command (`bash -c`) and return its stdout/stderr.")
        );
        assert!(
            text.contains("Each call runs in a fresh shell; pass `workdir` instead of using `cd`.")
        );
        assert!(
            text.contains("Managed `$DSH_*` variables expose current harness environment facts.")
        );
        assert!(text.contains("Long output is truncated to its tail; the full output is saved to a file whose path is reported when available."));
        assert!(text.contains("Provide `description` before `command` in the arguments."));
        assert!(text.contains("Before any delete or move, verify that the resolved absolute target path is the intended one; never run it against a computed path you have not checked."));
        assert!(text.contains("An unset variable expands to an empty string, so guard variables in such paths with `${VAR:?}`."));
        assert!(text.contains("Commands may run under a file sandbox; a blocked file operation is reported as `[sandbox: file access denied under <mode> mode]`, a policy denial: do not retry another way."));
    }

    #[test]
    fn foreground_schema_requests_description_before_command() {
        let tool = BashTool::new(ShellConfig::default()).expect("tool");
        let schema = tool.parameters();
        let keys: Vec<&String> = schema["properties"].as_object().unwrap().keys().collect();
        assert_eq!(keys[0], "description");
        assert_eq!(keys[1], "command");
        assert_eq!(schema["required"], json!(["description", "command"]));
        assert!(
            !schema["properties"]
                .as_object()
                .unwrap()
                .contains_key("run_in_background")
        );
        assert!(
            schema["properties"]["timeoutMs"]["description"]
                .as_str()
                .unwrap()
                .contains("kills the command on expiry")
        );
        assert!(
            !serde_json::to_string(&schema)
                .unwrap()
                .contains("job_output")
        );
    }

    #[test]
    fn workdir_resolution_uses_the_session_directory() {
        let cwd = Path::new("/workspace");
        assert_eq!(resolve_workdir(None, cwd), PathBuf::from("/workspace"));
        assert_eq!(resolve_workdir(Some("/tmp"), cwd), PathBuf::from("/tmp"));
        assert_eq!(
            resolve_workdir(Some("sub"), cwd),
            PathBuf::from("/workspace/sub")
        );
    }

    #[test]
    fn validates_arguments_like_the_oracle() {
        let base = BashArgs {
            command: "x".to_owned(),
            description: "d".to_owned(),
            ..BashArgs::default()
        };
        let blank_command = BashArgs {
            command: "  ".to_owned(),
            ..base.clone()
        };
        assert_eq!(
            validate_args(&blank_command, true, false, None)
                .unwrap_err()
                .message,
            "invalid arguments: invalid command: expected a non-empty string"
        );
        let blank_description = BashArgs {
            description: "   ".to_owned(),
            ..base.clone()
        };
        assert_eq!(
            validate_args(&blank_description, true, false, None)
                .unwrap_err()
                .message,
            "invalid arguments: invalid description: expected a non-empty string"
        );
        let escalation = BashArgs {
            sandbox_permissions: Some("workspace-write".to_owned()),
            ..base.clone()
        };
        assert_eq!(
            validate_args(&escalation, true, false, None)
                .unwrap_err()
                .message,
            "invalid arguments: sandbox_permissions and justification are not available in this composition (no sandboxing executor to escalate)"
        );
        let background = BashArgs {
            run_in_background: true,
            ..base.clone()
        };
        assert_eq!(
            validate_args(&background, false, true, None)
                .unwrap_err()
                .message,
            "invalid arguments: run_in_background is disabled for this deployment (enableRunInBackground: false)"
        );
        assert!(validate_args(&base, true, false, None).is_ok());
        assert!(validate_args(&background, true, true, None).is_ok());
    }

    #[test]
    fn escalation_pairing_follows_the_oracle_rules() {
        let base = BashArgs {
            command: "x".to_owned(),
            description: "d".to_owned(),
            ..BashArgs::default()
        };
        // A mode without a reason and a reason without a mode are both invalid.
        let orphan_mode = BashArgs {
            sandbox_permissions: Some("danger-full-access".to_owned()),
            ..base.clone()
        };
        assert_eq!(
            validate_args(&orphan_mode, true, true, Some(SandboxMode::WorkspaceWrite))
                .unwrap_err()
                .code,
            dsh_permissions::SANDBOX_ESCALATION_INVALID_ARGUMENT
        );
        let orphan_reason = BashArgs {
            justification: Some("why".to_owned()),
            ..base.clone()
        };
        assert_eq!(
            validate_args(
                &orphan_reason,
                true,
                true,
                Some(SandboxMode::WorkspaceWrite)
            )
            .unwrap_err()
            .message,
            "invalid escalation: justification is only valid together with sandbox_permissions"
        );
        let blank_reason = BashArgs {
            sandbox_permissions: Some("danger-full-access".to_owned()),
            justification: Some("  ".to_owned()),
            ..base.clone()
        };
        assert_eq!(
            validate_args(&blank_reason, true, true, Some(SandboxMode::WorkspaceWrite))
                .unwrap_err()
                .message,
            "invalid justification: expected a non-empty sentence"
        );
        // Repeating the standing mode needs no reason, and a blank reason alone
        // is not a request.
        let repeat = BashArgs {
            sandbox_permissions: Some("workspace-write".to_owned()),
            justification: Some(" ".to_owned()),
            ..base.clone()
        };
        assert!(validate_args(&repeat, true, true, Some(SandboxMode::WorkspaceWrite)).is_ok());
        let blank = BashArgs {
            justification: Some(" ".to_owned()),
            ..base
        };
        assert!(validate_args(&blank, true, true, Some(SandboxMode::WorkspaceWrite)).is_ok());
    }

    #[test]
    fn the_schema_advertises_escalation_only_with_a_sandboxing_executor() {
        let unconfined = BashTool::new(ShellConfig::default()).expect("tool");
        assert!(!unconfined.escalation_advertised());
        let schema = unconfined.parameters();
        assert!(
            schema["properties"]
                .as_object()
                .expect("properties")
                .get("sandbox_permissions")
                .is_none()
        );

        let confined = BashTool::new(ShellConfig::default())
            .expect("tool")
            .with_sandbox_provider(Arc::new(PassthroughProvider))
            .with_sandbox_policy(Arc::new(FixedSandboxPolicy(SandboxExecutionPolicy::new(
                SandboxMode::WorkspaceWrite,
                std::env::temp_dir(),
            ))));
        assert!(confined.escalation_advertised());
        let schema = confined.parameters();
        let properties = schema["properties"].as_object().expect("properties");
        assert_eq!(
            properties["sandbox_permissions"]["enum"],
            json!(["workspace-write", "danger-full-access"])
        );
        assert!(
            properties["sandbox_permissions"]["description"]
                .as_str()
                .expect("description")
                .contains("asks the user for approval")
        );
        assert!(
            properties["justification"]["description"]
                .as_str()
                .expect("description")
                .contains("why this exact command needs the wider access")
        );
        dsh_tools::assert_supported_json_schema(&schema).expect("supported schema");
    }

    /// A provider that passes the caller's argv through unchanged.
    #[derive(Debug)]
    struct PassthroughProvider;

    impl SandboxProvider for PassthroughProvider {
        fn confine(
            &self,
            argv: &[String],
            _policy: &dsh_sandbox::SandboxPolicy,
        ) -> Result<dsh_sandbox::ConfinedArgv, dsh_sandbox::SandboxError> {
            Ok(dsh_sandbox::ConfinedArgv {
                argv: argv.to_vec(),
                enforcement: dsh_sandbox::SandboxEnforcement::Full,
                denial_signatures: Vec::new(),
                runner_failure_rules: Vec::new(),
            })
        }
    }

    #[test]
    fn parse_rejects_a_non_positive_timeout() {
        let error =
            parse_args(&json!({"command": "x", "description": "d", "timeoutMs": -1})).unwrap_err();
        assert_eq!(error.code, "INVALID_ARGUMENTS");
        assert_eq!(
            error.message,
            "invalid arguments: invalid timeoutMs: expected a positive number, got -1"
        );
    }

    #[test]
    fn output_schema_covers_the_three_result_kinds() {
        let schema = bash_output_schema();
        dsh_tools::assert_supported_json_schema(&schema).expect("supported schema");
        let branches = schema["oneOf"].as_array().unwrap();
        assert_eq!(branches.len(), 3);
        let kinds: Vec<&str> = branches
            .iter()
            .map(|branch| branch["properties"]["kind"]["const"].as_str().unwrap())
            .collect();
        assert_eq!(kinds, vec!["background", "promoted", "foreground"]);
    }
}
