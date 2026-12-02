//! The account failure taxonomy.
//!
//! Port of `packages/account/deepseek-account/src/protocol.ts` (`PlatformAuthError`,
//! `AccountUnauthorizedError`) and the `SignInErrorCode` union of its `types.ts`.
//! The oracle words every protocol failure as `account: <code>`; the port keeps
//! that text verbatim and adds a [`AccountErrorCode::Config`] class for the
//! deployment configuration the oracle rejects with a plain `Error`.

use std::fmt;

use serde::{Deserialize, Serialize};

/// Safe failure codes rendered through the caller's locale dictionary.
///
/// The first five are the oracle's `SignInErrorCode` union, verbatim. `Config`
/// is port-only: the oracle rejects a bad deployment configuration with a plain
/// `Error` that no surface classifies, and the port needs a code for it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AccountErrorCode {
    /// `fetch` returned no response; includes a request timeout.
    NoResponse,
    /// An HTTP or account-detail retrieval failure.
    Network,
    /// Invalid response or authorization data.
    Protocol,
    /// The authorization attempt expired.
    Expired,
    /// Local credential access or commit failed.
    Storage,
    /// Deployment configuration the service cannot run with (port-only).
    Config,
}

impl AccountErrorCode {
    /// The wire tag of this code.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::NoResponse => "no-response",
            Self::Network => "network",
            Self::Protocol => "protocol",
            Self::Expired => "expired",
            Self::Storage => "storage",
            Self::Config => "config",
        }
    }
}

impl fmt::Display for AccountErrorCode {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// One account failure: a stable code, the oracle's message text, and a cause.
#[derive(Debug)]
pub struct AccountError {
    /// Stable machine-readable classification.
    pub code: AccountErrorCode,
    /// Human-readable message. A platform failure reads `account: <code>`;
    /// a configuration failure keeps the oracle's own sentence. Neither ever
    /// carries a token, a code verifier, or a response body.
    pub message: String,
    /// Underlying failure, when there is one.
    pub cause: Option<Box<dyn std::error::Error + Send + Sync>>,
}

impl AccountError {
    /// One platform failure carrying the oracle's `account: <code>` text.
    #[must_use]
    pub fn new(code: AccountErrorCode) -> Self {
        Self {
            code,
            message: format!("account: {code}"),
            cause: None,
        }
    }

    /// A failure whose message the oracle words itself.
    #[must_use]
    pub fn with_message(code: AccountErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            cause: None,
        }
    }

    /// A deployment-configuration failure.
    #[must_use]
    pub fn config(message: impl Into<String>) -> Self {
        Self::with_message(AccountErrorCode::Config, message)
    }

    /// Attach the underlying failure without changing the code or the text.
    #[must_use]
    pub fn caused_by(mut self, cause: impl Into<Box<dyn std::error::Error + Send + Sync>>) -> Self {
        self.cause = Some(cause.into());
        self
    }

    /// Whether this failure carries `code`.
    #[must_use]
    pub fn is(&self, code: AccountErrorCode) -> bool {
        self.code == code
    }

    /// The oracle's storage failure, raised for every credential-store refusal
    /// on the account record path.
    #[must_use]
    pub fn storage() -> Self {
        Self::new(AccountErrorCode::Storage)
    }

    /// The oracle's protocol failure.
    #[must_use]
    pub fn protocol() -> Self {
        Self::new(AccountErrorCode::Protocol)
    }
}

impl fmt::Display for AccountError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for AccountError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        self.cause
            .as_deref()
            .map(|cause| cause as &(dyn std::error::Error + 'static))
    }
}

impl From<dsh_credentials::CredentialsError> for AccountError {
    fn from(error: dsh_credentials::CredentialsError) -> Self {
        Self::storage().caused_by(error)
    }
}

/// Message of the reserved-or-duplicate deployment header refusal.
pub const RESERVED_HEADER_MESSAGE: &str =
    "account: requestHeaders contains a reserved or duplicate header";

/// Message of the malformed deployment header refusal.
pub const INVALID_HEADER_MESSAGE: &str = "account: requestHeaders contains an invalid header";

/// Message of the inference-origin configuration refusal.
pub const INFERENCE_ORIGIN_MESSAGE: &str = "account: inferenceOrigin must be an HTTP(S) origin \
     without credentials, path, query or fragment";
