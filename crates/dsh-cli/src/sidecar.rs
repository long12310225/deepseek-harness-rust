//! Optional plugin-sidecar startup for the headless app.
//!
//! The environment contract and starter live in `dsh-plugin-bridge` so the
//! headless and fixture hosts share one implementation.

pub use dsh_plugin_bridge::{
    HARNESS_VERSION_ENV, PROFILE_DIR_ENV, SIDECAR_ENTRY_ENV, SIDECAR_NODE_ENV, start,
    start_from_env,
};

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
    async fn an_entry_without_a_profile_is_refused() {
        let error = start(Some(Path::new("/missing/index.js")), None, None, "0.0.0")
            .await
            .expect_err("profile required");
        assert!(error.contains(PROFILE_DIR_ENV), "{error}");
    }
}
