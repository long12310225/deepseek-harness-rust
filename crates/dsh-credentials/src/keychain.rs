//! The keychain seam and its backends.
//!
//! The oracle ships **no** OS-keychain provider: `packages/credentials/credentials-local`
//! stores values in `$DSH_HOME/.credentials.yaml`, and its README records an
//! OS-keychain store as deferred ("none is shipped"). This module adds the seam
//! the port needs for a private store, under two rules:
//!
//! - it is a **port-only** deployment choice, documented here and in the crate
//!   documentation, never a silently assumed layer;
//! - when no keychain is reachable, the provider falls back to the oracle's own
//!   file store with the oracle's documented properties (owner-only mode, POSIX
//!   permission check, same-UID readability), and reports
//!   [`KeychainStatus::Unavailable`] with the reason instead of pretending.
//!
//! [`crate::LocalCredentialProvider::set`] writes the keychain only when a
//! backend reports [`KeychainStatus::Available`]; a reference is never stored as
//! plaintext *because* a keychain was expected to hold it.

use std::collections::BTreeMap;
use std::fmt;
use std::sync::Mutex;

use crate::error::{CredentialsError, codes};

/// Why this build reaches no OS keychain on this host.
pub const HOST_KEYCHAIN_UNAVAILABLE_REASON: &str = "no OS keychain binding is compiled into this port: \
the crate forbids `unsafe`, so it cannot call the Windows Credential Manager (or a \
Secret Service / Security framework API) directly, and the oracle ships no keychain \
provider either; the documented file fallback ($DSH_HOME/.credentials.yaml, owner-only) \
is used instead";

/// One keychain backend's reachability.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum KeychainStatus {
    /// The backend can store and return values.
    Available,
    /// The backend cannot be used; the value names the reason.
    Unavailable {
        /// Why the backend is unusable.
        reason: String,
    },
}

impl KeychainStatus {
    /// Whether values can be stored.
    #[must_use]
    pub fn is_available(&self) -> bool {
        matches!(self, Self::Available)
    }

    /// The unavailable reason, when there is one.
    #[must_use]
    pub fn reason(&self) -> Option<&str> {
        match self {
            Self::Available => None,
            Self::Unavailable { reason } => Some(reason),
        }
    }
}

/// A backend failure; never contains a value.
#[must_use]
pub fn keychain_error(message: impl Into<String>) -> CredentialsError {
    CredentialsError::new(codes::KEYCHAIN, message)
}

/// One OS keychain backend. The account a reference is stored under is the bare
/// reference name, so a value can never be confused with a record key.
pub trait KeychainBackend: Send + Sync + fmt::Debug {
    /// Stable backend id, reported by [`crate::LocalCredentialProvider::managed_store`].
    fn id(&self) -> &'static str;

    /// Whether this backend can be used at all.
    fn status(&self) -> KeychainStatus;

    /// Read one account's value.
    ///
    /// # Errors
    ///
    /// Fails when the backend is unavailable or the store refuses the read.
    fn get(&self, account: &str) -> Result<Option<String>, CredentialsError>;

    /// Write one account's value.
    ///
    /// # Errors
    ///
    /// Fails when the backend is unavailable or the store refuses the write.
    fn set(&self, account: &str, secret: &str) -> Result<(), CredentialsError>;

    /// Delete one account's value; deleting an absent account is a no-op.
    ///
    /// # Errors
    ///
    /// Fails when the backend is unavailable or the store refuses the delete.
    fn delete(&self, account: &str) -> Result<(), CredentialsError>;
}

/// A backend that is not usable, reporting the reason it cannot be reached.
#[derive(Clone, Debug)]
pub struct UnavailableKeychain {
    reason: String,
}

impl UnavailableKeychain {
    /// Build an unavailable backend with an explicit reason.
    #[must_use]
    pub fn new(reason: impl Into<String>) -> Self {
        Self {
            reason: reason.into(),
        }
    }

    /// Why this backend cannot be used.
    #[must_use]
    pub fn reason(&self) -> &str {
        &self.reason
    }

    fn refuse(&self) -> CredentialsError {
        CredentialsError::new(
            codes::KEYCHAIN_UNAVAILABLE,
            format!(
                "credentials: the keychain backend is unavailable: {}",
                self.reason
            ),
        )
    }
}

impl KeychainBackend for UnavailableKeychain {
    fn id(&self) -> &'static str {
        "unavailable"
    }

    fn status(&self) -> KeychainStatus {
        KeychainStatus::Unavailable {
            reason: self.reason.clone(),
        }
    }

    fn get(&self, _account: &str) -> Result<Option<String>, CredentialsError> {
        Err(self.refuse())
    }

    fn set(&self, _account: &str, _secret: &str) -> Result<(), CredentialsError> {
        Err(self.refuse())
    }

    fn delete(&self, _account: &str) -> Result<(), CredentialsError> {
        Err(self.refuse())
    }
}

/// The backend this build reaches on this host: an explicitly unavailable one.
///
/// A host that gains a safe OS binding injects its backend through
/// [`crate::CredentialProviderConfig::keychain`]; nothing else in the provider
/// changes.
#[must_use]
pub fn host_keychain() -> std::sync::Arc<dyn KeychainBackend> {
    std::sync::Arc::new(UnavailableKeychain::new(HOST_KEYCHAIN_UNAVAILABLE_REASON))
}

/// An in-memory backend for tests and for hosts that inject a safe OS binding.
#[derive(Debug, Default)]
pub struct MemoryKeychain {
    entries: Mutex<BTreeMap<String, String>>,
    available: bool,
}

impl MemoryKeychain {
    /// A usable in-memory store.
    #[must_use]
    pub fn new() -> Self {
        Self {
            entries: Mutex::new(BTreeMap::new()),
            available: true,
        }
    }

    /// An in-memory store reporting the given unavailable reason.
    #[must_use]
    pub fn unavailable(reason: impl Into<String>) -> UnavailableKeychain {
        UnavailableKeychain::new(reason)
    }

    /// Whether the store currently holds a value for `account`.
    #[must_use]
    pub fn contains(&self, account: &str) -> bool {
        self.entries
            .lock()
            .map(|entries| entries.contains_key(account))
            .unwrap_or(false)
    }

    fn locked(
        &self,
    ) -> Result<std::sync::MutexGuard<'_, BTreeMap<String, String>>, CredentialsError> {
        self.entries
            .lock()
            .map_err(|_| keychain_error("credentials: the keychain backend lock is poisoned"))
    }
}

impl KeychainBackend for MemoryKeychain {
    fn id(&self) -> &'static str {
        "memory"
    }

    fn status(&self) -> KeychainStatus {
        if self.available {
            KeychainStatus::Available
        } else {
            KeychainStatus::Unavailable {
                reason: "the in-memory backend was configured as unavailable".to_owned(),
            }
        }
    }

    fn get(&self, account: &str) -> Result<Option<String>, CredentialsError> {
        Ok(self.locked()?.get(account).cloned())
    }

    fn set(&self, account: &str, secret: &str) -> Result<(), CredentialsError> {
        self.locked()?.insert(account.to_owned(), secret.to_owned());
        Ok(())
    }

    fn delete(&self, account: &str) -> Result<(), CredentialsError> {
        self.locked()?.remove(account);
        Ok(())
    }
}
