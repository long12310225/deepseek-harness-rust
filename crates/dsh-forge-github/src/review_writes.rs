//! Writes to review threads and the pending review through GraphQL mutations,
//! each after a head check.
//!
//! Ports `packages/experimental/forge-github/src/review-writes.ts`.

use std::collections::BTreeMap;

use dsh_forge::{
    ChangeRequestRef, DiffSide, ForgeLineComment, ForgeReviewEvent, ForgeReviewWrite,
    ForgeReviewWriteKind, ForgeReviewWriteResult, ReviewWriteFailureCode,
};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use crate::commits::GraphqlReader;
use crate::mutation::{GhRunner, GraphqlMutation, MutationResult, send_mutation};
use crate::{GitHubUrlError, checked_repository};

/// The pull request, its head, and the signed-in user's pending review.
pub const WRITE_CHECK_QUERY: &str = r"query($owner: String!, $name: String!, $number: Int!) {
  repository(owner: $owner, name: $name) { pullRequest(number: $number) { id headRefOid reviews(states: PENDING, first: 100) { nodes { id viewerDidAuthor } } } }
}";

/// The same check plus the pull request that holds the target thread or comment.
pub const WRITE_TARGET_CHECK_QUERY: &str = r"query($owner: String!, $name: String!, $number: Int!, $target: ID!) {
  repository(owner: $owner, name: $name) { pullRequest(number: $number) { id headRefOid reviews(states: PENDING, first: 100) { nodes { id viewerDidAuthor } } } }
  target: node(id: $target) { ... on PullRequestReviewThread { pullRequest { id } } ... on PullRequestReviewComment { pullRequest { id } } }
}";

/// Start a pending review at a commit, with the line threads.
pub const ADD_REVIEW_MUTATION: &str = r"mutation($pull: ID!, $commit: GitObjectID!, $threads: [DraftPullRequestReviewThread]) {
  addPullRequestReview(input: { pullRequestId: $pull, commitOID: $commit, threads: $threads }) { pullRequestReview { id } }
}";

/// Add one line thread to a pending review.
pub const ADD_THREAD_MUTATION: &str = r"mutation($review: ID!, $path: String!, $body: String!, $line: Int!, $side: DiffSide!, $startLine: Int, $startSide: DiffSide) {
  addPullRequestReviewThread(input: {
    pullRequestReviewId: $review, path: $path, body: $body, line: $line, side: $side, startLine: $startLine, startSide: $startSide
  }) { thread { id } }
}";

/// Reply to a thread, inside a pending review when set.
pub const REPLY_MUTATION: &str = r"mutation($thread: ID!, $body: String!, $review: ID) {
  addPullRequestReviewThreadReply(input: { pullRequestReviewThreadId: $thread, body: $body, pullRequestReviewId: $review }) { comment { id } }
}";

/// Mark a thread resolved.
pub const RESOLVE_MUTATION: &str = "mutation($thread: ID!) { resolveReviewThread(input: { threadId: $thread }) { thread { id } } }";
/// Mark a thread unresolved.
pub const UNRESOLVE_MUTATION: &str = "mutation($thread: ID!) { unresolveReviewThread(input: { threadId: $thread }) { thread { id } } }";
/// Replace a review comment's text.
pub const EDIT_COMMENT_MUTATION: &str = r"mutation($comment: ID!, $body: String!) {
  updatePullRequestReviewComment(input: { pullRequestReviewCommentId: $comment, body: $body }) { pullRequestReviewComment { id } }
}";
/// Delete a review comment.
pub const DELETE_COMMENT_MUTATION: &str = "mutation($comment: ID!) { deletePullRequestReviewComment(input: { id: $comment }) { clientMutationId } }";
/// Submit a pending review.
pub const SUBMIT_REVIEW_MUTATION: &str = r"mutation($review: ID!, $event: PullRequestReviewEvent!, $body: String) {
  submitPullRequestReview(input: { pullRequestReviewId: $review, event: $event, body: $body }) { pullRequestReview { id } }
}";
/// Delete a pending review with its comments.
pub const DELETE_REVIEW_MUTATION: &str = "mutation($review: ID!) { deletePullRequestReview(input: { pullRequestReviewId: $review }) { pullRequestReview { id } } }";

/// Why a review write did not run.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ReviewWriteError {
    /// The repository or number is not valid for inlining.
    #[error("{0}")]
    InvalidRepository(#[from] GitHubUrlError),
    /// The caller cancelled before a mutation was sent.
    #[error("review write cancelled")]
    Cancelled,
}

/// Write to the review threads or the pending review of a pull request.
///
/// One read checks the head and, for thread/comment writes, that the pull
/// request holds the target. Mutations are never retried.
///
/// # Errors
///
/// A refused address, or the caller's cancellation before a mutation.
pub async fn write_github_review(
    read: &dyn GraphqlReader,
    gh: &dyn GhRunner,
    reference: &ChangeRequestRef,
    write: &ForgeReviewWrite,
    cancellation: &CancellationToken,
) -> Result<ForgeReviewWriteResult, ReviewWriteError> {
    let repository = checked_repository(reference)?;
    let target = target_of(&write.kind);
    let mut args = vec![
        "api".to_owned(),
        "graphql".to_owned(),
        "--hostname".to_owned(),
        repository.host.clone(),
        "-f".to_owned(),
        format!(
            "query={}",
            if target.is_some() {
                WRITE_TARGET_CHECK_QUERY
            } else {
                WRITE_CHECK_QUERY
            }
        ),
        "-f".to_owned(),
        format!("owner={}", repository.owner),
        "-f".to_owned(),
        format!("name={}", repository.name),
        "-F".to_owned(),
        format!("number={}", reference.number),
    ];
    if let Some(target) = &target {
        args.push("-f".to_owned());
        args.push(format!("target={target}"));
    }
    let checked = match read.read(&args, cancellation).await {
        Ok(body) => body,
        Err(failure) => {
            return Ok(failure_result(
                ReviewWriteFailureCode::Failed,
                failure.message,
            ));
        }
    };
    let Some(check) = check_of(&checked, target.is_some()) else {
        return Ok(failure_result(
            ReviewWriteFailureCode::Failed,
            "unexpected GitHub response to the pull request check".to_owned(),
        ));
    };
    if !check.head.eq_ignore_ascii_case(&write.head_sha) {
        return Ok(failure_result(
            ReviewWriteFailureCode::Stale,
            format!(
                "the pull request head moved from {} to {}",
                write.head_sha, check.head
            ),
        ));
    }
    if target.is_some() && check.target_pull.as_deref() != Some(check.pull.as_str()) {
        return Ok(failure_result(
            ReviewWriteFailureCode::Failed,
            format!(
                "{} is not a review thread or comment of pull request {}",
                target.unwrap_or_default(),
                reference.number
            ),
        ));
    }
    let pending = check.pending;
    if cancellation.is_cancelled() {
        return Err(ReviewWriteError::Cancelled);
    }
    let send = async |mutation: GraphqlMutation| {
        send_mutation(gh, &repository.host, &mutation, cancellation).await
    };
    match &write.kind {
        ForgeReviewWriteKind::Reply {
            thread,
            body,
            pending: in_pending,
        } => {
            if !in_pending && pending.is_some() {
                return Ok(failure_result(
                    ReviewWriteFailureCode::Failed,
                    "GitHub adds a reply to the pending review while one exists; submit or discard it first"
                        .to_owned(),
                ));
            }
            let review = if *in_pending {
                match ensure_pending(&send, pending.as_deref(), &check.pull, &write.head_sha).await
                {
                    Ok(review) => Some(review),
                    Err(result) => return Ok(result),
                }
            } else {
                None
            };
            Ok(done(
                send(mutation(
                    REPLY_MUTATION,
                    "addPullRequestReviewThreadReply",
                    [
                        ("thread".to_owned(), json!(thread)),
                        ("body".to_owned(), json!(body)),
                        ("review".to_owned(), json!(review)),
                    ],
                ))
                .await,
            ))
        }
        ForgeReviewWriteKind::Resolve { thread, resolved } => Ok(done(
            send(mutation(
                if *resolved {
                    RESOLVE_MUTATION
                } else {
                    UNRESOLVE_MUTATION
                },
                if *resolved {
                    "resolveReviewThread"
                } else {
                    "unresolveReviewThread"
                },
                [("thread".to_owned(), json!(thread))],
            ))
            .await,
        )),
        ForgeReviewWriteKind::EditComment { comment, body } => Ok(done(
            send(mutation(
                EDIT_COMMENT_MUTATION,
                "updatePullRequestReviewComment",
                [
                    ("comment".to_owned(), json!(comment)),
                    ("body".to_owned(), json!(body)),
                ],
            ))
            .await,
        )),
        ForgeReviewWriteKind::DeleteComment { comment } => Ok(done(
            send(mutation(
                DELETE_COMMENT_MUTATION,
                "deletePullRequestReviewComment",
                [("comment".to_owned(), json!(comment))],
            ))
            .await,
        )),
        ForgeReviewWriteKind::AddPending { comment } => match pending {
            Some(review) => {
                let mut variables = draft_thread(comment);
                variables.insert("review".to_owned(), json!(review));
                Ok(done(
                    send(mutation(
                        ADD_THREAD_MUTATION,
                        "addPullRequestReviewThread",
                        variables,
                    ))
                    .await,
                ))
            }
            None => Ok(done(
                send(mutation(
                    ADD_REVIEW_MUTATION,
                    "addPullRequestReview",
                    [
                        ("pull".to_owned(), json!(check.pull)),
                        ("commit".to_owned(), json!(write.head_sha)),
                        ("threads".to_owned(), json!([draft_thread_value(comment)])),
                    ],
                ))
                .await,
            )),
        },
        ForgeReviewWriteKind::SubmitPending {
            review,
            event,
            body,
        } => {
            if pending.as_deref() != Some(review.as_str()) {
                return Ok(missing_review(review));
            }
            Ok(done(
                send(mutation(
                    SUBMIT_REVIEW_MUTATION,
                    "submitPullRequestReview",
                    [
                        ("review".to_owned(), json!(review)),
                        ("event".to_owned(), json!(event_name(*event))),
                        ("body".to_owned(), json!(body)),
                    ],
                ))
                .await,
            ))
        }
        ForgeReviewWriteKind::DiscardPending { review } => {
            if pending.as_deref() != Some(review.as_str()) {
                return Ok(missing_review(review));
            }
            Ok(done(
                send(mutation(
                    DELETE_REVIEW_MUTATION,
                    "deletePullRequestReview",
                    [("review".to_owned(), json!(review))],
                ))
                .await,
            ))
        }
    }
}

struct Check {
    pull: String,
    head: String,
    pending: Option<String>,
    target_pull: Option<String>,
}

fn check_of(body: &Value, has_target: bool) -> Option<Check> {
    let data = body.get("data")?;
    let pull = data.get("repository")?.get("pullRequest")?;
    let pull_id = pull.get("id")?.as_str()?.to_owned();
    let head = pull.get("headRefOid")?.as_str()?.to_owned();
    let reviews = pull.get("reviews")?.get("nodes")?.as_array()?;
    let pending = reviews
        .iter()
        .find(|review| review.get("viewerDidAuthor").and_then(Value::as_bool) == Some(true))
        .and_then(|review| review.get("id"))
        .and_then(Value::as_str)
        .map(str::to_owned);
    let target_pull = if has_target {
        data.get("target")
            .filter(|target| !target.is_null())
            .and_then(|target| target.get("pullRequest"))
            .filter(|pull| !pull.is_null())
            .and_then(|pull| pull.get("id"))
            .and_then(Value::as_str)
            .map(str::to_owned)
    } else {
        None
    };
    Some(Check {
        pull: pull_id,
        head,
        pending,
        target_pull,
    })
}

fn target_of(kind: &ForgeReviewWriteKind) -> Option<String> {
    match kind {
        ForgeReviewWriteKind::Reply { thread, .. }
        | ForgeReviewWriteKind::Resolve { thread, .. } => Some(thread.clone()),
        ForgeReviewWriteKind::EditComment { comment, .. }
        | ForgeReviewWriteKind::DeleteComment { comment } => Some(comment.clone()),
        ForgeReviewWriteKind::AddPending { .. }
        | ForgeReviewWriteKind::SubmitPending { .. }
        | ForgeReviewWriteKind::DiscardPending { .. } => None,
    }
}

fn draft_thread(comment: &ForgeLineComment) -> BTreeMap<String, Value> {
    let side = if comment.side == DiffSide::Left {
        "LEFT"
    } else {
        "RIGHT"
    };
    let mut variables = BTreeMap::from([
        ("path".to_owned(), json!(comment.path)),
        ("body".to_owned(), json!(comment.body)),
        ("line".to_owned(), json!(comment.end_line)),
        ("side".to_owned(), json!(side)),
        ("startLine".to_owned(), Value::Null),
        ("startSide".to_owned(), Value::Null),
    ]);
    if comment.start_line != comment.end_line {
        variables.insert("startLine".to_owned(), json!(comment.start_line));
        variables.insert("startSide".to_owned(), json!(side));
    }
    variables
}

fn draft_thread_value(comment: &ForgeLineComment) -> Value {
    Value::Object(draft_thread(comment).into_iter().collect())
}

fn mutation(
    query: &str,
    field: &str,
    variables: impl IntoIterator<Item = (String, Value)>,
) -> GraphqlMutation {
    GraphqlMutation {
        query: query.to_owned(),
        field: field.to_owned(),
        variables: variables.into_iter().collect(),
    }
}

fn event_name(event: ForgeReviewEvent) -> &'static str {
    match event {
        ForgeReviewEvent::Comment => "COMMENT",
        ForgeReviewEvent::Approve => "APPROVE",
        ForgeReviewEvent::RequestChanges => "REQUEST_CHANGES",
    }
}

fn failure_result(code: ReviewWriteFailureCode, message: String) -> ForgeReviewWriteResult {
    ForgeReviewWriteResult {
        ok: false,
        code: Some(code),
        message: Some(message),
    }
}

fn done(result: MutationResult) -> ForgeReviewWriteResult {
    match result {
        MutationResult::Applied(_) => ForgeReviewWriteResult {
            ok: true,
            code: None,
            message: None,
        },
        MutationResult::Failed(message) => failure_result(ReviewWriteFailureCode::Failed, message),
        MutationResult::Unknown(message) => {
            failure_result(ReviewWriteFailureCode::Unknown, message)
        }
    }
}

fn missing_review(review: &str) -> ForgeReviewWriteResult {
    failure_result(
        ReviewWriteFailureCode::Failed,
        format!("the pending review {review} is no longer the signed-in user's pending review"),
    )
}

async fn ensure_pending<F, Fut>(
    send: &F,
    pending: Option<&str>,
    pull: &str,
    head: &str,
) -> Result<String, ForgeReviewWriteResult>
where
    F: Fn(GraphqlMutation) -> Fut,
    Fut: std::future::Future<Output = MutationResult>,
{
    if let Some(pending) = pending {
        return Ok(pending.to_owned());
    }
    let started = send(mutation(
        ADD_REVIEW_MUTATION,
        "addPullRequestReview",
        [
            ("pull".to_owned(), json!(pull)),
            ("commit".to_owned(), json!(head)),
            ("threads".to_owned(), Value::Null),
        ],
    ))
    .await;
    match started {
        MutationResult::Applied(payload) => payload
            .get("pullRequestReview")
            .and_then(|review| review.get("id"))
            .and_then(Value::as_str)
            .map(str::to_owned)
            .ok_or_else(|| {
                failure_result(
                    ReviewWriteFailureCode::Unknown,
                    "unexpected GitHub response to starting a pending review".to_owned(),
                )
            }),
        MutationResult::Failed(message) => {
            Err(failure_result(ReviewWriteFailureCode::Failed, message))
        }
        MutationResult::Unknown(message) => {
            Err(failure_result(ReviewWriteFailureCode::Unknown, message))
        }
    }
}
