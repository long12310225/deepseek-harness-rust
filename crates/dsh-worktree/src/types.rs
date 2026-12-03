//! Public requests and results for creating, entering, exiting, and restoring
//! a retained worktree.
//!
//! Ports `packages/experimental/worktree/src/types.ts`; every JSON field is the
//! oracle's camelCase spelling so a record round-trips through the session log.

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// A new checkout from a locally available commit, branch, or tag, or from a
/// remote branch fetched first.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateWorktreeRequest {
    /// New branch name, also the relative checkout directory; omission
    /// generates a name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Local revision to resolve before creation; omission selects `HEAD`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
    /// Fetch `from` from its remote before resolving it.
    #[serde(default)]
    pub fetch: bool,
}

/// Committed Git baseline and the calling Session's resulting working
/// directory.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreatedWorktree {
    /// Canonical absolute checkout directory.
    pub path: PathBuf,
    /// Newly created branch name.
    pub branch: String,
    /// Resolved commit object name.
    pub base_commit: String,
    /// Canonical root of the source checkout.
    pub repository_root: PathBuf,
}

/// An existing checkout in the worktree pool of the checkout the calling
/// Session works in.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnterWorktreeRequest {
    /// Checkout directory relative to the pool.
    pub name: String,
}

/// An existing checkout the calling Session entered.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EnteredWorktree {
    /// Canonical absolute checkout directory.
    pub path: PathBuf,
    /// Branch checked out there at entry; absent on a detached `HEAD`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    /// Canonical root of the checkout whose pool holds the worktree.
    pub repository_root: PathBuf,
}

/// Stage of one creation or restoration, reported before it begins.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CreateWorktreePhase {
    /// Fetching the remote base branch of a creation that asks for it.
    Fetch,
    /// Validating the request, allocating the checkout directory, and creating
    /// the branch.
    Prepare,
    /// Writing the files and, for a creation, entering the checkout.
    Checkout,
}

impl CreateWorktreePhase {
    /// The oracle's wire spelling.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Fetch => "fetch",
            Self::Prepare => "prepare",
            Self::Checkout => "checkout",
        }
    }
}

/// A removed checkout to check out again at its recorded directory.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RestoreWorktreeRequest {
    /// Canonical checkout directory the worktree had.
    pub path: PathBuf,
    /// Branch the worktree had checked out.
    pub branch: String,
    /// Commit the branch started from.
    pub base_commit: String,
    /// Canonical root of the source checkout.
    pub repository_root: PathBuf,
}

/// Outcome of one restoration.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RestoredWorktree {
    /// Checkout directory, present again.
    pub path: PathBuf,
    /// Whether the branch no longer existed and was created again.
    pub branch_recreated: bool,
}

/// One checkout in a Session's log and whether that Session, rather than a
/// fork ancestor, created it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorktreeCreation {
    /// The recorded checkout.
    pub worktree: CreatedWorktree,
    /// False for a creation inside the fork-inherited prefix.
    pub owned: bool,
}

/// Process-local state of one archive-triggered cleanup of a checkout.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorktreeCleanup {
    /// Monotonic attempt number within this host lifetime.
    pub revision: u64,
    /// Attempt status.
    pub status: WorktreeCleanupStatus,
}

/// Status of one archive cleanup attempt.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum WorktreeCleanupStatus {
    /// The background inspection has not settled.
    Scheduled,
    /// A use, policy, or Git state keeps the checkout.
    Retained,
    /// The checkout was removed.
    Removed,
    /// Removal threw and may have left a partial directory.
    Failed,
}

/// The worktree a Session left through [`super::WorktreeService::exit`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", untagged)]
pub enum ExitedWorktree {
    /// A checkout this Session created.
    Created(CreatedWorktree),
    /// An existing checkout the Session entered.
    Entered(EnteredWorktree),
}

impl ExitedWorktree {
    /// The recorded checkout directory.
    #[must_use]
    pub fn path(&self) -> &std::path::Path {
        match self {
            Self::Created(created) => &created.path,
            Self::Entered(entered) => &entered.path,
        }
    }

    /// The checkout the Session returned to.
    #[must_use]
    pub fn repository_root(&self) -> &std::path::Path {
        match self {
            Self::Created(created) => &created.repository_root,
            Self::Entered(entered) => &entered.repository_root,
        }
    }
}
