//! Typed Agent Teams failures.

use std::fmt;

/// One stable Team failure.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TeamError {
    /// Stable machine code recorded on the tool result.
    pub code: String,
    /// Actionable reason.
    pub message: String,
}

impl TeamError {
    /// Build one failure.
    #[must_use]
    pub fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
        }
    }
}

impl fmt::Display for TeamError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for TeamError {}

/// Convenience alias for Team operations.
pub type TeamOutcome<T> = Result<T, TeamError>;

/// Stable Team error codes.
pub mod codes {
    /// Team mode is off for the Session.
    pub const TEAM_DISABLED: &str = "TEAM_DISABLED";
    /// The task limit was reached.
    pub const TEAM_TASK_LIMIT: &str = "TEAM_TASK_LIMIT";
    /// The addressed task does not exist.
    pub const TEAM_TASK_NOT_FOUND: &str = "TEAM_TASK_NOT_FOUND";
    /// The compare-and-set revision is stale.
    pub const TEAM_TASK_STALE_REVISION: &str = "TEAM_TASK_STALE_REVISION";
    /// The addressed task is a deleted tombstone.
    pub const TEAM_TASK_DELETED: &str = "TEAM_TASK_DELETED";
    /// The caller may not mutate this task.
    pub const TEAM_TASK_UNAUTHORIZED: &str = "TEAM_TASK_UNAUTHORIZED";
    /// Another member already owns the task.
    pub const TEAM_TASK_ALREADY_CLAIMED: &str = "TEAM_TASK_ALREADY_CLAIMED";
    /// The transition is blocked by task state or dependencies.
    pub const TEAM_TASK_BLOCKED: &str = "TEAM_TASK_BLOCKED";
    /// The transition is not legal from the current state.
    pub const TEAM_TASK_INVALID_TRANSITION: &str = "TEAM_TASK_INVALID_TRANSITION";
    /// The task still blocks another active task.
    pub const TEAM_TASK_HAS_DEPENDENTS: &str = "TEAM_TASK_HAS_DEPENDENTS";
    /// Only the Team Lead may perform this transition.
    pub const TEAM_LEAD_REQUIRED: &str = "TEAM_LEAD_REQUIRED";
    /// The assignee is not a continuable descendant.
    pub const TEAM_MEMBER_NOT_FOUND: &str = "TEAM_MEMBER_NOT_FOUND";
    /// A task argument is invalid.
    pub const TEAM_INVALID_ARGUMENT: &str = "TEAM_INVALID_ARGUMENT";
    /// A write scope is not a workspace-relative prefix.
    pub const TEAM_INVALID_WRITE_SCOPE: &str = "TEAM_INVALID_WRITE_SCOPE";
    /// The dependency graph contains a cycle.
    pub const TEAM_TASK_DEPENDENCY_CYCLE: &str = "TEAM_TASK_DEPENDENCY_CYCLE";
    /// A committed task revision was visible but persistence was not confirmed.
    pub const TEAM_TASK_PERSISTENCE_UNCONFIRMED: &str = "TEAM_TASK_PERSISTENCE_UNCONFIRMED";
    /// The durable Team projection failed.
    pub const TEAM_STATE_CORRUPT: &str = "TEAM_STATE_CORRUPT";
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn errors_carry_stable_codes() {
        let error = TeamError::new(codes::TEAM_DISABLED, "enable it");
        assert_eq!(error.to_string(), "enable it");
        assert_eq!(error.code, "TEAM_DISABLED");
    }
}
