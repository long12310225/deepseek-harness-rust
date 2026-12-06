//! Namespaces the Rust host does not compose a runtime for.
//!
//! `connectorAccounts` streams an empty account list and refuses unknown
//! accounts; `subagents` refuses every control call because no subagent
//! runtime is mounted (D-146).

use std::time::Duration;

use serde_json::{Map, Value, json};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::rpc::{MethodSpec, RpcFailure};

/// The uncomposed namespaces' methods.
pub const UNAVAILABLE_METHODS: &[MethodSpec] = &[
    MethodSpec {
        endpoint: "connectorAccounts/watch",
        parameters: &[],
        required: &[],
        stream: true,
    },
    MethodSpec {
        endpoint: "connectorAccounts/start",
        parameters: &["key", "operation"],
        required: &["key", "operation"],
        stream: false,
    },
    MethodSpec {
        endpoint: "connectorAccounts/cancel",
        parameters: &["key", "id"],
        required: &["key", "id"],
        stream: false,
    },
    MethodSpec {
        endpoint: "subagents/prompt",
        parameters: &["request"],
        required: &["request"],
        stream: false,
    },
    MethodSpec {
        endpoint: "subagents/interruptByUser",
        parameters: &["childSessionId"],
        required: &["childSessionId"],
        stream: false,
    },
    MethodSpec {
        endpoint: "subagents/selectModelByUser",
        parameters: &["request"],
        required: &["request"],
        stream: false,
    },
    MethodSpec {
        endpoint: "officeKit/generation",
        parameters: &[],
        required: &[],
        stream: false,
    },
    MethodSpec {
        endpoint: "officeKit/render",
        parameters: &["workspaceFileScopeId", "path", "priority"],
        required: &["workspaceFileScopeId", "path"],
        stream: false,
    },
    MethodSpec {
        endpoint: "userQuestions/answer",
        parameters: &["agentId", "callId", "answer"],
        required: &["agentId", "callId", "answer"],
        stream: false,
    },
    MethodSpec {
        endpoint: "userQuestions/attachWait",
        parameters: &["agentId", "callId"],
        required: &["agentId", "callId"],
        stream: true,
    },
    MethodSpec {
        endpoint: "actionCards/act",
        parameters: &["agentId", "cardId", "verb"],
        required: &["agentId", "cardId", "verb"],
        stream: false,
    },
    MethodSpec {
        endpoint: "pluginRecommendations/describe",
        parameters: &["agentId", "cardId"],
        required: &["agentId", "cardId"],
        stream: false,
    },
];

/// The uncomposed namespaces.
#[derive(Clone, Debug, Default)]
pub struct UnavailableRemotesApi;

fn unknown_connector(key: &str) -> RpcFailure {
    RpcFailure::new(
        "gateway/bad-request",
        format!("connectorAccounts: {key} is not registered"),
        json!({ "key": key }),
    )
}

impl UnavailableRemotesApi {
    /// Dispatch one unary endpoint.
    ///
    /// # Errors
    ///
    /// Every control call is refused; the streams are handled elsewhere.
    pub fn call(&self, endpoint: &str, args: &Map<String, Value>) -> Result<Value, RpcFailure> {
        match endpoint {
            "connectorAccounts/start" | "connectorAccounts/cancel" => {
                let key = args.get("key").and_then(Value::as_str).unwrap_or_default();
                Err(unknown_connector(key))
            }
            "subagents/prompt" => Err(RpcFailure::new(
                "gateway/bad-request",
                "subagent runtime is unavailable: no subagent service is composed",
                json!({}),
            )),
            "subagents/interruptByUser" => {
                let child = args
                    .get("childSessionId")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                Err(RpcFailure::new(
                    "gateway/bad-request",
                    format!("subagent runtime is unavailable for child {child:?}"),
                    json!({ "sessionId": child }),
                ))
            }
            "subagents/selectModelByUser" => Err(RpcFailure::new(
                "gateway/bad-request",
                "subagent runtime is unavailable: no child model can be selected",
                json!({}),
            )),
            "officeKit/generation" | "officeKit/render" => Err(RpcFailure::new(
                "gateway/bad-request",
                "office kit is unavailable: no document renderer is composed",
                json!({}),
            )),
            "userQuestions/answer" => Ok(Value::Bool(false)),
            "actionCards/act" => {
                let card = args
                    .get("cardId")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                Err(RpcFailure::new(
                    "gateway/bad-request",
                    format!("action card {card:?} is not available"),
                    json!({ "cardId": card }),
                ))
            }
            "pluginRecommendations/describe" => Ok(json!({
                "status": "refused",
                "reason": "unavailable",
            })),
            other => Err(RpcFailure::gateway(
                "gateway/invocation-unavailable",
                other,
                "no active Remote method exports this endpoint",
            )),
        }
    }

    /// Open the empty `connectorAccounts/watch` stream.
    #[must_use]
    pub fn open_connector_watch(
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
                    "value": { "accounts": [] },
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

    fn args(value: Value) -> Map<String, Value> {
        value.as_object().cloned().unwrap_or_default()
    }

    #[test]
    fn connector_controls_refuse_unknown_accounts() {
        let error = UnavailableRemotesApi
            .call(
                "connectorAccounts/start",
                &args(json!({ "key": "github", "operation": "oauth" })),
            )
            .expect_err("unknown");
        assert_eq!(error.code, "gateway/bad-request");
        assert_eq!(error.details, json!({ "key": "github" }));
    }

    #[test]
    fn subagent_controls_refuse_without_a_runtime() {
        let api = UnavailableRemotesApi;
        for endpoint in [
            "subagents/prompt",
            "subagents/interruptByUser",
            "subagents/selectModelByUser",
        ] {
            let error = api
                .call(
                    endpoint,
                    &args(json!({ "request": {}, "childSessionId": "c-1" })),
                )
                .expect_err("unavailable");
            assert_eq!(error.code, "gateway/bad-request");
        }
    }

    #[tokio::test]
    async fn connector_watch_streams_empty_accounts() {
        let (sender, mut receiver) = mpsc::unbounded_channel();
        let cancellation = UnavailableRemotesApi.open_connector_watch("conn-1", &sender);
        let value = receiver.recv().await.expect("accounts");
        assert_eq!(value["value"], json!({ "accounts": [] }));
        cancellation.cancel();
        let end = receiver.recv().await.expect("end");
        assert_eq!(end["type"], "end");
    }
    #[test]
    fn recommendation_describe_reports_the_unavailable_service() {
        let value = UnavailableRemotesApi
            .call(
                "pluginRecommendations/describe",
                &args(json!({ "agentId": "s-1", "cardId": "card-1" })),
            )
            .expect("refusal value");
        assert_eq!(
            value,
            json!({ "status": "refused", "reason": "unavailable" })
        );
    }

    #[test]
    fn office_cards_and_questions_report_their_absence() {
        let api = UnavailableRemotesApi;
        let office = api
            .call("officeKit/generation", &Map::new())
            .expect_err("office");
        assert_eq!(office.code, "gateway/bad-request");
        assert_eq!(
            api.call(
                "userQuestions/answer",
                &args(json!({ "agentId": "s-1", "callId": "c-1", "answer": {} })),
            )
            .expect("answer"),
            Value::Bool(false)
        );
        let card = api
            .call(
                "actionCards/act",
                &args(json!({ "agentId": "s-1", "cardId": "card-1", "verb": "open" })),
            )
            .expect_err("card");
        assert_eq!(card.details, json!({ "cardId": "card-1" }));
    }
}
