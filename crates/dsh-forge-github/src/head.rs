//! Head-branch lookups and head/base commit reads.
//!
//! Ports `HEAD_QUERY`, `PULL_REQUEST_COMMITS_QUERY`, `mapHeadResponse`, and
//! `mapPullRequestCommitsResponse` from
//! `packages/experimental/forge-github/src/graphql.ts`.

use dsh_forge::{ChangeRequestRef, RepositoryRef};
use serde_json::Value;

use crate::is_commit;

/// Head-branch lookup; open pull requests for one branch.
pub const HEAD_QUERY: &str = r"query($owner: String!, $name: String!, $branch: String!) {
  repository(owner: $owner, name: $name) {
    defaultBranchRef { name }
    pullRequests(headRefName: $branch, states: OPEN, first: 20, orderBy: { field: CREATED_AT, direction: DESC }) { nodes { number isCrossRepository } }
  }
}";

/// Head and base commits of one pull request.
pub const PULL_REQUEST_COMMITS_QUERY: &str = r"query($owner: String!, $name: String!, $number: Int!) {
  repository(owner: $owner, name: $name) { pullRequest(number: $number) { headRefOid baseRefOid } }
}";

/// Why a head-branch lookup was refused.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum HeadLookupError {
    /// The response was malformed.
    #[error("forge-github: unexpected GitHub response to the head branch lookup")]
    Malformed,
    /// The repository is not visible.
    #[error("forge-github: repository {0}/{1} is not visible")]
    NotVisible(String, String),
}

/// Both commits of one pull request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PullRequestCommits {
    /// Commit at the head.
    pub head: String,
    /// Base commit GitHub recorded with that head.
    pub base: String,
}

/// Map a head-branch lookup into open change requests.
///
/// # Errors
///
/// A malformed response or an invisible repository.
pub fn map_head_response(
    body: &Value,
    repository: &RepositoryRef,
    branch: &str,
) -> Result<Vec<ChangeRequestRef>, HeadLookupError> {
    let found = body
        .get("data")
        .and_then(|data| data.get("repository"))
        .ok_or(HeadLookupError::Malformed)?;
    if found.is_null() {
        return Err(HeadLookupError::NotVisible(
            repository.owner.clone(),
            repository.name.clone(),
        ));
    }
    if found
        .get("defaultBranchRef")
        .filter(|default| !default.is_null())
        .and_then(|default| default.get("name"))
        .and_then(Value::as_str)
        == Some(branch)
    {
        return Ok(Vec::new());
    }
    let nodes = found
        .get("pullRequests")
        .and_then(|pull| pull.get("nodes"))
        .and_then(Value::as_array)
        .ok_or(HeadLookupError::Malformed)?;
    let mut references = Vec::new();
    for node in nodes {
        let number = node
            .get("number")
            .and_then(Value::as_u64)
            .ok_or(HeadLookupError::Malformed)?;
        let cross = node
            .get("isCrossRepository")
            .and_then(Value::as_bool)
            .ok_or(HeadLookupError::Malformed)?;
        if cross {
            continue;
        }
        references.push(ChangeRequestRef {
            repository: repository.clone(),
            number,
        });
    }
    Ok(references)
}

/// Map a head/base commit read, requiring both to be full object names.
#[must_use]
pub fn map_pull_request_commits_response(body: &Value) -> Option<PullRequestCommits> {
    let pull = body.get("data")?.get("repository")?.get("pullRequest")?;
    let head = pull.get("headRefOid")?.as_str()?;
    let base = pull.get("baseRefOid")?.as_str()?;
    if !is_commit(head) || !is_commit(base) {
        return None;
    }
    Some(PullRequestCommits {
        head: head.to_owned(),
        base: base.to_owned(),
    })
}
