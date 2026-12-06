//! The `web` Remote namespace provider directory.
//!
//! Ports `packages/web/web` `listProviders`: the registered search and fetch
//! provider directories. The Rust host composes the anonymous HTTP(S) fetch
//! provider and no search provider, so the fetch list carries `http` and the
//! search list is empty (D-127).

use serde_json::{Map, Value, json};

use crate::rpc::{MethodSpec, RpcFailure};

/// The `web` method this host implements.
pub const WEB_PROVIDER_METHODS: &[MethodSpec] = &[MethodSpec {
    endpoint: "web/listProviders",
    parameters: &[],
    required: &[],
    stream: false,
}];

/// The `web/listProviders` projection over the shipped fetch provider.
#[derive(Clone, Debug, Default)]
pub struct WebProvidersApi;

impl WebProvidersApi {
    /// Dispatch one `web` endpoint.
    ///
    /// # Errors
    ///
    /// An unknown endpoint.
    pub fn call(&self, endpoint: &str, _args: &Map<String, Value>) -> Result<Value, RpcFailure> {
        match endpoint {
            "web/listProviders" => Ok(json!({
                "search": [],
                "fetch": [{
                    "id": crate::fetch_http::LOCAL_FETCH_PROVIDER_ID,
                    "description": {
                        "en": "Free, and can reach intranet and local addresses. Does not support pages that need JavaScript or sign-in, or PDFs.",
                        "zh": "免费，可访问内网和本机。不支持需要 JavaScript 或登录的页面，也不支持 PDF。",
                    },
                }],
            })),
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
    fn lists_the_http_fetch_provider_and_no_search() {
        let value = WebProvidersApi
            .call("web/listProviders", &Map::new())
            .expect("providers");
        assert_eq!(value["search"], json!([]));
        assert_eq!(value["fetch"][0]["id"], "http");
        assert!(value["fetch"][0]["description"]["en"].as_str().is_some());
    }

    #[test]
    fn unknown_endpoint_is_unavailable() {
        let error = WebProvidersApi
            .call("web/nope", &Map::new())
            .expect_err("unknown");
        assert_eq!(error.code, "gateway/invocation-unavailable");
    }
}
