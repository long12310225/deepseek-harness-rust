//! The `dynamicCordisRunner` Remote namespace.
//!
//! The oracle runs process-local dynamic Cordis plugins with host/client
//! halves, approvals, and inspect queries. The Rust host has no dynamic Cordis
//! runtime, so `inventory` is empty and every mutation answers the contract's
//! non-mutating refusal shape (D-152).

use serde_json::{Map, Value, json};

use crate::rpc::{MethodSpec, RpcFailure};

/// The `dynamicCordisRunner` methods this host implements.
pub const DYNAMIC_RUNNER_METHODS: &[MethodSpec] = &[
    MethodSpec {
        endpoint: "dynamicCordisRunner/getClientCode",
        parameters: &["agentId", "pluginId", "pluginRunId"],
        required: &["agentId", "pluginId", "pluginRunId"],
        stream: false,
    },
    MethodSpec {
        endpoint: "dynamicCordisRunner/inventory",
        parameters: &[],
        required: &[],
        stream: false,
    },
    MethodSpec {
        endpoint: "dynamicCordisRunner/invoke",
        parameters: &["pluginId", "pluginRunId", "method", "args"],
        required: &["pluginId", "pluginRunId", "method"],
        stream: false,
    },
    MethodSpec {
        endpoint: "dynamicCordisRunner/reportClientGuardFailure",
        parameters: &["agentId", "pluginId", "pluginRunId", "failure"],
        required: &["agentId", "pluginId", "pluginRunId"],
        stream: false,
    },
    MethodSpec {
        endpoint: "dynamicCordisRunner/reportRenderFailure",
        parameters: &["agentId", "pluginId", "pluginRunId", "failure"],
        required: &["agentId", "pluginId", "pluginRunId"],
        stream: false,
    },
    MethodSpec {
        endpoint: "dynamicCordisRunner/resolveInspectQuery",
        parameters: &["agentId", "requestId", "resolution"],
        required: &["agentId", "requestId"],
        stream: false,
    },
    MethodSpec {
        endpoint: "dynamicCordisRunner/resolveRequestRun",
        parameters: &["requestId", "resolution"],
        required: &["requestId"],
        stream: false,
    },
    MethodSpec {
        endpoint: "dynamicCordisRunner/runHostHalf",
        parameters: &[
            "agentId",
            "pluginId",
            "packageId",
            "mode",
            "requestId",
            "approveFutureVersions",
        ],
        required: &["agentId", "pluginId", "packageId"],
        stream: false,
    },
    MethodSpec {
        endpoint: "dynamicCordisRunner/settleUserRun",
        parameters: &["agentId", "pluginId", "resolution"],
        required: &["agentId", "pluginId"],
        stream: false,
    },
    MethodSpec {
        endpoint: "dynamicCordisRunner/stopFromPanel",
        parameters: &["agentId", "pluginId"],
        required: &["agentId", "pluginId"],
        stream: false,
    },
    MethodSpec {
        endpoint: "dynamicCordisRunner/syncInspectManifest",
        parameters: &["providers"],
        required: &["providers"],
        stream: false,
    },
    MethodSpec {
        endpoint: "dynamicCordisRunner/undefineFromPanel",
        parameters: &["agentId", "pluginId"],
        required: &["agentId", "pluginId"],
        stream: false,
    },
];

const UNAVAILABLE: &str =
    "dynamic Cordis runner is unavailable: no dynamic Cordis runtime is composed";

/// The unavailable dynamic runner.
#[derive(Clone, Debug, Default)]
pub struct DynamicRunnerApi;

impl DynamicRunnerApi {
    /// Dispatch one `dynamicCordisRunner` endpoint.
    ///
    /// # Errors
    ///
    /// `getClientCode` for an unknown plugin; other endpoints answer the
    /// contract's non-mutating refusal/empty values.
    pub fn call(&self, endpoint: &str, args: &Map<String, Value>) -> Result<Value, RpcFailure> {
        match endpoint {
            "dynamicCordisRunner/inventory" => Ok(Value::Array(Vec::new())),
            "dynamicCordisRunner/resolveRequestRun" | "dynamicCordisRunner/resolveInspectQuery" => {
                Ok(json!({ "accepted": false }))
            }
            "dynamicCordisRunner/syncInspectManifest"
            | "dynamicCordisRunner/reportRenderFailure"
            | "dynamicCordisRunner/reportClientGuardFailure" => Ok(Value::Null),
            "dynamicCordisRunner/invoke" => Ok(json!({
                "ok": false,
                "code": "plugin-not-running",
                "message": UNAVAILABLE,
            })),
            "dynamicCordisRunner/runHostHalf" => Ok(json!({ "ok": false, "message": UNAVAILABLE })),
            "dynamicCordisRunner/settleUserRun" => Ok(json!({
                "ok": false,
                "reason": "plugin-missing",
                "message": UNAVAILABLE,
            })),
            "dynamicCordisRunner/stopFromPanel" => Ok(json!({
                "ok": false,
                "reason": "plugin-missing",
                "message": UNAVAILABLE,
            })),
            "dynamicCordisRunner/undefineFromPanel" => Ok(json!({
                "ok": false,
                "reason": "plugin-missing",
                "message": UNAVAILABLE,
            })),
            "dynamicCordisRunner/getClientCode" => {
                let plugin = args
                    .get("pluginId")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                Err(RpcFailure::new(
                    "gateway/bad-request",
                    format!("dynamic plugin \"{plugin}\" is not running: {UNAVAILABLE}"),
                    json!({ "pluginId": plugin }),
                ))
            }
            other => Err(RpcFailure::gateway(
                "gateway/invocation-unavailable",
                other,
                "no active Remote method exports this endpoint",
            )),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reports_empty_inventory_and_contract_refusals() {
        let api = DynamicRunnerApi;
        assert_eq!(
            api.call("dynamicCordisRunner/inventory", &Map::new())
                .expect("inventory"),
            json!([])
        );
        assert_eq!(
            api.call("dynamicCordisRunner/resolveRequestRun", &Map::new())
                .expect("resolve"),
            json!({ "accepted": false })
        );
        let invoke = api
            .call("dynamicCordisRunner/invoke", &Map::new())
            .expect("invoke");
        assert_eq!(invoke["ok"], false);
        assert_eq!(invoke["code"], "plugin-not-running");
        let stop = api
            .call("dynamicCordisRunner/stopFromPanel", &Map::new())
            .expect("stop");
        assert_eq!(stop["reason"], "plugin-missing");
        assert_eq!(
            api.call("dynamicCordisRunner/syncInspectManifest", &Map::new())
                .expect("sync"),
            Value::Null
        );
        let code = api
            .call("dynamicCordisRunner/getClientCode", &Map::new())
            .expect_err("getClientCode");
        assert_eq!(code.code, "gateway/bad-request");
    }
}
