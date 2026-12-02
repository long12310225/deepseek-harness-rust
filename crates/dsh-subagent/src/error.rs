//! Typed failures shared by subagent service and provider operations.
//!
//! Every code names one condition, mirroring the oracle's `SubagentErrorCode`
//! union. A code is reused only when the consumer action is the same.

use std::fmt;

/// Machine-routable subagent failure class.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SubagentErrorCode {
    /// A provider registration or request needs a capability the backend lacks.
    UnsupportedCapability,
    /// A provider with the same name is already registered.
    DuplicateProvider,
    /// No subagent provider is registered under the requested name.
    NoProvider,
    /// The provider was removed or replaced while a delegation started.
    ProviderChanged,
    /// Starting the child would exceed the requested delegation depth.
    DepthExceeded,
    /// A delegation depth is not representable.
    InvalidDepth,
    /// A local child cannot start because its working directory is unavailable.
    WorkingDirectoryUnavailable,
    /// The caller is not the exact live agent, or does not own the target.
    Unauthorized,
    /// The tree's activation capacity is exhausted.
    ActivationLimitReached,
    /// The target activation is closing.
    ActivationClosing,
    /// Releasing an activation's resources failed.
    ActivationTeardownFailed,
    /// A child with the same Session id already exists.
    DuplicateChild,
    /// The subagent tree is draining and admits no new work.
    Draining,
    /// The child accepts no more input after its structured result.
    InputClosed,
    /// `structured_output` was called while accepted input is pending.
    StructuredOutputPendingInput,
    /// The operation was cancelled by its caller.
    Cancelled,
    /// A cold child cannot be restored from its persisted state.
    NotResumable,
    /// The child was not started as continuable and accepts no follow-up.
    NotContinuable,
    /// Continuation needs a live tree root that is absent.
    ContinuationUnavailable,
    /// Continuation needs Session persistence that is absent or failed.
    PersistenceUnavailable,
    /// A requested agent name does not satisfy the naming rule.
    InvalidAgentName,
    /// A requested agent name is already used by a sibling.
    DuplicateAgentName,
    /// An agent path names no member of the tree.
    AgentNameNotFound,
    /// Listing children needs the session-query service.
    SubagentControlQueryUnavailable,
    /// Listing children needs the session-projection service.
    SubagentControlProjectionsUnavailable,
    /// Listing children needs the Session store.
    SubagentControlSessionStoreUnavailable,
    /// The calling agent has no active runtime owner.
    RuntimeOwnerUnavailable,
    /// A persisted subagent record could not be read.
    PersistedStateInvalid,
}

impl SubagentErrorCode {
    /// Stable wire string, matching the oracle's error codes.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::UnsupportedCapability => "UNSUPPORTED_CAPABILITY",
            Self::DuplicateProvider => "DUPLICATE_PROVIDER",
            Self::NoProvider => "NO_PROVIDER",
            Self::ProviderChanged => "PROVIDER_CHANGED",
            Self::DepthExceeded => "DEPTH_EXCEEDED",
            Self::InvalidDepth => "INVALID_DEPTH",
            Self::WorkingDirectoryUnavailable => "WORKING_DIRECTORY_UNAVAILABLE",
            Self::Unauthorized => "UNAUTHORIZED",
            Self::ActivationLimitReached => "ACTIVATION_LIMIT_REACHED",
            Self::ActivationClosing => "ACTIVATION_CLOSING",
            Self::ActivationTeardownFailed => "ACTIVATION_TEARDOWN_FAILED",
            Self::DuplicateChild => "DUPLICATE_CHILD",
            Self::Draining => "DRAINING",
            Self::InputClosed => "INPUT_CLOSED",
            Self::StructuredOutputPendingInput => "STRUCTURED_OUTPUT_PENDING_INPUT",
            Self::Cancelled => "CANCELLED",
            Self::NotResumable => "NOT_RESUMABLE",
            Self::NotContinuable => "NOT_CONTINUABLE",
            Self::ContinuationUnavailable => "CONTINUATION_UNAVAILABLE",
            Self::PersistenceUnavailable => "PERSISTENCE_UNAVAILABLE",
            Self::InvalidAgentName => "INVALID_AGENT_NAME",
            Self::DuplicateAgentName => "DUPLICATE_AGENT_NAME",
            Self::AgentNameNotFound => "AGENT_NAME_NOT_FOUND",
            Self::SubagentControlQueryUnavailable => "SUBAGENT_CONTROL_QUERY_UNAVAILABLE",
            Self::SubagentControlProjectionsUnavailable => {
                "SUBAGENT_CONTROL_PROJECTIONS_UNAVAILABLE"
            }
            Self::SubagentControlSessionStoreUnavailable => {
                "SUBAGENT_CONTROL_SESSION_STORE_UNAVAILABLE"
            }
            Self::RuntimeOwnerUnavailable => "RUNTIME_OWNER_UNAVAILABLE",
            Self::PersistedStateInvalid => "PERSISTED_STATE_INVALID",
        }
    }
}

/// Typed failure for the subagent seam.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SubagentError {
    /// Failure class.
    pub code: SubagentErrorCode,
    /// Reason and next step for the caller.
    pub message: String,
}

impl SubagentError {
    /// Build one typed failure.
    #[must_use]
    pub fn new(code: SubagentErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }

    /// The exact Model-facing text.
    #[must_use]
    pub fn message(&self) -> &str {
        &self.message
    }
}

impl fmt::Display for SubagentError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for SubagentError {}

/// Convenience alias for subagent operations.
pub type SubagentOutcome<T> = Result<T, SubagentError>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_expose_the_oracle_wire_names() {
        assert_eq!(SubagentErrorCode::Unauthorized.as_str(), "UNAUTHORIZED");
        assert_eq!(
            SubagentErrorCode::AgentNameNotFound.as_str(),
            "AGENT_NAME_NOT_FOUND"
        );
        let error = SubagentError::new(SubagentErrorCode::NotResumable, "gone");
        assert_eq!(error.to_string(), "gone");
        assert_eq!(error.code.as_str(), "NOT_RESUMABLE");
    }
}
