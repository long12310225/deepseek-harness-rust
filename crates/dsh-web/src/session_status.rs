//! The `sessionStatus` Remote namespace.
//!
//! Ports the in-memory Session reading records from
//! `packages/client/ui-session-status`: `mark` advances acknowledged read
//! turns or raises a manual-unread reminder, and `follow` streams a baseline
//! plus whole-record changes. Turn completion is not produced yet, so
//! `completedTurn` stays zero (D-136).

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{Map, Value, json};
use tokio::sync::{broadcast, mpsc};
use tokio_util::sync::CancellationToken;

use crate::rpc::{MethodSpec, RpcFailure};

/// The `sessionStatus` methods this host implements.
pub const SESSION_STATUS_METHODS: &[MethodSpec] = &[
    MethodSpec {
        endpoint: "sessionStatus/mark",
        parameters: &["sessionId", "action"],
        required: &["sessionId", "action"],
        stream: false,
    },
    MethodSpec {
        endpoint: "sessionStatus/follow",
        parameters: &[],
        required: &[],
        stream: true,
    },
];

/// One Session reading record.
#[derive(Clone, Debug, PartialEq, Eq)]
struct ReadRecord {
    completed_turn: u64,
    failed: bool,
    read_turn: u64,
    manual_unread: bool,
}

impl ReadRecord {
    fn empty() -> Self {
        Self {
            completed_turn: 0,
            failed: false,
            read_turn: 0,
            manual_unread: false,
        }
    }

    fn value(&self, session_id: &str) -> Value {
        json!({
            "sessionId": session_id,
            "completedTurn": self.completed_turn,
            "failed": self.failed,
            "readTurn": self.read_turn,
            "manualUnread": self.manual_unread,
        })
    }
}

/// The in-memory read-status service.
#[derive(Clone)]
pub struct SessionStatusApi {
    records: Arc<Mutex<BTreeMap<String, ReadRecord>>>,
    changes: broadcast::Sender<Value>,
}

impl std::fmt::Debug for SessionStatusApi {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("SessionStatusApi")
    }
}

impl Default for SessionStatusApi {
    fn default() -> Self {
        let (changes, _) = broadcast::channel(64);
        Self {
            records: Arc::new(Mutex::new(BTreeMap::new())),
            changes,
        }
    }
}

impl SessionStatusApi {
    /// Build an empty status service.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Dispatch `sessionStatus/mark`.
    ///
    /// # Errors
    ///
    /// A malformed action or a missing session id.
    pub fn mark(&self, args: &Map<String, Value>) -> Result<Value, RpcFailure> {
        let session_id = args
            .get("sessionId")
            .and_then(Value::as_str)
            .ok_or_else(|| {
                RpcFailure::gateway(
                    "gateway/arguments-invalid",
                    "sessionStatus/mark",
                    "args field \"sessionId\" must be a string",
                )
            })?;
        let action = args
            .get("action")
            .and_then(Value::as_object)
            .ok_or_else(|| {
                RpcFailure::gateway(
                    "gateway/arguments-invalid",
                    "sessionStatus/mark",
                    "args field \"action\" must be a plain object",
                )
            })?;
        let kind = action.get("type").and_then(Value::as_str).ok_or_else(|| {
            RpcFailure::gateway(
                "gateway/arguments-invalid",
                "sessionStatus/mark",
                "action field \"type\" must be a string",
            )
        })?;
        let mut records = self
            .records
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let record = records
            .entry(session_id.to_owned())
            .or_insert_with(ReadRecord::empty);
        match kind {
            "acknowledge" => {
                let through = action
                    .get("throughTurn")
                    .and_then(Value::as_u64)
                    .ok_or_else(|| {
                        RpcFailure::gateway(
                            "gateway/arguments-invalid",
                            "sessionStatus/mark",
                            "action field \"throughTurn\" must be a non-negative integer",
                        )
                    })?;
                record.read_turn = record.read_turn.max(through.min(record.completed_turn));
            }
            "unread" => record.manual_unread = true,
            other => {
                return Err(RpcFailure::gateway(
                    "gateway/arguments-invalid",
                    "sessionStatus/mark",
                    &format!("unknown action type {other:?}"),
                ));
            }
        }
        let state = record.value(session_id);
        drop(records);
        let _ = self
            .changes
            .send(json!({ "type": "changed", "state": state }));
        Ok(Value::Null)
    }

    /// Open the `sessionStatus/follow` stream.
    #[must_use]
    pub fn open_follow(
        &self,
        stream_id: &str,
        sender: &mpsc::UnboundedSender<Value>,
    ) -> CancellationToken {
        let cancellation = CancellationToken::new();
        let token = cancellation.clone();
        let sender = sender.clone();
        let stream_id = stream_id.to_owned();
        let records = Arc::clone(&self.records);
        let mut changes = self.changes.subscribe();
        tokio::spawn(async move {
            let baseline: Vec<Value> = records
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .iter()
                .map(|(id, record)| record.value(id))
                .collect();
            if sender
                .send(json!({
                    "type": "item",
                    "streamId": stream_id,
                    "value": { "type": "baseline", "items": baseline },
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
                    notice = changes.recv() => {
                        match notice {
                            Ok(change) => {
                                if sender.send(json!({
                                    "type": "item",
                                    "streamId": stream_id,
                                    "value": change,
                                })).is_err() {
                                    return;
                                }
                            }
                            Err(broadcast::error::RecvError::Lagged(_)) => {
                                let baseline: Vec<Value> = records
                                    .lock()
                                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                                    .iter()
                                    .map(|(id, record)| record.value(id))
                                    .collect();
                                if sender.send(json!({
                                    "type": "item",
                                    "streamId": stream_id,
                                    "value": { "type": "baseline", "items": baseline },
                                })).is_err() {
                                    return;
                                }
                            }
                            Err(broadcast::error::RecvError::Closed) => {
                                let _ = sender.send(json!({ "type": "end", "streamId": stream_id }));
                                return;
                            }
                        }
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

    fn args(value: Value) -> Map<String, Value> {
        value.as_object().cloned().unwrap_or_default()
    }

    #[test]
    fn marks_read_and_unread_records() {
        let api = SessionStatusApi::new();
        api.mark(&args(json!({
            "sessionId": "s-1",
            "action": { "type": "acknowledge", "throughTurn": 3 },
        })))
        .expect("acknowledge");
        let value = api
            .mark(&args(json!({
                "sessionId": "s-1",
                "action": { "type": "unread" },
            })))
            .expect("unread");
        assert_eq!(value, Value::Null);
        let records = api.records.lock().unwrap();
        let record = records.get("s-1").expect("record");
        assert_eq!(record.read_turn, 0);
        assert!(record.manual_unread);
        assert_eq!(record.completed_turn, 0);
    }

    #[test]
    fn validates_mark_arguments() {
        let api = SessionStatusApi::new();
        assert_eq!(
            api.mark(&args(json!({}))).unwrap_err().code,
            "gateway/arguments-invalid"
        );
        assert_eq!(
            api.mark(&args(json!({
                "sessionId": "s-1",
                "action": { "type": "explode" },
            })))
            .unwrap_err()
            .code,
            "gateway/arguments-invalid"
        );
        assert_eq!(
            api.mark(&args(json!({
                "sessionId": "s-1",
                "action": { "type": "acknowledge" },
            })))
            .unwrap_err()
            .code,
            "gateway/arguments-invalid"
        );
    }

    #[tokio::test]
    async fn follow_starts_with_a_baseline_and_forwards_changes() {
        let api = SessionStatusApi::new();
        let (sender, mut receiver) = mpsc::unbounded_channel();
        let cancellation = api.open_follow("status-1", &sender);
        let baseline = receiver.recv().await.expect("baseline");
        assert_eq!(baseline["value"]["type"], "baseline");
        api.mark(&args(json!({
            "sessionId": "s-1",
            "action": { "type": "unread" },
        })))
        .expect("mark");
        let changed = receiver.recv().await.expect("changed");
        assert_eq!(changed["value"]["type"], "changed");
        assert_eq!(changed["value"]["state"]["sessionId"], "s-1");
        assert_eq!(changed["value"]["state"]["manualUnread"], true);
        cancellation.cancel();
        let end = receiver.recv().await.expect("end");
        assert_eq!(end["type"], "end");
    }
}
