//! File-triggered approval probe for the browser suite.
//!
//! The web host owns the forwarded-event hub (`RemoteEvents`), but nothing in
//! this host composes an agent approval gate, so a browser test cannot make a
//! real turn ask for approval. This probe exercises the channel the UI's
//! approval dialog would use: the test writes `approval-request.json` in the
//! fixture home, the probe publishes that request as a `waterfall` frame on the
//! open `$events` stream, and it writes the client's answer to
//! `approval-result.json`. A round-trip that completes here is exactly the
//! transport the dialog sits on; a missing answer reports the timeout the
//! fail-closed policy would treat as unavailable.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use dsh_web::{OutcomeKind, RemoteEvents};
use serde_json::{Value, json};

/// File the test writes to ask the probe for one forwarded event.
pub const REQUEST_FILE: &str = "approval-request.json";

/// File the probe writes with the client's answer.
pub const RESULT_FILE: &str = "approval-result.json";

/// How long the probe waits for the browser to answer.
const ANSWER_TIMEOUT: Duration = Duration::from_secs(30);

/// How often the probe looks for a new request file.
const POLL_INTERVAL: Duration = Duration::from_millis(50);

/// Start the probe on the fixture home.
pub fn spawn(home: PathBuf, events: Arc<RemoteEvents>) {
    tokio::spawn(async move {
        let request_path = home.join(REQUEST_FILE);
        let result_path = home.join(RESULT_FILE);
        loop {
            tokio::time::sleep(POLL_INTERVAL).await;
            let Ok(text) = std::fs::read_to_string(&request_path) else {
                continue;
            };
            // Claim the request before publishing so a slow answer is never
            // published twice.
            if std::fs::remove_file(&request_path).is_err() {
                continue;
            }
            let _ = std::fs::remove_file(&result_path);
            let document: Value = match serde_json::from_str(&text) {
                Ok(document) => document,
                Err(error) => {
                    write(
                        &result_path,
                        &json!({ "invalid": format!("request is not JSON: {error}") }),
                    );
                    continue;
                }
            };
            let event = document
                .get("event")
                .and_then(Value::as_str)
                .unwrap_or("approval/request");
            let agent_id = document
                .get("agentId")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let request = document.get("request").cloned().unwrap_or(json!({}));
            let (event_id, receiver) = events.request(event, agent_id, request);
            let answer = tokio::time::timeout(ANSWER_TIMEOUT, receiver).await;
            let result = match answer {
                Ok(Ok(outcome)) => json!({
                    "eventId": event_id,
                    "outcome": outcome_wire(&outcome),
                }),
                Ok(Err(_)) => json!({ "eventId": event_id, "unavailable": true }),
                Err(_) => json!({ "eventId": event_id, "timeout": true }),
            };
            write(&result_path, &result);
        }
    });
}

/// Wire form of one client answer, as the browser sent it.
fn outcome_wire(outcome: &OutcomeKind) -> Value {
    match outcome {
        OutcomeKind::Next => json!({ "kind": "next" }),
        OutcomeKind::Result(value) => json!({ "kind": "result", "value": value }),
        OutcomeKind::Rejected(failure) => json!({
            "kind": "rejected",
            "error": failure.to_wire(),
        }),
    }
}

/// Write one result document, ignoring a failure the next run overwrites.
fn write(path: &PathBuf, value: &Value) {
    if let Err(error) = std::fs::write(path, value.to_string()) {
        eprintln!("dsh-e2e-host: cannot write {}: {error}", path.display());
    }
}
