//! The `mcpManager` Remote namespace.
//!
//! The sidecar mounts MCP servers through its own plugins; the Rust host owns
//! no MCP manager, so `watch` streams an empty server list and `probe`/
//! `restart` answer an unknown-server failure (D-143).

use std::time::Duration;

use serde_json::{Map, Value, json};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::rpc::{MethodSpec, RpcFailure};

/// The `mcpManager` methods this host implements.
pub const MCP_MANAGER_METHODS: &[MethodSpec] = &[
    MethodSpec {
        endpoint: "mcpManager/watch",
        parameters: &[],
        required: &[],
        stream: true,
    },
    MethodSpec {
        endpoint: "mcpManager/probe",
        parameters: &["name"],
        required: &["name"],
        stream: false,
    },
    MethodSpec {
        endpoint: "mcpManager/restart",
        parameters: &["name"],
        required: &["name"],
        stream: false,
    },
];

/// The empty MCP manager.
#[derive(Clone, Debug, Default)]
pub struct McpManagerApi;

impl McpManagerApi {
    /// Dispatch one unary `mcpManager` endpoint.
    ///
    /// # Errors
    ///
    /// Every server is unknown on this host.
    pub fn call(&self, endpoint: &str, args: &Map<String, Value>) -> Result<Value, RpcFailure> {
        match endpoint {
            "mcpManager/probe" | "mcpManager/restart" => {
                let name = args.get("name").and_then(Value::as_str).unwrap_or_default();
                Err(RpcFailure::new(
                    "gateway/bad-request",
                    format!("unknown MCP server {name:?}: it is neither configured nor registered"),
                    json!({ "name": name }),
                ))
            }
            other => Err(RpcFailure::gateway(
                "gateway/invocation-unavailable",
                other,
                "no active Remote method exports this endpoint",
            )),
        }
    }

    /// Open the empty `mcpManager/watch` stream.
    #[must_use]
    pub fn open_watch(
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
                    "value": [],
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
    fn probe_and_restart_report_unknown_servers() {
        let api = McpManagerApi;
        for endpoint in ["mcpManager/probe", "mcpManager/restart"] {
            let args: Map<String, Value> =
                serde_json::from_value(json!({ "name": "files" })).expect("args");
            let error = api.call(endpoint, &args).expect_err("unknown");
            assert_eq!(error.code, "gateway/bad-request");
            assert_eq!(error.details["name"], "files");
        }
    }

    #[tokio::test]
    async fn watch_streams_an_empty_server_list() {
        let (sender, mut receiver) = mpsc::unbounded_channel();
        let cancellation = McpManagerApi.open_watch("mcp-1", &sender);
        let rows = receiver.recv().await.expect("rows");
        assert_eq!(rows["value"], json!([]));
        cancellation.cancel();
        let end = receiver.recv().await.expect("end");
        assert_eq!(end["type"], "end");
    }
}
