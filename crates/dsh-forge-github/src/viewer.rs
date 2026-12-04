//! Lists of the signed-in user's open pull requests through the GitHub GraphQL
//! search.
//!
//! Ports `packages/experimental/forge-github/src/viewer.ts`.

use std::collections::BTreeMap;

use dsh_forge::{
    ChangeRequestRef, ChangeRequestSummary, ChangeRequestViewerReview, ChecksRollup,
    ForgeCommentAuthor, ForgeViewerFilter, ForgeViewerList, ForgeViewerQuery, RepositoryName,
    RepositoryRef, ReviewDecision, ReviewVerdict, ViewerRequest,
};
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use crate::commits::GraphqlReader;
use crate::is_segment;

/// The lists GitHub search reads.
pub const VIEWER_FILTERS: [ForgeViewerFilter; 3] = [
    ForgeViewerFilter::ReviewRequested,
    ForgeViewerFilter::Authored,
    ForgeViewerFilter::Involved,
];

fn qualifier(filter: ForgeViewerFilter) -> &'static str {
    match filter {
        ForgeViewerFilter::ReviewRequested => "review-requested:@me",
        ForgeViewerFilter::Authored => "author:@me",
        ForgeViewerFilter::Involved => "involves:@me -author:@me -review-requested:@me",
    }
}

/// One page of one list with the signed-in user.
pub const VIEWER_LIST_QUERY: &str = r"query($q: String!, $first: Int!) {
  viewer { login }
  search(type: ISSUE, query: $q, first: $first) { issueCount nodes { __typename ... on PullRequest {
    number title url isDraft updatedAt headRefOid reviewDecision
    repository { name owner { login } }
    author { __typename login avatarUrl }
    commits(last: 1) { nodes { commit { statusCheckRollup { state } } } }
    viewerLatestReview { state commit { oid } }
    viewerLatestReviewRequest { requestedReviewer { __typename ... on Team { combinedSlug } } }
  } } }
}";

/// The size of every list in one request.
pub const VIEWER_COUNT_QUERY: &str = r"query($review: String!, $authored: String!, $involved: String!) {
  review: search(type: ISSUE, query: $review, first: 0) { issueCount }
  authored: search(type: ISSUE, query: $authored, first: 0) { issueCount }
  involved: search(type: ISSUE, query: $involved, first: 0) { issueCount }
}";

/// Why a viewer list was not read.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ViewerReadError {
    /// GitHub did not provide the list.
    #[error("{0}")]
    Failure(String),
}

/// Build the search text of one list.
#[must_use]
pub fn search_text(
    filter: ForgeViewerFilter,
    repository: Option<&RepositoryName>,
) -> Option<String> {
    if let Some(repository) = repository
        && (!is_segment(&repository.owner) || !is_segment(&repository.name))
    {
        return None;
    }
    let scope = repository.map_or_else(String::new, |repository| {
        format!(" repo:{}/{}", repository.owner, repository.name)
    });
    Some(format!(
        "is:pr is:open archived:false {}{scope} sort:updated-desc",
        qualifier(filter)
    ))
}

/// Read one list through one search request.
///
/// A search result that is not a pull request, or names a repository this
/// provider cannot address, is left out.
///
/// # Errors
///
/// The repository cannot be searched, or GitHub refused or malformed the
/// answer.
pub async fn read_viewer_list(
    read: &dyn GraphqlReader,
    query: &ForgeViewerQuery,
    cancellation: &CancellationToken,
) -> Result<ForgeViewerList, ViewerReadError> {
    let Some(text) = search_text(query.filter, query.repository.as_ref()) else {
        return Err(ViewerReadError::Failure(
            "the repository name cannot be searched".to_owned(),
        ));
    };
    let args = vec![
        "api".to_owned(),
        "graphql".to_owned(),
        "--hostname".to_owned(),
        query.host.clone(),
        "-f".to_owned(),
        format!("query={VIEWER_LIST_QUERY}"),
        "-f".to_owned(),
        format!("q={text}"),
        "-F".to_owned(),
        format!("first={}", query.limit),
    ];
    let output = read
        .read(&args, cancellation)
        .await
        .map_err(|failure| ViewerReadError::Failure(failure.message))?;
    let Some((viewer, total, nodes)) = list_of(&output) else {
        return Err(ViewerReadError::Failure(
            "unexpected GitHub response to the pull request search".to_owned(),
        ));
    };
    let mut items = Vec::new();
    for node in nodes {
        if node.get("__typename").and_then(Value::as_str) != Some("PullRequest") {
            continue;
        }
        if let Some(item) = summary_of(&query.host, &node) {
            items.push(item);
        }
    }
    Ok(ForgeViewerList {
        viewer,
        items,
        total: usize::try_from(total).unwrap_or(usize::MAX),
    })
}

/// Count every list on one host in one request.
///
/// # Errors
///
/// GitHub refused or malformed the answer.
pub async fn count_viewer_lists(
    read: &dyn GraphqlReader,
    host: &str,
    cancellation: &CancellationToken,
) -> Result<BTreeMap<ForgeViewerFilter, usize>, ViewerReadError> {
    let text =
        |filter: ForgeViewerFilter| format!("is:pr is:open archived:false {}", qualifier(filter));
    let args = vec![
        "api".to_owned(),
        "graphql".to_owned(),
        "--hostname".to_owned(),
        host.to_owned(),
        "-f".to_owned(),
        format!("query={VIEWER_COUNT_QUERY}"),
        "-f".to_owned(),
        format!("review={}", text(ForgeViewerFilter::ReviewRequested)),
        "-f".to_owned(),
        format!("authored={}", text(ForgeViewerFilter::Authored)),
        "-f".to_owned(),
        format!("involved={}", text(ForgeViewerFilter::Involved)),
    ];
    let output = read
        .read(&args, cancellation)
        .await
        .map_err(|failure| ViewerReadError::Failure(failure.message))?;
    let Some(counts) = counts_of(&output) else {
        return Err(ViewerReadError::Failure(
            "unexpected GitHub response to the pull request count".to_owned(),
        ));
    };
    Ok(counts)
}

fn list_of(body: &Value) -> Option<(String, u64, Vec<Value>)> {
    let data = body.get("data")?;
    let viewer = data.get("viewer")?.get("login")?.as_str()?.to_owned();
    let search = data.get("search")?;
    let total = search.get("issueCount")?.as_u64()?;
    let nodes = search.get("nodes")?.as_array()?.clone();
    Some((viewer, total, nodes))
}

fn counts_of(body: &Value) -> Option<BTreeMap<ForgeViewerFilter, usize>> {
    let data = body.get("data")?;
    let count = |key: &str| {
        data.get(key)?
            .get("issueCount")?
            .as_u64()
            .map(|value| usize::try_from(value).unwrap_or(usize::MAX))
    };
    Some(BTreeMap::from([
        (ForgeViewerFilter::ReviewRequested, count("review")?),
        (ForgeViewerFilter::Authored, count("authored")?),
        (ForgeViewerFilter::Involved, count("involved")?),
    ]))
}

fn summary_of(host: &str, row: &Value) -> Option<ChangeRequestSummary> {
    let repository = row.get("repository")?;
    let owner = repository.get("owner")?.get("login")?.as_str()?;
    let name = repository.get("name")?.as_str()?;
    if !is_segment(owner) || !is_segment(name) {
        return None;
    }
    let number = row.get("number")?.as_u64()?;
    let review = row
        .get("viewerLatestReview")
        .filter(|value| !value.is_null());
    let verdict = review.and_then(|review| match review.get("state")?.as_str()? {
        "APPROVED" => Some(ReviewVerdict::Approved),
        "CHANGES_REQUESTED" => Some(ReviewVerdict::ChangesRequested),
        "COMMENTED" => Some(ReviewVerdict::Commented),
        "DISMISSED" => Some(ReviewVerdict::Dismissed),
        _ => None,
    });
    let reviewer = row
        .get("viewerLatestReviewRequest")
        .filter(|value| !value.is_null())
        .and_then(|request| request.get("requestedReviewer"))
        .filter(|value| !value.is_null());
    let author = row
        .get("author")
        .filter(|value| !value.is_null())
        .map(|author| ForgeCommentAuthor {
            login: author
                .get("login")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            avatar_url: author
                .get("avatarUrl")
                .and_then(Value::as_str)
                .map(str::to_owned),
            bot: author.get("__typename").and_then(Value::as_str) == Some("Bot"),
        });
    let checks = row
        .get("commits")?
        .get("nodes")?
        .as_array()?
        .first()
        .and_then(|node| node.get("commit"))
        .and_then(|commit| commit.get("statusCheckRollup"))
        .filter(|value| !value.is_null())
        .and_then(|rollup| rollup.get("state"))
        .and_then(Value::as_str);
    Some(ChangeRequestSummary {
        reference: ChangeRequestRef {
            repository: RepositoryRef {
                forge: dsh_forge::Forge::GitHub,
                host: host.to_owned(),
                owner: owner.to_owned(),
                name: name.to_owned(),
            },
            number,
        },
        url: row.get("url")?.as_str()?.to_owned(),
        title: row.get("title")?.as_str()?.to_owned(),
        draft: row.get("isDraft")?.as_bool()?,
        author,
        head_sha: row.get("headRefOid")?.as_str()?.to_owned(),
        checks_rollup: checks_rollup(checks),
        review_decision: review_decision(row.get("reviewDecision").and_then(Value::as_str)),
        viewer_review: review.and_then(|review| {
            verdict.map(|verdict| ChangeRequestViewerReview {
                verdict,
                reviewed_sha: review
                    .get("commit")
                    .filter(|value| !value.is_null())
                    .and_then(|commit| commit.get("oid"))
                    .and_then(Value::as_str)
                    .map(str::to_owned),
            })
        }),
        viewer_request: reviewer.map(|reviewer| ViewerRequest {
            team: (reviewer.get("__typename").and_then(Value::as_str) == Some("Team"))
                .then(|| {
                    reviewer
                        .get("combinedSlug")
                        .and_then(Value::as_str)
                        .map(str::to_owned)
                })
                .flatten(),
        }),
        updated_at: row.get("updatedAt")?.as_str()?.to_owned(),
    })
}

/// Map GitHub's combined check state.
#[must_use]
pub fn checks_rollup(state: Option<&str>) -> ChecksRollup {
    match state {
        None => ChecksRollup::None,
        Some("SUCCESS") => ChecksRollup::Success,
        Some("FAILURE" | "ERROR") => ChecksRollup::Failure,
        Some(_) => ChecksRollup::Pending,
    }
}

/// Map GitHub's `PullRequest.reviewDecision`.
#[must_use]
pub fn review_decision(value: Option<&str>) -> ReviewDecision {
    match value {
        Some("APPROVED") => ReviewDecision::Approved,
        Some("CHANGES_REQUESTED") => ReviewDecision::ChangesRequested,
        Some("REVIEW_REQUIRED") => ReviewDecision::ReviewRequired,
        _ => ReviewDecision::None,
    }
}
