//! OpenAI-compatible Chat Completions adapter.
//!
//! Covers custom gateways and the `openai-completions` pi-ai protocol. The
//! adapter streams SSE chunks and translates them into harness chunks.

#![forbid(unsafe_code)]
#![allow(clippy::collapsible_if)]

use dsh_llm::{BoxStream, GenerateOptions, LlmAdapter, RequestMessage, StreamChunk};
use dsh_types::{FinishReason, LlmFailure, Message, TokenUsage, ToolCallId};
use eventsource_stream::Eventsource;
use futures::StreamExt;
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::time::Duration;

/// OpenAI-compatible adapter configuration.
#[derive(Clone, Debug)]
pub struct OpenAiConfig {
    /// Provider route key.
    pub provider: String,
    /// Base URL or full `/chat/completions` endpoint.
    pub base_url: String,
    /// Bearer API key.
    pub api_key: String,
    /// Default output cap.
    pub max_tokens: u64,
    /// Extra headers.
    pub headers: Vec<(String, String)>,
}

impl OpenAiConfig {
    fn endpoint(&self) -> String {
        let base = self.base_url.trim_end_matches('/');
        if base.ends_with("/chat/completions") {
            base.to_owned()
        } else if base.ends_with("/v1") {
            format!("{base}/chat/completions")
        } else {
            format!("{base}/v1/chat/completions")
        }
    }
}

fn failure(code: &str, message: &str, status: Option<u16>) -> LlmFailure {
    LlmFailure {
        message: message.to_owned(),
        code: code.to_owned(),
        status,
        provider_retry_after_ms: None,
        request_id: None,
        offload_images: None,
    }
}

/// OpenAI-compatible adapter.
#[derive(Clone)]
pub struct OpenAiAdapter {
    config: OpenAiConfig,
    client: reqwest::Client,
}

impl OpenAiAdapter {
    /// Build an adapter.
    #[must_use]
    pub fn new(config: OpenAiConfig) -> Self {
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(300))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self { config, client }
    }
}

#[derive(Serialize)]
struct WireRequest {
    model: String,
    stream: bool,
    max_tokens: u64,
    messages: Vec<WireMessage>,
    #[serde(skip_serializing_if = "Option::is_none")]
    temperature: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    stop: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tools: Option<Vec<Value>>,
    stream_options: StreamOptions,
}

#[derive(Serialize)]
struct StreamOptions {
    include_usage: bool,
}

#[derive(Serialize)]
struct WireMessage {
    role: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    content: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tool_calls: Option<Vec<Value>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tool_call_id: Option<String>,
}

fn text_join(content: &[Value]) -> String {
    let mut parts = Vec::new();
    for block in content {
        if let Some(text) = block.get("text").and_then(Value::as_str) {
            if !text.is_empty() {
                parts.push(text.to_owned());
            }
        }
    }
    parts.join("\n")
}

fn serialize_request(
    options: &GenerateOptions,
    config: &OpenAiConfig,
) -> Result<WireRequest, LlmFailure> {
    let mut messages = Vec::new();
    for message in &options.messages {
        match message {
            RequestMessage::Durable(Message::System(system)) => {
                messages.push(WireMessage {
                    role: "system".to_owned(),
                    content: Some(Value::String(text_join(&system.base.content))),
                    tool_calls: None,
                    tool_call_id: None,
                });
            }
            RequestMessage::Durable(Message::Developer(developer)) => {
                messages.push(WireMessage {
                    role: "system".to_owned(),
                    content: Some(Value::String(text_join(&developer.base.content))),
                    tool_calls: None,
                    tool_call_id: None,
                });
            }
            RequestMessage::Durable(Message::User(user)) => {
                messages.push(WireMessage {
                    role: "user".to_owned(),
                    content: Some(Value::String(text_join(&user.base.content))),
                    tool_calls: None,
                    tool_call_id: None,
                });
            }
            RequestMessage::Durable(Message::Assistant(assistant)) => {
                let mut tool_calls = Vec::new();
                for (index, block) in assistant.base.content.iter().enumerate() {
                    if block.get("type").and_then(Value::as_str) == Some("tool-call") {
                        let id = block.get("id").and_then(Value::as_str).unwrap_or_default();
                        let name = block
                            .get("name")
                            .and_then(Value::as_str)
                            .unwrap_or_default();
                        let arguments = block
                            .get("arguments")
                            .and_then(Value::as_str)
                            .unwrap_or("{}");
                        tool_calls.push(json!({
                            "id": id,
                            "type": "function",
                            "function": {"name": name, "arguments": arguments},
                        }));
                        let _ = index;
                    }
                }
                messages.push(WireMessage {
                    role: "assistant".to_owned(),
                    content: {
                        let text = text_join(&assistant.base.content);
                        if text.is_empty() {
                            None
                        } else {
                            Some(Value::String(text))
                        }
                    },
                    tool_calls: if tool_calls.is_empty() {
                        None
                    } else {
                        Some(tool_calls)
                    },
                    tool_call_id: None,
                });
            }
            RequestMessage::Durable(Message::Tool(tool)) => {
                messages.push(WireMessage {
                    role: "tool".to_owned(),
                    content: Some(Value::String(text_join(&tool.base.content))),
                    tool_calls: None,
                    tool_call_id: Some(tool.tool_call_id.to_string()),
                });
            }
            RequestMessage::UserInput { content } => {
                messages.push(WireMessage {
                    role: "user".to_owned(),
                    content: Some(Value::String(text_join(content))),
                    tool_calls: None,
                    tool_call_id: None,
                });
            }
        }
    }
    if let Some(system) = &options.system {
        messages.insert(
            0,
            WireMessage {
                role: "system".to_owned(),
                content: Some(Value::String(system.clone())),
                tool_calls: None,
                tool_call_id: None,
            },
        );
    }
    let tools = if options.tools.is_empty() {
        None
    } else {
        Some(
            options
                .tools
                .iter()
                .map(|tool| {
                    json!({
                        "type": "function",
                        "function": {
                            "name": tool.name,
                            "description": tool.description,
                            "parameters": tool.parameters,
                        },
                    })
                })
                .collect(),
        )
    };
    Ok(WireRequest {
        model: options.model.clone(),
        stream: true,
        max_tokens: options.max_tokens.unwrap_or(config.max_tokens),
        messages,
        temperature: options.temperature,
        stop: if options.stop.is_empty() {
            None
        } else {
            Some(options.stop.clone())
        },
        tools,
        stream_options: StreamOptions {
            include_usage: true,
        },
    })
}

#[async_trait::async_trait]
impl LlmAdapter for OpenAiAdapter {
    fn provider(&self) -> &str {
        &self.config.provider
    }

    async fn stream(
        &self,
        options: GenerateOptions,
    ) -> Result<BoxStream<Result<StreamChunk, LlmFailure>>, LlmFailure> {
        let body = serialize_request(&options, &self.config)?;
        let mut request = self
            .client
            .post(self.config.endpoint())
            .header("content-type", "application/json")
            .header("authorization", format!("Bearer {}", self.config.api_key))
            .json(&body);
        for (name, value) in &self.config.headers {
            request = request.header(name, value);
        }
        let response = request.send().await.map_err(|error| {
            failure(
                if error.is_timeout() {
                    "TIMEOUT"
                } else {
                    "TRANSPORT"
                },
                &error.to_string(),
                None,
            )
        })?;
        let status = response.status();
        if !status.is_success() {
            let text = response.text().await.unwrap_or_default();
            let parsed: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
            let message = parsed
                .get("error")
                .and_then(|error| error.get("message"))
                .and_then(Value::as_str)
                .unwrap_or(&text);
            let code = if status.as_u16() == 401 || status.as_u16() == 403 {
                "AUTH"
            } else if status.as_u16() == 429 {
                "RATE_LIMIT"
            } else if status.as_u16() == 400 || status.as_u16() == 413 {
                "INVALID_REQUEST"
            } else {
                "SERVER"
            };
            return Err(failure(code, message, Some(status.as_u16())));
        }
        let mut events = Vec::new();
        let mut stream = response.bytes_stream().eventsource();
        while let Some(frame) = stream.next().await {
            let frame = frame.map_err(|error| {
                failure("TRANSPORT", &format!("SSE framing error: {error}"), None)
            })?;
            if frame.data.trim() == "[DONE]" {
                break;
            }
            let value: Value = serde_json::from_str(&frame.data).map_err(|error| {
                failure(
                    "MALFORMED_RESPONSE",
                    &format!("OpenAI SSE contains invalid JSON: {error}"),
                    None,
                )
            })?;
            events.push(value);
        }
        let chunks = translate(&events, &options.model)?;
        Ok(Box::pin(futures::stream::iter(chunks.into_iter().map(Ok))))
    }
}

#[derive(Clone)]
enum BlockContent {
    Text(String),
    Reasoning(String),
    ToolCall {
        id: ToolCallId,
        name: String,
        arguments: String,
    },
}

struct BlockState {
    index: u64,
    content: BlockContent,
}

fn update_usage(usage: &mut TokenUsage, raw: &Value) {
    let Some(fields) = raw.as_object() else {
        return;
    };
    let prompt = fields
        .get("prompt_tokens")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let cached = fields
        .get("prompt_tokens_details")
        .and_then(|details| details.get("cached_tokens"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    usage.input_tokens = prompt.saturating_sub(cached);
    usage.output_tokens = fields
        .get("completion_tokens")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    usage.total_tokens = fields.get("total_tokens").and_then(Value::as_u64);
    if cached > 0 {
        usage.cache_read_tokens = Some(cached);
    }
    if let Some(reasoning) = fields
        .get("completion_tokens_details")
        .and_then(|details| details.get("reasoning_tokens"))
        .and_then(Value::as_u64)
    {
        if reasoning > 0 {
            usage.reasoning_tokens = Some(reasoning);
        }
    }
}

fn block_json(block: &BlockContent) -> Value {
    match block {
        BlockContent::Text(text) => json!({"type": "text", "text": text}),
        BlockContent::Reasoning(text) => json!({"type": "reasoning", "text": text}),
        BlockContent::ToolCall {
            id,
            name,
            arguments,
        } => {
            json!({"type": "tool-call", "id": id.to_string(), "name": name, "arguments": arguments})
        }
    }
}

/// Translate OpenAI Chat Completions stream events.
pub fn translate(events: &[Value], model: &str) -> Result<Vec<StreamChunk>, LlmFailure> {
    let mut chunks = Vec::new();
    let mut blocks: Vec<BlockState> = Vec::new();
    let mut tool_blocks: BTreeMap<u64, u64> = BTreeMap::new();
    let mut usage = TokenUsage::default();
    let mut stop_reason: Option<String> = None;
    for event in events {
        if let Some(usage_value) = event.get("usage") {
            update_usage(&mut usage, usage_value);
        }
        let Some(choices) = event.get("choices").and_then(Value::as_array) else {
            continue;
        };
        for choice in choices {
            if let Some(usage_value) = choice.get("usage") {
                update_usage(&mut usage, usage_value);
            }
            let Some(delta) = choice.get("delta") else {
                continue;
            };
            if let Some(reasoning) = delta
                .get("reasoning_content")
                .or_else(|| delta.get("reasoning"))
                .and_then(Value::as_str)
            {
                if !reasoning.is_empty() {
                    let index = if let Some(existing) = blocks
                        .iter()
                        .position(|block| matches!(block.content, BlockContent::Reasoning(_)))
                    {
                        existing
                    } else {
                        let index = blocks.len();
                        chunks.push(StreamChunk::BlockStart {
                            index: index as u64,
                            block_type: "reasoning".to_owned(),
                        });
                        blocks.push(BlockState {
                            index: index as u64,
                            content: BlockContent::Reasoning(String::new()),
                        });
                        index
                    };
                    if let BlockContent::Reasoning(text) = &mut blocks[index].content {
                        text.push_str(reasoning);
                    }
                    chunks.push(StreamChunk::ReasoningDelta {
                        index: index as u64,
                        text: reasoning.to_owned(),
                    });
                }
            }
            if let Some(content) = delta.get("content").and_then(Value::as_str) {
                if !content.is_empty() {
                    let index = if let Some(existing) = blocks
                        .iter()
                        .position(|block| matches!(block.content, BlockContent::Text(_)))
                    {
                        existing
                    } else {
                        let index = blocks.len();
                        chunks.push(StreamChunk::BlockStart {
                            index: index as u64,
                            block_type: "text".to_owned(),
                        });
                        blocks.push(BlockState {
                            index: index as u64,
                            content: BlockContent::Text(String::new()),
                        });
                        index
                    };
                    if let BlockContent::Text(text) = &mut blocks[index].content {
                        text.push_str(content);
                    }
                    chunks.push(StreamChunk::TextDelta {
                        index: index as u64,
                        text: content.to_owned(),
                    });
                }
            }
            if let Some(tool_calls) = delta.get("tool_calls").and_then(Value::as_array) {
                for call in tool_calls {
                    let provider_index = call.get("index").and_then(Value::as_u64).unwrap_or(0);
                    let function = call.get("function").unwrap_or(&Value::Null);
                    let id = call.get("id").and_then(Value::as_str);
                    let name = function.get("name").and_then(Value::as_str);
                    let arguments = function
                        .get("arguments")
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    let block_index = if let Some(existing) = tool_blocks.get(&provider_index) {
                        *existing
                    } else {
                        let index = blocks.len() as u64;
                        tool_blocks.insert(provider_index, index);
                        chunks.push(StreamChunk::BlockStart {
                            index,
                            block_type: "tool-call".to_owned(),
                        });
                        blocks.push(BlockState {
                            index,
                            content: BlockContent::ToolCall {
                                id: ToolCallId::new(id.unwrap_or_default()),
                                name: name.unwrap_or_default().to_owned(),
                                arguments: String::new(),
                            },
                        });
                        index
                    };
                    if let Some(BlockState {
                        content:
                            BlockContent::ToolCall {
                                id: block_id,
                                name: block_name,
                                arguments: block_arguments,
                            },
                        ..
                    }) = blocks.get_mut(block_index as usize)
                    {
                        if let Some(id) = id {
                            *block_id = ToolCallId::new(id);
                        }
                        if let Some(name) = name {
                            *block_name = name.to_owned();
                        }
                        block_arguments.push_str(arguments);
                    }
                    let current = blocks
                        .get(block_index as usize)
                        .map(|block| block.content.clone())
                        .unwrap_or(BlockContent::Text(String::new()));
                    if let BlockContent::ToolCall { id, name, .. } = current {
                        chunks.push(StreamChunk::ToolCallDelta {
                            index: block_index,
                            id,
                            name: if name.is_empty() { None } else { Some(name) },
                            arguments_delta: arguments.to_owned(),
                        });
                    }
                }
            }
            if let Some(reason) = choice.get("finish_reason").and_then(Value::as_str) {
                stop_reason = Some(reason.to_owned());
            }
        }
    }

    for block in &blocks {
        chunks.push(StreamChunk::BlockEnd {
            index: block.index,
            block: block_json(&block.content),
        });
    }
    chunks.push(StreamChunk::Usage { usage });
    let reason = match stop_reason.as_deref() {
        Some("stop") => FinishReason::Stop,
        Some("tool_calls" | "function_call") => FinishReason::ToolCalls,
        Some("length") => FinishReason::MaxTokens,
        Some("content_filter") => FinishReason::Error {
            failure: failure(
                "CONTENT_FILTER",
                "OpenAI content filter stopped the response",
                None,
            ),
        },
        Some(other) => {
            return Err(failure(
                "MALFORMED_RESPONSE",
                &format!("OpenAI unsupported finish reason {other}"),
                None,
            ));
        }
        None => {
            return Err(failure(
                "STREAM_CLOSED",
                "OpenAI stream ended before a finish reason",
                None,
            ));
        }
    };
    if blocks.is_empty() && matches!(reason, FinishReason::Stop) {
        return Err(failure(
            "EMPTY_RESPONSE",
            "OpenAI returned no content",
            None,
        ));
    }
    let replay_blocks: Vec<Value> = blocks
        .iter()
        .map(|block| match &block.content {
            BlockContent::Text(_) => json!({"type": "text"}),
            BlockContent::Reasoning(_) => json!({"type": "reasoning"}),
            BlockContent::ToolCall { .. } => json!({"type": "tool-call"}),
        })
        .collect();
    chunks.push(StreamChunk::Finish {
        reason,
        replay_state: Some(json!({
            "response": {"kind": "openai-completions", "version": 1, "model": model},
            "blocks": replay_blocks,
        })),
    });
    Ok(chunks)
}

#[cfg(test)]
mod tests {
    use super::*;
    use dsh_types::MessageId;

    fn config() -> OpenAiConfig {
        OpenAiConfig {
            provider: "openai-compatible".to_owned(),
            base_url: "http://127.0.0.1:9/v1".to_owned(),
            api_key: "key".to_owned(),
            max_tokens: 100,
            headers: Vec::new(),
        }
    }

    #[test]
    fn serializes_chat_completions_request() {
        let message = Message::User(dsh_types::UserMessage {
            base: dsh_types::MessageBase {
                id: MessageId::new("m1"),
                content: vec![json!({"type": "text", "text": "hi"})],
                source: json!({"kind": "user"}),
            },
        });
        let options = GenerateOptions::new(
            "openai-compatible",
            "gpt-x",
            vec![RequestMessage::Durable(message)],
        );
        let body = serialize_request(&options, &config()).expect("serializes");
        let value = serde_json::to_value(&body).expect("json");
        assert_eq!(value["model"], "gpt-x");
        assert_eq!(value["messages"][0]["role"], "user");
        assert_eq!(value["stream_options"]["include_usage"], true);
    }

    #[test]
    fn translates_text_and_tool_events() {
        let events = vec![
            json!({"choices": [{"delta": {"content": "hello"}, "finish_reason": null}]}),
            json!({"choices": [{"delta": {"tool_calls": [{"index": 0, "id": "call_1", "function": {"name": "bash", "arguments": "{\"command\":"}}]}, "finish_reason": null}]}),
            json!({"choices": [{"delta": {"tool_calls": [{"index": 0, "function": {"arguments": "\"echo hi\"}"}}]}, "finish_reason": "tool_calls"}]}),
            json!({"choices": [], "usage": {"prompt_tokens": 5, "completion_tokens": 3, "total_tokens": 8}}),
        ];
        let chunks = translate(&events, "gpt-x").expect("translates");
        assert!(
            chunks.iter().any(
                |chunk| matches!(chunk, StreamChunk::TextDelta { text, .. } if text == "hello")
            )
        );
        assert!(chunks.iter().any(|chunk| matches!(chunk, StreamChunk::ToolCallDelta { arguments_delta, .. } if arguments_delta.contains("echo"))));
        assert!(matches!(
            chunks.last(),
            Some(StreamChunk::Finish {
                reason: FinishReason::ToolCalls,
                ..
            })
        ));
    }

    #[test]
    fn endpoint_avoids_duplicate_version_prefix() {
        let mut config = config();
        config.base_url = "https://gateway.example/v1".to_owned();
        assert_eq!(
            config.endpoint(),
            "https://gateway.example/v1/chat/completions"
        );
        config.base_url = "https://gateway.example".to_owned();
        assert_eq!(
            config.endpoint(),
            "https://gateway.example/v1/chat/completions"
        );
    }
}

#[cfg(test)]
mod http_tests {
    use super::*;
    use dsh_types::MessageId;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[tokio::test]
    async fn streams_chat_completions_over_sse() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let address = listener.local_addr().expect("addr");
        tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.expect("accept");
            let mut buffer = [0u8; 8192];
            let _ = socket.read(&mut buffer).await;
            let body = concat!(
                "data: {\"choices\":[{\"delta\":{\"content\":\"hello\"},\"finish_reason\":null}]}\n\n",
                "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
                "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":2,\"completion_tokens\":1,\"total_tokens\":3}}\n\n",
                "data: [DONE]\n\n"
            );
            let response = format!(
                "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncontent-length: {}\r\n\r\n{}",
                body.len(),
                body
            );
            socket.write_all(response.as_bytes()).await.expect("write");
            socket.shutdown().await.expect("shutdown");
        });

        let adapter = OpenAiAdapter::new(OpenAiConfig {
            provider: "openai-compatible".to_owned(),
            base_url: format!("http://{address}/v1"),
            api_key: "key".to_owned(),
            max_tokens: 10,
            headers: Vec::new(),
        });
        let message = Message::User(dsh_types::UserMessage {
            base: dsh_types::MessageBase {
                id: MessageId::new("m1"),
                content: vec![json!({"type": "text", "text": "hi"})],
                source: json!({"kind": "user"}),
            },
        });
        let mut stream = adapter
            .stream(GenerateOptions::new(
                "openai-compatible",
                "gpt-x",
                vec![RequestMessage::Durable(message)],
            ))
            .await
            .expect("stream starts");
        let mut chunks = Vec::new();
        while let Some(chunk) = stream.next().await {
            chunks.push(chunk.expect("chunk"));
        }
        assert!(
            chunks.iter().any(
                |chunk| matches!(chunk, StreamChunk::TextDelta { text, .. } if text == "hello")
            )
        );
        assert!(matches!(
            chunks.last(),
            Some(StreamChunk::Finish {
                reason: FinishReason::Stop,
                ..
            })
        ));
    }
}
