//! The signed-in user's viewed marks on pull-request files through GraphQL,
//! pinned to one head commit.
//!
//! Ports the read half of
//! `packages/experimental/forge-github/src/viewed.ts`.

use std::collections::BTreeSet;

use async_trait::async_trait;
use dsh_forge::{
    ActionFailureCode, ChangeRequestRef, ForgeActionFailure, ForgeViewedFiles, ForgeViewedRequest,
    ForgeViewedState,
};
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use crate::commits::GraphqlReader;
use crate::mutation::{GraphqlMutation, MutationResult};
use crate::pull_request_node::{NodeResult, pull_request_node};
use crate::{GitHubUrlError, checked_repository, is_commit};

/// Files GitHub returns per GraphQL page, its connection maximum.
pub const PAGE: u64 = 100;

/// One page of a pull request's files with the viewer's marks.
pub const VIEWED_QUERY: &str = r"query($owner: String!, $name: String!, $number: Int!, $first: Int!, $cursor: String) {
  repository(owner: $owner, name: $name) {
    pullRequest(number: $number) {
      headRefOid
      files(first: $first, after: $cursor) { totalCount pageInfo { hasNextPage endCursor } nodes { path viewerViewedState } }
    }
  }
}";

/// Mark one file viewed.
pub const MARK_VIEWED_MUTATION: &str = r"mutation($id: ID!, $path: String!) {
  markFileAsViewed(input: { pullRequestId: $id, path: $path }) { clientMutationId }
}";

/// Clear one file's viewed mark.
pub const UNMARK_VIEWED_MUTATION: &str = r"mutation($id: ID!, $path: String!) {
  unmarkFileAsViewed(input: { pullRequestId: $id, path: $path }) { clientMutationId }
}";

/// Why viewed marks were not read.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ViewedReadError {
    /// The repository or number is not valid for inlining.
    #[error("{0}")]
    InvalidRepository(#[from] GitHubUrlError),
    /// The head is not a full commit object name.
    #[error("forge-github: invalid head commit \"{0}\"")]
    InvalidHead(String),
    /// GitHub did not list the marks.
    #[error("{0}")]
    Failure(String),
}

/// Read the viewer's marks on a pull request's files, at most `limit`, reading
/// pages until the limit or the last file.
///
/// Every page must name `head_sha` as the head. A state GitHub adds later reads
/// as `unviewed`.
///
/// # Errors
///
/// A refused address or head, or a coded failure from GitHub.
pub async fn read_viewed(
    read: &dyn GraphqlReader,
    reference: &ChangeRequestRef,
    head_sha: &str,
    limit: u64,
    cancellation: &CancellationToken,
) -> Result<ForgeViewedFiles, ViewedReadError> {
    let repository = checked_repository(reference)?;
    if !is_commit(head_sha) {
        return Err(ViewedReadError::InvalidHead(head_sha.to_owned()));
    }
    let mut files = std::collections::BTreeMap::new();
    let mut listed = 0_u64;
    let mut cursors = BTreeSet::new();
    let mut cursor: Option<String> = None;
    loop {
        let first_page = PAGE.min(limit.saturating_sub(listed));
        let mut args = vec![
            "api".to_owned(),
            "graphql".to_owned(),
            "--hostname".to_owned(),
            repository.host.clone(),
            "-f".to_owned(),
            format!("query={VIEWED_QUERY}"),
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
            .map_err(|failure| ViewedReadError::Failure(failure.message))?;
        let page = page_of(&body).ok_or_else(|| {
            ViewedReadError::Failure(
                "unexpected GitHub response to the viewed file read".to_owned(),
            )
        })?;
        let Some(mut page) = page else {
            return Err(ViewedReadError::Failure(format!(
                "pull request {} was not found",
                reference.number
            )));
        };
        if !page.head.eq_ignore_ascii_case(head_sha) {
            return Err(ViewedReadError::Failure(format!(
                "the pull request head moved from {head_sha} to {}",
                page.head
            )));
        }
        let Some(nodes) = page.files.take() else {
            return Err(ViewedReadError::Failure(
                "GitHub did not list the pull request files".to_owned(),
            ));
        };
        for (path, state) in nodes {
            files.insert(path, state);
        }
        listed += page.listed;
        if !page.has_next || listed >= limit {
            return Ok(ForgeViewedFiles {
                head_sha: page.head,
                truncated: page.total > listed,
                files,
            });
        }
        let Some(end_cursor) = page.end_cursor else {
            return Err(ViewedReadError::Failure(
                "GitHub file pagination did not advance".to_owned(),
            ));
        };
        if !cursors.insert(end_cursor.clone()) {
            return Err(ViewedReadError::Failure(
                "GitHub file pagination did not advance".to_owned(),
            ));
        }
        cursor = Some(end_cursor);
    }
}

struct Page {
    head: String,
    total: u64,
    listed: u64,
    has_next: bool,
    end_cursor: Option<String>,
    files: Option<Vec<(String, ForgeViewedState)>>,
}

fn page_of(body: &Value) -> Option<Option<Page>> {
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
    let files = pull.get("files")?;
    if files.is_null() {
        return Some(Some(Page {
            head,
            total: 0,
            listed: 0,
            has_next: false,
            end_cursor: None,
            files: None,
        }));
    }
    let total = files.get("totalCount")?.as_u64()?;
    let page_info = files.get("pageInfo")?;
    let has_next = page_info.get("hasNextPage")?.as_bool()?;
    let end_cursor = match page_info.get("endCursor")? {
        Value::Null => None,
        Value::String(cursor) => Some(cursor.clone()),
        _ => return None,
    };
    let nodes = files.get("nodes")?.as_array()?;
    let mut mapped = Vec::with_capacity(nodes.len());
    for node in nodes {
        let path = node.get("path")?.as_str()?.to_owned();
        let state = match node.get("viewerViewedState")?.as_str()? {
            "VIEWED" => ForgeViewedState::Viewed,
            "UNVIEWED" => ForgeViewedState::Unviewed,
            "DISMISSED" => ForgeViewedState::Dismissed,
            _ => ForgeViewedState::Unviewed,
        };
        mapped.push((path, state));
    }
    Some(Some(Page {
        head,
        total,
        listed: mapped.len() as u64,
        has_next,
        end_cursor,
        files: Some(mapped),
    }))
}

/// Runs one GraphQL mutation on a host.
#[async_trait]
pub trait GraphqlWriter: Send + Sync {
    /// Send the mutation.
    async fn write(
        &self,
        host: &str,
        mutation: &GraphqlMutation,
        cancellation: &CancellationToken,
    ) -> MutationResult;
}

/// Why a viewed mark was not written.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ViewedWriteError {
    /// The repository or number is not valid for inlining.
    #[error("{0}")]
    InvalidRepository(#[from] GitHubUrlError),
    /// The head is not a full commit object name.
    #[error("forge-github: invalid head commit \"{0}\"")]
    InvalidHead(String),
}

/// Set or clear the viewer's mark on one file.
///
/// GitHub's mutations take no head commit, so the pull request head is read
/// first and the write is refused once it is another commit.
///
/// # Errors
///
/// A refused address or head.
pub async fn write_viewed(
    read: &dyn GraphqlReader,
    write: &dyn GraphqlWriter,
    reference: &ChangeRequestRef,
    request: &ForgeViewedRequest,
    cancellation: &CancellationToken,
) -> Result<Option<ForgeActionFailure>, ViewedWriteError> {
    let repository = checked_repository(reference)?;
    if !is_commit(&request.head_sha) {
        return Err(ViewedWriteError::InvalidHead(request.head_sha.clone()));
    }
    let node = pull_request_node(read, reference, Some(&request.head_sha), cancellation).await?;
    let NodeResult::Id(id) = node else {
        let NodeResult::Failure(failure) = node else {
            unreachable!();
        };
        return Ok(Some(failure));
    };
    let (query, field) = if request.viewed {
        (MARK_VIEWED_MUTATION, "markFileAsViewed")
    } else {
        (UNMARK_VIEWED_MUTATION, "unmarkFileAsViewed")
    };
    let mutation = GraphqlMutation {
        query: query.to_owned(),
        field: field.to_owned(),
        variables: [
            ("id".to_owned(), serde_json::json!(id)),
            ("path".to_owned(), serde_json::json!(request.path)),
        ]
        .into_iter()
        .collect(),
    };
    Ok(
        match write.write(&repository.host, &mutation, cancellation).await {
            MutationResult::Applied(_) => None,
            MutationResult::Failed(message) => Some(ForgeActionFailure {
                code: ActionFailureCode::Failed,
                message,
            }),
            MutationResult::Unknown(message) => Some(ForgeActionFailure {
                code: ActionFailureCode::Unknown,
                message,
            }),
        },
    )
}
