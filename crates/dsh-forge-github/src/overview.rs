//! GitHub writes and reads of the change-request overview: review requests,
//! reviewer candidates, branch updates, and auto-merge.
//!
//! Ports `packages/experimental/forge-github/src/overview.ts`.

use dsh_forge::{
    ActionFailureCode, AutoMergeRequest, BranchUpdateRequest, ChangeRequestRef, ForgeActionFailure,
    ForgeFailure, ForgeReviewerCandidate, ForgeReviewersRequest, MergeMethod, ReviewerKind,
};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use crate::commits::GraphqlReader;
use crate::mutation::{GraphqlMutation, MutationResult};
use crate::pull_request_node::{NodeResult, pull_request_node};
use crate::viewed::GraphqlWriter;
use crate::{GitHubUrlError, checked_repository, is_commit};

/// Add review requests from users and teams by node id.
pub const REQUEST_REVIEWS_MUTATION: &str = r"mutation($input: RequestReviewsInput!) {
  requestReviews(input: $input) { clientMutationId }
}";

/// Add review requests from bots by login.
pub const REQUEST_BOT_REVIEWS_MUTATION: &str = r"mutation($input: RequestReviewsByLoginInput!) {
  requestReviewsByLogin(input: $input) { clientMutationId }
}";

/// Merge or rebase the base branch into the head branch.
pub const UPDATE_BRANCH_MUTATION: &str = r"mutation($input: UpdatePullRequestBranchInput!) {
  updatePullRequestBranch(input: $input) { clientMutationId }
}";

/// Turn auto-merge on with a merge method for an expected head.
pub const ENABLE_AUTO_MERGE_MUTATION: &str = r"mutation($input: EnablePullRequestAutoMergeInput!) {
  enablePullRequestAutoMerge(input: $input) { clientMutationId }
}";

/// Turn auto-merge off.
pub const DISABLE_AUTO_MERGE_MUTATION: &str = r"mutation($input: DisablePullRequestAutoMergeInput!) {
  disablePullRequestAutoMerge(input: $input) { clientMutationId }
}";

/// Most accounts one candidate listing returns.
pub const CANDIDATES: usize = 20;

/// Accounts that can review and GitHub's suggestions.
pub const CANDIDATES_QUERY: &str = r"query($owner: String!, $name: String!, $number: Int!, $search: String!) {
  repository(owner: $owner, name: $name) {
    assignableUsers(first: 20, query: $search) { nodes { login name avatarUrl } }
    pullRequest(number: $number) { author { login } suggestedReviewers { reviewer { login name avatarUrl } } }
  }
}";

/// Why an overview operation did not run.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum OverviewError {
    /// The repository or number is not valid for inlining.
    #[error("{0}")]
    InvalidRepository(#[from] GitHubUrlError),
    /// A head commit is not a full object name.
    #[error("forge-github: invalid head commit \"{0}\"")]
    InvalidHead(String),
    /// The caller cancelled before a mutation.
    #[error("overview write cancelled")]
    Cancelled,
    /// GitHub refused or malformed the read.
    #[error("{}", .0.message)]
    Failure(ForgeFailure),
}

fn action_failure(code: ActionFailureCode, message: impl Into<String>) -> ForgeActionFailure {
    ForgeActionFailure {
        code,
        message: message.into(),
    }
}

fn failed(message: impl Into<String>) -> ForgeActionFailure {
    action_failure(ActionFailureCode::Failed, message)
}

fn mutation(query: &str, field: &str, input: Value) -> GraphqlMutation {
    GraphqlMutation {
        query: query.to_owned(),
        field: field.to_owned(),
        variables: [("input".to_owned(), input)].into_iter().collect(),
    }
}

fn send_result(result: MutationResult) -> Option<ForgeActionFailure> {
    match result {
        MutationResult::Applied(_) => None,
        MutationResult::Failed(message) => Some(failed(message)),
        MutationResult::Unknown(message) => {
            Some(action_failure(ActionFailureCode::Unknown, message))
        }
    }
}

fn team_of(login: &str) -> Option<(String, String)> {
    let mut parts = login.split('/');
    let organization = parts.next()?;
    let slug = parts.next()?;
    if organization.is_empty() || slug.is_empty() || parts.next().is_some() {
        return None;
    }
    Some((organization.to_owned(), slug.to_owned()))
}

/// Request reviews, adding to the requests GitHub holds.
///
/// Users and teams are resolved to node ids in one query; bots are asked with
/// `requestReviewsByLogin` afterwards.
///
/// # Errors
///
/// A refused address, a cancelled operation, or a coded read failure.
pub async fn request_github_reviews(
    read: &dyn GraphqlReader,
    write: &dyn GraphqlWriter,
    reference: &ChangeRequestRef,
    request: &ForgeReviewersRequest,
    cancellation: &CancellationToken,
) -> Result<Option<ForgeActionFailure>, OverviewError> {
    let _repository = checked_repository(reference)?;
    if request.reviewers.is_empty() {
        return Ok(Some(failed("No reviewer was named")));
    }
    let mut users = Vec::new();
    let mut teams = Vec::new();
    let mut bots = Vec::new();
    for reviewer in &request.reviewers {
        match reviewer.kind {
            ReviewerKind::User => users.push(reviewer.login.clone()),
            ReviewerKind::Team => match team_of(&reviewer.login) {
                Some(team) => teams.push(team),
                None => {
                    return Ok(Some(failed(format!(
                        "Team \"{}\" is not named organization/slug",
                        reviewer.login
                    ))));
                }
            },
            ReviewerKind::Bot => bots.push(if reviewer.login.ends_with("[bot]") {
                reviewer.login.clone()
            } else {
                format!("{}[bot]", reviewer.login)
            }),
        }
    }
    let node = pull_request_node(read, reference, None, cancellation).await?;
    let NodeResult::Id(id) = node else {
        let NodeResult::Failure(failure) = node else {
            unreachable!();
        };
        return Ok(Some(failure));
    };
    let host = &reference.repository.host;
    if !users.is_empty() || !teams.is_empty() {
        let ids = match reviewer_ids(read, host, &users, &teams, cancellation).await? {
            Ok(ids) => ids,
            Err(failure) => return Ok(Some(failure)),
        };
        let mut input = json!({"pullRequestId": id, "union": true});
        if !ids.0.is_empty() {
            input["userIds"] = json!(ids.0);
        }
        if !ids.1.is_empty() {
            input["teamIds"] = json!(ids.1);
        }
        if let Some(failure) = send_result(
            write
                .write(
                    host,
                    &mutation(REQUEST_REVIEWS_MUTATION, "requestReviews", input),
                    cancellation,
                )
                .await,
        ) {
            return Ok(Some(failure));
        }
    }
    if bots.is_empty() {
        return Ok(None);
    }
    Ok(send_result(
        write
            .write(
                host,
                &mutation(
                    REQUEST_BOT_REVIEWS_MUTATION,
                    "requestReviewsByLogin",
                    json!({"pullRequestId": id, "union": true, "botLogins": bots}),
                ),
                cancellation,
            )
            .await,
    ))
}

async fn reviewer_ids(
    read: &dyn GraphqlReader,
    host: &str,
    users: &[String],
    teams: &[(String, String)],
    cancellation: &CancellationToken,
) -> Result<Result<(Vec<String>, Vec<String>), ForgeActionFailure>, OverviewError> {
    let mut declarations = Vec::new();
    for index in 0..users.len() {
        declarations.push(format!("$u{index}: String!"));
    }
    for index in 0..teams.len() {
        declarations.push(format!("$o{index}: String!"));
        declarations.push(format!("$t{index}: String!"));
    }
    let mut fields = Vec::new();
    for index in 0..users.len() {
        fields.push(format!("u{index}: user(login: $u{index}) {{ id }}"));
    }
    for index in 0..teams.len() {
        fields.push(format!(
            "t{index}: organization(login: $o{index}) {{ team(slug: $t{index}) {{ id }} }}"
        ));
    }
    let query = format!(
        "query({}) {{ {} }}",
        declarations.join(", "),
        fields.join(" ")
    );
    let mut args = vec![
        "api".to_owned(),
        "graphql".to_owned(),
        "--hostname".to_owned(),
        host.to_owned(),
        "-f".to_owned(),
        format!("query={query}"),
    ];
    for (index, login) in users.iter().enumerate() {
        args.push("-f".to_owned());
        args.push(format!("u{index}={login}"));
    }
    for (index, (organization, slug)) in teams.iter().enumerate() {
        args.push("-f".to_owned());
        args.push(format!("o{index}={organization}"));
        args.push("-f".to_owned());
        args.push(format!("t{index}={slug}"));
    }
    let body = match read.read(&args, cancellation).await {
        Ok(body) => body,
        Err(failure) => {
            return Ok(Err(action_failure(
                if failure.code == "unauthenticated" {
                    ActionFailureCode::Unauthenticated
                } else {
                    ActionFailureCode::Failed
                },
                failure.message,
            )));
        }
    };
    let Some(data) = body.get("data").and_then(Value::as_object) else {
        return Ok(Err(failed(
            "unexpected GitHub response to the reviewer lookup",
        )));
    };
    let mut user_ids = Vec::new();
    for (index, login) in users.iter().enumerate() {
        let Some(id) = data
            .get(&format!("u{index}"))
            .and_then(|node| node.get("id"))
            .and_then(Value::as_str)
        else {
            return Ok(Err(failed(format!("GitHub has no user {login}"))));
        };
        user_ids.push(id.to_owned());
    }
    let mut team_ids = Vec::new();
    for (index, (organization, slug)) in teams.iter().enumerate() {
        let Some(id) = data
            .get(&format!("t{index}"))
            .and_then(|node| node.get("team"))
            .and_then(|team| team.get("id"))
            .and_then(Value::as_str)
        else {
            return Ok(Err(failed(format!(
                "GitHub shows the signed-in user no team {organization}/{slug}"
            ))));
        };
        team_ids.push(id.to_owned());
    }
    Ok(Ok((user_ids, team_ids)))
}

/// Update the head branch, refusing a moved head before the write.
///
/// # Errors
///
/// A refused address or head, or the caller's cancellation.
pub async fn update_github_branch(
    read: &dyn GraphqlReader,
    write: &dyn GraphqlWriter,
    reference: &ChangeRequestRef,
    request: &BranchUpdateRequest,
    cancellation: &CancellationToken,
) -> Result<Option<ForgeActionFailure>, OverviewError> {
    checked_repository(reference)?;
    if !is_commit(&request.head_sha) {
        return Err(OverviewError::InvalidHead(request.head_sha.clone()));
    }
    let node = pull_request_node(read, reference, Some(&request.head_sha), cancellation).await?;
    let NodeResult::Id(id) = node else {
        let NodeResult::Failure(failure) = node else {
            unreachable!();
        };
        return Ok(Some(failure));
    };
    Ok(send_result(
        write
            .write(
                &reference.repository.host,
                &mutation(
                    UPDATE_BRANCH_MUTATION,
                    "updatePullRequestBranch",
                    json!({
                        "pullRequestId": id,
                        "expectedHeadOid": request.head_sha,
                        "updateMethod": if request.method == dsh_forge::BranchUpdateMethod::Rebase { "REBASE" } else { "MERGE" },
                    }),
                ),
                cancellation,
            )
            .await,
    ))
}

/// Turn auto-merge on with a method and expected head, or off.
///
/// # Errors
///
/// A refused address or head, or the caller's cancellation.
pub async fn set_github_auto_merge(
    read: &dyn GraphqlReader,
    write: &dyn GraphqlWriter,
    reference: &ChangeRequestRef,
    request: &AutoMergeRequest,
    cancellation: &CancellationToken,
) -> Result<Option<ForgeActionFailure>, OverviewError> {
    checked_repository(reference)?;
    let host = &reference.repository.host;
    if !request.enabled {
        let node = pull_request_node(read, reference, None, cancellation).await?;
        let NodeResult::Id(id) = node else {
            let NodeResult::Failure(failure) = node else {
                unreachable!();
            };
            return Ok(Some(failure));
        };
        return Ok(send_result(
            write
                .write(
                    host,
                    &mutation(
                        DISABLE_AUTO_MERGE_MUTATION,
                        "disablePullRequestAutoMerge",
                        json!({"pullRequestId": id}),
                    ),
                    cancellation,
                )
                .await,
        ));
    }
    let (Some(method), Some(head_sha)) = (request.method, request.head_sha.as_deref()) else {
        return Ok(Some(failed(
            "the merge method and head commit are required",
        )));
    };
    if !is_commit(head_sha) {
        return Err(OverviewError::InvalidHead(head_sha.to_owned()));
    }
    let node = pull_request_node(read, reference, Some(head_sha), cancellation).await?;
    let NodeResult::Id(id) = node else {
        let NodeResult::Failure(failure) = node else {
            unreachable!();
        };
        return Ok(Some(failure));
    };
    let failure = send_result(
        write
            .write(
                host,
                &mutation(
                    ENABLE_AUTO_MERGE_MUTATION,
                    "enablePullRequestAutoMerge",
                    json!({
                        "pullRequestId": id,
                        "mergeMethod": merge_method_name(method),
                        "expectedHeadOid": head_sha,
                    }),
                ),
                cancellation,
            )
            .await,
    );
    let Some(failure) = failure else {
        return Ok(None);
    };
    if failure.code != ActionFailureCode::Failed {
        return Ok(Some(failure));
    }
    let moved = pull_request_node(read, reference, Some(head_sha), cancellation).await?;
    match moved {
        NodeResult::Failure(failure) if failure.code == ActionFailureCode::Stale => {
            Ok(Some(failure))
        }
        _ => Ok(Some(failure)),
    }
}

fn merge_method_name(method: MergeMethod) -> &'static str {
    match method {
        MergeMethod::Squash => "SQUASH",
        MergeMethod::Merge => "MERGE",
        MergeMethod::Rebase => "REBASE",
    }
}

/// List accounts a review can be requested from.
///
/// # Errors
///
/// A refused address, or a coded failure from GitHub.
pub async fn git_hub_reviewer_candidates(
    read: &dyn GraphqlReader,
    reference: &ChangeRequestRef,
    query: &str,
    cancellation: &CancellationToken,
) -> Result<Vec<ForgeReviewerCandidate>, OverviewError> {
    let repository = checked_repository(reference)?;
    let search = query.trim();
    let args = vec![
        "api".to_owned(),
        "graphql".to_owned(),
        "--hostname".to_owned(),
        repository.host.clone(),
        "-f".to_owned(),
        format!("query={CANDIDATES_QUERY}"),
        "-f".to_owned(),
        format!("owner={}", repository.owner),
        "-f".to_owned(),
        format!("name={}", repository.name),
        "-F".to_owned(),
        format!("number={}", reference.number),
        "-f".to_owned(),
        format!("search={search}"),
    ];
    let body = read
        .read(&args, cancellation)
        .await
        .map_err(OverviewError::Failure)?;
    let Some(repository_node) = body.get("data").and_then(|data| data.get("repository")) else {
        return Err(OverviewError::Failure(ForgeFailure {
            code: "unavailable".to_owned(),
            message: "unexpected GitHub response to the reviewer listing".to_owned(),
        }));
    };
    if repository_node.is_null() {
        return Err(OverviewError::Failure(ForgeFailure {
            code: "not-found".to_owned(),
            message: format!(
                "repository {}/{} is not visible",
                repository.owner, repository.name
            ),
        }));
    }
    let pull = repository_node
        .get("pullRequest")
        .filter(|value| !value.is_null());
    let author = pull
        .and_then(|pull| pull.get("author"))
        .filter(|value| !value.is_null())
        .and_then(|author| author.get("login"))
        .and_then(Value::as_str)
        .map(|login| login.to_ascii_lowercase());
    let mut listed: Vec<ForgeReviewerCandidate> = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    let mut add = |account: &Value, suggested: bool| {
        let Some(login) = account.get("login").and_then(Value::as_str) else {
            return;
        };
        let key = login.to_ascii_lowercase();
        if Some(&key) == author.as_ref() || !seen.insert(key) {
            return;
        }
        listed.push(ForgeReviewerCandidate {
            login: login.to_owned(),
            name: account
                .get("name")
                .and_then(Value::as_str)
                .map(str::to_owned),
            avatar_url: account
                .get("avatarUrl")
                .and_then(Value::as_str)
                .map(str::to_owned),
            suggested,
        });
    };
    if search.is_empty()
        && let Some(pull) = pull
        && let Some(suggestions) = pull.get("suggestedReviewers").and_then(Value::as_array)
    {
        for suggestion in suggestions {
            if let Some(reviewer) = suggestion.get("reviewer") {
                add(reviewer, true);
            }
        }
    }
    if let Some(users) = repository_node
        .get("assignableUsers")
        .and_then(|users| users.get("nodes"))
        .and_then(Value::as_array)
    {
        for user in users {
            add(user, false);
        }
    }
    listed.truncate(CANDIDATES);
    Ok(listed)
}
