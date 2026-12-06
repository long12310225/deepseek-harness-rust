//! Small Session-addressed namespaces: `sessionFeedback`, `agentTeams`, and
//! `toolResults` (D-145).
//!
//! * `sessionFeedback/record` appends a `feedback/record` event.
//! * `agentTeams/setEnabled` appends `team/mode` when the value changes.
//! * `toolResults/watch` streams `{available:false}` because the host never
//!   indexes tool results.

use std::time::Duration;

use serde_json::{Map, Value, json};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::rpc::{MethodSpec, RpcFailure};
use crate::sessions::SessionSource;

/// The small-namespace methods this host implements.
pub const MISC_METHODS: &[MethodSpec] = &[
    MethodSpec {
        endpoint: "sessionFeedback/record",
        parameters: &["request"],
        required: &["request"],
        stream: false,
    },
    MethodSpec {
        endpoint: "agentTeams/setEnabled",
        parameters: &["agentId", "enabled"],
        required: &["agentId", "enabled"],
        stream: false,
    },
    MethodSpec {
        endpoint: "toolResults/watch",
        parameters: &["request"],
        required: &["request"],
        stream: true,
    },
];

/// The small namespaces over the Session source.
#[derive(Clone, Debug, Default)]
pub struct MiscRemotesApi;

impl MiscRemotesApi {
    /// Dispatch one unary endpoint.
    ///
    /// # Errors
    ///
    /// A malformed request or unknown Session.
    pub fn call(
        &self,
        sessions: &dyn SessionSource,
        endpoint: &str,
        args: &Map<String, Value>,
    ) -> Result<Value, RpcFailure> {
        match endpoint {
            "sessionFeedback/record" => {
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
                if sessions.artifact(session_id).is_err() {
                    return Ok(json!({
                        "ok": false,
                        "error": { "code": "session-not-found", "sessionId": session_id },
                    }));
                }
                let mut data = Map::new();
                if let Some(text) = request.get("text").and_then(Value::as_str) {
                    let trimmed = text.trim();
                    if !trimmed.is_empty() {
                        data.insert("text".to_owned(), json!(trimmed));
                    }
                }
                if let Some(category) = request.get("category").and_then(Value::as_str) {
                    data.insert("category".to_owned(), json!(category));
                }
                sessions
                    .append_event(session_id, "feedback/record", Value::Object(data))
                    .map_err(RpcFailure::from)?;
                Ok(json!({ "ok": true, "value": { "recorded": true } }))
            }
            "agentTeams/setEnabled" => {
                let agent_id = args.get("agentId").and_then(Value::as_str).ok_or_else(|| {
                    RpcFailure::gateway(
                        "gateway/arguments-invalid",
                        endpoint,
                        "args field \"agentId\" must be a string",
                    )
                })?;
                let enabled = args
                    .get("enabled")
                    .and_then(Value::as_bool)
                    .ok_or_else(|| {
                        RpcFailure::gateway(
                            "gateway/arguments-invalid",
                            endpoint,
                            "args field \"enabled\" must be a boolean",
                        )
                    })?;
                let artifact = sessions.artifact(agent_id).map_err(|_| {
                    RpcFailure::new(
                        "gateway/bad-request",
                        format!("session \"{agent_id}\" is not live"),
                        json!({ "sessionId": agent_id }),
                    )
                })?;
                let current = artifact
                    .events
                    .iter()
                    .rev()
                    .find(|event| event.event_type == "team/mode")
                    .and_then(|event| event.data.get("enabled"))
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                if current != enabled {
                    sessions
                        .append_event(agent_id, "team/mode", json!({ "enabled": enabled }))
                        .map_err(RpcFailure::from)?;
                }
                Ok(Value::Null)
            }
            other => Err(RpcFailure::gateway(
                "gateway/invocation-unavailable",
                other,
                "no active Remote method exports this endpoint",
            )),
        }
    }

    /// Open the constant `toolResults/watch` stream.
    #[must_use]
    pub fn open_tool_results(
        &self,
        stream_id: &str,
        sender: &mpsc::UnboundedSender<Value>,
    ) -> CancellationToken {
        let cancellation = CancellationToken::new();
        let token = cancellation.clone();
        let sender = sender.clone();
        let stream_id = stream_id.to_owned();
        tokio::spawn(async move {
            if sender
                .send(json!({
                    "type": "item",
                    "streamId": stream_id,
                    "value": { "available": false },
                }))
                .is_err()
            {
                return;
            }
            loop {
                tokio::select! {
                    _ = token.cancelled() => {
                        let _ = sender.send(json!({ "type": "end", "streamId": stream_id }));
                        return;
                    }
                    _ = tokio::time::sleep(Duration::from_secs(3600)) => {}
                }
            }
        });
        cancellation
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sessions::{CreateSessionRequest, MemorySessions};

    fn sessions() -> (MemorySessions, String) {
        let sessions = MemorySessions::new();
        let created = sessions
            .create(&CreateSessionRequest {
                session_id: None,
                cwd: "/tmp".to_owned(),
                agent_preset: None,
            })
            .expect("create");
        (sessions, created.session_id)
    }

    fn args(value: Value) -> Map<String, Value> {
        value.as_object().cloned().unwrap_or_default()
    }

    #[test]
    fn records_session_feedback() {
        let (sessions, id) = sessions();
        let value = MiscRemotesApi
            .call(
                &sessions,
                "sessionFeedback/record",
                &args(json!({ "request": { "sessionId": id, "text": " good ", "category": "other" } })),
            )
            .expect("record");
        assert_eq!(value["ok"], true);
        assert_eq!(value["value"]["recorded"], true);
        let artifact = sessions.artifact(&id).expect("artifact");
        assert_eq!(artifact.events[0].event_type, "feedback/record");
        assert_eq!(artifact.events[0].data["text"], "good");
        let missing = MiscRemotesApi
            .call(
                &sessions,
                "sessionFeedback/record",
                &args(json!({ "request": { "sessionId": "missing" } })),
            )
            .expect("missing");
        assert_eq!(missing["error"]["code"], "session-not-found");
    }

    #[test]
    fn team_mode_toggles_once() {
        let (sessions, id) = sessions();
        for _ in 0..2 {
            MiscRemotesApi
                .call(
                    &sessions,
                    "agentTeams/setEnabled",
                    &args(json!({ "agentId": id, "enabled": true })),
                )
                .expect("enable");
        }
        let artifact = sessions.artifact(&id).expect("artifact");
        assert_eq!(artifact.events.len(), 1);
        assert_eq!(artifact.events[0].event_type, "team/mode");
        assert_eq!(artifact.events[0].data["enabled"], true);
        MiscRemotesApi
            .call(
                &sessions,
                "agentTeams/setEnabled",
                &args(json!({ "agentId": id, "enabled": false })),
            )
            .expect("disable");
        assert_eq!(sessions.artifact(&id).expect("artifact").events.len(), 2);
    }

    #[tokio::test]
    async fn tool_results_watch_is_unavailable() {
        let (sender, mut receiver) = mpsc::unbounded_channel();
        let cancellation = MiscRemotesApi.open_tool_results("tools-1", &sender);
        let value = receiver.recv().await.expect("frame");
        assert_eq!(value["value"], json!({ "available": false }));
        cancellation.cancel();
        let end = receiver.recv().await.expect("end");
        assert_eq!(end["type"], "end");
    }
}
