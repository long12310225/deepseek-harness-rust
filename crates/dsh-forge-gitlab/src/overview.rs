//! GitLab writes and reads of the merge-request overview: review requests,
//! reviewer candidates, rebases, and automatic merges.
//!
//! Ports the non-rerun half of
//! `packages/experimental/forge-gitlab/src/overview.ts`.

use std::sync::LazyLock;

use dsh_forge::{
    ActionFailureCode, AutoMergeRequest, BranchUpdateMethod, BranchUpdateRequest, ChangeRequestRef,
    CheckState, ForgeActionFailure, ForgeFailure, ForgeRerunRequest, ForgeReviewerCandidate,
    ForgeReviewersRequest, ReviewerKind,
};
use regex::Regex;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use crate::api::{GitLabApi, MutationOutcome, WriteResult};
use crate::{avatar_url_of, checked_project, merge_request_path};

/// Most accounts one candidate listing returns.
pub const CANDIDATES: usize = 20;
/// Reviewers read before a review request.
pub const REVIEWERS: u64 = 100;

/// The merge request's reviewers and whether it takes more than one.
pub const REVIEWERS_QUERY: &str = r"query($path: ID!, $iid: String!) {
  project(fullPath: $path) { mergeRequest(iid: $iid) { allowsMultipleReviewers reviewers(first: 100) { nodes { id username } } } }
}";

/// Add reviewers by username.
pub const SET_REVIEWERS_MUTATION: &str = r"mutation($path: ID!, $iid: String!, $usernames: [String!]!) {
  mergeRequestSetReviewers(input: { projectPath: $path, iid: $iid, reviewerUsernames: $usernames, operationMode: APPEND }) { errors }
}";

/// Ask a reviewer for another review.
pub const REREVIEW_MUTATION: &str = r"mutation($path: ID!, $iid: String!, $user: UserID!) {
  mergeRequestReviewerRereview(input: { projectPath: $path, iid: $iid, userId: $user }) { errors }
}";

/// Accounts that match a search and the merge request's author.
pub const CANDIDATES_QUERY: &str = r"query($path: ID!, $iid: String!, $search: String!) {
  project(fullPath: $path) { autocompleteUsers(search: $search) { username name avatarUrl } mergeRequest(iid: $iid) { author { username } } }
}";

/// Turn on the automatic merge that waits for every merge check.
pub const AUTO_MERGE_MUTATION: &str = r"mutation($path: ID!, $iid: String!, $sha: String!, $squash: Boolean!) {
  mergeRequestAccept(input: { projectPath: $path, iid: $iid, sha: $sha, squash: $squash, strategy: MERGE_WHEN_CHECKS_PASS }) { errors }
}";

static HEAD_MOVED: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)merge-head is not at the anticipated SHA").expect("head moved")
});

fn failed(message: impl Into<String>) -> ForgeActionFailure {
    ForgeActionFailure {
        code: ActionFailureCode::Failed,
        message: message.into(),
    }
}

fn stale(message: impl Into<String>) -> ForgeActionFailure {
    ForgeActionFailure {
        code: ActionFailureCode::Stale,
        message: message.into(),
    }
}

fn action(result: MutationOutcome) -> Option<ForgeActionFailure> {
    match result {
        MutationOutcome::Applied(_) => None,
        MutationOutcome::Failure(failure) => Some(failure),
    }
}

fn write_action(result: WriteResult) -> Option<ForgeActionFailure> {
    match result {
        WriteResult::Accepted(_) => None,
        WriteResult::Refused { failure, .. } => Some(failure),
    }
}

fn read_failure(failure: ForgeFailure) -> ForgeActionFailure {
    ForgeActionFailure {
        code: if failure.code == "unauthenticated" {
            ActionFailureCode::Unauthenticated
        } else {
            ActionFailureCode::Failed
        },
        message: failure.message,
    }
}

fn variables(reference: &ChangeRequestRef) -> Result<Value, ForgeFailure> {
    Ok(json!({
        "path": checked_project(reference).map_err(|error| ForgeFailure {
            code: "unavailable".to_owned(),
            message: error.to_string(),
        })?,
        "iid": reference.number.to_string(),
    }))
}

/// Retry the head pipeline when it has failed jobs and none pending.
pub async fn rerun_gitlab_checks(
    api: &GitLabApi,
    reference: &ChangeRequestRef,
    request: &ForgeRerunRequest,
    head_sha: &str,
    checks: &[dsh_forge::ChangeRequestCheck],
    cancellation: &CancellationToken,
) -> Option<ForgeActionFailure> {
    if !head_sha.eq_ignore_ascii_case(&request.head_sha) {
        return Some(stale(format!(
            "the merge request head moved from {} to {head_sha}",
            request.head_sha
        )));
    }
    let mut failed_pipelines = std::collections::BTreeSet::new();
    let mut running_pipelines = std::collections::BTreeSet::new();
    for check in checks {
        let Some(rerun) = &check.rerun else {
            continue;
        };
        match check.state {
            CheckState::Failure => {
                failed_pipelines.insert(rerun.database_id);
            }
            CheckState::Pending => {
                running_pipelines.insert(rerun.database_id);
            }
            _ => {}
        }
    }
    let pipelines: Vec<u64> = failed_pipelines
        .difference(&running_pipelines)
        .copied()
        .collect();
    if pipelines.is_empty() {
        return Some(failed(if failed_pipelines.is_empty() {
            "No failed GitLab job of the head pipeline can be retried"
        } else {
            "The head pipeline still runs jobs; retry its failed jobs once they finish"
        }));
    }
    let Ok(project) = checked_project(reference) else {
        return Some(failed("invalid merge request"));
    };
    let project = encode_component(&project);
    for pipeline in pipelines {
        match api
            .write(
                &reference.repository.host,
                &[
                    "-X".to_owned(),
                    "POST".to_owned(),
                    format!("projects/{project}/pipelines/{pipeline}/retry"),
                ],
                cancellation,
                None,
            )
            .await
        {
            WriteResult::Accepted(_) => {}
            WriteResult::Refused { failure, .. } => return Some(failure),
        }
    }
    None
}

/// Request reviews, adding to the requests GitLab holds and asking existing
/// reviewers again.
///
/// # Errors
///
/// The project or number cannot be inlined.
pub async fn request_gitlab_reviews(
    api: &GitLabApi,
    reference: &ChangeRequestRef,
    request: &ForgeReviewersRequest,
    cancellation: &CancellationToken,
) -> Result<Option<ForgeActionFailure>, ForgeFailure> {
    if request.reviewers.is_empty() {
        return Ok(Some(failed("No reviewer was named")));
    }
    if request
        .reviewers
        .iter()
        .any(|reviewer| reviewer.kind == ReviewerKind::Team)
    {
        return Ok(Some(failed("GitLab has no team reviewers")));
    }
    let host = &reference.repository.host;
    let base = variables(reference)?;
    let read = match api
        .graphql(host, REVIEWERS_QUERY, &base, cancellation)
        .await
    {
        Ok(body) => body,
        Err(failure) => return Ok(Some(read_failure(failure))),
    };
    let Some(merge) = reviewers_of(&read) else {
        return Ok(Some(failed(
            "unexpected GitLab response to the reviewer read",
        )));
    };
    let mut current: std::collections::BTreeMap<String, String> = std::collections::BTreeMap::new();
    for (id, username) in &merge.reviewers {
        current.insert(username.to_ascii_lowercase(), id.clone());
    }
    let mut again: Vec<String> = Vec::new();
    for reviewer in &request.reviewers {
        if let Some(id) = current.get(&reviewer.login.to_ascii_lowercase())
            && !again.contains(id)
        {
            again.push(id.clone());
        }
    }
    let mut added: Vec<String> = Vec::new();
    for reviewer in &request.reviewers {
        let key = reviewer.login.to_ascii_lowercase();
        if !current.contains_key(&key)
            && !added.iter().any(|entry| entry.to_ascii_lowercase() == key)
        {
            added.push(reviewer.login.clone());
        }
    }
    if !merge.allows_multiple && current.len() + added.len() > 1 {
        return Ok(Some(failed(
            "This GitLab merge request takes one reviewer; change its reviewer on GitLab",
        )));
    }
    if !added.is_empty() {
        let mut vars = base.clone();
        vars["usernames"] = json!(added);
        if let Some(failure) = action(
            api.mutate(
                host,
                SET_REVIEWERS_MUTATION,
                &vars,
                "mergeRequestSetReviewers",
                cancellation,
            )
            .await,
        ) {
            return Ok(Some(failure));
        }
    }
    for user in again {
        let mut vars = base.clone();
        vars["user"] = json!(user);
        if let Some(failure) = action(
            api.mutate(
                host,
                REREVIEW_MUTATION,
                &vars,
                "mergeRequestReviewerRereview",
                cancellation,
            )
            .await,
        ) {
            return Ok(Some(failure));
        }
    }
    Ok(None)
}

struct Reviewers {
    allows_multiple: bool,
    reviewers: Vec<(String, String)>,
}

fn reviewers_of(body: &Value) -> Option<Reviewers> {
    let merge = body.get("project")?.get("mergeRequest")?;
    let allows_multiple = merge.get("allowsMultipleReviewers")?.as_bool()?;
    let nodes = merge.get("reviewers")?.get("nodes")?.as_array()?;
    let mut reviewers = Vec::with_capacity(nodes.len());
    for node in nodes {
        reviewers.push((
            node.get("id")?.as_str()?.to_owned(),
            node.get("username")?.as_str()?.to_owned(),
        ));
    }
    Some(Reviewers {
        allows_multiple,
        reviewers,
    })
}

/// List accounts a review can be requested from, without the author.
///
/// # Errors
///
/// The project or number cannot be inlined.
pub async fn git_lab_reviewer_candidates(
    api: &GitLabApi,
    reference: &ChangeRequestRef,
    query: &str,
    cancellation: &CancellationToken,
) -> Result<Vec<ForgeReviewerCandidate>, ForgeFailure> {
    let host = &reference.repository.host;
    let mut vars = variables(reference)?;
    vars["search"] = json!(query.trim());
    let body = api
        .graphql(host, CANDIDATES_QUERY, &vars, cancellation)
        .await?;
    let Some(project) = body.get("project") else {
        return Err(ForgeFailure {
            code: "unavailable".to_owned(),
            message: "unexpected GitLab response to the reviewer listing".to_owned(),
        });
    };
    if project.is_null() {
        return Err(ForgeFailure {
            code: "not-found".to_owned(),
            message: format!(
                "project {} is not visible",
                checked_project(reference).unwrap_or_default()
            ),
        });
    }
    let author = project
        .get("mergeRequest")
        .filter(|merge| !merge.is_null())
        .and_then(|merge| merge.get("author"))
        .filter(|author| !author.is_null())
        .and_then(|author| author.get("username"))
        .and_then(Value::as_str)
        .map(str::to_ascii_lowercase);
    let users = project.get("autocompleteUsers").and_then(Value::as_array);
    let mut candidates = Vec::new();
    for user in users.into_iter().flatten() {
        let Some(login) = user.get("username").and_then(Value::as_str) else {
            continue;
        };
        if Some(login.to_ascii_lowercase()) == author {
            continue;
        }
        candidates.push(ForgeReviewerCandidate {
            login: login.to_owned(),
            name: user.get("name").and_then(Value::as_str).map(str::to_owned),
            avatar_url: avatar_url_of(host, user.get("avatarUrl").and_then(Value::as_str)),
            suggested: false,
        });
        if candidates.len() >= CANDIDATES {
            break;
        }
    }
    Ok(candidates)
}

/// Rebase the head branch after confirming the head.
///
/// # Errors
///
/// The project or number cannot be inlined.
pub async fn update_gitlab_branch(
    api: &GitLabApi,
    reference: &ChangeRequestRef,
    request: &BranchUpdateRequest,
    cancellation: &CancellationToken,
) -> Result<Option<ForgeActionFailure>, ForgeFailure> {
    if request.method != BranchUpdateMethod::Rebase {
        return Ok(Some(failed(
            "GitLab updates a merge request branch only by rebasing it",
        )));
    }
    let host = &reference.repository.host;
    let read = match api
        .rest(
            host,
            &format!(
                "{}?include_rebase_in_progress=true",
                merge_request_path(reference).map_err(|error| ForgeFailure {
                    code: "unavailable".to_owned(),
                    message: error.to_string(),
                })?
            ),
            cancellation,
        )
        .await
    {
        Ok(body) => body,
        Err(failure) => return Ok(Some(read_failure(failure))),
    };
    let (Some(sha), rebasing) = (
        read.get("sha").and_then(Value::as_str),
        read.get("rebase_in_progress")
            .and_then(Value::as_bool)
            .unwrap_or(false),
    ) else {
        return Ok(Some(failed(
            "unexpected GitLab response to the merge request read",
        )));
    };
    if !sha.eq_ignore_ascii_case(&request.head_sha) {
        return Ok(Some(stale(format!(
            "the merge request head moved from {} to {sha}",
            request.head_sha
        ))));
    }
    if rebasing {
        return Ok(Some(failed("GitLab is already rebasing the merge request")));
    }
    let path = merge_request_path(reference).map_err(|error| ForgeFailure {
        code: "unavailable".to_owned(),
        message: error.to_string(),
    })?;
    Ok(write_action(
        api.write(
            host,
            &["-X".to_owned(), "PUT".to_owned(), format!("{path}/rebase")],
            cancellation,
            None,
        )
        .await,
    ))
}

/// Turn GitLab's automatic merge on or off.
///
/// # Errors
///
/// The project or number cannot be inlined.
pub async fn set_gitlab_auto_merge(
    api: &GitLabApi,
    reference: &ChangeRequestRef,
    request: &AutoMergeRequest,
    cancellation: &CancellationToken,
) -> Result<Option<ForgeActionFailure>, ForgeFailure> {
    let host = &reference.repository.host;
    if !request.enabled {
        let path = merge_request_path(reference).map_err(|error| ForgeFailure {
            code: "unavailable".to_owned(),
            message: error.to_string(),
        })?;
        return Ok(write_action(
            api.write(
                host,
                &[
                    "-X".to_owned(),
                    "POST".to_owned(),
                    format!("{path}/cancel_auto_merge"),
                ],
                cancellation,
                None,
            )
            .await,
        ));
    }
    let Some(head_sha) = request.head_sha.as_deref() else {
        return Ok(Some(failed("the head commit is required")));
    };
    let mut vars = variables(reference)?;
    vars["sha"] = json!(head_sha);
    vars["squash"] = json!(request.method == Some(dsh_forge::MergeMethod::Squash));
    let result = api
        .mutate(
            host,
            AUTO_MERGE_MUTATION,
            &vars,
            "mergeRequestAccept",
            cancellation,
        )
        .await;
    Ok(match result {
        MutationOutcome::Applied(_) => None,
        MutationOutcome::Failure(failure)
            if failure.code == ActionFailureCode::Failed
                && HEAD_MOVED.is_match(&failure.message) =>
        {
            Some(stale(failure.message))
        }
        MutationOutcome::Failure(failure) => Some(failure),
    })
}

fn encode_component(value: &str) -> String {
    let mut encoded = String::with_capacity(value.len());
    for byte in value.bytes() {
        let keep = byte.is_ascii_alphanumeric()
            || matches!(
                byte,
                b'-' | b'_' | b'.' | b'!' | b'~' | b'*' | b'\'' | b'(' | b')'
            );
        if keep {
            encoded.push(char::from(byte));
        } else {
            use std::fmt::Write as _;
            let _ = write!(encoded, "%{byte:02X}");
        }
    }
    encoded
}
