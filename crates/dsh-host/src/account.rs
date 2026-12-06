//! DeepSeek account composition for the desktop/web host.
//!
//! Mounts the oracle's browser sign-in service over the shared credential file
//! and serves it through the `account` Remote namespace. The loopback
//! `/oauth/callback` route is handled by the web server from the same handle.

use std::path::Path;
use std::sync::{Arc, Mutex};

use dsh_account::{
    AccountConfig, DEFAULT_PLATFORM_ORIGIN, DeepSeekAccount, GrantStore, ReqwestTransport,
    grant_key, read_grant,
};
use dsh_credentials::{CredentialProviderConfig, LocalCredentialProvider};
use dsh_web::AccountApi;

fn open_provider(home: &Path) -> Result<LocalCredentialProvider, String> {
    let path = home.join(".credentials.yaml");
    LocalCredentialProvider::open(CredentialProviderConfig::for_path(&path).without_watch())
        .map_err(|error| format!("cannot open credentials: {error}"))
}

/// Mount the DeepSeek account service behind the `account` namespace.
///
/// # Errors
///
/// The credential file or the HTTP transport cannot be initialized, or the
/// stored grant cannot be read.
pub fn compose_account(home: &Path) -> Result<AccountApi, String> {
    let provider = open_provider(home)?;
    let store: Arc<dyn GrantStore> = Arc::new(Mutex::new(provider));
    let transport = ReqwestTransport::new().map_err(|error| error.to_string())?;
    let account = DeepSeekAccount::mount(AccountConfig::default(), Arc::new(transport), store)
        .map_err(|error| error.to_string())?;
    Ok(AccountApi::with_service(Arc::new(account)))
}

/// The stored DeepSeek account token issued by the official Platform origin.
///
/// This is the request credential the account route sends as
/// `x-dsh-auth-token`. A foreign issuer is ignored, matching the service's
/// mount-time deletion of foreign grants.
#[must_use]
pub fn resolve_account_token(home: &Path) -> Option<String> {
    let provider = open_provider(home).ok()?;
    let record = provider.read_record(&grant_key())?;
    let grant = read_grant(Some(&record)).ok()??;
    (grant.issuer == DEFAULT_PLATFORM_ORIGIN).then_some(grant.token)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_fresh_home_has_no_account_token() {
        let directory = tempfile::tempdir().expect("temp");
        assert_eq!(resolve_account_token(directory.path()), None);
    }

    #[test]
    fn mounts_and_drops_cleanly() {
        let directory = tempfile::tempdir().expect("temp");
        let api = compose_account(directory.path()).expect("account");
        assert!(api.service().is_some());
        drop(api);
    }
}
