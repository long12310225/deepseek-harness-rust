//! Tool-pairing balance over a session surface, and retention range selection.
//!
//! Compaction changes surface positions, so safe cuts are derived from
//! tool-call/result content in current surface order rather than step markers.

use crate::error::CompactionError;
use crate::measure::{MeasuredNode, Measurement};
use crate::surface::{event_at, surface_nodes};
use dsh_session::SessionStore;
use dsh_types::SessionSeq;

/// How one surface event changes the in-progress tool-call count.
fn event_delta(event: &dsh_session::SessionEvent) -> i64 {
    match event.event_type.as_str() {
        "assistant/message" => event
            .data
            .get("message")
            .and_then(|message| message.get("content"))
            .and_then(serde_json::Value::as_array)
            .map_or(0, |content| {
                content
                    .iter()
                    .filter(|block| {
                        block.get("type").and_then(serde_json::Value::as_str) == Some("tool-call")
                    })
                    .count() as i64
            }),
        "tool/result" => -1,
        _ => 0,
    }
}

/// Fold the balance of every cut in current surface order.
///
/// A surface of `N` sequences has `N + 1` cuts: entry `i` is the cut before
/// sequence `i`, and the final entry is the cut after the surface tail.
fn cut_balance_for(
    store: &SessionStore,
    nodes: &[SessionSeq],
) -> Result<Vec<bool>, CompactionError> {
    let mut cuts = vec![true];
    let mut in_progress: i64 = 0;
    for seq in nodes {
        let Some(event) = event_at(store, *seq) else {
            return Err(CompactionError::invalid(format!(
                "tool-pairing balance: surface seq {seq} has no matching session event (corrupt surface)"
            )));
        };
        in_progress += event_delta(event);
        if in_progress < 0 {
            return Err(CompactionError::invalid(format!(
                "tool-pairing balance: tool/result at surface seq {seq} has no matching tool-call \
                 (corrupt surface)"
            )));
        }
        cuts.push(in_progress == 0);
    }
    Ok(cuts)
}

/// Balance of every cut on the current surface.
pub fn surface_cut_balance(store: &SessionStore) -> Result<Vec<bool>, CompactionError> {
    let nodes = surface_nodes(store)?;
    cut_balance_for(store, &nodes)
}

fn cut_balance(
    store: &SessionStore,
    seq: SessionSeq,
    offset: usize,
) -> Result<bool, CompactionError> {
    let nodes = surface_nodes(store)?;
    let index = nodes
        .iter()
        .position(|candidate| *candidate == seq)
        .ok_or_else(|| {
            CompactionError::invalid(format!("tool-pairing balance: surface seq {seq} not found"))
        })?;
    let cuts = cut_balance_for(store, &nodes)?;
    cuts.get(index + offset).copied().ok_or_else(|| {
        CompactionError::invalid(format!("tool-pairing balance: surface seq {seq} not found"))
    })
}

/// Whether the cut immediately before a current surface sequence is balanced.
pub fn tool_pairing_balanced_before(
    store: &SessionStore,
    seq: SessionSeq,
) -> Result<bool, CompactionError> {
    cut_balance(store, seq, 0)
}

/// Whether the cut immediately after a current surface sequence is balanced.
pub fn tool_pairing_balanced_after(
    store: &SessionStore,
    seq: SessionSeq,
) -> Result<bool, CompactionError> {
    cut_balance(store, seq, 1)
}

/// Whether a surface sequence is a `system/message` event.
#[must_use]
pub fn is_system_head(store: &SessionStore, seq: SessionSeq) -> bool {
    event_at(store, seq).is_some_and(|event| event.event_type == "system/message")
}

/// Resolve the next range starting at the first non-system surface node while
/// retaining a priced recent tail and never splitting a tool-call/result pair.
pub fn select_compactable_range(
    store: &SessionStore,
    measurement: &Measurement,
    retain_tokens: u64,
) -> Result<Option<(SessionSeq, SessionSeq)>, CompactionError> {
    let priced = &measurement.nodes;
    if priced.is_empty() {
        return Ok(None);
    }
    let nodes = surface_nodes(store)?;
    if nodes.len() != priced.len()
        || nodes
            .iter()
            .zip(priced.iter())
            .any(|(node, measured)| *node != measured.seq)
    {
        return Err(CompactionError::invalid(
            "compaction: token-meter surface does not match the current session surface",
        ));
    }

    let first_index = usize::from(is_system_head(store, nodes[0]));
    let keep_from = retained_tail_start(priced, retain_tokens);
    if keep_from <= first_index {
        return Ok(None);
    }
    let cuts = cut_balance_for(store, &nodes)?;
    let mut keep_from = keep_from;
    while keep_from > first_index {
        if cuts.get(keep_from).copied().unwrap_or(false) {
            break;
        }
        keep_from -= 1;
    }
    if keep_from <= first_index {
        return Ok(None);
    }
    Ok(Some((nodes[first_index], nodes[keep_from - 1])))
}

/// Index of the first node kept as the verbatim recent tail.
fn retained_tail_start(priced: &[MeasuredNode], retain_tokens: u64) -> usize {
    let mut accumulated = 0u64;
    let mut keep_from = priced.len();
    for index in (0..priced.len()).rev() {
        accumulated += priced[index].tokens;
        keep_from = index;
        if accumulated >= retain_tokens {
            break;
        }
    }
    keep_from
}
