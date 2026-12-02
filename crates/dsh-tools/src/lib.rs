//! Tool registry, schema enforcement, and the pre/guard/execute/post pipeline.

#![forbid(unsafe_code)]
#![allow(clippy::collapsible_if)]

mod schema;
mod todo;

pub use schema::{
    assert_object_json_schema, assert_supported_json_schema, duplicate_names, object_schema,
    validate_json_schema_value,
};
pub use todo::{TodoItem, TodoWriteTool};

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
    /// JSON Schema for arguments.
    fn parameters(&self) -> Value;
    /// JSON Schema for the canonical output value.
    fn output_schema(&self) -> Value;
    /// Defer loading into model context.
    fn defer_loading(&self) -> bool {
        false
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
            working_dir: working_dir.into(),
            signal: CancellationToken::new(),
        }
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
    /// Request approval; without an approval service this denies.
    Ask {
        /// Approval reason.
        reason: String,
    },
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

/// Policy set for one execution.
#[derive(Default, Clone)]
pub struct ToolPipeline {
    /// Pre-execute policies, in order.
    pub pre: Vec<Arc<dyn PreToolPolicy>>,
    /// Monotonic guards, in order.
    pub guards: Vec<Arc<dyn ToolGuard>>,
    /// Post-execute policies, in order.
    pub post: Vec<Arc<dyn PostToolPolicy>>,
}

impl std::fmt::Debug for ToolPipeline {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ToolPipeline")
            .field("pre", &self.pre.len())
            .field("guards", &self.guards.len())
            .field("post", &self.post.len())
            .finish()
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
#[derive(Default, Clone)]
pub struct ToolRegistry {
    tools: BTreeMap<String, Arc<dyn Tool>>,
}

impl std::fmt::Debug for ToolRegistry {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ToolRegistry")
            .field("tools", &self.tools.keys().collect::<Vec<_>>())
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
    pub fn register(&mut self, tool: Arc<dyn Tool>) -> Result<(), String> {
        let name = tool.name().to_owned();
        if self.tools.contains_key(&name) {
            return Err(format!("duplicate tool {name}"));
        }
        assert_supported_json_schema(&tool.parameters())
            .map_err(|violations| format!("tool {name} parameters: {}", violations.join("; ")))?;
        assert_supported_json_schema(&tool.output_schema())
            .map_err(|violations| format!("tool {name} output: {}", violations.join("; ")))?;
        self.tools.insert(name, tool);
        Ok(())
    }

    /// Remove a tool.
    pub fn remove(&mut self, name: &str) -> Option<Arc<dyn Tool>> {
        self.tools.remove(name)
    }

    /// Resolve a tool by name.
    #[must_use]
    pub fn get(&self, name: &str) -> Option<Arc<dyn Tool>> {
        self.tools.get(name).cloned()
    }

    /// Names in stable order.
    #[must_use]
    pub fn names(&self) -> Vec<String> {
        self.tools.keys().cloned().collect()
    }

    /// Model-facing schemas in name order.
    #[must_use]
    pub fn schemas(&self) -> Vec<ToolSchema> {
        self.tools
            .values()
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
        let Some(tool) = self.tools.get(&call.name).cloned() else {
            return failure(
                "UNKNOWN_TOOL",
                format!("unknown tool \"{}\"", call.name),
                None,
            );
        };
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
                        "ABORTED_BEFORE_DISPATCH",
                        "tool call cancelled".to_owned(),
                        None,
                    );
                }
                PreDecision::Ask { reason } => {
                    return failure(
                        "APPROVAL_REQUIRED",
                        format!("approval required: {reason}"),
                        None,
                    );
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
            match policy.decide(&call, &output) {
                PostDecision::Accept { content, value } => {
                    if let Some(content) = content {
                        output.content = content;
                    }
                    if let Some(value) = value {
                        output.value = value;
                    }
                }
                PostDecision::Block { feedback, code } => {
                    return ToolExecutionResult::Failure(ToolFailure {
                        error: ToolError::new(
                            code.unwrap_or_else(|| "BLOCKED".to_owned()),
                            "tool result blocked",
                        ),
                        content: feedback,
                    });
                }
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

    #[tokio::test]
    async fn registry_executes_and_validates() {
        let mut registry = ToolRegistry::new();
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

    #[tokio::test]
    async fn pre_and_post_policies_win() {
        let mut registry = ToolRegistry::new();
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
