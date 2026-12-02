//! One failure of the model catalog.
//!
//! The oracle words provider lookup failures in `@deepseek-ai/dsh-llm`
//! (`no adapter registered for provider "..."`, `NO_ADAPTER`) and catalog
//! metadata failures with `INVALID_CATALOG`. This crate keeps both messages
//! verbatim and adds the same stable codes to source-document failures.

/// Stable codes for catalog failures.
pub mod codes {
    /// No registered provider route answers to the requested key.
    pub const NO_ADAPTER: &str = "NO_ADAPTER";
    /// A catalog entry, route, or source document is malformed.
    pub const INVALID_CATALOG: &str = "INVALID_CATALOG";
    /// A catalog source document declares a version this build does not read.
    pub const SOURCE_VERSION: &str = "MODEL_CATALOG_SOURCE_VERSION";
}

/// A catalog failure: a stable code plus the human-readable message.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum CatalogError {
    /// The provider route is not part of this catalog.
    #[error("no adapter registered for provider \"{provider}\"")]
    NoRoute {
        /// The provider key that was requested.
        provider: String,
    },
    /// A route, entry, reasoning declaration, or source document is invalid.
    #[error("{message}")]
    Invalid {
        /// Stable code for the refusal.
        code: &'static str,
        /// Human-readable message.
        message: String,
    },
}

impl CatalogError {
    /// Build one malformed-input failure.
    #[must_use]
    pub fn invalid(message: impl Into<String>) -> Self {
        Self::Invalid {
            code: codes::INVALID_CATALOG,
            message: message.into(),
        }
    }

    /// Build one unsupported-source-version failure.
    #[must_use]
    pub fn source_version(version: u32) -> Self {
        Self::Invalid {
            code: codes::SOURCE_VERSION,
            message: format!(
                "model-catalog: unsupported catalog source version {version}; expected 1"
            ),
        }
    }

    /// The failure's stable code.
    #[must_use]
    pub fn code(&self) -> &'static str {
        match self {
            Self::NoRoute { .. } => codes::NO_ADAPTER,
            Self::Invalid { code, .. } => code,
        }
    }

    /// The failure's message text without its code.
    #[must_use]
    pub fn message(&self) -> String {
        self.to_string()
    }
}
