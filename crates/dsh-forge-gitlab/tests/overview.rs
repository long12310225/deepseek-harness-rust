//! GitLab review requests, candidates, rebases, and automatic merge.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use dsh_forge::{
    ActionFailureCode, AutoMergeRequest, BranchUpdateMethod, BranchUpdateRequest, ChangeRequestRef,
    Forge, ForgeReviewersRequest, MergeMethod, RepositoryRef, ReviewerKind, ReviewerRef,
};
use dsh_forge_gitlab::{
    GitLabApi, GlabError, GlabOutput, GlabRunner, git_lab_reviewer_candidates,
    request_gitlab_reviews, set_gitlab_auto_merge, update_gitlab_branch,
};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

const HEAD: &str = "0123456789abcdef0123456789abcdef01234567";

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

fn json_output(value: Value) -> GlabOutput {
    GlabOutput {
        exit_code: 0,
        stdout: value.to_string(),
        stderr: String::new(),
    }
}

fn reviewer(kind: ReviewerKind, login: &str) -> ReviewerRef {
    ReviewerRef {
        kind,
        login: login.to_owned(),
    }
}

fn reviewers_body(allows_multiple: bool, reviewers: Value) -> GlabOutput {
    json_output(json!({"data": {"project": {"mergeRequest": {
        "allowsMultipleReviewers": allows_multiple,
        "reviewers": {"nodes": reviewers}
    }}}}))
}

#[tokio::test]
async fn requests_and_rereviews_users() {
    let fake = Fake::new(vec![
        Ok(reviewers_body(
            true,
            json!([{"id": "gid:1", "username": "alice"}]),
        )),
        Ok(json_output(
            json!({"data": {"mergeRequestSetReviewers": {"errors": []}}}),
        )),
        Ok(json_output(
            json!({"data": {"mergeRequestReviewerRereview": {"errors": []}}}),
        )),
    ]);
    let api = GitLabApi::new(fake.clone());
    let result = request_gitlab_reviews(
        &api,
        &reference(),
        &ForgeReviewersRequest {
            reviewers: vec![
                reviewer(ReviewerKind::User, "alice"),
                reviewer(ReviewerKind::User, "bob"),
            ],
        },
        &CancellationToken::new(),
    )
    .await
    .expect("request");
    assert_eq!(result, None);
    let calls = fake.calls();
    assert_eq!(calls.len(), 3);

    let fake = Fake::new(Vec::new());
    let api = GitLabApi::new(fake.clone());
    let result = request_gitlab_reviews(
        &api,
        &reference(),
        &ForgeReviewersRequest {
            reviewers: Vec::new(),
        },
        &CancellationToken::new(),
    )
    .await
    .expect("request");
    assert_eq!(result.expect("failure").message, "No reviewer was named");

    let team = request_gitlab_reviews(
        &api,
        &reference(),
        &ForgeReviewersRequest {
            reviewers: vec![reviewer(ReviewerKind::Team, "org/team")],
        },
        &CancellationToken::new(),
    )
    .await
    .expect("request");
    assert_eq!(
        team.expect("failure").message,
        "GitLab has no team reviewers"
    );
    assert!(fake.calls().is_empty());
}

#[tokio::test]
async fn refuses_two_reviewers_when_only_one_is_allowed() {
    let fake = Fake::new(vec![Ok(reviewers_body(
        false,
        json!([{"id": "gid:1", "username": "alice"}]),
    ))]);
    let api = GitLabApi::new(fake);
    let result = request_gitlab_reviews(
        &api,
        &reference(),
        &ForgeReviewersRequest {
            reviewers: vec![reviewer(ReviewerKind::User, "bob")],
        },
        &CancellationToken::new(),
    )
    .await
    .expect("request");
    assert_eq!(
        result.expect("failure").message,
        "This GitLab merge request takes one reviewer; change its reviewer on GitLab"
    );
}

#[tokio::test]
async fn lists_candidates_without_the_author() {
    let fake = Fake::new(vec![Ok(json_output(json!({"data": {"project": {
        "autocompleteUsers": [
            {"username": "bob", "name": "Bob", "avatarUrl": "/uploads/bob.png"},
            {"username": "alice", "name": "Author", "avatarUrl": null}
        ],
        "mergeRequest": {"author": {"username": "Alice"}}
    }}})))]);
    let api = GitLabApi::new(fake);
    let candidates =
        git_lab_reviewer_candidates(&api, &reference(), "bo", &CancellationToken::new())
            .await
            .expect("candidates");
    assert_eq!(candidates.len(), 1);
    assert_eq!(candidates[0].login, "bob");
    assert!(!candidates[0].suggested);
    assert_eq!(
        candidates[0].avatar_url.as_deref(),
        Some("https://gitlab.com/uploads/bob.png")
    );
}

#[tokio::test]
async fn updates_a_branch_only_by_rebase_at_the_confirmed_head() {
    let fake = Fake::new(vec![Ok(json_output(json!({"sha": HEAD})))]);
    let api = GitLabApi::new(fake.clone());
    let result = update_gitlab_branch(
        &api,
        &reference(),
        &BranchUpdateRequest {
            method: BranchUpdateMethod::Merge,
            head_sha: HEAD.to_owned(),
        },
        &CancellationToken::new(),
    )
    .await
    .expect("update");
    assert_eq!(
        result.expect("failure").message,
        "GitLab updates a merge request branch only by rebasing it"
    );
    assert!(fake.calls().is_empty());

    let fake = Fake::new(vec![
        Ok(json_output(
            json!({"sha": HEAD, "rebase_in_progress": false}),
        )),
        Ok(json_output(json!({}))),
    ]);
    let api = GitLabApi::new(fake.clone());
    let result = update_gitlab_branch(
        &api,
        &reference(),
        &BranchUpdateRequest {
            method: BranchUpdateMethod::Rebase,
            head_sha: HEAD.to_owned(),
        },
        &CancellationToken::new(),
    )
    .await
    .expect("update");
    assert_eq!(result, None);
    assert!(fake.calls()[1].contains(&"-X".to_owned()));

    let fake = Fake::new(vec![Ok(json_output(
        json!({"sha": "89abcdef0123456789abcdef0123456789abcdef"}),
    ))]);
    let api = GitLabApi::new(fake);
    let result = update_gitlab_branch(
        &api,
        &reference(),
        &BranchUpdateRequest {
            method: BranchUpdateMethod::Rebase,
            head_sha: HEAD.to_owned(),
        },
        &CancellationToken::new(),
    )
    .await
    .expect("update");
    assert_eq!(result.expect("failure").code, ActionFailureCode::Stale);
}

#[tokio::test]
async fn turns_automatic_merge_on_and_off() {
    let fake = Fake::new(vec![Ok(GlabOutput {
        exit_code: 1,
        stdout: String::new(),
        stderr: "gh: Conflict (HTTP 409)".to_owned(),
    })]);
    let api = GitLabApi::new(fake);
    let result = set_gitlab_auto_merge(
        &api,
        &reference(),
        &AutoMergeRequest {
            enabled: false,
            method: None,
            head_sha: None,
        },
        &CancellationToken::new(),
    )
    .await
    .expect("auto merge");
    assert_eq!(result.expect("failure").code, ActionFailureCode::Failed);

    let fake = Fake::new(vec![Ok(json_output(
        json!({"data": {"mergeRequestAccept": {
            "errors": ["merge-head is not at the anticipated SHA"]
        }}}),
    ))]);
    let api = GitLabApi::new(fake);
    let result = set_gitlab_auto_merge(
        &api,
        &reference(),
        &AutoMergeRequest {
            enabled: true,
            method: Some(MergeMethod::Squash),
            head_sha: Some(HEAD.to_owned()),
        },
        &CancellationToken::new(),
    )
    .await
    .expect("auto merge");
    assert_eq!(result.expect("failure").code, ActionFailureCode::Stale);

    let fake = Fake::new(vec![Ok(json_output(
        json!({"data": {"mergeRequestAccept": {
            "errors": []
        }}}),
    ))]);
    let api = GitLabApi::new(fake);
    let result = set_gitlab_auto_merge(
        &api,
        &reference(),
        &AutoMergeRequest {
            enabled: true,
            method: Some(MergeMethod::Merge),
            head_sha: Some(HEAD.to_owned()),
        },
        &CancellationToken::new(),
    )
    .await
    .expect("auto merge");
    assert_eq!(result, None);
}

#[tokio::test]
async fn retries_the_failed_pipelines_of_the_confirmed_head() {
    use dsh_forge::{ChangeRequestCheck, CheckRerun, CheckState, ForgeRerunRequest};

    let check = |state, pipeline| ChangeRequestCheck {
        name: "job".to_owned(),
        state,
        url: None,
        workflow: None,
        started_at: None,
        completed_at: None,
        rerun: Some(CheckRerun {
            database_id: pipeline,
        }),
    };
    let fake = Fake::new(vec![Ok(json_output(json!({})))]);
    let api = GitLabApi::new(fake.clone());
    let result = dsh_forge_gitlab::rerun_gitlab_checks(
        &api,
        &reference(),
        &ForgeRerunRequest {
            head_sha: HEAD.to_owned(),
        },
        HEAD,
        &[check(CheckState::Failure, 9)],
        &CancellationToken::new(),
    )
    .await;
    assert_eq!(result, None);
    assert!(
        fake.calls()[0]
            .iter()
            .any(|arg| arg.contains("pipelines/9/retry"))
    );

    let result = dsh_forge_gitlab::rerun_gitlab_checks(
        &api,
        &reference(),
        &ForgeRerunRequest {
            head_sha: HEAD.to_owned(),
        },
        HEAD,
        &[check(CheckState::Failure, 9), check(CheckState::Pending, 9)],
        &CancellationToken::new(),
    )
    .await;
    assert_eq!(
        result.expect("failure").message,
        "The head pipeline still runs jobs; retry its failed jobs once they finish"
    );

    let result = dsh_forge_gitlab::rerun_gitlab_checks(
        &api,
        &reference(),
        &ForgeRerunRequest {
            head_sha: "89abcdef0123456789abcdef0123456789abcdef".to_owned(),
        },
        HEAD,
        &[check(CheckState::Failure, 9)],
        &CancellationToken::new(),
    )
    .await;
    assert_eq!(result.expect("failure").code, ActionFailureCode::Stale);
}
