//! Fixture host providers re-exported from the shared product-host crate.

pub use dsh_host::{
    market, market_with_profile, plugin_manager, settings_at, settings_with_bridge,
};
use dsh_web::{CredentialsApi, SettingsView};

use crate::args::Args;

/// Open the fixture settings store over the fixture home.
///
/// # Errors
///
/// Returns the store diagnostic when the document cannot be opened.
pub fn settings(args: &Args) -> Result<SettingsView, String> {
    settings_at(args.home_dir())
}

/// Open the fixture credential store over the fixture home.
///
/// # Errors
///
/// Returns the store diagnostic when the provider cannot be opened.
pub fn credentials(args: &Args) -> Result<CredentialsApi, String> {
    dsh_host::credentials_at(args.home_dir())
}
