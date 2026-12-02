//! The model-driven summarization call, its pinned prompt text, and the
//! durable checkpoint framing.

use crate::error::CompactionError;
use dsh_llm::{AssistantStreamAccumulator, GenerateOptions, LlmAdapter, RequestMessage};
use dsh_types::{FinishReason, LlmFailure, Message, SessionId, TokenUsage, ToolSchema};
use futures::StreamExt;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

/// Tags wrapping the structured summary inside the landed checkpoint node.
pub const SUMMARY_OPEN_TAG: &str = "<compacted-summary>";

/// Closing tag of the durable checkpoint framing.
pub const SUMMARY_CLOSE_TAG: &str = "</compacted-summary>";

/// The summarization directive, delivered as the final user message after the
/// replayed conversation rather than as a distinct summarizer system prompt.
pub const COMPACTION_INSTRUCTION: &str = r#"You are now acting as a compaction engine for this AI coding assistant. Condense the conversation ABOVE into a structured checkpoint that lets another model resume the work with no loss of essential context.

Output EXACTLY the Markdown structure below: keep every section, in order. Use terse bullets, not prose paragraphs. Write "(none)" for an empty section — never drop a section.

## Primary Request and Intent
- [the user's original and evolving goals; quote verbatim where the exact wording matters]

## Key Technical Concepts
- [technologies, frameworks, patterns, and conventions in play]

## Files and Code
- [exact path: why it matters, key changes or snippets]

## Errors and Fixes
- [error: how it was resolved, plus any related user feedback]

## Pending Jobs
- [explicitly requested work not yet completed]

## Current Work
- [precisely what was in progress at this checkpoint]

## Next Step
- [the single next action, directly in line with the most recent request, or "(none)"]

## Critical Context
- [decisions and their rationale, constraints, user preferences, open questions, data needed to continue]

Rules:
- Write concise English engineering prose. Preserve exact file paths, commands, error strings, identifiers, numeric values, function signatures, and syntax fragments.
- Capture user feedback and explicit instructions faithfully, especially corrections.
- Do NOT mention this summarization request or that the context was compacted.
- Output only the checkpoint text: do not call any tool or take any other action.
- If the conversation already contains a <compacted-summary> block, it is a PRIOR checkpoint. Do not copy it forward verbatim: preserve still-true facts, drop stale ones, and merge newer information into a single consolidated summary under the same structure."#;

/// Framing that makes the replacement user message established context.
pub const CHECKPOINT_PREAMBLE: &str = "This is an automatically generated checkpoint condensing an earlier span of the conversation to free up context. Treat the captured context as established background and build on it without restating it. Continue the task directly from the messages that follow, without acknowledging this checkpoint.";

/// The replayed conversation surface the summarizer condenses.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SummarizationInput {
    /// The conversation's tool schemas, reused for prefix-cache alignment.
    pub tools: Option<Vec<ToolSchema>>,
    /// The derived system head, when present, followed by the shadowed region.
    pub messages: Vec<Message>,
}

/// Exact provider/model pair that receives one summarization request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SummaryRoute {
    /// Registered provider route.
    pub provider: String,
    /// Routed model id.
    pub model: String,
}

/// Resolved summary-call settings.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SummaryConfig {
    /// Configured summary provider (`''` inherits the conversation route).
    pub summarization_provider: String,
    /// Configured summary model (`''` inherits the conversation route).
    pub summarization_model: String,
    /// Provider generation cap.
    pub max_tokens: u64,
}

/// Safe summary content plus the exact auxiliary call envelope recorded with it.
#[derive(Clone, Debug, PartialEq)]
pub struct SummaryResult {
    /// Text-only summary blocks.
    pub summary: Vec<Value>,
    /// Complete provider output before the text-only projection.
    pub raw_output: Vec<Value>,
    /// Whether the result identifies exactly one call through the LLM seam.
    pub llm_stream_call: bool,
    /// Provider that wrote the summary.
    pub provider: String,
    /// Model that wrote the summary.
    pub model: String,
    /// Generation cap the summarize call sent.
    pub max_tokens: Option<u64>,
    /// Provider-reported usage for the summarization request.
    pub usage: Option<TokenUsage>,
}

/// Wrap raw summary blocks in the durable checkpoint framing.
#[must_use]
pub fn frame_summary(summary: &[Value]) -> Vec<Value> {
    let mut content = vec![json!({
        "type": "text",
        "text": format!("{CHECKPOINT_PREAMBLE}\n\n{SUMMARY_OPEN_TAG}"),
    })];
    content.extend(summary.iter().cloned());
    content.push(json!({"type": "text", "text": SUMMARY_CLOSE_TAG}));
    content
}

/// Run the default cache-reusing summarization call.
///
/// The conversation prefix is replayed verbatim and the compaction instruction
/// is appended as the final user message, so the auxiliary call is a genuine
/// prefix of the last routed request and the provider's warm cache is reused.
pub async fn summarize_with_llm(
    adapter: &dyn LlmAdapter,
    config: &SummaryConfig,
    input: &SummarizationInput,
    conversation: Option<&SummaryRoute>,
    session_id: SessionId,
    signal: Option<&CancellationToken>,
) -> Result<SummaryResult, CompactionError> {
    let configured = if config.summarization_provider.is_empty() {
        None
    } else {
        Some(SummaryRoute {
            provider: config.summarization_provider.clone(),
            model: config.summarization_model.clone(),
        })
    };
    let Some(target) = configured.or_else(|| conversation.cloned()) else {
        return Err(CompactionError::summary(
            "no provider/model available for summarization: set both BasicCompactionConfig \
             summarization fields, route one request, or set both AgentOptions fields",
        ));
    };

    let mut messages: Vec<RequestMessage> = input
        .messages
        .iter()
        .cloned()
        .map(RequestMessage::Durable)
        .collect();
    messages.push(RequestMessage::UserInput {
        content: vec![json!({"type": "text", "text": COMPACTION_INSTRUCTION})],
    });
    let mut options = GenerateOptions::new(target.provider.clone(), target.model.clone(), messages);
    options.tools = input.tools.clone().unwrap_or_default();
    options.max_tokens = Some(config.max_tokens);
    options.session_id = Some(session_id);
    options.purpose = Some("compaction".to_owned());
    options.signal = signal.cloned();

    let mut stream = adapter
        .stream(options)
        .await
        .map_err(compaction_error_from_failure)?;
    let mut assembler = AssistantStreamAccumulator::default();
    while let Some(chunk) = stream.next().await {
        match chunk {
            Ok(chunk) => assembler.push(&chunk),
            Err(failure) => return Err(compaction_error_from_failure(failure)),
        }
    }
    if let Some(reason) = assembler.finish().cloned() {
        match reason {
            FinishReason::Error { failure } | FinishReason::Aborted { failure } => {
                return Err(compaction_error_from_failure(failure));
            }
            FinishReason::MaxTokens => {
                return Err(CompactionError::max_tokens(
                    "summarization truncated at the token cap (incomplete checkpoint)",
                ));
            }
            FinishReason::Stop | FinishReason::ToolCalls => {}
        }
    }

    let raw_output = assembler.content();
    let summary = summary_text(&raw_output)?;
    Ok(SummaryResult {
        summary,
        raw_output,
        llm_stream_call: true,
        provider: target.provider,
        model: target.model,
        max_tokens: Some(config.max_tokens),
        usage: assembler.usage(),
    })
}

fn summary_text(blocks: &[Value]) -> Result<Vec<Value>, CompactionError> {
    if blocks
        .iter()
        .any(|block| block.get("type").and_then(Value::as_str) == Some("image"))
    {
        return Err(CompactionError::unsupported_content(
            "compaction summary cannot contain image output",
        ));
    }
    let summary: Vec<Value> = blocks
        .iter()
        .filter(|block| block.get("type").and_then(Value::as_str) == Some("text"))
        .cloned()
        .collect();
    if !summary.iter().any(|block| {
        block
            .get("text")
            .and_then(Value::as_str)
            .is_some_and(|text| !text.trim().is_empty())
    }) {
        return Err(CompactionError::summary(
            "summarization produced no text summary content",
        ));
    }
    Ok(summary)
}

fn compaction_error_from_failure(failure: LlmFailure) -> CompactionError {
    let error = CompactionError::llm(failure.code.clone(), failure.message.clone());
    match failure.offload_images {
        Some(count) => error.with_offload_images(count),
        None => error,
    }
}
