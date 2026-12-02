//! Minimal turn/step driver over the session log, LLM adapters, and tools.

#![forbid(unsafe_code)]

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
}

/// Loop configuration.
#[derive(Clone, Debug)]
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
}

impl LoopConfig {
    /// Build a default configuration.
    #[must_use]
    pub fn new(provider: impl Into<String>, model: impl Into<String>) -> Self {
        Self {
            provider: provider.into(),
            model: model.into(),
            system: None,
            max_steps: 32,
            working_dir: std::env::current_dir().unwrap_or_else(|_| ".".into()),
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
        let user_id = uuid::Uuid::new_v4().to_string();
        let user_event = agent
            .session
            .append_user_message(user_id.clone(), input, source)?;
        let user_message_id = user_event
            .data
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or(&user_id)
            .to_owned();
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
            agent.session.append(
                "step/start",
                json!({"turn": turn, "step": step}),
                None,
                Vec::new(),
            )?;

            let messages: Vec<RequestMessage> = agent
                .session
                .derive_messages()
                .into_iter()
                .map(RequestMessage::Durable)
                .collect();
            let mut options = GenerateOptions::new(
                self.config.provider.clone(),
                self.config.model.clone(),
                messages,
            );
            options.tools = self.tools.schemas();
            options.system = self.config.system.clone();
            options.signal = Some(signal.clone());
            options.session_id = Some(agent.session_id().clone());

            let mut stream = match self.adapter.stream(options).await {
                Ok(stream) => stream,
                Err(failure) => {
                    self.finish(agent, turn, json!({"kind": "error", "failure": failure}))?;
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
                        self.finish(agent, turn, json!({"kind": "error", "failure": failure}))?;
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
                self.finish(agent, turn, json!({"kind": "error", "failure": failure}))?;
                return Err(LoopError::Llm(failure));
            }

            let assistant_id = uuid::Uuid::new_v4().to_string();
            let assistant_seq = agent.session.append(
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
            for (name, call_id, arguments) in &tool_calls {
                if signal.is_cancelled() {
                    self.finish(agent, turn, json!({"kind": "aborted"}))?;
                    return Err(LoopError::Cancelled);
                }
                let parsed = serde_json::from_str::<Value>(arguments).unwrap_or(Value::Null);
                let context = ToolContext {
                    call_id: call_id.clone(),
                    session_id: Some(agent.session_id().to_string()),
                    agent_id: Some(agent.id.to_string()),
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
                    vec![assistant_seq.seq.get()],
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
                    self.finish(agent, turn, json!({"kind": "error", "failure": failure}))?;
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
        self.finish(agent, turn, json!({"kind": "error", "failure": failure}))?;
        Err(LoopError::StepLimit(self.config.max_steps))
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
        .artifact()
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

#[cfg(test)]
mod tests {
    use super::*;
    use dsh_agent::{Agent, AgentId};
    use dsh_llm::StreamChunk;
    use dsh_llm_replay::ReplayAdapter;
    use dsh_session::{SessionHeader, SessionStore};
    use dsh_tools::{Tool, ToolError, ToolOutput, object_schema};
    use dsh_types::{SessionId, TokenUsage, ToolCallId};
    use serde_json::json;
    use std::sync::Arc;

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
        let types: Vec<&str> = agent
            .session
            .artifact()
            .events
            .iter()
            .map(|event| event.event_type.as_str())
            .collect();
        assert_eq!(
            types,
            vec![
                "user/message",
                "turn/start",
                "step/start",
                "assistant/message",
                "step/end",
                "turn/end",
            ]
        );
        assert_eq!(agent.session.derive_messages().len(), 2);
    }

    #[tokio::test]
    async fn executes_tool_calls_and_loops() {
        let adapter = ReplayAdapter::sequence("replay", vec![text_script(), tool_script()]);
        let mut registry = ToolRegistry::new();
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
        let events = &agent.session.artifact().events;
        assert!(events.iter().any(|event| event.event_type == "tool/result"));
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
}
