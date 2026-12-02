//! One credential-store failure with a stable machine-readable code.
//!
//! The oracle (`packages/credentials/credentials-local`) words every diagnostic
//! as a plain `Error`/`TypeError` whose message starts with `credentials-local: `.
//! The port keeps those message texts verbatim and carries the code the Rust
//! side needs for routing; the code assignment itself is a port-only addition
//! recorded in the crate documentation.

/// Stable codes for credential-store failures.
pub mod codes {
    /// A reference is not a POSIX shell identifier.
    pub const INVALID_REF: &str = "CREDENTIALS_INVALID_REF";
    /// A record key is not `<scope>/<id>`.
    pub const INVALID_KEY: &str = "CREDENTIALS_INVALID_KEY";
    /// The credentials document cannot be parsed or has the wrong layout.
    pub const INVALID_DOCUMENT: &str = "CREDENTIALS_INVALID_DOCUMENT";
    /// A stored record does not match the record grammar.
    pub const INVALID_RECORD: &str = "CREDENTIALS_INVALID_RECORD";
    /// An empty reference value was supplied or found.
    pub const EMPTY_VALUE: &str = "CREDENTIALS_EMPTY_VALUE";
    /// The document is readable beyond its owner.
    pub const PERMISSIONS: &str = "CREDENTIALS_PERMISSIONS";
    /// Reading or writing the document failed.
    pub const IO: &str = "CREDENTIALS_IO";
    /// Another process held the document writer lock past the wait bound.
    pub const LOCK_TIMEOUT: &str = "CREDENTIALS_LOCK_TIMEOUT";
    /// The provider was disposed before the operation ran.
    pub const DISPOSED: &str = "CREDENTIALS_DISPOSED";
    /// The configured keychain backend failed.
    pub const KEYCHAIN: &str = "CREDENTIALS_KEYCHAIN";
    /// No OS keychain backend is available in this build.
    pub const KEYCHAIN_UNAVAILABLE: &str = "CREDENTIALS_KEYCHAIN_UNAVAILABLE";
}

/// A credential-store failure: a stable code plus the oracle's message text.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{message}")]
pub struct CredentialsError {
    /// Stable machine-readable code.
    pub code: &'static str,
    /// Human-readable message; never contains a secret value.
    pub message: String,
}

impl CredentialsError {
    /// Build one failure.
    #[must_use]
    pub fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }

    /// Wrap one filesystem failure without quoting file contents.
    #[must_use]
    pub fn io(filename: &std::path::Path, action: &str, error: &std::io::Error) -> Self {
        Self::new(
            codes::IO,
            format!(
                "credentials-local: cannot {action} {}: {error}",
                filename.display()
            ),
        )
    }
}
