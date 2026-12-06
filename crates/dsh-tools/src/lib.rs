//! Tool registry, schema enforcement, and the pre/guard/execute/post pipeline.

#![forbid(unsafe_code)]
#![allow(clippy::collapsible_if)]

mod schema;
mod todo;

pub use schema::{
    assert_object_json_schema, assert_supported_json_schema, duplicate_names, object_schema,
    validate_json_schema_value,
};
pub use todo::{TodoConfig, TodoItem, TodoStatus, TodoWriteTool};

use dsh_types::ToolSchema;
use serde_json::Value;
use std::collections::BTreeMap;
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

/// A tool implementation.
#[async_trait::async_trait]
pub trait Tool: Send + Sync {
    /// Model-facing name.
    fn name(&self) -> &str;
    /// Model-facing description.
    fn description(&self) -> &str;
    /// Whether this tool is visible to one agent.
    ///
    /// Most tools are global; an MCP on-demand loader scopes the tools it
    /// registers to the agent that loaded them.
    fn visible_to(&self, _agent_id: Option<&str>) -> bool {
        true
    }
    /// JSON Schema for arguments.
    fn parameters(&self) -> Value;
    /// JSON Schema for the canonical output value.
    fn output_schema(&self) -> Value;
    /// Defer loading into model context.
    fn defer_loading(&self) -> bool {
        false
    }
    /// Tool-call timeout budget in milliseconds, when the tool declares one.
    fn timeout_ms(&self) -> Option<u64> {
        None
    }
    /// Execute one accepted call.
    async fn execute(
        &self,
        arguments: &Value,
        context: &ToolContext,
    ) -> Result<ToolOutput, ToolError>;
}

/// Per-call execution context.
#[derive(Clone, Debug)]
pub struct ToolContext {
    /// Provider-issued call id.
    pub call_id: String,
    /// Session identity when one exists.
    pub session_id: Option<String>,
    /// Agent identity when one exists.
    pub agent_id: Option<String>,
    /// The root tool call that dispatched this nested PTC call, when one did.
    pub parent_call_id: Option<String>,
    /// The owning agent's session, when the caller has one.
    pub session: Option<dsh_session::SessionHandle>,
    /// Working directory.
    pub working_dir: std::path::PathBuf,
    /// Cancellation.
    pub signal: CancellationToken,
}

impl ToolContext {
    /// Build a context for a standalone call.
    #[must_use]
    pub fn new(call_id: impl Into<String>, working_dir: impl Into<std::path::PathBuf>) -> Self {
        Self {
            call_id: call_id.into(),
            session_id: None,
            agent_id: None,
            parent_call_id: None,
            session: None,
            working_dir: working_dir.into(),
            signal: CancellationToken::new(),
        }
    }

    /// Attach the owning agent's session.
    #[must_use]
    pub fn with_session(mut self, session: dsh_session::SessionHandle) -> Self {
        self.session = Some(session);
        self
    }
}

/// A structured tool failure.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{code}: {message}")]
pub struct ToolError {
    /// Stable machine code.
    pub code: String,
    /// Human-readable message.
    pub message: String,
    /// Optional user-facing reason.
    pub reason: Option<String>,
}

impl ToolError {
    /// Build an error with a code and message.
    #[must_use]
    pub fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
            reason: None,
        }
    }
}

/// Canonical successful tool output.
#[derive(Clone, Debug, PartialEq)]
pub struct ToolOutput {
    /// Canonical lossless JSON value.
    pub value: Value,
    /// Model-facing content blocks.
    pub content: Vec<Value>,
    /// Tool-private presentation metadata.
    pub meta: Option<Value>,
}

impl ToolOutput {
    /// Build output from a canonical value and its content projection.
    #[must_use]
    pub fn new(value: Value, content: Vec<Value>) -> Self {
        Self {
            value,
            content,
            meta: None,
        }
    }
}

/// One tool call entering the pipeline.
#[derive(Clone, Debug)]
pub struct ToolCall {
    /// Provider-issued identity.
    pub call_id: String,
    /// Tool name.
    pub name: String,
    /// Parsed arguments.
    pub arguments: Value,
}

impl ToolCall {
    /// Build a call.
    #[must_use]
    pub fn new(call_id: impl Into<String>, name: impl Into<String>, arguments: Value) -> Self {
        Self {
            call_id: call_id.into(),
            name: name.into(),
            arguments,
        }
    }
}

/// Pre-dispatch policy result.
#[derive(Clone, Debug, PartialEq)]
pub enum PreDecision {
    /// Run the call.
    Allow,
    /// Deny with a model-facing reason.
    Deny {
        /// Reason.
        reason: String,
        /// Optional machine code.
        code: Option<String>,
    },
    /// Select canonical cancellation.
    Cancel,
    /// Request approval; without an approval gate this denies fail-closed.
    Ask {
        /// The asker's human-readable explanation of why it asks.
        reason: Option<String>,
        /// Localized presentation copy for a capable UI; never persisted.
        display_reason: Option<Value>,
    },
}

/// The closed answer to one approval ask.
///
/// Mirrors the approval seam's outcome vocabulary so the pipeline can resolve a
/// decision without depending on the approval service. Only [`Self::AllowedOnce`]
/// is a grant.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ApprovalAnswer {
    /// A one-shot grant for the requested action.
    AllowedOnce,
    /// The user refused.
    Rejected,
    /// The question was withdrawn or its answer arrived too late.
    Cancelled,
    /// No answerer could decide; consumers fail closed.
    Unavailable,
}

/// A coded failure around approval resolution.
///
/// A failure that prevents a decision is never a grant: the pipeline records it
/// as the call's structured error instead of running the tool.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{code}: {message}")]
pub struct ApprovalFailure {
    /// Stable machine code.
    pub code: String,
    /// Human-readable diagnostic.
    pub message: String,
}

impl ApprovalFailure {
    /// Build a coded failure.
    #[must_use]
    pub fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
        }
    }
}

/// Resolves `Ask` pre-dispatch decisions through the host's approval seam.
///
/// The pipeline consults a gate only for an `Ask` decision and only when the
/// call has a session to route and audit through. A missing gate never reaches
/// this trait: the pipeline denies with the oracle's fail-closed fallback.
#[async_trait::async_trait]
pub trait ApprovalGate: Send + Sync {
    /// Resolve one ask for `call`.
    ///
    /// `reason` is the asker's explanation and `display_reason` is localized
    /// presentation copy for a capable UI; it is never persisted.
    async fn decide(
        &self,
        call: &ToolCall,
        context: &ToolContext,
        reason: Option<&str>,
        display_reason: Option<&Value>,
    ) -> Result<ApprovalAnswer, ApprovalFailure>;
}

/// Error code recorded when the user rejected the call.
pub const APPROVAL_REJECTED: &str = "APPROVAL_REJECTED";
/// Error code recorded when the approval request was withdrawn.
pub const APPROVAL_CANCELLED: &str = "APPROVAL_CANCELLED";
/// Error code recorded when no approval channel could decide.
pub const APPROVAL_UNAVAILABLE: &str = "APPROVAL_UNAVAILABLE";
/// Canonical error code for cancellation before a tool body was invoked.
pub const ABORTED_BEFORE_DISPATCH: &str = "ABORTED_BEFORE_DISPATCH";

/// The oracle's model-facing reason for a user refusal.
#[must_use]
pub fn approval_rejected_reason(tool: &str) -> String {
    format!("the user rejected tool \"{tool}\"")
}

/// The oracle's model-facing reason for a withdrawn request.
#[must_use]
pub fn approval_cancelled_reason(tool: &str) -> String {
    format!("approval for tool \"{tool}\" was cancelled")
}

/// The oracle's model-facing reason when no approval channel can decide.
#[must_use]
pub fn approval_unavailable_reason(tool: &str) -> String {
    format!("tool \"{tool}\" requires approval, but no approval channel is available")
}

/// The oracle's model-facing reason when the call has no agent to route it.
#[must_use]
pub fn approval_agent_required_reason(tool: &str) -> String {
    format!("tool \"{tool}\" requires approval, but the call has no agent to route it through")
}

/// The oracle's model-facing reason when no approval seam is mounted.
#[must_use]
pub fn approval_unsupported_reason(tool: &str) -> String {
    format!("tool \"{tool}\" requires approval (not yet supported)")
}

/// A monotonic guard denial.
#[derive(Clone, Debug, PartialEq)]
pub struct GuardDenial {
    /// Model-facing reason.
    pub reason: String,
    /// Optional machine code.
    pub code: Option<String>,
}

/// Post-dispatch policy result.
#[derive(Clone, Debug, PartialEq)]
pub enum PostDecision {
    /// Accept, optionally replacing content or the canonical value.
    Accept {
        /// Replacement content.
        content: Option<Vec<Value>>,
        /// Replacement canonical value.
        value: Option<Value>,
    },
    /// Turn the result into corrective feedback.
    Block {
        /// Feedback content.
        feedback: Vec<Value>,
        /// Optional machine code.
        code: Option<String>,
    },
}

/// Pre-execute policy.
pub trait PreToolPolicy: Send + Sync {
    /// Decide one call.
    fn decide(&self, call: &ToolCall) -> PreDecision;
}

/// Deny-only execution guard.
pub trait ToolGuard: Send + Sync {
    /// Return a denial, or `None` to leave the call allowed.
    fn check(&self, call: &ToolCall) -> Option<GuardDenial>;
}

/// Post-execute policy.
pub trait PostToolPolicy: Send + Sync {
    /// Decide one successful result.
    fn decide(&self, call: &ToolCall, output: &ToolOutput) -> PostDecision;
}

/// Async post-execute policy for results that need I/O, such as spilling.
#[async_trait::async_trait]
pub trait AsyncPostToolPolicy: Send + Sync {
    /// Decide one successful result with its execution context.
    async fn decide(
        &self,
        call: &ToolCall,
        output: &ToolOutput,
        context: &ToolContext,
    ) -> PostDecision;
}

/// Bounds the display copy stored in a PTC dispatch event.
#[async_trait::async_trait]
pub trait PtcDispatchPolicy: Send + Sync {
    /// Return replacement content, or `None` to keep the original.
    async fn bound(
        &self,
        call: &ToolCall,
        content: &[Value],
        context: &ToolContext,
    ) -> Option<Vec<Value>>;
}

/// Policy set for one execution.
#[derive(Default, Clone)]
pub struct ToolPipeline {
    /// Pre-execute policies, in order.
    pub pre: Vec<Arc<dyn PreToolPolicy>>,
    /// Monotonic guards, in order.
    pub guards: Vec<Arc<dyn ToolGuard>>,
    /// Post-execute policies, in order.
    pub post: Vec<Arc<dyn PostToolPolicy>>,
    /// Async post-execute policies, after the synchronous ones.
    pub async_post: Vec<Arc<dyn AsyncPostToolPolicy>>,
    /// PTC dispatch-log retention policies.
    pub ptc_dispatch: Vec<Arc<dyn PtcDispatchPolicy>>,
    /// Approval resolver for `Ask` pre-dispatch decisions, when the host mounts
    /// an approval seam.
    pub approval: Option<Arc<dyn ApprovalGate>>,
}

impl std::fmt::Debug for ToolPipeline {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ToolPipeline")
            .field("pre", &self.pre.len())
            .field("guards", &self.guards.len())
            .field("post", &self.post.len())
            .field("async_post", &self.async_post.len())
            .field("ptc_dispatch", &self.ptc_dispatch.len())
            .field("approval", &self.approval.is_some())
            .finish()
    }
}

impl ToolPipeline {
    /// Bound one PTC dispatch-log content copy through the mounted policies.
    pub async fn bound_ptc_dispatch(
        &self,
        call: &ToolCall,
        content: &[Value],
        context: &ToolContext,
    ) -> Vec<Value> {
        for policy in &self.ptc_dispatch {
            if let Some(bounded) = policy.bound(call, content, context).await {
                return bounded;
            }
        }
        content.to_vec()
    }
}

/// Successful execution.
#[derive(Clone, Debug, PartialEq)]
pub struct ToolSuccess {
    /// Canonical value.
    pub value: Value,
    /// Model-facing content.
    pub content: Vec<Value>,
    /// Presentation metadata.
    pub meta: Option<Value>,
}

/// Failed execution.
#[derive(Clone, Debug, PartialEq)]
pub struct ToolFailure {
    /// Structured error.
    pub error: ToolError,
    /// Model-facing error content.
    pub content: Vec<Value>,
}

/// One pipeline outcome.
#[derive(Clone, Debug, PartialEq)]
pub enum ToolExecutionResult {
    /// The call succeeded.
    Success(ToolSuccess),
    /// The call failed.
    Failure(ToolFailure),
}

impl ToolExecutionResult {
    /// Whether the call failed.
    #[must_use]
    pub fn is_error(&self) -> bool {
        matches!(self, Self::Failure(_))
    }
}

/// Registered tools by name.
///
/// Clones share the same registration map so a tool that loads further tools
/// (MCP on-demand loading) mutates the registry the running agent reads.
#[derive(Default)]
pub struct ToolRegistry {
    tools: std::sync::Arc<std::sync::RwLock<BTreeMap<String, Arc<dyn Tool>>>>,
}

impl Clone for ToolRegistry {
    fn clone(&self) -> Self {
        Self {
            tools: std::sync::Arc::clone(&self.tools),
        }
    }
}

impl ToolRegistry {
    fn read(&self) -> std::sync::RwLockReadGuard<'_, BTreeMap<String, Arc<dyn Tool>>> {
        self.tools
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn write(&self) -> std::sync::RwLockWriteGuard<'_, BTreeMap<String, Arc<dyn Tool>>> {
        self.tools
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

impl std::fmt::Debug for ToolRegistry {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ToolRegistry")
            .field("tools", &self.read().keys().collect::<Vec<_>>())
            .finish()
    }
}

impl ToolRegistry {
    /// Create an empty registry.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Register a tool, rejecting duplicates and unsupported schemas.
    pub fn register(&self, tool: Arc<dyn Tool>) -> Result<(), String> {
        let name = tool.name().to_owned();
        assert_supported_json_schema(&tool.parameters())
            .map_err(|violations| format!("tool {name} parameters: {}", violations.join("; ")))?;
        assert_supported_json_schema(&tool.output_schema())
            .map_err(|violations| format!("tool {name} output: {}", violations.join("; ")))?;
        let mut tools = self.write();
        if tools.contains_key(&name) {
            return Err(format!("duplicate tool {name}"));
        }
        tools.insert(name, tool);
        Ok(())
    }

    /// Remove a tool.
    pub fn remove(&self, name: &str) -> Option<Arc<dyn Tool>> {
        self.write().remove(name)
    }

    /// Resolve a tool by name.
    #[must_use]
    pub fn get(&self, name: &str) -> Option<Arc<dyn Tool>> {
        self.read().get(name).cloned()
    }

    /// Names in stable order.
    #[must_use]
    pub fn names(&self) -> Vec<String> {
        self.read().keys().cloned().collect()
    }

    /// Model-facing schemas in name order.
    #[must_use]
    pub fn schemas(&self) -> Vec<ToolSchema> {
        self.schemas_for(None)
    }

    /// Tool list visible to one agent; scoped tools are filtered out for other
    /// agents and for a caller without an agent identity.
    #[must_use]
    pub fn schemas_for(&self, agent_id: Option<&str>) -> Vec<ToolSchema> {
        self.read()
            .values()
            .filter(|tool| tool.visible_to(agent_id))
            .map(|tool| ToolSchema {
                defer_loading: if tool.defer_loading() {
                    Some(true)
                } else {
                    None
                },
                name: tool.name().to_owned(),
                description: tool.description().to_owned(),
                parameters: tool.parameters(),
            })
            .collect()
    }

    /// Run one call through pre-execute, guards, execution, and post-execute.
    pub async fn execute(
        &self,
        call: ToolCall,
        context: &ToolContext,
        pipeline: &ToolPipeline,
    ) -> ToolExecutionResult {
        let tool = self.read().get(&call.name).cloned();
        let Some(tool) = tool else {
            return failure(
                "UNKNOWN_TOOL",
                format!("unknown tool \"{}\"", call.name),
                None,
            );
        };
        if !tool.visible_to(context.agent_id.as_deref()) {
            return failure(
                "UNKNOWN_TOOL",
                format!("unknown tool \"{}\"", call.name),
                None,
            );
        }
        if let Err(violations) = validate_json_schema_value(&tool.parameters(), &call.arguments) {
            return failure(
                "INVALID_ARGUMENTS",
                format!("invalid arguments: {}", violations.join("; ")),
                None,
            );
        }
        for policy in &pipeline.pre {
            match policy.decide(&call) {
                PreDecision::Allow => {}
                PreDecision::Deny { reason, code } => {
                    return failure(code.as_deref().unwrap_or("DENIED"), reason, None);
                }
                PreDecision::Cancel => {
                    return failure(
                        ABORTED_BEFORE_DISPATCH,
                        "tool call cancelled".to_owned(),
                        None,
                    );
                }
                PreDecision::Ask {
                    reason,
                    display_reason,
                } => {
                    if let Err((code, message)) = resolve_ask(
                        pipeline.approval.as_deref(),
                        &call,
                        context,
                        reason.as_deref(),
                        display_reason.as_ref(),
                    )
                    .await
                    {
                        return failure(&code, message, None);
                    }
                }
            }
        }
        for guard in &pipeline.guards {
            if let Some(denial) = guard.check(&call) {
                return failure(
                    denial.code.as_deref().unwrap_or("DENIED"),
                    denial.reason,
                    None,
                );
            }
        }
        let mut output = match tool.execute(&call.arguments, context).await {
            Ok(output) => output,
            Err(error) => {
                let content = vec![text_content(&error.message)];
                return ToolExecutionResult::Failure(ToolFailure { error, content });
            }
        };
        for policy in &pipeline.post {
            if let Some(failure) = apply_post(policy.decide(&call, &output), &mut output) {
                return ToolExecutionResult::Failure(failure);
            }
        }
        for policy in &pipeline.async_post {
            if let Some(failure) =
                apply_post(policy.decide(&call, &output, context).await, &mut output)
            {
                return ToolExecutionResult::Failure(failure);
            }
        }
        if let Err(violations) = validate_json_schema_value(&tool.output_schema(), &output.value) {
            return failure(
                "INVALID_TOOL_OUTPUT",
                format!("invalid tool output: {}", violations.join("; ")),
                None,
            );
        }
        ToolExecutionResult::Success(ToolSuccess {
            value: output.value,
            content: output.content,
            meta: output.meta,
        })
    }
}

fn text_content(text: &str) -> Value {
    serde_json::json!({"type": "text", "text": text})
}

fn apply_post(decision: PostDecision, output: &mut ToolOutput) -> Option<ToolFailure> {
    match decision {
        PostDecision::Accept { content, value } => {
            if let Some(content) = content {
                output.content = content;
            }
            if let Some(value) = value {
                output.value = value;
            }
            None
        }
        PostDecision::Block { feedback, code } => Some(ToolFailure {
            error: ToolError::new(
                code.unwrap_or_else(|| "BLOCKED".to_owned()),
                "tool result blocked",
            ),
            content: feedback,
        }),
    }
}

fn failure(code: &str, message: String, reason: Option<String>) -> ToolExecutionResult {
    let error = ToolError {
        code: code.to_owned(),
        message: message.clone(),
        reason,
    };
    ToolExecutionResult::Failure(ToolFailure {
        error,
        content: vec![text_content(&message)],
    })
}

/// Resolve one `Ask` pre-dispatch decision.
///
/// The oracle's ordering is preserved: the missing-service fallback is decided
/// before anything is asked, an agent-less call is refused without a prompt, and
/// a cancelled answer that coincides with the caller's own cancellation becomes
/// the canonical pre-dispatch abort instead of an approval denial.
async fn resolve_ask(
    approval: Option<&dyn ApprovalGate>,
    call: &ToolCall,
    context: &ToolContext,
    reason: Option<&str>,
    display_reason: Option<&Value>,
) -> Result<(), (String, String)> {
    let Some(gate) = approval else {
        let message = reason.map_or_else(
            || approval_unsupported_reason(&call.name),
            |value| value.to_owned(),
        );
        return Err((APPROVAL_UNAVAILABLE.to_owned(), message));
    };
    if context.session.is_none() {
        return Err((
            APPROVAL_UNAVAILABLE.to_owned(),
            approval_agent_required_reason(&call.name),
        ));
    }
    match gate.decide(call, context, reason, display_reason).await {
        Ok(ApprovalAnswer::AllowedOnce) => Ok(()),
        Ok(ApprovalAnswer::Rejected) => Err((
            APPROVAL_REJECTED.to_owned(),
            approval_rejected_reason(&call.name),
        )),
        Ok(ApprovalAnswer::Cancelled) if context.signal.is_cancelled() => Err((
            ABORTED_BEFORE_DISPATCH.to_owned(),
            "tool call cancelled".to_owned(),
        )),
        Ok(ApprovalAnswer::Cancelled) => Err((
            APPROVAL_CANCELLED.to_owned(),
            approval_cancelled_reason(&call.name),
        )),
        Ok(ApprovalAnswer::Unavailable) => Err((
            APPROVAL_UNAVAILABLE.to_owned(),
            approval_unavailable_reason(&call.name),
        )),
        Err(failure) => Err((failure.code, failure.message)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::path::PathBuf;

    struct Echo;

    #[async_trait::async_trait]
    impl Tool for Echo {
        fn name(&self) -> &str {
            "echo"
        }

        fn description(&self) -> &str {
            "Echo text"
        }

        fn parameters(&self) -> Value {
            object_schema(&[("text", json!({"type": "string"}))], &["text"])
        }

        fn output_schema(&self) -> Value {
            object_schema(&[("text", json!({"type": "string"}))], &["text"])
        }

        async fn execute(
            &self,
            arguments: &Value,
            _context: &ToolContext,
        ) -> Result<ToolOutput, ToolError> {
            let text = arguments["text"].as_str().unwrap_or_default();
            Ok(ToolOutput::new(
                json!({"text": text}),
                vec![json!({"type": "text", "text": text})],
            ))
        }
    }

    struct Deny;
    impl PreToolPolicy for Deny {
        fn decide(&self, _call: &ToolCall) -> PreDecision {
            PreDecision::Deny {
                reason: "no".to_owned(),
                code: Some("DENIED_BY_TEST".to_owned()),
            }
        }
    }

    struct Block;
    impl PostToolPolicy for Block {
        fn decide(&self, _call: &ToolCall, _output: &ToolOutput) -> PostDecision {
            PostDecision::Block {
                feedback: vec![json!({"type": "text", "text": "fix it"})],
                code: Some("BLOCKED_BY_TEST".to_owned()),
            }
        }
    }

    fn context() -> ToolContext {
        ToolContext::new("call_1", PathBuf::from("/tmp"))
    }

    fn session_context() -> ToolContext {
        let session = dsh_session::SessionHandle::new(dsh_session::SessionStore::new(
            dsh_session::SessionHeader::new(dsh_types::SessionId::new("approval"), 1),
        ));
        let mut context = context();
        context.session = Some(session);
        context
    }

    struct Ask {
        reason: Option<&'static str>,
        display_reason: Option<Value>,
    }

    impl Ask {
        fn bare() -> Self {
            Self {
                reason: None,
                display_reason: None,
            }
        }
    }

    impl PreToolPolicy for Ask {
        fn decide(&self, _call: &ToolCall) -> PreDecision {
            PreDecision::Ask {
                reason: self.reason.map(str::to_owned),
                display_reason: self.display_reason.clone(),
            }
        }
    }

    /// One recorded ask: its reason, its display copy, and the tool name.
    type RecordedAsk = (Option<String>, Option<Value>, String);

    #[derive(Default)]
    struct RecordingGate {
        answer: Option<Result<ApprovalAnswer, ApprovalFailure>>,
        calls: std::sync::atomic::AtomicUsize,
        asked: std::sync::Mutex<Vec<RecordedAsk>>,
    }

    impl RecordingGate {
        fn answering(answer: ApprovalAnswer) -> Arc<Self> {
            Arc::new(Self {
                answer: Some(Ok(answer)),
                ..Self::default()
            })
        }

        fn failing(failure: ApprovalFailure) -> Arc<Self> {
            Arc::new(Self {
                answer: Some(Err(failure)),
                ..Self::default()
            })
        }
    }

    #[async_trait::async_trait]
    impl ApprovalGate for RecordingGate {
        async fn decide(
            &self,
            call: &ToolCall,
            _context: &ToolContext,
            reason: Option<&str>,
            display_reason: Option<&Value>,
        ) -> Result<ApprovalAnswer, ApprovalFailure> {
            self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            self.asked.lock().expect("asked").push((
                reason.map(str::to_owned),
                display_reason.cloned(),
                call.name.clone(),
            ));
            self.answer.clone().expect("gate answer")
        }
    }

    #[derive(Default)]
    struct CountingGuard {
        checks: std::sync::atomic::AtomicUsize,
    }

    impl ToolGuard for CountingGuard {
        fn check(&self, _call: &ToolCall) -> Option<GuardDenial> {
            self.checks
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            None
        }
    }

    fn failure_of(result: ToolExecutionResult) -> ToolFailure {
        match result {
            ToolExecutionResult::Failure(failure) => failure,
            other => panic!("expected a failure, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn an_ask_without_a_gate_denies_with_the_oracle_fallback() {
        let registry = ToolRegistry::new();
        registry.register(Arc::new(Echo)).expect("register");
        let guard = Arc::new(CountingGuard::default());
        let mut pipeline = ToolPipeline::default();
        pipeline.pre.push(Arc::new(Ask::bare()));
        pipeline.guards.push(guard.clone());
        let failure = failure_of(
            registry
                .execute(
                    ToolCall::new("call_1", "echo", json!({"text": "hi"})),
                    &session_context(),
                    &pipeline,
                )
                .await,
        );
        assert_eq!(failure.error.code, APPROVAL_UNAVAILABLE);
        assert_eq!(
            failure.error.message,
            "tool \"echo\" requires approval (not yet supported)"
        );
        assert_eq!(
            failure.content,
            vec![
                json!({"type": "text", "text": "tool \"echo\" requires approval (not yet supported)"})
            ]
        );
        // A refusal short-circuits every guard, as the oracle does.
        assert_eq!(guard.checks.load(std::sync::atomic::Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn an_ask_forwards_its_reason_as_the_denial() {
        let registry = ToolRegistry::new();
        registry.register(Arc::new(Echo)).expect("register");
        let mut pipeline = ToolPipeline::default();
        pipeline.pre.push(Arc::new(Ask {
            reason: Some("needs approval"),
            display_reason: None,
        }));
        let failure = failure_of(
            registry
                .execute(
                    ToolCall::new("call_1", "echo", json!({"text": "hi"})),
                    &session_context(),
                    &pipeline,
                )
                .await,
        );
        assert_eq!(failure.error.code, APPROVAL_UNAVAILABLE);
        assert_eq!(failure.error.message, "needs approval");
    }

    #[tokio::test]
    async fn an_agent_less_ask_is_refused_before_the_gate_is_consulted() {
        let registry = ToolRegistry::new();
        registry.register(Arc::new(Echo)).expect("register");
        let gate = RecordingGate::answering(ApprovalAnswer::AllowedOnce);
        let mut pipeline = ToolPipeline::default();
        pipeline.pre.push(Arc::new(Ask::bare()));
        pipeline.approval = Some(gate.clone());
        let failure = failure_of(
            registry
                .execute(
                    ToolCall::new("call_1", "echo", json!({"text": "hi"})),
                    &context(),
                    &pipeline,
                )
                .await,
        );
        assert_eq!(failure.error.code, APPROVAL_UNAVAILABLE);
        assert_eq!(
            failure.error.message,
            "tool \"echo\" requires approval, but the call has no agent to route it through"
        );
        assert_eq!(gate.calls.load(std::sync::atomic::Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn allowed_once_runs_the_call_and_its_guards() {
        let registry = ToolRegistry::new();
        registry.register(Arc::new(Echo)).expect("register");
        let gate = RecordingGate::answering(ApprovalAnswer::AllowedOnce);
        let guard = Arc::new(CountingGuard::default());
        let mut pipeline = ToolPipeline::default();
        pipeline.pre.push(Arc::new(Ask {
            reason: Some("hook wants a human"),
            display_reason: Some(json!({"en": "Allow it?", "zh": "允许吗？"})),
        }));
        pipeline.approval = Some(gate.clone());
        pipeline.guards.push(guard.clone());
        let result = registry
            .execute(
                ToolCall::new("call_1", "echo", json!({"text": "hi"})),
                &session_context(),
                &pipeline,
            )
            .await;
        assert!(
            matches!(result, ToolExecutionResult::Success(_)),
            "{result:?}"
        );
        assert_eq!(gate.calls.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert_eq!(guard.checks.load(std::sync::atomic::Ordering::SeqCst), 1);
        let asked = gate.asked.lock().expect("asked");
        assert_eq!(asked[0].0.as_deref(), Some("hook wants a human"));
        assert_eq!(
            asked[0].1,
            Some(json!({"en": "Allow it?", "zh": "允许吗？"}))
        );
        assert_eq!(asked[0].2, "echo");
    }

    #[tokio::test]
    async fn a_rejection_and_a_withdrawal_deny_with_the_oracle_texts() {
        for (answer, code, message) in [
            (
                ApprovalAnswer::Rejected,
                APPROVAL_REJECTED,
                "the user rejected tool \"echo\"",
            ),
            (
                ApprovalAnswer::Cancelled,
                APPROVAL_CANCELLED,
                "approval for tool \"echo\" was cancelled",
            ),
            (
                ApprovalAnswer::Unavailable,
                APPROVAL_UNAVAILABLE,
                "tool \"echo\" requires approval, but no approval channel is available",
            ),
        ] {
            let registry = ToolRegistry::new();
            registry.register(Arc::new(Echo)).expect("register");
            let mut pipeline = ToolPipeline::default();
            pipeline.pre.push(Arc::new(Ask::bare()));
            pipeline.approval = Some(RecordingGate::answering(answer));
            let failure = failure_of(
                registry
                    .execute(
                        ToolCall::new("call_1", "echo", json!({"text": "hi"})),
                        &session_context(),
                        &pipeline,
                    )
                    .await,
            );
            assert_eq!(failure.error.code, code);
            assert_eq!(failure.error.message, message);
        }
    }

    #[tokio::test]
    async fn a_caller_cancellation_overtakes_a_cancelled_answer() {
        let registry = ToolRegistry::new();
        registry.register(Arc::new(Echo)).expect("register");
        let mut pipeline = ToolPipeline::default();
        pipeline.pre.push(Arc::new(Ask::bare()));
        pipeline.approval = Some(RecordingGate::answering(ApprovalAnswer::Cancelled));
        let context = session_context();
        context.signal.cancel();
        let failure = failure_of(
            registry
                .execute(
                    ToolCall::new("call_1", "echo", json!({"text": "hi"})),
                    &context,
                    &pipeline,
                )
                .await,
        );
        assert_eq!(failure.error.code, ABORTED_BEFORE_DISPATCH);
        assert_eq!(failure.error.message, "tool call cancelled");
    }

    #[tokio::test]
    async fn a_gate_failure_is_a_structured_failure() {
        let registry = ToolRegistry::new();
        registry.register(Arc::new(Echo)).expect("register");
        let mut pipeline = ToolPipeline::default();
        pipeline.pre.push(Arc::new(Ask::bare()));
        pipeline.approval = Some(RecordingGate::failing(ApprovalFailure::new(
            "APPROVAL_AUDIT_FAILED",
            "approval log append failed: boom",
        )));
        let failure = failure_of(
            registry
                .execute(
                    ToolCall::new("call_1", "echo", json!({"text": "hi"})),
                    &session_context(),
                    &pipeline,
                )
                .await,
        );
        assert_eq!(failure.error.code, "APPROVAL_AUDIT_FAILED");
        assert_eq!(failure.error.message, "approval log append failed: boom");
    }

    #[tokio::test]
    async fn guards_do_not_run_after_a_pre_denial() {
        let registry = ToolRegistry::new();
        registry.register(Arc::new(Echo)).expect("register");
        let guard = Arc::new(CountingGuard::default());
        let mut pipeline = ToolPipeline::default();
        pipeline.pre.push(Arc::new(Deny));
        pipeline.guards.push(guard.clone());
        let failure = failure_of(
            registry
                .execute(
                    ToolCall::new("call_1", "echo", json!({"text": "hi"})),
                    &context(),
                    &pipeline,
                )
                .await,
        );
        assert_eq!(failure.error.code, "DENIED_BY_TEST");
        assert_eq!(guard.checks.load(std::sync::atomic::Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn registry_executes_and_validates() {
        let registry = ToolRegistry::new();
        registry.register(Arc::new(Echo)).expect("register");
        assert!(registry.register(Arc::new(Echo)).is_err());
        assert_eq!(registry.names(), vec!["echo"]);
        let result = registry
            .execute(
                ToolCall::new("call_1", "echo", json!({"text": "hi"})),
                &context(),
                &ToolPipeline::default(),
            )
            .await;
        assert!(matches!(result, ToolExecutionResult::Success(_)));

        let result = registry
            .execute(
                ToolCall::new("call_2", "echo", json!({"text": 1})),
                &context(),
                &ToolPipeline::default(),
            )
            .await;
        assert!(matches!(
            result,
            ToolExecutionResult::Failure(ToolFailure { error, .. }) if error.code == "INVALID_ARGUMENTS"
        ));
    }

    struct AsyncMark;

    #[async_trait::async_trait]
    impl AsyncPostToolPolicy for AsyncMark {
        async fn decide(
            &self,
            _call: &ToolCall,
            output: &ToolOutput,
            context: &ToolContext,
        ) -> PostDecision {
            assert_eq!(context.working_dir, PathBuf::from("/tmp"));
            let text = output.content[0]["text"].as_str().unwrap_or_default();
            PostDecision::Accept {
                content: Some(vec![json!({"type": "text", "text": format!("{text}!")})]),
                value: None,
            }
        }
    }

    #[tokio::test]
    async fn a_shared_registry_accepts_dynamic_registration() {
        let registry = Arc::new(ToolRegistry::new());
        let shared = Arc::clone(&registry);
        shared.register(Arc::new(Echo)).expect("register");
        assert_eq!(registry.names(), vec!["echo".to_owned()]);
        let result = registry
            .execute(
                ToolCall::new("call_1", "echo", json!({"text": "hi"})),
                &context(),
                &ToolPipeline::default(),
            )
            .await;
        assert!(matches!(result, ToolExecutionResult::Success(_)));
        assert!(shared.remove("echo").is_some());
        assert!(registry.names().is_empty());
    }

    #[tokio::test]
    async fn async_post_policies_run_after_sync_policies() {
        let registry = ToolRegistry::new();
        registry.register(Arc::new(Echo)).expect("register");
        let mut pipeline = ToolPipeline::default();
        pipeline.async_post.push(Arc::new(AsyncMark));
        let result = registry
            .execute(
                ToolCall::new("call_1", "echo", json!({"text": "hi"})),
                &context(),
                &pipeline,
            )
            .await;
        let ToolExecutionResult::Success(success) = result else {
            panic!("expected success");
        };
        assert_eq!(success.content[0]["text"], "hi!");
    }

    #[tokio::test]
    async fn pre_and_post_policies_win() {
        let registry = ToolRegistry::new();
        registry.register(Arc::new(Echo)).expect("register");
        let mut pipeline = ToolPipeline::default();
        pipeline.pre.push(Arc::new(Deny));
        let result = registry
            .execute(
                ToolCall::new("call_1", "echo", json!({"text": "hi"})),
                &context(),
                &pipeline,
            )
            .await;
        assert!(matches!(
            result,
            ToolExecutionResult::Failure(ToolFailure { error, .. }) if error.code == "DENIED_BY_TEST"
        ));

        let mut pipeline = ToolPipeline::default();
        pipeline.post.push(Arc::new(Block));
        let result = registry
            .execute(
                ToolCall::new("call_1", "echo", json!({"text": "hi"})),
                &context(),
                &pipeline,
            )
            .await;
        assert!(matches!(
            result,
            ToolExecutionResult::Failure(ToolFailure { error, .. }) if error.code == "BLOCKED_BY_TEST"
        ));
    }
}
