//! The `messageFeedback` Remote namespace.
//!
//! Ports `packages/feedback/message-feedback`: `put`/`delete` write
//! `feedback/message-put`/`feedback/message-delete` log-only events after a
//! version check, and `list` derives the current items. Business failures are
//! `{ok:false,error}` values, not RPC failures (D-137).

use std::collections::HashMap;

use serde_json::{Map, Value, json};

use crate::rpc::{MethodSpec, RpcFailure};
use crate::sessions::SessionSource;
use dsh_session::SessionEvent;

/// The maximum accepted UTF-8 note size (`maxNoteBytes: 8192`).
pub const MESSAGE_FEEDBACK_MAX_NOTE_BYTES: usize = 8192;

/// The `messageFeedback` methods this host implements.
pub const MESSAGE_FEEDBACK_METHODS: &[MethodSpec] = &[
    MethodSpec {
        endpoint: "messageFeedback/list",
        parameters: &["request"],
        required: &["request"],
        stream: false,
    },
    MethodSpec {
        endpoint: "messageFeedback/put",
        parameters: &["request"],
        required: &["request"],
        stream: false,
    },
    MethodSpec {
        endpoint: "messageFeedback/delete",
        parameters: &["request"],
        required: &["request"],
        stream: false,
    },
];

/// The stateless feedback service over the Session source.
#[derive(Clone, Debug, Default)]
pub struct MessageFeedbackApi;

struct CurrentItems {
    order: Vec<String>,
    items: HashMap<String, Value>,
}

fn current_items(events: &[SessionEvent], session_id: &str) -> CurrentItems {
    let mut current = CurrentItems {
        order: Vec::new(),
        items: HashMap::new(),
    };
    for event in events {
        match event.event_type.as_str() {
            "feedback/message-put" => {
                if event.data.get("sessionId").and_then(Value::as_str) != Some(session_id) {
                    continue;
                }
                let Some(item) = event.data.get("item").filter(|item| item.is_object()) else {
                    continue;
                };
                let Some(message_id) = item.get("messageId").and_then(Value::as_str) else {
                    continue;
                };
                if !current.items.contains_key(message_id) {
                    current.order.push(message_id.to_owned());
                }
                current.items.insert(message_id.to_owned(), item.clone());
            }
            "feedback/message-delete" => {
                if event.data.get("sessionId").and_then(Value::as_str) != Some(session_id) {
                    continue;
                }
                let Some(message_id) = event.data.get("messageId").and_then(Value::as_str) else {
                    continue;
                };
                current.items.remove(message_id);
                current.order.retain(|id| id != message_id);
            }
            _ => {}
        }
    }
    current
}

fn current_values(current: &CurrentItems) -> Vec<Value> {
    current
        .order
        .iter()
        .filter_map(|id| current.items.get(id).cloned())
        .collect()
}

fn assistant_message_id(event: &SessionEvent) -> Option<String> {
    if event.event_type != "assistant/message" {
        return None;
    }
    event
        .data
        .get("message")
        .and_then(|message| message.get("id"))
        .or_else(|| event.data.get("id"))
        .and_then(Value::as_str)
        .map(str::to_owned)
}

fn rejected(error: Value) -> Value {
    json!({ "ok": false, "error": error })
}

fn success(value: Value) -> Value {
    json!({ "ok": true, "value": value })
}

fn now_millis() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |duration| duration.as_millis() as u64)
}

impl MessageFeedbackApi {
    /// Dispatch one `messageFeedback` endpoint.
    ///
    /// # Errors
    ///
    /// A malformed payload or an unknown endpoint.
    pub fn call(
        &self,
        sessions: &dyn SessionSource,
        endpoint: &str,
        args: &Map<String, Value>,
    ) -> Result<Value, RpcFailure> {
        let request = args
            .get("request")
            .and_then(Value::as_object)
            .ok_or_else(|| {
                RpcFailure::gateway(
                    "gateway/arguments-invalid",
                    endpoint,
                    "args field \"request\" must be a plain object",
                )
            })?;
        let session_id = request
            .get("sessionId")
            .and_then(Value::as_str)
            .ok_or_else(|| {
                RpcFailure::gateway(
                    "gateway/arguments-invalid",
                    endpoint,
                    "request field \"sessionId\" must be a string",
                )
            })?;
        match endpoint {
            "messageFeedback/list" => {
                let Ok(artifact) = sessions.artifact(session_id) else {
                    return Ok(rejected(json!({
                        "code": "session-not-found",
                        "sessionId": session_id,
                    })));
                };
                let current = current_items(&artifact.events, session_id);
                Ok(success(json!({ "items": current_values(&current) })))
            }
            "messageFeedback/put" => self.put(sessions, session_id, request),
            "messageFeedback/delete" => self.delete(sessions, session_id, request),
            other => Err(RpcFailure::gateway(
                "gateway/invocation-unavailable",
                other,
                "no active Remote method exports this endpoint",
            )),
        }
    }

    fn put(
        &self,
        sessions: &dyn SessionSource,
        session_id: &str,
        request: &Map<String, Value>,
    ) -> Result<Value, RpcFailure> {
        let Some(note) = request.get("note").and_then(Value::as_str) else {
            return self.put_inner(sessions, session_id, request, None);
        };
        if note.trim().is_empty() {
            return Ok(rejected(json!({ "code": "note-blank" })));
        }
        let actual_bytes = note.len();
        if actual_bytes > MESSAGE_FEEDBACK_MAX_NOTE_BYTES {
            return Ok(rejected(json!({
                "code": "note-too-large",
                "maxBytes": MESSAGE_FEEDBACK_MAX_NOTE_BYTES,
                "actualBytes": actual_bytes,
            })));
        }
        self.put_inner(sessions, session_id, request, Some(note.to_owned()))
    }

    fn put_inner(
        &self,
        sessions: &dyn SessionSource,
        session_id: &str,
        request: &Map<String, Value>,
        note: Option<String>,
    ) -> Result<Value, RpcFailure> {
        let Ok(artifact) = sessions.artifact(session_id) else {
            return Ok(rejected(json!({
                "code": "session-not-found",
                "sessionId": session_id,
            })));
        };
        let message_id = request
            .get("messageId")
            .and_then(Value::as_str)
            .ok_or_else(|| {
                RpcFailure::gateway(
                    "gateway/arguments-invalid",
                    "messageFeedback/put",
                    "request field \"messageId\" must be a string",
                )
            })?;
        if !artifact
            .events
            .iter()
            .any(|event| assistant_message_id(event).as_deref() == Some(message_id))
        {
            return Ok(rejected(json!({
                "code": "target-not-found",
                "sessionId": session_id,
                "messageId": message_id,
            })));
        }
        let rating = request
            .get("rating")
            .and_then(Value::as_str)
            .ok_or_else(|| {
                RpcFailure::gateway(
                    "gateway/arguments-invalid",
                    "messageFeedback/put",
                    "request field \"rating\" must be a string",
                )
            })?;
        if !matches!(rating, "positive" | "negative") {
            return Err(RpcFailure::gateway(
                "gateway/arguments-invalid",
                "messageFeedback/put",
                "request field \"rating\" must be positive or negative",
            ));
        }
        let if_version = match request.get("ifVersion") {
            None | Some(Value::Null) => None,
            Some(Value::String(version)) => Some(version.clone()),
            Some(_) => {
                return Err(RpcFailure::gateway(
                    "gateway/arguments-invalid",
                    "messageFeedback/put",
                    "request field \"ifVersion\" must be a string or null",
                ));
            }
        };
        let category = request.get("category").and_then(Value::as_str);
        let current = current_items(&artifact.events, session_id);
        let existing = current.items.get(message_id).cloned();
        let existing_version = existing
            .as_ref()
            .and_then(|item| item.get("version"))
            .and_then(Value::as_str)
            .map(str::to_owned);
        if if_version != existing_version {
            return Ok(rejected(json!({
                "code": "version-conflict",
                "current": existing,
            })));
        }
        if let Some(existing) = &existing {
            let same = existing.get("rating").and_then(Value::as_str) == Some(rating)
                && existing.get("note").and_then(Value::as_str) == note.as_deref()
                && existing.get("category").and_then(Value::as_str) == category;
            if same {
                return Ok(success(existing.clone()));
            }
        }
        let now = now_millis();
        let created_at = existing
            .as_ref()
            .and_then(|item| item.get("createdAt"))
            .and_then(Value::as_u64)
            .unwrap_or(now);
        let updated_at = existing
            .as_ref()
            .and_then(|item| item.get("updatedAt"))
            .and_then(Value::as_u64)
            .map_or(now, |previous| now.max(previous));
        let mut item = json!({
            "messageId": message_id,
            "rating": rating,
            "version": uuid::Uuid::new_v4().to_string(),
            "createdAt": created_at,
            "updatedAt": updated_at,
        });
        if let Some(note) = &note {
            item["note"] = json!(note);
        }
        if let Some(category) = category {
            item["category"] = json!(category);
        }
        sessions
            .append_event(
                session_id,
                "feedback/message-put",
                json!({ "sessionId": session_id, "item": item }),
            )
            .map_err(RpcFailure::from)?;
        Ok(success(item))
    }

    fn delete(
        &self,
        sessions: &dyn SessionSource,
        session_id: &str,
        request: &Map<String, Value>,
    ) -> Result<Value, RpcFailure> {
        let Ok(artifact) = sessions.artifact(session_id) else {
            return Ok(rejected(json!({
                "code": "session-not-found",
                "sessionId": session_id,
            })));
        };
        let message_id = request
            .get("messageId")
            .and_then(Value::as_str)
            .ok_or_else(|| {
                RpcFailure::gateway(
                    "gateway/arguments-invalid",
                    "messageFeedback/delete",
                    "request field \"messageId\" must be a string",
                )
            })?;
        let current = current_items(&artifact.events, session_id);
        let existing = current.items.get(message_id).cloned();
        if let Some(existing) = &existing {
            let if_version = request.get("ifVersion").and_then(Value::as_str);
            if if_version != existing.get("version").and_then(Value::as_str) {
                return Ok(rejected(json!({
                    "code": "version-conflict",
                    "current": existing,
                })));
            }
            sessions
                .append_event(
                    session_id,
                    "feedback/message-delete",
                    json!({ "sessionId": session_id, "messageId": message_id }),
                )
                .map_err(RpcFailure::from)?;
        }
        Ok(success(json!({ "absent": true })))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sessions::MemorySessions;
    use dsh_session::{SessionArtifact, SessionHeader};
    use dsh_types::SessionId;

    fn fixture() -> MemorySessions {
        let sessions = MemorySessions::new();
        let mut header = SessionHeader::new(SessionId::new("s-1"), 1);
        header.cwd = Some("/tmp".to_owned());
        sessions.insert(SessionArtifact {
            header,
            inherited_event_count: None,
            events: Vec::new(),
        });
        sessions
            .append_event(
                "s-1",
                "assistant/message",
                json!({ "message": { "id": "m-1", "content": [] } }),
            )
            .expect("assistant");
        sessions
    }

    fn args(value: Value) -> Map<String, Value> {
        value.as_object().cloned().unwrap_or_default()
    }

    #[test]
    fn puts_lists_and_deletes_feedback() {
        let sessions = fixture();
        let api = MessageFeedbackApi;
        let put = api
            .call(
                &sessions,
                "messageFeedback/put",
                &args(json!({ "request": {
                    "sessionId": "s-1",
                    "messageId": "m-1",
                    "rating": "positive",
                    "note": "great",
                    "ifVersion": null,
                } })),
            )
            .expect("put");
        assert_eq!(put["ok"], true);
        let version = put["value"]["version"]
            .as_str()
            .expect("version")
            .to_owned();

        let listed = api
            .call(
                &sessions,
                "messageFeedback/list",
                &args(json!({ "request": { "sessionId": "s-1" } })),
            )
            .expect("list");
        assert_eq!(listed["value"]["items"][0]["messageId"], "m-1");
        assert_eq!(listed["value"]["items"][0]["note"], "great");

        let conflict = api
            .call(
                &sessions,
                "messageFeedback/put",
                &args(json!({ "request": {
                    "sessionId": "s-1",
                    "messageId": "m-1",
                    "rating": "negative",
                    "ifVersion": "wrong",
                } })),
            )
            .expect("conflict");
        assert_eq!(conflict["ok"], false);
        assert_eq!(conflict["error"]["code"], "version-conflict");
        assert_eq!(conflict["error"]["current"]["messageId"], "m-1");

        let deleted = api
            .call(
                &sessions,
                "messageFeedback/delete",
                &args(json!({ "request": {
                    "sessionId": "s-1",
                    "messageId": "m-1",
                    "ifVersion": version,
                } })),
            )
            .expect("delete");
        assert_eq!(deleted["value"]["absent"], true);
        let empty = api
            .call(
                &sessions,
                "messageFeedback/list",
                &args(json!({ "request": { "sessionId": "s-1" } })),
            )
            .expect("list");
        assert_eq!(empty["value"]["items"], json!([]));
    }

    #[test]
    fn validates_notes_targets_and_sessions() {
        let sessions = fixture();
        let api = MessageFeedbackApi;
        let blank = api
            .call(
                &sessions,
                "messageFeedback/put",
                &args(json!({ "request": {
                    "sessionId": "s-1",
                    "messageId": "m-1",
                    "rating": "positive",
                    "note": "   ",
                    "ifVersion": null,
                } })),
            )
            .expect("blank");
        assert_eq!(blank["error"]["code"], "note-blank");
        let large = api
            .call(
                &sessions,
                "messageFeedback/put",
                &args(json!({ "request": {
                    "sessionId": "s-1",
                    "messageId": "m-1",
                    "rating": "positive",
                    "note": "x".repeat(MESSAGE_FEEDBACK_MAX_NOTE_BYTES + 1),
                    "ifVersion": null,
                } })),
            )
            .expect("large");
        assert_eq!(large["error"]["code"], "note-too-large");
        let target = api
            .call(
                &sessions,
                "messageFeedback/put",
                &args(json!({ "request": {
                    "sessionId": "s-1",
                    "messageId": "missing",
                    "rating": "positive",
                    "ifVersion": null,
                } })),
            )
            .expect("target");
        assert_eq!(target["error"]["code"], "target-not-found");
        let session = api
            .call(
                &sessions,
                "messageFeedback/list",
                &args(json!({ "request": { "sessionId": "missing" } })),
            )
            .expect("session");
        assert_eq!(session["error"]["code"], "session-not-found");
    }
}
