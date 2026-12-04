//! GitLab review states, check rollups, and closing issues.
//!
//! Ports the pure helpers of
//! `packages/experimental/forge-gitlab/src/status.ts`.

use dsh_forge::{
    ChangeRequestCheck, ChangeRequestRef, ChangeRequestSnapshot, ChangeRequestState, CheckRerun,
    CheckState, ChecksRollup, ClosingIssue, ClosingIssueState, ForgeFailure, RepositoryRef,
    ReviewDecision, ReviewVerdict,
};
use serde_json::Value;

use crate::avatar_url_of;
use crate::parse_issue_url;

/// Review states of a reviewer whose review is still awaited.
pub const AWAITED_REVIEW_STATES: [&str; 2] = ["UNREVIEWED", "REVIEW_STARTED"];
/// Review states of a reviewer who gave a review.
pub const GIVEN_REVIEW_STATES: [&str; 4] =
    ["REVIEWED", "REQUESTED_CHANGES", "APPROVED", "UNAPPROVED"];

/// One reviewer's state and the review facts it implies.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReviewState {
    /// Whether the reviewer is still awaited.
    pub requested: bool,
    /// The outcome their latest review stands for.
    pub verdict: Option<ReviewVerdict>,
}

/// Map a reviewer's GitLab review state.
#[must_use]
pub fn review_of(state: Option<&str>) -> ReviewState {
    let state = state.unwrap_or("UNREVIEWED");
    ReviewState {
        requested: AWAITED_REVIEW_STATES.contains(&state),
        verdict: match state {
            "REVIEWED" => Some(ReviewVerdict::Commented),
            "REQUESTED_CHANGES" => Some(ReviewVerdict::ChangesRequested),
            "APPROVED" => Some(ReviewVerdict::Approved),
            "UNAPPROVED" => Some(ReviewVerdict::Dismissed),
            _ => None,
        },
    }
}

/// The aggregate review outcome from approval and the reviewers' states.
#[must_use]
pub fn review_decision(
    approved: bool,
    reviewer_states: &[Option<&str>],
    status: Option<&str>,
) -> ReviewDecision {
    if reviewer_states.contains(&Some("REQUESTED_CHANGES")) {
        return ReviewDecision::ChangesRequested;
    }
    if approved {
        return ReviewDecision::Approved;
    }
    if status == Some("NOT_APPROVED") {
        return ReviewDecision::ReviewRequired;
    }
    ReviewDecision::None
}

/// Reviewers and approvers read per merge request.
pub const PEOPLE_PAGE: u64 = 20;
/// Jobs of the head pipeline a status poll reads.
pub const POLL_JOBS: u64 = 50;
/// Jobs per page of a complete check read.
pub const JOB_PAGE: u64 = 100;

const CHECKS_PASS_STRATEGY: &str = "merge_when_checks_pass";

/// Merge-request fields one status read takes.
pub const MERGE_REQUEST_FRAGMENT: &str = r"fragment MergeRequestStatus on MergeRequest {
  iid title webUrl state draft updatedAt closedAt mergedAt
  author { username }
  sourceBranch targetBranch
  diffRefs { baseSha headSha }
  detailedMergeStatus mergeStatusEnum conflicts divergedFromTargetBranch rebaseInProgress
  autoMergeEnabled availableAutoMergeStrategies mergeUser { username }
  diffStatsSummary { additions deletions }
  squash squashOnMerge squashReadOnly approved
  resolvableDiscussionsCount resolvedDiscussionsCount
  userPermissions { canMerge pushToSourceBranch updateMergeRequest }
  approvedBy(first: 20) { pageInfo { hasNextPage } nodes { username avatarUrl bot } }
  reviewers(first: 20) { pageInfo { hasNextPage } nodes { username avatarUrl bot mergeRequestInteraction { reviewState } } }
  headPipeline { id status userPermissions { updatePipeline } jobs(first: $jobs, retried: false) { pageInfo { hasNextPage endCursor } nodes { name status allowFailure stage { name } webPath startedAt finishedAt } } }
}";

/// Following page of head pipeline jobs.
pub const JOBS_QUERY: &str = r"query($path: ID!, $iid: String!, $cursor: String!) {
  project(fullPath: $path) { mergeRequest(iid: $iid) { diffRefs { headSha } headPipeline { jobs(first: 100, after: $cursor, retried: false) {
    pageInfo { hasNextPage endCursor } nodes { name status allowFailure stage { name } webPath startedAt finishedAt } } } } }
}";

/// Build one query for `count` merge requests aliased `m<index>`.
#[must_use]
pub fn status_query(count: usize) -> String {
    let declared: Vec<String> = (0..count)
        .flat_map(|index| [format!("$p{index}: ID!"), format!("$i{index}: String!")])
        .collect();
    let selected: Vec<String> = (0..count)
        .map(|index| {
            format!(
                "m{index}: project(fullPath: $p{index}) {{ mergeRequestsFfOnlyEnabled mergeRequest(iid: $i{index}) {{ ...MergeRequestStatus }} }}"
            )
        })
        .collect();
    let mut fields = vec!["currentUser { username }".to_owned()];
    fields.extend(selected);
    let mut variables = vec!["$jobs: Int!".to_owned()];
    variables.extend(declared);
    format!(
        "query({}) {{
  {}
}}
{MERGE_REQUEST_FRAGMENT}",
        variables.join(", "),
        fields.join(
            "
  "
        )
    )
}

/// Read the signed-in username from a status answer's `data`.
#[must_use]
pub fn status_viewer(data: &Value) -> Option<String> {
    data.get("currentUser")?
        .get("username")?
        .as_str()
        .map(str::to_owned)
}

/// Whether GitLab has not checked a merge request for conflicts since it or
/// its target changed.
#[must_use]
pub fn needs_merge_check(node: &Value) -> Option<bool> {
    let status = node.get("mergeStatusEnum")?;
    match status {
        Value::Null => Some(false),
        Value::String(status) => Some(matches!(
            status.as_str(),
            "UNCHECKED" | "CANNOT_BE_MERGED_RECHECK"
        )),
        _ => None,
    }
}

/// The automatic-merge strategy GitLab names for merging once checks pass.
#[must_use]
pub fn checks_pass_strategy() -> &'static str {
    CHECKS_PASS_STRATEGY
}

/// Inputs of one snapshot mapping beyond the merge-request node.
pub struct StatusParts<'a> {
    /// The change request.
    pub reference: &'a ChangeRequestRef,
    /// Whether the project merges by fast-forward only.
    pub fast_forward_only: bool,
    /// Username of the signed-in user.
    pub viewer: Option<&'a str>,
    /// The merge-request node from the status query.
    pub node: &'a Value,
    /// Jobs of the first head-pipeline page.
    pub jobs: Vec<JobNode>,
    /// Whether more jobs exist.
    pub jobs_truncated: bool,
    /// Closing issues.
    pub closing_issues: Vec<ClosingIssue>,
    /// Whether more closing issues exist.
    pub closing_issues_truncated: bool,
}

const UNDECIDED: [&str; 4] = ["UNCHECKED", "CHECKING", "PREPARING", "APPROVALS_SYNCING"];

/// Map one merge-request node to a snapshot.
///
/// # Errors
///
/// A node without diff refs or a malformed required field.
pub fn snapshot_of(parts: StatusParts<'_>) -> Result<ChangeRequestSnapshot, ForgeFailure> {
    let node = parts.node;
    let diff = node.get("diffRefs").filter(|value| !value.is_null());
    let Some(diff) = diff else {
        return Err(ForgeFailure {
            code: "unavailable".to_owned(),
            message: format!("merge request {} has no diff yet", parts.reference.number),
        });
    };
    let state = match node.get("state").and_then(Value::as_str) {
        Some("merged") => ChangeRequestState::Merged,
        Some("closed") => ChangeRequestState::Closed,
        _ => ChangeRequestState::Open,
    };
    let status = node
        .get("detailedMergeStatus")
        .and_then(Value::as_str)
        .unwrap_or("UNCHECKED");
    let undecided = UNDECIDED.contains(&status)
        || needs_merge_check(node).unwrap_or(false)
        || node.get("mergeStatusEnum").and_then(Value::as_str) == Some("CHECKING");
    let conflicts = node
        .get("conflicts")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let mergeability = if undecided {
        dsh_forge::Mergeability::Unknown
    } else if conflicts || status == "CONFLICT" {
        dsh_forge::Mergeability::Conflicting
    } else {
        dsh_forge::Mergeability::Mergeable
    };
    let open = state == ChangeRequestState::Open;
    let draft = node.get("draft").and_then(Value::as_bool).unwrap_or(false);
    let permissions = node.get("userPermissions");
    let can_merge = permissions
        .and_then(|permissions| permissions.get("canMerge"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let update_merge = permissions
        .and_then(|permissions| permissions.get("updateMergeRequest"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let push_source = permissions
        .and_then(|permissions| permissions.get("pushToSourceBranch"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let head_pipeline = node.get("headPipeline").filter(|value| !value.is_null());
    let pipeline_status = head_pipeline
        .and_then(|pipeline| pipeline.get("status"))
        .and_then(Value::as_str)
        .map(str::to_owned);
    let pipeline_id = head_pipeline
        .and_then(|pipeline| pipeline.get("id"))
        .and_then(Value::as_str)
        .and_then(pipeline_id);
    let can_update_pipeline = head_pipeline
        .and_then(|pipeline| pipeline.get("userPermissions"))
        .and_then(|permissions| permissions.get("updatePipeline"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let rebase = open
        && node
            .get("divergedFromTargetBranch")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        && !node
            .get("rebaseInProgress")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        && mergeability != dsh_forge::Mergeability::Conflicting
        && push_source;
    let reviewer_states: Vec<Option<&str>> = node
        .get("reviewers")
        .and_then(|reviewers| reviewers.get("nodes"))
        .and_then(Value::as_array)
        .map(|nodes| {
            nodes
                .iter()
                .map(|reviewer| {
                    reviewer
                        .get("mergeRequestInteraction")
                        .filter(|value| !value.is_null())
                        .and_then(|interaction| interaction.get("reviewState"))
                        .and_then(Value::as_str)
                })
                .collect()
        })
        .unwrap_or_default();
    let approved = node
        .get("approved")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let head_sha = diff
        .get("headSha")
        .and_then(Value::as_str)
        .ok_or_else(|| ForgeFailure {
            code: "unavailable".to_owned(),
            message: "unexpected GitLab response to the status read".to_owned(),
        })?;
    let auto_merge = if open && node.get("autoMergeEnabled").and_then(Value::as_bool) == Some(true)
    {
        Some(dsh_forge::ChangeRequestAutoMerge {
            method: if node.get("squashOnMerge").and_then(Value::as_bool) == Some(true) {
                dsh_forge::MergeMethod::Squash
            } else if parts.fast_forward_only {
                dsh_forge::MergeMethod::Rebase
            } else {
                dsh_forge::MergeMethod::Merge
            },
            enabled_by: node
                .get("mergeUser")
                .filter(|value| !value.is_null())
                .and_then(|user| user.get("username"))
                .and_then(Value::as_str)
                .map(str::to_owned),
        })
    } else {
        None
    };
    let closed_at = match state {
        ChangeRequestState::Merged => {
            string_or_none(node.get("mergedAt")).or_else(|| string_or_none(node.get("closedAt")))
        }
        ChangeRequestState::Closed => string_or_none(node.get("closedAt")),
        ChangeRequestState::Open => None,
    };
    Ok(ChangeRequestSnapshot {
        reference: parts.reference.clone(),
        url: string(node.get("webUrl"))?,
        title: string(node.get("title"))?,
        state,
        draft,
        author: node
            .get("author")
            .filter(|value| !value.is_null())
            .and_then(|author| author.get("username"))
            .and_then(Value::as_str)
            .map(str::to_owned),
        head_branch: string(node.get("sourceBranch"))?,
        head_sha: head_sha.to_owned(),
        base_branch: string(node.get("targetBranch"))?,
        base_sha: string_or_none(diff.get("baseSha")),
        additions: node
            .get("diffStatsSummary")
            .filter(|value| !value.is_null())
            .and_then(|stats| stats.get("additions"))
            .and_then(Value::as_u64)
            .unwrap_or(0),
        deletions: node
            .get("diffStatsSummary")
            .filter(|value| !value.is_null())
            .and_then(|stats| stats.get("deletions"))
            .and_then(Value::as_u64)
            .unwrap_or(0),
        mergeability,
        checks_rollup: rollup(pipeline_status.as_deref()),
        unresolved_threads: node
            .get("resolvableDiscussionsCount")
            .and_then(Value::as_u64)
            .unwrap_or(0)
            .saturating_sub(
                node.get("resolvedDiscussionsCount")
                    .and_then(Value::as_u64)
                    .unwrap_or(0),
            ),
        updated_at: string(node.get("updatedAt"))?,
        closed_at,
        merge_ready: open
            && !draft
            && status == "MERGEABLE"
            && mergeability == dsh_forge::Mergeability::Mergeable
            && can_merge,
        merge_methods: merge_methods(parts.fast_forward_only, node),
        auto_merge,
        branch_updates: if rebase {
            vec![dsh_forge::BranchUpdateMethod::Rebase]
        } else {
            Vec::new()
        },
        reviewers: reviewers_of(node, &parts.reference.repository.host),
        reviewers_truncated: node
            .get("reviewers")
            .and_then(|reviewers| reviewers.get("pageInfo"))
            .and_then(|page| page.get("hasNextPage"))
            .and_then(Value::as_bool)
            .unwrap_or(false)
            || node
                .get("approvedBy")
                .filter(|value| !value.is_null())
                .and_then(|approved| approved.get("pageInfo"))
                .and_then(|page| page.get("hasNextPage"))
                .and_then(Value::as_bool)
                .unwrap_or(false),
        can_request_reviews: open && update_merge,
        checks: parts
            .jobs
            .iter()
            .map(|job| check_of(&parts.reference.repository.host, job, pipeline_id))
            .collect(),
        checks_truncated: parts.jobs_truncated,
        can_rerun_checks: open && can_update_pipeline,
        threads_truncated: false,
        closing_issues: parts.closing_issues,
        closing_issues_truncated: parts.closing_issues_truncated,
        review_decision: review_decision(approved, &reviewer_states, Some(status)),
    })
}

fn merge_methods(fast_forward_only: bool, node: &Value) -> Vec<dsh_forge::MergeMethod> {
    let base = if fast_forward_only {
        dsh_forge::MergeMethod::Rebase
    } else {
        dsh_forge::MergeMethod::Merge
    };
    let squash = node.get("squash").and_then(Value::as_bool).unwrap_or(false);
    let read_only = node
        .get("squashReadOnly")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if read_only {
        return vec![
            if node.get("squashOnMerge").and_then(Value::as_bool) == Some(true) {
                dsh_forge::MergeMethod::Squash
            } else {
                base
            },
        ];
    }
    if squash {
        vec![dsh_forge::MergeMethod::Squash, base]
    } else {
        vec![base, dsh_forge::MergeMethod::Squash]
    }
}

fn reviewers_of(node: &Value, host: &str) -> Vec<dsh_forge::ChangeRequestReviewer> {
    let author = node
        .get("author")
        .filter(|value| !value.is_null())
        .and_then(|author| author.get("username"))
        .and_then(Value::as_str)
        .map(str::to_ascii_lowercase);
    let mut listed: Vec<dsh_forge::ChangeRequestReviewer> = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    let mut add = |login: &str, reviewer: dsh_forge::ChangeRequestReviewer| {
        let key = login.to_ascii_lowercase();
        if Some(&key) == author.as_ref() || !seen.insert(key) {
            return;
        }
        listed.push(reviewer);
    };
    if let Some(nodes) = node
        .get("reviewers")
        .and_then(|reviewers| reviewers.get("nodes"))
        .and_then(Value::as_array)
    {
        for reviewer in nodes {
            let Some(login) = reviewer.get("username").and_then(Value::as_str) else {
                continue;
            };
            let state = reviewer
                .get("mergeRequestInteraction")
                .filter(|value| !value.is_null())
                .and_then(|interaction| interaction.get("reviewState"))
                .and_then(Value::as_str);
            let mapped = review_of(state);
            add(
                login,
                dsh_forge::ChangeRequestReviewer {
                    kind: if reviewer.get("bot").and_then(Value::as_bool) == Some(true) {
                        dsh_forge::ReviewerKind::Bot
                    } else {
                        dsh_forge::ReviewerKind::User
                    },
                    login: login.to_owned(),
                    avatar_url: avatar_url_of(
                        host,
                        reviewer.get("avatarUrl").and_then(Value::as_str),
                    ),
                    requested: mapped.requested,
                    code_owner: false,
                    verdict: mapped.verdict,
                    reviewed_sha: None,
                },
            );
        }
    }
    if let Some(nodes) = node
        .get("approvedBy")
        .filter(|value| !value.is_null())
        .and_then(|approved| approved.get("nodes"))
        .and_then(Value::as_array)
    {
        for approver in nodes {
            let Some(login) = approver.get("username").and_then(Value::as_str) else {
                continue;
            };
            add(
                login,
                dsh_forge::ChangeRequestReviewer {
                    kind: if approver.get("bot").and_then(Value::as_bool) == Some(true) {
                        dsh_forge::ReviewerKind::Bot
                    } else {
                        dsh_forge::ReviewerKind::User
                    },
                    login: login.to_owned(),
                    avatar_url: avatar_url_of(
                        host,
                        approver.get("avatarUrl").and_then(Value::as_str),
                    ),
                    requested: false,
                    code_owner: false,
                    verdict: Some(ReviewVerdict::Approved),
                    reviewed_sha: None,
                },
            );
        }
    }
    listed
}

fn string(value: Option<&Value>) -> Result<String, ForgeFailure> {
    value
        .and_then(Value::as_str)
        .map(str::to_owned)
        .ok_or_else(|| ForgeFailure {
            code: "unavailable".to_owned(),
            message: "unexpected GitLab response to the status read".to_owned(),
        })
}

fn string_or_none(value: Option<&Value>) -> Option<String> {
    value.and_then(Value::as_str).map(str::to_owned)
}

/// One pipeline job as GitLab lists it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JobNode {
    /// Job name.
    pub name: String,
    /// GitLab job status.
    pub status: String,
    /// Whether a failure does not fail the pipeline.
    pub allow_failure: bool,
    /// Path of the job page on the host.
    pub web_path: Option<String>,
    /// Stage name.
    pub stage_name: Option<String>,
    /// ISO 8601 start.
    pub started_at: Option<String>,
    /// ISO 8601 finish.
    pub finished_at: Option<String>,
}

/// Map a job to a check.
#[must_use]
pub fn check_of(host: &str, job: &JobNode, rerun_pipeline: Option<u64>) -> ChangeRequestCheck {
    ChangeRequestCheck {
        name: job.name.clone(),
        state: job_state(job),
        url: job
            .web_path
            .as_ref()
            .map(|path| format!("https://{host}{path}")),
        workflow: job.stage_name.clone(),
        started_at: job.started_at.clone(),
        completed_at: job.finished_at.clone(),
        rerun: rerun_pipeline.map(|database_id| CheckRerun { database_id }),
    }
}

/// A job status as a check state; unknown statuses are pending.
#[must_use]
pub fn job_state(job: &JobNode) -> CheckState {
    match job.status.as_str() {
        "SUCCESS" => CheckState::Success,
        "FAILED" => {
            if job.allow_failure {
                CheckState::Neutral
            } else {
                CheckState::Failure
            }
        }
        "CANCELED" | "CANCELING" => CheckState::Cancelled,
        "SKIPPED" => CheckState::Skipped,
        "MANUAL" => {
            if job.allow_failure {
                CheckState::Skipped
            } else {
                CheckState::Pending
            }
        }
        _ => CheckState::Pending,
    }
}

/// Read the pipeline id from its global id.
#[must_use]
pub fn pipeline_id(gid: &str) -> Option<u64> {
    let rest = gid.strip_prefix("gid://gitlab/Ci::Pipeline/")?;
    if rest.is_empty()
        || rest.starts_with('0')
        || rest.len() > 18
        || !rest.bytes().all(|byte| byte.is_ascii_digit())
    {
        return None;
    }
    rest.parse().ok()
}

/// Map GitLab's pipeline status.
#[must_use]
pub fn rollup(status: Option<&str>) -> ChecksRollup {
    match status {
        None => ChecksRollup::None,
        Some("SUCCESS" | "SKIPPED") => ChecksRollup::Success,
        Some("FAILED" | "CANCELED") => ChecksRollup::Failure,
        Some(_) => ChecksRollup::Pending,
    }
}

/// Map the REST list of issues a merge request closes, keeping those whose
/// page names a project.
#[must_use]
pub fn closing_issues_of(body: &Value, limit: usize) -> Option<(Vec<ClosingIssue>, bool)> {
    let entries = body.as_array()?;
    let mut issues = Vec::new();
    for entry in entries {
        let iid = entry.get("iid")?.as_u64()?;
        let title = entry.get("title")?.as_str()?.to_owned();
        let state = entry.get("state")?.as_str()?;
        let url = entry.get("web_url")?.as_str()?.to_owned();
        let Some((location, _number)) = parse_issue_url(&url) else {
            continue;
        };
        issues.push(ClosingIssue {
            repository: RepositoryRef {
                forge: dsh_forge::Forge::GitLab,
                host: location.host,
                owner: location.owner,
                name: location.name,
            },
            number: iid,
            title,
            state: if state == "closed" {
                ClosingIssueState::Closed
            } else {
                ClosingIssueState::Open
            },
            url,
        });
    }
    let truncated = issues.len() > limit;
    issues.truncate(limit);
    Some((issues, truncated))
}
