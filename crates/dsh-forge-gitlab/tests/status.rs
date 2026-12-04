//! GitLab review/check helper mapping.

use dsh_forge::{ChecksRollup, ClosingIssueState, ReviewDecision, ReviewVerdict};
use dsh_forge_gitlab::{ReviewState, closing_issues_of, review_decision, review_of, rollup};
use serde_json::json;

#[test]
fn maps_reviewer_states() {
    assert_eq!(
        review_of(Some("UNREVIEWED")),
        ReviewState {
            requested: true,
            verdict: None
        }
    );
    assert_eq!(
        review_of(None),
        ReviewState {
            requested: true,
            verdict: None
        }
    );
    assert_eq!(
        review_of(Some("REQUESTED_CHANGES")),
        ReviewState {
            requested: false,
            verdict: Some(ReviewVerdict::ChangesRequested)
        }
    );
    assert_eq!(
        review_of(Some("APPROVED")),
        ReviewState {
            requested: false,
            verdict: Some(ReviewVerdict::Approved)
        }
    );
    assert_eq!(
        review_of(Some("REVIEWED")),
        ReviewState {
            requested: false,
            verdict: Some(ReviewVerdict::Commented)
        }
    );
    assert_eq!(
        review_of(Some("UNAPPROVED")),
        ReviewState {
            requested: false,
            verdict: Some(ReviewVerdict::Dismissed)
        }
    );
    assert_eq!(
        review_of(Some("OTHER")),
        ReviewState {
            requested: false,
            verdict: None
        }
    );
}

#[test]
fn decides_the_aggregate_review_outcome() {
    assert_eq!(
        review_decision(true, &[Some("REQUESTED_CHANGES")], Some("NOT_APPROVED")),
        ReviewDecision::ChangesRequested
    );
    assert_eq!(review_decision(true, &[], None), ReviewDecision::Approved);
    assert_eq!(
        review_decision(false, &[Some("UNREVIEWED")], Some("NOT_APPROVED")),
        ReviewDecision::ReviewRequired
    );
    assert_eq!(review_decision(false, &[], None), ReviewDecision::None);
}

#[test]
fn maps_pipeline_status() {
    assert_eq!(rollup(None), ChecksRollup::None);
    assert_eq!(rollup(Some("SUCCESS")), ChecksRollup::Success);
    assert_eq!(rollup(Some("SKIPPED")), ChecksRollup::Success);
    assert_eq!(rollup(Some("FAILED")), ChecksRollup::Failure);
    assert_eq!(rollup(Some("CANCELED")), ChecksRollup::Failure);
    assert_eq!(rollup(Some("RUNNING")), ChecksRollup::Pending);
    assert_eq!(rollup(Some("OTHER")), ChecksRollup::Pending);
}

#[test]
fn maps_closing_issues_and_truncation() {
    let body = json!([
        {"iid": 7, "title": "Issue", "state": "opened", "web_url": "https://gitlab.com/group/sub/app/-/issues/7"},
        {"iid": 8, "title": "Work item", "state": "closed", "web_url": "https://gitlab.com/group/app/-/work_items/8"},
        {"iid": 9, "title": "Other host", "state": "opened", "web_url": "https://example.test/group/app/-/issues/9"},
        {"iid": 10, "title": "Invalid", "state": "opened", "web_url": "not a url"}
    ]);
    let (issues, truncated) = closing_issues_of(&body, 10).expect("issues");
    assert_eq!(issues.len(), 3);
    assert!(!truncated);
    assert_eq!(issues[0].number, 7);
    assert_eq!(issues[0].repository.owner, "group/sub");
    assert_eq!(issues[0].state, ClosingIssueState::Open);
    assert_eq!(issues[1].number, 8);
    assert_eq!(issues[1].state, ClosingIssueState::Closed);
    assert_eq!(issues[1].repository.owner, "group");
    assert_eq!(issues[2].repository.host, "example.test");

    let (issues, truncated) = closing_issues_of(&body, 1).expect("issues");
    assert_eq!(issues.len(), 1);
    assert!(truncated);
    assert_eq!(closing_issues_of(&json!({"not": "a list"}), 10), None);
    assert_eq!(closing_issues_of(&json!([{"iid": 1}]), 10), None);
}

#[test]
fn maps_jobs_to_checks() {
    use dsh_forge::{CheckRerun, CheckState};
    use dsh_forge_gitlab::{JobNode, check_of, job_state, pipeline_id};

    let job = JobNode {
        name: "test".to_owned(),
        status: "FAILED".to_owned(),
        allow_failure: false,
        web_path: Some("/job/1".to_owned()),
        stage_name: Some("test".to_owned()),
        started_at: Some("start".to_owned()),
        finished_at: Some("end".to_owned()),
    };
    let check = check_of("gitlab.com", &job, Some(9));
    assert_eq!(check.name, "test");
    assert_eq!(check.state, CheckState::Failure);
    assert_eq!(check.url.as_deref(), Some("https://gitlab.com/job/1"));
    assert_eq!(check.workflow.as_deref(), Some("test"));
    assert_eq!(check.started_at.as_deref(), Some("start"));
    assert_eq!(check.completed_at.as_deref(), Some("end"));
    assert_eq!(check.rerun, Some(CheckRerun { database_id: 9 }));

    let allowed = JobNode {
        allow_failure: true,
        ..job.clone()
    };
    assert_eq!(job_state(&allowed), CheckState::Neutral);
    for (status, expected) in [
        ("SUCCESS", CheckState::Success),
        ("CANCELED", CheckState::Cancelled),
        ("CANCELING", CheckState::Cancelled),
        ("SKIPPED", CheckState::Skipped),
        ("RUNNING", CheckState::Pending),
        ("OTHER", CheckState::Pending),
    ] {
        let job = JobNode {
            status: status.to_owned(),
            allow_failure: false,
            ..job.clone()
        };
        assert_eq!(job_state(&job), expected, "{status}");
    }
    let manual = JobNode {
        status: "MANUAL".to_owned(),
        allow_failure: false,
        ..job.clone()
    };
    assert_eq!(job_state(&manual), CheckState::Pending);
    let manual_allowed = JobNode {
        status: "MANUAL".to_owned(),
        allow_failure: true,
        ..job
    };
    assert_eq!(job_state(&manual_allowed), CheckState::Skipped);

    assert_eq!(pipeline_id("gid://gitlab/Ci::Pipeline/123"), Some(123));
    assert_eq!(pipeline_id("gid://gitlab/Ci::Pipeline/0"), None);
    assert_eq!(pipeline_id("gid://gitlab/Ci::Pipeline/"), None);
    assert_eq!(pipeline_id("gid://gitlab/Ci::Pipeline/0123"), None);
    assert_eq!(
        pipeline_id("gid://gitlab/Ci::Pipeline/1234567890123456789"),
        None
    );
    assert_eq!(pipeline_id("gid://gitlab/Ci::Pipeline/abc"), None);
}

#[test]
fn builds_status_queries_and_reads_the_viewer() {
    use dsh_forge_gitlab::{needs_merge_check, status_query, status_viewer};
    use serde_json::json;
    let query = status_query(2);
    assert!(query.contains("$jobs: Int!, $p0: ID!, $i0: String!, $p1: ID!, $i1: String!"));
    assert!(query.contains("m0: project(fullPath: $p0)"));
    assert!(query.contains("m1: project(fullPath: $p1)"));
    assert!(query.contains("fragment MergeRequestStatus"));
    assert_eq!(
        status_viewer(&json!({"currentUser": {"username": "me"}})).as_deref(),
        Some("me")
    );
    assert_eq!(status_viewer(&json!({})), None);
    assert_eq!(
        needs_merge_check(&json!({"mergeStatusEnum": "UNCHECKED"})),
        Some(true)
    );
    assert_eq!(
        needs_merge_check(&json!({"mergeStatusEnum": "CANNOT_BE_MERGED_RECHECK"})),
        Some(true)
    );
    assert_eq!(
        needs_merge_check(&json!({"mergeStatusEnum": "MERGEABLE"})),
        Some(false)
    );
    assert_eq!(
        needs_merge_check(&json!({"mergeStatusEnum": null})),
        Some(false)
    );
    assert_eq!(needs_merge_check(&json!({})), None);
}

#[test]
fn maps_a_merge_request_snapshot() {
    use dsh_forge::{ChangeRequestRef, Forge, MergeMethod, RepositoryRef, ReviewVerdict};
    use dsh_forge_gitlab::{JobNode, StatusParts, snapshot_of};
    use serde_json::json;

    let reference = ChangeRequestRef {
        repository: RepositoryRef {
            forge: Forge::GitLab,
            host: "gitlab.com".to_owned(),
            owner: "group/sub".to_owned(),
            name: "app".to_owned(),
        },
        number: 4,
    };
    let node = json!({
        "iid": "4", "title": "Title", "webUrl": "https://gitlab.com/group/sub/app/-/merge_requests/4",
        "state": "opened", "draft": false, "updatedAt": "2026-01-01T00:00:00Z",
        "closedAt": null, "mergedAt": null,
        "author": {"username": "bob"},
        "sourceBranch": "feature", "targetBranch": "main",
        "diffRefs": {"baseSha": "base", "headSha": "0123456789abcdef0123456789abcdef01234567"},
        "diffStatsSummary": {"additions": 3, "deletions": 1},
        "detailedMergeStatus": "MERGEABLE", "mergeStatusEnum": "MERGEABLE",
        "conflicts": false, "divergedFromTargetBranch": true, "rebaseInProgress": false,
        "autoMergeEnabled": true, "availableAutoMergeStrategies": ["merge_when_checks_pass"],
        "mergeUser": {"username": "bob"}, "squash": false, "squashOnMerge": false, "squashReadOnly": false,
        "approved": true, "resolvableDiscussionsCount": 3, "resolvedDiscussionsCount": 1,
        "userPermissions": {"canMerge": true, "pushToSourceBranch": true, "updateMergeRequest": true},
        "approvedBy": {"pageInfo": {"hasNextPage": false}, "nodes": [
            {"username": "carol", "avatarUrl": null, "bot": false}
        ]},
        "reviewers": {"pageInfo": {"hasNextPage": false}, "nodes": [
            {"username": "alice", "avatarUrl": "/a.png", "bot": false, "mergeRequestInteraction": {"reviewState": "REQUESTED_CHANGES"}}
        ]},
        "headPipeline": {"id": "gid://gitlab/Ci::Pipeline/9", "status": "SUCCESS",
            "userPermissions": {"updatePipeline": true}, "jobs": null}
    });
    let snapshot = snapshot_of(StatusParts {
        reference: &reference,
        fast_forward_only: false,
        viewer: Some("bob"),
        node: &node,
        jobs: vec![JobNode {
            name: "test".to_owned(),
            status: "SUCCESS".to_owned(),
            allow_failure: false,
            web_path: Some("/job/1".to_owned()),
            stage_name: Some("test".to_owned()),
            started_at: None,
            finished_at: None,
        }],
        jobs_truncated: false,
        closing_issues: Vec::new(),
        closing_issues_truncated: false,
    })
    .expect("snapshot");
    assert_eq!(
        snapshot.head_sha,
        "0123456789abcdef0123456789abcdef01234567"
    );
    assert_eq!(snapshot.base_sha.as_deref(), Some("base"));
    assert_eq!(snapshot.mergeability, dsh_forge::Mergeability::Mergeable);
    assert_eq!(
        snapshot.review_decision,
        dsh_forge::ReviewDecision::ChangesRequested
    );
    assert_eq!(
        snapshot.merge_methods,
        vec![MergeMethod::Merge, MergeMethod::Squash]
    );
    assert_eq!(
        snapshot.branch_updates,
        vec![dsh_forge::BranchUpdateMethod::Rebase]
    );
    assert!(snapshot.merge_ready);
    assert!(snapshot.can_request_reviews);
    assert!(snapshot.can_rerun_checks);
    let auto = snapshot.auto_merge.expect("auto merge");
    assert_eq!(auto.method, MergeMethod::Merge);
    assert_eq!(auto.enabled_by.as_deref(), Some("bob"));
    assert_eq!(snapshot.reviewers.len(), 2);
    assert_eq!(snapshot.reviewers[0].login, "alice");
    assert_eq!(
        snapshot.reviewers[0].verdict,
        Some(ReviewVerdict::ChangesRequested)
    );
    assert_eq!(snapshot.reviewers[1].login, "carol");
    assert_eq!(snapshot.reviewers[1].verdict, Some(ReviewVerdict::Approved));
    assert_eq!(snapshot.unresolved_threads, 2);
    assert_eq!(snapshot.checks.len(), 1);
    assert_eq!(snapshot.checks_rollup, dsh_forge::ChecksRollup::Success);

    let without_diff = json!({"state": "opened"});
    assert_eq!(
        snapshot_of(StatusParts {
            reference: &reference,
            fast_forward_only: false,
            viewer: None,
            node: &without_diff,
            jobs: Vec::new(),
            jobs_truncated: false,
            closing_issues: Vec::new(),
            closing_issues_truncated: false,
        })
        .expect_err("no diff")
        .message,
        "merge request 4 has no diff yet"
    );
}
