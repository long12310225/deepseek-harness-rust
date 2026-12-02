//! One settings failure with a stable machine-readable code.
//!
//! The oracle words most refusals as plain `Error`/`TypeError` messages, plus a
//! dedicated `SettingsConflictError` whose `code` is `SETTINGS_CONFLICT`. The
//! port keeps every message verbatim and adds a stable code to each failure;
//! the code assignment is a port-only addition recorded in the crate docs.

/// Stable codes for settings failures.
pub mod codes {
    /// A write expected a revision the namespace no longer stands at.
    pub const CONFLICT: &str = "SETTINGS_CONFLICT";
    /// The namespace names no configurable plugin entry.
    pub const UNKNOWN_NAMESPACE: &str = "SETTINGS_UNKNOWN_NAMESPACE";
    /// The namespace declares no volatile field, so it has no form.
    pub const NO_VOLATILE_FIELDS: &str = "SETTINGS_NO_VOLATILE_FIELDS";
    /// An edit addressed a field that is not volatile.
    pub const NOT_VOLATILE: &str = "SETTINGS_NOT_VOLATILE";
    /// A value does not satisfy its schema.
    pub const INVALID_VALUE: &str = "SETTINGS_INVALID_VALUE";
    /// A write input or a path edit is malformed.
    pub const INVALID_INPUT: &str = "SETTINGS_INVALID_INPUT";
    /// The settings document cannot be parsed or has the wrong layout.
    pub const INVALID_DOCUMENT: &str = "SETTINGS_INVALID_DOCUMENT";
    /// The settings document declares a version this build does not read.
    pub const DOCUMENT_VERSION: &str = "SETTINGS_DOCUMENT_VERSION";
    /// Reading or writing the document failed.
    pub const IO: &str = "SETTINGS_IO";
    /// Another process held the writer lock past the wait bound.
    pub const LOCK_TIMEOUT: &str = "SETTINGS_LOCK_TIMEOUT";
    /// The plugin instance already registered a page policy.
    pub const POLICY_CONFIGURED: &str = "SETTINGS_POLICY_CONFIGURED";
    /// The store was disposed before the operation ran.
    pub const DISPOSED: &str = "SETTINGS_DISPOSED";
}

/// A settings failure: a stable code plus the oracle's message text.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{message}")]
pub struct SettingsError {
    /// Stable machine-readable code.
    pub code: &'static str,
    /// Human-readable message; never contains a secret value.
    pub message: String,
    /// Revision a conflicting write expected, when the failure is a conflict.
    pub expected: Option<u64>,
    /// Revision the namespace actually stands at, when the failure is a conflict.
    pub actual: Option<u64>,
}

impl SettingsError {
    /// Build one failure.
    #[must_use]
    pub fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            expected: None,
            actual: None,
        }
    }

    /// The stale-revision refusal, worded exactly like `SettingsConflictError`.
    #[must_use]
    pub fn conflict(ns: &str, expected: u64, actual: u64) -> Self {
        let mut error = Self::new(
            codes::CONFLICT,
            format!(
                "settings namespace \"{ns}\" changed since it was read (expected revision {expected}, now {actual})"
            ),
        );
        error.expected = Some(expected);
        error.actual = Some(actual);
        error
    }

    /// Wrap one filesystem failure without quoting file contents.
    #[must_use]
    pub fn io(filename: &std::path::Path, action: &str, error: &std::io::Error) -> Self {
        Self::new(
            codes::IO,
            format!("settings: cannot {action} {}: {error}", filename.display()),
        )
    }
}
