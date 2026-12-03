//! Machine-routable Session working-directory failures.
//!
//! Ports `packages/session/working-directory/src/error.ts`:
//!
//! - `WORKING_DIRECTORY_INVALID` - a requested directory is empty or otherwise
//!   malformed.
//! - `WORKING_DIRECTORY_NOT_FOUND` - the requested directory does not exist or
//!   is not a directory; the caller picks another path.
//! - `WORKING_DIRECTORY_UNAVAILABLE` - neither the current directory nor the
//!   original project exists, or the owning service was disposed.

/// Stable codes of every [`WorkingDirectoryError`].
pub const WORKING_DIRECTORY_ERROR_CODES: [&str; 3] = [
    "WORKING_DIRECTORY_INVALID",
    "WORKING_DIRECTORY_NOT_FOUND",
    "WORKING_DIRECTORY_UNAVAILABLE",
];

/// Session working-directory failure carrying a stable code.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum WorkingDirectoryError {
    /// A requested directory is empty or otherwise malformed.
    #[error("WORKING_DIRECTORY_INVALID: {0}")]
    Invalid(String),
    /// The requested directory does not exist or is not a directory.
    #[error("WORKING_DIRECTORY_NOT_FOUND: {0}")]
    NotFound(String),
    /// Neither the current directory nor the original project exists, or the
    /// service was disposed.
    #[error("WORKING_DIRECTORY_UNAVAILABLE: {0}")]
    Unavailable(String),
    /// The caller cancelled the operation before it committed.
    #[error("cancelled")]
    Cancelled,
}

impl WorkingDirectoryError {
    /// Build an invalid-request failure.
    #[must_use]
    pub fn invalid(message: impl Into<String>) -> Self {
        Self::Invalid(message.into())
    }

    /// Build a missing-directory failure.
    #[must_use]
    pub fn not_found(message: impl Into<String>) -> Self {
        Self::NotFound(message.into())
    }

    /// Build an unavailable failure.
    #[must_use]
    pub fn unavailable(message: impl Into<String>) -> Self {
        Self::Unavailable(message.into())
    }

    /// The service-disposed failure the oracle throws after disposal.
    #[must_use]
    pub fn disposed() -> Self {
        Self::Unavailable("working-directory service disposed".to_owned())
    }

    /// Stable machine code.
    #[must_use]
    pub fn code(&self) -> &'static str {
        match self {
            Self::Invalid(_) => "WORKING_DIRECTORY_INVALID",
            Self::NotFound(_) => "WORKING_DIRECTORY_NOT_FOUND",
            Self::Unavailable(_) => "WORKING_DIRECTORY_UNAVAILABLE",
            Self::Cancelled => "CANCELLED",
        }
    }

    /// Model-facing message without the code prefix.
    #[must_use]
    pub fn message(&self) -> &str {
        match self {
            Self::Invalid(message) | Self::NotFound(message) | Self::Unavailable(message) => {
                message
            }
            Self::Cancelled => "cancelled",
        }
    }
}
