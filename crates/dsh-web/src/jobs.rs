//! The `job` Remote namespace.
//!
//! The Rust host runs no background shell jobs, so `job/list` streams an empty
//! row set, `job/kill` answers `job/not-found`, and `job/follow` reports the
//! same miss. The namespace shape matches the oracle's frame union (D-142).

use std::time::Duration;

use serde_json::{Map, Value, json};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::rpc::{MethodSpec, RpcFailure};

/// The `job` methods this host implements.
pub const JOBS_METHODS: &[MethodSpec] = &[
    MethodSpec {
        endpoint: "job/list",
        parameters: &["request"],
        required: &["request"],
        stream: true,
    },
    MethodSpec {
        endpoint: "job/follow",
        parameters: &["request"],
        required: &["request"],
        stream: true,
    },
    MethodSpec {
        endpoint: "job/kill",
        parameters: &["request"],
        required: &["request"],
        stream: false,
    },
];

/// The empty background-job namespace.
#[derive(Clone, Debug, Default)]
pub struct JobsApi;

impl JobsApi {
    /// Dispatch `job/kill`; no job is ever visible on this host.
    ///
    /// # Errors
    ///
    /// Always `job/not-found` for a well-formed request.
    pub fn kill(&self, args: &Map<String, Value>) -> Result<Value, RpcFailure> {
        let request = args.get("request").and_then(Value::as_object);
        let session_id = request
            .and_then(|request| request.get("sessionId"))
            .and_then(Value::as_str)
            .unwrap_or_default();
        let job_id = request
            .and_then(|request| request.get("jobId"))
            .and_then(Value::as_str)
            .unwrap_or_default();
        Err(job_not_found(session_id, job_id))
    }

    /// Open the empty `job/list` stream.
    #[must_use]
    pub fn open_list(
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
                    "value": { "type": "rows", "jobs": [] },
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

/// The `job/not-found` failure for one miss.
#[must_use]
pub fn job_not_found(session_id: &str, job_id: &str) -> RpcFailure {
    RpcFailure::new(
        "job/not-found",
        format!("no background job {job_id:?} is visible to this Session"),
        json!({ "sessionId": session_id, "jobId": job_id }),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kill_reports_not_found_for_the_addressed_job() {
        let args: Map<String, Value> = serde_json::from_value(json!({
            "request": { "sessionId": "s-1", "jobId": "j-1" },
        }))
        .expect("args");
        let error = JobsApi.kill(&args).expect_err("not found");
        assert_eq!(error.code, "job/not-found");
        assert_eq!(error.details["jobId"], "j-1");
    }

    #[tokio::test]
    async fn list_emits_an_empty_row_set_then_ends() {
        let (sender, mut receiver) = mpsc::unbounded_channel();
        let cancellation = JobsApi.open_list("jobs-1", &sender);
        let rows = receiver.recv().await.expect("rows");
        assert_eq!(rows["value"]["type"], "rows");
        assert_eq!(rows["value"]["jobs"], json!([]));
        cancellation.cancel();
        let end = receiver.recv().await.expect("end");
        assert_eq!(end["type"], "end");
    }
}
