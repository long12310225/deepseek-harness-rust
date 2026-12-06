//! Token-budgeted tool content with recoverable text and image addresses.
//!
//! The policy replaces an oversized text result with a retained preview, a gap,
//! and a notice naming the complete result's locator. Every failure keeps the
//! original content and reports the reason for the caller to log.

use crate::notice::{Omitted, format_spill_notice};
use crate::retention::{GAP_TEXT, retain_content};
use std::sync::Arc;

use crate::types::{SaveTextSpill, SpillError, SpillOwner, SpillRef, SpillSource, SpillStore};
use dsh_tools::{
    AsyncPostToolPolicy, PostDecision, PtcDispatchPolicy, ToolCall, ToolContext, ToolOutput,
};
use dsh_types::{SessionId, ToolCallId};
use serde_json::{Value, json};

/// Fixed text density used by the shared token heuristic.
const CHARS_PER_TOKEN: u64 = 4;

/// Per-block structural framing overhead.
const BLOCK_OVERHEAD: u64 = 4;

/// Largest representable safe integer, matching `Number.isSafeInteger`.
const MAX_SAFE_INTEGER: u64 = 9_007_199_254_740_991;

/// Optional result-retention budget.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SpillPolicyConfig {
    /// Maximum estimated tokens in a retained result; omitted disables retention.
    pub max_inline_tokens: Option<u64>,
}

impl SpillPolicyConfig {
    /// Validate the configured budget.
    pub fn resolve(&self) -> Result<Option<u64>, SpillError> {
        match self.max_inline_tokens {
            None => Ok(None),
            Some(cap) if cap <= MAX_SAFE_INTEGER => Ok(Some(cap)),
            Some(cap) => Err(SpillError::new(format!(
                "spill-policy: maxInlineTokens must be a non-negative integer (got {cap})"
            ))),
        }
    }
}

/// Outcome of one bounded tool result.
#[derive(Clone, Debug, PartialEq)]
pub struct BoundContent {
    /// Replacement content, or `None` to keep the original.
    pub content: Option<Vec<Value>>,
    /// Best-effort degradation warning, when the original content was kept.
    pub warning: Option<String>,
}

impl BoundContent {
    /// Keep the original content and report why.
    #[must_use]
    pub fn keep(reason: &str) -> Self {
        Self {
            content: None,
            warning: Some(format!(
                "spill-policy: Error: {reason}; keeping the inline content"
            )),
        }
    }

    /// Whether the content was replaced.
    #[must_use]
    pub fn replaced(&self) -> bool {
        self.content.is_some()
    }
}

/// Token-budgeted tool-result policy over one optional spill backend.
pub struct SpillPolicy<'a> {
    max_inline_tokens: Option<u64>,
    store: Option<&'a dyn SpillStore>,
}

impl<'a> SpillPolicy<'a> {
    /// Build one policy; an omitted `max_inline_tokens` disables retention.
    pub fn new(
        config: SpillPolicyConfig,
        store: Option<&'a dyn SpillStore>,
    ) -> Result<Self, SpillError> {
        Ok(Self {
            max_inline_tokens: config.resolve()?,
            store,
        })
    }

    /// Whether the policy has a token cap (an omitted cap is a true no-op).
    #[must_use]
    pub fn enabled(&self) -> bool {
        self.max_inline_tokens.is_some()
    }

    /// Recoverably bound one display copy of a tool result.
    ///
    /// A `read` result must be skipped by the caller to avoid a
    /// read → spill → read loop; value replacements are the registry's.
    pub async fn bound_tool_result(
        &self,
        session_id: Option<&str>,
        tool_name: &str,
        call_id: &ToolCallId,
        label: &str,
        content: &[Value],
    ) -> BoundContent {
        let Some(max_inline_tokens) = self.max_inline_tokens else {
            return BoundContent {
                content: None,
                warning: None,
            };
        };
        if !content
            .iter()
            .all(|block| matches!(block_type(block), Some("text" | "image")))
        {
            return BoundContent {
                content: None,
                warning: None,
            };
        }
        let image_count = content
            .iter()
            .filter(|block| block_type(block) == Some("image"))
            .count() as u64;
        let total_tokens: u64 = match content
            .iter()
            .try_fold(0u64, |total, block| price(block).map(|cost| total + cost))
        {
            Ok(total) => total,
            Err(error) => return BoundContent::keep(&error.message),
        };
        if total_tokens <= max_inline_tokens {
            return BoundContent {
                content: None,
                warning: None,
            };
        }
        let Some(store) = self.store else {
            return BoundContent::keep("no ctx.spillStore backend loaded");
        };
        let Some(session_id) = session_id else {
            return BoundContent::keep(&format!("no session owner for {tool_name} {label}"));
        };
        let full_text = match full_text(content) {
            Ok(text) => text,
            Err(error) => return BoundContent::keep(&error.message),
        };
        let reference = match store
            .save_text(SaveTextSpill {
                owner: SpillOwner {
                    session_id: SessionId::new(session_id),
                },
                source: SpillSource::Tool {
                    tool_name: tool_name.to_owned(),
                    call_id: call_id.clone(),
                    label: label.to_owned(),
                },
                suggested_name: format!("{tool_name}.txt"),
                content: full_text,
            })
            .await
        {
            Ok(reference) => reference,
            Err(error) => return BoundContent::keep(&error.message),
        };
        match replace_content(
            content,
            &reference,
            tool_name,
            max_inline_tokens,
            image_count,
        ) {
            Ok(content) => BoundContent {
                content: Some(content),
                warning: None,
            },
            Err(error) => BoundContent::keep(&error.message),
        }
    }
}

/// Build the replacement content for one oversized result.
fn replace_content(
    content: &[Value],
    reference: &SpillRef,
    tool_name: &str,
    max_inline_tokens: u64,
    image_count: u64,
) -> Result<Vec<Value>, SpillError> {
    let total_bytes: u64 = content
        .iter()
        .filter_map(|block| block.get("text").and_then(Value::as_str))
        .map(|text| text.len() as u64)
        .sum();
    let notice = |bytes: u64, count: u64| -> Value {
        json!({
            "type": "text",
            "text": format_spill_notice(Omitted::Exact(bytes), reference, count),
        })
    };
    let worst_notice = notice(total_bytes, image_count);
    let gap = json!({"type": "text", "text": GAP_TEXT});
    let mut reserved = price(&gap)?;
    reserved += price(&json!({
        "type": "text",
        "text": format!("\n\n{}", text_of(&worst_notice)),
    }))?;
    if price(&worst_notice)? > max_inline_tokens {
        return Err(SpillError::new(format!(
            "spill notice for {tool_name} exceeds maxInlineTokens"
        )));
    }
    let retained = retain_content(
        content,
        max_inline_tokens.saturating_sub(reserved),
        |block| price(block).unwrap_or(u64::MAX),
    );
    let footer = notice(retained.omitted_bytes, retained.omitted_images);
    let mut result: Vec<Value> = Vec::new();
    if retained.head.is_empty() && retained.tail.is_empty() {
        result.push(footer);
    } else {
        result.extend(retained.head);
        result.push(gap);
        result.extend(retained.tail);
        result.push(json!({
            "type": "text",
            "text": format!("\n\n{}", text_of(&footer)),
        }));
    }
    Ok(merge_adjacent_text(result))
}

/// Merge adjacent text blocks, which share one framing cost on the wire.
fn merge_adjacent_text(blocks: Vec<Value>) -> Vec<Value> {
    let mut merged: Vec<Value> = Vec::new();
    for block in blocks {
        if block_type(&block) == Some("text")
            && let Some(previous) = merged.last_mut()
            && block_type(previous) == Some("text")
        {
            let appended = text_of(&block).to_owned();
            let current = text_of(previous).to_owned();
            if let Some(object) = previous.as_object_mut() {
                object.insert(
                    "text".to_owned(),
                    Value::String(format!("{current}{appended}")),
                );
            }
            continue;
        }
        merged.push(block);
    }
    merged
}

/// Full ordered text with an execution-readable address at each image position.
fn full_text(content: &[Value]) -> Result<String, SpillError> {
    let mut text = String::new();
    for block in content {
        match block_type(block) {
            Some("text") => text.push_str(text_of(block)),
            Some("image") => {
                let attachment_id = block
                    .get("attachment")
                    .and_then(|attachment| attachment.get("attachmentId"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                return Err(SpillError::new(format!(
                    "image {attachment_id} has no readable attachment path"
                )));
            }
            _ => return Err(SpillError::new("unsupported content block")),
        }
    }
    Ok(text)
}

/// Price one retained block under the shared fixed heuristic.
///
/// Request images need the routed route's own calculator, which this port does
/// not have; the policy then keeps the original content.
fn price(block: &Value) -> Result<u64, SpillError> {
    match block_type(block) {
        Some("text") => {
            let text = text_of(block);
            Ok((text.encode_utf16().count() as u64).div_ceil(CHARS_PER_TOKEN) + BLOCK_OVERHEAD)
        }
        Some("image") => Err(SpillError::new(
            "the current model has no image token calculator",
        )),
        _ => Err(SpillError::new("unsupported content block")),
    }
}

fn block_type(block: &Value) -> Option<&str> {
    block.get("type").and_then(Value::as_str)
}

fn text_of(block: &Value) -> &str {
    block.get("text").and_then(Value::as_str).unwrap_or("")
}

/// Async tool-result policy that bounds one display copy through the store.
pub struct SpillToolPolicy {
    config: SpillPolicyConfig,
    store: Arc<dyn SpillStore>,
    warn: Arc<dyn Fn(String) + Send + Sync>,
}

impl SpillToolPolicy {
    /// Validate the budget and build the adapter.
    ///
    /// # Errors
    ///
    /// The spill-policy config validation error.
    pub fn new(
        config: SpillPolicyConfig,
        store: Arc<dyn SpillStore>,
        warn: Arc<dyn Fn(String) + Send + Sync>,
    ) -> Result<Self, SpillError> {
        config.resolve()?;
        Ok(Self {
            config,
            store,
            warn,
        })
    }

    async fn bound_copy(
        &self,
        owner: Option<&str>,
        tool_name: &str,
        call_id: &ToolCallId,
        label: &str,
        content: &[Value],
    ) -> Option<Vec<Value>> {
        let policy = match SpillPolicy::new(self.config, Some(self.store.as_ref())) {
            Ok(policy) => policy,
            Err(error) => {
                (self.warn)(format!(
                    "spill-policy: Error: {}; keeping the inline content",
                    error.message
                ));
                return None;
            }
        };
        let bound = policy
            .bound_tool_result(owner, tool_name, call_id, label, content)
            .await;
        if let Some(warning) = bound.warning {
            (self.warn)(warning);
        }
        bound.content
    }
}

#[async_trait::async_trait]
impl PtcDispatchPolicy for SpillToolPolicy {
    async fn bound(
        &self,
        call: &ToolCall,
        content: &[Value],
        context: &ToolContext,
    ) -> Option<Vec<Value>> {
        self.bound_copy(
            context.session_id.as_deref(),
            &call.name,
            &ToolCallId::new(call.call_id.clone()),
            "dispatch",
            content,
        )
        .await
    }
}

#[async_trait::async_trait]
impl AsyncPostToolPolicy for SpillToolPolicy {
    async fn decide(
        &self,
        call: &ToolCall,
        output: &ToolOutput,
        context: &ToolContext,
    ) -> PostDecision {
        if call.name == "read" || context.parent_call_id.is_some() {
            // The oracle skips text-only PTC nested results here and bounds
            // image-bearing ones with its model image pricing plus a PTC-mode
            // additionalContexts message. This port has no image token
            // calculator or attachment seam yet, so nested results stay inline;
            // their dispatch-log copy is still bounded by the separate policy.
            return PostDecision::Accept {
                content: None,
                value: None,
            };
        }
        let content = self
            .bound_copy(
                context.session_id.as_deref(),
                &call.name,
                &ToolCallId::new(call.call_id.clone()),
                &call.name,
                &output.content,
            )
            .await;
        PostDecision::Accept {
            content,
            value: None,
        }
    }
}
