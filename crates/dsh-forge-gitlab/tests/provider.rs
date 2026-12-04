//! The GitLab provider over a fake CLI runner.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use dsh_forge::{
    ChangeRequestRef, DiffSide, Forge, ForgeLineComment, ForgeProvider, ForgeReviewWrite,
    ForgeReviewWriteKind, ReadinessState, RepositoryRef,
};
use dsh_forge_gitlab::{GitLabConfig, GitLabProvider, GlabError, GlabOutput, GlabRunner};
use serde_json::json;
use tokio_util::sync::CancellationToken;

struct Fake {
    outputs: Mutex<VecDeque<Result<GlabOutput, GlabError>>>,
    calls: Mutex<Vec<Vec<String>>>,
}

impl Fake {
    fn new(outputs: Vec<Result<GlabOutput, GlabError>>) -> Arc<Self> {
        Arc::new(Self {
            outputs: Mutex::new(outputs.into()),
            calls: Mutex::new(Vec::new()),
        })
    }

    fn calls(&self) -> Vec<Vec<String>> {
        self.calls.lock().expect("calls").clone()
    }
}

#[async_trait]
impl GlabRunner for Fake {
    async fn run(
        &self,
        args: &[String],
        _input: Option<Vec<u8>>,
        _cancellation: &CancellationToken,
    ) -> Result<GlabOutput, GlabError> {
        self.calls.lock().expect("calls").push(args.to_vec());
        self.outputs
            .lock()
            .expect("outputs")
            .pop_front()
            .expect("output")
    }
}

fn output(value: serde_json::Value) -> GlabOutput {
    GlabOutput {
        exit_code: 0,
        stdout: value.to_string(),
        stderr: String::new(),
    }
}

fn build(fake: Arc<Fake>) -> GitLabProvider {
    GitLabProvider::new(fake, GitLabConfig::default()).expect("provider")
}

fn reference() -> ChangeRequestRef {
    ChangeRequestRef {
        repository: RepositoryRef {
            forge: Forge::GitLab,
            host: "gitlab.com".to_owned(),
            owner: "group/sub".to_owned(),
            name: "app".to_owned(),
        },
        number: 4,
    }
}

fn node() -> serde_json::Value {
    json!({
        "iid": "4", "title": "Title", "webUrl": "https://gitlab.com/group/sub/app/-/merge_requests/4",
        "state": "opened", "draft": false, "updatedAt": "2026-01-01T00:00:00Z",
        "closedAt": null, "mergedAt": null,
        "author": {"username": "bob"},
        "sourceBranch": "feature", "targetBranch": "main",
        "diffRefs": {"baseSha": "base", "headSha": "0123456789abcdef0123456789abcdef01234567"},
        "diffStatsSummary": {"additions": 3, "deletions": 1},
        "detailedMergeStatus": "MERGEABLE", "mergeStatusEnum": "MERGEABLE",
        "conflicts": false, "divergedFromTargetBranch": false, "rebaseInProgress": false,
        "autoMergeEnabled": false, "availableAutoMergeStrategies": [],
        "mergeUser": null, "squash": false, "squashOnMerge": false, "squashReadOnly": false,
        "approved": false, "resolvableDiscussionsCount": 0, "resolvedDiscussionsCount": 0,
        "userPermissions": {"canMerge": true, "pushToSourceBranch": true, "updateMergeRequest": true},
        "approvedBy": {"pageInfo": {"hasNextPage": false}, "nodes": []},
        "reviewers": {"pageInfo": {"hasNextPage": false}, "nodes": []},
        "headPipeline": {"id": "gid://gitlab/Ci::Pipeline/9", "status": "SUCCESS",
            "userPermissions": {"updatePipeline": true},
            "jobs": {"pageInfo": {"hasNextPage": false, "endCursor": null}, "nodes": []}}
    })
}

#[tokio::test]
async fn reports_readiness_from_the_user_endpoint() {
    let fake = Fake::new(vec![Ok(output(json!({"id": 1})))]);
    let provider = build(Arc::clone(&fake));
    assert_eq!(
        provider
            .readiness("gitlab.com", &CancellationToken::new())
            .await
            .expect("ready")
            .state,
        ReadinessState::Ready
    );
    assert_eq!(fake.calls()[0][0], "api");

    let fake = Fake::new(vec![Ok(GlabOutput {
        exit_code: 1,
        stdout: String::new(),
        stderr: "glab: Unauthenticated (HTTP 401)".to_owned(),
    })]);
    let provider = build(fake);
    let readiness = provider
        .readiness("gitlab.com", &CancellationToken::new())
        .await
        .expect("unauthorized");
    assert_eq!(readiness.state, ReadinessState::Unauthenticated);
    assert_eq!(
        readiness.sign_in.as_ref().expect("sign in").command,
        "glab auth login --hostname gitlab.com"
    );
}

#[test]
fn serves_urls_for_configured_hosts() {
    let provider = std::sync::Arc::new(build(Fake::new(Vec::new())));
    assert_eq!(provider.forge(), Forge::GitLab);
    assert_eq!(provider.label(), "GitLab");
    let repository = provider
        .repository_from_remote("git@gitlab.com:group/sub/app.git")
        .expect("repository");
    assert_eq!(repository.owner, "group/sub");
    assert!(
        provider
            .repository_from_remote("git@example.test:group/app.git")
            .is_none()
    );
    assert_eq!(
        provider.change_request_url(&reference()),
        "https://gitlab.com/group/sub/app/-/merge_requests/4"
    );
    assert_eq!(
        provider.file_url(&reference(), "abc", "a b.md"),
        "https://gitlab.com/group/sub/app/-/blob/abc/a%20b.md"
    );
}

#[tokio::test]
async fn fetches_snapshots_with_closing_issues() {
    let body = json!({"data": {
        "currentUser": {"username": "me"},
        "m0": {"mergeRequestsFfOnlyEnabled": false, "mergeRequest": node()}
    }});
    let fake = Fake::new(vec![Ok(output(body)), Ok(output(json!([])))]);
    let provider = build(fake);
    let results = provider
        .fetch(&[reference()], &CancellationToken::new())
        .await
        .expect("fetch");
    let snapshot = results
        .get(&dsh_forge::change_request_key(&reference()))
        .expect("snapshot")
        .as_ref()
        .expect("ok");
    assert_eq!(snapshot.title, "Title");
    assert_eq!(snapshot.reference.number, 4);
    assert_eq!(snapshot.checks_rollup, dsh_forge::ChecksRollup::Success);
}

#[tokio::test]
async fn looks_up_open_merge_requests_for_a_branch() {
    let settings = json!({"default_branch": "main"});
    let listing = json!([
        {"iid": 4, "source_project_id": 1, "target_project_id": 1},
        {"iid": 5, "source_project_id": 2, "target_project_id": 1}
    ]);
    let fake = Fake::new(vec![
        Ok(output(settings.clone())),
        Ok(output(listing.clone())),
        Ok(output(settings)),
        Ok(output(listing)),
    ]);
    let provider = build(fake);
    let repository = reference().repository;
    assert_eq!(
        provider
            .find_by_head(&repository, "feature", &CancellationToken::new())
            .await
            .expect("head"),
        vec![reference()]
    );
    assert!(
        provider
            .find_by_head(&repository, "main", &CancellationToken::new())
            .await
            .expect("default branch")
            .is_empty()
    );
}

fn job(name: &str) -> serde_json::Value {
    json!({
        "name": name, "status": "SUCCESS", "allowFailure": false,
        "stage": {"name": "test"}, "webPath": null, "startedAt": null, "finishedAt": null
    })
}

#[tokio::test]
async fn completes_the_job_list_for_a_check_read() {
    let mut node = node();
    node["headPipeline"]["jobs"] = json!({
        "pageInfo": {"hasNextPage": true, "endCursor": "c1"},
        "nodes": [job("first")]
    });
    let status = json!({"data": {
        "currentUser": {"username": "me"},
        "m0": {"mergeRequestsFfOnlyEnabled": false, "mergeRequest": node}
    }});
    let jobs = json!({"data": {"project": {"mergeRequest": {
        "diffRefs": {"headSha": "0123456789abcdef0123456789abcdef01234567"},
        "headPipeline": {"jobs": {
            "pageInfo": {"hasNextPage": false, "endCursor": null},
            "nodes": [job("second")]
        }}
    }}}});
    let fake = Fake::new(vec![
        Ok(output(status)),
        Ok(output(jobs)),
        Ok(output(json!([]))),
    ]);
    let provider = build(fake);
    let snapshot = provider
        .fetch_checks(&reference(), &CancellationToken::new())
        .await
        .expect("checks");
    assert_eq!(snapshot.checks.len(), 2);
    assert!(!snapshot.checks_truncated);
    assert_eq!(snapshot.checks[0].name, "first");
    assert_eq!(snapshot.checks[1].name, "second");
}

#[tokio::test]
async fn refuses_a_job_page_read_at_another_head() {
    let mut node = node();
    node["headPipeline"]["jobs"] = json!({
        "pageInfo": {"hasNextPage": true, "endCursor": "c1"},
        "nodes": []
    });
    let status = json!({"data": {
        "currentUser": {"username": "me"},
        "m0": {"mergeRequestsFfOnlyEnabled": false, "mergeRequest": node}
    }});
    let jobs = json!({"data": {"project": {"mergeRequest": {
        "diffRefs": {"headSha": "89abcdef0123456789abcdef0123456789abcdef"},
        "headPipeline": {"jobs": {"pageInfo": {"hasNextPage": false}, "nodes": []}}
    }}}});
    let fake = Fake::new(vec![Ok(output(status)), Ok(output(jobs))]);
    let provider = build(fake);
    assert_eq!(
        provider
            .fetch_checks(&reference(), &CancellationToken::new())
            .await
            .expect_err("moved")
            .message,
        "the merge request head moved while its checks were read"
    );
}

#[tokio::test]
async fn positions_a_pending_comment_with_the_version_files() {
    let version = json!([{
        "id": 12, "head_commit_sha": "0123456789abcdef0123456789abcdef01234567",
        "base_commit_sha": "base", "start_commit_sha": "start", "real_size": null
    }]);
    let diffs = json!({
        "base_commit_sha": "base", "head_commit_sha": "0123456789abcdef0123456789abcdef01234567",
        "diffs": [{
            "old_path": "src/a.rs", "new_path": "src/a.rs",
            "diff": "@@ -1,3 +1,3 @@\n a\n-b\n+B\n c\n"
        }]
    });
    let fake = Fake::new(vec![
        Ok(output(version)),
        Ok(output(diffs)),
        Ok(output(json!({"id": 5}))),
    ]);
    let provider = build(fake.clone());
    let result = provider
        .write_review(
            &reference(),
            &ForgeReviewWrite {
                head_sha: "0123456789abcdef0123456789abcdef01234567".to_owned(),
                kind: ForgeReviewWriteKind::AddPending {
                    comment: ForgeLineComment {
                        path: "src/a.rs".to_owned(),
                        side: DiffSide::Right,
                        start_line: 2,
                        end_line: 2,
                        body: "Nit".to_owned(),
                    },
                },
            },
            &CancellationToken::new(),
        )
        .await
        .expect("write");
    assert!(result.ok);
    assert_eq!(fake.calls().len(), 3);
    assert!(
        fake.calls()[2]
            .iter()
            .any(|arg| arg.contains("/draft_notes"))
    );
}

#[tokio::test]
async fn adds_a_comment_and_reports_an_unknown_answer() {
    let fake = Fake::new(vec![Ok(output(json!({"id": 5})))]);
    let provider = build(fake);
    assert_eq!(
        provider
            .add_comment(&reference(), "Thanks", &CancellationToken::new())
            .await
            .expect("comment"),
        None
    );

    let fake = Fake::new(vec![Ok(output(json!({})))]);
    let provider = build(fake);
    assert_eq!(
        provider
            .add_comment(&reference(), "Thanks", &CancellationToken::new())
            .await
            .expect("comment")
            .expect("failure")
            .code,
        dsh_forge::ActionFailureCode::Unknown
    );
}

#[tokio::test]
async fn halves_a_status_query_that_is_too_large() {
    let config = GitLabConfig {
        status_batch_size: 2,
        ..GitLabConfig::default()
    };
    let first = json!({"data": {
        "currentUser": {"username": "me"},
        "m0": {"mergeRequestsFfOnlyEnabled": false, "mergeRequest": node()}
    }});
    let second = first.clone();
    let fake = Fake::new(vec![
        Ok(GlabOutput {
            exit_code: 1,
            stdout: String::new(),
            stderr: "glab: Too large (HTTP 413)".to_owned(),
        }),
        Ok(output(first)),
        Ok(output(json!([]))),
        Ok(output(second)),
        Ok(output(json!([]))),
    ]);
    let provider = GitLabProvider::new(fake.clone(), config).expect("provider");
    let mut other = reference();
    other.number = 5;
    let results = provider
        .fetch(&[reference(), other.clone()], &CancellationToken::new())
        .await
        .expect("fetch");
    assert_eq!(results.len(), 2);
    assert!(
        results[&dsh_forge::change_request_key(&reference())].is_ok(),
        "{:?}",
        results
    );
    assert!(results[&dsh_forge::change_request_key(&other)].is_ok());
    assert_eq!(fake.calls().len(), 5);
}

#[test]
fn registers_with_a_forge_service() {
    let service = std::sync::Arc::new(
        dsh_forge::ForgeService::new(dsh_forge::ForgeConfig::default()).expect("service"),
    );
    let provider = std::sync::Arc::new(build(Fake::new(Vec::new())));
    let registration = provider.register(&service).expect("register");
    let description = service.describe(Forge::GitLab).expect("described");
    assert_eq!(description.label, "GitLab");
    registration.dispose();
    assert!(service.describe(Forge::GitLab).is_none());
}
