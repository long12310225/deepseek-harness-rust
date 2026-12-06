//! The `/api/remote.mux` WebSocket multiplexer.
//!
//! Ported from the oracle's `RemoteStreamMuxServer` and `stream-protocol` at the
//! pinned commit. One socket carries any number of logical streams; every frame
//! is a JSON text message:
//!
//! * Client: `{"type":"open","streamId","endpoint","payload"}`,
//!   `{"type":"item","streamId","value"?}`, `{"type":"end","streamId"}`,
//!   `{"type":"cancel","streamId"}`.
//! * Host: `{"type":"item","streamId","value"?}`,
//!   `{"type":"error","streamId","error":{"code","message","details"}}`,
//!   `{"type":"end","streamId"}`.
//!
//! A binary frame closes the socket with 1003 and `text messages required`; an
//! unparsable or malformed text frame closes it with 1008 and
//! `invalid Remote stream request` — both the oracle's exact close reasons.
//!
//! The stream sources here are fed from the session log plus the in-process
//! [`EventHub`], so `session/follow` and `session/observeState` deliver the
//! opening snapshot and then every event this host publishes.

use crate::rpc::{EVENT_RESULT_ENDPOINT, RpcFailure};
use crate::sessions::wire_event;
use dsh_session::SessionEvent;
use serde_json::{Map, Value, json};
use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use tokio::sync::broadcast;

/// Close code for a non-text frame.
pub const CLOSE_BINARY: u16 = 1003;

/// Close reason for a non-text frame.
pub const CLOSE_BINARY_REASON: &str = "text messages required";

/// Close code for a malformed client message.
pub const CLOSE_INVALID: u16 = 1008;

/// Close reason for a malformed client message.
pub const CLOSE_INVALID_REASON: &str = "invalid Remote stream request";

/// Close code for a socket whose terminal frame could not be delivered.
pub const CLOSE_FAILURE: u16 = 1011;

/// Close reason for a socket whose terminal frame could not be delivered.
pub const CLOSE_FAILURE_REASON: &str = "Remote stream failure could not be delivered";

/// How many session events one follow stream may fall behind.
pub const EVENT_CHANNEL_CAPACITY: usize = 1024;

/// Interval between WebSocket Ping control frames.
pub const HEARTBEAT_INTERVAL: std::time::Duration = std::time::Duration::from_millis(2000);

/// Missed heartbeats after which the socket is terminated.
pub const MAX_MISSED_HEARTBEATS: u8 = 2;

/// Client-to-host frames.
#[derive(Clone, Debug, PartialEq)]
pub enum ClientFrame {
    /// Open one logical stream.
    Open {
        /// Logical stream identity.
        stream_id: String,
        /// Canonical endpoint.
        endpoint: String,
        /// Decoded carrier payload.
        payload: Option<Value>,
    },
    /// One client uplink item.
    Item {
        /// Logical stream identity.
        stream_id: String,
        /// Item value (absent means JSON `undefined`).
        value: Option<Value>,
    },
    /// Half-close the uplink.
    End {
        /// Logical stream identity.
        stream_id: String,
    },
    /// Cancel the logical stream.
    Cancel {
        /// Logical stream identity.
        stream_id: String,
    },
}

/// Host-to-client frames.
#[derive(Clone, Debug, PartialEq)]
pub enum ServerFrame {
    /// One downlink item.
    Item {
        /// Logical stream identity.
        stream_id: String,
        /// Item value (absent means JSON `undefined`).
        value: Option<Value>,
    },
    /// The stream failed; this is its terminal frame.
    Error {
        /// Logical stream identity.
        stream_id: String,
        /// Carrier-safe failure fields.
        failure: RpcFailure,
    },
    /// The stream ended normally.
    End {
        /// Logical stream identity.
        stream_id: String,
    },
}

impl ServerFrame {
    /// Text form of one frame, exactly as it is written to the socket.
    #[must_use]
    pub fn to_text(&self) -> String {
        let value = match self {
            Self::Item { stream_id, value } => match value {
                Some(value) => json!({ "type": "item", "streamId": stream_id, "value": value }),
                None => json!({ "type": "item", "streamId": stream_id }),
            },
            Self::Error { stream_id, failure } => json!({
                "type": "error",
                "streamId": stream_id,
                "error": failure.to_wire(),
            }),
            Self::End { stream_id } => json!({ "type": "end", "streamId": stream_id }),
        };
        value.to_string()
    }
}

/// Parse one client text message.
///
/// # Errors
///
/// Returns the oracle's message text when the frame is not JSON, is not an
/// object, or does not match one of the four frame types exactly.
pub fn parse_client_frame(text: &str) -> Result<ClientFrame, String> {
    let decoded: Value = serde_json::from_str(text)
        .map_err(|_| "api gateway: Remote stream message is not JSON".to_owned())?;
    let Some(object) = decoded.as_object() else {
        return Err("api gateway: Remote stream message must be an object".to_owned());
    };
    let invalid = || "api gateway: invalid Remote stream client message".to_owned();
    let stream_id = object.get("streamId").and_then(Value::as_str);
    match object.get("type").and_then(Value::as_str) {
        Some("open") => {
            let stream_id = stream_id.ok_or_else(invalid)?;
            let endpoint = object.get("endpoint").and_then(Value::as_str);
            if !exact_keys(object, &["type", "streamId", "endpoint", "payload"]) {
                return Err(invalid());
            }
            let Some(endpoint) = endpoint else {
                return Err(invalid());
            };
            if stream_id.is_empty() || endpoint.is_empty() {
                return Err(invalid());
            }
            Ok(ClientFrame::Open {
                stream_id: stream_id.to_owned(),
                endpoint: endpoint.to_owned(),
                payload: object.get("payload").cloned(),
            })
        }
        Some("item") => {
            let stream_id = stream_id.ok_or_else(invalid)?;
            if stream_id.is_empty()
                || !(exact_keys(object, &["type", "streamId"])
                    || exact_keys(object, &["type", "streamId", "value"]))
            {
                return Err(invalid());
            }
            Ok(ClientFrame::Item {
                stream_id: stream_id.to_owned(),
                value: object.get("value").cloned(),
            })
        }
        Some("end") => {
            let stream_id = stream_id.ok_or_else(invalid)?;
            if stream_id.is_empty() || !exact_keys(object, &["type", "streamId"]) {
                return Err(invalid());
            }
            Ok(ClientFrame::End {
                stream_id: stream_id.to_owned(),
            })
        }
        Some("cancel") => {
            let stream_id = stream_id.ok_or_else(invalid)?;
            if stream_id.is_empty() || !exact_keys(object, &["type", "streamId"]) {
                return Err(invalid());
            }
            Ok(ClientFrame::Cancel {
                stream_id: stream_id.to_owned(),
            })
        }
        _ => Err(invalid()),
    }
}

fn exact_keys(object: &Map<String, Value>, expected: &[&str]) -> bool {
    object.len() == expected.len() && expected.iter().all(|key| object.contains_key(*key))
}

/// One event this host published for a Session.
#[derive(Clone, Debug, PartialEq)]
pub struct SessionEventNotice {
    /// Session that owns the event.
    pub session_id: String,
    /// The appended event.
    pub event: SessionEvent,
}

/// In-process feed of appended session events.
///
/// The agent loop and the session service publish here; every open follow
/// stream reads it. A slow subscriber observes
/// [`tokio::sync::broadcast::error::RecvError::Lagged`] and simply continues
/// from the newest event, exactly as a `session/follow` caller must re-read a
/// gap rather than replay it.
#[derive(Debug)]
pub struct EventHub {
    sender: broadcast::Sender<SessionEventNotice>,
}

impl Default for EventHub {
    fn default() -> Self {
        let (sender, _receiver) = broadcast::channel(EVENT_CHANNEL_CAPACITY);
        Self { sender }
    }
}

impl EventHub {
    /// Create one hub.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Publish one appended event.
    pub fn publish(&self, notice: SessionEventNotice) {
        let _ = self.sender.send(notice);
    }

    /// Subscribe to later events.
    #[must_use]
    pub fn subscribe(&self) -> broadcast::Receiver<SessionEventNotice> {
        self.sender.subscribe()
    }
}

/// One pending forwarded Remote event.
#[derive(Clone, Debug, PartialEq)]
pub struct PendingEvent {
    /// Client generations the event was delivered to; an answer from any one
    /// settles it, exactly as the oracle broadcasts a waterfall to every
    /// answering Client.
    pub client_ids: Vec<String>,
    /// Correlation id of the pending event.
    pub event_id: String,
    /// Original Cordis event name.
    pub event: String,
    /// Agent identity the event is scoped to.
    pub agent_id: String,
    /// Request object carried to the client.
    pub request: Value,
}

impl PendingEvent {
    /// `waterfall` frame the client answers.
    #[must_use]
    pub fn to_frame(&self) -> Value {
        json!({
            "type": "waterfall",
            "event": self.event,
            "eventId": self.event_id,
            "agentId": self.agent_id,
            "request": self.request,
        })
    }
}

/// One client's answer to a pending forwarded event.
#[derive(Clone, Debug, PartialEq)]
pub struct EventOutcome {
    /// The client generation that answered.
    pub client_id: String,
    /// The event being answered.
    pub event_id: String,
    /// `result` with an optional JSON value, `next` to delegate, or a rejection.
    pub outcome: OutcomeKind,
}

/// The three outcome kinds the client may send.
#[derive(Clone, Debug, PartialEq)]
pub enum OutcomeKind {
    /// Delegate to the next host listener.
    Next,
    /// Claim the event with this value.
    Result(Option<Value>),
    /// The client rejected the event.
    Rejected(RpcFailure),
}

/// A live `$events` client generation.
#[derive(Clone, Debug)]
pub struct EventClient {
    /// Generation identity.
    pub client_id: String,
    /// Logical stream the generation's frames ride.
    pub stream_id: String,
    /// Channel delivering frames to this generation.
    pub sender: tokio::sync::mpsc::UnboundedSender<Value>,
}

/// The forwarded-event hub: one client generation table and its pending events.
#[derive(Debug, Default)]
pub struct RemoteEvents {
    clients: Mutex<HashMap<String, EventClient>>,
    pending: Mutex<HashMap<String, PendingEvent>>,
    waiters: Mutex<HashMap<String, tokio::sync::oneshot::Sender<OutcomeKind>>>,
    next_id: AtomicU64,
}

impl RemoteEvents {
    /// Host account home, published with every established client generation.
    #[must_use]
    pub fn home(&self) -> String {
        std::env::var("USERPROFILE")
            .or_else(|_| std::env::var("HOME"))
            .unwrap_or_default()
    }

    /// Register one client generation and return its `ready` frame.
    ///
    /// Every later frame for this generation (a forwarded `waterfall` and its
    /// `cancel`) is written as an `item` frame on `stream_id`.
    pub fn open(
        &self,
        stream_id: &str,
        sender: tokio::sync::mpsc::UnboundedSender<Value>,
    ) -> Value {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed) + 1;
        let client_id = format!("client-{id}");
        let client = EventClient {
            client_id: client_id.clone(),
            stream_id: stream_id.to_owned(),
            sender,
        };
        self.clients
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(client_id.clone(), client.clone());
        // A generation that opens after a waterfall was requested still has to
        // see it: the oracle replays every pending event to a new client.
        let mut pending = self
            .pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for event in pending.values_mut() {
            event.client_ids.push(client_id.clone());
            let _ = client.sender.send(json!({
                "type": "item",
                "streamId": client.stream_id,
                "value": event.to_frame(),
            }));
        }
        drop(pending);
        json!({
            "type": "ready",
            "clientId": client_id,
            "host": { "home": self.home() },
        })
    }

    /// Remove one client generation.
    pub fn close(&self, client_id: &str) {
        self.clients
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(client_id);
        let abandoned: Vec<String> = {
            let mut pending = self
                .pending
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let abandoned: Vec<String> = pending
                .values_mut()
                .filter_map(|pending| {
                    pending.client_ids.retain(|id| id != client_id);
                    pending
                        .client_ids
                        .is_empty()
                        .then(|| pending.event_id.clone())
                })
                .collect();
            for event_id in &abandoned {
                pending.remove(event_id);
            }
            abandoned
        };
        let mut waiters = self
            .waiters
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for event_id in abandoned {
            waiters.remove(&event_id);
        }
    }

    /// Forward one Host emit event to every connected client generation.
    pub fn emit(&self, event: &str, args: Vec<Value>) {
        let frame = json!({ "type": "emit", "event": event, "args": args });
        let clients: Vec<EventClient> = self
            .clients
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .values()
            .cloned()
            .collect();
        for client in clients {
            let _ = client.sender.send(json!({
                "type": "item",
                "streamId": client.stream_id,
                "value": frame.clone(),
            }));
        }
    }

    /// Request one decision from the connected client.
    ///
    /// Returns the correlation id and a receiver that settles with the client's
    /// [`OutcomeKind`]; the receiver yields `None` when no client is connected,
    /// which a caller must treat as the fail-closed `unavailable` outcome.
    #[must_use]
    pub fn request(
        &self,
        event: &str,
        agent_id: &str,
        request: Value,
    ) -> (String, tokio::sync::oneshot::Receiver<OutcomeKind>) {
        let event_id = format!("event-{}", self.next_id.fetch_add(1, Ordering::Relaxed) + 1);
        let (done_sender, done_receiver) = tokio::sync::oneshot::channel();
        let clients: Vec<EventClient> = {
            let clients = self
                .clients
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            clients.values().cloned().collect()
        };
        if clients.is_empty() {
            return (event_id, done_receiver);
        }
        let pending = PendingEvent {
            client_ids: clients
                .iter()
                .map(|client| client.client_id.clone())
                .collect(),
            event_id: event_id.clone(),
            event: event.to_owned(),
            agent_id: agent_id.to_owned(),
            request,
        };
        let frame = pending.to_frame();
        self.pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(event_id.clone(), pending);
        self.waiters
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(event_id.clone(), done_sender);
        for client in &clients {
            let _ = client.sender.send(json!({
                "type": "item",
                "streamId": client.stream_id,
                "value": frame.clone(),
            }));
        }
        (event_id, done_receiver)
    }

    /// Apply one client answer.
    ///
    /// # Errors
    ///
    /// Returns the oracle's failure when the result belongs to another client
    /// generation.
    pub fn resolve(&self, outcome: &EventOutcome) -> Result<(), RpcFailure> {
        let mut pending = self
            .pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(event) = pending.get(&outcome.event_id) else {
            return Ok(());
        };
        if !event.client_ids.contains(&outcome.client_id) {
            return Err(RpcFailure::gateway(
                "gateway/interactions-forbidden",
                EVENT_RESULT_ENDPOINT,
                "Remote event result belongs to another Peer",
            ));
        }
        pending.remove(&outcome.event_id);
        let waiter = self
            .waiters
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&outcome.event_id);
        if let Some(waiter) = waiter {
            let _ = waiter.send(outcome.outcome.clone());
        }
        Ok(())
    }

    /// Number of pending forwarded events.
    #[must_use]
    pub fn pending_count(&self) -> usize {
        self.pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .len()
    }

    /// Pending event names for one session-independent read.
    #[must_use]
    pub fn pending_events(&self) -> Vec<PendingEvent> {
        self.pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .values()
            .cloned()
            .collect()
    }
}

/// Parse one `$events/result` payload (`args` already decoded).
///
/// # Errors
///
/// Returns the oracle's `api gateway: invalid Remote event result` diagnostic
/// for any shape the client may not send.
pub fn parse_event_result(args: &Map<String, Value>) -> Result<EventOutcome, RpcFailure> {
    let invalid = || {
        RpcFailure::new(
            "gateway/internal",
            "api gateway: invalid Remote event result",
            json!({}),
        )
    };
    let client_id = args
        .get("clientId")
        .and_then(Value::as_str)
        .ok_or_else(invalid)?;
    let event_id = args
        .get("eventId")
        .and_then(Value::as_str)
        .ok_or_else(invalid)?;
    let outcome = args
        .get("outcome")
        .and_then(Value::as_object)
        .ok_or_else(invalid)?;
    if client_id.is_empty() || event_id.is_empty() {
        return Err(invalid());
    }
    let kind = outcome
        .get("kind")
        .and_then(Value::as_str)
        .ok_or_else(invalid)?;
    let outcome_kind = match kind {
        "next" => {
            if outcome.len() != 1 {
                return Err(invalid());
            }
            OutcomeKind::Next
        }
        "result" => {
            if outcome.len() > 2 || (outcome.len() == 2 && !outcome.contains_key("value")) {
                return Err(invalid());
            }
            OutcomeKind::Result(outcome.get("value").cloned())
        }
        "rejected" => {
            if outcome.len() != 2 || !outcome.contains_key("error") {
                return Err(invalid());
            }
            let error = outcome
                .get("error")
                .and_then(Value::as_object)
                .ok_or_else(invalid)?;
            let name = error.get("name").and_then(Value::as_str).unwrap_or("Error");
            let message = error
                .get("message")
                .and_then(Value::as_str)
                .ok_or_else(invalid)?;
            OutcomeKind::Rejected(RpcFailure::new(
                error.get("code").and_then(Value::as_str).unwrap_or(name),
                message,
                error.get("details").cloned().unwrap_or_else(|| json!({})),
            ))
        }
        _ => return Err(invalid()),
    };
    Ok(EventOutcome {
        client_id: client_id.to_owned(),
        event_id: event_id.to_owned(),
        outcome: outcome_kind,
    })
}

/// How an open stream continues after its opening frames.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Live {
    /// End the stream after the opening frames.
    Closed,
    /// Deliver the events of one Session after `cursor`.
    Session {
        /// Addressed Session.
        session_id: String,
        /// First event sequence the stream still needs.
        cursor: u64,
        /// Whether a turn is running at the opening cut.
        running: bool,
    },
    /// Deliver the whole passive state after every Session event.
    SessionState {
        /// Addressed Session.
        session_id: String,
        /// Whether a turn is running at the opening cut.
        running: bool,
    },
    /// Deliver forwarded events from the hub.
    Events {
        /// Client generation that owns the stream.
        client_id: String,
    },
    /// Never ends on its own; the client cancels it.
    Forever,
}

/// Frame for one appended session event on a follow stream.
#[must_use]
pub fn event_frame(event: &SessionEvent) -> Value {
    json!({ "type": "event", "event": wire_event(event) })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_every_client_frame_shape() {
        assert_eq!(
            parse_client_frame(
                r#"{"type":"open","streamId":"s","endpoint":"session/follow","payload":{"args":{}}}"#
            )
            .expect("open"),
            ClientFrame::Open {
                stream_id: "s".to_owned(),
                endpoint: "session/follow".to_owned(),
                payload: Some(json!({ "args": {} })),
            }
        );
        assert_eq!(
            parse_client_frame(r#"{"type":"item","streamId":"s","value":1}"#).expect("item"),
            ClientFrame::Item {
                stream_id: "s".to_owned(),
                value: Some(json!(1)),
            }
        );
        assert_eq!(
            parse_client_frame(r#"{"type":"item","streamId":"s"}"#).expect("item"),
            ClientFrame::Item {
                stream_id: "s".to_owned(),
                value: None,
            }
        );
        assert_eq!(
            parse_client_frame(r#"{"type":"end","streamId":"s"}"#).expect("end"),
            ClientFrame::End {
                stream_id: "s".to_owned(),
            }
        );
        assert_eq!(
            parse_client_frame(r#"{"type":"cancel","streamId":"s"}"#).expect("cancel"),
            ClientFrame::Cancel {
                stream_id: "s".to_owned(),
            }
        );
    }

    #[test]
    fn pins_the_oracle_parse_diagnostics() {
        assert_eq!(
            parse_client_frame("{").expect_err("json"),
            "api gateway: Remote stream message is not JSON"
        );
        assert_eq!(
            parse_client_frame("[]").expect_err("object"),
            "api gateway: Remote stream message must be an object"
        );
        assert_eq!(
            parse_client_frame(r#"{"type":"open","streamId":"s","endpoint":"e"}"#)
                .expect_err("payload"),
            "api gateway: invalid Remote stream client message"
        );
        assert_eq!(
            parse_client_frame(r#"{"type":"open","streamId":"","endpoint":"e","payload":1}"#)
                .expect_err("id"),
            "api gateway: invalid Remote stream client message"
        );
        assert_eq!(
            parse_client_frame(r#"{"type":"nope","streamId":"s"}"#).expect_err("type"),
            "api gateway: invalid Remote stream client message"
        );
    }

    #[test]
    fn renders_server_frames_exactly() {
        assert_eq!(
            ServerFrame::Item {
                stream_id: "s".to_owned(),
                value: Some(json!({"a": 1})),
            }
            .to_text(),
            r#"{"type":"item","streamId":"s","value":{"a":1}}"#
        );
        assert_eq!(
            ServerFrame::Item {
                stream_id: "s".to_owned(),
                value: None,
            }
            .to_text(),
            r#"{"type":"item","streamId":"s"}"#
        );
        assert_eq!(
            ServerFrame::End {
                stream_id: "s".to_owned(),
            }
            .to_text(),
            r#"{"type":"end","streamId":"s"}"#
        );
        assert_eq!(
            ServerFrame::Error {
                stream_id: "s".to_owned(),
                failure: RpcFailure::gateway(
                    "gateway/invocation-unavailable",
                    "nope/nothing",
                    "no active Remote method exports this endpoint",
                ),
            }
            .to_text(),
            r#"{"type":"error","streamId":"s","error":{"code":"gateway/invocation-unavailable","message":"typert gateway: nope/nothing: no active Remote method exports this endpoint","details":{"endpoint":"nope/nothing"}}}"#
        );
    }

    #[test]
    fn parses_event_results_and_their_failures() {
        let args = json!({
            "clientId": "c-1",
            "eventId": "e-1",
            "outcome": { "kind": "result", "value": "allowed-once" },
        });
        assert_eq!(
            parse_event_result(args.as_object().expect("object")).expect("result"),
            EventOutcome {
                client_id: "c-1".to_owned(),
                event_id: "e-1".to_owned(),
                outcome: OutcomeKind::Result(Some(json!("allowed-once"))),
            }
        );
        let next = json!({
            "clientId": "c-1",
            "eventId": "e-1",
            "outcome": { "kind": "next" },
        });
        assert_eq!(
            parse_event_result(next.as_object().expect("object"))
                .expect("next")
                .outcome,
            OutcomeKind::Next
        );
        let broken = json!({ "clientId": "c-1" });
        let failure = parse_event_result(broken.as_object().expect("object")).expect_err("broken");
        assert_eq!(failure.message, "api gateway: invalid Remote event result");
    }

    #[tokio::test]
    async fn forwards_host_emit_frames_to_every_client() {
        let events = RemoteEvents::default();
        let (sender, mut receiver) = tokio::sync::mpsc::unbounded_channel();
        events.open("events", sender);
        events.emit("api-session/status", vec![json!("s-1"), json!(true)]);
        let frame = receiver.try_recv().expect("frame");
        assert_eq!(frame["type"], "item");
        assert_eq!(frame["value"]["type"], "emit");
        assert_eq!(frame["value"]["event"], "api-session/status");
        assert_eq!(frame["value"]["args"], json!(["s-1", true]));
    }

    #[tokio::test]
    async fn broadcasts_pending_events_to_every_generation_and_late_openers() {
        let events = RemoteEvents::default();
        let (first_sender, mut first) = tokio::sync::mpsc::unbounded_channel();
        let first_id = events.open("first", first_sender)["clientId"]
            .as_str()
            .expect("id")
            .to_owned();
        let (second_sender, mut second) = tokio::sync::mpsc::unbounded_channel();
        let second_id = events.open("second", second_sender)["clientId"]
            .as_str()
            .expect("id")
            .to_owned();

        let (event_id, waiter) =
            events.request("approval/request", "agent-1", json!({ "toolName": "bash" }));
        for receiver in [&mut first, &mut second] {
            let frame = receiver.try_recv().expect("frame");
            assert_eq!(frame["value"]["type"], "waterfall");
            assert_eq!(frame["value"]["eventId"], event_id.as_str());
        }

        let (late_sender, mut late) = tokio::sync::mpsc::unbounded_channel();
        events.open("late", late_sender);
        let replayed = late.try_recv().expect("replayed frame");
        assert_eq!(replayed["value"]["eventId"], event_id.as_str());
        assert_eq!(events.pending_events()[0].client_ids.len(), 3);

        events
            .resolve(&EventOutcome {
                client_id: second_id,
                event_id: event_id.clone(),
                outcome: OutcomeKind::Result(Some(json!({ "decision": "allow" }))),
            })
            .expect("resolve");
        assert_eq!(
            waiter.await.expect("outcome"),
            OutcomeKind::Result(Some(json!({ "decision": "allow" })))
        );
        assert_eq!(events.pending_count(), 0);
        assert!(
            events
                .resolve(&EventOutcome {
                    client_id: first_id,
                    event_id,
                    outcome: OutcomeKind::Next,
                })
                .is_ok()
        );
    }
}
