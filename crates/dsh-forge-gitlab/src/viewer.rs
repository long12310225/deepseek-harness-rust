//! Lists and counts of the signed-in user's open merge requests through
//! GraphQL.
//!
//! Ports `packages/experimental/forge-gitlab/src/viewer.ts`.

use std::collections::BTreeMap;

use dsh_forge::{
    ChangeRequestRef, ChangeRequestSummary, ChangeRequestViewerReview, ForgeCommentAuthor,
    ForgeFailure, ForgeViewerFilter, ForgeViewerList, ForgeViewerQuery, RepositoryName,
    ViewerRequest,
};
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use crate::api::GitLabApi;
use crate::status::{review_decision, review_of, rollup};
use crate::{avatar_url_of, is_segment, location, repository_of};

/// The lists the provider reads on every host it serves.
pub const VIEWER_FILTERS: [ForgeViewerFilter; 3] = [
    ForgeViewerFilter::ReviewRequested,
    ForgeViewerFilter::Authored,
    ForgeViewerFilter::Involved,
];

/// Most merge requests one list read returns.
pub const VIEWER_PAGE: u64 = 100;

/// The size of every list with the user GitLab counted them for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ViewerCounts {
    /// Username of the signed-in user.
    pub viewer: String,
    /// Number of open merge requests in each list.
    pub counts: BTreeMap<ForgeViewerFilter, usize>,
}

const AWAITED: &str = "[UNREVIEWED, REVIEW_STARTED]";
const GIVEN: &str = "[REVIEWED, REQUESTED_CHANGES, APPROVED, UNAPPROVED]";
const PAGE: &str = "state: opened, sort: UPDATED_DESC, first: $first, projectPath: $project";

fn connections() -> (String, String, String, String) {
    (
        format!("reviewRequestedMergeRequests({PAGE}, reviewStates: {AWAITED})"),
        format!("authoredMergeRequests({PAGE})"),
        format!(
            "reviewRequestedMergeRequests({PAGE}, reviewStates: {GIVEN}, not: {{ authorUsername: $me }})"
        ),
        format!(
            "assignedMergeRequests({PAGE}, not: {{ authorUsername: $me, reviewerUsername: $me }})"
        ),
    )
}

const ROW_FRAGMENT: &str = r"fragment ViewerRow on MergeRequest {
  iid title webUrl draft updatedAt diffHeadSha approved
  author { username avatarUrl bot }
  project { fullPath }
  headPipeline { status }
  reviewers(first: 100) { nodes { username mergeRequestInteraction { reviewState } } }
}";

const ROWS: &str = "{ count nodes { ...ViewerRow } }";

/// One page of the `review-requested` or `authored` list.
#[must_use]
pub fn viewer_list_query(filter: ForgeViewerFilter) -> Option<String> {
    let (awaited, authored, _, _) = connections();
    let list = match filter {
        ForgeViewerFilter::ReviewRequested => awaited,
        ForgeViewerFilter::Authored => authored,
        ForgeViewerFilter::Involved => return None,
    };
    Some(format!(
        "query($first: Int!, $project: String) {{\n  currentUser {{ username list: {list} {ROWS} }}\n}}\n{ROW_FRAGMENT}"
    ))
}

/// One page of each connection of the `involved` list.
#[must_use]
pub fn viewer_involved_query() -> String {
    let (_, _, reviewed, assigned) = connections();
    format!(
        "query($first: Int!, $project: String, $me: String!) {{\n  currentUser {{\n    username\n    reviewed: {reviewed} {ROWS}\n    assigned: {assigned} {ROWS}\n  }}\n}}\n{ROW_FRAGMENT}"
    )
}

/// The size of every connection in every project.
pub const VIEWER_COUNT_QUERY: &str = r"query($me: String!) {
  currentUser {
    username
    awaited: reviewRequestedMergeRequests(state: opened, reviewStates: [UNREVIEWED, REVIEW_STARTED]) { count }
    authored: authoredMergeRequests(state: opened) { count }
    reviewed: reviewRequestedMergeRequests(state: opened, reviewStates: [REVIEWED, REQUESTED_CHANGES, APPROVED, UNAPPROVED], not: { authorUsername: $me }) { count }
    assigned: assignedMergeRequests(state: opened, not: { authorUsername: $me, reviewerUsername: $me }) { count }
  }
}";

/// The signed-in user's username.
pub const VIEWER_NAME_QUERY: &str = "query { currentUser { username } }";

fn unsearchable() -> ForgeFailure {
    ForgeFailure {
        code: "not-found".to_owned(),
        message: "the project path cannot be searched".to_owned(),
    }
}

fn project_path_of(repository: Option<&RepositoryName>) -> Option<Option<String>> {
    match repository {
        None => Some(None),
        Some(repository) => {
            let valid = repository.owner.split('/').all(is_segment) && is_segment(&repository.name);
            valid.then(|| Some(format!("{}/{}", repository.owner, repository.name)))
        }
    }
}

fn variables(scope: &ForgeViewerQuery, project: Option<&str>) -> Value {
    serde_json::json!({"first": scope.limit, "project": project})
}

fn as_user<'a>(body: &'a Value, subject: &str) -> Result<&'a Value, ForgeFailure> {
    let user = body
        .get("currentUser")
        .filter(|user| !user.is_null())
        .ok_or_else(|| ForgeFailure {
            code: "unauthenticated".to_owned(),
            message: format!("GitLab named no signed-in user on {subject}"),
        })?;
    Ok(user)
}

fn row_of(row: &Value) -> Option<Row> {
    let pipeline = row.get("headPipeline").filter(|value| !value.is_null());
    Some(Row {
        iid: row.get("iid")?.as_str()?.to_owned(),
        title: row.get("title")?.as_str()?.to_owned(),
        web_url: row.get("webUrl")?.as_str()?.to_owned(),
        draft: row.get("draft")?.as_bool()?,
        updated_at: row.get("updatedAt")?.as_str()?.to_owned(),
        head_sha: match row.get("diffHeadSha")? {
            Value::Null => None,
            Value::String(value) => Some(value.clone()),
            _ => return None,
        },
        approved: row.get("approved")?.as_bool()?,
        author: row
            .get("author")
            .filter(|author| !author.is_null())
            .and_then(|author| {
                Some((
                    author.get("username")?.as_str()?.to_owned(),
                    author
                        .get("avatarUrl")
                        .and_then(Value::as_str)
                        .map(str::to_owned),
                    author.get("bot")?.as_bool()?,
                ))
            }),
        project: row.get("project")?.get("fullPath")?.as_str()?.to_owned(),
        pipeline: pipeline
            .and_then(|pipeline| pipeline.get("status"))
            .and_then(Value::as_str)
            .map(str::to_owned),
        reviewers: row
            .get("reviewers")?
            .get("nodes")?
            .as_array()?
            .iter()
            .map(|reviewer| {
                Some((
                    reviewer.get("username")?.as_str()?.to_owned(),
                    reviewer
                        .get("mergeRequestInteraction")
                        .filter(|value| !value.is_null())
                        .and_then(|interaction| interaction.get("reviewState"))
                        .and_then(Value::as_str)
                        .map(str::to_owned),
                ))
            })
            .collect::<Option<Vec<_>>>()?,
    })
}

struct Row {
    iid: String,
    title: String,
    web_url: String,
    draft: bool,
    updated_at: String,
    head_sha: Option<String>,
    approved: bool,
    author: Option<(String, Option<String>, bool)>,
    project: String,
    pipeline: Option<String>,
    reviewers: Vec<(String, Option<String>)>,
}

fn summary_of(host: &str, row: &Row, viewer: &str, awaited: bool) -> Option<ChangeRequestSummary> {
    let place = location(host, &row.project.split('/').collect::<Vec<_>>())?;
    let number: u64 = row.iid.parse().ok()?;
    if number == 0 || row.iid.len() > 15 || row.iid.starts_with('0') {
        return None;
    }
    let head_sha = row.head_sha.clone()?;
    let review = row
        .reviewers
        .iter()
        .find(|(username, _)| username.eq_ignore_ascii_case(viewer))
        .map(|(_, state)| review_of(state.as_deref()));
    Some(ChangeRequestSummary {
        reference: ChangeRequestRef {
            repository: repository_of(&place),
            number,
        },
        url: row.web_url.clone(),
        title: row.title.clone(),
        draft: row.draft,
        author: row
            .author
            .as_ref()
            .map(|(login, avatar, bot)| ForgeCommentAuthor {
                login: login.clone(),
                avatar_url: avatar_url_of(host, avatar.as_deref()),
                bot: *bot,
            }),
        head_sha,
        checks_rollup: rollup(row.pipeline.as_deref()),
        review_decision: review_decision(
            row.approved,
            &row.reviewers
                .iter()
                .map(|(_, state)| state.as_deref())
                .collect::<Vec<_>>(),
            None,
        ),
        viewer_review: review.and_then(|review| {
            review.verdict.map(|verdict| ChangeRequestViewerReview {
                verdict,
                reviewed_sha: None,
            })
        }),
        viewer_request: if awaited || review.is_some_and(|review| review.requested) {
            Some(ViewerRequest { team: None })
        } else {
            None
        },
        updated_at: row.updated_at.clone(),
    })
}

/// Read one `review-requested` or `authored` list.
///
/// # Errors
///
/// A project path GitLab cannot hold, or a failed/malformed read.
pub async fn read_viewer_list(
    api: &GitLabApi,
    filter: ForgeViewerFilter,
    scope: &ForgeViewerQuery,
    cancellation: &CancellationToken,
) -> Result<ForgeViewerList, ForgeFailure> {
    let Some(project) = project_path_of(scope.repository.as_ref()) else {
        return Err(unsearchable());
    };
    let Some(query) = viewer_list_query(filter) else {
        return Err(ForgeFailure {
            code: "unavailable".to_owned(),
            message: "the involved list is read separately".to_owned(),
        });
    };
    let body = api
        .graphql(
            &scope.host,
            &query,
            &variables(scope, project.as_deref()),
            cancellation,
        )
        .await?;
    let subject = "merge request list";
    let user = as_user(&body, &scope.host).map_err(|_| ForgeFailure {
        code: "unauthenticated".to_owned(),
        message: format!("GitLab named no signed-in user on {}", scope.host),
    })?;
    let Some(list) = user.get("list") else {
        return Err(ForgeFailure {
            code: "unavailable".to_owned(),
            message: format!("unexpected GitLab response to the {subject}"),
        });
    };
    let Some(username) = user.get("username").and_then(Value::as_str) else {
        return Err(ForgeFailure {
            code: "unavailable".to_owned(),
            message: format!("unexpected GitLab response to the {subject}"),
        });
    };
    let count = list
        .get("count")
        .and_then(Value::as_u64)
        .ok_or_else(|| ForgeFailure {
            code: "unavailable".to_owned(),
            message: format!("unexpected GitLab response to the {subject}"),
        })?;
    let nodes = list
        .get("nodes")
        .and_then(Value::as_array)
        .ok_or_else(|| ForgeFailure {
            code: "unavailable".to_owned(),
            message: format!("unexpected GitLab response to the {subject}"),
        })?;
    let awaited = filter == ForgeViewerFilter::ReviewRequested;
    let mut items = Vec::new();
    for node in nodes {
        let Some(row) = row_of(node) else {
            return Err(ForgeFailure {
                code: "unavailable".to_owned(),
                message: format!("unexpected GitLab response to the {subject}"),
            });
        };
        if let Some(summary) = summary_of(&scope.host, &row, username, awaited) {
            items.push(summary);
        }
    }
    Ok(ForgeViewerList {
        viewer: username.to_owned(),
        items,
        total: usize::try_from(count).unwrap_or(usize::MAX),
    })
}

/// Read the `involved` list, merging its reviewed and assigned connections.
///
/// # Errors
///
/// A project path GitLab cannot hold, or a failed/malformed read.
pub async fn read_involved_list(
    api: &GitLabApi,
    scope: &ForgeViewerQuery,
    me: &str,
    cancellation: &CancellationToken,
) -> Result<ForgeViewerList, ForgeFailure> {
    let Some(project) = project_path_of(scope.repository.as_ref()) else {
        return Err(unsearchable());
    };
    let mut vars = variables(scope, project.as_deref());
    vars["me"] = serde_json::json!(me);
    let body = api
        .graphql(&scope.host, &viewer_involved_query(), &vars, cancellation)
        .await?;
    let user = as_user(&body, &scope.host)?;
    let username = user
        .get("username")
        .and_then(Value::as_str)
        .ok_or_else(|| ForgeFailure {
            code: "unavailable".to_owned(),
            message: "unexpected GitLab response to the merge request list".to_owned(),
        })?;
    let mut items = Vec::new();
    let mut total = 0_usize;
    for key in ["reviewed", "assigned"] {
        let page = user.get(key).ok_or_else(|| ForgeFailure {
            code: "unavailable".to_owned(),
            message: "unexpected GitLab response to the merge request list".to_owned(),
        })?;
        total +=
            usize::try_from(page.get("count").and_then(Value::as_u64).unwrap_or(0)).unwrap_or(0);
        let nodes = page
            .get("nodes")
            .and_then(Value::as_array)
            .ok_or_else(|| ForgeFailure {
                code: "unavailable".to_owned(),
                message: "unexpected GitLab response to the merge request list".to_owned(),
            })?;
        for node in nodes {
            let row = row_of(node).ok_or_else(|| ForgeFailure {
                code: "unavailable".to_owned(),
                message: "unexpected GitLab response to the merge request list".to_owned(),
            })?;
            if let Some(summary) = summary_of(&scope.host, &row, username, false) {
                items.push(summary);
            }
        }
    }
    items.sort_by(|left, right| right.updated_at.cmp(&left.updated_at));
    items.truncate(scope.limit);
    Ok(ForgeViewerList {
        viewer: username.to_owned(),
        items,
        total,
    })
}

/// Count every list on one host in one request.
///
/// # Errors
///
/// A failed or malformed read.
pub async fn count_viewer_lists(
    api: &GitLabApi,
    host: &str,
    me: &str,
    cancellation: &CancellationToken,
) -> Result<ViewerCounts, ForgeFailure> {
    let body = api
        .graphql(
            host,
            VIEWER_COUNT_QUERY,
            &serde_json::json!({"me": me}),
            cancellation,
        )
        .await?;
    let user = as_user(&body, host)?;
    let count = |key: &str| -> Option<usize> {
        Some(usize::try_from(user.get(key)?.get("count")?.as_u64()?).unwrap_or(usize::MAX))
    };
    let username = user
        .get("username")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .ok_or_else(|| ForgeFailure {
            code: "unavailable".to_owned(),
            message: "unexpected GitLab response to the merge request count".to_owned(),
        })?;
    let reviewed = count("reviewed").ok_or_else(|| ForgeFailure {
        code: "unavailable".to_owned(),
        message: "unexpected GitLab response to the merge request count".to_owned(),
    })?;
    let assigned = count("assigned").ok_or_else(|| ForgeFailure {
        code: "unavailable".to_owned(),
        message: "unexpected GitLab response to the merge request count".to_owned(),
    })?;
    Ok(ViewerCounts {
        viewer: username,
        counts: BTreeMap::from([
            (
                ForgeViewerFilter::ReviewRequested,
                count("awaited").unwrap_or(0),
            ),
            (ForgeViewerFilter::Authored, count("authored").unwrap_or(0)),
            (ForgeViewerFilter::Involved, reviewed + assigned),
        ]),
    })
}

/// Read the username of the signed-in user.
///
/// # Errors
///
/// A failed or malformed read.
pub async fn read_viewer_name(
    api: &GitLabApi,
    host: &str,
    cancellation: &CancellationToken,
) -> Result<String, ForgeFailure> {
    let body = api
        .graphql(
            host,
            VIEWER_NAME_QUERY,
            &serde_json::json!({}),
            cancellation,
        )
        .await?;
    let user = as_user(&body, host)?;
    user.get("username")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .ok_or_else(|| ForgeFailure {
            code: "unavailable".to_owned(),
            message: "unexpected GitLab response to the user read".to_owned(),
        })
}
