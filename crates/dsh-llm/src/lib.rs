//! Provider-neutral LLM streaming vocabulary, block assembly, retry policy,
//! and token accounting.
//!
//! Adapters translate provider wire formats into [`StreamChunk`]. The loop and
//! session log only see this vocabulary.

#![forbid(unsafe_code)]

use dsh_types::{FinishReason, LlmFailure, Message, SessionId, TokenUsage, ToolSchema};
use futures::Stream;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::BTreeMap;
use std::pin::Pin;
use std::time::Duration;
use tokio_util::sync::CancellationToken;

/// A boxed, sendable stream.
pub type BoxStream<T> = Pin<Box<dyn Stream<Item = T> + Send>>;

/// One model request, fully assembled.
#[derive(Clone, Debug)]
pub struct GenerateOptions {
    /// Registered provider route.
    pub provider: String,
    /// Model id.
    pub model: String,
    /// Ordered request messages.
    pub messages: Vec<RequestMessage>,
    /// One-shot system prompt ahead of messages.
    pub system: Option<String>,
    /// Advertised tools.
    pub tools: Vec<ToolSchema>,
    /// Sampling temperature.
    pub temperature: Option<f64>,
    /// Adapter-owned reasoning effort.
    pub reasoning_effort: Option<String>,
    /// Output token cap.
    pub max_tokens: Option<u64>,
    /// Stop sequences.
    pub stop: Vec<String>,
    /// Operation cancellation.
    pub signal: Option<CancellationToken>,
    /// Session identity for routing and replay separation.
    pub session_id: Option<SessionId>,
    /// Auxiliary request purpose.
    pub purpose: Option<String>,
}

impl GenerateOptions {
    /// Build a conversation request with the required fields.
    #[must_use]
    pub fn new(
        provider: impl Into<String>,
        model: impl Into<String>,
        messages: Vec<RequestMessage>,
    ) -> Self {
        Self {
            provider: provider.into(),
            model: model.into(),
            messages,
            system: None,
            tools: Vec::new(),
            temperature: None,
            reasoning_effort: None,
            max_tokens: None,
            stop: Vec::new(),
            signal: None,
            session_id: None,
            purpose: None,
        }
    }
}

/// A durable message or a request-local user input.
#[derive(Clone, Debug)]
pub enum RequestMessage {
    /// A durable conversation message.
    Durable(Message),
    /// Identity-free user content for one request.
    UserInput {
        /// Content blocks.
        content: Vec<Value>,
    },
}

impl RequestMessage {
    /// Wire role name.
    #[must_use]
    pub fn role(&self) -> &'static str {
        match self {
            Self::Durable(message) => match message {
                Message::System(_) => "system",
                Message::Developer(_) => "developer",
                Message::User(_) => "user",
                Message::Assistant(_) => "assistant",
                Message::Tool(_) => "tool",
            },
            Self::UserInput { .. } => "user",
        }
    }

    /// Content blocks.
    #[must_use]
    pub fn content(&self) -> &[Value] {
        match self {
            Self::Durable(message) => message.content(),
            Self::UserInput { content } => content,
        }
    }
}

/// Raw streaming protocol emitted by adapters.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "type",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase"
)]
pub enum StreamChunk {
    /// Starts one content block.
    BlockStart {
        /// Block position.
        index: u64,
        /// Block kind.
        block_type: String,
    },
    /// Appends visible text.
    TextDelta {
        /// Block position.
        index: u64,
        /// Appended text.
        text: String,
    },
    /// Appends reasoning text.
    ReasoningDelta {
        /// Block position.
        index: u64,
        /// Appended reasoning.
        text: String,
    },
    /// Appends raw tool-call JSON.
    ToolCallDelta {
        /// Block position.
        index: u64,
        /// Provider-issued call id.
        id: dsh_types::ToolCallId,
        /// Tool name when known.
        name: Option<String>,
        /// Raw JSON fragment.
        arguments_delta: String,
    },
    /// Ends one content block with its assembled value.
    BlockEnd {
        /// Block position.
        index: u64,
        /// Final block.
        block: Value,
    },
    /// Reports token accounting.
    Usage {
        /// Usage facts.
        usage: TokenUsage,
    },
    /// Terminal chunk.
    Finish {
        /// Why the response stopped.
        reason: FinishReason,
        /// Adapter-private replay metadata.
        replay_state: Option<Value>,
    },
}

/// One timestamped stream member used by the session log.
#[derive(Clone, Debug, PartialEq)]
pub struct TimedChunk {
    /// Unix epoch milliseconds.
    pub time: u64,
    /// Chunk value.
    pub chunk: StreamChunk,
}

/// Accumulates stream chunks into one assistant message.
#[derive(Default)]
pub struct AssistantStreamAccumulator {
    blocks: BTreeMap<u64, Value>,
    usage: Option<TokenUsage>,
    finish: Option<FinishReason>,
}

impl AssistantStreamAccumulator {
    /// Apply one chunk.
    pub fn push(&mut self, chunk: &StreamChunk) {
        match chunk {
            StreamChunk::BlockStart { index, block_type } => {
                let mut block = Map::new();
                block.insert("type".to_owned(), Value::String(block_type.clone()));
                if block_type == "text" || block_type == "reasoning" {
                    block.insert("text".to_owned(), Value::String(String::new()));
                }
                self.blocks.insert(*index, Value::Object(block));
            }
            StreamChunk::TextDelta { index, text }
            | StreamChunk::ReasoningDelta { index, text } => {
                if let Some(block) = self.blocks.get_mut(index).and_then(Value::as_object_mut) {
                    let current = block.get("text").and_then(Value::as_str).unwrap_or("");
                    block.insert("text".to_owned(), Value::String(format!("{current}{text}")));
                }
            }
            StreamChunk::ToolCallDelta {
                index,
                id,
                name,
                arguments_delta,
            } => {
                let block = self.blocks.entry(*index).or_insert_with(|| {
                    let mut block = Map::new();
                    block.insert("type".to_owned(), Value::String("tool-call".to_owned()));
                    Value::Object(block)
                });
                if let Some(block) = block.as_object_mut() {
                    block.insert("id".to_owned(), Value::String(id.to_string()));
                    if let Some(name) = name {
                        block.insert("name".to_owned(), Value::String(name.clone()));
                    }
                    let current = block.get("arguments").and_then(Value::as_str).unwrap_or("");
                    block.insert(
                        "arguments".to_owned(),
                        Value::String(format!("{current}{arguments_delta}")),
                    );
                }
            }
            StreamChunk::BlockEnd { index, block } => {
                self.blocks.insert(*index, block.clone());
            }
            StreamChunk::Usage { usage } => self.usage = Some(*usage),
            StreamChunk::Finish { reason, .. } => self.finish = Some(reason.clone()),
        }
    }

    /// Assembled content in block order.
    #[must_use]
    pub fn content(&self) -> Vec<Value> {
        self.blocks.values().cloned().collect()
    }

    /// Last reported usage.
    #[must_use]
    pub fn usage(&self) -> Option<TokenUsage> {
        self.usage
    }

    /// Terminal reason.
    #[must_use]
    pub fn finish(&self) -> Option<&FinishReason> {
        self.finish.as_ref()
    }
}

/// Pack timestamped chunks into session `stream` records, merging adjacent
/// deltas of the same block and tool call.
#[must_use]
pub fn pack_stream_records(chunks: &[TimedChunk]) -> Vec<Value> {
    let mut records: Vec<Value> = Vec::new();
    let mut index = 0;
    while index < chunks.len() {
        let current = &chunks[index];
        match &current.chunk {
            StreamChunk::TextDelta { index: block, text }
            | StreamChunk::ReasoningDelta { index: block, text } => {
                let kind = match current.chunk {
                    StreamChunk::TextDelta { .. } => "text-chunks",
                    _ => "reasoning-chunks",
                };
                let mut texts = vec![text.clone()];
                let mut times = Vec::new();
                let first_time = current.time;
                let mut last_time = current.time;
                index += 1;
                while index < chunks.len() {
                    match &chunks[index].chunk {
                        StreamChunk::TextDelta {
                            index: next_index,
                            text,
                        } if kind == "text-chunks" && next_index == block => {
                            times.push(chunks[index].time.saturating_sub(last_time));
                            last_time = chunks[index].time;
                            texts.push(text.clone());
                            index += 1;
                        }
                        StreamChunk::ReasoningDelta {
                            index: next_index,
                            text,
                        } if kind == "reasoning-chunks" && next_index == block => {
                            times.push(chunks[index].time.saturating_sub(last_time));
                            last_time = chunks[index].time;
                            texts.push(text.clone());
                            index += 1;
                        }
                        _ => break,
                    }
                }
                let mut record = Map::new();
                record.insert("type".to_owned(), Value::String(kind.to_owned()));
                record.insert("time0".to_owned(), Value::Number(first_time.into()));
                record.insert("index".to_owned(), Value::Number((*block).into()));
                record.insert(
                    "dt".to_owned(),
                    Value::Array(
                        times
                            .into_iter()
                            .map(|gap| Value::Number(gap.into()))
                            .collect(),
                    ),
                );
                record.insert(
                    "texts".to_owned(),
                    Value::Array(texts.into_iter().map(Value::String).collect()),
                );
                records.push(Value::Object(record));
            }
            StreamChunk::ToolCallDelta {
                index: block,
                id,
                name,
                arguments_delta,
            } => {
                let mut args = vec![arguments_delta.clone()];
                let mut times = Vec::new();
                let first_time = current.time;
                let mut last_time = current.time;
                index += 1;
                while index < chunks.len() {
                    match &chunks[index].chunk {
                        StreamChunk::ToolCallDelta {
                            index: next_index,
                            id: next_id,
                            name: next_name,
                            arguments_delta,
                        } if next_index == block && next_id == id && next_name == name => {
                            times.push(chunks[index].time.saturating_sub(last_time));
                            last_time = chunks[index].time;
                            args.push(arguments_delta.clone());
                            index += 1;
                        }
                        _ => break,
                    }
                }
                let mut record = Map::new();
                record.insert(
                    "type".to_owned(),
                    Value::String("tool-call-chunks".to_owned()),
                );
                record.insert("time0".to_owned(), Value::Number(first_time.into()));
                record.insert("index".to_owned(), Value::Number((*block).into()));
                record.insert(
                    "dt".to_owned(),
                    Value::Array(
                        times
                            .into_iter()
                            .map(|gap| Value::Number(gap.into()))
                            .collect(),
                    ),
                );
                record.insert("id".to_owned(), Value::String(id.to_string()));
                if let Some(name) = name {
                    record.insert("name".to_owned(), Value::String(name.clone()));
                }
                record.insert(
                    "args".to_owned(),
                    Value::Array(args.into_iter().map(Value::String).collect()),
                );
                records.push(Value::Object(record));
            }
            _ => {
                let mut record = Map::new();
                record.insert("type".to_owned(), Value::String("chunk".to_owned()));
                record.insert("time".to_owned(), Value::Number(current.time.into()));
                record.insert(
                    "chunk".to_owned(),
                    serde_json::to_value(&current.chunk).unwrap_or(Value::Null),
                );
                records.push(Value::Object(record));
                index += 1;
            }
        }
    }
    records
}

/// Retry classification and delay policy.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RetryPolicy {
    /// Maximum attempts including the first.
    pub max_attempts: u32,
    /// First retry delay.
    pub base_delay_ms: u64,
    /// Delay ceiling.
    pub max_delay_ms: u64,
}

impl Default for RetryPolicy {
    fn default() -> Self {
        Self {
            max_attempts: 3,
            base_delay_ms: 500,
            max_delay_ms: 30_000,
        }
    }
}

/// Whether a failure may be retried.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RetryDecision {
    /// Retry eligibility.
    pub retryable: bool,
    /// Suggested delay, honoring provider `retry-after`.
    pub delay: Duration,
}

impl RetryPolicy {
    /// Classify a failure and compute the delay for `attempt` (1-based).
    #[must_use]
    pub fn decide(&self, attempt: u32, failure: &LlmFailure) -> RetryDecision {
        if attempt >= self.max_attempts {
            return RetryDecision {
                retryable: false,
                delay: Duration::ZERO,
            };
        }
        let retryable = matches!(
            failure.code.as_str(),
            "TRANSPORT" | "TIMEOUT" | "RATE_LIMIT" | "SERVER" | "OVERLOADED" | "EMPTY_RESPONSE"
        ) || failure
            .status
            .is_some_and(|status| status == 429 || status >= 500);
        if !retryable {
            return RetryDecision {
                retryable: false,
                delay: Duration::ZERO,
            };
        }
        if let Some(retry_after) = failure.provider_retry_after_ms {
            return RetryDecision {
                retryable: true,
                delay: Duration::from_millis(retry_after.min(self.max_delay_ms)),
            };
        }
        let exponent = u32::saturating_sub(attempt, 1).min(31);
        let delay = self
            .base_delay_ms
            .saturating_mul(1u64 << exponent)
            .min(self.max_delay_ms);
        RetryDecision {
            retryable: true,
            delay: Duration::from_millis(delay),
        }
    }
}

/// Cheap token estimate used when exact tokenization is unavailable.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TokenEstimate {
    /// Estimated token count.
    pub tokens: u64,
    /// Whether the count is exact.
    pub exact: bool,
}

/// Estimate text tokens with the four-characters-per-token fallback.
#[must_use]
pub fn estimate_text_tokens(text: &str) -> TokenEstimate {
    let characters = text.chars().count() as u64;
    TokenEstimate {
        tokens: characters.div_ceil(4),
        exact: false,
    }
}

/// A provider adapter.
#[async_trait::async_trait]
pub trait LlmAdapter: Send + Sync {
    /// Provider route key.
    fn provider(&self) -> &str;

    /// Start one streaming request. Failures before the stream starts are
    /// returned as an error; failures during streaming arrive as a terminal
    /// `Finish { reason: error }` chunk.
    async fn stream(
        &self,
        options: GenerateOptions,
    ) -> Result<BoxStream<Result<StreamChunk, LlmFailure>>, LlmFailure>;
}

#[cfg(test)]
mod tests {
    use super::*;
    use dsh_types::{FinishReason, ToolCallId};

    #[test]
    fn assembles_text_reasoning_and_tool_call() {
        let mut accumulator = AssistantStreamAccumulator::default();
        accumulator.push(&StreamChunk::BlockStart {
            index: 0,
            block_type: "reasoning".to_owned(),
        });
        accumulator.push(&StreamChunk::ReasoningDelta {
            index: 0,
            text: "think".to_owned(),
        });
        accumulator.push(&StreamChunk::BlockStart {
            index: 1,
            block_type: "text".to_owned(),
        });
        accumulator.push(&StreamChunk::TextDelta {
            index: 1,
            text: "hello".to_owned(),
        });
        accumulator.push(&StreamChunk::BlockStart {
            index: 2,
            block_type: "tool-call".to_owned(),
        });
        accumulator.push(&StreamChunk::ToolCallDelta {
            index: 2,
            id: ToolCallId::new("call_1"),
            name: Some("bash".to_owned()),
            arguments_delta: "{".to_owned(),
        });
        accumulator.push(&StreamChunk::ToolCallDelta {
            index: 2,
            id: ToolCallId::new("call_1"),
            name: Some("bash".to_owned()),
            arguments_delta: "}".to_owned(),
        });
        accumulator.push(&StreamChunk::Usage {
            usage: TokenUsage {
                input_tokens: 3,
                output_tokens: 5,
                ..TokenUsage::default()
            },
        });
        accumulator.push(&StreamChunk::Finish {
            reason: FinishReason::ToolCalls,
            replay_state: None,
        });
        let content = accumulator.content();
        assert_eq!(content.len(), 3);
        assert_eq!(content[0]["text"], "think");
        assert_eq!(content[1]["text"], "hello");
        assert_eq!(content[2]["arguments"], "{}");
        assert_eq!(accumulator.usage().unwrap().output_tokens, 5);
        assert!(matches!(
            accumulator.finish(),
            Some(FinishReason::ToolCalls)
        ));
    }

    #[test]
    fn packs_adjacent_text_deltas_with_time_gaps() {
        let chunks = vec![
            TimedChunk {
                time: 10,
                chunk: StreamChunk::TextDelta {
                    index: 0,
                    text: "a".to_owned(),
                },
            },
            TimedChunk {
                time: 12,
                chunk: StreamChunk::TextDelta {
                    index: 0,
                    text: "b".to_owned(),
                },
            },
        ];
        let records = pack_stream_records(&chunks);
        assert_eq!(records.len(), 1);
        assert_eq!(records[0]["type"], "text-chunks");
        assert_eq!(records[0]["dt"][0], 2);
        assert_eq!(records[0]["texts"][1], "b");
    }

    #[test]
    fn retry_policy_honors_retry_after_and_limits() {
        let policy = RetryPolicy::default();
        let failure = LlmFailure {
            message: "slow down".to_owned(),
            code: "RATE_LIMIT".to_owned(),
            status: Some(429),
            provider_retry_after_ms: Some(1234),
            request_id: None,
            offload_images: None,
        };
        let decision = policy.decide(1, &failure);
        assert!(decision.retryable);
        assert_eq!(decision.delay, Duration::from_millis(1234));
        assert!(!policy.decide(3, &failure).retryable);

        let auth = LlmFailure {
            message: "bad key".to_owned(),
            code: "AUTH".to_owned(),
            status: Some(401),
            provider_retry_after_ms: None,
            request_id: None,
            offload_images: None,
        };
        assert!(!policy.decide(1, &auth).retryable);
    }

    #[test]
    fn estimates_tokens_from_characters() {
        assert_eq!(estimate_text_tokens("").tokens, 0);
        assert_eq!(estimate_text_tokens("abcd").tokens, 1);
        assert_eq!(estimate_text_tokens("abcde").tokens, 2);
    }
}
