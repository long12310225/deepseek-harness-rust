//! Batched status queries and brief-response mapping.
//!
//! Ports `statusQuery`, `snapshotQuery`, `briefQuery`, `statusTargets`, and
//! `mapBriefResponse` from
//! `packages/experimental/forge-github/src/graphql.ts`.

use std::collections::{BTreeMap, BTreeSet};

use async_trait::async_trait;

use dsh_forge::{
    BranchUpdateMethod, ChangeRequestAutoMerge, ChangeRequestBrief, ChangeRequestCheck,
    ChangeRequestRef, ChangeRequestReviewer, ChangeRequestSnapshot, ChangeRequestState, CheckState,
    ChecksRollup, ClosingIssue, ClosingIssueState, ForgeFailure, MergeMethod, Mergeability,
    ReviewDecision, ReviewVerdict, ReviewerKind,
};
use serde_json::Value;

use crate::checks::{CheckPage, checks_of};
use crate::viewer::{checks_rollup, review_decision};
use crate::{GitHubUrlError, checked_repository};
use tokio_util::sync::CancellationToken;

/// Most change requests and repository settings one snapshot reads.
pub const OVERVIEW_PAGE: u64 = 25;
/// Most check contexts one snapshot reads.
pub const PAGE_SIZE: u64 = 100;

const THREAD_FIELDS: &str = "pageInfo { hasNextPage endCursor } nodes { isResolved }";
const REVIEW_FIELDS: &str =
    "totalCount nodes { state commit { oid } author { __typename login avatarUrl } }";
const REPOSITORY_FIELDS: &str = "squashMergeAllowed mergeCommitAllowed rebaseMergeAllowed viewerPermission viewerDefaultMergeMethod";
const BRIEF_FIELDS: &str = "url title state isDraft mergeable reviewDecision commits(last: 1) { nodes { commit { statusCheckRollup { state } } } }";

const CHECK_FIELDS: &str = "pageInfo { hasNextPage endCursor }
  nodes {
    __typename
    ... on CheckRun {
      id databaseId name status conclusion detailsUrl startedAt completedAt
      checkSuite { app { id } workflowRun { databaseId event workflow { id name } } }
    }
    ... on StatusContext { context state targetUrl createdAt }
  }";

fn pull_request_fields(threads: u64) -> String {
    format!(
        "id number url title state isDraft updatedAt closedAt
  author {{ login }}
  headRefName headRefOid baseRefName baseRefOid additions deletions mergeable mergeStateStatus reviewDecision viewerCanUpdateBranch
  canBeRebased
  viewerCanEnableAutoMerge viewerCanDisableAutoMerge isMergeQueueEnabled autoMergeRequest {{ mergeMethod enabledBy {{ login }} }}
  reviewThreads(first: {threads}) {{ {THREAD_FIELDS} }}
  reviewRequests(first: {OVERVIEW_PAGE}) {{ totalCount nodes {{ asCodeOwner requestedReviewer {{
    __typename ... on User {{ login avatarUrl }} ... on Bot {{ login avatarUrl }} ... on Team {{ combinedSlug avatarUrl }}
  }} }} }}
  latestReviews(first: {OVERVIEW_PAGE}) {{ {REVIEW_FIELDS} }}
  latestOpinionatedReviews(first: {OVERVIEW_PAGE}) {{ {REVIEW_FIELDS} }}
  closingIssuesReferences(first: {OVERVIEW_PAGE}) {{ totalCount nodes {{ number title state url repository {{ name owner {{ login }} }} }} }}
  commits(last: 1) {{ nodes {{ commit {{ statusCheckRollup {{ id state contexts(first: {PAGE_SIZE}) {{
    {CHECK_FIELDS}
  }} }} }} }} }}"
    )
}

/// One batched status query and its alias targets.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StatusQuery {
    /// GraphQL document with one aliased field per change request.
    pub document: String,
    /// Change requests keyed by alias path `r<i>.p<j>`.
    pub targets: BTreeMap<String, ChangeRequestRef>,
}

/// One batched snapshot query.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SnapshotQuery {
    /// The status query.
    pub query: StatusQuery,
    /// Most review threads counted per change request.
    pub max_review_threads: u64,
}

fn status_query(
    refs: &[ChangeRequestRef],
    repository_fields: &str,
    pull_request_selection: &str,
) -> Result<StatusQuery, GitHubUrlError> {
    let mut repositories: BTreeMap<String, (ChangeRequestRef, BTreeSet<u64>)> = BTreeMap::new();
    for reference in refs {
        checked_repository(reference)?;
        let id = format!(
            "{}/{}",
            reference.repository.owner.to_ascii_lowercase(),
            reference.repository.name.to_ascii_lowercase()
        );
        let entry = repositories
            .entry(id)
            .or_insert_with(|| (reference.clone(), BTreeSet::new()));
        entry.1.insert(reference.number);
    }
    let mut targets = BTreeMap::new();
    let mut fields = Vec::new();
    for (r, (reference, numbers)) in repositories.values().enumerate() {
        let mut pulls = Vec::new();
        for (p, number) in numbers.iter().enumerate() {
            pulls.push(format!(
                "p{p}: pullRequest(number: {number}) {{ ...ChangeRequestFields }}"
            ));
            targets.insert(
                format!("r{r}.p{p}"),
                ChangeRequestRef {
                    repository: reference.repository.clone(),
                    number: *number,
                },
            );
        }
        let owner = serde_json::to_string(&reference.repository.owner).unwrap_or_default();
        let name = serde_json::to_string(&reference.repository.name).unwrap_or_default();
        fields.push(format!(
            "r{r}: repository(owner: {owner}, name: {name}) {{ {repository_fields} {} }}",
            pulls.join(" ")
        ));
    }
    Ok(StatusQuery {
        document: format!(
            "query {{ {} }}\nfragment ChangeRequestFields on PullRequest {{ {pull_request_selection} }}",
            fields.join(" ")
        ),
        targets,
    })
}

/// Build one query that reads the snapshot of every change request.
///
/// # Errors
///
/// An owner, name, or number that cannot be inlined safely.
pub fn snapshot_query(
    refs: &[ChangeRequestRef],
    max_review_threads: u64,
) -> Result<SnapshotQuery, GitHubUrlError> {
    Ok(SnapshotQuery {
        query: status_query(
            refs,
            REPOSITORY_FIELDS,
            &pull_request_fields(PAGE_SIZE.min(max_review_threads)),
        )?,
        max_review_threads,
    })
}

/// Build one query that reads the brief of every change request.
///
/// # Errors
///
/// An owner, name, or number that cannot be inlined safely.
pub fn brief_query(refs: &[ChangeRequestRef]) -> Result<StatusQuery, GitHubUrlError> {
    status_query(refs, "", BRIEF_FIELDS)
}

struct StatusTarget {
    reference: ChangeRequestRef,
    node: Value,
    repository: Value,
    failure: ForgeFailure,
}

fn status_targets(body: &Value, query: &StatusQuery) -> Vec<StatusTarget> {
    let parsed = body.is_object() && (body.get("data").is_some() || body.get("errors").is_some());
    let mut repositories = BTreeSet::new();
    for alias in query.targets.keys() {
        repositories.insert(alias.split('.').next().unwrap_or_default().to_owned());
    }
    let errors = body
        .get("errors")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut targets = Vec::new();
    for (alias, reference) in &query.targets {
        let mut split = alias.split('.');
        let repository_alias = split.next().unwrap_or_default();
        let pull_alias = split.next().unwrap_or_default();
        let matched = errors.iter().find(|error| {
            error
                .get("path")
                .and_then(Value::as_array)
                .is_some_and(|path| {
                    path.first().and_then(Value::as_str) == Some(repository_alias)
                        && (path.len() == 1
                            || path.get(1).and_then(Value::as_str) == Some(pull_alias))
                })
        });
        let error = matched.or_else(|| {
            errors.iter().find(|error| {
                error.get("path").is_none_or(|path| {
                    path.as_array().is_none_or(|path| {
                        !repositories
                            .contains(path.first().and_then(Value::as_str).unwrap_or_default())
                    })
                })
            })
        });
        if !parsed {
            targets.push(StatusTarget {
                reference: reference.clone(),
                node: Value::Null,
                repository: Value::Null,
                failure: failure("unavailable", "unexpected GitHub response"),
            });
            continue;
        }
        let repository = body.get("data").and_then(|data| data.get(repository_alias));
        let node = repository
            .and_then(|repository| repository.get(pull_alias))
            .cloned()
            .unwrap_or(Value::Null);
        let failure = if let Some(error) = error {
            let code = match error.get("type").and_then(Value::as_str) {
                Some("NOT_FOUND") => "not-found",
                Some("RATE_LIMITED") => "rate-limited",
                _ => "unavailable",
            };
            failure(
                code,
                error
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or_default(),
            )
        } else if node.is_null() {
            failure("not-found", "pull request not found")
        } else {
            failure("unavailable", "unexpected pull request fields")
        };
        targets.push(StatusTarget {
            reference: reference.clone(),
            node,
            repository: repository.cloned().unwrap_or(Value::Null),
            failure,
        });
    }
    targets
}

fn failure(code: &str, message: impl Into<String>) -> ForgeFailure {
    ForgeFailure {
        code: code.to_owned(),
        message: message.into(),
    }
}

/// Map a brief response into one result per target.
#[must_use]
pub fn map_brief_response(
    body: &Value,
    query: &StatusQuery,
) -> BTreeMap<String, Result<ChangeRequestBrief, ForgeFailure>> {
    let mut results = BTreeMap::new();
    for target in status_targets(body, query) {
        let key = dsh_forge::change_request_key(&target.reference);
        let brief = brief_of(&target.node);
        results.insert(key, brief.ok_or(target.failure));
    }
    results
}

fn brief_of(node: &Value) -> Option<ChangeRequestBrief> {
    let state = match node.get("state")?.as_str()? {
        "OPEN" => ChangeRequestState::Open,
        "CLOSED" => ChangeRequestState::Closed,
        "MERGED" => ChangeRequestState::Merged,
        _ => return None,
    };
    let mergeability = match node.get("mergeable")?.as_str()? {
        "MERGEABLE" => Mergeability::Mergeable,
        "CONFLICTING" => Mergeability::Conflicting,
        _ => Mergeability::Unknown,
    };
    let checks = node
        .get("commits")?
        .get("nodes")?
        .as_array()?
        .first()
        .and_then(|node| node.get("commit"))
        .and_then(|commit| commit.get("statusCheckRollup"))
        .filter(|rollup| !rollup.is_null())
        .and_then(|rollup| rollup.get("state"))
        .and_then(Value::as_str);
    // The remaining fields are validated so a malformed brief is not accepted.
    node.get("url")?.as_str()?;
    node.get("title")?.as_str()?;
    node.get("isDraft")?.as_bool()?;
    match node.get("reviewDecision")? {
        Value::Null | Value::String(_) => {}
        _ => return None,
    }
    Some(ChangeRequestBrief {
        state,
        mergeability,
        checks_rollup: checks_rollup(checks),
    })
}

/// Map GitHub's merge state.
#[must_use]
pub fn mergeability(value: &str) -> Mergeability {
    match value {
        "MERGEABLE" => Mergeability::Mergeable,
        "CONFLICTING" => Mergeability::Conflicting,
        _ => Mergeability::Unknown,
    }
}

/// Map GitHub's review decision when a caller needs the richer value.
#[must_use]
pub fn decision(value: Option<&str>) -> ReviewDecision {
    review_decision(value)
}

/// Map GitHub's combined check state when a caller needs the richer value.
#[must_use]
pub fn rollup(value: Option<&str>) -> ChecksRollup {
    checks_rollup(value)
}

const MERGERS: [&str; 3] = ["ADMIN", "MAINTAIN", "WRITE"];
const TRIAGERS: [&str; 4] = ["ADMIN", "MAINTAIN", "WRITE", "TRIAGE"];
const MERGEABLE_NOW: [&str; 3] = ["CLEAN", "HAS_HOOKS", "UNSTABLE"];

/// Map a snapshot response into one result per target.
///
/// Only the first page of each connection is read here; later thread and check
/// pages are a separate continuation step.
#[must_use]
pub fn map_snapshot_response(
    body: &Value,
    query: &SnapshotQuery,
) -> BTreeMap<String, Result<ChangeRequestSnapshot, ForgeFailure>> {
    let mut results = BTreeMap::new();
    for target in status_targets(body, &query.query) {
        let key = dsh_forge::change_request_key(&target.reference);
        let settings = settings_of(&target.repository);
        let mapped = snapshot_of(&target.reference, &target.node, settings.as_ref());
        results.insert(key, mapped.map_err(|_| target.failure));
    }
    results
}

struct Settings {
    squash: bool,
    merge: bool,
    rebase: bool,
    permission: Option<String>,
    default_method: String,
}

fn settings_of(repository: &Value) -> Option<Settings> {
    if repository.is_null() {
        return None;
    }
    let permission = match repository.get("viewerPermission")? {
        Value::Null => None,
        Value::String(value) => Some(value.clone()),
        _ => return None,
    };
    Some(Settings {
        squash: repository.get("squashMergeAllowed")?.as_bool()?,
        merge: repository.get("mergeCommitAllowed")?.as_bool()?,
        rebase: repository.get("rebaseMergeAllowed")?.as_bool()?,
        permission,
        default_method: repository
            .get("viewerDefaultMergeMethod")?
            .as_str()?
            .to_owned(),
    })
}

fn snapshot_of(
    reference: &ChangeRequestRef,
    node: &Value,
    settings: Option<&Settings>,
) -> Result<ChangeRequestSnapshot, ()> {
    let state = match node.get("state").and_then(Value::as_str) {
        Some("OPEN") => ChangeRequestState::Open,
        Some("CLOSED") => ChangeRequestState::Closed,
        Some("MERGED") => ChangeRequestState::Merged,
        _ => return Err(()),
    };
    let base_sha = node
        .get("baseRefOid")
        .and_then(Value::as_str)
        .filter(|sha| crate::is_commit(sha))
        .map(str::to_owned);
    let mergeable = node
        .get("mergeable")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let merge_state = node
        .get("mergeStateStatus")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let permission = settings
        .and_then(|settings| settings.permission.as_deref())
        .unwrap_or_default();
    let open = state == ChangeRequestState::Open;
    let draft = node.get("isDraft").and_then(Value::as_bool).ok_or(())?;
    let reviewer = node.get("reviewers");
    let _ = reviewer;
    let threads = node.get("reviewThreads").ok_or(())?;
    let thread_nodes = threads.get("nodes").and_then(Value::as_array).ok_or(())?;
    let unresolved_threads = thread_nodes
        .iter()
        .filter(|thread| thread.get("isResolved").and_then(Value::as_bool) != Some(true))
        .count() as u64;
    let threads_truncated = threads
        .get("pageInfo")
        .and_then(|page| page.get("hasNextPage"))
        .and_then(Value::as_bool)
        .ok_or(())?;
    let reviews = node.get("reviewRequests").ok_or(())?;
    let latest = node.get("latestReviews").ok_or(())?;
    let opinion = node.get("latestOpinionatedReviews").ok_or(())?;
    let reviewers = reviewers_of(node).ok_or(())?;
    let reviewers_truncated = [reviews, latest, opinion].iter().any(|connection| {
        let total = connection
            .get("totalCount")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let listed = connection
            .get("nodes")
            .and_then(Value::as_array)
            .map_or(0, Vec::len) as u64;
        total > listed
    });
    let (checks, checks_truncated, checks_rollup) = checks_of_node(node)?;
    let closing = node.get("closingIssuesReferences").ok_or(())?;
    let closing_nodes = closing.get("nodes").and_then(Value::as_array).ok_or(())?;
    let mut closing_issues = Vec::with_capacity(closing_nodes.len());
    for issue in closing_nodes {
        let repository = issue.get("repository").ok_or(())?;
        closing_issues.push(ClosingIssue {
            repository: dsh_forge::RepositoryRef {
                forge: reference.repository.forge,
                host: reference.repository.host.clone(),
                owner: repository
                    .get("owner")
                    .and_then(|owner| owner.get("login"))
                    .and_then(Value::as_str)
                    .ok_or(())?
                    .to_owned(),
                name: repository
                    .get("name")
                    .and_then(Value::as_str)
                    .ok_or(())?
                    .to_owned(),
            },
            number: issue.get("number").and_then(Value::as_u64).ok_or(())?,
            title: issue
                .get("title")
                .and_then(Value::as_str)
                .ok_or(())?
                .to_owned(),
            state: if issue.get("state").and_then(Value::as_str) == Some("OPEN") {
                ClosingIssueState::Open
            } else {
                ClosingIssueState::Closed
            },
            url: issue
                .get("url")
                .and_then(Value::as_str)
                .ok_or(())?
                .to_owned(),
        });
    }
    let closing_issues_truncated = closing
        .get("totalCount")
        .and_then(Value::as_u64)
        .unwrap_or(0)
        > closing_issues.len() as u64;
    let author = node
        .get("author")
        .filter(|author| !author.is_null())
        .and_then(|author| author.get("login"))
        .and_then(Value::as_str)
        .map(str::to_owned);
    let auto_merge = auto_merge_of(node);
    let merge_methods = settings.map_or_else(Vec::new, merge_methods_of);
    Ok(ChangeRequestSnapshot {
        reference: reference.clone(),
        url: node
            .get("url")
            .and_then(Value::as_str)
            .ok_or(())?
            .to_owned(),
        title: node
            .get("title")
            .and_then(Value::as_str)
            .ok_or(())?
            .to_owned(),
        state,
        draft,
        author,
        head_branch: branch(node, "headRefName")?,
        head_sha: node
            .get("headRefOid")
            .and_then(Value::as_str)
            .ok_or(())?
            .to_owned(),
        base_branch: branch(node, "baseRefName")?,
        base_sha,
        additions: node.get("additions").and_then(Value::as_u64).ok_or(())?,
        deletions: node.get("deletions").and_then(Value::as_u64).ok_or(())?,
        mergeability: mergeability(mergeable),
        review_decision: review_decision(node.get("reviewDecision").and_then(Value::as_str)),
        checks_rollup,
        unresolved_threads,
        updated_at: node
            .get("updatedAt")
            .and_then(Value::as_str)
            .ok_or(())?
            .to_owned(),
        closed_at: match node.get("closedAt") {
            Some(Value::Null) | None => None,
            Some(Value::String(value)) => Some(value.clone()),
            Some(_) => return Err(()),
        },
        merge_ready: settings.is_some()
            && MERGERS.contains(&permission)
            && state == ChangeRequestState::Open
            && !draft
            && MERGEABLE_NOW.contains(&merge_state),
        merge_methods,
        auto_merge,
        branch_updates: branch_updates(node, state, draft)?,
        reviewers,
        reviewers_truncated,
        can_request_reviews: open && TRIAGERS.contains(&permission),
        checks,
        checks_truncated,
        can_rerun_checks: MERGERS.contains(&permission),
        threads_truncated,
        closing_issues,
        closing_issues_truncated,
    })
}

fn branch(node: &Value, key: &str) -> Result<String, ()> {
    node.get(key)
        .and_then(Value::as_str)
        .map(str::to_owned)
        .ok_or(())
}

fn checks_of_node(node: &Value) -> Result<(Vec<ChangeRequestCheck>, bool, ChecksRollup), ()> {
    let rollup = node
        .get("commits")
        .and_then(|commits| commits.get("nodes"))
        .and_then(Value::as_array)
        .and_then(|nodes| nodes.first())
        .and_then(|node| node.get("commit"))
        .and_then(|commit| commit.get("statusCheckRollup"))
        .filter(|rollup| !rollup.is_null());
    let Some(rollup) = rollup else {
        return Ok((Vec::new(), false, ChecksRollup::None));
    };
    let page = checks_of(rollup.get("contexts").ok_or(())?).ok_or(())?;
    let summary = if page.truncated || page.checks.is_empty() {
        checks_rollup(rollup.get("state").and_then(Value::as_str))
    } else if page
        .checks
        .iter()
        .any(|check| matches!(check.state, CheckState::Failure | CheckState::Cancelled))
    {
        ChecksRollup::Failure
    } else if page
        .checks
        .iter()
        .any(|check| check.state == CheckState::Pending)
    {
        ChecksRollup::Pending
    } else {
        ChecksRollup::Success
    };
    Ok((page.checks, page.truncated, summary))
}

fn branch_updates(
    node: &Value,
    state: ChangeRequestState,
    draft: bool,
) -> Result<Vec<BranchUpdateMethod>, ()> {
    let open = state == ChangeRequestState::Open;
    let can_update = node
        .get("viewerCanUpdateBranch")
        .and_then(Value::as_bool)
        .ok_or(())?;
    let mergeable = node
        .get("mergeable")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let rebasable = node
        .get("canBeRebased")
        .and_then(Value::as_bool)
        .ok_or(())?;
    let _ = draft;
    Ok(if !open || !can_update || mergeable == "CONFLICTING" {
        Vec::new()
    } else if rebasable {
        vec![BranchUpdateMethod::Merge, BranchUpdateMethod::Rebase]
    } else {
        vec![BranchUpdateMethod::Merge]
    })
}

fn merge_methods_of(settings: &Settings) -> Vec<MergeMethod> {
    let mut methods = Vec::new();
    for (allowed, method, name) in [
        (settings.squash, MergeMethod::Squash, "SQUASH"),
        (settings.merge, MergeMethod::Merge, "MERGE"),
        (settings.rebase, MergeMethod::Rebase, "REBASE"),
    ] {
        if allowed && settings.default_method == name {
            methods.push(method);
        }
    }
    for (allowed, method) in [
        (settings.squash, MergeMethod::Squash),
        (settings.merge, MergeMethod::Merge),
        (settings.rebase, MergeMethod::Rebase),
    ] {
        if allowed && !methods.contains(&method) {
            methods.push(method);
        }
    }
    methods
}

fn auto_merge_of(node: &Value) -> Option<ChangeRequestAutoMerge> {
    let request = node
        .get("autoMergeRequest")
        .filter(|value| !value.is_null())?;
    let method = match request.get("mergeMethod")?.as_str()? {
        "SQUASH" => MergeMethod::Squash,
        "MERGE" => MergeMethod::Merge,
        "REBASE" => MergeMethod::Rebase,
        _ => return None,
    };
    Some(ChangeRequestAutoMerge {
        method,
        enabled_by: request
            .get("enabledBy")
            .filter(|value| !value.is_null())
            .and_then(|author| author.get("login"))
            .and_then(Value::as_str)
            .map(str::to_owned),
    })
}

fn reviewers_of(node: &Value) -> Option<Vec<ChangeRequestReviewer>> {
    let mut reviewers: Vec<(String, ChangeRequestReviewer)> = Vec::new();
    let requests = node.get("reviewRequests")?.get("nodes")?.as_array()?;
    for request in requests {
        let Some(reviewer) = request
            .get("requestedReviewer")
            .filter(|value| !value.is_null())
        else {
            continue;
        };
        let (kind, login) = match reviewer.get("__typename").and_then(Value::as_str) {
            Some("User") => (
                ReviewerKind::User,
                reviewer.get("login").and_then(Value::as_str),
            ),
            Some("Bot") => (
                ReviewerKind::Bot,
                reviewer.get("login").and_then(Value::as_str),
            ),
            Some("Team") => (
                ReviewerKind::Team,
                reviewer.get("combinedSlug").and_then(Value::as_str),
            ),
            _ => continue,
        };
        let Some(login) = login else {
            continue;
        };
        let key = format!("{}:{}", kind_token(kind), login.to_ascii_lowercase());
        reviewers.retain(|entry| entry.0 != key);
        reviewers.push((
            key,
            ChangeRequestReviewer {
                kind,
                login: login.to_owned(),
                avatar_url: optional_string(reviewer.get("avatarUrl")),
                requested: true,
                code_owner: request
                    .get("asCodeOwner")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
                verdict: None,
                reviewed_sha: None,
            },
        ));
    }
    let author = node
        .get("author")
        .filter(|value| !value.is_null())
        .and_then(|author| author.get("login"))
        .and_then(Value::as_str)
        .map(|login| login.to_ascii_lowercase());
    for field in ["latestReviews", "latestOpinionatedReviews"] {
        let nodes = node
            .get(field)
            .and_then(|reviews| reviews.get("nodes"))
            .and_then(Value::as_array)?;
        for review in nodes {
            let verdict = verdict_of(review.get("state").and_then(Value::as_str))?;
            let Some(account) = review.get("author").filter(|value| !value.is_null()) else {
                continue;
            };
            let login = account.get("login").and_then(Value::as_str)?;
            if Some(login.to_ascii_lowercase()) == author {
                continue;
            }
            let kind = if account.get("__typename").and_then(Value::as_str) == Some("Bot") {
                ReviewerKind::Bot
            } else {
                ReviewerKind::User
            };
            let key = format!("{}:{}", kind_token(kind), login.to_ascii_lowercase());
            let existing = reviewers.iter().position(|entry| entry.0 == key);
            let known = existing.map(|index| reviewers[index].1.clone());
            let reviewer = ChangeRequestReviewer {
                kind,
                login: login.to_owned(),
                avatar_url: known
                    .as_ref()
                    .and_then(|known| known.avatar_url.clone())
                    .or_else(|| optional_string(account.get("avatarUrl"))),
                requested: known.as_ref().is_some_and(|known| known.requested),
                code_owner: known.as_ref().is_some_and(|known| known.code_owner),
                verdict: Some(verdict),
                reviewed_sha: review
                    .get("commit")
                    .filter(|value| !value.is_null())
                    .and_then(|commit| commit.get("oid"))
                    .and_then(Value::as_str)
                    .map(str::to_owned),
            };
            match existing {
                Some(index) => reviewers[index].1 = reviewer,
                None => reviewers.push((key, reviewer)),
            }
        }
    }
    Some(
        reviewers
            .into_iter()
            .map(|(_, reviewer)| reviewer)
            .collect(),
    )
}

fn kind_token(kind: ReviewerKind) -> &'static str {
    match kind {
        ReviewerKind::User => "user",
        ReviewerKind::Bot => "bot",
        ReviewerKind::Team => "team",
    }
}

fn verdict_of(state: Option<&str>) -> Option<ReviewVerdict> {
    match state {
        Some("APPROVED") => Some(ReviewVerdict::Approved),
        Some("CHANGES_REQUESTED") => Some(ReviewVerdict::ChangesRequested),
        Some("COMMENTED") => Some(ReviewVerdict::Commented),
        Some("DISMISSED") => Some(ReviewVerdict::Dismissed),
        _ => None,
    }
}

fn optional_string(value: Option<&Value>) -> Option<String> {
    value
        .filter(|value| !value.is_null())
        .and_then(Value::as_str)
        .map(str::to_owned)
}

/// Reads later pages of one snapshot's checks.
#[async_trait]
pub trait CheckPages: Send + Sync {
    /// Read the page after `cursor` of the rollup `id`.
    ///
    /// # Errors
    ///
    /// The continuation's coded failure.
    async fn checks(
        &self,
        id: &str,
        cursor: &str,
        cancellation: &CancellationToken,
    ) -> Result<CheckPage, ForgeFailure>;
}

struct CheckPagination {
    rollup_id: String,
    cursor: Option<String>,
    has_next: bool,
    rollup_state: Option<String>,
}

fn first_check_pages(body: &Value, query: &SnapshotQuery) -> BTreeMap<String, CheckPagination> {
    let mut pages = BTreeMap::new();
    let data = body.get("data");
    for (alias, reference) in &query.query.targets {
        let mut split = alias.split('.');
        let repository_alias = split.next().unwrap_or_default();
        let pull_alias = split.next().unwrap_or_default();
        let Some(rollup) = data
            .and_then(|data| data.get(repository_alias))
            .and_then(|repository| repository.get(pull_alias))
            .and_then(|node| node.get("commits"))
            .and_then(|commits| commits.get("nodes"))
            .and_then(Value::as_array)
            .and_then(|nodes| nodes.first())
            .and_then(|node| node.get("commit"))
            .and_then(|commit| commit.get("statusCheckRollup"))
            .filter(|rollup| !rollup.is_null())
        else {
            continue;
        };
        let Some(contexts) = rollup.get("contexts") else {
            continue;
        };
        let page_info = contexts.get("pageInfo");
        let Some(id) = rollup.get("id").and_then(Value::as_str) else {
            continue;
        };
        let has_next = page_info
            .and_then(|page| page.get("hasNextPage"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let cursor = page_info
            .and_then(|page| page.get("endCursor"))
            .and_then(Value::as_str)
            .map(str::to_owned);
        pages.insert(
            dsh_forge::change_request_key(reference),
            CheckPagination {
                rollup_id: id.to_owned(),
                cursor,
                has_next,
                rollup_state: rollup
                    .get("state")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
            },
        );
    }
    pages
}

/// Map a snapshot response and read every later check page through `pages`.
///
/// A continuation failure fails only its target; checks merge by name in
/// first-appearance order.
pub async fn map_snapshot_response_with_checks(
    body: &Value,
    query: &SnapshotQuery,
    pages: &dyn CheckPages,
    cancellation: &CancellationToken,
) -> BTreeMap<String, Result<ChangeRequestSnapshot, ForgeFailure>> {
    let mut results = map_snapshot_response(body, query);
    apply_check_pages(&mut results, body, query, pages, cancellation).await;
    results
}

async fn apply_check_pages(
    results: &mut BTreeMap<String, Result<ChangeRequestSnapshot, ForgeFailure>>,
    body: &Value,
    query: &SnapshotQuery,
    pages: &dyn CheckPages,
    cancellation: &CancellationToken,
) {
    let pagination = first_check_pages(body, query);
    for (key, mut state) in pagination {
        let Some(entry) = results.get_mut(&key) else {
            continue;
        };
        let Ok(snapshot) = entry else {
            continue;
        };
        if !snapshot.checks_truncated {
            continue;
        }
        let mut cursors = BTreeSet::new();
        while state.has_next {
            let Some(cursor) = state.cursor.clone() else {
                *entry = Err(failure(
                    "unavailable",
                    "GitHub check pagination did not advance",
                ));
                break;
            };
            if !cursors.insert(cursor.clone()) {
                *entry = Err(failure(
                    "unavailable",
                    "GitHub check pagination did not advance",
                ));
                break;
            }
            match pages.checks(&state.rollup_id, &cursor, cancellation).await {
                Err(error) => {
                    *entry = Err(error);
                    break;
                }
                Ok(page) => {
                    let CheckPage {
                        checks,
                        truncated,
                        end_cursor,
                    } = page;
                    for check in checks {
                        if !snapshot.checks.iter().any(|known| known.name == check.name) {
                            snapshot.checks.push(check);
                        }
                    }
                    state.has_next = truncated;
                    state.cursor = end_cursor;
                    snapshot.checks_truncated = truncated;
                    snapshot.checks_rollup =
                        checks_summary(&snapshot.checks, truncated, state.rollup_state.as_deref());
                }
            }
        }
    }
}

/// Map a snapshot response and continue both its thread and check pages.
pub async fn map_snapshot_response_with_pages(
    body: &Value,
    query: &SnapshotQuery,
    threads: &dyn ThreadPages,
    checks: Option<&dyn CheckPages>,
    cancellation: &CancellationToken,
) -> BTreeMap<String, Result<ChangeRequestSnapshot, ForgeFailure>> {
    let mut results = map_snapshot_response_with_threads(body, query, threads, cancellation).await;
    if let Some(checks) = checks {
        apply_check_pages(&mut results, body, query, checks, cancellation).await;
    }
    results
}

fn checks_summary(
    checks: &[ChangeRequestCheck],
    truncated: bool,
    rollup_state: Option<&str>,
) -> ChecksRollup {
    if truncated || checks.is_empty() {
        return checks_rollup(rollup_state);
    }
    if checks
        .iter()
        .any(|check| matches!(check.state, CheckState::Failure | CheckState::Cancelled))
    {
        ChecksRollup::Failure
    } else if checks
        .iter()
        .any(|check| check.state == CheckState::Pending)
    {
        ChecksRollup::Pending
    } else {
        ChecksRollup::Success
    }
}

/// One later page of review threads, counted rather than materialized.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ThreadCountPage {
    /// Nodes in this page.
    pub nodes: u64,
    /// Unresolved nodes in this page.
    pub unresolved: u64,
    /// Whether a later page exists.
    pub truncated: bool,
    /// Cursor of the next page.
    pub end_cursor: Option<String>,
}

/// Reads later pages of one snapshot's review threads.
#[async_trait]
pub trait ThreadPages: Send + Sync {
    /// Read the page after `cursor` of pull request `id`.
    ///
    /// # Errors
    ///
    /// The continuation's coded failure.
    async fn threads(
        &self,
        id: &str,
        cursor: &str,
        first: u64,
        cancellation: &CancellationToken,
    ) -> Result<ThreadCountPage, ForgeFailure>;
}

struct ThreadPagination {
    pull_id: String,
    cursor: Option<String>,
    has_next: bool,
    counted: u64,
}

fn first_thread_pages(body: &Value, query: &SnapshotQuery) -> BTreeMap<String, ThreadPagination> {
    let mut pages = BTreeMap::new();
    let data = body.get("data");
    for (alias, reference) in &query.query.targets {
        let mut split = alias.split('.');
        let repository_alias = split.next().unwrap_or_default();
        let pull_alias = split.next().unwrap_or_default();
        let Some(pull) = data
            .and_then(|data| data.get(repository_alias))
            .and_then(|repository| repository.get(pull_alias))
            .filter(|pull| !pull.is_null())
        else {
            continue;
        };
        let Some(id) = pull.get("id").and_then(Value::as_str) else {
            continue;
        };
        let Some(threads) = pull.get("reviewThreads") else {
            continue;
        };
        let page_info = threads.get("pageInfo");
        let has_next = page_info
            .and_then(|page| page.get("hasNextPage"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let cursor = page_info
            .and_then(|page| page.get("endCursor"))
            .and_then(Value::as_str)
            .map(str::to_owned);
        let counted = threads
            .get("nodes")
            .and_then(Value::as_array)
            .map_or(0, |nodes| nodes.len() as u64);
        pages.insert(
            dsh_forge::change_request_key(reference),
            ThreadPagination {
                pull_id: id.to_owned(),
                cursor,
                has_next,
                counted,
            },
        );
    }
    pages
}

/// Map a snapshot response and read every later review-thread page through
/// `pages`. A continuation failure fails only its target.
pub async fn map_snapshot_response_with_threads(
    body: &Value,
    query: &SnapshotQuery,
    pages: &dyn ThreadPages,
    cancellation: &CancellationToken,
) -> BTreeMap<String, Result<ChangeRequestSnapshot, ForgeFailure>> {
    let mut results = map_snapshot_response(body, query);
    let pagination = first_thread_pages(body, query);
    for (key, mut state) in pagination {
        let Some(entry) = results.get_mut(&key) else {
            continue;
        };
        let Ok(snapshot) = entry else {
            continue;
        };
        if !snapshot.threads_truncated {
            continue;
        }
        let mut cursors = BTreeSet::new();
        while state.has_next && state.counted < query.max_review_threads {
            let Some(cursor) = state.cursor.clone() else {
                *entry = Err(failure(
                    "unavailable",
                    "GitHub review thread pagination did not advance",
                ));
                break;
            };
            if !cursors.insert(cursor.clone()) {
                *entry = Err(failure(
                    "unavailable",
                    "GitHub review thread pagination did not advance",
                ));
                break;
            }
            let first = (query.max_review_threads - state.counted).min(PAGE_SIZE);
            match pages
                .threads(&state.pull_id, &cursor, first, cancellation)
                .await
            {
                Err(error) => {
                    *entry = Err(error);
                    break;
                }
                Ok(page) => {
                    state.counted += page.nodes;
                    snapshot.unresolved_threads += page.unresolved;
                    state.has_next = page.truncated;
                    state.cursor = page.end_cursor;
                    snapshot.threads_truncated = page.truncated;
                }
            }
        }
    }
    results
}
