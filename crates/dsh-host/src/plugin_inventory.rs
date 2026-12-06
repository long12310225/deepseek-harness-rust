//! Bridge-backed `pluginInventory/list`.
//!
//! The sidecar reports the Cordis loader rows; this module maps them to the
//! oracle's `PluginInventorySnapshot` (`{entries, managementAvailable}`).
//! Fiber phases map directly; a disabled row is `enabled:false` with a null
//! phase. The oracle also attaches bundle metadata and a failed-row
//! diagnostic; the sidecar rows do not carry them yet (D-116).

use std::sync::Arc;

use serde_json::{Value, json};

use dsh_plugin_bridge::{PluginBridge, PluginRow};
use dsh_web::PluginInventorySource;

/// One bridge-backed inventory projection.
pub struct BridgePluginInventory {
    bridge: Option<Arc<PluginBridge>>,
}

impl std::fmt::Debug for BridgePluginInventory {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("BridgePluginInventory")
            .field("composed", &self.bridge.is_some())
            .finish()
    }
}

impl BridgePluginInventory {
    /// Build the projection from an optional bridge.
    #[must_use]
    pub fn new(bridge: Option<&Arc<PluginBridge>>) -> Self {
        Self {
            bridge: bridge.cloned(),
        }
    }
}

/// Map loader rows to the `PluginInventorySnapshot` shape.
#[must_use]
pub fn inventory_snapshot(rows: &[PluginRow], management_available: bool) -> Value {
    let entries: Vec<Value> = rows
        .iter()
        .map(|row| {
            let (enabled, fiber_phase) = match row.state.as_str() {
                "disabled" => (false, Value::Null),
                "pending" | "loading" | "active" | "failed" | "unloading" => {
                    (true, json!(row.state))
                }
                _ => (true, Value::Null),
            };
            json!({
                "entryId": row.id,
                "moduleName": row.name,
                "enabled": enabled,
                "fiberPhase": fiber_phase,
            })
        })
        .collect();
    json!({
        "entries": entries,
        "managementAvailable": management_available,
    })
}

impl PluginInventorySource for BridgePluginInventory {
    fn list(&self) -> Result<Value, String> {
        let rows = self
            .bridge
            .as_ref()
            .map_or_else(Vec::new, |bridge| bridge.plugins());
        Ok(inventory_snapshot(&rows, self.bridge.is_some()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(id: &str, name: &str, state: &str) -> PluginRow {
        PluginRow {
            id: id.to_owned(),
            name: name.to_owned(),
            state: state.to_owned(),
            source: "file:///profile".to_owned(),
            missing: Vec::new(),
        }
    }

    #[test]
    fn maps_loader_rows_to_the_inventory_snapshot() {
        let rows = vec![
            row("include:active", "@example/active", "active"),
            row("include:pending", "@example/pending", "pending"),
            row("include:failed", "@example/failed", "failed"),
            row("include:disabled", "@example/disabled", "disabled"),
        ];
        let snapshot = inventory_snapshot(&rows, true);
        assert_eq!(snapshot["managementAvailable"], true);
        let entries = snapshot["entries"].as_array().expect("entries");
        assert_eq!(entries[0]["entryId"], "include:active");
        assert_eq!(entries[0]["moduleName"], "@example/active");
        assert_eq!(entries[0]["enabled"], true);
        assert_eq!(entries[0]["fiberPhase"], "active");
        assert_eq!(entries[2]["fiberPhase"], "failed");
        assert_eq!(entries[3]["enabled"], false);
        assert_eq!(entries[3]["fiberPhase"], Value::Null);
    }

    #[test]
    fn no_bridge_is_an_empty_unmanaged_inventory() {
        let inventory = BridgePluginInventory::new(None);
        let snapshot = inventory.list().expect("list");
        assert_eq!(snapshot["entries"], json!([]));
        assert_eq!(snapshot["managementAvailable"], false);
    }
}
