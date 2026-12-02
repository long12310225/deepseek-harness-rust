//! Spill vocabulary: the storage request, its opaque locator, and the ref a
//! backend returns.

use dsh_types::{SessionId, ToolCallId};
use std::fmt;

/// Spill storage backend: persist the full text and return a locator.
///
/// Semantics every implementation must honor:
/// - `save_text` persists the FULL content verbatim and returns an opaque
///   locator, the exact byte length, and model-facing retrieval guidance.
/// - Storage is scoped by the request's owner session; the backend chooses a
///   private location and a collision-free name derived from — never equal to —
///   the caller's suggested name.
/// - `save_text` rejects on a real storage failure; the caller decides how to
///   degrade (the shipped policy keeps the inline result).
#[async_trait::async_trait]
pub trait SpillStore: Send + Sync {
    /// Persist `input.content` to a session-scoped spill artifact.
    async fn save_text(&self, input: SaveTextSpill) -> Result<SpillRef, SpillError>;
}

/// Opaque model-facing handle for one spilled artifact.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SpillLocator(String);

impl SpillLocator {
    /// Admit one backend-produced locator.
    #[must_use]
    pub fn new(locator: impl Into<String>) -> Self {
        Self(locator.into())
    }

    /// Borrow the locator text.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for SpillLocator {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl From<String> for SpillLocator {
    fn from(value: String) -> Self {
        Self(value)
    }
}

impl From<&str> for SpillLocator {
    fn from(value: &str) -> Self {
        Self(value.to_owned())
    }
}

/// Save-time storage namespace for a spilled artifact.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SpillOwner {
    /// Session that owns the artifact.
    pub session_id: SessionId,
}

/// Producer of a spilled artifact.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SpillSource {
    /// A tool result, identified by its model-issued call id.
    Tool {
        /// The tool whose result was spilled.
        tool_name: String,
        /// The model-issued call id the result belongs to.
        call_id: ToolCallId,
        /// A short human label for the artifact.
        label: String,
    },
    /// A captured session-reference transcript.
    SessionReference {
        /// Session whose projected conversation was captured.
        session_id: SessionId,
        /// Host-provided label for the referenced session.
        label: String,
    },
}

/// One request to persist text to a spill artifact.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SaveTextSpill {
    /// Owning session.
    pub owner: SpillOwner,
    /// Producer description.
    pub source: SpillSource,
    /// A caller-suggested base name; a hint, never a path.
    pub suggested_name: String,
    /// The full text to persist.
    pub content: String,
}

/// A saved spill artifact.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SpillRef {
    /// Opaque model-facing handle.
    pub locator: SpillLocator,
    /// Exact UTF-8 byte count written.
    pub bytes: u64,
    /// Backend-specific retrieval guidance.
    pub retrieval_hint: String,
}

/// A real storage failure. Callers own degradation.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{message}")]
pub struct SpillError {
    /// Human-readable failure detail.
    pub message: String,
}

impl SpillError {
    /// Build one storage failure.
    #[must_use]
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}
