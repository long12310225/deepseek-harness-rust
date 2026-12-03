//! Machine-routable worktree creation, entry, exit, and restoration failures.
//!
//! Ports `packages/experimental/worktree/src/error.ts`.

/// Every [`WorktreeError`] code, in the oracle's order.
pub const WORKTREE_ERROR_CODES: [&str; 9] = [
    "WORKTREE_INVALID_ARGUMENT",
    "WORKTREE_ALREADY_EXISTS",
    "WORKTREE_LOCKED",
    "WORKTREE_NOT_FOUND",
    "WORKTREE_NOT_ENTERED",
    "WORKTREE_COMMAND_FAILED",
    "WORKTREE_OUTPUT_TOO_LARGE",
    "WORKTREE_TIMEOUT",
    "WORKTREE_UNAVAILABLE",
];

/// Worktree failure carrying a stable code.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum WorktreeError {
    /// The branch name, start revision, or restoration request violates a
    /// documented constraint.
    #[error("WORKTREE_INVALID_ARGUMENT: {0}")]
    Invalid(String),
    /// The branch or checkout path already exists.
    #[error("WORKTREE_ALREADY_EXISTS: {0}")]
    AlreadyExists(String),
    /// Git keeps the missing checkout's registration locked.
    #[error("WORKTREE_LOCKED: {0}")]
    Locked(String),
    /// The pool holds no registered worktree of that name.
    #[error("WORKTREE_NOT_FOUND: {0}")]
    NotFound(String),
    /// The Session's working directory lies in no worktree its log records.
    #[error("WORKTREE_NOT_ENTERED: {0}")]
    NotEntered(String),
    /// A Git or directory-allocation command exited unsuccessfully.
    #[error("WORKTREE_COMMAND_FAILED: {0}")]
    CommandFailed(String),
    /// A command's output exceeded the configured bound.
    #[error("WORKTREE_OUTPUT_TOO_LARGE: {0}")]
    OutputTooLarge(String),
    /// A command exceeded the configured deadline.
    #[error("WORKTREE_TIMEOUT: {0}")]
    Timeout(String),
    /// The worktree service was disposed.
    #[error("WORKTREE_UNAVAILABLE: {0}")]
    Unavailable(String),
    /// The caller cancelled before the operation committed.
    #[error("cancelled")]
    Cancelled,
    /// A dependency refusal keeps its own machine code, as the oracle's
    /// retained-failure wrapper preserves a foreign `HarnessError`.
    #[error("{code}: {message}")]
    Foreign {
        /// The dependency's stable code (`SANDBOX_*`, `WORKING_DIRECTORY_*`).
        code: String,
        /// The dependency's model-facing message.
        message: String,
    },
}

impl WorktreeError {
    /// Stable machine code.
    #[must_use]
    pub fn code(&self) -> &str {
        match self {
            Self::Invalid(_) => "WORKTREE_INVALID_ARGUMENT",
            Self::AlreadyExists(_) => "WORKTREE_ALREADY_EXISTS",
            Self::Locked(_) => "WORKTREE_LOCKED",
            Self::NotFound(_) => "WORKTREE_NOT_FOUND",
            Self::NotEntered(_) => "WORKTREE_NOT_ENTERED",
            Self::CommandFailed(_) => "WORKTREE_COMMAND_FAILED",
            Self::OutputTooLarge(_) => "WORKTREE_OUTPUT_TOO_LARGE",
            Self::Timeout(_) => "WORKTREE_TIMEOUT",
            Self::Unavailable(_) => "WORKTREE_UNAVAILABLE",
            Self::Cancelled => "CANCELLED",
            Self::Foreign { code, .. } => code,
        }
    }

    /// Message without the code prefix.
    #[must_use]
    pub fn message(&self) -> &str {
        match self {
            Self::Invalid(message)
            | Self::AlreadyExists(message)
            | Self::Locked(message)
            | Self::NotFound(message)
            | Self::NotEntered(message)
            | Self::CommandFailed(message)
            | Self::OutputTooLarge(message)
            | Self::Timeout(message)
            | Self::Unavailable(message) => message,
            Self::Cancelled => "cancelled",
            Self::Foreign { message, .. } => message,
        }
    }

    /// The same routable identity with retained-artifact context in front of
    /// its message, matching the oracle's `retainedFailure`.
    #[must_use]
    pub fn retained(self, context: &str) -> Self {
        let message = format!("{context} {}", self.message());
        match self {
            Self::Invalid(_) => Self::Invalid(message),
            Self::AlreadyExists(_) => Self::AlreadyExists(message),
            Self::Locked(_) => Self::Locked(message),
            Self::NotFound(_) => Self::NotFound(message),
            Self::NotEntered(_) => Self::NotEntered(message),
            Self::CommandFailed(_) => Self::CommandFailed(message),
            Self::OutputTooLarge(_) => Self::OutputTooLarge(message),
            Self::Timeout(_) => Self::Timeout(message),
            Self::Unavailable(_) => Self::Unavailable(message),
            Self::Cancelled => Self::Cancelled,
            Self::Foreign { code, .. } => Self::Foreign { code, message },
        }
    }
}
