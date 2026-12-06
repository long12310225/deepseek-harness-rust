//! The `remoteAccess` Remote namespace.
//!
//! The local launch-token client is the owner principal, so `follow` streams
//! `{type:'baseline', owner:true}` and stays open; there are no per-resource
//! grants or revocations to publish (D-141).

use std::time::Duration;

use serde_json::{Map, Value, json};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::rpc::{MethodSpec, RpcFailure};

/// The `remoteAccess` method this host implements.
pub const REMOTE_ACCESS_METHODS: &[MethodSpec] = &[MethodSpec {
    endpoint: "remoteAccess/follow",
    parameters: &[],
    required: &[],
    stream: true,
}];

/// The owner access stream.
#[derive(Clone, Debug, Default)]
pub struct RemoteAccessApi;

impl RemoteAccessApi {
    /// Dispatch one unary `remoteAccess` endpoint (none are defined).
    ///
    /// # Errors
    ///
    /// Every endpoint is a stream or unknown.
    pub fn call(&self, endpoint: &str, _args: &Map<String, Value>) -> Result<Value, RpcFailure> {
        Err(RpcFailure::gateway(
            "gateway/invocation-unavailable",
            endpoint,
            "no active Remote method exports this endpoint",
        ))
    }

    /// Open the owner `follow` stream.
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
        tokio::spawn(async move {
            if sender
                .send(json!({
                    "type": "item",
                    "streamId": stream_id,
                    "value": { "type": "baseline", "owner": true },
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

    #[test]
    fn only_the_follow_stream_is_defined() {
        let error = RemoteAccessApi
            .call("remoteAccess/allows", &Map::new())
            .expect_err("unknown");
        assert_eq!(error.code, "gateway/invocation-unavailable");
    }

    #[tokio::test]
    async fn follow_emits_the_owner_baseline_then_ends_on_cancel() {
        let api = RemoteAccessApi;
        let (sender, mut receiver) = mpsc::unbounded_channel();
        let cancellation = api.open_follow("access-1", &sender);
        let baseline = receiver.recv().await.expect("baseline");
        assert_eq!(baseline["value"]["type"], "baseline");
        assert_eq!(baseline["value"]["owner"], true);
        cancellation.cancel();
        let end = receiver.recv().await.expect("end");
        assert_eq!(end["type"], "end");
    }
}
