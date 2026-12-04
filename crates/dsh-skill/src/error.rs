//! Typed skill failures shared by the registry, providers, and the `skill` tool.
//!
//! Ports the codes of `packages/skill/skill/src/error.ts`; cancellation has no
//! oracle code because the oracle rethrows the abort reason.

/// No visible skill has the name, or it disappeared.
pub const SKILL_NOT_FOUND: &str = "SKILL_NOT_FOUND";
/// The skill exists but its invocation policy excludes model calls.
pub const SKILL_NOT_MODEL_INVOCABLE: &str = "SKILL_NOT_MODEL_INVOCABLE";
/// A provider returned a candidate or definition that violates the contract.
pub const SKILL_INVALID_DEFINITION: &str = "SKILL_INVALID_DEFINITION";
/// Reading a skill file failed for a reason other than absence.
pub const SKILL_READ_FAILED: &str = "SKILL_READ_FAILED";
/// The caller withdrew the lookup.
pub const CANCELLED: &str = "CANCELLED";

/// A typed skill failure with a stable machine-readable code.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{code}: {message}")]
pub struct SkillError {
    /// Stable routing code.
    pub code: &'static str,
    /// Human-readable message.
    pub message: String,
}

impl SkillError {
    /// Build a failure with an explicit code.
    #[must_use]
    pub fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }

    /// A provider contract violation.
    #[must_use]
    pub fn invalid(message: impl Into<String>) -> Self {
        Self::new(SKILL_INVALID_DEFINITION, message)
    }

    /// The caller withdrew the lookup.
    #[must_use]
    pub fn cancelled() -> Self {
        Self::new(CANCELLED, "skill lookup cancelled")
    }
}
