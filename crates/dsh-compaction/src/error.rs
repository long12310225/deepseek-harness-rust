//! One classified compaction failure with a stable machine-readable code.

use std::fmt;

/// Classification of a compaction failure.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CompactionErrorKind {
    /// The durable compaction lock is held, or the caller is not idle.
    Busy,
    /// A compaction request was cancelled.
    Cancelled,
    /// The selected surface span changed while work was in flight.
    Changed,
    /// Summarization failed, or the summary did not shrink the context.
    Summary,
    /// The commit stage failed.
    Commit,
    /// The durability checkpoint failed.
    Persistence,
    /// Invalid configuration.
    Config,
    /// The summary could not be represented as reviewable content.
    UnsupportedContent,
    /// Summarization hit the generation cap.
    MaxTokens,
    /// Provider or transport failure carrying the provider's own code.
    Llm,
    /// Invalid session, surface, or durable value state.
    Invalid,
}

impl CompactionErrorKind {
    /// Stable failure-class code.
    #[must_use]
    pub fn code(self) -> &'static str {
        match self {
            Self::Busy => "busy",
            Self::Cancelled => "cancelled",
            Self::Changed => "changed",
            Self::Summary => "summary",
            Self::Commit => "commit",
            Self::Persistence => "persistence",
            Self::Config => "CONFIG",
            Self::UnsupportedContent => "UNSUPPORTED_CONTENT",
            Self::MaxTokens => "MAX_TOKENS",
            Self::Llm => "LLM",
            Self::Invalid => "INVALID",
        }
    }
}

/// One compaction failure.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub struct CompactionError {
    kind: CompactionErrorKind,
    code: String,
    message: String,
    offload_images: Option<u64>,
}

impl CompactionError {
    /// Build one classified failure with an explicit code.
    #[must_use]
    pub fn new(
        kind: CompactionErrorKind,
        code: impl Into<String>,
        message: impl Into<String>,
    ) -> Self {
        Self {
            kind,
            code: code.into(),
            message: message.into(),
            offload_images: None,
        }
    }

    /// Build a failure whose code is the failure class code.
    #[must_use]
    pub fn classified(kind: CompactionErrorKind, message: impl Into<String>) -> Self {
        Self::new(kind, kind.code(), message)
    }

    /// The durable compaction lock is held, or the caller is busy.
    #[must_use]
    pub fn busy(message: impl Into<String>) -> Self {
        Self::classified(CompactionErrorKind::Busy, message)
    }

    /// The request was cancelled.
    #[must_use]
    pub fn cancelled(message: impl Into<String>) -> Self {
        Self::classified(CompactionErrorKind::Cancelled, message)
    }

    /// The selected surface changed.
    #[must_use]
    pub fn changed(message: impl Into<String>) -> Self {
        Self::classified(CompactionErrorKind::Changed, message)
    }

    /// Summarization failed.
    #[must_use]
    pub fn summary(message: impl Into<String>) -> Self {
        Self::classified(CompactionErrorKind::Summary, message)
    }

    /// The commit stage failed.
    #[must_use]
    pub fn commit(message: impl Into<String>) -> Self {
        Self::classified(CompactionErrorKind::Commit, message)
    }

    /// The durability checkpoint failed.
    #[must_use]
    pub fn persistence(message: impl Into<String>) -> Self {
        Self::classified(CompactionErrorKind::Persistence, message)
    }

    /// Invalid configuration.
    #[must_use]
    pub fn config(message: impl Into<String>) -> Self {
        Self::classified(CompactionErrorKind::Config, message)
    }

    /// Invalid session or surface state.
    #[must_use]
    pub fn invalid(message: impl Into<String>) -> Self {
        Self::classified(CompactionErrorKind::Invalid, message)
    }

    /// The summary cannot be represented as text.
    #[must_use]
    pub fn unsupported_content(message: impl Into<String>) -> Self {
        Self::classified(CompactionErrorKind::UnsupportedContent, message)
    }

    /// Summarization was truncated at the generation cap.
    #[must_use]
    pub fn max_tokens(message: impl Into<String>) -> Self {
        Self::classified(CompactionErrorKind::MaxTokens, message)
    }

    /// A provider or transport failure with the provider's own code.
    #[must_use]
    pub fn llm(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self::new(CompactionErrorKind::Llm, code, message)
    }

    /// Record how many request images must still be omitted for the request to fit.
    #[must_use]
    pub fn with_offload_images(mut self, count: u64) -> Self {
        self.offload_images = Some(count);
        self
    }

    /// Failure class.
    #[must_use]
    pub fn kind(&self) -> CompactionErrorKind {
        self.kind
    }

    /// Stable machine-readable code.
    #[must_use]
    pub fn code(&self) -> &str {
        &self.code
    }

    /// Human-readable diagnostic.
    #[must_use]
    pub fn message(&self) -> &str {
        &self.message
    }

    /// Images the failing request still needs omitted.
    #[must_use]
    pub fn offload_images(&self) -> Option<u64> {
        self.offload_images
    }
}

impl fmt::Display for CompactionError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.message)
    }
}
