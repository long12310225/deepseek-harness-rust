//! Typed connector account failures.

use std::fmt;

/// The requested operation could not start because another is active.
pub const CLI_ACCOUNT_BUSY: &str = "CLI_ACCOUNT_BUSY";
/// The runtime has been disposed.
pub const CLI_ACCOUNT_DISPOSED: &str = "CLI_ACCOUNT_DISPOSED";
/// The operation or command was cancelled.
pub const CLI_ACCOUNT_CANCELLED: &str = "CLI_ACCOUNT_CANCELLED";

/// A connector account failure.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CliAccountError {
    /// Stable machine code.
    pub code: &'static str,
    /// Human-readable message.
    pub message: String,
}

impl CliAccountError {
    /// Build a failure.
    #[must_use]
    pub fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }

    /// The runtime is busy with another operation.
    #[must_use]
    pub fn busy(name: &str) -> Self {
        Self::new(
            CLI_ACCOUNT_BUSY,
            format!("{name}: another account operation is in progress"),
        )
    }

    /// The runtime has been disposed.
    #[must_use]
    pub fn disposed(name: &str) -> Self {
        Self::new(CLI_ACCOUNT_DISPOSED, format!("{name}: plugin disposed"))
    }

    /// The operation or command was cancelled.
    #[must_use]
    pub fn cancelled(name: &str) -> Self {
        Self::new(
            CLI_ACCOUNT_CANCELLED,
            format!("{name}: account operation cancelled"),
        )
    }
}

impl fmt::Display for CliAccountError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}: {}", self.code, self.message)
    }
}

impl std::error::Error for CliAccountError {}
