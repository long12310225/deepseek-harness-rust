//! The change-request facts identities and cadence read.
//!
//! Subset of `packages/experimental/forge/src/types.ts`.

use serde::Serialize;

/// One code host.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Forge {
    GitHub,
    GitLab,
    Gitea,
}

/// A repository on one code host.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct RepositoryRef {
    /// Code host.
    pub forge: Forge,
    /// Host name the repository is served from.
    pub host: String,
    /// Owner or group.
    pub owner: String,
    /// Repository name.
    pub name: String,
}

/// One change request on a repository.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ChangeRequestRef {
    /// Repository.
    pub repository: RepositoryRef,
    /// Change-request number.
    pub number: u64,
}

/// Lifecycle state.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ChangeRequestState {
    Open,
    Closed,
    Merged,
}

/// Whether the host can merge the change request.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Mergeability {
    Mergeable,
    Conflicting,
    Unknown,
}

/// Combined state of the change request's checks.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ChecksRollup {
    Pending,
    Success,
    Failure,
}

/// The facts cadence reads from a brief or snapshot.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct ChangeRequestBrief {
    /// Lifecycle state.
    pub state: ChangeRequestState,
    /// Mergeability.
    pub mergeability: Mergeability,
    /// Checks rollup.
    #[serde(rename = "checksRollup")]
    pub checks_rollup: ChecksRollup,
}
