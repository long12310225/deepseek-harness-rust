//! The `productAnalytics` Remote namespace.
//!
//! The oracle mounts this only in the Desktop app with a telemetry sink. The
//! Rust host has no telemetry destination, so the policy is disabled:
//! `enabled` answers false, `report` is a no-op, and `watchPolicy` streams a
//! constant false (D-135).

use std::time::Duration;

use serde_json::{Map, Value, json};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::rpc::{MethodSpec, RpcFailure};

/// The `productAnalytics` methods this host implements.
pub const PRODUCT_ANALYTICS_METHODS: &[MethodSpec] = &[
    MethodSpec {
        endpoint: "productAnalytics/enabled",
        parameters: &[],
        required: &[],
        stream: false,
    },
    MethodSpec {
        endpoint: "productAnalytics/report",
        parameters: &["event"],
        required: &["event"],
        stream: false,
    },
    MethodSpec {
        endpoint: "productAnalytics/watchPolicy",
        parameters: &[],
        required: &[],
        stream: true,
    },
];

/// The disabled analytics namespace.
#[derive(Clone, Debug, Default)]
pub struct ProductAnalyticsApi;

impl ProductAnalyticsApi {
    /// Dispatch one unary `productAnalytics` endpoint.
    ///
    /// # Errors
    ///
    /// An unknown endpoint.
    pub fn call(&self, endpoint: &str, _args: &Map<String, Value>) -> Result<Value, RpcFailure> {
        match endpoint {
            "productAnalytics/enabled" => Ok(Value::Bool(false)),
            "productAnalytics/report" => Ok(Value::Null),
            other => Err(RpcFailure::gateway(
                "gateway/invocation-unavailable",
                other,
                "no active Remote method exports this endpoint",
            )),
        }
    }

    /// Open the constant `watchPolicy` stream.
    #[must_use]
    pub fn open_policy(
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
                    "value": false,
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
    fn analytics_is_disabled_and_report_is_a_noop() {
        let api = ProductAnalyticsApi;
        assert_eq!(
            api.call("productAnalytics/enabled", &Map::new())
                .expect("enabled"),
            Value::Bool(false)
        );
        assert_eq!(
            api.call(
                "productAnalytics/report",
                &[(
                    "event".to_owned(),
                    json!({ "eventName": "x", "timestamp": 1 })
                )]
                .into_iter()
                .collect(),
            )
            .expect("report"),
            Value::Null
        );
        let error = api
            .call("productAnalytics/nope", &Map::new())
            .expect_err("unknown");
        assert_eq!(error.code, "gateway/invocation-unavailable");
    }
}
