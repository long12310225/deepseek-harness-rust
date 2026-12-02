//! Durable-surface reading: the ordered positional surface, derived messages,
//! and the latest routed request envelope.

use crate::error::CompactionError;
use dsh_session::{SessionEvent, SessionStore, SurfaceOp};
use dsh_types::{Message, SessionSeq};
use serde_json::Value;

/// One routed request envelope: the exact provider/model and advertised tools
/// recorded by the latest `request/header` event.
#[derive(Clone, Debug, PartialEq)]
pub struct RoutedRequest {
    /// Registered provider route.
    pub provider: String,
    /// Routed model id.
    pub model: String,
    /// Advertised tool schemas, when the envelope carried them.
    pub tools: Option<Value>,
    /// Output token cap the envelope reserved.
    pub max_tokens: Option<u64>,
}

impl RoutedRequest {
    /// Whether the envelope names both halves of a route.
    #[must_use]
    pub fn has_complete_route(&self) -> bool {
        !self.provider.is_empty() && !self.model.is_empty()
    }
}

/// Return the event stored at `seq`, rejecting a sequence outside the log.
#[must_use]
pub fn event_at(store: &SessionStore, seq: SessionSeq) -> Option<&SessionEvent> {
    usize::try_from(seq.get())
        .ok()
        .and_then(|index| store.artifact().events.get(index))
        .filter(|event| event.seq == seq)
}

/// Fold the ordered model-visible surface from the durable log.
///
/// A replacement must name two nodes already on the surface; a committed log is
/// validated at append time, so an unresolvable replacement is corruption and
/// fails loudly instead of being skipped.
pub fn surface_nodes(store: &SessionStore) -> Result<Vec<SessionSeq>, CompactionError> {
    let mut nodes: Vec<SessionSeq> = Vec::new();
    for event in &store.artifact().events {
        match event.surface_op {
            None => {}
            Some(SurfaceOp::Append) => nodes.push(event.seq),
            Some(SurfaceOp::Replace { start, end }) => {
                let start_index = nodes.iter().position(|seq| *seq == start);
                let end_index = nodes.iter().position(|seq| *seq == end);
                let (Some(start_index), Some(end_index)) = (start_index, end_index) else {
                    return Err(CompactionError::invalid(format!(
                        "token surface: replace at seq {} has invalid current range {}-{}",
                        event.seq, start, end
                    )));
                };
                if start_index > end_index {
                    return Err(CompactionError::invalid(format!(
                        "token surface: replace at seq {} has invalid current range {}-{}",
                        event.seq, start, end
                    )));
                }
                nodes.splice(start_index..=end_index, [event.seq]);
            }
        }
    }
    Ok(nodes)
}

/// Derive the model-visible message value of one message-producing event.
#[must_use]
pub fn derive_event_message(event: &SessionEvent) -> Option<Value> {
    match event.event_type.as_str() {
        "user/message" => Some(event.data.clone()),
        "system/message" | "developer/message" | "assistant/message" | "tool/result" => {
            let message = event.data.get("message")?;
            let content = message.get("content")?.as_array()?;
            if content.is_empty() {
                None
            } else {
                Some(message.clone())
            }
        }
        _ => None,
    }
}

/// Derive the typed message of one surface node, if it projects one.
pub fn derived_message(
    store: &SessionStore,
    seq: SessionSeq,
) -> Result<Option<Message>, CompactionError> {
    let Some(event) = event_at(store, seq) else {
        return Err(CompactionError::invalid(format!(
            "compaction: surface seq {seq} has no matching session event"
        )));
    };
    let Some(value) = derive_event_message(event) else {
        return Ok(None);
    };
    serde_json::from_value::<Message>(value)
        .map(Some)
        .map_err(|error| {
            CompactionError::invalid(format!(
                "compaction: surface seq {seq} does not project a valid message: {error}"
            ))
        })
}

/// Derive the typed messages of the current surface with their sequences.
pub fn surface_messages(
    store: &SessionStore,
) -> Result<Vec<(SessionSeq, Message)>, CompactionError> {
    let mut messages = Vec::new();
    for seq in surface_nodes(store)? {
        if let Some(message) = derived_message(store, seq)? {
            messages.push((seq, message));
        }
    }
    Ok(messages)
}

/// Read the latest recorded request envelope from the durable log.
///
/// The latest header is authoritative even when it names no complete route; an
/// incomplete route is reported as empty halves rather than falling back to an
/// older envelope.
#[must_use]
pub fn routed_request(store: &SessionStore) -> Option<RoutedRequest> {
    let event = store
        .artifact()
        .events
        .iter()
        .rev()
        .find(|event| event.event_type == "request/header")?;
    let header = event.data.get("header")?;
    let config = header.get("config");
    let provider = config
        .and_then(|config| config.get("provider"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let model = config
        .and_then(|config| config.get("model"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    Some(RoutedRequest {
        provider,
        model,
        tools: header.get("tools").cloned(),
        max_tokens: config
            .and_then(|config| config.get("maxTokens"))
            .and_then(Value::as_u64),
    })
}

/// Read the provider/model recorded on the latest assistant message, if any.
///
/// The answered-route fold is the latest `assistant/message` source; a later
/// request that produced no assistant message leaves it unchanged, while a
/// latest answer whose source omits half the pair yields no usable route.
#[must_use]
pub fn answered_route(store: &SessionStore) -> Option<(String, String)> {
    let event = store
        .artifact()
        .events
        .iter()
        .rev()
        .find(|event| event.event_type == "assistant/message")?;
    let source = event.data.get("message")?.get("source")?;
    let provider = source.get("provider")?.as_str()?;
    let model = source.get("model")?.as_str()?;
    if provider.is_empty() || model.is_empty() {
        return None;
    }
    Some((provider.to_owned(), model.to_owned()))
}
