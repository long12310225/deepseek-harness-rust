//! DeepSeek Messages API adapter.
//!
//! Speaks `POST {root}/messages` with SSE streaming, translating Anthropic
//! Messages events into the provider-neutral harness stream.

#![forbid(unsafe_code)]
#![allow(clippy::collapsible_if)]

mod extensions;

pub use extensions::{
    DEFAULT_SESSION_LOG_MAX_BYTES, DshExtensions, PluginPackage, acceptance_event, plugin_packages,
    session_log,
};

use dsh_llm::{BoxStream, GenerateOptions, LlmAdapter, RequestMessage, StreamChunk};
use dsh_types::{FinishReason, LlmFailure, Message, TokenUsage, ToolCallId};
use eventsource_stream::Eventsource;
use futures::StreamExt;
use serde::Serialize;
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use std::time::Duration;

/// Default Messages-compatible endpoint (the oracle's `PUBLIC_BASE_URL`).
pub const DEFAULT_BASE_URL: &str = "https://api.deepseek.com/anthropic";

/// DeepSeek adapter configuration.
#[derive(Clone, Debug)]
pub struct DeepSeekConfig {
    /// Messages API root, or an endpoint whose path ends in `/v1`.
    pub base_url: String,
    /// Bearer API key.
    pub api_key: String,
    /// Default output cap.
    pub max_tokens: u64,
    /// Whether native thinking is enabled.
    pub thinking: bool,
    /// Optional reasoning effort (`low`, `high`, `max`, `off`).
    pub effort: Option<String>,
    /// User agent product token.
    pub product: String,
    /// Optional harness user id header.
    pub user_id: Option<String>,
    /// Request-body extension fields.
    pub extensions: DshExtensions,
}

impl DeepSeekConfig {
    /// Read the headless launch environment.
    pub fn from_env() -> Result<Self, LlmFailure> {
        let base_url =
            std::env::var("DEEPSEEK_BASE_URL").unwrap_or_else(|_| DEFAULT_BASE_URL.to_owned());
        let api_key = std::env::var("DEEPSEEK_API_KEY")
            .map_err(|_| failure("MISSING_CREDENTIAL", "llm-deepseek: no API key for provider route \"deepseek-official\"; store DEEPSEEK_API_KEY through the credentials service (the web Models page writes it), or export DEEPSEEK_API_KEY in the launching environment", None))?;
        Ok(Self {
            base_url,
            api_key,
            max_tokens: 256_000,
            thinking: true,
            effort: None,
            product: "deepseek-harness-rust/0.1.0".to_owned(),
            user_id: None,
            extensions: DshExtensions::default(),
        })
    }

    fn messages_url(&self) -> String {
        let base = self.base_url.trim_end_matches('/');
        if base.ends_with("/v1") {
            format!("{base}/messages")
        } else {
            format!("{base}/v1/messages")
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

/// DeepSeek Messages API adapter.
#[derive(Clone)]
pub struct DeepSeekAdapter {
    config: DeepSeekConfig,
    client: reqwest::Client,
    provider: String,
    /// When set, these headers replace the API-key headers. The DeepSeek
    /// account route authenticates with `x-dsh-auth-token` instead of a key.
    auth_headers: Option<BTreeMap<String, String>>,
}

impl DeepSeekAdapter {
    /// Build an adapter.
    #[must_use]
    pub fn new(config: DeepSeekConfig) -> Self {
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(300))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self {
            config,
            client,
            provider: "deepseek-official".to_owned(),
            auth_headers: None,
        }
    }

    /// Build an adapter that authenticates with explicit request headers
    /// instead of the configured API key (the DeepSeek account route).
    #[must_use]
    pub fn with_auth_headers(
        config: DeepSeekConfig,
        provider: impl Into<String>,
        headers: BTreeMap<String, String>,
    ) -> Self {
        let mut adapter = Self::new(config);
        adapter.provider = provider.into();
        adapter.auth_headers = Some(headers);
        adapter
    }
}

#[derive(Serialize)]
struct WireRequest {
    model: String,
    stream: bool,
    max_tokens: u64,
    messages: Vec<WireMessage>,
    #[serde(skip_serializing_if = "Option::is_none")]
    system: Option<String>,
    thinking: WireThinking,
    #[serde(skip_serializing_if = "Option::is_none")]
    output_config: Option<WireOutputConfig>,
    #[serde(skip_serializing_if = "Option::is_none")]
    temperature: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    stop_sequences: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tools: Option<Vec<WireTool>>,
}

#[derive(Serialize)]
struct WireThinking {
    #[serde(rename = "type")]
    kind: String,
}

#[derive(Serialize)]
struct WireOutputConfig {
    effort: String,
}

#[derive(Serialize)]
struct WireMessage {
    role: String,
    content: Vec<Value>,
}

#[derive(Serialize)]
struct WireTool {
    name: String,
    description: String,
    input_schema: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    defer_loading: Option<bool>,
}

fn text_of(block: &Value) -> Option<&str> {
    block.get("text").and_then(Value::as_str)
}

fn serialize_request(
    options: &GenerateOptions,
    config: &DeepSeekConfig,
) -> Result<WireRequest, LlmFailure> {
    let mut system_parts = Vec::new();
    if let Some(system) = &options.system {
        if !system.is_empty() {
            system_parts.push(system.clone());
        }
    }
    let mut messages: Vec<WireMessage> = Vec::new();
    for message in &options.messages {
        match message {
            RequestMessage::Durable(Message::System(system)) => {
                for block in &system.base.content {
                    if let Some(text) = text_of(block) {
                        if !text.is_empty() {
                            system_parts.push(text.to_owned());
                        }
                    }
                }
            }
            RequestMessage::Durable(Message::Developer(developer)) => {
                for block in &developer.base.content {
                    if let Some(text) = text_of(block) {
                        if !text.is_empty() {
                            system_parts.push(text.to_owned());
                        }
                    }
                }
            }
            RequestMessage::Durable(Message::User(user)) => {
                push_message(&mut messages, "user", user_content(&user.base.content)?);
            }
            RequestMessage::Durable(Message::Assistant(assistant)) => {
                push_message(
                    &mut messages,
                    "assistant",
                    assistant_content(&assistant.base.content)?,
                );
            }
            RequestMessage::Durable(Message::Tool(tool)) => {
                let mut content = Vec::new();
                for block in &tool.base.content {
                    if let Some(text) = text_of(block) {
                        content.push(json!({"type": "text", "text": text}));
                    }
                }
                let mut result = Map::new();
                result.insert("type".to_owned(), Value::String("tool_result".to_owned()));
                result.insert(
                    "tool_use_id".to_owned(),
                    Value::String(tool.tool_call_id.to_string()),
                );
                result.insert("content".to_owned(), Value::Array(content));
                if let Some(is_error) = tool.is_error {
                    result.insert("is_error".to_owned(), Value::Bool(is_error));
                }
                push_message(&mut messages, "user", vec![Value::Object(result)]);
            }
            RequestMessage::UserInput { content } => {
                push_message(&mut messages, "user", user_content(content)?);
            }
        }
    }

    let effort = options
        .reasoning_effort
        .clone()
        .or_else(|| config.effort.clone())
        .unwrap_or_else(|| {
            if config.thinking {
                "high".to_owned()
            } else {
                "off".to_owned()
            }
        });
    if !matches!(effort.as_str(), "off" | "low" | "high" | "max") {
        return Err(failure(
            "UNSUPPORTED_REASONING_EFFORT",
            &format!("DeepSeek Messages does not support reasoning effort {effort}"),
            None,
        ));
    }
    let system = if system_parts.is_empty() {
        None
    } else {
        Some(system_parts.join("\n\n"))
    };
    let tools = if options.tools.is_empty() {
        None
    } else {
        Some(
            options
                .tools
                .iter()
                .map(|tool| WireTool {
                    name: tool.name.clone(),
                    description: tool.description.clone(),
                    input_schema: tool.parameters.clone(),
                    defer_loading: tool.defer_loading,
                })
                .collect(),
        )
    };
    Ok(WireRequest {
        model: options.model.clone(),
        stream: true,
        max_tokens: options.max_tokens.unwrap_or(config.max_tokens),
        messages,
        system,
        thinking: WireThinking {
            kind: if effort == "off" {
                "disabled"
            } else {
                "enabled"
            }
            .to_owned(),
        },
        output_config: if effort == "off" {
            None
        } else {
            Some(WireOutputConfig { effort })
        },
        temperature: options.temperature,
        stop_sequences: if options.stop.is_empty() {
            None
        } else {
            Some(options.stop.clone())
        },
        tools,
    })
}

fn push_message(messages: &mut Vec<WireMessage>, role: &str, content: Vec<Value>) {
    if content.is_empty() {
        return;
    }
    if let Some(last) = messages.last_mut() {
        if last.role == role {
            last.content.extend(content);
            return;
        }
    }
    messages.push(WireMessage {
        role: role.to_owned(),
        content,
    });
}

fn user_content(blocks: &[Value]) -> Result<Vec<Value>, LlmFailure> {
    let mut content = Vec::new();
    for block in blocks {
        match block.get("type").and_then(Value::as_str) {
            Some("text") => {
                if let Some(text) = text_of(block) {
                    if !text.is_empty() {
                        content.push(json!({"type": "text", "text": text}));
                    }
                }
            }
            Some("image") => {
                return Err(failure(
                    "UNSUPPORTED_CONTENT",
                    "DeepSeek Messages image input requires the attachment service",
                    None,
                ));
            }
            Some("file") => {
                return Err(failure(
                    "UNSUPPORTED_CONTENT",
                    "DeepSeek Messages file input requires the attachment service",
                    None,
                ));
            }
            Some(other) => {
                return Err(failure(
                    "UNSUPPORTED_CONTENT",
                    &format!("DeepSeek Messages cannot represent user content {other}"),
                    None,
                ));
            }
            None => {
                return Err(failure(
                    "UNSUPPORTED_CONTENT",
                    "content block without a type",
                    None,
                ));
            }
        }
    }
    Ok(content)
}

fn assistant_content(blocks: &[Value]) -> Result<Vec<Value>, LlmFailure> {
    let mut content = Vec::new();
    for block in blocks {
        match block.get("type").and_then(Value::as_str) {
            Some("text") => {
                if let Some(text) = text_of(block) {
                    if !text.is_empty() {
                        content.push(json!({"type": "text", "text": text}));
                    }
                }
            }
            Some("reasoning") => {
                if let Some(text) = text_of(block) {
                    content.push(json!({"type": "thinking", "thinking": text}));
                }
            }
            Some("tool-call") => {
                let id = block.get("id").and_then(Value::as_str).unwrap_or_default();
                let name = block
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                let raw = block
                    .get("arguments")
                    .and_then(Value::as_str)
                    .unwrap_or("{}");
                let input: Value = serde_json::from_str(raw).unwrap_or_else(|_| json!({}));
                content.push(json!({
                    "type": "tool_use",
                    "id": id,
                    "name": name,
                    "input": input,
                }));
            }
            Some(other) => {
                return Err(failure(
                    "UNSUPPORTED_CONTENT",
                    &format!("DeepSeek Messages cannot represent assistant content {other}"),
                    None,
                ));
            }
            None => {
                return Err(failure(
                    "UNSUPPORTED_CONTENT",
                    "content block without a type",
                    None,
                ));
            }
        }
    }
    Ok(content)
}

#[async_trait::async_trait]
impl LlmAdapter for DeepSeekAdapter {
    fn provider(&self) -> &str {
        &self.provider
    }

    async fn stream(
        &self,
        options: GenerateOptions,
    ) -> Result<BoxStream<Result<StreamChunk, LlmFailure>>, LlmFailure> {
        let body = serialize_request(&options, &self.config)?;
        let mut payload = serde_json::to_value(&body).map_err(|error| {
            failure(
                "REQUEST_EXTENSION",
                &format!("DeepSeek request body cannot serialize: {error}"),
                None,
            )
        })?;
        self.config.extensions.apply(&mut payload)?;
        let mut request = self
            .client
            .post(self.config.messages_url())
            .header("content-type", "application/json")
            .header("user-agent", &self.config.product)
            .json(&payload);
        match &self.auth_headers {
            Some(headers) => {
                for (name, value) in headers {
                    request = request.header(name, value);
                }
            }
            None => {
                request = request
                    .header("authorization", format!("Bearer {}", self.config.api_key))
                    .header("x-api-key", &self.config.api_key);
            }
        }
        if let Some(session) = &options.session_id {
            request = request.header("x-deepseek-harness-session-id", session.to_string());
        }
        if let Some(user_id) = &self.config.user_id {
            request = request.header("x-deepseek-harness-user-id", user_id);
        }
        let response = request.send().await.map_err(|error| {
            let code = if error.is_timeout() {
                "TIMEOUT"
            } else {
                "TRANSPORT"
            };
            failure(code, &error.to_string(), None)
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
            return Err(LlmFailure {
                message: message.to_owned(),
                code: code.to_owned(),
                status: Some(status.as_u16()),
                provider_retry_after_ms: None,
                request_id: None,
                offload_images: None,
            });
        }

        let mut events = Vec::new();
        let mut stream = response.bytes_stream().eventsource();
        while let Some(frame) = stream.next().await {
            let frame = frame.map_err(|error| {
                failure("TRANSPORT", &format!("SSE framing error: {error}"), None)
            })?;
            let value: Value = serde_json::from_str(&frame.data).map_err(|error| {
                failure(
                    "MALFORMED_RESPONSE",
                    &format!("DeepSeek Messages SSE contains invalid JSON: {error}"),
                    None,
                )
            })?;
            events.push(value);
        }
        let chunks = translate(&events, &options.model)?;
        Ok(Box::pin(futures::stream::iter(chunks.into_iter().map(Ok))))
    }
}

#[derive(Clone, Debug)]
enum BlockContent {
    Text(String),
    Reasoning {
        text: String,
        signature: Option<String>,
    },
    ToolCall {
        id: ToolCallId,
        name: String,
        arguments: String,
    },
}

struct BlockState {
    index: u64,
    content: BlockContent,
    closed: bool,
    /// A streamed tool_use block seeds `input` with `{}` before its
    /// `input_json_delta` fragments; the first delta replaces that seed.
    input_delta_seen: bool,
}

fn object(value: &Value) -> Result<&Map<String, Value>, LlmFailure> {
    value.as_object().ok_or_else(|| {
        failure(
            "MALFORMED_RESPONSE",
            "DeepSeek Messages expected a JSON object",
            None,
        )
    })
}

fn required_string(object: &Map<String, Value>, key: &str) -> Result<String, LlmFailure> {
    object
        .get(key)
        .and_then(Value::as_str)
        .map(str::to_owned)
        .ok_or_else(|| {
            failure(
                "MALFORMED_RESPONSE",
                &format!("DeepSeek Messages expected string field {key}"),
                None,
            )
        })
}

fn update_usage(usage: &mut TokenUsage, raw: &Value) {
    let Ok(fields) = object(raw) else {
        return;
    };
    if let Some(value) = fields.get("input_tokens").and_then(Value::as_u64) {
        usage.input_tokens = value;
    }
    if let Some(value) = fields.get("output_tokens").and_then(Value::as_u64) {
        usage.output_tokens = value;
    }
    if let Some(value) = fields
        .get("cache_read_input_tokens")
        .and_then(Value::as_u64)
    {
        usage.cache_read_tokens = Some(value);
    }
    if let Some(value) = fields
        .get("cache_creation_input_tokens")
        .and_then(Value::as_u64)
    {
        usage.cache_write_tokens = Some(value);
    }
}

fn block_json(block: &BlockContent) -> Value {
    match block {
        BlockContent::Text(text) => json!({"type": "text", "text": text}),
        BlockContent::Reasoning { text, .. } => json!({"type": "reasoning", "text": text}),
        BlockContent::ToolCall {
            id,
            name,
            arguments,
        } => {
            json!({"type": "tool-call", "id": id.to_string(), "name": name, "arguments": arguments})
        }
    }
}

/// Translate decoded Messages SSE events into harness chunks.
pub fn translate(events: &[Value], model: &str) -> Result<Vec<StreamChunk>, LlmFailure> {
    let mut chunks = Vec::new();
    let mut blocks: BTreeMap<u64, BlockState> = BTreeMap::new();
    let mut usage = TokenUsage::default();
    let mut started = false;
    let mut stop_reason: Option<String> = None;
    let mut refusal: Option<String> = None;
    let mut replay_blocks = Vec::new();
    for event in events {
        let event = object(event)?;
        let kind = event.get("type").and_then(Value::as_str).unwrap_or("");
        match kind {
            "message_start" => {
                if started {
                    return Err(failure(
                        "MALFORMED_RESPONSE",
                        "DeepSeek Messages duplicate message_start",
                        None,
                    ));
                }
                if let Some(message) = event.get("message") {
                    if let Some(usage_value) = object(message)?.get("usage") {
                        update_usage(&mut usage, usage_value);
                    }
                }
                started = true;
            }
            "content_block_start" => {
                if !started {
                    return Err(failure(
                        "MALFORMED_RESPONSE",
                        "DeepSeek Messages event precedes message_start",
                        None,
                    ));
                }
                let wire_index = event
                    .get("index")
                    .and_then(Value::as_u64)
                    .ok_or_else(|| failure("MALFORMED_RESPONSE", "invalid block index", None))?;
                let native = object(event.get("content_block").unwrap_or(&Value::Null))?;
                let content_type = native.get("type").and_then(Value::as_str).unwrap_or("");
                let index = blocks.len() as u64;
                let content = match content_type {
                    "text" => BlockContent::Text(required_string(native, "text")?),
                    "thinking" => BlockContent::Reasoning {
                        text: required_string(native, "thinking")?,
                        signature: native
                            .get("signature")
                            .and_then(Value::as_str)
                            .map(str::to_owned),
                    },
                    "tool_use" => {
                        let id = required_string(native, "id")?;
                        let name = required_string(native, "name")?;
                        let input = native.get("input").cloned().unwrap_or_else(|| json!({}));
                        let arguments =
                            serde_json::to_string(&input).unwrap_or_else(|_| "{}".to_owned());
                        BlockContent::ToolCall {
                            id: ToolCallId::new(id),
                            name,
                            arguments,
                        }
                    }
                    other => {
                        return Err(failure(
                            "UNSUPPORTED_CONTENT",
                            &format!("DeepSeek Messages does not support response block {other}"),
                            None,
                        ));
                    }
                };
                let block_type = match &content {
                    BlockContent::Text(_) => "text",
                    BlockContent::Reasoning { .. } => "reasoning",
                    BlockContent::ToolCall { .. } => "tool-call",
                };
                chunks.push(StreamChunk::BlockStart {
                    index,
                    block_type: block_type.to_owned(),
                });
                match &content {
                    BlockContent::Text(text) if !text.is_empty() => {
                        chunks.push(StreamChunk::TextDelta {
                            index,
                            text: text.clone(),
                        });
                    }
                    BlockContent::Reasoning { text, .. } if !text.is_empty() => {
                        chunks.push(StreamChunk::ReasoningDelta {
                            index,
                            text: text.clone(),
                        });
                    }
                    BlockContent::ToolCall { id, name, .. } => {
                        chunks.push(StreamChunk::ToolCallDelta {
                            index,
                            id: id.clone(),
                            name: Some(name.clone()),
                            arguments_delta: String::new(),
                        });
                    }
                    _ => {}
                }
                blocks.insert(
                    wire_index,
                    BlockState {
                        index,
                        content,
                        closed: false,
                        input_delta_seen: false,
                    },
                );
            }
            "content_block_delta" => {
                let wire_index = event
                    .get("index")
                    .and_then(Value::as_u64)
                    .ok_or_else(|| failure("MALFORMED_RESPONSE", "invalid block index", None))?;
                let Some(block) = blocks.get_mut(&wire_index) else {
                    return Err(failure(
                        "MALFORMED_RESPONSE",
                        "DeepSeek Messages delta without an open block",
                        None,
                    ));
                };
                if block.closed {
                    return Err(failure(
                        "MALFORMED_RESPONSE",
                        "DeepSeek Messages delta on a closed block",
                        None,
                    ));
                }
                let delta = object(event.get("delta").unwrap_or(&Value::Null))?;
                let delta_type = delta.get("type").and_then(Value::as_str).unwrap_or("");
                match (delta_type, &mut block.input_delta_seen, &mut block.content) {
                    ("text_delta", _, BlockContent::Text(text)) => {
                        let addition = required_string(delta, "text")?;
                        text.push_str(&addition);
                        chunks.push(StreamChunk::TextDelta {
                            index: block.index,
                            text: addition,
                        });
                    }
                    ("thinking_delta", _, BlockContent::Reasoning { text, .. }) => {
                        let addition = required_string(delta, "thinking")?;
                        text.push_str(&addition);
                        chunks.push(StreamChunk::ReasoningDelta {
                            index: block.index,
                            text: addition,
                        });
                    }
                    ("signature_delta", _, BlockContent::Reasoning { signature, .. }) => {
                        let addition = required_string(delta, "signature")?;
                        let signature = signature.get_or_insert_with(String::new);
                        signature.push_str(&addition);
                    }
                    (
                        "input_json_delta",
                        input_delta_seen,
                        BlockContent::ToolCall { id, arguments, .. },
                    ) => {
                        let addition = required_string(delta, "partial_json")?;
                        if !*input_delta_seen {
                            arguments.clear();
                            *input_delta_seen = true;
                        }
                        arguments.push_str(&addition);
                        chunks.push(StreamChunk::ToolCallDelta {
                            index: block.index,
                            id: id.clone(),
                            name: None,
                            arguments_delta: addition,
                        });
                    }
                    _ => {
                        return Err(failure(
                            "MALFORMED_RESPONSE",
                            "DeepSeek Messages unsupported delta",
                            None,
                        ));
                    }
                }
            }
            "content_block_stop" => {
                let wire_index = event
                    .get("index")
                    .and_then(Value::as_u64)
                    .ok_or_else(|| failure("MALFORMED_RESPONSE", "invalid block index", None))?;
                let Some(block) = blocks.get_mut(&wire_index) else {
                    return Err(failure(
                        "MALFORMED_RESPONSE",
                        "DeepSeek Messages stop without an open block",
                        None,
                    ));
                };
                if block.closed {
                    return Err(failure(
                        "MALFORMED_RESPONSE",
                        "DeepSeek Messages repeated block stop",
                        None,
                    ));
                }
                block.closed = true;
                chunks.push(StreamChunk::BlockEnd {
                    index: block.index,
                    block: block_json(&block.content),
                });
            }
            "message_delta" => {
                let delta = object(event.get("delta").unwrap_or(&Value::Null))?;
                if let Some(reason) = delta.get("stop_reason").and_then(Value::as_str) {
                    if reason == "refusal" {
                        refusal = delta
                            .get("stop_details")
                            .and_then(|details| details.get("explanation"))
                            .and_then(Value::as_str)
                            .map(str::to_owned);
                    } else {
                        stop_reason = Some(reason.to_owned());
                    }
                }
                if let Some(usage_value) = event.get("usage") {
                    update_usage(&mut usage, usage_value);
                }
            }
            "message_stop" => {
                usage.total_tokens = Some(
                    usage.input_tokens
                        + usage.output_tokens
                        + usage.cache_read_tokens.unwrap_or(0)
                        + usage.cache_write_tokens.unwrap_or(0),
                );
                chunks.push(StreamChunk::Usage { usage });
                if let Some(reason) = refusal {
                    return Err(failure(
                        "CONTENT_REFUSED",
                        &format!("DeepSeek refused to answer: {reason}"),
                        None,
                    ));
                }
                if blocks.values().any(|block| !block.closed) {
                    return Err(failure(
                        "MALFORMED_RESPONSE",
                        "DeepSeek Messages message_stop with unsettled blocks",
                        None,
                    ));
                }
                let reason = match stop_reason.as_deref() {
                    Some("end_turn" | "stop_sequence") => FinishReason::Stop,
                    Some("tool_use") => FinishReason::ToolCalls,
                    Some("max_tokens") => FinishReason::MaxTokens,
                    Some(other) => {
                        return Err(failure(
                            "MALFORMED_RESPONSE",
                            &format!("DeepSeek Messages unsupported stop reason {other}"),
                            None,
                        ));
                    }
                    None => {
                        return Err(failure(
                            "MALFORMED_RESPONSE",
                            "DeepSeek Messages message_stop without a stop reason",
                            None,
                        ));
                    }
                };
                if blocks.is_empty() && matches!(reason, FinishReason::Stop) {
                    return Err(failure(
                        "EMPTY_RESPONSE",
                        "DeepSeek Messages returned no content",
                        None,
                    ));
                }
                for block in blocks.values() {
                    replay_blocks.push(match &block.content {
                        BlockContent::Text(_) => json!({"type": "text"}),
                        BlockContent::Reasoning { signature, .. } => {
                            if let Some(signature) = signature {
                                json!({"type": "reasoning", "signature": signature})
                            } else {
                                json!({"type": "reasoning"})
                            }
                        }
                        BlockContent::ToolCall { .. } => json!({"type": "tool-call"}),
                    });
                }
                chunks.push(StreamChunk::Finish {
                    reason,
                    replay_state: Some(json!({
                        "response": {"kind": "deepseek-messages", "version": 1, "model": model},
                        "blocks": replay_blocks,
                    })),
                });
                return Ok(chunks);
            }
            "error" => {
                let error = object(event.get("error").unwrap_or(&Value::Null))?;
                return Err(failure("SERVER", &required_string(error, "message")?, None));
            }
            _ => {}
        }
    }
    Err(failure(
        "STREAM_CLOSED",
        "DeepSeek Messages stream ended before message_stop",
        None,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use dsh_types::MessageId;

    #[test]
    fn merges_a_subagent_settlement_notice_with_the_following_tool_result() {
        // A background subagent can settle between an assistant tool_use and
        // the tool/result (for example around `wait_agent`). The provider
        // requires the result in the user message immediately after the
        // assistant; consecutive user messages must therefore merge.
        let mut messages = Vec::new();
        push_message(
            &mut messages,
            "assistant",
            vec![json!({
                "type": "tool_use",
                "id": "call_wait",
                "name": "wait_agent",
                "input": {},
            })],
        );
        push_message(
            &mut messages,
            "user",
            vec![json!({"type": "text", "text": "Background subagent finished."})],
        );
        push_message(
            &mut messages,
            "user",
            vec![json!({
                "type": "tool_result",
                "tool_use_id": "call_wait",
                "content": [{"type": "text", "text": "{\"timedOut\":false}"}],
            })],
        );
        assert_eq!(messages.len(), 2);
        assert_eq!(messages[0].role, "assistant");
        assert_eq!(messages[1].role, "user");
        assert_eq!(messages[1].content.len(), 2);
        assert_eq!(messages[1].content[0]["type"], "text");
        assert_eq!(messages[1].content[1]["type"], "tool_result");
        assert_eq!(messages[1].content[1]["tool_use_id"], "call_wait");
    }

    #[test]
    fn serializes_messages_request() {
        let config = DeepSeekConfig {
            base_url: "http://127.0.0.1:8000/v1".to_owned(),
            api_key: "key".to_owned(),
            max_tokens: 100,
            thinking: false,
            effort: None,
            product: "test/1".to_owned(),
            user_id: None,
            extensions: DshExtensions::default(),
        };
        let message = Message::User(dsh_types::UserMessage {
            base: dsh_types::MessageBase {
                id: MessageId::new("m1"),
                content: vec![json!({"type": "text", "text": "hi"})],
                source: json!({"kind": "user"}),
            },
        });
        let options = GenerateOptions::new(
            "deepseek-official",
            "deepseek-v4-flash",
            vec![RequestMessage::Durable(message)],
        );
        let body = serialize_request(&options, &config).expect("serializes");
        let value = serde_json::to_value(&body).expect("json");
        assert_eq!(value["model"], "deepseek-v4-flash");
        assert_eq!(value["stream"], true);
        assert_eq!(value["thinking"]["type"], "disabled");
        assert_eq!(value["messages"][0]["role"], "user");
        assert_eq!(value["messages"][0]["content"][0]["text"], "hi");
    }

    #[test]
    fn translates_text_stream() {
        let events = vec![
            json!({"type": "message_start", "message": {"usage": {"input_tokens": 3}}}),
            json!({"type": "content_block_start", "index": 0, "content_block": {"type": "text", "text": ""}}),
            json!({"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": "hello"}}),
            json!({"type": "content_block_stop", "index": 0}),
            json!({"type": "message_delta", "delta": {"stop_reason": "end_turn"}, "usage": {"output_tokens": 2}}),
            json!({"type": "message_stop"}),
        ];
        let chunks = translate(&events, "deepseek-v4-flash").expect("translates");
        assert!(matches!(
            chunks[0],
            StreamChunk::BlockStart { index: 0, .. }
        ));
        assert!(matches!(&chunks[1], StreamChunk::TextDelta { text, .. } if text == "hello"));
        assert!(matches!(chunks[2], StreamChunk::BlockEnd { .. }));
        assert!(matches!(&chunks[3], StreamChunk::Usage { usage } if usage.output_tokens == 2));
        assert!(matches!(
            &chunks[4],
            StreamChunk::Finish {
                reason: FinishReason::Stop,
                ..
            }
        ));
    }

    #[test]
    fn translates_tool_call_stream() {
        let events = vec![
            json!({"type": "message_start", "message": {"usage": {"input_tokens": 1}}}),
            json!({"type": "content_block_start", "index": 0, "content_block": {"type": "tool_use", "id": "call_1", "name": "bash", "input": {}}}),
            json!({"type": "content_block_delta", "index": 0, "delta": {"type": "input_json_delta", "partial_json": "{\"command\":\"echo hi\"}"}}),
            json!({"type": "content_block_stop", "index": 0}),
            json!({"type": "message_delta", "delta": {"stop_reason": "tool_use"}, "usage": {"output_tokens": 4}}),
            json!({"type": "message_stop"}),
        ];
        let chunks = translate(&events, "deepseek-v4-flash").expect("translates");
        assert!(chunks.iter().any(|chunk| matches!(chunk, StreamChunk::ToolCallDelta { name: Some(name), .. } if name == "bash")));
        let block = chunks
            .iter()
            .find_map(|chunk| match chunk {
                StreamChunk::BlockEnd { block, .. } => Some(block),
                _ => None,
            })
            .expect("block end");
        let arguments = block["arguments"].as_str().expect("arguments string");
        assert_eq!(
            serde_json::from_str::<Value>(arguments).expect("valid arguments"),
            json!({ "command": "echo hi" })
        );
        assert!(matches!(
            chunks.last(),
            Some(StreamChunk::Finish {
                reason: FinishReason::ToolCalls,
                ..
            })
        ));
    }
}

#[cfg(test)]
mod http_tests {
    use super::*;
    use dsh_types::MessageId;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[tokio::test]
    async fn account_auth_sends_the_grant_header_without_a_bearer_key() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let address = listener.local_addr().expect("addr");
        let captured = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
        let captured_for_server = captured.clone();
        tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.expect("accept");
            let mut buffer = [0u8; 8192];
            let read = socket.read(&mut buffer).await.unwrap_or_default();
            *captured_for_server.lock().unwrap() =
                String::from_utf8_lossy(&buffer[..read]).into_owned();
            let body = "event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n";
            let response = format!(
                "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncontent-length: {}\r\n\r\n{}",
                body.len(),
                body
            );
            socket.write_all(response.as_bytes()).await.expect("write");
            socket.shutdown().await.expect("shutdown");
        });

        let mut headers = BTreeMap::new();
        headers.insert("x-dsh-auth-token".to_owned(), "account-token".to_owned());
        let adapter = DeepSeekAdapter::with_auth_headers(
            DeepSeekConfig {
                base_url: format!("http://{address}/v1"),
                api_key: String::new(),
                max_tokens: 10,
                thinking: false,
                effort: None,
                product: "test/1".to_owned(),
                user_id: None,
                extensions: DshExtensions::default(),
            },
            "deepseek-account",
            headers,
        );
        let message = Message::User(dsh_types::UserMessage {
            base: dsh_types::MessageBase {
                id: MessageId::new("m1"),
                content: vec![json!({"type": "text", "text": "hi"})],
                source: json!({"kind": "user"}),
            },
        });
        let stream = adapter
            .stream(GenerateOptions::new(
                "deepseek-account",
                "deepseek-v4-flash",
                vec![RequestMessage::Durable(message)],
            ))
            .await;
        let request = captured.lock().unwrap().to_lowercase();
        assert!(
            request.contains("x-dsh-auth-token: account-token"),
            "{request}"
        );
        assert!(!request.contains("authorization:"), "{request}");
        assert!(!request.contains("x-api-key:"), "{request}");
        drop(stream);
    }

    #[tokio::test]
    async fn streams_from_local_sse_server() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let address = listener.local_addr().expect("addr");
        tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.expect("accept");
            let mut buffer = [0u8; 8192];
            let _ = socket.read(&mut buffer).await;
            let body = concat!(
                "event: message_start\n",
                "data: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":2}}}\n\n",
                "event: content_block_start\n",
                "data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n",
                "event: content_block_delta\n",
                "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"hello\"}}\n\n",
                "event: content_block_stop\n",
                "data: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
                "event: message_delta\n",
                "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":1}}\n\n",
                "event: message_stop\n",
                "data: {\"type\":\"message_stop\"}\n\n"
            );
            let response = format!(
                "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncontent-length: {}\r\n\r\n{}",
                body.len(),
                body
            );
            socket.write_all(response.as_bytes()).await.expect("write");
            socket.shutdown().await.expect("shutdown");
        });

        let adapter = DeepSeekAdapter::new(DeepSeekConfig {
            base_url: format!("http://{address}/v1"),
            api_key: "key".to_owned(),
            max_tokens: 10,
            thinking: false,
            effort: None,
            product: "test/1".to_owned(),
            user_id: None,
            extensions: DshExtensions::default(),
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
                "deepseek-official",
                "deepseek-v4-flash",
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
