#![recursion_limit = "256"]

//! Batched status queries and brief-response mapping.

use dsh_forge::{
    BranchUpdateMethod, ChangeRequestBrief, ChangeRequestRef, ChangeRequestState, ChecksRollup,
    Forge, MergeMethod, Mergeability, RepositoryRef,
};
use dsh_forge_github::{
    SnapshotQuery, brief_query, map_brief_response, mergeability, snapshot_query,
};
use serde_json::json;

fn reference(owner: &str, name: &str, number: u64) -> ChangeRequestRef {
    ChangeRequestRef {
        repository: RepositoryRef {
            forge: Forge::GitHub,
            host: "github.com".to_owned(),
            owner: owner.to_owned(),
            name: name.to_owned(),
        },
        number,
    }
}

fn node() -> serde_json::Value {
    json!({
        "url": "https://github.com/octo/demo/pull/7",
        "title": "Title",
        "state": "OPEN",
        "isDraft": false,
        "mergeable": "MERGEABLE",
        "reviewDecision": "APPROVED",
        "commits": {"nodes": [{"commit": {"statusCheckRollup": {"state": "SUCCESS"}}}]}
    })
}

#[test]
fn groups_references_by_repository_and_deduplicates_numbers() {
    let refs = vec![
        reference("octo", "demo", 7),
        reference("OCTO", "Demo", 7),
        reference("octo", "demo", 8),
        reference("other", "repo", 1),
    ];
    let query = brief_query(&refs).expect("query");
    assert_eq!(query.targets.len(), 3);
    assert!(
        query
            .document
            .contains("r0: repository(owner: \"octo\", name: \"demo\")")
    );
    assert!(query.document.contains("p0: pullRequest(number: 7)"));
    assert!(query.document.contains("p1: pullRequest(number: 8)"));
    assert!(
        query
            .document
            .contains("r1: repository(owner: \"other\", name: \"repo\")")
    );
    assert!(
        query
            .document
            .contains("fragment ChangeRequestFields on PullRequest")
    );
    assert!(brief_query(&[reference("o o", "demo", 1)]).is_err());
}

#[test]
fn snapshots_select_repository_settings_and_the_thread_bound() {
    let query: SnapshotQuery =
        snapshot_query(&[reference("octo", "demo", 7)], 5).expect("snapshot");
    assert_eq!(query.max_review_threads, 5);
    assert!(query.query.document.contains("reviewThreads(first: 5)"));
    assert!(query.query.document.contains("squashMergeAllowed"));
    assert!(query.query.document.contains("statusCheckRollup"));
    let bounded = snapshot_query(&[reference("octo", "demo", 7)], 500).expect("snapshot");
    assert!(bounded.query.document.contains("reviewThreads(first: 100)"));
}

#[test]
fn maps_briefs_and_partial_errors_per_target() {
    let refs = vec![reference("octo", "demo", 7), reference("octo", "demo", 8)];
    let query = brief_query(&refs).expect("query");
    let body = json!({"data": {"r0": {"p0": node(), "p1": null}}});
    let results = map_brief_response(&body, &query);
    assert_eq!(results.len(), 2);
    let key = dsh_forge::change_request_key(&refs[0]);
    assert_eq!(
        results[&key],
        Ok(ChangeRequestBrief {
            state: ChangeRequestState::Open,
            mergeability: Mergeability::Mergeable,
            checks_rollup: ChecksRollup::Success,
        })
    );
    let missing = dsh_forge::change_request_key(&refs[1]);
    assert!(results[&missing].as_ref().expect_err("missing").code == "not-found");

    let body = json!({
        "errors": [{"type": "RATE_LIMITED", "path": ["r0", "p0"], "message": "slow"}],
        "data": {"r0": {"p0": null}}
    });
    let results = map_brief_response(&body, &query);
    assert_eq!(
        results[&dsh_forge::change_request_key(&refs[0])]
            .as_ref()
            .expect_err("rate limited")
            .code,
        "rate-limited"
    );
    assert_eq!(
        results[&dsh_forge::change_request_key(&refs[0])]
            .as_ref()
            .expect_err("message")
            .message,
        "slow"
    );
}

#[test]
fn refuses_a_malformed_brief_response() {
    let refs = vec![reference("octo", "demo", 7)];
    let query = brief_query(&refs).expect("query");
    let results = map_brief_response(&json!({"unexpected": true}), &query);
    assert_eq!(
        results[&dsh_forge::change_request_key(&refs[0])]
            .as_ref()
            .expect_err("malformed")
            .message,
        "unexpected GitHub response"
    );
    let body = json!({"data": {"r0": {"p0": {"url": 7}}}});
    let results = map_brief_response(&body, &query);
    assert_eq!(
        results[&dsh_forge::change_request_key(&refs[0])]
            .as_ref()
            .expect_err("bad fields")
            .message,
        "unexpected pull request fields"
    );
}

#[test]
fn maps_mergeability_values() {
    assert_eq!(mergeability("MERGEABLE"), Mergeability::Mergeable);
    assert_eq!(mergeability("CONFLICTING"), Mergeability::Conflicting);
    assert_eq!(mergeability("UNKNOWN"), Mergeability::Unknown);
    assert_eq!(mergeability("other"), Mergeability::Unknown);
}

fn snapshot_node() -> serde_json::Value {
    json!({
        "id": "PR", "url": "https://github.com/octo/demo/pull/7", "title": "Title",
        "state": "OPEN", "isDraft": false, "updatedAt": "2026-01-01T00:00:00Z", "closedAt": null,
        "author": {"login": "owner"},
        "headRefName": "feature", "headRefOid": "0123456789abcdef0123456789abcdef01234567",
        "baseRefName": "main", "baseRefOid": "89abcdef0123456789abcdef0123456789abcdef",
        "additions": 3, "deletions": 1, "mergeable": "MERGEABLE", "mergeStateStatus": "CLEAN",
        "reviewDecision": "APPROVED", "viewerCanUpdateBranch": true, "canBeRebased": true,
        "viewerCanEnableAutoMerge": true, "viewerCanDisableAutoMerge": false, "isMergeQueueEnabled": false,
        "autoMergeRequest": {"mergeMethod": "SQUASH", "enabledBy": {"login": "owner"}},
        "reviewThreads": {"pageInfo": {"hasNextPage": true, "endCursor": "t"}, "nodes": [{"isResolved": false}, {"isResolved": true}]},
        "reviewRequests": {"totalCount": 2, "nodes": [
            {"asCodeOwner": false, "requestedReviewer": {"__typename": "User", "login": "alice", "avatarUrl": null}}
        ]},
        "latestReviews": {"totalCount": 1, "nodes": [
            {"state": "APPROVED", "commit": {"oid": "0123456789abcdef0123456789abcdef01234567"}, "author": {"__typename": "User", "login": "bob", "avatarUrl": null}}
        ]},
        "latestOpinionatedReviews": {"totalCount": 0, "nodes": []},
        "closingIssuesReferences": {"totalCount": 2, "nodes": [
            {"number": 9, "title": "Issue", "state": "OPEN", "url": "https://github.com/octo/demo/issues/9",
             "repository": {"name": "demo", "owner": {"login": "octo"}}}
        ]},
        "commits": {"nodes": [{"commit": {"statusCheckRollup": {"id": "R", "state": "FAILURE", "contexts": {
            "pageInfo": {"hasNextPage": false, "endCursor": null},
            "nodes": [{
                "__typename": "CheckRun", "id": "CR", "databaseId": 1, "name": "build",
                "status": "COMPLETED", "conclusion": "SUCCESS", "detailsUrl": null,
                "startedAt": null, "completedAt": null,
                "checkSuite": {"app": {"id": "A"}, "workflowRun": null}
            }]
        }}}}]}
    })
}

#[test]
fn maps_a_full_snapshot() {
    let refs = vec![reference("octo", "demo", 7)];
    let query = snapshot_query(&refs, 5).expect("snapshot");
    let body = json!({"data": {"r0": {
        "squashMergeAllowed": true, "mergeCommitAllowed": true, "rebaseMergeAllowed": true,
        "viewerPermission": "WRITE", "viewerDefaultMergeMethod": "REBASE",
        "p0": snapshot_node()
    }}});
    let results = min_snapshot(&body, &query);
    let snapshot = results.expect("snapshot");
    assert_eq!(
        snapshot.head_sha,
        "0123456789abcdef0123456789abcdef01234567"
    );
    assert_eq!(
        snapshot.merge_methods,
        vec![MergeMethod::Rebase, MergeMethod::Squash, MergeMethod::Merge]
    );
    assert!(snapshot.merge_ready);
    assert!(snapshot.can_request_reviews);
    assert!(snapshot.can_rerun_checks);
    assert_eq!(
        snapshot.branch_updates,
        vec![BranchUpdateMethod::Merge, BranchUpdateMethod::Rebase]
    );
    assert_eq!(
        snapshot.auto_merge.expect("auto merge").method,
        MergeMethod::Squash
    );
    assert_eq!(snapshot.unresolved_threads, 1);
    assert!(snapshot.threads_truncated);
    assert!(snapshot.reviewers_truncated);
    assert_eq!(snapshot.reviewers.len(), 2);
    assert_eq!(snapshot.reviewers[0].login, "alice");
    assert!(snapshot.reviewers[0].requested);
    assert_eq!(snapshot.reviewers[1].login, "bob");
    assert_eq!(
        snapshot.reviewers[1].verdict,
        Some(dsh_forge::ReviewVerdict::Approved)
    );
    assert_eq!(snapshot.checks.len(), 1);
    assert!(!snapshot.checks_truncated);
    assert_eq!(snapshot.checks_rollup, dsh_forge::ChecksRollup::Success);
    assert_eq!(snapshot.closing_issues.len(), 1);
    assert!(snapshot.closing_issues_truncated);
    assert_eq!(
        snapshot.closing_issues[0].state,
        dsh_forge::ClosingIssueState::Open
    );
}

fn min_snapshot(
    body: &serde_json::Value,
    query: &SnapshotQuery,
) -> Result<dsh_forge::ChangeRequestSnapshot, dsh_forge::ForgeFailure> {
    let results = dsh_forge_github::map_snapshot_response(body, query);
    results.into_values().next().expect("target")
}

struct FakePages {
    page: Result<dsh_forge_github::CheckPage, dsh_forge::ForgeFailure>,
    calls: std::sync::Mutex<Vec<String>>,
}

#[async_trait::async_trait]
impl dsh_forge_github::CheckPages for FakePages {
    async fn checks(
        &self,
        id: &str,
        cursor: &str,
        _cancellation: &tokio_util::sync::CancellationToken,
    ) -> Result<dsh_forge_github::CheckPage, dsh_forge::ForgeFailure> {
        self.calls
            .lock()
            .expect("calls")
            .push(format!("{id}:{cursor}"));
        self.page.clone()
    }
}

#[tokio::test]
async fn reads_later_check_pages() {
    let refs = vec![reference("octo", "demo", 7)];
    let query = snapshot_query(&refs, 5).expect("snapshot");
    let mut node = snapshot_node();
    node["commits"]["nodes"][0]["commit"]["statusCheckRollup"]["contexts"]["pageInfo"] =
        json!({"hasNextPage": true, "endCursor": "c1"});
    node["commits"]["nodes"][0]["commit"]["statusCheckRollup"]["contexts"]["nodes"] = json!([]);
    let body = json!({"data": {"r0": {
        "squashMergeAllowed": true, "mergeCommitAllowed": true, "rebaseMergeAllowed": true,
        "viewerPermission": "WRITE", "viewerDefaultMergeMethod": "MERGE",
        "p0": node
    }}});
    let pages = FakePages {
        page: Ok(dsh_forge_github::CheckPage {
            checks: vec![dsh_forge::ChangeRequestCheck {
                name: "later".to_owned(),
                state: dsh_forge::CheckState::Failure,
                url: None,
                workflow: None,
                started_at: None,
                completed_at: None,
                rerun: None,
            }],
            truncated: false,
            end_cursor: None,
        }),
        calls: std::sync::Mutex::new(Vec::new()),
    };
    let results = dsh_forge_github::map_snapshot_response_with_checks(
        &body,
        &query,
        &pages,
        &tokio_util::sync::CancellationToken::new(),
    )
    .await;
    let snapshot = results
        .into_values()
        .next()
        .expect("target")
        .expect("snapshot");
    assert_eq!(snapshot.checks.len(), 1);
    assert!(!snapshot.checks_truncated);
    assert_eq!(snapshot.checks_rollup, dsh_forge::ChecksRollup::Failure);
    assert_eq!(*pages.calls.lock().expect("calls"), vec!["R:c1".to_owned()]);
}

#[tokio::test]
async fn a_failed_check_page_fails_its_target() {
    let refs = vec![reference("octo", "demo", 7)];
    let query = snapshot_query(&refs, 5).expect("snapshot");
    let mut node = snapshot_node();
    node["commits"]["nodes"][0]["commit"]["statusCheckRollup"]["contexts"]["pageInfo"] =
        json!({"hasNextPage": true, "endCursor": "c1"});
    let body = json!({"data": {"r0": {
        "squashMergeAllowed": true, "mergeCommitAllowed": true, "rebaseMergeAllowed": true,
        "viewerPermission": "WRITE", "viewerDefaultMergeMethod": "MERGE",
        "p0": node
    }}});
    let pages = FakePages {
        page: Err(dsh_forge::ForgeFailure {
            code: "unavailable".to_owned(),
            message: "page failed".to_owned(),
        }),
        calls: std::sync::Mutex::new(Vec::new()),
    };
    let results = dsh_forge_github::map_snapshot_response_with_checks(
        &body,
        &query,
        &pages,
        &tokio_util::sync::CancellationToken::new(),
    )
    .await;
    assert_eq!(
        results
            .into_values()
            .next()
            .expect("target")
            .expect_err("failed")
            .message,
        "page failed"
    );
}

struct FakeThreads {
    pages: std::sync::Mutex<std::collections::VecDeque<dsh_forge_github::ThreadCountPage>>,
    calls: std::sync::Mutex<Vec<(String, String, u64)>>,
}

#[async_trait::async_trait]
impl dsh_forge_github::ThreadPages for FakeThreads {
    async fn threads(
        &self,
        id: &str,
        cursor: &str,
        first: u64,
        _cancellation: &tokio_util::sync::CancellationToken,
    ) -> Result<dsh_forge_github::ThreadCountPage, dsh_forge::ForgeFailure> {
        self.calls
            .lock()
            .expect("calls")
            .push((id.to_owned(), cursor.to_owned(), first));
        Ok(self.pages.lock().expect("pages").pop_front().expect("page"))
    }
}

fn threads_body() -> (serde_json::Value, dsh_forge_github::SnapshotQuery) {
    let refs = vec![reference("octo", "demo", 7)];
    let query = snapshot_query(&refs, 100).expect("snapshot");
    let body = json!({"data": {"r0": {
        "squashMergeAllowed": true, "mergeCommitAllowed": true, "rebaseMergeAllowed": true,
        "viewerPermission": "WRITE", "viewerDefaultMergeMethod": "MERGE",
        "p0": snapshot_node()
    }}});
    (body, query)
}

#[tokio::test]
async fn reads_later_thread_pages() {
    let (body, query) = threads_body();
    let pages = FakeThreads {
        pages: std::sync::Mutex::new(
            vec![
                dsh_forge_github::ThreadCountPage {
                    nodes: 3,
                    unresolved: 2,
                    truncated: true,
                    end_cursor: Some("c2".to_owned()),
                },
                dsh_forge_github::ThreadCountPage {
                    nodes: 1,
                    unresolved: 0,
                    truncated: false,
                    end_cursor: None,
                },
            ]
            .into(),
        ),
        calls: std::sync::Mutex::new(Vec::new()),
    };
    let results = dsh_forge_github::map_snapshot_response_with_threads(
        &body,
        &query,
        &pages,
        &tokio_util::sync::CancellationToken::new(),
    )
    .await;
    let snapshot = results
        .into_values()
        .next()
        .expect("target")
        .expect("snapshot");
    assert_eq!(snapshot.unresolved_threads, 3);
    assert!(!snapshot.threads_truncated);
    let calls = pages.calls.lock().expect("calls").clone();
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[0].0, "PR");
    assert_eq!(calls[0].1, "t");
    assert_eq!(calls[1].1, "c2");
}

#[tokio::test]
async fn a_non_advancing_thread_cursor_fails_its_target() {
    let (body, query) = threads_body();
    let pages = FakeThreads {
        pages: std::sync::Mutex::new(
            vec![dsh_forge_github::ThreadCountPage {
                nodes: 1,
                unresolved: 0,
                truncated: true,
                end_cursor: Some("t".to_owned()),
            }]
            .into(),
        ),
        calls: std::sync::Mutex::new(Vec::new()),
    };
    let results = dsh_forge_github::map_snapshot_response_with_threads(
        &body,
        &query,
        &pages,
        &tokio_util::sync::CancellationToken::new(),
    )
    .await;
    assert_eq!(
        results
            .into_values()
            .next()
            .expect("target")
            .expect_err("failed")
            .message,
        "GitHub review thread pagination did not advance"
    );
}

#[tokio::test]
async fn continues_threads_and_checks_together() {
    let refs = vec![reference("octo", "demo", 7)];
    let query = snapshot_query(&refs, 100).expect("snapshot");
    let mut node = snapshot_node();
    node["reviewThreads"]["pageInfo"] = json!({"hasNextPage": true, "endCursor": "t"});
    node["commits"]["nodes"][0]["commit"]["statusCheckRollup"]["contexts"]["pageInfo"] =
        json!({"hasNextPage": true, "endCursor": "c1"});
    let body = json!({"data": {"r0": {
        "squashMergeAllowed": true, "mergeCommitAllowed": true, "rebaseMergeAllowed": true,
        "viewerPermission": "WRITE", "viewerDefaultMergeMethod": "MERGE",
        "p0": node
    }}});
    let threads = FakeThreads {
        pages: std::sync::Mutex::new(
            vec![dsh_forge_github::ThreadCountPage {
                nodes: 1,
                unresolved: 1,
                truncated: false,
                end_cursor: None,
            }]
            .into(),
        ),
        calls: std::sync::Mutex::new(Vec::new()),
    };
    let checks = FakePages {
        page: Ok(dsh_forge_github::CheckPage {
            checks: vec![dsh_forge::ChangeRequestCheck {
                name: "later".to_owned(),
                state: dsh_forge::CheckState::Failure,
                url: None,
                workflow: None,
                started_at: None,
                completed_at: None,
                rerun: None,
            }],
            truncated: false,
            end_cursor: None,
        }),
        calls: std::sync::Mutex::new(Vec::new()),
    };
    let results = dsh_forge_github::map_snapshot_response_with_pages(
        &body,
        &query,
        &threads,
        Some(&checks),
        &tokio_util::sync::CancellationToken::new(),
    )
    .await;
    let snapshot = results
        .into_values()
        .next()
        .expect("target")
        .expect("snapshot");
    assert_eq!(snapshot.unresolved_threads, 2);
    assert!(!snapshot.threads_truncated);
    assert_eq!(snapshot.checks.len(), 2);
    assert!(!snapshot.checks_truncated);
    assert_eq!(snapshot.checks_rollup, dsh_forge::ChecksRollup::Failure);
}
