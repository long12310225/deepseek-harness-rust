//! Host providers the browser fixture needs: settings and credentials.
//!
//! The onboarding gate reads exactly two RPC namespaces, so the launcher
//! composes their real services over a scratch account home rather than the
//! documented provider-absent refusals: `settings/describe` renders the Models
//! page and `credentials/describe` answers the API-key state.

use std::sync::{Arc, Mutex};

use dsh_credentials::{CredentialProviderConfig, LocalCredentialProvider};
use dsh_settings::{NamespaceSpec, Schema, SettingsStore, SettingsStoreConfig};
use dsh_web::{
    CredentialStore, CredentialsApi, DEEPSEEK_SETTINGS_NS, DEFAULT_DEEPSEEK_REFERENCE, SettingsView,
};

use crate::args::Args;

/// The official route's settings namespace, as the adapter declares it.
fn deepseek_schema() -> Schema {
    Schema::object([
        (
            "apiKeyEnv",
            Schema::string()
                .volatile()
                .default(serde_json::json!(DEFAULT_DEEPSEEK_REFERENCE)),
        ),
        (
            "models",
            Schema::array(Schema::string())
                .volatile()
                .default(serde_json::json!(["deepseek-chat"])),
        ),
    ])
    .volatile()
}

/// Open the settings store over the fixture home and serve it.
///
/// # Errors
///
/// Returns the store diagnostic when the document cannot be opened.
pub fn settings(args: &Args) -> Result<SettingsView, String> {
    let store = SettingsStore::open(
        SettingsStoreConfig::new(args.home_dir(), "playwright")
            .with_namespace(NamespaceSpec::new(DEEPSEEK_SETTINGS_NS, deepseek_schema())),
    )
    .map_err(|error| format!("cannot open settings: {error}"))?;
    Ok(SettingsView::with_store(Arc::new(Mutex::new(store))))
}

/// Open the credential store over the fixture home and serve it.
///
/// # Errors
///
/// Returns the store diagnostic when the provider cannot be opened.
pub fn credentials(args: &Args) -> Result<CredentialsApi, String> {
    let path = args.home_dir().join(".credentials.yaml");
    let provider =
        LocalCredentialProvider::open(CredentialProviderConfig::for_path(&path).without_watch())
            .map_err(|error| format!("cannot open credentials: {error}"))?;
    let store: Arc<dyn CredentialStore> = Arc::new(Mutex::new(provider));
    Ok(CredentialsApi::with_store(store))
}
