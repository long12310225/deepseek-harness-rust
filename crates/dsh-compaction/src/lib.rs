//! Context compaction: the deterministic tool-result pruner, the model-driven
//! summarizing backend, image offload, and the durable `compaction/*` events.
//!
//! # Ported contract
//!
//! - The `compaction/start`, `compaction/summary`, `compaction/end`, and
//!   `compaction/prune` payloads, including the shadow-price protocol and the
//!   replacement `user/message` checkpoint with its `compact-checkpoint` source.
//! - Configuration resolution, exact-target model policies, capacity scaling,
//!   pressure/overflow trigger policy, retry bounds, and the manual failure
//!   taxonomy (`busy`/`cancelled`/`changed`/`summary`/`commit`/`persistence`).
//! - The pinned summarization instruction and checkpoint framing (verified
//!   byte-for-byte against the oracle), the replay-prefix summary call through
//!   [`dsh_llm::LlmAdapter`], finish/shrink/empty-text failure paths, and the
//!   `image/offload` recovery path.
//! - Positional range selection with tool-pairing balance, and the
//!   `image/offload` event plus its model-visible placeholder projection.
//!
//! # Not ported here
//!
//! - The agent-loop listener registration (`agent/pre-step`,
//!   `agent/request-error`, session projections): `dsh-agent-loop` exposes the
//!   additive `LoopConfig::pre_step` boundary instead, and `dsh-cli` mounts
//!   [`BasicCompactionEngine`] there when a deployment configures it. The
//!   engine also remains usable as explicit operations.
//! - The `request/header` envelope writer. [`CompactionTrigger::Pressure`]
//!   prices the latest recorded envelope and the ported agent loop does not
//!   record one, so the pressure policy reports "no measurement anchor" until
//!   that request-envelope unit is ported. The automatic trigger is wired; only
//!   its anchor is missing.
//! - Provider-usage-anchored measurement and per-route image pricing: this
//!   crate prices the surface with the fixed four-code-units-per-token
//!   heuristic, so every node's `tokens` equals its `heuristic_tokens`.
//! - Manual-compaction serialization against a live agent
//!   (`runMaintenance`); the durable compaction lock still applies.
//! - `image/offload` is not registered in `dsh-session`'s derive fold, so
//!   consumers that need the projected messages call [`projected_surface_messages`]
//!   (the summarizer and trigger paths already do).

#![forbid(unsafe_code)]

pub mod config;
pub mod engine;
pub mod error;
pub mod estimate;
pub mod image_offload;
pub mod measure;
pub mod pairing;
pub mod region;
pub mod summarizer;
pub mod surface;

pub use config::{
    BasicCompactionConfig, CompactionPolicyConfig, ModelCompactPolicyConfig, ResolvedCompactSpec,
    ResolvedConfig, ResolvedRetention, ResolvedTargetPolicy, config_from_json,
    resolve_compact_spec, resolve_config, resolve_target_policy,
};
pub use engine::{
    AgentOptions, BasicCompactionEngine, CompactionTrigger, ModelCapacity, conversation_route,
};
pub use error::{CompactionError, CompactionErrorKind};
pub use image_offload::{
    IMAGE_OFFLOAD_REQUIRED_CODE, offload_message_images, offload_oldest_images,
    offloaded_image_text, project_image_offloads, project_offloaded_images,
    projected_surface_messages,
};
pub use measure::{MeasuredNode, Measurement, measure, measure_surface};
pub use pairing::{
    select_compactable_range, tool_pairing_balanced_after, tool_pairing_balanced_before,
};
pub use region::{
    BracketOwner, CompactionResult, CompactionTransactionOptions, RegionDependencies, Stability,
    compact_checkpoint_source, compact_surface_region, is_compact_checkpoint_source,
};
pub use summarizer::{
    CHECKPOINT_PREAMBLE, COMPACTION_INSTRUCTION, SUMMARY_CLOSE_TAG, SUMMARY_OPEN_TAG,
    SummarizationInput, SummaryConfig, SummaryResult, SummaryRoute, frame_summary,
    summarize_with_llm,
};
pub use surface::{RoutedRequest, routed_request, surface_nodes};

use dsh_session::{SessionStore, SurfaceOp};
use serde_json::{Value, json};

/// Marker substituted for each removed middle span.
pub const PRUNE_MARKER: &str = "\n\n[... tool result middle pruned ...]\n\n";

/// Pruning budgets in Unicode code points.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PruneConfig {
    /// Results larger than this are pruned.
    pub threshold_chars: usize,
    /// Characters kept from the start.
    pub head_chars: usize,
    /// Characters kept from the end.
    pub tail_chars: usize,
}

impl Default for PruneConfig {
    fn default() -> Self {
        Self {
            threshold_chars: 8192,
            head_chars: 4096,
            tail_chars: 1024,
        }
    }
}

impl PruneConfig {
    /// Validate the configured budgets.
    pub fn resolve(self) -> Result<Self, String> {
        if self.threshold_chars == 0 {
            return Err("thresholdChars must be a positive integer".to_owned());
        }
        let emitted = self.head_chars + PRUNE_MARKER.chars().count() + self.tail_chars;
        if emitted > self.threshold_chars {
            return Err(format!(
                "headChars + marker + tailChars ({emitted}) must be at most thresholdChars ({})",
                self.threshold_chars
            ));
        }
        Ok(self)
    }
}

/// One applied replacement.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PrunedEntry {
    /// Shadowed surface sequence.
    pub original_seq: u64,
    /// Replacement event sequence.
    pub replacement_seq: u64,
    /// Characters kept after pruning.
    pub chars_after: usize,
    /// Characters before pruning.
    pub chars_before: usize,
}

/// Aggregate result.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PruneResult {
    /// Applied replacements.
    pub pruned: Vec<PrunedEntry>,
    /// Total characters removed.
    pub chars_removed: usize,
}

/// Count Unicode code points in text blocks.
#[must_use]
pub fn measure_content(blocks: &[Value]) -> usize {
    blocks
        .iter()
        .filter_map(|block| block.get("text").and_then(Value::as_str))
        .map(|text| text.chars().count())
        .sum()
}

/// Replace an over-budget text middle while preserving non-text blocks.
#[must_use]
pub fn prune_content(blocks: &[Value], config: PruneConfig) -> Option<Vec<Value>> {
    let total = measure_content(blocks);
    if total <= config.threshold_chars {
        return None;
    }
    let removed_start = config.head_chars;
    let removed_end = total.saturating_sub(config.tail_chars);
    let mut pruned = Vec::new();
    let mut consumed = 0usize;
    let mut marker_inserted = false;
    for block in blocks {
        let Some(text) = block.get("text").and_then(Value::as_str) else {
            pruned.push(block.clone());
            continue;
        };
        let points: Vec<char> = text.chars().collect();
        let block_start = consumed;
        let block_end = block_start + points.len();
        let head_end = points.len().min(removed_start.saturating_sub(block_start));
        let tail_start = points.len().min(removed_end.saturating_sub(block_start));
        let intersects = block_start < removed_end && block_end > removed_start;
        let marker = if intersects && !marker_inserted {
            marker_inserted = true;
            PRUNE_MARKER
        } else {
            ""
        };
        let mut text = String::new();
        text.extend(points.iter().take(head_end));
        text.push_str(marker);
        text.extend(points.iter().skip(tail_start));
        if !text.is_empty() {
            let mut copy = block.as_object().cloned().unwrap_or_default();
            copy.insert("text".to_owned(), Value::String(text));
            pruned.push(Value::Object(copy));
        }
        consumed = block_end;
    }
    if !marker_inserted {
        return None;
    }
    let chars_after = measure_content(&pruned);
    if chars_after > config.threshold_chars || chars_after >= total {
        return None;
    }
    Some(pruned)
}

/// Prune every over-budget tool result on the current surface.
pub fn prune_session(store: &mut SessionStore, config: PruneConfig) -> Result<PruneResult, String> {
    let config = config.resolve()?;
    let candidates: Vec<u64> = store
        .artifact()
        .events
        .iter()
        .filter(|event| event.event_type == "tool/result" && event.surface_op.is_some())
        .map(|event| event.seq.get())
        .collect();
    let mut result = PruneResult::default();
    for seq in candidates {
        let Some(event) = store
            .artifact()
            .events
            .iter()
            .find(|event| event.seq.get() == seq)
            .cloned()
        else {
            continue;
        };
        let Some(message) = event.data.get("message").and_then(Value::as_object) else {
            continue;
        };
        let Some(content) = message.get("content").and_then(Value::as_array) else {
            continue;
        };
        let chars_before = measure_content(content);
        let Some(pruned) = prune_content(content, config) else {
            continue;
        };
        let chars_after = measure_content(&pruned);
        let estimate = chars_before.div_ceil(4);
        store
            .append(
                "compaction/prune",
                json!({
                    "shadowedRange": {"start": seq, "end": seq},
                    "shadowedSeqs": [seq],
                    "shadowedTokenCount": estimate,
                }),
                None,
                Vec::new(),
            )
            .map_err(|error| error.to_string())?;
        let mut data = event.data.clone();
        if let Some(data) = data.as_object_mut()
            && let Some(message) = data.get_mut("message").and_then(Value::as_object_mut)
        {
            message.insert("content".to_owned(), Value::Array(pruned));
        }
        let replacement = store
            .append(
                "tool/result",
                data,
                Some(SurfaceOp::Replace {
                    start: dsh_types::SessionSeq::new(seq),
                    end: dsh_types::SessionSeq::new(seq),
                }),
                vec![seq],
            )
            .map_err(|error| error.to_string())?;
        result.pruned.push(PrunedEntry {
            original_seq: seq,
            replacement_seq: replacement.seq.get(),
            chars_before,
            chars_after,
        });
        result.chars_removed += chars_before.saturating_sub(chars_after);
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use dsh_session::{SessionHeader, SessionStore};
    use dsh_types::SessionId;

    #[test]
    fn config_rejects_impossible_budgets() {
        let config = PruneConfig {
            threshold_chars: 100,
            head_chars: 100,
            tail_chars: 100,
        };
        assert!(config.resolve().is_err());
    }

    #[test]
    fn prunes_middle_and_keeps_head_and_tail() {
        let text = format!("{}{}{}", "a".repeat(500), "M".repeat(500), "z".repeat(500));
        let blocks = vec![json!({"type": "text", "text": text})];
        let config = PruneConfig {
            threshold_chars: 200,
            head_chars: 50,
            tail_chars: 50,
        };
        let pruned = prune_content(&blocks, config).expect("pruned");
        let value = pruned[0]["text"].as_str().unwrap();
        assert!(value.starts_with(&"a".repeat(50)));
        assert!(value.ends_with(&"z".repeat(50)));
        assert!(value.contains(PRUNE_MARKER));
        assert!(value.chars().count() < 1500);
    }

    #[test]
    fn prune_session_appends_replacement_and_price_event() {
        let mut store = SessionStore::new(SessionHeader::new(SessionId::new("s1"), 1));
        store
            .append(
                "tool/result",
                json!({
                    "turn": 1,
                    "step": 1,
                    "message": {
                        "role": "tool",
                        "id": "m1",
                        "toolCallId": "call_1",
                        "source": {"kind": "tool", "callId": "call_1"},
                        "content": [{"type": "text", "text": "x".repeat(2000)}],
                    },
                }),
                Some(SurfaceOp::Append),
                Vec::new(),
            )
            .expect("append");
        let result = prune_session(
            &mut store,
            PruneConfig {
                threshold_chars: 100,
                head_chars: 20,
                tail_chars: 20,
            },
        )
        .expect("prune");
        assert_eq!(result.pruned.len(), 1);
        assert!(result.chars_removed > 0);
        let events = &store.artifact().events;
        assert!(
            events
                .iter()
                .any(|event| event.event_type == "compaction/prune")
        );
        let surface = store.derive_messages();
        assert_eq!(surface.len(), 1);
    }
}
