//! Extra client-module rows the desktop product activates itself.
//!
//! The web-app bundle does not list a directory-picker client surface, so the
//! vendored roster alone leaves the workspace directory-flow slot empty even
//! though the host serves `directoryPicker`. The desktop appends the shipped
//! native surface row from the installed profile (D-153).

use std::path::Path;
use std::sync::Arc;

use dsh_web::{ClientModuleRow, ClientModuleSource};

/// Base rows plus appended rows, de-duplicated with the base winning.
pub struct AppendedClientModules {
    base: Arc<dyn ClientModuleSource>,
    extra: Vec<ClientModuleRow>,
}

impl ClientModuleSource for AppendedClientModules {
    fn rows(&self) -> Result<Vec<ClientModuleRow>, String> {
        let mut rows = self.base.rows()?;
        for row in &self.extra {
            if !rows.iter().any(|existing| existing.id == row.id) {
                rows.push(row.clone());
            }
        }
        Ok(rows)
    }
}

/// The native directory-picker surface package.
pub const DIRECTORY_PICKER_SURFACE: &str = "@deepseek-ai/dsh-client-ui-directory-picker-native";

/// The plugin-market Discover surface package.
pub const PLUGIN_MARKET_SURFACE: &str = "@deepseek-ai/dsh-client-ui-plugin-market";

/// The desktop product client surfaces appended to the roster.
pub const PRODUCT_SURFACES: &[&str] = &[DIRECTORY_PICKER_SURFACE, PLUGIN_MARKET_SURFACE];

/// Append the native directory-picker client module when the installed profile
/// carries it.
#[must_use]
pub fn directory_picker_surface(
    base: Arc<dyn ClientModuleSource>,
    node_modules: &Path,
) -> Arc<dyn ClientModuleSource> {
    append_surface(base, node_modules, DIRECTORY_PICKER_SURFACE)
}

/// Append every shipped product surface present in the installed profile.
#[must_use]
pub fn product_surfaces(
    mut base: Arc<dyn ClientModuleSource>,
    node_modules: &Path,
) -> Arc<dyn ClientModuleSource> {
    for surface in PRODUCT_SURFACES {
        base = append_surface(base, node_modules, surface);
    }
    base
}

/// Append one surface package's client row when it is installed.
#[must_use]
pub fn append_surface(
    base: Arc<dyn ClientModuleSource>,
    node_modules: &Path,
    surface: &str,
) -> Arc<dyn ClientModuleSource> {
    let package = node_modules.join(surface);
    let Ok(manifest_text) = std::fs::read_to_string(package.join("package.json")) else {
        return base;
    };
    let Ok(manifest) = serde_json::from_str::<serde_json::Value>(&manifest_text) else {
        return base;
    };
    let bundle = package.join("lib/client.js");
    if !bundle.is_file() {
        return base;
    }
    let rev = manifest
        .get("version")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("dev")
        .to_owned();
    let inject = manifest
        .get("dsh")
        .and_then(|dsh| dsh.get("client"))
        .and_then(|client| client.get("inject"))
        .and_then(serde_json::Value::as_array)
        .map(|rows| {
            rows.iter()
                .filter_map(serde_json::Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    let locale = package.join("locale");
    Arc::new(AppendedClientModules {
        base,
        extra: vec![ClientModuleRow {
            id: surface.to_owned(),
            bundle,
            rev,
            inject,
            external: Vec::new(),
            immediately: false,
            isolation: None,
            assets: locale.is_dir().then_some(locale),
        }],
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use dsh_web::ClientModuleRow;

    struct Static(Vec<ClientModuleRow>);

    impl ClientModuleSource for Static {
        fn rows(&self) -> Result<Vec<ClientModuleRow>, String> {
            Ok(self.0.clone())
        }
    }

    #[test]
    fn missing_packages_leave_the_base_unchanged() {
        let home = tempfile::tempdir().expect("home");
        let base = Arc::new(Static(Vec::new()));
        let appended = directory_picker_surface(base, home.path());
        assert!(appended.rows().expect("rows").is_empty());
    }

    #[test]
    fn appends_the_installed_native_surface_once() {
        let home = tempfile::tempdir().expect("home");
        let package = home.path().join(DIRECTORY_PICKER_SURFACE);
        std::fs::create_dir_all(package.join("lib")).expect("lib");
        std::fs::write(package.join("lib/client.js"), "module").expect("bundle");
        std::fs::write(
            package.join("package.json"),
            r#"{"version":"1.2.3","dsh":{"client":{"inject":["a","b"]}}}"#,
        )
        .expect("manifest");
        let base = Arc::new(Static(vec![ClientModuleRow {
            id: "base".to_owned(),
            bundle: home.path().join("base.js"),
            rev: "1".to_owned(),
            inject: Vec::new(),
            external: Vec::new(),
            immediately: false,
            isolation: None,
            assets: None,
        }]));
        let appended = directory_picker_surface(base, home.path());
        let rows = appended.rows().expect("rows");
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[1].id, DIRECTORY_PICKER_SURFACE);
        assert_eq!(rows[1].rev, "1.2.3");
        assert_eq!(rows[1].inject, vec!["a", "b"]);
        assert_eq!(appended.rows().expect("again").len(), 2);
    }
}
