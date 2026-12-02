//! One telemetry failure.
//!
//! Configuration refusals keep the oracle's exact message text
//! (`session-telemetry-otel: ...`, `session log ...`) and are wrapped in
//! [`TelemetryError::Invalid`]; settings failures keep their
//! [`dsh_settings::SettingsError`] code and message.

/// One telemetry failure.
#[derive(Debug, thiserror::Error)]
pub enum TelemetryError {
    /// A settings document or namespace write failed.
    #[error(transparent)]
    Settings(#[from] dsh_settings::SettingsError),
    /// A consent value, privacy switch, exporter option, or event is invalid.
    #[error("{0}")]
    Invalid(String),
}

impl TelemetryError {
    /// Build one invalid-input failure with the caller's exact text.
    #[must_use]
    pub fn invalid(message: impl Into<String>) -> Self {
        Self::Invalid(message.into())
    }
}

/// One transport failure reported by an [`crate::exporter::ExportSink`].
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{message}")]
pub struct ExportError {
    /// Human-readable transport failure; never contains a record body.
    pub message: String,
}

impl ExportError {
    /// Build one transport failure.
    #[must_use]
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}
