//! Review threads of a GitHub pull request at one head commit through GraphQL.
//!
//! Ports the read half of
//! `packages/experimental/forge-github/src/threads.ts`.

use dsh_forge::{
    ChangeRequestRef, DiffSide, ForgeAnchor, ForgeCommentAuthor, ForgeFailure, ForgePendingReview,
    ForgeReviewComment, ForgeReviewData, ForgeReviewEvent, ForgeReviewThread, ReviewSubject,
};
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use crate::activity::viewer_may_comment;
use crate::commits::GraphqlReader;
use crate::{GitHubUrlError, checked_repository};

/// Most nodes GitHub returns in one connection page.
pub const PAGE_SIZE: u64 = 100;

/// First thread page with the head, viewer, and pending review.
pub const REVIEW_QUERY: &str = r"query($owner: String!, $name: String!, $number: Int!, $first: Int!) {
  viewer { login }
  repository(owner: $owner, name: $name) {
    isArchived viewerPermission
    pullRequest(number: $number) {
      id headRefOid locked viewerDidAuthor
      reviews(states: PENDING, first: 100) { nodes { id viewerDidAuthor comments { totalCount } } }
      reviewThreads(first: $first) { pageInfo { hasNextPage endCursor } nodes { id isOutdated isResolved path diffSide startDiffSide line startLine originalLine originalStartLine subjectType viewerCanReply viewerCanResolve viewerCanUnresolve root: comments(first: 1) { nodes { diffHunk commit { oid } originalCommit { oid } } } comments(first: 100) { pageInfo { hasNextPage endCursor } nodes { id state createdAt url body viewerCanUpdate viewerCanDelete author { __typename login avatarUrl(size: 48) } } } } }
    }
  }
}";

/// Following thread page with the head it was read at.
pub const REVIEW_THREADS_QUERY: &str = r"query($id: ID!, $cursor: String!, $first: Int!) {
  node(id: $id) { ... on PullRequest { headRefOid reviewThreads(first: $first, after: $cursor) { pageInfo { hasNextPage endCursor } nodes { id isOutdated isResolved path diffSide startDiffSide line startLine originalLine originalStartLine subjectType viewerCanReply viewerCanResolve viewerCanUnresolve root: comments(first: 1) { nodes { diffHunk commit { oid } originalCommit { oid } } } comments(first: 100) { pageInfo { hasNextPage endCursor } nodes { id state createdAt url body viewerCanUpdate viewerCanDelete author { __typename login avatarUrl(size: 48) } } } } } } }
}";

/// Following comment page of one thread.
pub const THREAD_COMMENTS_QUERY: &str = r"query($id: ID!, $cursor: String!) {
  node(id: $id) { ... on PullRequestReviewThread { comments(first: 100, after: $cursor) { pageInfo { hasNextPage endCursor } nodes { id state createdAt url body viewerCanUpdate viewerCanDelete author { __typename login avatarUrl(size: 48) } } } } }
}";

/// Bounds of one review read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReviewLimits {
    /// Most threads read.
    pub max_review_threads: u64,
    /// Most JSON bytes of all pages together.
    pub max_output_bytes: usize,
}

/// Why review threads were not read.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ReviewReadError {
    /// The repository or number is not valid for inlining.
    #[error("{0}")]
    InvalidRepository(#[from] GitHubUrlError),
    /// GitHub did not provide the threads.
    #[error("{}", .0.message)]
    Failure(ForgeFailure),
}

fn failed(code: &str, message: impl Into<String>) -> ReviewReadError {
    ReviewReadError::Failure(ForgeFailure {
        code: code.to_owned(),
        message: message.into(),
    })
}

fn unexpected() -> ReviewReadError {
    failed(
        "unavailable",
        "unexpected GitHub response to the review thread read",
    )
}

/// Read the review threads of a pull request while its head is `head_sha`.
///
/// # Errors
///
/// A refused address, or a coded failure from GitHub at any page.
pub async fn read_review_threads(
    read: &dyn GraphqlReader,
    reference: &ChangeRequestRef,
    head_sha: &str,
    limits: ReviewLimits,
    cancellation: &CancellationToken,
) -> Result<ForgeReviewData, ReviewReadError> {
    let repository = checked_repository(reference)?;
    let graphql = |args: Vec<String>| async move {
        let body = read
            .read(&args, cancellation)
            .await
            .map_err(ReviewReadError::Failure)?;
        let bytes = serde_json::to_string(&body).map_or(0, |text| text.len());
        Ok::<_, ReviewReadError>((body, bytes))
    };
    let first = graphql(vec![
        "api".to_owned(),
        "graphql".to_owned(),
        "--hostname".to_owned(),
        repository.host.clone(),
        "-f".to_owned(),
        format!("query={REVIEW_QUERY}"),
        "-f".to_owned(),
        format!("owner={}", repository.owner),
        "-f".to_owned(),
        format!("name={}", repository.name),
        "-F".to_owned(),
        format!("number={}", reference.number),
        "-F".to_owned(),
        format!("first={}", PAGE_SIZE.min(limits.max_review_threads)),
    ])
    .await?;
    let Some(first_page) = first_page_of(&first.0) else {
        return Err(unexpected());
    };
    let Some((repository_node, pull)) = first_page else {
        return Err(failed(
            "not-found",
            format!("pull request {} was not found", reference.number),
        ));
    };
    let moved = stale(&pull.head, head_sha);
    if let Some(moved) = moved {
        return Err(moved);
    }
    let mut bytes = first.1;
    let mut page = pull.threads;
    let mut threads = Vec::new();
    let viewer = repository_node.viewer;
    let pending_review = pull.pending;
    let viewer_can_review = viewer_may_comment(
        repository_node.archived,
        repository_node.permission.as_deref(),
        pull.locked,
    );
    let review_events = if !viewer_can_review {
        Vec::new()
    } else if pull.viewer_did_author {
        vec![ForgeReviewEvent::Comment]
    } else {
        vec![
            ForgeReviewEvent::Comment,
            ForgeReviewEvent::Approve,
            ForgeReviewEvent::RequestChanges,
        ]
    };
    let result = |threads: Vec<ForgeReviewThread>, truncated: bool| ForgeReviewData {
        head_sha: head_sha.to_owned(),
        viewer: viewer.clone(),
        threads,
        truncated,
        pending_review: pending_review.clone(),
        viewer_can_review,
        review_events: review_events.clone(),
    };
    let mut thread_cursors = std::collections::BTreeSet::new();
    loop {
        let remaining = limits
            .max_review_threads
            .saturating_sub(threads.len() as u64);
        for node in page.nodes.iter().take(remaining as usize) {
            let Some(mut node) = thread_of(node) else {
                return Err(unexpected());
            };
            let mut comment_cursors = std::collections::BTreeSet::new();
            while node.comments_has_next {
                let Some(cursor) = node.comments_cursor.clone() else {
                    return Err(failed(
                        "unavailable",
                        "GitHub review comment pagination did not advance",
                    ));
                };
                if !comment_cursors.insert(cursor.clone()) {
                    return Err(failed(
                        "unavailable",
                        "GitHub review comment pagination did not advance",
                    ));
                }
                let next = graphql(vec![
                    "api".to_owned(),
                    "graphql".to_owned(),
                    "--hostname".to_owned(),
                    repository.host.clone(),
                    "-f".to_owned(),
                    format!("query={THREAD_COMMENTS_QUERY}"),
                    "-f".to_owned(),
                    format!("id={}", node.id),
                    "-f".to_owned(),
                    format!("cursor={cursor}"),
                ])
                .await?;
                let Some((comments, has_next, end_cursor)) = comments_page_of(&next.0) else {
                    return Err(unexpected());
                };
                bytes += next.1;
                if bytes > limits.max_output_bytes {
                    return Ok(result(threads, true));
                }
                node.comments.extend(comments);
                node.comments_has_next = has_next;
                node.comments_cursor = end_cursor;
            }
            if !node.comments.is_empty() {
                threads.push(to_thread(&node, head_sha));
            }
        }
        if threads.len() as u64 >= limits.max_review_threads || !page.has_next {
            return Ok(result(threads, page.has_next));
        }
        let Some(cursor) = page.end_cursor else {
            return Err(failed(
                "unavailable",
                "GitHub review thread pagination did not advance",
            ));
        };
        if !thread_cursors.insert(cursor.clone()) {
            return Err(failed(
                "unavailable",
                "GitHub review thread pagination did not advance",
            ));
        }
        let next = graphql(vec![
            "api".to_owned(),
            "graphql".to_owned(),
            "--hostname".to_owned(),
            repository.host.clone(),
            "-f".to_owned(),
            format!("query={REVIEW_THREADS_QUERY}"),
            "-f".to_owned(),
            format!("id={}", pull.id),
            "-f".to_owned(),
            format!("cursor={cursor}"),
            "-F".to_owned(),
            format!(
                "first={}",
                PAGE_SIZE.min(
                    limits
                        .max_review_threads
                        .saturating_sub(threads.len() as u64)
                )
            ),
        ])
        .await?;
        let Some((head, threads_page)) = next_page_of(&next.0) else {
            return Err(unexpected());
        };
        if let Some(moved) = stale(&head, head_sha) {
            return Err(moved);
        }
        bytes += next.1;
        if bytes > limits.max_output_bytes {
            return Ok(result(threads, true));
        }
        page = threads_page;
    }
}

fn stale(head: &str, expected: &str) -> Option<ReviewReadError> {
    if head.eq_ignore_ascii_case(expected) {
        None
    } else {
        Some(failed(
            "stale",
            format!("the pull request head moved from {expected} to {head}"),
        ))
    }
}

struct RepositoryNode {
    archived: bool,
    permission: Option<String>,
    viewer: Option<String>,
}

struct Pull {
    id: String,
    head: String,
    locked: bool,
    viewer_did_author: bool,
    pending: Option<ForgePendingReview>,
    threads: ThreadPage,
}

struct ThreadPage {
    has_next: bool,
    end_cursor: Option<String>,
    nodes: Vec<Value>,
}

fn first_page_of(body: &Value) -> Option<Option<(RepositoryNode, Pull)>> {
    let data = body.get("data")?;
    let viewer = data
        .get("viewer")
        .filter(|viewer| !viewer.is_null())
        .and_then(|viewer| viewer.get("login"))
        .and_then(Value::as_str)
        .map(str::to_owned);
    let repository = data.get("repository")?;
    if repository.is_null() {
        return Some(None);
    }
    let pull = repository.get("pullRequest")?;
    if pull.is_null() {
        return Some(None);
    }
    let permission = match repository.get("viewerPermission")? {
        Value::Null => None,
        Value::String(value) => Some(value.clone()),
        _ => return None,
    };
    let reviews = pull.get("reviews")?.get("nodes")?.as_array()?;
    let pending = match reviews
        .iter()
        .find(|review| review.get("viewerDidAuthor").and_then(Value::as_bool) == Some(true))
    {
        Some(review) => Some(ForgePendingReview {
            id: review.get("id")?.as_str()?.to_owned(),
            comments: review.get("comments")?.get("totalCount")?.as_u64()?,
        }),
        None => None,
    };
    let threads = thread_page_of(pull.get("reviewThreads")?)?;
    Some(Some((
        RepositoryNode {
            archived: repository.get("isArchived")?.as_bool()?,
            permission,
            viewer,
        },
        Pull {
            id: pull.get("id")?.as_str()?.to_owned(),
            head: pull.get("headRefOid")?.as_str()?.to_owned(),
            locked: pull.get("locked")?.as_bool()?,
            viewer_did_author: pull.get("viewerDidAuthor")?.as_bool()?,
            pending,
            threads,
        },
    )))
}

fn thread_page_of(page: &Value) -> Option<ThreadPage> {
    let page_info = page.get("pageInfo")?;
    let has_next = page_info.get("hasNextPage")?.as_bool()?;
    let end_cursor = match page_info.get("endCursor")? {
        Value::Null => None,
        Value::String(cursor) => Some(cursor.clone()),
        _ => return None,
    };
    Some(ThreadPage {
        has_next,
        end_cursor,
        nodes: page.get("nodes")?.as_array()?.clone(),
    })
}

fn next_page_of(body: &Value) -> Option<(String, ThreadPage)> {
    let node = body
        .get("data")?
        .get("node")
        .filter(|node| !node.is_null())?;
    Some((
        node.get("headRefOid")?.as_str()?.to_owned(),
        thread_page_of(node.get("reviewThreads")?)?,
    ))
}

fn comments_page_of(body: &Value) -> Option<(Vec<Value>, bool, Option<String>)> {
    let node = body
        .get("data")?
        .get("node")
        .filter(|node| !node.is_null())?;
    let comments = node.get("comments")?;
    let page_info = comments.get("pageInfo")?;
    let has_next = page_info.get("hasNextPage")?.as_bool()?;
    let end_cursor = match page_info.get("endCursor")? {
        Value::Null => None,
        Value::String(cursor) => Some(cursor.clone()),
        _ => return None,
    };
    Some((
        comments.get("nodes")?.as_array()?.clone(),
        has_next,
        end_cursor,
    ))
}

struct ThreadNode {
    id: String,
    is_outdated: bool,
    is_resolved: bool,
    path: String,
    diff_side: DiffSide,
    start_diff_side: Option<DiffSide>,
    line: Option<u64>,
    start_line: Option<u64>,
    original_line: Option<u64>,
    original_start_line: Option<u64>,
    subject: ReviewSubject,
    viewer_can_reply: bool,
    viewer_can_resolve: bool,
    viewer_can_unresolve: bool,
    diff_hunk: Option<String>,
    commit: Option<String>,
    original_commit: Option<String>,
    comments: Vec<Value>,
    comments_has_next: bool,
    comments_cursor: Option<String>,
}

fn side(value: &str) -> DiffSide {
    if value == "LEFT" {
        DiffSide::Left
    } else {
        DiffSide::Right
    }
}

fn thread_of(node: &Value) -> Option<ThreadNode> {
    let root = node.get("root")?.get("nodes")?.as_array()?.first();
    let diff_hunk = root
        .and_then(|root| root.get("diffHunk"))
        .and_then(Value::as_str)
        .filter(|hunk| !hunk.is_empty())
        .map(str::to_owned);
    let commit = root
        .and_then(|root| root.get("commit"))
        .filter(|commit| !commit.is_null())
        .and_then(|commit| commit.get("oid"))
        .and_then(Value::as_str)
        .map(str::to_owned);
    let original_commit = root
        .and_then(|root| root.get("originalCommit"))
        .filter(|commit| !commit.is_null())
        .and_then(|commit| commit.get("oid"))
        .and_then(Value::as_str)
        .map(str::to_owned);
    let comments = node.get("comments")?;
    let page_info = comments.get("pageInfo")?;
    let comments_has_next = page_info.get("hasNextPage")?.as_bool()?;
    let comments_cursor = match page_info.get("endCursor")? {
        Value::Null => None,
        Value::String(cursor) => Some(cursor.clone()),
        _ => return None,
    };
    Some(ThreadNode {
        id: node.get("id")?.as_str()?.to_owned(),
        is_outdated: node.get("isOutdated")?.as_bool()?,
        is_resolved: node.get("isResolved")?.as_bool()?,
        path: node.get("path")?.as_str()?.to_owned(),
        diff_side: side(node.get("diffSide")?.as_str()?),
        start_diff_side: node.get("startDiffSide")?.as_str().map(side),
        line: node.get("line")?.as_u64(),
        start_line: node.get("startLine")?.as_u64(),
        original_line: node.get("originalLine")?.as_u64(),
        original_start_line: node.get("originalStartLine")?.as_u64(),
        subject: if node.get("subjectType")?.as_str()? == "FILE" {
            ReviewSubject::File
        } else {
            ReviewSubject::Line
        },
        viewer_can_reply: node.get("viewerCanReply")?.as_bool()?,
        viewer_can_resolve: node.get("viewerCanResolve")?.as_bool()?,
        viewer_can_unresolve: node.get("viewerCanUnresolve")?.as_bool()?,
        diff_hunk,
        commit,
        original_commit,
        comments: comments.get("nodes")?.as_array()?.clone(),
        comments_has_next,
        comments_cursor,
    })
}

fn to_thread(node: &ThreadNode, head: &str) -> ForgeReviewThread {
    let line = node.subject == ReviewSubject::Line;
    let same_side = node.start_diff_side.is_none() || node.start_diff_side == Some(node.diff_side);
    let placed = line
        && !node.is_outdated
        && node.line.is_some()
        && node
            .commit
            .as_deref()
            .is_some_and(|commit| commit.eq_ignore_ascii_case(head));
    let current = if placed {
        node.line
            .map(|end| anchor(head, same_side.then_some(node.start_line).flatten(), end))
    } else {
        None
    };
    let original = if line && node.original_line.is_some() {
        node.original_commit.as_ref().map(|commit| {
            anchor(
                commit,
                same_side.then_some(node.original_start_line).flatten(),
                node.original_line.unwrap_or_default(),
            )
        })
    } else {
        None
    };
    ForgeReviewThread {
        id: node.id.clone(),
        path: node.path.clone(),
        side: node.diff_side,
        subject: node.subject,
        current,
        original,
        diff_hunk: node.diff_hunk.clone(),
        resolved: node.is_resolved,
        viewer_can_reply: node.viewer_can_reply,
        viewer_can_resolve: if node.is_resolved {
            node.viewer_can_unresolve
        } else {
            node.viewer_can_resolve
        },
        comments: node.comments.iter().filter_map(to_comment).collect(),
    }
}

fn anchor(commit: &str, start: Option<u64>, end: u64) -> ForgeAnchor {
    let start = start
        .filter(|start| *start >= 1 && *start <= end)
        .unwrap_or(end);
    ForgeAnchor {
        commit: commit.to_owned(),
        start_line: start,
        end_line: end,
    }
}

fn to_comment(node: &Value) -> Option<ForgeReviewComment> {
    let author = node
        .get("author")
        .filter(|author| !author.is_null())
        .and_then(|author| {
            Some(ForgeCommentAuthor {
                login: author.get("login")?.as_str()?.to_owned(),
                avatar_url: author
                    .get("avatarUrl")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
                bot: author.get("__typename").and_then(Value::as_str) == Some("Bot"),
            })
        });
    Some(ForgeReviewComment {
        id: node.get("id")?.as_str()?.to_owned(),
        author,
        body: node.get("body")?.as_str()?.to_owned(),
        created_at: node.get("createdAt")?.as_str()?.to_owned(),
        pending: node.get("state").and_then(Value::as_str) == Some("PENDING"),
        url: node.get("url").and_then(Value::as_str).map(str::to_owned),
        viewer_can_edit: node.get("viewerCanUpdate")?.as_bool()?,
        viewer_can_delete: node.get("viewerCanDelete")?.as_bool()?,
    })
}
