//! Image offload: select and log permanent image omissions in request order.

use crate::error::CompactionError;
use crate::surface::{derive_event_message, event_at, surface_nodes};
use dsh_session::{SessionEvent, SessionStore, SurfaceOp};
use dsh_types::SessionSeq;
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;

/// Provider failure code requesting that retained images be omitted.
pub const IMAGE_OFFLOAD_REQUIRED_CODE: &str = "IMAGE_OFFLOAD_REQUIRED";

/// Stable per-image placeholder for a request-limit omission.
#[must_use]
pub fn offloaded_image_text(attachment: &Value) -> String {
    let attachment_id = attachment
        .get("attachmentId")
        .and_then(Value::as_str)
        .unwrap_or("");
    let identity = match attachment.get("name").and_then(Value::as_str) {
        Some(name) => format!(
            "{} ({attachment_id})",
            serde_json::to_string(name).unwrap_or_else(|_| "\"\"".to_owned())
        ),
        None => attachment_id.to_owned(),
    };
    format!(
        "[image omitted to fit request image limits; {identity}. No local normalized image path \
         is available; ask the user to attach it again if needed.]"
    )
}

/// Record one decision omitting the oldest retained input-image occurrences.
///
/// Assistant nodes carry model output and are excluded. Image indexes count
/// every occurrence, including previously offloaded ones, within each message.
pub fn offload_oldest_images(
    store: &mut SessionStore,
    source_event_seqs: &[SessionSeq],
    count: u64,
) -> Result<bool, CompactionError> {
    // Prior decisions are message projections: the derived message already
    // carries every `offloaded` mark this loop must count.
    let projected = project_image_offloads(store)?;
    let mut remaining = count;
    let mut targets: Vec<Value> = Vec::new();
    for seq in source_event_seqs {
        if remaining == 0 {
            break;
        }
        let Some(event) = event_at(store, *seq) else {
            continue;
        };
        if event.event_type != "user/message" && event.event_type != "tool/result" {
            continue;
        }
        let Some(message) = projected.get(&seq.get()) else {
            continue;
        };
        let mut image_indexes: Vec<u64> = Vec::new();
        let mut image_index = 0u64;
        if let Some(content) = message.get("content").and_then(Value::as_array) {
            for block in content {
                if remaining == 0 {
                    break;
                }
                if block.get("type").and_then(Value::as_str) == Some("image") {
                    let offloaded = block.get("offloaded").and_then(Value::as_bool) == Some(true);
                    if !offloaded {
                        image_indexes.push(image_index);
                        remaining -= 1;
                    }
                    image_index += 1;
                }
            }
        }
        if !image_indexes.is_empty() {
            targets.push(json!({
                "seq": seq.get(),
                "imageIndexes": image_indexes,
            }));
        }
    }
    if targets.is_empty() {
        return Ok(false);
    }
    store
        .append(
            "image/offload",
            json!({ "targets": targets }),
            None,
            Vec::new(),
        )
        .map_err(|error| CompactionError::invalid(error.to_string()))?;
    Ok(true)
}

/// Project selected image occurrences to immutable offloaded blocks.
pub fn offload_message_images(message: &Value, indexes: &[u64]) -> Result<Value, CompactionError> {
    let mut projected = message.clone();
    let mut image_index = 0u64;
    let mut selected = 0usize;
    let content = message
        .get("content")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut next: Vec<Value> = Vec::with_capacity(content.len());
    for mut block in content {
        if block.get("type").and_then(Value::as_str) == Some("image") {
            if indexes.get(selected).copied() == Some(image_index) {
                if block.get("offloaded").and_then(Value::as_bool) == Some(true) {
                    return Err(CompactionError::invalid(format!(
                        "image/offload: image index {image_index} is already offloaded"
                    )));
                }
                if let Some(object) = block.as_object_mut() {
                    object.insert("offloaded".to_owned(), Value::Bool(true));
                }
                selected += 1;
            }
            image_index += 1;
        }
        next.push(block);
    }
    if selected != indexes.len() {
        return Err(CompactionError::invalid(format!(
            "image/offload: image index {} does not exist",
            indexes[selected]
        )));
    }
    if let Some(object) = projected.as_object_mut() {
        object.insert("content".to_owned(), Value::Array(next));
    }
    Ok(projected)
}

/// Whether a durable occurrence index or sequence is canonical.
fn is_index(value: &Value) -> bool {
    value
        .as_u64()
        .is_some_and(|number| number <= 9_007_199_254_740_991)
}

/// Replay every `image/offload` decision into the surface's projected messages.
pub fn project_image_offloads(
    store: &SessionStore,
) -> Result<BTreeMap<u64, Value>, CompactionError> {
    let mut nodes: Vec<SessionSeq> = Vec::new();
    let mut messages: BTreeMap<u64, Value> = BTreeMap::new();
    for event in &store.artifact().events {
        match event.surface_op {
            None => {}
            Some(SurfaceOp::Append) => {
                nodes.push(event.seq);
                if let Some(message) = derive_event_message(event) {
                    messages.insert(event.seq.get(), message);
                }
            }
            Some(SurfaceOp::Replace { start, end }) => {
                let start_index = nodes.iter().position(|seq| *seq == start);
                let end_index = nodes.iter().position(|seq| *seq == end);
                if let (Some(start_index), Some(end_index)) = (start_index, end_index)
                    && end_index >= start_index
                {
                    for seq in &nodes[start_index..=end_index] {
                        messages.remove(&seq.get());
                    }
                    nodes.splice(start_index..=end_index, [event.seq]);
                }
                if let Some(message) = derive_event_message(event) {
                    messages.insert(event.seq.get(), message);
                }
            }
        }
        if event.event_type == "image/offload" {
            apply_image_offload(event, store, &nodes, &mut messages)?;
        }
    }
    Ok(messages)
}

fn apply_image_offload(
    event: &SessionEvent,
    store: &SessionStore,
    nodes: &[SessionSeq],
    messages: &mut BTreeMap<u64, Value>,
) -> Result<(), CompactionError> {
    let data = &event.data;
    let targets = data
        .as_object()
        .filter(|object| object.len() == 1)
        .and_then(|object| object.get("targets"))
        .and_then(Value::as_array)
        .filter(|targets| !targets.is_empty())
        .ok_or_else(|| {
            CompactionError::invalid("image/offload: data must contain a nonempty targets array")
        })?;
    let mut seen: Vec<u64> = Vec::new();
    for target in targets {
        let object = target
            .as_object()
            .filter(|object| object.len() == 2)
            .ok_or_else(|| {
                CompactionError::invalid(
                    "image/offload: each target must contain a seq and nonempty imageIndexes",
                )
            })?;
        let seq_value = object
            .get("seq")
            .filter(|value| is_index(value))
            .ok_or_else(|| {
                CompactionError::invalid(
                    "image/offload: each target must contain a seq and nonempty imageIndexes",
                )
            })?;
        let indexes = object
            .get("imageIndexes")
            .and_then(Value::as_array)
            .filter(|indexes| !indexes.is_empty())
            .ok_or_else(|| {
                CompactionError::invalid(
                    "image/offload: each target must contain a seq and nonempty imageIndexes",
                )
            })?;
        let seq = seq_value.as_u64().unwrap_or_default();
        if seen.contains(&seq) {
            return Err(CompactionError::invalid(format!(
                "image/offload: duplicate target seq {seq}"
            )));
        }
        if !nodes.iter().any(|node| node.get() == seq) {
            return Err(CompactionError::invalid(format!(
                "image/offload: target seq {seq} is not a current surface node"
            )));
        }
        let source = event_at(store, SessionSeq::new(seq)).ok_or_else(|| {
            CompactionError::invalid(format!(
                "image/offload: target seq {seq} must be user/message or tool/result"
            ))
        })?;
        if source.event_type != "user/message" && source.event_type != "tool/result" {
            return Err(CompactionError::invalid(format!(
                "image/offload: target seq {seq} must be user/message or tool/result"
            )));
        }
        let mut previous: Option<u64> = None;
        let mut indexes_value: Vec<u64> = Vec::new();
        for index in indexes {
            let Some(index) = index.as_u64().filter(|_| is_index(index)) else {
                return Err(CompactionError::invalid(
                    "image/offload: imageIndexes must be strictly increasing non-negative safe integers",
                ));
            };
            if previous.is_some_and(|previous| index <= previous) {
                return Err(CompactionError::invalid(
                    "image/offload: imageIndexes must be strictly increasing non-negative safe integers",
                ));
            }
            previous = Some(index);
            indexes_value.push(index);
        }
        let message = messages.get(&seq).cloned().unwrap_or_else(|| {
            if source.event_type == "user/message" {
                source.data.clone()
            } else {
                source.data.get("message").cloned().unwrap_or(Value::Null)
            }
        });
        messages.insert(seq, offload_message_images(&message, &indexes_value)?);
        seen.push(seq);
    }
    Ok(())
}

/// Replace every offloaded image occurrence with its deterministic placeholder.
#[must_use]
pub fn project_offloaded_images(messages: &[Value]) -> Vec<Value> {
    messages
        .iter()
        .map(|message| {
            let mut projected = message.clone();
            let content = message
                .get("content")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            let mut next: Vec<Value> = Vec::with_capacity(content.len());
            for block in content {
                if block.get("type").and_then(Value::as_str) == Some("image")
                    && block.get("offloaded").and_then(Value::as_bool) == Some(true)
                {
                    let attachment = block.get("attachment").cloned().unwrap_or(Value::Null);
                    next.push(json!({"type": "text", "text": offloaded_image_text(&attachment)}));
                } else {
                    next.push(block);
                }
            }
            if let Some(object) = projected.as_object_mut() {
                object.insert("content".to_owned(), Value::Array(next));
            }
            projected
        })
        .collect()
}

/// Derive the projected model-visible messages with image offloads applied.
pub fn projected_surface_messages(
    store: &SessionStore,
) -> Result<Vec<(u64, Value)>, CompactionError> {
    let projected = project_image_offloads(store)?;
    let mut messages = Vec::new();
    for seq in surface_nodes(store)? {
        if let Some(message) = projected.get(&seq.get()) {
            messages.push((seq.get(), message.clone()));
        }
    }
    Ok(messages)
}

/// Build a compact map of one decision's targets for tests and consumers.
#[must_use]
pub fn decision_targets(event: &SessionEvent) -> Vec<(u64, Vec<u64>)> {
    event
        .data
        .get("targets")
        .and_then(Value::as_array)
        .map(|targets| {
            targets
                .iter()
                .filter_map(|target| {
                    let object: &Map<String, Value> = target.as_object()?;
                    let seq = object.get("seq")?.as_u64()?;
                    let indexes = object
                        .get("imageIndexes")?
                        .as_array()?
                        .iter()
                        .filter_map(Value::as_u64)
                        .collect();
                    Some((seq, indexes))
                })
                .collect()
        })
        .unwrap_or_default()
}
