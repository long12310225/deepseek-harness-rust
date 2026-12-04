//! Classified Office kit failures shared by storage, reads, and conversion.
//!
//! Ports `packages/document/office-kit/src/errors.ts`. Cancellation and raw I/O
//! are outside the oracle's classified vocabulary; they use `cancelled` and
//! `io` codes that consumers translate (D-038).

use std::fmt;

/// Every classified Office kit failure code.
pub const OFFICE_KIT_ERROR_CODES: [&str; 11] = [
    "input-too-large",
    "output-too-large",
    "invalid-document",
    "unsupported-format",
    "invalid-output",
    "timeout",
    "unavailable",
    "failed",
    "busy",
    "source-changed",
    "invalid-request",
];

/// A classified Office kit failure.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OfficeKitError {
    /// Stable category suitable for a conversion consumer.
    pub code: &'static str,
    /// Diagnostic explaining the failure.
    pub message: String,
}

impl OfficeKitError {
    /// Build a failure with an explicit code.
    #[must_use]
    pub fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }

    /// The converter output is not a complete, regular output of the expected
    /// kind.
    #[must_use]
    pub fn invalid_output(message: impl Into<String>) -> Self {
        Self::new("invalid-output", message)
    }

    /// The output exceeds its byte limit.
    #[must_use]
    pub fn output_too_large(message: impl Into<String>) -> Self {
        Self::new("output-too-large", message)
    }

    /// The service is absent, disposed, or cannot make room.
    #[must_use]
    pub fn unavailable(message: impl Into<String>) -> Self {
        Self::new("unavailable", message)
    }

    /// The caller withdrew the operation.
    #[must_use]
    pub fn cancelled() -> Self {
        Self::new("cancelled", "the Office operation was cancelled")
    }

    /// An underlying filesystem failure.
    #[must_use]
    pub fn io(error: impl fmt::Display) -> Self {
        Self::new("io", format!("filesystem failure: {error}"))
    }
}

impl fmt::Display for OfficeKitError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}: {}", self.code, self.message)
    }
}

impl std::error::Error for OfficeKitError {}
