//! The tool-dispatch bridge: exposes [`dsh_tools::ToolRegistry`] tools to a
//! script runtime as one binding namespace, and records every nested dispatch in
//! the calling session.
//!
//! A program sees `tools.alpha(args)`; the call crosses the control channel as
//! `invoke("tools", "alpha", args)`, runs through the same registry pipeline a
//! native call uses, and resolves to the tool's canonical JSON value. A window of
//! text-only content additionally becomes the binding's inspection text, which is
//! what `inspect(await tools.alpha(args))` prints.

use crate::types::{
    PtcAbortSignal, PtcBindingErrorClass, PtcBindingFunction, PtcBindingFuture,
    PtcBindingNamespace, PtcBindingResolution,
};
use dsh_tools::{ToolContext, ToolExecutionResult, ToolPipeline, ToolRegistry};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

/// Program call allowance and concurrency, shared by every program of one registry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PtcCallLimits {
    /// Attempts granted per minute of the program's resolved timeout.
    pub max_sub_calls_per_minute: u64,
    /// Parallel-safe nested calls admitted at once.
    pub max_parallel_sub_calls: usize,
}

impl Default for PtcCallLimits {
    fn default() -> Self {
        Self {
            max_sub_calls_per_minute: 1024,
            max_parallel_sub_calls: 10,
        }
    }
}

impl PtcCallLimits {
    /// Validate the limits.
    ///
    /// # Errors
    ///
    /// Returns the oracle's diagnostic when either bound is not positive.
    pub fn validate(&self) -> Result<(), String> {
        if self.max_sub_calls_per_minute == 0 {
            return Err("maxSubCallsPerMinute must be a positive integer".to_owned());
        }
        if self.max_parallel_sub_calls == 0 {
            return Err("maxParallelSubCalls must be a positive integer".to_owned());
        }
        Ok(())
    }

    /// The total tool-call allowance for one resolved program deadline.
    ///
    /// `floor(timeoutMs / 60000 × maxSubCallsPerMinute)`; no deadline means no
    /// finite allowance.
    #[must_use]
    pub fn allowance(&self, timeout_ms: Option<u64>) -> Option<u64> {
        timeout_ms.map(|ms| ms / 60_000 * self.max_sub_calls_per_minute)
    }
}

/// The oracle's exhausted-allowance diagnostic.
#[must_use]
pub fn tool_call_limit_message(
    tool_name: &str,
    limit: u64,
    call_number: u64,
    calls_per_minute: u64,
) -> String {
    format!(
        "{tool_name} exceeded its limit of {limit} tool calls ({calls_per_minute} per minute of its timeout); \
call {call_number} was not dispatched. The {tool_name} program may contain an infinite loop. \
Check loop termination or split the work into smaller {tool_name} calls."
    )
}

/// One registry's bindings for the programs of one entry tool.
#[derive(Clone)]
pub struct ToolBindings {
    registry: Arc<ToolRegistry>,
    pipeline: Arc<ToolPipeline>,
    context: ToolContext,
    entry_name: String,
}

impl std::fmt::Debug for ToolBindings {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ToolBindings")
            .field("entry", &self.entry_name)
            .field("bindings", &self.names())
            .finish()
    }
}

impl ToolBindings {
    /// Bind the registry's tools for one program entry.
    #[must_use]
    pub fn new(
        registry: Arc<ToolRegistry>,
        pipeline: Arc<ToolPipeline>,
        context: ToolContext,
        entry_name: impl Into<String>,
    ) -> Self {
        Self {
            registry,
            pipeline,
            context,
            entry_name: entry_name.into(),
        }
    }

    /// The binding names a program may call, in registry order.
    #[must_use]
    pub fn names(&self) -> Vec<String> {
        self.registry
            .names()
            .into_iter()
            .filter(|name| *name != self.entry_name)
            .collect()
    }

    /// Build the `tools` namespace for one program.
    ///
    /// `allowance` is the program's total tool-call allowance; the next attempt
    /// past it terminates the program through `abort` before dispatch.
    #[must_use]
    pub fn namespace(
        &self,
        entry_name: &str,
        allowance: Option<u64>,
        calls_per_minute: u64,
        abort: PtcAbortSignal,
    ) -> PtcBindingNamespace {
        let names = self.names();
        let attempts = Arc::new(AtomicU64::new(0));
        let mut functions: BTreeMap<String, PtcBindingFunction> = BTreeMap::new();
        for name in names {
            let bridge = self.clone();
            let attempts = Arc::clone(&attempts);
            let abort = abort.clone();
            let entry = entry_name.to_owned();
            let member = name.clone();
            let binding = Arc::new(move |args: Value| -> PtcBindingFuture {
                let bridge = bridge.clone();
                let attempts = Arc::clone(&attempts);
                let abort = abort.clone();
                let entry = entry.clone();
                let name = member.clone();
                Box::pin(async move {
                    let number = attempts.fetch_add(1, Ordering::SeqCst) + 1;
                    if let Some(limit) = allowance.filter(|limit| number > *limit) {
                        let message =
                            tool_call_limit_message(&entry, limit, number, calls_per_minute);
                        abort.cancel(message);
                        // Do not race the abort signal with a JS exception:
                        // the oracle reports an aborted program, not an
                        // exception. The run loop observes the cancelled
                        // token and aborts the worker.
                        return std::future::pending::<Result<PtcBindingResolution, String>>()
                            .await;
                    }
                    bridge.call(&name, number, args).await
                })
            });
            functions.insert(name, binding);
        }
        PtcBindingNamespace {
            global: "tools".to_owned(),
            functions,
            error_class: Some(PtcBindingErrorClass {
                name: "ToolCallError".to_owned(),
                member_name_property: "toolName".to_owned(),
            }),
        }
    }

    /// Dispatch one bound call through the registry pipeline.
    async fn call(
        &self,
        name: &str,
        number: u64,
        args: Value,
    ) -> Result<PtcBindingResolution, String> {
        let sub_call_id = format!("{}:ptc:{number}", self.context.call_id);
        let call = dsh_tools::ToolCall::new(sub_call_id.clone(), name, args.clone());
        let mut context = self.context.clone();
        context.call_id = sub_call_id.clone();
        context.parent_call_id = Some(self.context.call_id.clone());
        let start = json!({
            "rootCallId": self.context.call_id,
            "parentCallId": self.context.call_id,
            "subCallId": sub_call_id,
            "name": name,
            "arguments": args,
        });
        self.append("tool/ptc-dispatch-start", start);
        let result = self.registry.execute(call, &context, &self.pipeline).await;
        let dispatch_content = self
            .pipeline
            .bound_ptc_dispatch(
                &dsh_tools::ToolCall::new(sub_call_id.clone(), name.to_owned(), args.clone()),
                &result_content(&result),
                &context,
            )
            .await;
        let outcome = match &result {
            ToolExecutionResult::Success(success) => {
                let content = success.content.clone();
                let inspection = inspection_text(&success.value, &content);
                PtcBindingResolution {
                    value: success.value.clone(),
                    inspection,
                }
            }
            ToolExecutionResult::Failure(failure) => {
                self.append(
                    "tool/ptc-dispatch",
                    json!({
                        "rootCallId": self.context.call_id,
                        "parentCallId": self.context.call_id,
                        "subCallId": sub_call_id,
                        "name": name,
                        "arguments": args,
                        "isError": true,
                        "error": {
                            "name": failure.error.code,
                            "code": failure.error.code,
                        },
                        "content": dispatch_content,
                    }),
                );
                return Err(failure.error.message.clone());
            }
        };
        self.append(
            "tool/ptc-dispatch",
            json!({
                "rootCallId": self.context.call_id,
                "parentCallId": self.context.call_id,
                "subCallId": sub_call_id,
                "name": name,
                "arguments": args,
                "isError": false,
                "content": dispatch_content,
            }),
        );
        Ok(outcome)
    }

    fn append(&self, event_type: &str, data: Value) {
        if let Some(session) = self.context.session.as_ref() {
            let _ = session.append(event_type, data, None, Vec::new());
        }
    }
}

/// The canonical content blocks of a successful result.
fn result_content(result: &ToolExecutionResult) -> Vec<Value> {
    match result {
        ToolExecutionResult::Success(success) => success.content.clone(),
        ToolExecutionResult::Failure(failure) => failure.content.clone(),
    }
}

/// Direct inspection text for an unchanged object or array result whose content
/// is text only.
fn inspection_text(value: &Value, content: &[Value]) -> Option<String> {
    if !value.is_object() && !value.is_array() {
        return None;
    }
    let mut texts = Vec::with_capacity(content.len());
    for block in content {
        if block.get("type").and_then(Value::as_str) != Some("text") {
            return None;
        }
        texts.push(block.get("text").and_then(Value::as_str)?.to_owned());
    }
    Some(texts.join("\n"))
}

/// Wrap one async call as a [`PtcBindingFunction`], the shape every consumer of
/// this module uses for its own namespaces.
pub fn binding_fn<F, Fut>(function: F) -> PtcBindingFunction
where
    F: Fn(Value) -> Fut + Send + Sync + 'static,
    Fut: std::future::Future<Output = Result<PtcBindingResolution, String>> + Send + 'static,
{
    Arc::new(move |args: Value| -> PtcBindingFuture { Box::pin(function(args)) })
}

#[cfg(test)]
mod tests {
    use super::*;
    use dsh_session::{SessionHandle, SessionHeader, SessionStore};
    use dsh_tools::{PtcDispatchPolicy, Tool, ToolError, ToolOutput, object_schema};
    use dsh_types::SessionId;

    struct Big;

    #[async_trait::async_trait]
    impl Tool for Big {
        fn name(&self) -> &str {
            "big"
        }

        fn description(&self) -> &str {
            "big"
        }

        fn parameters(&self) -> Value {
            object_schema(&[], &[])
        }

        fn output_schema(&self) -> Value {
            json!({"type": "string"})
        }

        async fn execute(
            &self,
            _arguments: &Value,
            _context: &ToolContext,
        ) -> Result<ToolOutput, ToolError> {
            let text = "x".repeat(400);
            Ok(ToolOutput::new(
                Value::String(text.clone()),
                vec![json!({"type": "text", "text": text})],
            ))
        }
    }

    struct Bound;

    #[async_trait::async_trait]
    impl PtcDispatchPolicy for Bound {
        async fn bound(
            &self,
            _call: &dsh_tools::ToolCall,
            _content: &[Value],
            _context: &ToolContext,
        ) -> Option<Vec<Value>> {
            Some(vec![json!({"type": "text", "text": "bounded"})])
        }
    }

    #[tokio::test]
    async fn dispatch_events_use_the_bounded_log_copy() {
        let session = SessionHandle::new(SessionStore::new(SessionHeader::new(
            SessionId::new("ptc-dispatch-bound"),
            1,
        )));
        let registry = ToolRegistry::new();
        registry.register(Arc::new(Big)).expect("big");
        let mut pipeline = ToolPipeline::default();
        pipeline.ptc_dispatch.push(Arc::new(Bound));
        let bindings = ToolBindings::new(
            Arc::new(registry),
            Arc::new(pipeline),
            ToolContext::new("call-1", "/tmp").with_session(session.clone()),
            "run_code",
        );
        let namespace = bindings.namespace("run_code", None, 1024, PtcAbortSignal::new());
        let big = namespace.functions.get("big").expect("big binding");
        let resolution = big(json!({})).await.expect("dispatch");
        assert_eq!(resolution.value, Value::String("x".repeat(400)));
        let events = session.snapshot().events;
        let dispatch = events
            .iter()
            .find(|event| event.event_type == "tool/ptc-dispatch")
            .expect("dispatch event");
        assert_eq!(
            dispatch.data["content"],
            json!([{"type": "text", "text": "bounded"}])
        );
    }
}
