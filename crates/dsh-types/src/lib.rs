//! Shared domain types for the DeepSeek Harness Rust port.
//!
//! The wire and session formats are extensible, so this crate models the known
//! vocabulary precisely and keeps raw [`serde_json::Value`] escapes where a
//! payload belongs to a plugin. Persistence code lives in `dsh-session`.

#![forbid(unsafe_code)]

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::fmt;

/// Oldest session log generation the reader must accept.
pub const OLDEST_SESSION_FORMAT_VERSION: u32 = 0;

/// Generation written by the current writer.
pub const SESSION_FORMAT_VERSION: u32 = 4;

macro_rules! string_id {
    ($name:ident, $brand:literal, $doc:literal) => {
        #[doc = $doc]
        #[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
        #[serde(transparent)]
        pub struct $name(String);

        impl $name {
            /// Admit one opaque string value.
            #[must_use]
            pub fn new(value: impl Into<String>) -> Self {
                Self(value.into())
            }

            /// Borrow the underlying string.
            #[must_use]
            pub fn as_str(&self) -> &str {
                &self.0
            }

            /// Consume the identifier and return its string.
            #[must_use]
            pub fn into_string(self) -> String {
                self.0
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str(&self.0)
            }
        }

        impl From<String> for $name {
            fn from(value: String) -> Self {
                Self(value)
            }
        }

        impl From<&str> for $name {
            fn from(value: &str) -> Self {
                Self(value.to_owned())
            }
        }

        impl AsRef<str> for $name {
            fn as_ref(&self) -> &str {
                &self.0
            }
        }
    };
}

string_id!(
    SessionId,
    "SessionId",
    "Identifies one session in the store."
);
string_id!(
    MessageId,
    "MessageId",
    "Stable identity of one conversation message."
);
string_id!(
    ToolCallId,
    "ToolCallId",
    "Correlates a model tool call with its result."
);
string_id!(
    ProviderRequestId,
    "ProviderRequestId",
    "Provider-issued request identity for diagnostics."
);
string_id!(
    ReasoningEffortId,
    "ReasoningEffortId",
    "Adapter-owned reasoning-effort identifier."
);

/// Sequence number of one existing event in a session log.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct SessionSeq(u64);

impl SessionSeq {
    /// Admit a non-negative event position.
    #[must_use]
    pub const fn new(value: u64) -> Self {
        Self(value)
    }

    /// Return the raw position.
    #[must_use]
    pub const fn get(self) -> u64 {
        self.0
    }

    /// Advance to the next position.
    #[must_use]
    pub const fn next(self) -> Self {
        Self(self.0 + 1)
    }
}

impl fmt::Display for SessionSeq {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(formatter)
    }
}

/// A session log gap, prefix length, or read offset.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct SessionLogOffset(u64);

impl SessionLogOffset {
    /// Admit a non-negative offset.
    #[must_use]
    pub const fn new(value: u64) -> Self {
        Self(value)
    }

    /// Return the raw offset.
    #[must_use]
    pub const fn get(self) -> u64 {
        self.0
    }
}

/// Plain text visible to the end user.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TextBlock {
    /// The text itself.
    pub text: String,
}

/// Reasoning content, distinct from visible text.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReasoningBlock {
    /// The reasoning text.
    pub text: String,
}

/// A durable raster image reference.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImageBlock {
    /// Attachment-service owned reference. Kept raw because the attachment
    /// vocabulary is owned by another plugin.
    pub attachment: Value,
    /// Set when the route received a placeholder instead of bytes.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub offloaded: Option<bool>,
}

/// A durable verbatim file reference.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FileBlock {
    /// Attachment-service owned reference.
    pub attachment: Value,
}

/// A tool invocation requested by the model.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolCallBlock {
    /// Provider-issued call id.
    pub id: ToolCallId,
    /// Tool name.
    pub name: String,
    /// Raw JSON string exactly as produced by the model.
    pub arguments: String,
}

/// Activates a tool definition from a developer event's request header.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolAdditionBlock {
    /// Name of exactly one tool in the referenced header.
    pub tool_name: String,
}

/// Records the dynamic removal of a tool by session-local name.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolRemovalBlock {
    /// Tool name to remove.
    pub tool_name: String,
}

/// Known content blocks. Unknown plugin blocks are preserved by session code as
/// raw JSON rather than rejected here.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum ContentBlock {
    /// Visible text.
    Text(TextBlock),
    /// Reasoning text.
    Reasoning(ReasoningBlock),
    /// Durable image reference.
    Image(ImageBlock),
    /// Durable file reference.
    File(FileBlock),
    /// Model tool call.
    ToolCall(ToolCallBlock),
    /// Developer tool activation.
    ToolAddition(ToolAdditionBlock),
    /// Developer tool removal.
    ToolRemoval(ToolRemovalBlock),
}

/// Join only text blocks in content order.
#[must_use]
pub fn extract_text_content(content: &[ContentBlock], separator: &str, trim: bool) -> String {
    let mut parts = Vec::new();
    for block in content {
        if let ContentBlock::Text(text) = block {
            let value = if trim {
                text.text.trim()
            } else {
                text.text.as_str()
            };
            if !trim || !value.is_empty() {
                parts.push(value.to_owned());
            }
        }
    }
    parts.join(separator)
}

/// Where a message or injected content came from. Plugin-owned source fields are
/// preserved as raw JSON so the session reader is lossless.
pub type MessageSource = Value;

/// Shared fields of every conversation message.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MessageBase {
    /// Stable identity preserved across representation boundaries.
    pub id: MessageId,
    /// Exact model-facing blocks.
    pub content: Vec<Value>,
    /// Producer-supplied source.
    pub source: MessageSource,
}

/// A system-role message produced by the system-prompt plugin.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SystemMessage {
    /// Shared message fields.
    #[serde(flatten)]
    pub base: MessageBase,
}

/// Incremental developer instructions.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeveloperMessage {
    /// Shared message fields.
    #[serde(flatten)]
    pub base: MessageBase,
}

/// A user-role message.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UserMessage {
    /// Shared message fields.
    #[serde(flatten)]
    pub base: MessageBase,
}

/// A model-produced assistant message.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AssistantMessage {
    /// Shared message fields.
    #[serde(flatten)]
    pub base: MessageBase,
}

/// A tool-role message carrying one tool result.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolResultMessage {
    /// Shared message fields.
    #[serde(flatten)]
    pub base: MessageBase,
    /// Provider-issued id of the call this message answers.
    pub tool_call_id: ToolCallId,
    /// Whether the invocation failed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_error: Option<bool>,
}

/// Any persisted conversation message, discriminated by `role`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "role", rename_all = "lowercase")]
pub enum Message {
    /// System prompt.
    System(SystemMessage),
    /// Developer instructions.
    Developer(DeveloperMessage),
    /// User input.
    User(UserMessage),
    /// Model output.
    Assistant(AssistantMessage),
    /// Tool result.
    Tool(ToolResultMessage),
}

impl Message {
    /// Stable message identity.
    #[must_use]
    pub fn id(&self) -> &MessageId {
        match self {
            Self::System(message) => &message.base.id,
            Self::Developer(message) => &message.base.id,
            Self::User(message) => &message.base.id,
            Self::Assistant(message) => &message.base.id,
            Self::Tool(message) => &message.base.id,
        }
    }

    /// Model-facing content blocks.
    #[must_use]
    pub fn content(&self) -> &[Value] {
        match self {
            Self::System(message) => &message.base.content,
            Self::Developer(message) => &message.base.content,
            Self::User(message) => &message.base.content,
            Self::Assistant(message) => &message.base.content,
            Self::Tool(message) => &message.base.content,
        }
    }
}

/// Serializable provider or transport failure facts.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, thiserror::Error)]
#[error("{message}")]
#[serde(rename_all = "camelCase")]
pub struct LlmFailure {
    /// Human-readable failure.
    pub message: String,
    /// Stable provider-neutral routing code.
    pub code: String,
    /// HTTP status, when available.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<u16>,
    /// Provider-requested retry delay.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider_retry_after_ms: Option<u64>,
    /// Opaque provider request id.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub request_id: Option<ProviderRequestId>,
    /// Images still needing offload for this request to fit.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub offload_images: Option<u64>,
}

/// Token accounting for one model call. Counts are disjoint.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TokenUsage {
    /// Uncached input tokens.
    pub input_tokens: u64,
    /// Output tokens.
    pub output_tokens: u64,
    /// Exact full-call total, when available.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total_tokens: Option<u64>,
    /// Cache-read input tokens.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cache_read_tokens: Option<u64>,
    /// Cache-write input tokens.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cache_write_tokens: Option<u64>,
    /// Reasoning tokens included in output.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reasoning_tokens: Option<u64>,
}

/// Why a model response stopped.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum FinishReason {
    /// Natural stop.
    Stop,
    /// Model requested tool calls.
    ToolCalls,
    /// Output token ceiling reached.
    MaxTokens,
    /// Cancelled.
    Aborted {
        /// Failure details.
        failure: LlmFailure,
    },
    /// Failed.
    Error {
        /// Failure details.
        failure: LlmFailure,
    },
}

/// One tool declaration sent to a model.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolSchema {
    /// Defer loading the definition into model context.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub defer_loading: Option<bool>,
    /// Tool name.
    pub name: String,
    /// Tool description.
    pub description: String,
    /// JSON Schema object for arguments.
    pub parameters: Value,
}

/// A harness error with a stable machine-readable code.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, thiserror::Error)]
#[error("{code}: {message}")]
pub struct HarnessError {
    /// Stable routing code.
    pub code: String,
    /// Human-readable message.
    pub message: String,
    /// Optional raw user-facing reason.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// Optional structured detail.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
}

impl HarnessError {
    /// Build an error with no extra detail.
    #[must_use]
    pub fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
            reason: None,
            data: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_format_range_is_contiguous() {
        let oldest = std::hint::black_box(OLDEST_SESSION_FORMAT_VERSION);
        let current = std::hint::black_box(SESSION_FORMAT_VERSION);
        assert_eq!(oldest, 0);
        assert_eq!(current, 4);
        assert!(oldest < current);
    }

    #[test]
    fn token_usage_round_trips_disjoint_counts() {
        let usage = TokenUsage {
            input_tokens: 3,
            output_tokens: 16,
            total_tokens: Some(19),
            cache_read_tokens: Some(0),
            cache_write_tokens: None,
            reasoning_tokens: Some(4),
        };
        let json = serde_json::to_string(&usage).expect("usage serializes");
        assert_eq!(
            json,
            r#"{"inputTokens":3,"outputTokens":16,"totalTokens":19,"cacheReadTokens":0,"reasoningTokens":4}"#
        );
        let back: TokenUsage = serde_json::from_str(&json).expect("usage deserializes");
        assert_eq!(back, usage);
    }
}
