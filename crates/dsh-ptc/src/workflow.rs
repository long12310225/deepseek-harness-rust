//! The workflow capability: validate a model-authored orchestration script's
//! meta block, execute it in the PTC Node runtime, and publish `workflow/*`
//! lifecycle events.
//!
//! The script's hooks (`agent`, `parallel`, `pipeline`, `phase`, `log`, `args`)
//! are implemented by the guest program transported into the runtime; the host
//! owns child publication, cancellation, and cleanup. Hook misuse and tripped
//! cooperative caps end the run with a [`WorkflowErrorCode`]; an ordinary child
//! failure or stage throw becomes a per-item `null`.

use crate::dispatch::binding_fn;
use crate::node::NodePtcRuntime;
use crate::runtime::PtcRuntime;
use crate::types::{
    PtcAbortSignal, PtcBindingFunction, PtcBindingResolution, PtcFailureKind, PtcRunRequest,
    PtcTimeoutChoice,
};
use async_trait::async_trait;
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use tokio::sync::oneshot;

/// Machine-routable workflow failures.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WorkflowErrorCode {
    /// The script body does not compile.
    ScriptParse,
    /// The `meta` block violates the contract.
    MetaInvalid,
    /// A hook or request argument is invalid.
    InvalidArgument,
    /// A recognized but unsupported option was passed.
    UnsupportedOption,
    /// A structured-output schema is outside the supported subset.
    UnsupportedSchema,
    /// The run reached its total-child ceiling.
    AgentCap,
    /// One combinator call exceeded the per-call item cap.
    ItemCap,
    /// A child could not be started.
    AgentStart,
    /// A child result could not be observed.
    AgentResult,
    /// The script's return value is not plain JSON data.
    ResultUnserializable,
    /// The run was cancelled.
    Cancelled,
    /// The script threw, or the engine runtime failed.
    RunFailed,
}

impl std::fmt::Display for WorkflowErrorCode {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.as_str())
    }
}

impl WorkflowErrorCode {
    /// The wire identifier.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ScriptParse => "SCRIPT_PARSE",
            Self::MetaInvalid => "META_INVALID",
            Self::InvalidArgument => "INVALID_ARGUMENT",
            Self::UnsupportedOption => "UNSUPPORTED_OPTION",
            Self::UnsupportedSchema => "UNSUPPORTED_SCHEMA",
            Self::AgentCap => "AGENT_CAP",
            Self::ItemCap => "ITEM_CAP",
            Self::AgentStart => "AGENT_START",
            Self::AgentResult => "AGENT_RESULT",
            Self::ResultUnserializable => "RESULT_UNSERIALIZABLE",
            Self::Cancelled => "CANCELLED",
            Self::RunFailed => "RUN_FAILED",
        }
    }
}

/// A typed workflow-seam failure.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{code}: {message}")]
pub struct WorkflowError {
    /// The machine-routable code.
    pub code: WorkflowErrorCode,
    /// Human-readable diagnostic.
    pub message: String,
}

impl WorkflowError {
    /// Build a coded failure.
    #[must_use]
    pub fn new(code: WorkflowErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }

    /// The code's wire identifier.
    #[must_use]
    pub fn code_str(&self) -> &'static str {
        self.code.as_str()
    }
}

/// One phase declared in a script's `meta.phases`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkflowPhase {
    /// The phase title; `phase()` calls match it by exact string.
    pub title: String,
    /// Optional one-line description.
    pub detail: Option<String>,
    /// Optional provider override this phase is expected to use.
    pub provider: Option<String>,
    /// Optional model override this phase is expected to use.
    pub model: Option<String>,
}

/// The script's identity block.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkflowMeta {
    /// Short kebab-case workflow name.
    pub name: String,
    /// One-line description of what the workflow does.
    pub description: String,
    /// Optional guidance on when this workflow applies.
    pub when_to_use: Option<String>,
    /// Optional phase declarations matched by `phase()` calls.
    pub phases: Vec<WorkflowPhase>,
}

impl WorkflowMeta {
    /// Project the meta block back to its JSON form.
    #[must_use]
    pub fn to_json(&self) -> Value {
        let mut object = Map::new();
        object.insert("name".to_owned(), Value::String(self.name.clone()));
        object.insert(
            "description".to_owned(),
            Value::String(self.description.clone()),
        );
        if let Some(when_to_use) = self.when_to_use.as_ref() {
            object.insert("whenToUse".to_owned(), Value::String(when_to_use.clone()));
        }
        let phases: Vec<Value> = self
            .phases
            .iter()
            .map(|phase| {
                let mut entry = Map::new();
                entry.insert("title".to_owned(), Value::String(phase.title.clone()));
                if let Some(detail) = phase.detail.as_ref() {
                    entry.insert("detail".to_owned(), Value::String(detail.clone()));
                }
                if let Some(provider) = phase.provider.as_ref() {
                    entry.insert("provider".to_owned(), Value::String(provider.clone()));
                }
                if let Some(model) = phase.model.as_ref() {
                    entry.insert("model".to_owned(), Value::String(model.clone()));
                }
                Value::Object(entry)
            })
            .collect();
        object.insert("phases".to_owned(), Value::Array(phases));
        Value::Object(object)
    }
}

/// Validate a caller-provided `meta` value against the [`WorkflowMeta`] contract.
///
/// # Errors
///
/// Returns [`WorkflowErrorCode::MetaInvalid`] naming every violation.
pub fn validate_meta(value: &Value) -> Result<WorkflowMeta, WorkflowError> {
    let mut violations: Vec<String> = Vec::new();
    let Some(record) = value.as_object() else {
        return Err(WorkflowError::new(
            WorkflowErrorCode::MetaInvalid,
            "invalid meta: meta must be an object",
        ));
    };
    for key in record.keys() {
        if !["name", "description", "whenToUse", "phases"].contains(&key.as_str()) {
            violations.push(format!(
                "meta.{key} is not a recognized field (name/description/whenToUse/phases)"
            ));
        }
    }
    if record
        .get("name")
        .and_then(Value::as_str)
        .is_none_or(str::is_empty)
    {
        violations.push("meta.name must be a non-empty string".to_owned());
    }
    if record
        .get("description")
        .and_then(Value::as_str)
        .is_none_or(str::is_empty)
    {
        violations.push("meta.description must be a non-empty string".to_owned());
    }
    if record
        .get("whenToUse")
        .is_some_and(|value| !value.is_string())
    {
        violations.push("meta.whenToUse must be a string".to_owned());
    }
    let mut phases: Vec<WorkflowPhase> = Vec::new();
    if let Some(declared) = record.get("phases") {
        let Some(declared) = declared.as_array() else {
            violations.push("meta.phases must be an array".to_owned());
            return Err(meta_error(&violations));
        };
        for (index, phase) in declared.iter().enumerate() {
            let Some(entry) = phase.as_object() else {
                violations.push(format!("meta.phases[{index}] must be an object"));
                continue;
            };
            for key in entry.keys() {
                if !["title", "detail", "provider", "model"].contains(&key.as_str()) {
                    violations.push(format!(
                        "meta.phases[{index}].{key} is not a recognized field"
                    ));
                }
            }
            if entry
                .get("title")
                .and_then(Value::as_str)
                .is_none_or(str::is_empty)
            {
                violations.push(format!(
                    "meta.phases[{index}].title must be a non-empty string"
                ));
            }
            for key in ["detail", "provider", "model"] {
                if entry.get(key).is_some_and(|field| !field.is_string()) {
                    violations.push(format!("meta.phases[{index}].{key} must be a string"));
                }
            }
            if violations.is_empty() {
                phases.push(WorkflowPhase {
                    title: entry
                        .get("title")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned(),
                    detail: entry
                        .get("detail")
                        .and_then(Value::as_str)
                        .map(str::to_owned),
                    provider: entry
                        .get("provider")
                        .and_then(Value::as_str)
                        .map(str::to_owned),
                    model: entry
                        .get("model")
                        .and_then(Value::as_str)
                        .map(str::to_owned),
                });
            }
        }
    }
    if !violations.is_empty() {
        return Err(meta_error(&violations));
    }
    Ok(WorkflowMeta {
        name: record
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
        description: record
            .get("description")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
        when_to_use: record
            .get("whenToUse")
            .and_then(Value::as_str)
            .map(str::to_owned),
        phases,
    })
}

fn meta_error(violations: &[String]) -> WorkflowError {
    WorkflowError::new(
        WorkflowErrorCode::MetaInvalid,
        format!("invalid meta: {}", violations.join("; ")),
    )
}

/// Ordinary script limits enforced by the guest helpers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WorkflowLimits {
    /// Concurrent `agent()` ceiling.
    pub max_concurrent_agents: u64,
    /// Total `agent()` calls per run.
    pub max_total_agents: u64,
    /// Items accepted by one `parallel()`/`pipeline()` call.
    pub max_items_per_call: u64,
    /// VM timeout for the script's initial synchronous slice.
    pub sync_timeout_ms: u64,
}

/// Why a run settled.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WorkflowStopReason {
    /// The script ran to its final `return`.
    Completed,
    /// The run was cancelled.
    Cancelled,
    /// The script threw, a fatal error propagated, or the result failed materialization.
    Error,
}

impl WorkflowStopReason {
    /// The wire identifier.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Completed => "completed",
            Self::Cancelled => "cancelled",
            Self::Error => "error",
        }
    }
}

/// How one `agent()` call settled.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WorkflowAgentOutcome {
    /// The child completed and its result was consumed.
    Completed,
    /// The child failed for its own reasons; the script saw `null`.
    Failed,
    /// The run was cancelled.
    Cancelled,
}

impl WorkflowAgentOutcome {
    /// The wire identifier.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Completed => "completed",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
        }
    }
}

/// The outcome resolved by a live workflow run.
#[derive(Clone, Debug, PartialEq)]
pub struct WorkflowResult {
    /// The script's materialized return value (`null` for no return).
    pub value: Value,
    /// Why the run settled.
    pub stop_reason: WorkflowStopReason,
    /// The failure message, present iff the run did not complete.
    pub error: Option<String>,
    /// The fatal code that ended an `error` run.
    pub error_code: Option<WorkflowErrorCode>,
    /// How many `agent()` calls the run accepted.
    pub agents_started: u64,
}

impl WorkflowResult {
    fn failed(
        stop_reason: WorkflowStopReason,
        error: impl Into<String>,
        error_code: Option<WorkflowErrorCode>,
        agents_started: u64,
    ) -> Self {
        Self {
            value: Value::Null,
            stop_reason,
            error: Some(error.into()),
            error_code,
            agents_started,
        }
    }
}

/// Identifying detail for a run, carried by every `workflow/*` event.
#[derive(Clone, Debug, PartialEq)]
pub struct WorkflowRunInfo {
    /// The run's id.
    pub id: String,
    /// The run's validated meta block.
    pub meta: WorkflowMeta,
}

/// One `agent()` call's identity within a run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkflowAgentInfo {
    /// 1-based sequence number of this call within the run.
    pub seq: u64,
    /// The display label.
    pub label: String,
    /// The phase this agent belongs to.
    pub phase: Option<String>,
    /// The child agent's id on the subagent seam.
    pub child_id: String,
}

/// One `agent()` call's settlement.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkflowAgentEndInfo {
    /// The call identity.
    pub info: WorkflowAgentInfo,
    /// How the call settled.
    pub outcome: WorkflowAgentOutcome,
}

/// A settled run's outcome as event data (never the result value).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkflowResultInfo {
    /// Why the run settled.
    pub stop_reason: WorkflowStopReason,
    /// The failure message, present iff the run did not complete.
    pub error: Option<String>,
    /// The fatal code that ended an `error` run.
    pub error_code: Option<WorkflowErrorCode>,
    /// How many `agent()` calls the run accepted.
    pub agents_started: u64,
}

/// Observe one run's lifecycle. Listeners are contained: a panicking observer is
/// not a run failure.
pub trait WorkflowObserver: Send + Sync {
    /// A run started, the body about to execute.
    fn start(&self, _info: &WorkflowRunInfo) {}
    /// The script entered a phase.
    fn phase(&self, _info: &WorkflowRunInfo, _title: &str) {}
    /// The script emitted a narration line.
    fn log(&self, _info: &WorkflowRunInfo, _message: &str) {}
    /// One `agent()` call published a child.
    fn agent_start(&self, _info: &WorkflowRunInfo, _agent: &WorkflowAgentInfo) {}
    /// One `agent()` call settled.
    fn agent_end(&self, _info: &WorkflowRunInfo, _agent: &WorkflowAgentEndInfo) {}
    /// A run settled, any stop reason.
    fn end(&self, _info: &WorkflowRunInfo, _result: &WorkflowResultInfo) {}
}

/// An observer that ignores every event.
#[derive(Debug, Default)]
pub struct NoopObserver;

impl WorkflowObserver for NoopObserver {}

/// The request one `agent()` call makes for a child.
#[derive(Clone, Debug, PartialEq)]
pub struct ChildStartRequest {
    /// The child's prompt text.
    pub prompt: String,
    /// The structured-output schema, if the call passed one.
    pub schema: Option<Value>,
    /// The per-child provider override.
    pub provider: Option<String>,
    /// The per-child model override.
    pub model: Option<String>,
}

/// The JSON projection of one child's result.
#[derive(Clone, Debug, PartialEq)]
pub struct ChildResult {
    /// The child's final assistant output blocks.
    pub output: Vec<Value>,
    /// The structured value, present iff the request carried a schema.
    pub structured: Option<Value>,
    /// Why the child run ended; only `completed` is branched on.
    pub stop_reason: String,
}

/// A published child run the workflow adapter owns.
#[async_trait]
pub trait WorkflowChild: Send + Sync {
    /// The child agent's id.
    fn child_id(&self) -> &str;
    /// Wait for the child's terminal result; infrastructure faults reject.
    async fn result(&self) -> Result<ChildResult, String>;
    /// Dispose the child and await its cleanup.
    async fn dispose(&self);
}

/// The subagent seam one workflow run publishes children through.
#[async_trait]
pub trait WorkflowChildPort: Send + Sync {
    /// Whether a provider route is available.
    fn supports(&self, provider: &str) -> bool {
        !provider.is_empty()
    }
    /// Start one child under the run's fixed provider.
    async fn start_child(
        &self,
        provider: &str,
        request: ChildStartRequest,
    ) -> Result<Arc<dyn WorkflowChild>, String>;
}

/// Engine configuration.
#[derive(Clone, Debug)]
pub struct WorkflowConfig {
    /// Host-side subagent provider used by `agent()` calls.
    pub provider: String,
    /// Concurrent `agent()` ceiling; `0` resolves from available parallelism.
    pub max_concurrent_agents: u64,
    /// Total `agent()` calls one run may start.
    pub max_total_agents: u64,
    /// Items accepted by one `parallel()` or `pipeline()` call.
    pub max_items_per_call: u64,
    /// VM timeout for the script's initial synchronous slice.
    pub sync_timeout_ms: u64,
}

impl Default for WorkflowConfig {
    fn default() -> Self {
        Self {
            provider: "spawn".to_owned(),
            max_concurrent_agents: 0,
            max_total_agents: 1_000,
            max_items_per_call: 4_096,
            sync_timeout_ms: 5_000,
        }
    }
}

impl WorkflowConfig {
    /// Resolve the runner concurrency ceiling.
    #[must_use]
    pub fn resolved_max_concurrent_agents(&self) -> u64 {
        if self.max_concurrent_agents > 0 {
            return self.max_concurrent_agents;
        }
        let available = std::thread::available_parallelism().map_or(1, |value| value.get() as u64);
        available.saturating_sub(2).clamp(1, 16)
    }
}

/// What a caller asks for when starting a workflow run.
#[derive(Clone)]
pub struct WorkflowStartRequest {
    /// The plain-JS script body (top-level await allowed; ends with `return`).
    pub script: String,
    /// The workflow's identity block, as plain JSON data.
    pub meta: Value,
    /// Optional input exposed to the script as the `args` global.
    pub args: Option<Value>,
    /// Optional engine-wide child-provider override for this run.
    pub subagent_provider: Option<String>,
    /// Optional per-run total-child ceiling.
    pub max_total_agents: Option<u64>,
    /// Working directory the script and its children run in.
    pub cwd: PathBuf,
    /// Cancels the run when cancelled.
    pub signal: Option<tokio_util::sync::CancellationToken>,
    /// Additional observer for this run.
    pub observer: Option<Arc<dyn WorkflowObserver>>,
}

impl std::fmt::Debug for WorkflowStartRequest {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("WorkflowStartRequest")
            .field("script", &self.script)
            .field("meta", &self.meta)
            .field("args", &self.args)
            .field("subagent_provider", &self.subagent_provider)
            .field("max_total_agents", &self.max_total_agents)
            .field("cwd", &self.cwd)
            .finish()
    }
}

/// The workflow program: the guest source plus the call that runs it.
#[must_use]
pub fn workflow_program() -> String {
    format!(
        "const __dshVm = await import('node:vm');\n{}\nreturn await __dshRunWorkflowGuest(workflowHost, __dshVm);\n",
        include_str!("../assets/workflow_guest.js")
    )
}

struct RunInner {
    receiver: tokio::sync::Mutex<Option<oneshot::Receiver<WorkflowResult>>>,
    cached: Mutex<Option<WorkflowResult>>,
    handle: tokio::sync::Mutex<Option<tokio::task::JoinHandle<()>>>,
    abort: PtcAbortSignal,
}

/// Holder-owned live workflow: `result` never rejects, `cancel` stops the run,
/// and `dispose` awaits cleanup.
#[derive(Clone)]
pub struct WorkflowRun {
    /// The run's id.
    pub id: String,
    /// The validated meta block.
    pub meta: WorkflowMeta,
    inner: Arc<RunInner>,
}

impl std::fmt::Debug for WorkflowRun {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("WorkflowRun")
            .field("id", &self.id)
            .field("meta", &self.meta)
            .finish()
    }
}

impl WorkflowRun {
    /// Cancel the run and its children; the first reason wins.
    pub fn cancel(&self, reason: impl Into<String>) {
        self.inner.abort.cancel(reason);
    }

    /// The run's settled outcome.
    pub async fn result(&self) -> WorkflowResult {
        if let Some(cached) = self
            .inner
            .cached
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
        {
            return cached;
        }
        let mut slot = self.inner.receiver.lock().await;
        let settled = match slot.take() {
            Some(receiver) => receiver.await.unwrap_or_else(|_| {
                WorkflowResult::failed(
                    WorkflowStopReason::Error,
                    "workflow run ended without a result",
                    Some(WorkflowErrorCode::RunFailed),
                    0,
                )
            }),
            None => WorkflowResult::failed(
                WorkflowStopReason::Error,
                "workflow run ended without a result",
                Some(WorkflowErrorCode::RunFailed),
                0,
            ),
        };
        *self
            .inner
            .cached
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(settled.clone());
        settled
    }

    /// Cancel if needed and await script and child cleanup.
    pub async fn dispose(&self) {
        self.cancel("workflow disposed");
        let _ = self.result().await;
        let handle = self.inner.handle.lock().await.take();
        if let Some(handle) = handle {
            let _ = handle.await;
        }
    }
}

/// The workflow engine.
pub struct WorkflowEngine {
    runtime: Arc<dyn PtcRuntime>,
    children: Arc<dyn WorkflowChildPort>,
    observer: Arc<dyn WorkflowObserver>,
    config: WorkflowConfig,
}

impl std::fmt::Debug for WorkflowEngine {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("WorkflowEngine")
            .field("config", &self.config)
            .finish()
    }
}

impl WorkflowEngine {
    /// Build the engine over a TypeScript PTC runtime.
    ///
    /// # Errors
    ///
    /// Returns the oracle's load-time rejection when the runtime's language is
    /// not TypeScript.
    pub fn new(
        runtime: Arc<dyn PtcRuntime>,
        children: Arc<dyn WorkflowChildPort>,
        observer: Arc<dyn WorkflowObserver>,
        config: WorkflowConfig,
    ) -> Result<Self, WorkflowError> {
        if runtime.language() != "typescript" {
            return Err(WorkflowError::new(
                WorkflowErrorCode::InvalidArgument,
                "workflow-ptc requires the Node TypeScript PTC runtime",
            ));
        }
        Ok(Self {
            runtime,
            children,
            observer,
            config,
        })
    }

    /// Build the engine over the shipped Node provider.
    ///
    /// # Errors
    ///
    /// Returns the provider's construction diagnostic.
    pub fn over_node(
        config: WorkflowConfig,
        children: Arc<dyn WorkflowChildPort>,
        observer: Arc<dyn WorkflowObserver>,
    ) -> Result<(Self, Arc<NodePtcRuntime>), String> {
        let runtime = Arc::new(NodePtcRuntime::new(Default::default())?);
        let engine = Self {
            runtime: runtime.clone(),
            children,
            observer,
            config,
        };
        Ok((engine, runtime))
    }

    /// Validate and execute a workflow script.
    ///
    /// # Errors
    ///
    /// Returns a coded [`WorkflowError`] synchronously (`META_INVALID`,
    /// `INVALID_ARGUMENT`, `AGENT_START`) for a request that cannot begin; once a
    /// run is returned, every failure resolves through its result instead.
    pub fn start(&self, request: WorkflowStartRequest) -> Result<WorkflowRun, WorkflowError> {
        let meta = validate_meta(&request.meta)?;
        let provider = request
            .subagent_provider
            .clone()
            .unwrap_or_else(|| self.config.provider.clone());
        if provider.is_empty() || provider != provider.trim() {
            return Err(WorkflowError::new(
                WorkflowErrorCode::InvalidArgument,
                "workflow subagentProvider must be a non-empty normalized string",
            ));
        }
        if !self.children.supports(&provider) {
            return Err(WorkflowError::new(
                WorkflowErrorCode::AgentStart,
                format!("no subagent provider registered for \"{provider}\""),
            ));
        }
        let max_total_agents = match request.max_total_agents {
            None => self.config.max_total_agents,
            Some(requested) => {
                if requested < 1 {
                    return Err(WorkflowError::new(
                        WorkflowErrorCode::InvalidArgument,
                        "workflow maxTotalAgents must be a positive safe integer",
                    ));
                }
                if requested > self.config.max_total_agents {
                    return Err(WorkflowError::new(
                        WorkflowErrorCode::InvalidArgument,
                        format!(
                            "workflow maxTotalAgents {requested} exceeds the engine ceiling {}",
                            self.config.max_total_agents
                        ),
                    ));
                }
                requested
            }
        };
        let limits = WorkflowLimits {
            max_concurrent_agents: self.config.resolved_max_concurrent_agents(),
            max_total_agents,
            max_items_per_call: self.config.max_items_per_call,
            sync_timeout_ms: self.config.sync_timeout_ms,
        };
        let id = uuid::Uuid::new_v4().to_string();
        let info = WorkflowRunInfo {
            id: id.clone(),
            meta: meta.clone(),
        };
        let init = {
            let mut object = Map::new();
            object.insert("meta".to_owned(), meta.to_json());
            object.insert("body".to_owned(), Value::String(request.script.clone()));
            if let Some(args) = request.args.as_ref() {
                object.insert("args".to_owned(), args.clone());
            }
            object.insert(
                "limits".to_owned(),
                json!({
                    "maxConcurrentAgents": limits.max_concurrent_agents,
                    "maxTotalAgents": limits.max_total_agents,
                    "maxItemsPerCall": limits.max_items_per_call,
                    "syncTimeoutMs": limits.sync_timeout_ms,
                }),
            );
            Value::Object(object)
        };
        let abort = PtcAbortSignal::new();
        if let Some(signal) = request.signal.as_ref() {
            if signal.is_cancelled() {
                abort.cancel("workflow signal aborted");
            } else {
                let abort = abort.clone();
                let signal = signal.clone();
                tokio::spawn(async move {
                    signal.cancelled().await;
                    abort.cancel("workflow signal aborted");
                });
            }
        }
        let state = Arc::new(HostState {
            init,
            run_id: id.clone(),
            meta: meta.clone(),
            abort: abort.clone(),
            children_port: Arc::clone(&self.children),
            observer: Arc::clone(&self.observer),
            run_observer: request.observer.clone(),
            provider,
            children: Mutex::new(HashMap::new()),
            started: AtomicU64::new(0),
            live_agents: Mutex::new(HashMap::new()),
            agents_started: AtomicU64::new(0),
        });
        self.observer.start(&info);
        if let Some(observer) = request.observer.as_ref() {
            observer.start(&info);
        }
        let (sender, receiver) = oneshot::channel();
        let runtime = Arc::clone(&self.runtime);
        let cwd = request.cwd.clone();
        let driver_state = Arc::clone(&state);
        let handle = tokio::spawn(async move {
            let result = drive(runtime, driver_state, cwd).await;
            let _ = sender.send(result);
        });
        Ok(WorkflowRun {
            id,
            meta,
            inner: Arc::new(RunInner {
                receiver: tokio::sync::Mutex::new(Some(receiver)),
                cached: Mutex::new(None),
                handle: tokio::sync::Mutex::new(Some(handle)),
                abort,
            }),
        })
    }
}

struct HostState {
    init: Value,
    run_id: String,
    meta: WorkflowMeta,
    abort: PtcAbortSignal,
    children_port: Arc<dyn WorkflowChildPort>,
    observer: Arc<dyn WorkflowObserver>,
    run_observer: Option<Arc<dyn WorkflowObserver>>,
    provider: String,
    children: Mutex<HashMap<u64, Arc<dyn WorkflowChild>>>,
    started: AtomicU64,
    live_agents: Mutex<HashMap<u64, WorkflowAgentInfo>>,
    agents_started: AtomicU64,
}

impl HostState {
    fn info(&self) -> WorkflowRunInfo {
        WorkflowRunInfo {
            id: self.run_id.clone(),
            meta: self.meta.clone(),
        }
    }

    fn notify_phase(&self, title: &str) {
        let info = self.info();
        self.observer.phase(&info, title);
        if let Some(observer) = self.run_observer.as_ref() {
            observer.phase(&info, title);
        }
    }

    fn notify_log(&self, message: &str) {
        let info = self.info();
        self.observer.log(&info, message);
        if let Some(observer) = self.run_observer.as_ref() {
            observer.log(&info, message);
        }
    }

    fn notify_agent_start(&self, agent: &WorkflowAgentInfo) {
        self.live_agents
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(agent.seq, agent.clone());
        let info = self.info();
        self.observer.agent_start(&info, agent);
        if let Some(observer) = self.run_observer.as_ref() {
            observer.agent_start(&info, agent);
        }
    }

    fn notify_agent_end(&self, agent: &WorkflowAgentEndInfo) {
        let removed = self
            .live_agents
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&agent.info.seq);
        if removed.is_none() {
            return;
        }
        let info = self.info();
        self.observer.agent_end(&info, agent);
        if let Some(observer) = self.run_observer.as_ref() {
            observer.agent_end(&info, agent);
        }
    }

    async fn start_child(&self, value: Value) -> Result<Value, String> {
        let request = child_request(&value)?;
        let call_id = self.started.fetch_add(1, Ordering::SeqCst) + 1;
        let child = self
            .children_port
            .start_child(&self.provider, request)
            .await?;
        if self.abort.is_cancelled() {
            child.dispose().await;
            return Err("workflow child started after cancellation".to_owned());
        }
        self.agents_started.fetch_add(1, Ordering::SeqCst);
        self.children
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(call_id, Arc::clone(&child));
        Ok(json!({"callId": call_id, "childId": child.child_id()}))
    }

    fn child(&self, call_id: u64) -> Result<Arc<dyn WorkflowChild>, String> {
        let record = self
            .children
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(&call_id)
            .cloned();
        record.ok_or_else(|| "workflow child call is not active".to_owned())
    }

    async fn child_result(&self, value: Value) -> Result<Value, String> {
        let call_id = child_call_id(&value)?;
        let record = self.child(call_id)?;
        let token = self.abort.token();
        let settled = tokio::select! {
            () = token.cancelled() => return Err(self.abort.message()),
            result = record.result() => result,
        };
        let result = settled?;
        let mut object = Map::new();
        object.insert("output".to_owned(), Value::Array(result.output));
        object.insert("stopReason".to_owned(), Value::String(result.stop_reason));
        if let Some(structured) = result.structured {
            object.insert("structured".to_owned(), structured);
        }
        Ok(Value::Object(object))
    }

    async fn dispose_child(&self, value: Value) -> Result<Value, String> {
        let call_id = child_call_id(&value)?;
        let record = self
            .children
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&call_id);
        if let Some(record) = record {
            record.dispose().await;
        }
        Ok(Value::Null)
    }

    fn progress(&self, value: Value) -> Result<Value, String> {
        let Some(events) = value.as_array() else {
            return Err("workflow progress requires an array of events".to_owned());
        };
        for event in events {
            let event = event
                .as_object()
                .ok_or_else(|| "invalid workflow progress event".to_owned())?;
            match event.get("type").and_then(Value::as_str) {
                Some("phase") => {
                    let title = text(event.get("title"), "phase")?;
                    self.notify_phase(&title);
                }
                Some("log") => {
                    let message = text(event.get("message"), "log")?;
                    self.notify_log(&message);
                }
                Some("agent-start") => {
                    let agent = agent_info(event.get("info"))?;
                    self.notify_agent_start(&agent);
                }
                Some("agent-end") => {
                    let info = event
                        .get("info")
                        .and_then(Value::as_object)
                        .ok_or_else(|| "workflow binding requires an object".to_owned())?;
                    let outcome = match info.get("outcome").and_then(Value::as_str) {
                        Some("completed") => WorkflowAgentOutcome::Completed,
                        Some("failed") => WorkflowAgentOutcome::Failed,
                        Some("cancelled") => WorkflowAgentOutcome::Cancelled,
                        _ => return Err("invalid workflow agent outcome".to_owned()),
                    };
                    let agent = agent_info(Some(&Value::Object(info.clone())))?;
                    self.notify_agent_end(&WorkflowAgentEndInfo {
                        info: agent,
                        outcome,
                    });
                }
                _ => return Err("invalid workflow progress event".to_owned()),
            }
        }
        Ok(Value::Null)
    }

    async fn dispose_children(&self) {
        let children: Vec<Arc<dyn WorkflowChild>> = {
            let mut map = self
                .children
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let drained: Vec<Arc<dyn WorkflowChild>> = map.values().cloned().collect();
            map.clear();
            drained
        };
        for child in children {
            child.dispose().await;
        }
    }

    fn end_live_agents(&self) {
        let agents: Vec<WorkflowAgentInfo> = {
            let mut map = self
                .live_agents
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let drained: Vec<WorkflowAgentInfo> = map.values().cloned().collect();
            map.clear();
            drained
        };
        for agent in agents {
            self.notify_agent_end(&WorkflowAgentEndInfo {
                info: agent,
                outcome: WorkflowAgentOutcome::Cancelled,
            });
        }
    }
}

fn text(value: Option<&Value>, name: &str) -> Result<String, String> {
    value
        .and_then(Value::as_str)
        .map(str::to_owned)
        .ok_or_else(|| format!("workflow {name} must be a string"))
}

fn child_call_id(value: &Value) -> Result<u64, String> {
    let call_id = value
        .as_object()
        .ok_or_else(|| "workflow binding requires an object".to_owned())?
        .get("callId")
        .and_then(Value::as_u64);
    call_id.ok_or_else(|| "workflow child call id must be an integer".to_owned())
}

fn agent_info(value: Option<&Value>) -> Result<WorkflowAgentInfo, String> {
    let info = value
        .and_then(Value::as_object)
        .ok_or_else(|| "workflow binding requires an object".to_owned())?;
    let seq = info
        .get("seq")
        .and_then(Value::as_u64)
        .filter(|seq| *seq > 0);
    let seq = seq.ok_or_else(|| "workflow agent sequence must be a positive integer".to_owned())?;
    Ok(WorkflowAgentInfo {
        seq,
        label: text(info.get("label"), "agent label")?,
        child_id: text(info.get("childId"), "child id")?,
        phase: match info.get("phase") {
            None | Some(Value::Null) => None,
            Some(_) => Some(text(info.get("phase"), "agent phase")?),
        },
    })
}

fn child_request(value: &Value) -> Result<ChildStartRequest, String> {
    let request = value
        .as_object()
        .ok_or_else(|| "workflow binding requires an object".to_owned())?;
    let prompt = text(request.get("prompt"), "prompt")?;
    let provider = match request.get("provider") {
        None | Some(Value::Null) => None,
        Some(_) => Some(text(request.get("provider"), "provider")?),
    };
    let model = match request.get("model") {
        None | Some(Value::Null) => None,
        Some(_) => Some(text(request.get("model"), "model")?),
    };
    let schema = match request.get("schema") {
        None | Some(Value::Null) => None,
        Some(schema) => {
            let violations = dsh_tools::assert_object_json_schema(schema)
                .err()
                .unwrap_or_default();
            if !violations.is_empty() {
                return Err(format!(
                    "workflow child schema is outside the supported subset —{}",
                    violations.join("; ")
                ));
            }
            Some(schema.clone())
        }
    };
    Ok(ChildStartRequest {
        prompt,
        schema,
        provider,
        model,
    })
}

/// Build the `workflowHost` namespace for one run.
fn host_bindings(state: &Arc<HostState>) -> BTreeMap<String, PtcBindingFunction> {
    let mut functions: BTreeMap<String, PtcBindingFunction> = BTreeMap::new();
    {
        let state = Arc::clone(state);
        functions.insert(
            "begin".to_owned(),
            binding_fn(move |_args| {
                let state = Arc::clone(&state);
                async move {
                    if state.abort.is_cancelled() {
                        return Err(state.abort.message());
                    }
                    Ok(PtcBindingResolution::value(state.init.clone()))
                }
            }),
        );
    }
    {
        let state = Arc::clone(state);
        functions.insert(
            "startChild".to_owned(),
            binding_fn(move |args| {
                let state = Arc::clone(&state);
                async move {
                    state
                        .start_child(args)
                        .await
                        .map(PtcBindingResolution::value)
                }
            }),
        );
    }
    {
        let state = Arc::clone(state);
        functions.insert(
            "childResult".to_owned(),
            binding_fn(move |args| {
                let state = Arc::clone(&state);
                async move {
                    state
                        .child_result(args)
                        .await
                        .map(PtcBindingResolution::value)
                }
            }),
        );
    }
    {
        let state = Arc::clone(state);
        functions.insert(
            "disposeChild".to_owned(),
            binding_fn(move |args| {
                let state = Arc::clone(&state);
                async move {
                    state
                        .dispose_child(args)
                        .await
                        .map(PtcBindingResolution::value)
                }
            }),
        );
    }
    {
        let state = Arc::clone(state);
        functions.insert(
            "progress".to_owned(),
            binding_fn(move |args| {
                let state = Arc::clone(&state);
                async move { state.progress(args).map(PtcBindingResolution::value) }
            }),
        );
    }
    functions
}

/// Execute one run to settlement and publish its lifecycle events.
async fn drive(
    runtime: Arc<dyn PtcRuntime>,
    state: Arc<HostState>,
    cwd: PathBuf,
) -> WorkflowResult {
    let info = state.info();
    let result = drive_inner(&runtime, &state, &cwd).await;
    state.end_live_agents();
    let result_info = WorkflowResultInfo {
        stop_reason: result.stop_reason,
        error: result.error.clone(),
        error_code: result.error_code,
        agents_started: result.agents_started,
    };
    let observer = Arc::clone(&state.observer);
    let run_observer = state.run_observer.clone();
    observer.end(&info, &result_info);
    if let Some(run_observer) = run_observer.as_ref() {
        run_observer.end(&info, &result_info);
    }
    result
}

async fn drive_inner(
    runtime: &Arc<dyn PtcRuntime>,
    state: &Arc<HostState>,
    cwd: &Path,
) -> WorkflowResult {
    let agents_started = || state.agents_started.load(Ordering::SeqCst);
    let bindings = host_bindings(state);
    let speculation = runtime.resolve(PtcRunRequest {
        program: workflow_program(),
        discard_completion: false,
        bindings: Vec::new(),
        cwd: Some(cwd.to_path_buf()),
        timeout_ms: PtcTimeoutChoice::None,
        signal: Some(state.abort.clone()),
    });
    let mut spec = match speculation {
        Ok(spec) => spec,
        Err(error) => {
            return WorkflowResult::failed(
                WorkflowStopReason::Error,
                format!("{}: {}", error.code, error.message),
                None,
                agents_started(),
            );
        }
    };
    spec.bindings = vec![crate::types::PtcBindingNamespace {
        global: "workflowHost".to_owned(),
        functions: bindings,
        error_class: None,
    }];
    let outcome = runtime.run(spec).await;
    state.abort.cancel("workflow settled");
    state.dispose_children().await;
    match state.abort.reason() {
        Some(reason) if reason != "workflow settled" => {
            return WorkflowResult::failed(
                WorkflowStopReason::Cancelled,
                format!("workflow run cancelled: {reason}"),
                None,
                agents_started(),
            );
        }
        _ => {}
    }
    if let Some(error) = outcome.error {
        let text = match error.kind {
            PtcFailureKind::Abort => format!("workflow run cancelled: {}", error.message),
            kind => format!(
                "workflow execution failed ({}): {}",
                kind.as_str(),
                error.message
            ),
        };
        let stop_reason = if matches!(error.kind, PtcFailureKind::Abort) {
            WorkflowStopReason::Cancelled
        } else {
            WorkflowStopReason::Error
        };
        return WorkflowResult::failed(stop_reason, text, None, agents_started());
    }
    let Some(value) = outcome.value else {
        return WorkflowResult::failed(
            WorkflowStopReason::Error,
            "workflow result is missing its value",
            None,
            agents_started(),
        );
    };
    decode_result(&value, agents_started())
}

/// Decode the guest's terminal JSON result without trusting it.
fn decode_result(value: &Value, agents_started: u64) -> WorkflowResult {
    let Some(object) = value.as_object() else {
        return WorkflowResult::failed(
            WorkflowStopReason::Error,
            "invalid workflow result",
            None,
            agents_started,
        );
    };
    let stop_reason = match object.get("stopReason").and_then(Value::as_str) {
        Some("completed") => WorkflowStopReason::Completed,
        Some("cancelled") => WorkflowStopReason::Cancelled,
        Some("error") => WorkflowStopReason::Error,
        _ => {
            return WorkflowResult::failed(
                WorkflowStopReason::Error,
                "invalid workflow stop reason",
                None,
                agents_started,
            );
        }
    };
    let Some(value) = object.get("value") else {
        return WorkflowResult::failed(
            WorkflowStopReason::Error,
            "workflow result is missing its value",
            None,
            agents_started,
        );
    };
    let reported = object.get("agentsStarted").and_then(Value::as_u64);
    let Some(reported) = reported else {
        return WorkflowResult::failed(
            WorkflowStopReason::Error,
            "invalid workflow agent count",
            None,
            agents_started,
        );
    };
    let error = object
        .get("error")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let error_code = match object.get("errorCode").and_then(Value::as_str) {
        None => None,
        Some(code) => match workflow_error_code(code) {
            Some(code) => Some(code),
            None => {
                return WorkflowResult::failed(
                    WorkflowStopReason::Error,
                    "invalid workflow error code",
                    None,
                    agents_started,
                );
            }
        },
    };
    WorkflowResult {
        value: value.clone(),
        stop_reason,
        error,
        error_code,
        agents_started: reported,
    }
}

fn workflow_error_code(code: &str) -> Option<WorkflowErrorCode> {
    [
        WorkflowErrorCode::ScriptParse,
        WorkflowErrorCode::MetaInvalid,
        WorkflowErrorCode::InvalidArgument,
        WorkflowErrorCode::UnsupportedOption,
        WorkflowErrorCode::UnsupportedSchema,
        WorkflowErrorCode::AgentCap,
        WorkflowErrorCode::ItemCap,
        WorkflowErrorCode::AgentStart,
        WorkflowErrorCode::AgentResult,
        WorkflowErrorCode::ResultUnserializable,
        WorkflowErrorCode::Cancelled,
        WorkflowErrorCode::RunFailed,
    ]
    .into_iter()
    .find(|candidate| candidate.as_str() == code)
}
