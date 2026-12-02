//! Request pressure and positional surface pricing under the fixed heuristic.

use crate::error::CompactionError;
use crate::estimate::{estimate_message, estimate_tools_tokens};
use crate::surface::{RoutedRequest, derived_message, routed_request, surface_nodes};
use dsh_session::SessionStore;
use dsh_types::{Message, SessionSeq};

/// One priced surface node.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MeasuredNode {
    /// Durable sequence number of the surface event.
    pub seq: SessionSeq,
    /// Request-pressure tokens for the node's projected message.
    pub tokens: u64,
    /// Fixed-heuristic tokens for the same message.
    pub heuristic_tokens: u64,
}

/// One request-pressure and surface snapshot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Measurement {
    /// Non-negative current request pressure, including the envelope's tools.
    pub total_tokens: u64,
    /// Total request tokens across the current surface.
    pub surface_tokens: u64,
    /// Current surface nodes in head-to-tail order.
    pub nodes: Vec<MeasuredNode>,
}

/// Model-facing role of one typed message.
#[must_use]
pub fn message_role(message: &Message) -> &'static str {
    match message {
        Message::System(_) => "system",
        Message::Developer(_) => "developer",
        Message::User(_) => "user",
        Message::Assistant(_) => "assistant",
        Message::Tool(_) => "tool",
    }
}

/// Price one typed message with the fixed heuristic.
#[must_use]
pub fn estimate_typed_message(message: &Message) -> u64 {
    estimate_message(message_role(message), message.content())
}

/// Price one model-visible message value (role plus content blocks).
#[must_use]
pub fn estimate_message_value(message: &serde_json::Value) -> u64 {
    let role = message
        .get("role")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("");
    let content = message
        .get("content")
        .and_then(serde_json::Value::as_array)
        .map_or(&[][..], Vec::as_slice);
    estimate_message(role, content)
}

/// Price every current surface node in positional order.
pub fn measure_surface(store: &SessionStore) -> Result<Vec<MeasuredNode>, CompactionError> {
    let mut nodes = Vec::new();
    for seq in surface_nodes(store)? {
        let tokens = derived_message(store, seq)?
            .as_ref()
            .map_or(0, estimate_typed_message);
        nodes.push(MeasuredNode {
            seq,
            tokens,
            heuristic_tokens: tokens,
        });
    }
    Ok(nodes)
}

/// Measure current request pressure and the positional surface.
///
/// `request_header` replaces the latest logged envelope for pressure pricing;
/// the node set always describes the current session surface.
pub fn measure(
    store: &SessionStore,
    request_header: Option<&RoutedRequest>,
) -> Result<Measurement, CompactionError> {
    let resolved = match request_header {
        Some(header) => Some(header.clone()),
        None => routed_request(store),
    };
    let nodes = measure_surface(store)?;
    let surface_tokens = nodes.iter().map(|node| node.tokens).sum();
    let envelope_tokens =
        estimate_tools_tokens(resolved.as_ref().and_then(|header| header.tools.as_ref()));
    Ok(Measurement {
        total_tokens: envelope_tokens + surface_tokens,
        surface_tokens,
        nodes,
    })
}
