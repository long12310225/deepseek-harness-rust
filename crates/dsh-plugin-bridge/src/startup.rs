//! Optional sidecar startup from environment paths.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::{PluginBridge, ProfileRef, SidecarConfig};

/// Environment variable naming the built sidecar entry script.
pub const SIDECAR_ENTRY_ENV: &str = "DSH_SIDECAR_ENTRY";
/// Environment variable naming the profile directory the sidecar boots.
pub const PROFILE_DIR_ENV: &str = "DSH_PROFILE_DIR";
/// Environment variable overriding the Node executable for the sidecar.
pub const SIDECAR_NODE_ENV: &str = "DSH_SIDECAR_NODE";
/// Environment variable overriding the Harness version the preflight checks.
pub const HARNESS_VERSION_ENV: &str = "DSH_HARNESS_VERSION";

/// Start the sidecar when `DSH_SIDECAR_ENTRY` names one.
///
/// # Errors
///
/// The entry is set without `DSH_PROFILE_DIR`, or the sidecar fails to
/// spawn/handshake.
pub async fn start_from_env(harness_version: &str) -> Result<Option<Arc<PluginBridge>>, String> {
    let entry = std::env::var_os(SIDECAR_ENTRY_ENV).map(PathBuf::from);
    let profile = std::env::var_os(PROFILE_DIR_ENV).map(PathBuf::from);
    let node = std::env::var_os(SIDECAR_NODE_ENV).map(PathBuf::from);
    let version = std::env::var_os(HARNESS_VERSION_ENV).map_or_else(
        || harness_version.to_owned(),
        |value| value.to_string_lossy().into_owned(),
    );
    start(
        entry.as_deref(),
        profile.as_deref(),
        node.as_deref(),
        &version,
    )
    .await
}

/// Start a sidecar for explicit paths, or return `None` when no entry is set.
///
/// # Errors
///
/// The entry is set without a profile directory, or the bridge fails to start.
pub async fn start(
    entry: Option<&Path>,
    profile: Option<&Path>,
    node: Option<&Path>,
    harness_version: &str,
) -> Result<Option<Arc<PluginBridge>>, String> {
    let Some(entry) = entry else {
        return Ok(None);
    };
    let Some(profile) = profile else {
        return Err(format!("{SIDECAR_ENTRY_ENV} requires {PROFILE_DIR_ENV}"));
    };
    let mut config = SidecarConfig::new(entry);
    if let Some(node) = node {
        config.node = node.to_path_buf();
    }
    config.harness_version = harness_version.to_owned();
    if std::env::var_os("DSH_SIDECAR_WATCH").is_some_and(|value| value != "0") {
        config.watch = Some(crate::protocol::WatchOptions {
            enabled: Some(true),
            stability_ms: None,
            debounce_ms: None,
            modules: Some(true),
        });
    }
    let reference = ProfileRef {
        name: "profile".to_owned(),
        home: None,
        dir: Some(profile.to_string_lossy().into_owned()),
        overlays: Vec::new(),
    };
    PluginBridge::start(&config, reference)
        .await
        .map(|bridge| Some(Arc::new(bridge)))
        .map_err(|error| format!("plugins: {error}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn no_entry_starts_no_sidecar() {
        assert!(
            start(None, None, None, "0.0.0")
                .await
                .expect("no start")
                .is_none()
        );
    }

    #[tokio::test]
    async fn an_entry_without_a_profile_is_refused() {
        let error = start(Some(Path::new("/missing/index.js")), None, None, "0.0.0")
            .await
            .expect_err("profile required");
        assert!(error.contains(PROFILE_DIR_ENV), "{error}");
    }
}
