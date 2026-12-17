//! Client-module rows over the plugin bridge inventory.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::UNIX_EPOCH;

use dsh_plugin_bridge::{ClientModuleRow as BridgeRow, PluginBridge};
use dsh_web::{ClientIsolation, ClientModuleInventory, ClientModuleRow, ClientModuleSource};

/// Serve the sidecar's active client-module rows as web rows.
pub struct BridgeClientModules {
    bridge: Arc<PluginBridge>,
}

impl ClientModuleSource for BridgeClientModules {
    fn rows(&self) -> Result<Vec<ClientModuleRow>, String> {
        Ok(self
            .bridge
            .client_modules()
            .iter()
            .filter_map(web_row)
            .collect())
    }
}

/// Build the web row from one bridge row, or `None` without a built bundle.
#[must_use]
pub fn web_row(row: &BridgeRow) -> Option<ClientModuleRow> {
    let bundle = PathBuf::from(row.bundle.as_ref()?);
    let rev = artifact_revision(&bundle);
    let mut web = ClientModuleRow::from_inventory(
        ClientModuleInventory {
            id: row.id.clone(),
            inject: row.inject.clone(),
            external: row.external.clone(),
            immediately: row.immediately,
        },
        bundle,
        rev,
        row.assets.as_ref().map(PathBuf::from),
    );
    web.isolation = row.isolation.as_deref().and_then(|mode| match mode {
        "script" => Some(ClientIsolation::Script),
        "style" => Some(ClientIsolation::Style),
        "scriptandstyle" => Some(ClientIsolation::ScriptAndStyle),
        _ => None,
    });
    Some(web)
}

fn artifact_revision(path: &std::path::Path) -> String {
    let Ok(metadata) = std::fs::metadata(path) else {
        return "missing".to_owned();
    };
    let modified = metadata
        .modified()
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |duration| duration.as_nanos());
    format!("{}:{modified}", metadata.len())
}

/// Mount the bridge's client-module rows when one is configured.
#[must_use]
pub fn client_modules(bridge: Option<&Arc<PluginBridge>>) -> Option<Arc<dyn ClientModuleSource>> {
    bridge.map(|bridge| {
        Arc::new(BridgeClientModules {
            bridge: Arc::clone(bridge),
        }) as Arc<dyn ClientModuleSource>
    })
}

/// The core roster plus the sidecar's plugin rows.
///
/// The vendored `client-modules.json` is the core browser roster
/// (`client-connection`, `client-modules`, `typert-registry`, the renderer, …);
/// the sidecar only reports plugin-provided modules, and a product that serves
/// the sidecar rows alone loses the core providers and the shell cannot mount
/// (D-108). Rows are de-duplicated by id with the vendored core row winning so
/// a stale profile's older core modules cannot replace the shipped roster.
pub struct MergedClientModules {
    base: Arc<dyn ClientModuleSource>,
    extra: Arc<dyn ClientModuleSource>,
}

impl ClientModuleSource for MergedClientModules {
    fn rows(&self) -> Result<Vec<ClientModuleRow>, String> {
        let mut rows = self.base.rows()?;
        let mut seen: std::collections::HashSet<String> =
            rows.iter().map(|row| row.id.clone()).collect();
        for row in self.extra.rows()? {
            if seen.insert(row.id.clone()) {
                rows.push(row);
            }
        }
        Ok(rows)
    }
}

/// Merge the core roster with the configured bridge rows.
#[must_use]
pub fn merged_client_modules(
    bridge: Option<&Arc<PluginBridge>>,
    base: Arc<dyn ClientModuleSource>,
) -> Option<Arc<dyn ClientModuleSource>> {
    bridge.map(|bridge| {
        Arc::new(MergedClientModules {
            base,
            extra: Arc::new(BridgeClientModules {
                bridge: Arc::clone(bridge),
            }),
        }) as Arc<dyn ClientModuleSource>
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_a_bundle_row_to_a_web_row() {
        let directory = tempfile::tempdir().expect("temp");
        let bundle = directory.path().join("client.js");
        std::fs::write(&bundle, "export {}").expect("bundle");
        let row = BridgeRow {
            id: "fixture-client".to_owned(),
            entry: "include:fixture-client".to_owned(),
            platform: "web".to_owned(),
            bundle: Some(bundle.to_string_lossy().into_owned()),
            assets: Some(directory.path().to_string_lossy().into_owned()),
            isolation: Some("style".to_owned()),
            inject: Vec::new(),
            external: vec!["react".to_owned()],
            immediately: true,
        };
        let web = web_row(&row).expect("web row");
        assert_eq!(web.id, "fixture-client");
        assert_eq!(web.bundle, bundle);
        assert_eq!(web.external, vec!["react".to_owned()]);
        assert_eq!(web.assets, Some(directory.path().to_path_buf()));
        assert_eq!(web.isolation, Some(ClientIsolation::Style));
        assert!(web.immediately);
        assert_ne!(web.rev, "missing");
        let mut missing = row;
        missing.bundle = None;
        assert!(web_row(&missing).is_none());
    }
    struct StaticRows(Vec<ClientModuleRow>);

    impl ClientModuleSource for StaticRows {
        fn rows(&self) -> Result<Vec<ClientModuleRow>, String> {
            Ok(self.0.clone())
        }
    }

    fn row(id: &str) -> ClientModuleRow {
        ClientModuleRow {
            id: id.to_owned(),
            bundle: std::path::PathBuf::from(format!("/{id}/client.js")),
            rev: "test".to_owned(),
            inject: Vec::new(),
            external: Vec::new(),
            immediately: false,
            isolation: None,
            assets: None,
        }
    }

    #[test]
    fn merged_rows_keep_core_providers_and_dedupe_by_id() {
        let core = Arc::new(StaticRows(vec![row("core"), row("shared")]));
        let plugin = Arc::new(StaticRows(vec![row("plugin"), row("shared")]));
        let merged = MergedClientModules {
            base: core,
            extra: plugin,
        };
        let rows = merged.rows().expect("rows");
        let ids: Vec<&str> = rows.iter().map(|row| row.id.as_str()).collect();
        assert_eq!(ids, vec!["core", "shared", "plugin"]);
    }
}
