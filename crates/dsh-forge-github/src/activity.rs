//! Pull-request activity through GraphQL: the latest timeline entries as
//! comments, reviews, commits, and changes of state.
//!
//! Ports `packages/experimental/forge-github/src/activity.ts`.

use dsh_forge::{
    ChangeRequestActivity, ChangeRequestActivityItem, ChangeRequestActivityKind, ChangeRequestRef,
    ForgeCommentAuthor, ReviewVerdict,
};
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use crate::commits::GraphqlReader;
use crate::{GitHubUrlError, checked_repository};

/// Most entries one read lists, GitHub's connection maximum.
pub const ENTRIES: u64 = 100;

/// Repository permissions that may comment on a locked conversation.
const WRITERS: [&str; 3] = ["ADMIN", "MAINTAIN", "WRITE"];

/// The latest timeline entries with the fields that decide whether the viewer
/// may comment.
pub const ACTIVITY_QUERY: &str = r"query($owner: String!, $name: String!, $number: Int!) {
  repository(owner: $owner, name: $name) {
    isArchived viewerPermission
    pullRequest(number: $number) {
      locked merged
      timelineItems(last: 100, itemTypes: [
        PULL_REQUEST_COMMIT, ISSUE_COMMENT, PULL_REQUEST_REVIEW, REVIEW_REQUESTED_EVENT, RENAMED_TITLE_EVENT, MERGED_EVENT, CLOSED_EVENT,
        REOPENED_EVENT, READY_FOR_REVIEW_EVENT, CONVERT_TO_DRAFT_EVENT, HEAD_REF_FORCE_PUSHED_EVENT, AUTO_MERGE_ENABLED_EVENT,
        AUTO_MERGE_DISABLED_EVENT
      ]) {
        pageInfo { hasPreviousPage }
        nodes {
          __typename
          ... on PullRequestCommit { commit { oid messageHeadline committedDate author { user { __typename login avatarUrl(size: 48) } } } }
          ... on IssueComment { createdAt url body author { __typename login avatarUrl(size: 48) } }
          ... on PullRequestReview { createdAt submittedAt url body state author { __typename login avatarUrl(size: 48) } comments { totalCount } }
          ... on ReviewRequestedEvent {
            createdAt actor { __typename login avatarUrl(size: 48) } requestedReviewer { ... on Actor { login } ... on Team { combinedSlug } }
          }
          ... on RenamedTitleEvent { createdAt actor { __typename login avatarUrl(size: 48) } previousTitle currentTitle }
          ... on MergedEvent { createdAt actor { __typename login avatarUrl(size: 48) } }
          ... on ClosedEvent { createdAt actor { __typename login avatarUrl(size: 48) } }
          ... on ReopenedEvent { createdAt actor { __typename login avatarUrl(size: 48) } }
          ... on ReadyForReviewEvent { createdAt actor { __typename login avatarUrl(size: 48) } }
          ... on ConvertToDraftEvent { createdAt actor { __typename login avatarUrl(size: 48) } }
          ... on HeadRefForcePushedEvent { createdAt actor { __typename login avatarUrl(size: 48) } }
          ... on AutoMergeEnabledEvent { createdAt actor { __typename login avatarUrl(size: 48) } }
          ... on AutoMergeDisabledEvent { createdAt actor { __typename login avatarUrl(size: 48) } }
        }
      }
    }
  }
}";

/// Whether GitHub's general refusals leave the user free to comment.
#[must_use]
pub fn viewer_may_comment(
    is_archived: bool,
    viewer_permission: Option<&str>,
    locked: bool,
) -> bool {
    !is_archived && (!locked || WRITERS.contains(&viewer_permission.unwrap_or_default()))
}

/// Why activity was not read.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ActivityReadError {
    /// The repository or number is not valid for inlining.
    #[error("{0}")]
    InvalidRepository(#[from] GitHubUrlError),
    /// GitHub did not provide the activity.
    #[error("{0}")]
    Failure(String),
}

/// Read the latest timeline entries of one pull request.
///
/// A pending review is left out, and so is the close GitHub records with a
/// merge.
///
/// # Errors
///
/// A refused address, or a coded failure from GitHub.
pub async fn read_activity(
    read: &dyn GraphqlReader,
    reference: &ChangeRequestRef,
    cancellation: &CancellationToken,
) -> Result<ChangeRequestActivity, ActivityReadError> {
    let repository = checked_repository(reference)?;
    let args = vec![
        "api".to_owned(),
        "graphql".to_owned(),
        "--hostname".to_owned(),
        repository.host.clone(),
        "-f".to_owned(),
        format!("query={ACTIVITY_QUERY}"),
        "-f".to_owned(),
        format!("owner={}", repository.owner),
        "-f".to_owned(),
        format!("name={}", repository.name),
        "-F".to_owned(),
        format!("number={}", reference.number),
    ];
    let output = read
        .read(&args, cancellation)
        .await
        .map_err(|failure| ActivityReadError::Failure(failure.message))?;
    let Some((repository, pull)) = activity_of(&output) else {
        return Err(ActivityReadError::Failure(
            "unexpected GitHub response to the activity read".to_owned(),
        ));
    };
    let (Some(repository), Some(pull)) = (repository, pull) else {
        return Err(ActivityReadError::Failure(format!(
            "pull request {} was not found",
            reference.number
        )));
    };
    let implied_after = if pull.merged {
        pull.nodes
            .iter()
            .rposition(|node| {
                node.as_ref()
                    .and_then(|node| node.get("__typename"))
                    .and_then(Value::as_str)
                    == Some("ReopenedEvent")
            })
            .unwrap_or(pull.nodes.len())
    } else {
        pull.nodes.len()
    };
    let mut items = Vec::new();
    for (index, node) in pull.nodes.iter().enumerate() {
        let Some(node) = node else {
            continue;
        };
        let typename = node
            .get("__typename")
            .and_then(Value::as_str)
            .ok_or_else(|| {
                ActivityReadError::Failure(
                    "unexpected GitHub response to the activity read".to_owned(),
                )
            })?;
        if typename == "ClosedEvent" && index > implied_after {
            continue;
        }
        match item_of(typename, node) {
            Some(Some(item)) => items.push(item),
            Some(None) => {}
            None => {
                return Err(ActivityReadError::Failure(
                    "unexpected GitHub response to the activity read".to_owned(),
                ));
            }
        }
    }
    Ok(ChangeRequestActivity {
        items,
        truncated: pull.has_previous,
        viewer_can_comment: viewer_may_comment(
            repository.archived,
            repository.permission.as_deref(),
            pull.locked,
        ),
    })
}

struct Repository {
    archived: bool,
    permission: Option<String>,
}

struct Pull {
    locked: bool,
    merged: bool,
    has_previous: bool,
    nodes: Vec<Option<Value>>,
}

fn activity_of(body: &Value) -> Option<(Option<Repository>, Option<Pull>)> {
    let data = body.get("data")?;
    let repository = data.get("repository")?;
    if repository.is_null() {
        return Some((None, None));
    }
    let archived = repository.get("isArchived")?.as_bool()?;
    let permission = match repository.get("viewerPermission")? {
        Value::Null => None,
        Value::String(value) => Some(value.clone()),
        _ => return None,
    };
    let pull = repository.get("pullRequest")?;
    if pull.is_null() {
        return Some((
            Some(Repository {
                archived,
                permission,
            }),
            None,
        ));
    }
    let timeline = pull.get("timelineItems")?;
    let has_previous = timeline
        .get("pageInfo")?
        .get("hasPreviousPage")?
        .as_bool()?;
    let nodes = timeline
        .get("nodes")?
        .as_array()?
        .iter()
        .map(|node| (!node.is_null()).then(|| node.clone()))
        .collect();
    Some((
        Some(Repository {
            archived,
            permission,
        }),
        Some(Pull {
            locked: pull.get("locked")?.as_bool()?,
            merged: pull.get("merged")?.as_bool()?,
            has_previous,
            nodes,
        }),
    ))
}

fn account_of(account: Option<&Value>) -> Option<ForgeCommentAuthor> {
    let account = account.filter(|account| !account.is_null())?;
    let login = account.get("login")?.as_str()?.to_owned();
    let avatar = match account.get("avatarUrl")? {
        Value::Null => None,
        Value::String(value) => Some(value.clone()),
        _ => None,
    };
    let typename = account.get("__typename").and_then(Value::as_str);
    Some(ForgeCommentAuthor {
        bot: typename == Some("Bot") || login.ends_with("[bot]"),
        login,
        avatar_url: avatar,
    })
}

fn string(node: &Value, key: &str) -> Option<String> {
    node.get(key)?.as_str().map(str::to_owned)
}

fn item_of(typename: &str, node: &Value) -> Option<Option<ChangeRequestActivityItem>> {
    let actor = node.get("actor").and_then(|value| account_of(Some(value)));
    let at = |key: &str| string(node, key);
    let kind = match typename {
        "PullRequestCommit" => {
            let commit = node.get("commit")?;
            let author = commit.get("author").filter(|author| !author.is_null());
            return Some(Some(ChangeRequestActivityItem {
                at: string(commit, "committedDate")?,
                actor: author.and_then(|author| account_of(author.get("user"))),
                kind: ChangeRequestActivityKind::Commit {
                    sha: string(commit, "oid")?,
                    title: string(commit, "messageHeadline")?,
                },
            }));
        }
        "IssueComment" => {
            return Some(Some(ChangeRequestActivityItem {
                at: at("createdAt")?,
                actor: node.get("author").and_then(|value| account_of(Some(value))),
                kind: ChangeRequestActivityKind::Comment {
                    body: string(node, "body")?,
                    url: Some(string(node, "url")?),
                },
            }));
        }
        "PullRequestReview" => {
            let verdict = match node.get("state")?.as_str()? {
                "APPROVED" => ReviewVerdict::Approved,
                "CHANGES_REQUESTED" => ReviewVerdict::ChangesRequested,
                "COMMENTED" => ReviewVerdict::Commented,
                "DISMISSED" => ReviewVerdict::Dismissed,
                _ => return Some(None),
            };
            let submitted = match node.get("submittedAt")? {
                Value::Null => string(node, "createdAt")?,
                Value::String(value) => value.clone(),
                _ => return None,
            };
            return Some(Some(ChangeRequestActivityItem {
                at: submitted,
                actor: node.get("author").and_then(|value| account_of(Some(value))),
                kind: ChangeRequestActivityKind::Review {
                    verdict,
                    body: string(node, "body")?,
                    comments: node.get("comments")?.get("totalCount")?.as_u64()?,
                    url: Some(string(node, "url")?),
                },
            }));
        }
        "ReviewRequestedEvent" => {
            let reviewer = node
                .get("requestedReviewer")
                .filter(|reviewer| !reviewer.is_null())
                .and_then(|reviewer| {
                    string(reviewer, "combinedSlug").or_else(|| string(reviewer, "login"))
                });
            ChangeRequestActivityKind::ReviewRequested { reviewer }
        }
        "RenamedTitleEvent" => ChangeRequestActivityKind::Renamed {
            from: string(node, "previousTitle")?,
            to: string(node, "currentTitle")?,
        },
        "MergedEvent" => ChangeRequestActivityKind::Merged,
        "ClosedEvent" => ChangeRequestActivityKind::Closed,
        "ReopenedEvent" => ChangeRequestActivityKind::Reopened,
        "ReadyForReviewEvent" => ChangeRequestActivityKind::ReadyForReview,
        "ConvertToDraftEvent" => ChangeRequestActivityKind::ConvertedToDraft,
        "HeadRefForcePushedEvent" => ChangeRequestActivityKind::ForcePushed,
        "AutoMergeEnabledEvent" => ChangeRequestActivityKind::AutoMergeEnabled,
        "AutoMergeDisabledEvent" => ChangeRequestActivityKind::AutoMergeDisabled,
        _ => return None,
    };
    Some(Some(ChangeRequestActivityItem {
        at: at("createdAt")?,
        actor,
        kind,
    }))
}
