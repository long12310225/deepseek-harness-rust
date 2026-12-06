//! The `pluginInventory` Remote namespace.
//!
//! Ports `packages/host/plugin-inventory`: a read-only projection of the
//! Cordis loader's non-group entries with their fiber phase and optional
//! management availability. The Rust host has no loader; the sidecar reports
//! the loader rows and `dsh-host` maps them to the snapshot shape.

use std::sync::Arc;

use serde_json::{Map, Value, json};

use crate::rpc::{MethodSpec, RpcFailure};

/// The `pluginInventory` namespace method this host implements.
pub const PLUGIN_INVENTORY_METHODS: &[MethodSpec] = &[MethodSpec {
    endpoint: "pluginInventory/list",
    parameters: &[],
    required: &[],
    stream: false,
}];

/// The loader projection behind `pluginInventory/list`.
pub trait PluginInventorySource: Send + Sync {
    /// The current `PluginInventorySnapshot`.
    ///
    /// # Errors
    ///
    /// The inventory could not be read.
    fn list(&self) -> Result<Value, String>;
}

/// The `pluginInventory` namespace with no source composed.
#[derive(Clone, Default)]
pub struct PluginInventoryApi {
    source: Option<Arc<dyn PluginInventorySource>>,
}

impl std::fmt::Debug for PluginInventoryApi {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("PluginInventoryApi")
            .field("composed", &self.source.is_some())
            .finish()
    }
}

impl PluginInventoryApi {
    /// The namespace with no projection mounted.
    #[must_use]
    pub fn unavailable() -> Self {
        Self::default()
    }

    /// Mount one projection.
    #[must_use]
    pub fn new(source: Arc<dyn PluginInventorySource>) -> Self {
        Self {
            source: Some(source),
        }
    }

    /// Dispatch one `pluginInventory` endpoint.
    ///
    /// # Errors
    ///
    /// The endpoint is unknown, not mounted, or the source failed.
    pub fn call(&self, endpoint: &str, _args: &Map<String, Value>) -> Result<Value, RpcFailure> {
        if endpoint != "pluginInventory/list" {
            return Err(RpcFailure::gateway(
                "gateway/invocation-unavailable",
                endpoint,
                "no active Remote method exports this endpoint",
            ));
        }
        let Some(source) = &self.source else {
            return Err(RpcFailure::gateway(
                "gateway/invocation-unavailable",
                endpoint,
                "no active Remote method exports this endpoint",
            ));
        };
        source
            .list()
            .map_err(|error| RpcFailure::new("gateway/internal", error, json!({})))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fake;

    impl PluginInventorySource for Fake {
        fn list(&self) -> Result<Value, String> {
            Ok(json!({
                "entries": [{
                    "entryId": "include:extra",
                    "moduleName": "@example/extra",
                    "enabled": true,
                    "fiberPhase": "active",
                }],
                "managementAvailable": true,
            }))
        }
    }

    #[test]
    fn serves_the_inventory_snapshot() {
        let api = PluginInventoryApi::new(Arc::new(Fake));
        let value = api.call("pluginInventory/list", &Map::new()).expect("list");
        assert_eq!(value["entries"][0]["entryId"], "include:extra");
        assert_eq!(value["entries"][0]["fiberPhase"], "active");
        assert_eq!(value["managementAvailable"], true);
    }

    #[test]
    fn unknown_endpoints_and_an_unmounted_projection_are_unavailable() {
        let api = PluginInventoryApi::new(Arc::new(Fake));
        let error = api
            .call("pluginInventory/nope", &Map::new())
            .expect_err("unknown");
        assert_eq!(error.code, "gateway/invocation-unavailable");
        let unmounted = PluginInventoryApi::unavailable();
        let error = unmounted
            .call("pluginInventory/list", &Map::new())
            .expect_err("unmounted");
        assert_eq!(error.code, "gateway/invocation-unavailable");
    }
}
