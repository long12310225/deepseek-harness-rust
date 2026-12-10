//! Optional plugin-sidecar startup for the headless app.
//!
//! The environment contract and starter live in `dsh-plugin-bridge` so the
//! headless and fixture hosts share one implementation.

pub use dsh_plugin_bridge::{
    HARNESS_VERSION_ENV, PROFILE_DIR_ENV, SIDECAR_ENTRY_ENV, SIDECAR_NODE_ENV, start,
    start_from_env,
};

/// Start the sidecar for a profile directory when that profile exists.
///
/// The explicit `DSH_SIDECAR_ENTRY` wins; otherwise the source-tree plugin host
/// is used. Returns `None` when the profile is absent or no entry is available.
///
/// # Errors
///
/// The profile exists and the sidecar fails to start.
pub async fn start_for_profile(
    profile: &std::path::Path,
    harness_version: &str,
) -> Result<Option<std::sync::Arc<dsh_plugin_bridge::PluginBridge>>, String> {
    if !profile.join("package.json").is_file() {
        return Ok(None);
    }
    let entry = std::env::var_os(SIDECAR_ENTRY_ENV)
        .map(std::path::PathBuf::from)
        .or_else(|| {
            let source = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../sidecar/plugin-host/dist/index.js");
            source.is_file().then_some(source)
        });
    let Some(entry) = entry else {
        return Ok(None);
    };
    let node = std::env::var_os(SIDECAR_NODE_ENV).map(std::path::PathBuf::from);
    start(
        Some(&entry),
        Some(profile),
        node.as_deref(),
        harness_version,
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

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
    async fn a_missing_profile_does_not_start_a_sidecar() {
        let temp = tempfile::tempdir().expect("tempdir");
        assert!(
            start_for_profile(&temp.path().join("profiles/tui"), "0.0.0")
                .await
                .expect("no profile")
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
