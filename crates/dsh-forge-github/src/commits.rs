//! GitHub pull-request commit listing through GraphQL, pinned to one head
//! commit across pages.
//!
//! Ports `packages/experimental/forge-github/src/commits.ts`.

use std::collections::BTreeSet;

use async_trait::async_trait;
use dsh_forge::{ChangeRequestRef, ForgeCommit, ForgeCommitList, ForgeFailure};
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use crate::{GitHubUrlError, checked_repository};

/// Commits GitHub returns per GraphQL page, its connection maximum.
pub const PAGE: u64 = 100;

/// The commit-listing GraphQL document.
pub const COMMITS_QUERY: &str = r"query($owner: String!, $name: String!, $number: Int!, $first: Int!, $cursor: String) {
  repository(owner: $owner, name: $name) {
    pullRequest(number: $number) {
      headRefOid
      commits(first: $first, after: $cursor) {
        totalCount
        pageInfo { hasNextPage endCursor }
        nodes { commit { oid messageHeadline authoredDate author { name user { login } } parents(first: 1) { nodes { oid } } } }
      }
    }
  }
}";

/// Runs one `gh` GraphQL request; the parsed JSON body or a coded failure.
#[async_trait]
pub trait GraphqlReader: Send + Sync {
    /// Run the request.
    ///
    /// # Errors
    ///
    /// The read's coded failure.
    async fn read(
        &self,
        args: &[String],
        cancellation: &CancellationToken,
    ) -> Result<Value, ForgeFailure>;
}

/// Why a commit listing was not read.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum CommitListingError {
    /// The repository or number is not valid for inlining.
    #[error("{0}")]
    InvalidRepository(#[from] GitHubUrlError),
    /// GitHub did not list the commits.
    #[error("{0}")]
    Failure(String),
}

/// List a pull request's commits oldest first, at most `limit`, reading pages
/// until the limit or the last commit.
///
/// Every page must report the head and commit count of the first page, and a
/// cursor no earlier page returned.
///
/// # Errors
///
/// An address GitHub refuses to inline, or a coded failure from GitHub or its
/// response.
pub async fn list_commits(
    read: &dyn GraphqlReader,
    reference: &ChangeRequestRef,
    limit: u64,
    cancellation: &CancellationToken,
) -> Result<ForgeCommitList, CommitListingError> {
    let repository = checked_repository(reference)?;
    let mut commits: Vec<ForgeCommit> = Vec::new();
    let mut cursors = BTreeSet::new();
    let mut first: Option<(String, u64)> = None;
    let mut cursor: Option<String> = None;
    loop {
        let first_page = PAGE.min(limit.saturating_sub(commits.len() as u64));
        let mut args = vec![
            "api".to_owned(),
            "graphql".to_owned(),
            "--hostname".to_owned(),
            repository.host.clone(),
            "-f".to_owned(),
            format!("query={COMMITS_QUERY}"),
            "-f".to_owned(),
            format!("owner={}", repository.owner),
            "-f".to_owned(),
            format!("name={}", repository.name),
            "-F".to_owned(),
            format!("number={}", reference.number),
            "-F".to_owned(),
            format!("first={first_page}"),
        ];
        if let Some(cursor) = &cursor {
            args.push("-f".to_owned());
            args.push(format!("cursor={cursor}"));
        }
        let body = read
            .read(&args, cancellation)
            .await
            .map_err(|failure| CommitListingError::Failure(failure.message))?;
        let page = page_of(&body).ok_or_else(|| {
            CommitListingError::Failure(
                "unexpected GitHub response to the commit listing".to_owned(),
            )
        })?;
        let Some(pull) = page else {
            return Err(CommitListingError::Failure(format!(
                "pull request {} was not found",
                reference.number
            )));
        };
        match &first {
            None => first = Some((pull.head.clone(), pull.total)),
            Some((head, total)) if *head != pull.head || *total != pull.total => {
                return Err(CommitListingError::Failure(
                    "The pull request head changed while its commits were read".to_owned(),
                ));
            }
            Some(_) => {}
        }
        commits.extend(pull.commits);
        if !pull.has_next || commits.len() as u64 >= limit {
            return Ok(ForgeCommitList {
                head_sha: pull.head,
                truncated: pull.total > commits.len() as u64,
                commits,
            });
        }
        let Some(end_cursor) = pull.end_cursor else {
            return Err(CommitListingError::Failure(
                "GitHub commit pagination did not advance".to_owned(),
            ));
        };
        if !cursors.insert(end_cursor.clone()) {
            return Err(CommitListingError::Failure(
                "GitHub commit pagination did not advance".to_owned(),
            ));
        }
        cursor = Some(end_cursor);
    }
}

struct Page {
    head: String,
    total: u64,
    has_next: bool,
    end_cursor: Option<String>,
    commits: Vec<ForgeCommit>,
}

fn page_of(body: &Value) -> Option<Option<Page>> {
    // Preserve the distinction between a missing pull request and a malformed
    // response: `data.repository.pullRequest: null` yields `pull: None`.
    let data = body.get("data")?.as_object()?;
    let repository = data.get("repository")?;
    if repository.is_null() {
        return Some(None);
    }
    let pull = repository.get("pullRequest")?;
    if pull.is_null() {
        return Some(None);
    }
    let head = pull.get("headRefOid")?.as_str()?.to_owned();
    let commits = pull.get("commits")?;
    let total = commits.get("totalCount")?.as_u64()?;
    let page_info = commits.get("pageInfo")?;
    let has_next = page_info.get("hasNextPage")?.as_bool()?;
    let end_cursor = match page_info.get("endCursor")? {
        Value::Null => None,
        Value::String(cursor) => Some(cursor.clone()),
        _ => return None,
    };
    let nodes = commits.get("nodes")?.as_array()?;
    let mut mapped = Vec::with_capacity(nodes.len());
    for node in nodes {
        let commit = node.get("commit")?;
        let sha = commit.get("oid")?.as_str()?.to_owned();
        let title = commit.get("messageHeadline")?.as_str()?.to_owned();
        let authored_at = commit.get("authoredDate")?.as_str()?.to_owned();
        let parent = commit
            .get("parents")?
            .get("nodes")?
            .as_array()?
            .first()
            .and_then(|node| node.get("oid"))
            .and_then(Value::as_str)
            .map(str::to_owned);
        let author = commit.get("author").and_then(|author| {
            if author.is_null() {
                return None;
            }
            author
                .get("user")
                .and_then(|user| user.get("login"))
                .and_then(Value::as_str)
                .or_else(|| author.get("name").and_then(Value::as_str))
                .map(str::to_owned)
        });
        mapped.push(ForgeCommit {
            sha,
            parent,
            title,
            author,
            authored_at,
        });
    }
    Some(Some(Page {
        head,
        total,
        has_next,
        end_cursor,
        commits: mapped,
    }))
}
