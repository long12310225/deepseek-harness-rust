//! Market-index and Git-source failures.

/// An index that violates format 1; `path` is the JSON path of the offending
/// value, such as `$.plugins[0].versions[1].version`.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{path} {reason}")]
pub struct MarketIndexError {
    /// JSON path of the offending value.
    pub path: String,
    /// The violated rule.
    pub reason: String,
}

impl MarketIndexError {
    /// Build one violation.
    #[must_use]
    pub fn new(path: impl Into<String>, reason: impl Into<String>) -> Self {
        Self {
            path: path.into(),
            reason: reason.into(),
        }
    }
}

/// A Git market index address that cannot be used as a source.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct MarketSourceError(pub String);

impl MarketSourceError {
    /// Build one refusal.
    #[must_use]
    pub fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }
}
