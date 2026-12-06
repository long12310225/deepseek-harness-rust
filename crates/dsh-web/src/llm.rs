//! The `llm` Remote namespace.
//!
//! Ports the provider-directory half of `packages/llm/llm`:
//! `listProviders()` projects the mounted catalog routes, and
//! `listConfigurableProviders()` answers the dormant directory. Model
//! discovery needs adapter I/O that this host does not compose, so
//! `discoverModels` answers the oracle's `llm/model-discovery-rejected`
//! failure (D-126).

use serde_json::{Map, Value, json};

use crate::rpc::{MethodSpec, RpcFailure};

/// The `llm` methods this host implements.
pub const LLM_METHODS: &[MethodSpec] = &[
    MethodSpec {
        endpoint: "llm/listProviders",
        parameters: &[],
        required: &[],
        stream: false,
    },
    MethodSpec {
        endpoint: "llm/listConfigurableProviders",
        parameters: &[],
        required: &[],
        stream: false,
    },
    MethodSpec {
        endpoint: "llm/discoverModels",
        parameters: &["settingsNs", "request"],
        required: &["settingsNs", "request"],
        stream: false,
    },
];

/// The `llm` namespace over the mounted model catalog.
#[derive(Clone, Debug, Default)]
pub struct LlmApi;

impl LlmApi {
    /// Dispatch one `llm` endpoint.
    ///
    /// # Errors
    ///
    /// A catalog source failure, a malformed discovery request, or the
    /// documented no-discovery refusal.
    pub fn call(&self, endpoint: &str, args: &Map<String, Value>) -> Result<Value, RpcFailure> {
        match endpoint {
            "llm/listProviders" => {
                let catalog = dsh_model_catalog::ModelCatalog::from_env().map_err(|error| {
                    RpcFailure::new("model-catalog/invalid-source", error.message(), json!({}))
                })?;
                serde_json::to_value(catalog.providers()).map_err(|error| {
                    RpcFailure::new("gateway/internal", error.to_string(), json!({}))
                })
            }
            "llm/listConfigurableProviders" => Ok(Value::Array(Vec::new())),
            "llm/discoverModels" => {
                let settings_ns = args
                    .get("settingsNs")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                let base_url = args
                    .get("request")
                    .and_then(Value::as_object)
                    .and_then(|request| request.get("baseURL"))
                    .and_then(Value::as_str);
                let mut details = Map::new();
                details.insert("settingsNs".to_owned(), json!(settings_ns));
                if let Some(base_url) = base_url {
                    details.insert("baseURL".to_owned(), json!(base_url));
                }
                Err(RpcFailure::new(
                    "llm/model-discovery-rejected",
                    format!("no model discovery is registered for \"{settings_ns}\""),
                    Value::Object(details),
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

    fn args(value: Value) -> Map<String, Value> {
        value.as_object().cloned().unwrap_or_default()
    }

    #[test]
    fn lists_the_catalog_providers_and_an_empty_directory() {
        let api = LlmApi;
        let providers = api
            .call("llm/listProviders", &Map::new())
            .expect("providers");
        assert!(!providers.as_array().expect("array").is_empty());
        assert!(providers[0]["id"].as_str().is_some());
        assert!(providers[0]["name"].as_str().is_some());
        assert_eq!(
            api.call("llm/listConfigurableProviders", &Map::new())
                .expect("directory"),
            json!([])
        );
    }

    #[test]
    fn discovery_is_rejected_with_the_oracle_details() {
        let api = LlmApi;
        let error = api
            .call(
                "llm/discoverModels",
                &args(json!({
                    "settingsNs": "llm-deepseek",
                    "request": { "baseURL": "https://example.com/v1" },
                })),
            )
            .expect_err("rejected");
        assert_eq!(error.code, "llm/model-discovery-rejected");
        assert_eq!(error.details["settingsNs"], "llm-deepseek");
        assert_eq!(error.details["baseURL"], "https://example.com/v1");
        let unknown = api.call("llm/nope", &Map::new()).expect_err("unknown");
        assert_eq!(unknown.code, "gateway/invocation-unavailable");
    }
}
