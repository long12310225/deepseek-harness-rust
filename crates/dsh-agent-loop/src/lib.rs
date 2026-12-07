//! Minimal turn/step driver over the session log, LLM adapters, and tools.

#![forbid(unsafe_code)]

mod child;
mod inbox;
mod pre_step;

pub use child::{LoopDependencies, ToolRegistrySlot};
pub use inbox::{Inbox, InboxState, InboxTarget};
pub use pre_step::{PreStepContext, PreStepHook};

use dsh_agent::Agent;
use dsh_llm::{
    AssistantStreamAccumulator, GenerateOptions, LlmAdapter, RequestMessage, TimedChunk,
    pack_stream_records,
};
use dsh_session::{SessionFormatError, SurfaceOp, now_millis};
use dsh_tools::{ToolCall, ToolContext, ToolExecutionResult, ToolPipeline, ToolRegistry};
use dsh_types::{FinishReason, LlmFailure};
use futures::StreamExt;
use serde_json::{Value, json};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use tokio_util::sync::CancellationToken;

/// One agent-loop failure.
#[derive(Debug, thiserror::Error)]
pub enum LoopError {
    /// The adapter failed.
    #[error("llm: {0}")]
    Llm(#[from] LlmFailure),
    /// The session log rejected an append.
    #[error("session: {0}")]
    Session(#[from] SessionFormatError),
    /// The turn was cancelled.
    #[error("cancelled")]
    Cancelled,
    /// The loop exceeded its step budget.
    #[error("turn exceeded {0} steps")]
    StepLimit(u32),
    /// The durable inbox rejected a splice.
    #[error("inbox: {0}")]
    Inbox(String),
    /// Owned dependencies were built over a registry slot nobody published.
    #[error("tool registry is not published")]
    ToolsUnavailable,
}

/// One named contribution to the dynamic runtime-context snapshot.
#[derive(Clone, Debug, PartialEq)]
pub struct RuntimeSection {
    /// Stable section name.
    pub name: String,
    /// Model-facing section text.
    pub text: String,
}

/// Loop configuration.
#[derive(Clone)]
pub struct LoopConfig {
    /// Provider route.
    pub provider: String,
    /// Model id.
    pub model: String,
    /// Optional system prompt.
    pub system: Option<String>,
    /// Maximum steps per turn.
    pub max_steps: u32,
    /// Working directory for tool calls.
    pub working_dir: std::path::PathBuf,
    /// Named runtime-context sections for the snapshot projection.
    pub runtime_context: Vec<RuntimeSection>,
    /// Service run at every step boundary before the next model request.
    ///
    /// `None` (the default) leaves the loop exactly as it was.
    pub pre_step: Option<Arc<dyn PreStepHook>>,
}

impl std::fmt::Debug for LoopConfig {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("LoopConfig")
            .field("provider", &self.provider)
            .field("model", &self.model)
            .field("system", &self.system)
            .field("max_steps", &self.max_steps)
            .field("working_dir", &self.working_dir)
            .field("runtime_context", &self.runtime_context.len())
            .field("pre_step", &self.pre_step.is_some())
            .finish()
    }
}

impl LoopConfig {
    /// Build a default configuration.
    #[must_use]
    pub fn new(provider: impl Into<String>, model: impl Into<String>) -> Self {
        Self {
            provider: provider.into(),
            model: model.into(),
            system: None,
            max_steps: 256,
            working_dir: std::env::current_dir().unwrap_or_else(|_| ".".into()),
            runtime_context: Vec::new(),
            pre_step: None,
        }
    }
}

/// Outcome of one completed turn.
#[derive(Clone, Debug)]
pub struct TurnOutcome {
    /// Turn number.
    pub turn: u64,
    /// Why the turn ended.
    pub finish: FinishReason,
    /// Identity of the user message that started the turn.
    pub user_message_id: String,
}

/// Drives one agent turn at a time.
pub struct AgentLoop<'a> {
    adapter: &'a dyn LlmAdapter,
    tools: &'a ToolRegistry,
    pipeline: &'a ToolPipeline,
    config: LoopConfig,
    request_header_logged: AtomicBool,
    request_surface_generation: std::sync::atomic::AtomicU64,
}

impl<'a> AgentLoop<'a> {
    /// Build a loop over shared adapters and tools.
    #[must_use]
    pub fn new(
        adapter: &'a dyn LlmAdapter,
        tools: &'a ToolRegistry,
        pipeline: &'a ToolPipeline,
        config: LoopConfig,
    ) -> Self {
        Self {
            adapter,
            tools,
            pipeline,
            config,
            request_header_logged: AtomicBool::new(false),
            request_surface_generation: std::sync::atomic::AtomicU64::new(u64::MAX),
        }
    }

    /// Run one user turn to completion.
    pub async fn run_turn(
        &self,
        agent: &mut Agent,
        input: Vec<Value>,
        source: Value,
        signal: CancellationToken,
    ) -> Result<TurnOutcome, LoopError> {
        self.run(agent, Some((input, source)), signal).await
    }

    /// Continue a root turn after a child settlement appended user input.
    ///
    /// Unlike [`run_turn`](Self::run_turn), this appends no new user message;
    /// the next turn consumes the input already in the session.
    pub async fn continue_turn(
        &self,
        agent: &mut Agent,
        signal: CancellationToken,
    ) -> Result<TurnOutcome, LoopError> {
        self.run(agent, None, signal).await
    }

    async fn run(
        &self,
        agent: &mut Agent,
        input: Option<(Vec<Value>, Value)>,
        signal: CancellationToken,
    ) -> Result<TurnOutcome, LoopError> {
        let mut user_message_id = match input {
            Some((content, source)) => {
                let user_id = uuid::Uuid::new_v4().to_string();
                let message = json!({
                    "role": "user",
                    "id": user_id,
                    "content": content,
                    "source": source,
                });
                let mut inbox =
                    Inbox::from_handle(agent.session.clone()).map_err(LoopError::Inbox)?;
                inbox
                    .append(InboxTarget::NextTurn, message)
                    .map_err(LoopError::Inbox)?;
                user_id
            }
            None => agent
                .session
                .snapshot()
                .events
                .iter()
                .rev()
                .find(|event| event.event_type == "user/message")
                .and_then(|event| event.data.get("id"))
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
        };
        let turn = next_turn(agent);
        agent
            .session
            .append("turn/start", json!({"turn": turn}), None, Vec::new())?;
        agent.status = dsh_agent::AgentStatus::Busy;

        for step in 1..=self.config.max_steps {
            if signal.is_cancelled() {
                self.finish(agent, turn, json!({"kind": "aborted"}))?;
                return Err(LoopError::Cancelled);
            }
            // The step boundary: every installed service sees the log after the
            // previous step's usage was recorded and before this request.
            if let Some(hook) = self.config.pre_step.clone() {
                let context = PreStepContext {
                    session: &agent.session,
                    provider: &self.config.provider,
                    model: &self.config.model,
                    turn,
                    step,
                    signal: &signal,
                };
                // A failing boundary service degrades the turn, not aborts it.
                if let Err(diagnostic) = hook.pre_step(context).await {
                    eprintln!("dsh: pre-step: {diagnostic}");
                }
            }
            let claimed = match Inbox::from_handle(agent.session.clone()) {
                Ok(mut inbox) => {
                    let target = if step == 1 {
                        InboxTarget::NextTurn
                    } else {
                        InboxTarget::NextStep
                    };
                    match inbox.claim(target, turn) {
                        Ok(claimed) => claimed,
                        Err(diagnostic) => {
                            eprintln!("dsh: inbox: {diagnostic}");
                            Vec::new()
                        }
                    }
                }
                Err(diagnostic) => {
                    eprintln!("dsh: inbox: {diagnostic}");
                    Vec::new()
                }
            };
            agent.session.append(
                "step/start",
                json!({"turn": turn, "step": step}),
                None,
                Vec::new(),
            )?;
            if let Some(system) = &self.config.system {
                agent.session.append(
                    "system/message",
                    json!({
                        "turn": turn,
                        "step": step,
                        "message": {
                            "role": "system",
                            "content": [{"type": "text", "text": system}],
                            "source": {"kind": "system-prompt"},
                            "id": uuid::Uuid::new_v4().to_string(),
                        },
                    }),
                    Some(SurfaceOp::Append),
                    Vec::new(),
                )?;
            }
            for message in claimed {
                if let Some(id) = message.get("id").and_then(Value::as_str) {
                    user_message_id = id.to_owned();
                }
                agent.session.append(
                    "user/message",
                    message,
                    Some(SurfaceOp::Append),
                    Vec::new(),
                )?;
            }
            if step == 1 {
                append_runtime_context(agent, &self.config.runtime_context, turn, step)?;
            }

            let mut derived = agent.session.derive_messages();
            let latest_system = derived
                .iter()
                .rposition(|message| matches!(message, dsh_types::Message::System(_)))
                .map(|index| derived.remove(index));
            if let Some(system) = latest_system {
                derived.insert(0, system);
            }
            let messages: Vec<RequestMessage> =
                derived.into_iter().map(RequestMessage::Durable).collect();
            let mut options = GenerateOptions::new(
                self.config.provider.clone(),
                self.config.model.clone(),
                messages,
            );
            let agent_id = agent.id.as_str();
            options.tools = self.tools.schemas_for(Some(agent_id));
            options.system = if self.config.system.is_some()
                && !agent
                    .session
                    .derive_messages()
                    .iter()
                    .any(|message| matches!(message, dsh_types::Message::System(_)))
            {
                self.config.system.clone()
            } else {
                None
            };
            options.signal = Some(signal.clone());
            options.session_id = Some(agent.session_id().clone());

            let header = request_header(&options);
            let baseline = agent
                .session
                .latest_event_data("request/header")
                .and_then(|data| data.get("header").cloned());
            let generation = agent.session.surface_generation();
            let previous_generation = self.request_surface_generation.load(Ordering::Acquire);
            let surface_changed =
                previous_generation != u64::MAX && previous_generation != generation;
            self.request_surface_generation
                .store(generation, Ordering::Release);
            let reason = if !self.request_header_logged.swap(true, Ordering::AcqRel) {
                if baseline.is_none() {
                    Some("initial")
                } else {
                    Some("resume")
                }
            } else if baseline.as_ref() != Some(&header) {
                Some("change")
            } else if step == 1 || surface_changed {
                Some("series")
            } else {
                None
            };
            let mut header_seq = None;
            if let Some(reason) = reason {
                let mut data = json!({"header": header.clone(), "reason": reason});
                if reason != "series" && (step == 1 || surface_changed) {
                    data["startsSeries"] = json!(true);
                }
                let event = agent
                    .session
                    .append("request/header", data, None, Vec::new())?;
                header_seq = Some(event.seq.get());
                agent.session.append(
                    "request/context",
                    json!({
                        "provider": self.config.provider,
                        "model": self.config.model,
                        "systemPromptUpdate": if self.config.system.is_some() {
                            "in-history"
                        } else {
                            "none"
                        },
                    }),
                    None,
                    Vec::new(),
                )?;
            }
            if let (Some(baseline), Some(header_seq)) = (&baseline, header_seq) {
                let previous = tool_names(baseline);
                let current = tool_names(&header);
                let additions = current
                    .iter()
                    .filter(|name| !previous.contains(*name))
                    .collect::<Vec<_>>();
                let removals = previous
                    .iter()
                    .filter(|name| !current.contains(*name))
                    .collect::<Vec<_>>();
                if !additions.is_empty() || !removals.is_empty() {
                    let mut content = additions
                        .iter()
                        .map(|name| json!({"type": "tool-addition", "toolName": name}))
                        .collect::<Vec<_>>();
                    content.extend(
                        removals
                            .iter()
                            .map(|name| json!({"type": "tool-removal", "toolName": name})),
                    );
                    let mut data = json!({
                        "turn": turn,
                        "step": step,
                        "message": {
                            "role": "developer",
                            "id": uuid::Uuid::new_v4().to_string(),
                            "content": content,
                            "source": {"kind": "tool-registry"},
                        },
                    });
                    if !additions.is_empty() {
                        data["headerSeq"] = json!(header_seq);
                    }
                    agent.session.append(
                        "developer/message",
                        data,
                        Some(SurfaceOp::Append),
                        Vec::new(),
                    )?;
                }
            }

            let mut stream = match self.adapter.stream(options).await {
                Ok(stream) => stream,
                Err(failure) => {
                    self.end_step(agent, turn, step)?;
                    self.finish(agent, turn, json!({"kind": "error", "error": failure}))?;
                    return Err(LoopError::Llm(failure));
                }
            };
            let mut accumulator = AssistantStreamAccumulator::default();
            let mut timed = Vec::new();
            while let Some(chunk) = stream.next().await {
                match chunk {
                    Ok(chunk) => {
                        timed.push(TimedChunk {
                            time: now_millis(),
                            chunk: chunk.clone(),
                        });
                        accumulator.push(&chunk);
                    }
                    Err(failure) => {
                        self.end_step(agent, turn, step)?;
                        self.finish(agent, turn, json!({"kind": "error", "error": failure}))?;
                        return Err(LoopError::Llm(failure));
                    }
                }
            }
            let content = accumulator.content();
            let usage = accumulator.usage();
            let finish = accumulator.finish().cloned().unwrap_or(FinishReason::Stop);
            if content.is_empty() && matches!(finish, FinishReason::Stop) {
                let failure = LlmFailure {
                    message: "model returned a completed response with no content".to_owned(),
                    code: "EMPTY_RESPONSE".to_owned(),
                    status: None,
                    provider_retry_after_ms: None,
                    request_id: None,
                    offload_images: None,
                };
                self.end_step(agent, turn, step)?;
                self.finish(agent, turn, json!({"kind": "error", "error": failure}))?;
                return Err(LoopError::Llm(failure));
            }

            let assistant_id = uuid::Uuid::new_v4().to_string();
            agent.session.append(
                "assistant/message",
                json!({
                    "turn": turn,
                    "step": step,
                    "message": {
                        "role": "assistant",
                        "id": assistant_id,
                        "content": content,
                        "source": {
                            "kind": "model",
                            "provider": &self.config.provider,
                            "model": &self.config.model,
                        },
                    },
                    "usage": usage.map(|usage| serde_json::to_value(usage).unwrap_or(Value::Null)),
                    "stream": pack_stream_records(&timed),
                }),
                Some(SurfaceOp::Append),
                Vec::new(),
            )?;

            let tool_calls = tool_calls(&content);
            for (index, (name, call_id, arguments)) in tool_calls.iter().enumerate() {
                if signal.is_cancelled() {
                    skip_unstarted_tool_calls(agent, turn, step, &tool_calls[index..])?;
                    self.end_step(agent, turn, step)?;
                    self.finish(agent, turn, json!({"kind": "aborted"}))?;
                    return Err(LoopError::Cancelled);
                }
                let call_seq = agent.session.append(
                    "tool/call",
                    json!({
                        "turn": turn,
                        "step": step,
                        "callId": call_id,
                        "name": name,
                        "arguments": arguments,
                    }),
                    None,
                    Vec::new(),
                )?;
                let parsed = serde_json::from_str::<Value>(arguments).unwrap_or(Value::Null);
                let context = ToolContext {
                    call_id: call_id.clone(),
                    session_id: Some(agent.session_id().to_string()),
                    agent_id: Some(agent.id.to_string()),
                    parent_call_id: None,
                    session: Some(agent.session.clone()),
                    working_dir: self.config.working_dir.clone(),
                    signal: signal.clone(),
                };
                let result = self
                    .tools
                    .execute(
                        ToolCall::new(call_id.clone(), name.clone(), parsed),
                        &context,
                        self.pipeline,
                    )
                    .await;
                let (content, is_error) = match result {
                    ToolExecutionResult::Success(success) => (success.content, false),
                    ToolExecutionResult::Failure(failure) => (failure.content, true),
                };
                let id = uuid::Uuid::new_v4().to_string();
                agent.session.append(
                    "tool/result",
                    json!({
                        "turn": turn,
                        "step": step,
                        "message": {
                            "role": "tool",
                            "source": {"kind": "tool", "callId": call_id},
                            "toolCallId": call_id,
                            "content": content,
                            "isError": is_error,
                            "id": id,
                        },
                    }),
                    Some(SurfaceOp::Append),
                    vec![call_seq.seq.get()],
                )?;
            }
            agent.session.append(
                "step/end",
                json!({"turn": turn, "step": step}),
                None,
                Vec::new(),
            )?;

            if matches!(finish, FinishReason::ToolCalls) {
                if tool_calls.is_empty() {
                    let failure = LlmFailure {
                        message: "model requested tool calls but emitted none".to_owned(),
                        code: "EMPTY_TOOL_CALLS".to_owned(),
                        status: None,
                        provider_retry_after_ms: None,
                        request_id: None,
                        offload_images: None,
                    };
                    self.finish(agent, turn, json!({"kind": "error", "error": failure}))?;
                    return Err(LoopError::Llm(failure));
                }
                continue;
            }
            let reason = match &finish {
                FinishReason::Stop => json!({"kind": "completed"}),
                FinishReason::MaxTokens => json!({"kind": "completed"}),
                other => {
                    serde_json::to_value(other).unwrap_or_else(|_| json!({"kind": "completed"}))
                }
            };
            self.finish(agent, turn, reason)?;
            agent.status = dsh_agent::AgentStatus::Idle;
            return Ok(TurnOutcome {
                turn,
                finish,
                user_message_id,
            });
        }
        let failure = LlmFailure {
            message: format!("turn exceeded {} steps", self.config.max_steps),
            code: "STEP_LIMIT".to_owned(),
            status: None,
            provider_retry_after_ms: None,
            request_id: None,
            offload_images: None,
        };
        self.finish(agent, turn, json!({"kind": "error", "error": failure}))?;
        Err(LoopError::StepLimit(self.config.max_steps))
    }

    fn end_step(&self, agent: &mut Agent, turn: u64, step: u32) -> Result<(), LoopError> {
        agent.session.append(
            "step/end",
            json!({"turn": turn, "step": step}),
            None,
            Vec::new(),
        )?;
        Ok(())
    }

    fn finish(&self, agent: &mut Agent, turn: u64, reason: Value) -> Result<(), LoopError> {
        agent.session.append(
            "turn/end",
            json!({"turn": turn, "reason": reason}),
            None,
            Vec::new(),
        )?;
        agent.status = dsh_agent::AgentStatus::Error;
        Ok(())
    }
}

fn next_turn(agent: &Agent) -> u64 {
    agent
        .session
        .snapshot()
        .events
        .iter()
        .filter(|event| event.event_type == "turn/start")
        .filter_map(|event| event.data.get("turn").and_then(Value::as_u64))
        .max()
        .unwrap_or(0)
        + 1
}

fn tool_calls(content: &[Value]) -> Vec<(String, String, String)> {
    let mut calls = Vec::new();
    for block in content {
        if block.get("type").and_then(Value::as_str) != Some("tool-call") {
            continue;
        }
        let name = block
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let id = block.get("id").and_then(Value::as_str).unwrap_or_default();
        let arguments = block
            .get("arguments")
            .and_then(Value::as_str)
            .unwrap_or("{}");
        calls.push((name.to_owned(), id.to_owned(), arguments.to_owned()));
    }
    calls
}

/// Close advertised calls that were not dispatched because the turn aborted.
///
/// The oracle records a `tool/call` and an error `tool/result` for every skipped
/// call before the step ends; without them the V4 validator rejects the log as
/// `step/end leaves unresolved tool call`.
fn skip_unstarted_tool_calls(
    agent: &mut Agent,
    turn: u64,
    step: u32,
    calls: &[(String, String, String)],
) -> Result<(), LoopError> {
    for (name, call_id, arguments) in calls {
        let call_seq = agent.session.append(
            "tool/call",
            json!({
                "turn": turn,
                "step": step,
                "callId": call_id,
                "name": name,
                "arguments": arguments,
            }),
            None,
            Vec::new(),
        )?;
        agent.session.append(
            "tool/result",
            json!({
                "turn": turn,
                "step": step,
                "message": {
                    "role": "tool",
                    "source": {"kind": "tool", "callId": call_id},
                    "toolCallId": call_id,
                    "content": [{
                        "type": "text",
                        "text": "Error: tool call aborted before dispatch",
                    }],
                    "isError": true,
                    "id": uuid::Uuid::new_v4().to_string(),
                },
                "error": {"name": "AbortError", "code": "ABORTED_BEFORE_DISPATCH"},
            }),
            Some(SurfaceOp::Append),
            vec![call_seq.seq.get()],
        )?;
    }
    Ok(())
}

/// Canonical request envelope the session logs and pressure pricing folds.
fn append_runtime_context(
    agent: &mut Agent,
    sections: &[RuntimeSection],
    turn: u64,
    step: u32,
) -> Result<(), LoopError> {
    let current = Value::Array(
        sections
            .iter()
            .map(|section| json!({"name": section.name, "text": section.text}))
            .collect(),
    );
    let previous = agent.session.derive_messages().iter().find_map(|message| {
        let dsh_types::Message::User(user) = message else {
            return None;
        };
        if user.base.source.get("kind").and_then(Value::as_str) != Some("runtime-context")
            || user.base.source.get("form").and_then(Value::as_str) != Some("snapshot")
        {
            return None;
        }
        Some(
            user.base
                .source
                .get("sections")
                .cloned()
                .unwrap_or_else(|| json!([])),
        )
    });
    if previous.as_ref() == Some(&current) || (previous.is_none() && sections.is_empty()) {
        return Ok(());
    }
    let intro = if previous.is_some() {
        "Current runtime context. This snapshot supersedes earlier runtime-context snapshots."
    } else {
        "The following information describes your current session:"
    };
    let body = sections
        .iter()
        .map(|section| section.text.as_str())
        .collect::<Vec<_>>()
        .join("\n\n");
    let text = if sections.is_empty() {
        "<system-reminder>\nCurrent runtime context: none. Earlier runtime-context snapshots no longer apply.\n</system-reminder>".to_owned()
    } else {
        format!("{intro}\n\n{body}")
    };
    agent.session.append(
        "user/message",
        json!({
            "content": [{"type": "text", "text": text}],
            "source": {
                "kind": "runtime-context",
                "form": "snapshot",
                "sections": current,
            },
            "role": "user",
            "id": uuid::Uuid::new_v4().to_string(),
            "turn": turn,
            "step": step,
        }),
        Some(SurfaceOp::Append),
        Vec::new(),
    )?;
    Ok(())
}

fn tool_names(header: &Value) -> Vec<String> {
    header
        .get("tools")
        .and_then(Value::as_array)
        .map(|tools| {
            tools
                .iter()
                .filter_map(|tool| tool.get("name").and_then(Value::as_str).map(str::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

fn request_header(options: &GenerateOptions) -> Value {
    let mut config = json!({
        "provider": options.provider,
        "model": options.model,
    });
    if let Some(max_tokens) = options.max_tokens {
        config["maxTokens"] = json!(max_tokens);
    }
    if let Some(temperature) = options.temperature {
        config["temperature"] = json!(temperature);
    }
    if let Some(effort) = &options.reasoning_effort {
        config["reasoningEffort"] = json!(effort);
    }
    if !options.stop.is_empty() {
        config["stop"] = json!(options.stop);
    }
    let mut header = json!({"config": config});
    if !options.tools.is_empty() {
        header["tools"] = serde_json::to_value(&options.tools).unwrap_or(Value::Null);
    }
    header
}

#[cfg(test)]
mod tests {
    use super::*;
    use dsh_agent::{Agent, AgentId};
    use dsh_llm::StreamChunk;
    use dsh_llm_replay::ReplayAdapter;
    use dsh_session::{SessionHeader, SessionStore};
    use dsh_tools::{TodoWriteTool, Tool, ToolError, ToolOutput, object_schema};
    use dsh_types::{SessionId, TokenUsage, ToolCallId};
    use serde_json::json;
    use std::sync::{Arc, Mutex};

    #[test]
    fn default_step_budget_allows_long_tool_turns() {
        assert_eq!(LoopConfig::new("replay", "model").max_steps, 256);
    }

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

    struct Cancel;

    #[async_trait::async_trait]
    impl Tool for Cancel {
        fn name(&self) -> &str {
            "cancel"
        }
        fn description(&self) -> &str {
            "Cancel the turn"
        }
        fn parameters(&self) -> Value {
            object_schema(&[], &[])
        }
        fn output_schema(&self) -> Value {
            object_schema(&[], &[])
        }
        async fn execute(
            &self,
            _arguments: &Value,
            context: &ToolContext,
        ) -> Result<ToolOutput, ToolError> {
            context.signal.cancel();
            Ok(ToolOutput::new(
                json!({}),
                vec![json!({"type": "text", "text": "cancelled"})],
            ))
        }
    }

    fn finish(reason: FinishReason) -> StreamChunk {
        StreamChunk::Finish {
            reason,
            replay_state: None,
        }
    }

    fn text_script() -> Vec<StreamChunk> {
        vec![
            StreamChunk::BlockStart {
                index: 0,
                block_type: "text".to_owned(),
            },
            StreamChunk::TextDelta {
                index: 0,
                text: "hello".to_owned(),
            },
            StreamChunk::BlockEnd {
                index: 0,
                block: json!({"type": "text", "text": "hello"}),
            },
            StreamChunk::Usage {
                usage: TokenUsage::default(),
            },
            finish(FinishReason::Stop),
        ]
    }

    fn tool_script() -> Vec<StreamChunk> {
        vec![
            StreamChunk::BlockStart {
                index: 0,
                block_type: "tool-call".to_owned(),
            },
            StreamChunk::ToolCallDelta {
                index: 0,
                id: ToolCallId::new("call_1"),
                name: Some("echo".to_owned()),
                arguments_delta: "{\"text\":\"hi\"}".to_owned(),
            },
            StreamChunk::BlockEnd {
                index: 0,
                block: json!({"type": "tool-call", "id": "call_1", "name": "echo", "arguments": "{\"text\":\"hi\"}"}),
            },
            StreamChunk::Usage {
                usage: TokenUsage::default(),
            },
            finish(FinishReason::ToolCalls),
        ]
    }

    fn cancel_then_tool_script() -> Vec<StreamChunk> {
        vec![
            StreamChunk::BlockStart {
                index: 0,
                block_type: "tool-call".to_owned(),
            },
            StreamChunk::ToolCallDelta {
                index: 0,
                id: ToolCallId::new("call_cancel"),
                name: Some("cancel".to_owned()),
                arguments_delta: "{}".to_owned(),
            },
            StreamChunk::BlockEnd {
                index: 0,
                block: json!({"type": "tool-call", "id": "call_cancel", "name": "cancel", "arguments": "{}"}),
            },
            StreamChunk::BlockStart {
                index: 1,
                block_type: "tool-call".to_owned(),
            },
            StreamChunk::ToolCallDelta {
                index: 1,
                id: ToolCallId::new("call_skipped"),
                name: Some("echo".to_owned()),
                arguments_delta: "{\"text\":\"hi\"}".to_owned(),
            },
            StreamChunk::BlockEnd {
                index: 1,
                block: json!({"type": "tool-call", "id": "call_skipped", "name": "echo", "arguments": "{\"text\":\"hi\"}"}),
            },
            StreamChunk::Usage {
                usage: TokenUsage::default(),
            },
            finish(FinishReason::ToolCalls),
        ]
    }

    fn todo_script() -> Vec<StreamChunk> {
        let arguments = "{\"todos\":[{\"content\":\"a\",\"status\":\"pending\"}]}";
        vec![
            StreamChunk::BlockStart {
                index: 0,
                block_type: "tool-call".to_owned(),
            },
            StreamChunk::ToolCallDelta {
                index: 0,
                id: ToolCallId::new("call_todo"),
                name: Some("todo_write".to_owned()),
                arguments_delta: arguments.to_owned(),
            },
            StreamChunk::BlockEnd {
                index: 0,
                block: json!({"type": "tool-call", "id": "call_todo", "name": "todo_write", "arguments": arguments}),
            },
            StreamChunk::Usage {
                usage: TokenUsage::default(),
            },
            finish(FinishReason::ToolCalls),
        ]
    }

    #[tokio::test]
    async fn runs_a_text_turn_and_logs_it() {
        let adapter = ReplayAdapter::new("replay", text_script());
        let registry = ToolRegistry::new();
        let pipeline = ToolPipeline::default();
        let config = LoopConfig::new("replay", "model");
        let agent_loop = AgentLoop::new(&adapter, &registry, &pipeline, config);
        let mut agent = Agent::new(
            AgentId::new("a1"),
            SessionStore::new(SessionHeader::new(SessionId::new("s1"), 1)),
        );
        let outcome = agent_loop
            .run_turn(
                &mut agent,
                vec![json!({"type": "text", "text": "hi"})],
                json!({"kind": "user"}),
                CancellationToken::new(),
            )
            .await
            .expect("turn");
        assert_eq!(outcome.turn, 1);
        assert!(matches!(outcome.finish, FinishReason::Stop));
        let artifact = agent.session.snapshot();
        let types: Vec<&str> = artifact
            .events
            .iter()
            .map(|event| event.event_type.as_str())
            .collect();
        assert_eq!(
            types,
            vec![
                "agent/inbox/spliced",
                "turn/start",
                "agent/inbox/spliced",
                "step/start",
                "user/message",
                "request/header",
                "request/context",
                "assistant/message",
                "step/end",
                "turn/end",
            ]
        );
        assert_eq!(agent.session.derive_messages().len(), 2);
    }

    #[tokio::test]
    async fn logs_the_oracle_prompt_sequence() {
        let adapter = ReplayAdapter::new("replay", text_script());
        let registry = ToolRegistry::new();
        let pipeline = ToolPipeline::default();
        let mut config = LoopConfig::new("replay", "model");
        config.system = Some("SYS".to_owned());
        let agent_loop = AgentLoop::new(&adapter, &registry, &pipeline, config);
        let mut agent = Agent::new(
            AgentId::new("a1"),
            SessionStore::new(SessionHeader::new(SessionId::new("s1"), 1)),
        );
        agent_loop
            .run_turn(
                &mut agent,
                vec![json!({"type": "text", "text": "hi"})],
                json!({"kind": "user"}),
                CancellationToken::new(),
            )
            .await
            .expect("turn");
        let artifact = agent.session.snapshot();
        let types: Vec<&str> = artifact
            .events
            .iter()
            .map(|event| event.event_type.as_str())
            .collect();
        assert_eq!(
            types,
            vec![
                "agent/inbox/spliced",
                "turn/start",
                "agent/inbox/spliced",
                "step/start",
                "system/message",
                "user/message",
                "request/header",
                "request/context",
                "assistant/message",
                "step/end",
                "turn/end",
            ]
        );
        let system = artifact
            .events
            .iter()
            .find(|event| event.event_type == "system/message")
            .expect("system message");
        assert_eq!(system.data["message"]["content"][0]["text"], json!("SYS"));
        assert!(
            agent
                .session
                .derive_messages()
                .iter()
                .any(|message| { matches!(message, dsh_types::Message::System(_)) })
        );
    }

    #[tokio::test]
    async fn projects_runtime_context_only_when_it_changes() {
        let registry = ToolRegistry::new();
        let pipeline = ToolPipeline::default();
        let mut agent = Agent::new(
            AgentId::new("a1"),
            SessionStore::new(SessionHeader::new(SessionId::new("s1"), 1)),
        );
        let sections = vec![RuntimeSection {
            name: "sandbox:policy".to_owned(),
            text: "Current DSH file policy: danger-full-access.".to_owned(),
        }];
        for (input, expected) in [("hi", 1_usize), ("again", 1_usize)] {
            let adapter = ReplayAdapter::new("replay", text_script());
            let mut config = LoopConfig::new("replay", "model");
            config.runtime_context = sections.clone();
            let agent_loop = AgentLoop::new(&adapter, &registry, &pipeline, config);
            agent_loop
                .run_turn(
                    &mut agent,
                    vec![json!({"type": "text", "text": input})],
                    json!({"kind": "user"}),
                    CancellationToken::new(),
                )
                .await
                .expect("turn");
            let count = agent
                .session
                .snapshot()
                .events
                .iter()
                .filter(|event| {
                    event.event_type == "user/message"
                        && event.data["source"]["kind"] == json!("runtime-context")
                })
                .count();
            assert_eq!(count, expected);
        }
        let snapshot = agent
            .session
            .snapshot()
            .events
            .into_iter()
            .find(|event| {
                event.event_type == "user/message"
                    && event.data["source"]["kind"] == json!("runtime-context")
            })
            .expect("runtime context");
        assert_eq!(
            snapshot.data["source"]["sections"][0]["name"],
            json!("sandbox:policy")
        );
        assert!(
            snapshot.data["content"][0]["text"]
                .as_str()
                .expect("text")
                .contains("danger-full-access")
        );

        let adapter = ReplayAdapter::new("replay", text_script());
        let mut config = LoopConfig::new("replay", "model");
        config.runtime_context = vec![RuntimeSection {
            name: "sandbox:policy".to_owned(),
            text: "changed policy".to_owned(),
        }];
        let agent_loop = AgentLoop::new(&adapter, &registry, &pipeline, config);
        agent_loop
            .run_turn(
                &mut agent,
                vec![json!({"type": "text", "text": "more"})],
                json!({"kind": "user"}),
                CancellationToken::new(),
            )
            .await
            .expect("turn");
        assert_eq!(
            agent
                .session
                .snapshot()
                .events
                .iter()
                .filter(|event| event.event_type == "user/message"
                    && event.data["source"]["kind"] == json!("runtime-context"))
                .count(),
            2
        );
    }

    #[tokio::test]
    async fn continue_turn_consumes_input_appended_after_the_last_turn() {
        let adapter = ReplayAdapter::sequence("replay", vec![text_script(), text_script()]);
        let registry = ToolRegistry::new();
        let pipeline = ToolPipeline::default();
        let agent_loop = AgentLoop::new(
            &adapter,
            &registry,
            &pipeline,
            LoopConfig::new("replay", "model"),
        );
        let mut agent = Agent::new(
            AgentId::new("a1"),
            SessionStore::new(SessionHeader::new(SessionId::new("s1"), 1)),
        );
        let first = agent_loop
            .run_turn(
                &mut agent,
                vec![json!({"type": "text", "text": "hi"})],
                json!({"kind": "user"}),
                CancellationToken::new(),
            )
            .await
            .expect("turn");
        assert_eq!(first.turn, 1);
        agent
            .session
            .append_user_message(
                "settle-1",
                vec![json!({"type": "text", "text": "child done"})],
                json!({"kind": "subagent-settled"}),
            )
            .expect("settlement");
        let second = agent_loop
            .continue_turn(&mut agent, CancellationToken::new())
            .await
            .expect("continuation");
        assert_eq!(second.turn, 2);
        assert_eq!(second.user_message_id, "settle-1");
        assert_eq!(agent.session.derive_messages().len(), 4);
    }

    #[tokio::test]
    async fn logs_initial_and_series_request_headers() {
        let adapter = ReplayAdapter::sequence("replay", vec![text_script(), text_script()]);
        let registry = ToolRegistry::new();
        registry.register(Arc::new(Echo)).expect("register");
        let pipeline = ToolPipeline::default();
        let agent_loop = AgentLoop::new(
            &adapter,
            &registry,
            &pipeline,
            LoopConfig::new("replay", "model"),
        );
        let mut agent = Agent::new(
            AgentId::new("a1"),
            SessionStore::new(SessionHeader::new(SessionId::new("s1"), 1)),
        );
        for _ in 0..2 {
            agent_loop
                .run_turn(
                    &mut agent,
                    vec![json!({"type": "text", "text": "hi"})],
                    json!({"kind": "user"}),
                    CancellationToken::new(),
                )
                .await
                .expect("turn");
        }
        let artifact = agent.session.snapshot();
        let headers: Vec<&serde_json::Value> = artifact
            .events
            .iter()
            .filter(|event| event.event_type == "request/header")
            .map(|event| &event.data)
            .collect();
        assert_eq!(headers.len(), 2);
        let reasons: Vec<&str> = headers
            .iter()
            .filter_map(|data| data["reason"].as_str())
            .collect();
        assert_eq!(reasons, vec!["initial", "series"]);
        assert_eq!(headers[0]["header"]["config"]["provider"], "replay");
        assert_eq!(headers[0]["header"]["config"]["model"], "model");
        assert_eq!(headers[0]["header"]["tools"][0]["name"], "echo");
        assert_eq!(headers[0]["startsSeries"], true);
        assert!(headers[1].get("startsSeries").is_none());
    }

    #[tokio::test]
    async fn records_tool_changes_as_developer_messages() {
        let pipeline = ToolPipeline::default();
        let empty = ToolRegistry::new();
        let first_adapter = ReplayAdapter::new("replay", text_script());
        let first = AgentLoop::new(
            &first_adapter,
            &empty,
            &pipeline,
            LoopConfig::new("replay", "model"),
        );
        let mut agent = Agent::new(
            AgentId::new("a1"),
            SessionStore::new(SessionHeader::new(SessionId::new("s1"), 1)),
        );
        first
            .run_turn(
                &mut agent,
                vec![json!({"type": "text", "text": "hi"})],
                json!({"kind": "user"}),
                CancellationToken::new(),
            )
            .await
            .expect("first turn");

        let full = ToolRegistry::new();
        full.register(Arc::new(Echo)).expect("register");
        let second_adapter = ReplayAdapter::new("replay", text_script());
        let second = AgentLoop::new(
            &second_adapter,
            &full,
            &pipeline,
            LoopConfig::new("replay", "model"),
        );
        second
            .run_turn(
                &mut agent,
                vec![json!({"type": "text", "text": "again"})],
                json!({"kind": "user"}),
                CancellationToken::new(),
            )
            .await
            .expect("second turn");

        let artifact = agent.session.snapshot();
        let developer = artifact
            .events
            .iter()
            .find(|event| event.event_type == "developer/message")
            .expect("tool change message");
        assert_eq!(
            developer.data["message"]["source"]["kind"],
            json!("tool-registry")
        );
        assert_eq!(
            developer.data["message"]["content"][0]["type"],
            json!("tool-addition")
        );
        assert_eq!(
            developer.data["message"]["content"][0]["toolName"],
            json!("echo")
        );
        assert_eq!(developer.data["turn"], json!(2));
        assert!(developer.data["headerSeq"].as_u64().is_some());
        assert!(
            agent
                .session
                .derive_messages()
                .iter()
                .any(|message| matches!(message, dsh_types::Message::Developer(_)))
        );
    }

    struct ReplaceSurfaceOnSecondStep;

    #[async_trait::async_trait]
    impl PreStepHook for ReplaceSurfaceOnSecondStep {
        async fn pre_step(&self, context: PreStepContext<'_>) -> Result<(), String> {
            if context.step == 2 {
                context
                    .session
                    .append(
                        "user/message",
                        json!({
                            "role": "user",
                            "id": "m-replaced",
                            "content": [{"type": "text", "text": "after replace"}],
                            "source": {"kind": "user"},
                        }),
                        Some(SurfaceOp::Replace {
                            start: dsh_types::SessionSeq::new(0),
                            end: dsh_types::SessionSeq::new(0),
                        }),
                        Vec::new(),
                    )
                    .map_err(|error| error.to_string())?;
            }
            Ok(())
        }
    }

    #[tokio::test]
    async fn a_surface_replacement_starts_a_series_mid_turn() {
        let adapter = ReplayAdapter::sequence("replay", vec![text_script(), tool_script()]);
        let registry = ToolRegistry::new();
        registry.register(Arc::new(Echo)).expect("register");
        let pipeline = ToolPipeline::default();
        let mut config = LoopConfig::new("replay", "model");
        config.pre_step = Some(Arc::new(ReplaceSurfaceOnSecondStep));
        let agent_loop = AgentLoop::new(&adapter, &registry, &pipeline, config);
        let mut agent = Agent::new(
            AgentId::new("a1"),
            SessionStore::new(SessionHeader::new(SessionId::new("s1"), 1)),
        );
        agent_loop
            .run_turn(
                &mut agent,
                vec![json!({"type": "text", "text": "hi"})],
                json!({"kind": "user"}),
                CancellationToken::new(),
            )
            .await
            .expect("turn");
        let artifact = agent.session.snapshot();
        let headers = artifact
            .events
            .iter()
            .filter(|event| event.event_type == "request/header")
            .collect::<Vec<_>>();
        assert_eq!(headers.len(), 2);
        assert_eq!(headers[0].data["reason"], "initial");
        assert_eq!(headers[0].data["startsSeries"], true);
        assert_eq!(headers[1].data["reason"], "series");
        assert!(headers[1].data.get("startsSeries").is_none());
        assert_eq!(agent.session.surface_generation(), 1);
    }

    #[tokio::test]
    async fn claims_next_step_input_at_the_step_boundary() {
        let adapter = ReplayAdapter::new("replay", text_script());
        let registry = ToolRegistry::new();
        let pipeline = ToolPipeline::default();
        let agent_loop = AgentLoop::new(
            &adapter,
            &registry,
            &pipeline,
            LoopConfig::new("replay", "model"),
        );
        let mut agent = Agent::new(
            AgentId::new("a1"),
            SessionStore::new(SessionHeader::new(SessionId::new("s1"), 1)),
        );
        let mut inbox = Inbox::from_handle(agent.session.clone()).expect("inbox");
        inbox
            .append(
                InboxTarget::NextStep,
                json!({
                    "role": "user",
                    "id": "queued",
                    "content": [{"type": "text", "text": "steer"}],
                    "source": {"kind": "user"},
                }),
            )
            .expect("queue");
        drop(inbox);
        agent_loop
            .run_turn(
                &mut agent,
                vec![json!({"type": "text", "text": "hi"})],
                json!({"kind": "user"}),
                CancellationToken::new(),
            )
            .await
            .expect("turn");
        let artifact = agent.session.snapshot();
        assert!(artifact.events.iter().any(|event| {
            event.event_type == "user/message"
                && event.data.get("id").and_then(Value::as_str) == Some("queued")
        }));
        let restored = Inbox::from_artifact(&artifact).expect("inbox");
        assert!(restored.state().next_step.is_empty());
    }

    #[tokio::test]
    async fn resumes_an_existing_request_header() {
        let adapter = ReplayAdapter::new("replay", text_script());
        let registry = ToolRegistry::new();
        let pipeline = ToolPipeline::default();
        let agent_loop = AgentLoop::new(
            &adapter,
            &registry,
            &pipeline,
            LoopConfig::new("replay", "model"),
        );
        let mut store = SessionStore::new(SessionHeader::new(SessionId::new("s1"), 1));
        store
            .append(
                "request/header",
                json!({
                    "header": {"config": {"provider": "replay", "model": "model"}},
                    "reason": "initial",
                }),
                None,
                Vec::new(),
            )
            .expect("header");
        let mut agent = Agent::new(AgentId::new("a1"), store);
        agent_loop
            .run_turn(
                &mut agent,
                vec![json!({"type": "text", "text": "hi"})],
                json!({"kind": "user"}),
                CancellationToken::new(),
            )
            .await
            .expect("turn");
        let artifact = agent.session.snapshot();
        let last = artifact
            .events
            .iter()
            .rev()
            .find(|event| event.event_type == "request/header")
            .expect("header");
        assert_eq!(last.data["reason"], "resume");
    }

    #[tokio::test]
    async fn logs_a_system_message_at_every_step() {
        let adapter = ReplayAdapter::sequence("replay", vec![text_script(), tool_script()]);
        let registry = ToolRegistry::new();
        registry.register(Arc::new(Echo)).expect("register");
        let pipeline = ToolPipeline::default();
        let mut config = LoopConfig::new("replay", "model");
        config.system = Some("SYS".to_owned());
        let agent_loop = AgentLoop::new(&adapter, &registry, &pipeline, config);
        let mut agent = Agent::new(
            AgentId::new("a1"),
            SessionStore::new(SessionHeader::new(SessionId::new("s1"), 1)),
        );
        agent_loop
            .run_turn(
                &mut agent,
                vec![json!({"type": "text", "text": "hi"})],
                json!({"kind": "user"}),
                CancellationToken::new(),
            )
            .await
            .expect("turn");
        assert_eq!(
            agent
                .session
                .snapshot()
                .events
                .iter()
                .filter(|event| event.event_type == "system/message")
                .count(),
            2
        );
    }

    #[tokio::test]
    async fn executes_tool_calls_and_loops() {
        let adapter = ReplayAdapter::sequence("replay", vec![text_script(), tool_script()]);
        let registry = ToolRegistry::new();
        registry.register(Arc::new(Echo)).expect("register");
        let pipeline = ToolPipeline::default();
        let agent_loop = AgentLoop::new(
            &adapter,
            &registry,
            &pipeline,
            LoopConfig::new("replay", "model"),
        );
        let mut agent = Agent::new(
            AgentId::new("a1"),
            SessionStore::new(SessionHeader::new(SessionId::new("s1"), 1)),
        );
        let outcome = agent_loop
            .run_turn(
                &mut agent,
                vec![json!({"type": "text", "text": "hi"})],
                json!({"kind": "user"}),
                CancellationToken::new(),
            )
            .await
            .expect("turn");
        assert!(matches!(outcome.finish, FinishReason::Stop));
        let artifact = agent.session.snapshot();
        let events = &artifact.events;
        let call_index = events
            .iter()
            .position(|event| event.event_type == "tool/call")
            .expect("tool/call");
        let result_index = events
            .iter()
            .position(|event| event.event_type == "tool/result")
            .expect("tool/result");
        assert!(call_index < result_index);
        assert!(
            events[call_index].source_event_seqs.is_empty(),
            "tool/call is log-only and must not carry sourceEventSeqs"
        );
        assert_eq!(
            events[result_index].source_event_seqs,
            vec![events[call_index].seq.get()]
        );
        assert_eq!(
            events[call_index].data["callId"],
            events[result_index].data["message"]["toolCallId"]
        );
        assert_eq!(
            events
                .iter()
                .filter(|event| event.event_type == "assistant/message")
                .count(),
            2
        );
        assert_eq!(
            events
                .iter()
                .filter(|event| event.event_type == "step/start")
                .count(),
            2
        );
    }

    #[tokio::test]
    async fn cancelling_a_tool_step_closes_every_advertised_call() {
        let adapter = ReplayAdapter::new("replay", cancel_then_tool_script());
        let registry = ToolRegistry::new();
        registry.register(Arc::new(Cancel)).expect("register");
        registry.register(Arc::new(Echo)).expect("register");
        let pipeline = ToolPipeline::default();
        let agent_loop = AgentLoop::new(
            &adapter,
            &registry,
            &pipeline,
            LoopConfig::new("replay", "model"),
        );
        let mut agent = Agent::new(
            AgentId::new("a1"),
            SessionStore::new(SessionHeader::new(SessionId::new("s1"), 1)),
        );
        let error = agent_loop
            .run_turn(
                &mut agent,
                vec![json!({"type": "text", "text": "hi"})],
                json!({"kind": "user"}),
                CancellationToken::new(),
            )
            .await
            .expect_err("cancelled");
        assert!(matches!(error, LoopError::Cancelled));

        let events = agent.session.snapshot().events;
        let calls: Vec<&str> = events
            .iter()
            .filter(|event| event.event_type == "tool/call")
            .map(|event| event.data["callId"].as_str().unwrap_or_default())
            .collect();
        assert_eq!(calls, vec!["call_cancel", "call_skipped"]);
        let results: Vec<&dsh_session::SessionEvent> = events
            .iter()
            .filter(|event| event.event_type == "tool/result")
            .collect();
        assert_eq!(results.len(), 2);
        let skipped = results
            .iter()
            .find(|event| event.data["message"]["toolCallId"] == json!("call_skipped"))
            .expect("skipped result");
        assert_eq!(
            skipped.data["error"]["code"],
            json!("ABORTED_BEFORE_DISPATCH")
        );
        assert_eq!(skipped.source_event_seqs.len(), 1);
        let step_end = events
            .iter()
            .position(|event| event.event_type == "step/end")
            .expect("step/end");
        for result in results {
            assert!(result.seq.get() < events[step_end].seq.get());
        }
    }

    #[tokio::test]
    async fn threads_the_agent_session_into_tool_calls() {
        // `sequence` replays the last script first: the todo call, then a stop.
        let adapter = ReplayAdapter::sequence("replay", vec![text_script(), todo_script()]);
        let registry = ToolRegistry::new();
        registry
            .register(Arc::new(TodoWriteTool::new()))
            .expect("register");
        let pipeline = ToolPipeline::default();
        let agent_loop = AgentLoop::new(
            &adapter,
            &registry,
            &pipeline,
            LoopConfig::new("replay", "model"),
        );
        let mut agent = Agent::new(
            AgentId::new("a1"),
            SessionStore::new(SessionHeader::new(SessionId::new("s1"), 1)),
        );
        agent_loop
            .run_turn(
                &mut agent,
                vec![json!({"type": "text", "text": "hi"})],
                json!({"kind": "user"}),
                CancellationToken::new(),
            )
            .await
            .expect("turn");
        let events = agent.session.snapshot().events;
        let todo_write = events
            .iter()
            .find(|event| event.event_type == "todo/write")
            .expect("todo/write event");
        assert_eq!(
            todo_write.data,
            json!({"todos": [{"content": "a", "status": "pending"}]})
        );
        let tool_result = events
            .iter()
            .find(|event| event.event_type == "tool/result")
            .expect("tool/result event");
        assert_eq!(
            tool_result.data["message"]["content"][0]["text"],
            "Updated todo list: 1 pending, 0 in progress, 0 completed."
        );
    }

    #[derive(Default)]
    struct BoundaryRecorder {
        seen: Mutex<Vec<(u64, u32)>>,
    }

    #[async_trait::async_trait]
    impl PreStepHook for BoundaryRecorder {
        async fn pre_step(&self, context: PreStepContext<'_>) -> Result<(), String> {
            assert_eq!(context.provider, "replay");
            self.seen.lock().unwrap().push((context.turn, context.step));
            // A boundary rewrite is visible to the loop through the same handle.
            let mut store = SessionStore::from_artifact(context.session.snapshot());
            store
                .append(
                    "compaction/prune",
                    json!({"shadowedSeqs": [], "step": context.step}),
                    None,
                    Vec::new(),
                )
                .expect("append");
            context.session.replace(store);
            Ok(())
        }
    }

    #[tokio::test]
    async fn runs_the_pre_step_hook_before_every_request() {
        let adapter = ReplayAdapter::sequence("replay", vec![text_script(), tool_script()]);
        let registry = ToolRegistry::new();
        registry.register(Arc::new(Echo)).expect("register");
        let pipeline = ToolPipeline::default();
        let recorder = Arc::new(BoundaryRecorder::default());
        let mut config = LoopConfig::new("replay", "model");
        config.pre_step = Some(recorder.clone());
        let agent_loop = AgentLoop::new(&adapter, &registry, &pipeline, config);
        let mut agent = Agent::new(
            AgentId::new("a1"),
            SessionStore::new(SessionHeader::new(SessionId::new("s1"), 1)),
        );
        agent_loop
            .run_turn(
                &mut agent,
                vec![json!({"type": "text", "text": "hi"})],
                json!({"kind": "user"}),
                CancellationToken::new(),
            )
            .await
            .expect("turn");
        assert_eq!(*recorder.seen.lock().unwrap(), vec![(1, 1), (1, 2)]);
        let artifact = agent.session.snapshot();
        assert_eq!(
            artifact
                .events
                .iter()
                .filter(|event| event.event_type == "compaction/prune")
                .count(),
            2
        );
        // The boundary writes land before the step they precede.
        let types: Vec<&str> = artifact
            .events
            .iter()
            .map(|event| event.event_type.as_str())
            .collect();
        assert_eq!(
            &types[2..5],
            &["compaction/prune", "agent/inbox/spliced", "step/start"]
        );
        assert_eq!(artifact.events[2].data["step"], json!(1));
    }
}
