//! Review requests, branch updates, auto-merge, and reviewer candidates.

use std::collections::VecDeque;
use std::sync::Mutex;

use async_trait::async_trait;
use dsh_forge::{
    ActionFailureCode, AutoMergeRequest, BranchUpdateMethod, BranchUpdateRequest, ChangeRequestRef,
    Forge, ForgeFailure, ForgeReviewersRequest, MergeMethod, RepositoryRef, ReviewerKind,
    ReviewerRef,
};
use dsh_forge_github::{
    GraphqlMutation, GraphqlReader, GraphqlWriter, MutationResult, OverviewError,
    git_hub_reviewer_candidates, request_github_reviews, set_github_auto_merge,
    update_github_branch,
};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

const HEAD: &str = "0123456789abcdef0123456789abcdef01234567";

struct FakeReader {
    responses: Mutex<VecDeque<Value>>,
    calls: Mutex<usize>,
}

impl FakeReader {
    fn new(responses: Vec<Value>) -> Self {
        Self {
            responses: Mutex::new(responses.into()),
            calls: Mutex::new(0),
        }
    }

    fn calls(&self) -> usize {
        *self.calls.lock().expect("calls")
    }
}

#[async_trait]
impl GraphqlReader for FakeReader {
    async fn read(
        &self,
        _args: &[String],
        _cancellation: &CancellationToken,
    ) -> Result<Value, ForgeFailure> {
        *self.calls.lock().expect("calls") += 1;
        Ok(self
            .responses
            .lock()
            .expect("responses")
            .pop_front()
            .expect("response"))
    }
}

struct FakeWriter {
    results: Mutex<VecDeque<MutationResult>>,
    calls: Mutex<Vec<(String, GraphqlMutation)>>,
}

impl FakeWriter {
    fn new(results: Vec<MutationResult>) -> Self {
        Self {
            results: Mutex::new(results.into()),
            calls: Mutex::new(Vec::new()),
        }
    }

    fn calls(&self) -> Vec<(String, GraphqlMutation)> {
        self.calls.lock().expect("calls").clone()
    }
}

#[async_trait]
impl GraphqlWriter for FakeWriter {
    async fn write(
        &self,
        host: &str,
        mutation: &GraphqlMutation,
        _cancellation: &CancellationToken,
    ) -> MutationResult {
        self.calls
            .lock()
            .expect("calls")
            .push((host.to_owned(), mutation.clone()));
        self.results
            .lock()
            .expect("results")
            .pop_front()
            .expect("result")
    }
}

fn reference() -> ChangeRequestRef {
    ChangeRequestRef {
        repository: RepositoryRef {
            forge: Forge::GitHub,
            host: "github.com".to_owned(),
            owner: "octo".to_owned(),
            name: "demo".to_owned(),
        },
        number: 7,
    }
}

fn node(id: &str, head: &str) -> Value {
    json!({"data": {"repository": {"pullRequest": {"id": id, "headRefOid": head}}}})
}

fn reviewer(kind: ReviewerKind, login: &str) -> ReviewerRef {
    ReviewerRef {
        kind,
        login: login.to_owned(),
    }
}

#[tokio::test]
async fn requests_users_teams_and_bots() {
    let reader = FakeReader::new(vec![
        node("PR", HEAD),
        json!({"data": {"u0": {"id": "U"}, "t0": {"team": {"id": "T"}}}}),
    ]);
    let writer = FakeWriter::new(vec![
        MutationResult::Applied(json!({"clientMutationId": null})),
        MutationResult::Applied(json!({"clientMutationId": null})),
    ]);
    let request = ForgeReviewersRequest {
        reviewers: vec![
            reviewer(ReviewerKind::User, "alice"),
            reviewer(ReviewerKind::Team, "org/team"),
            reviewer(ReviewerKind::Bot, "dependabot"),
        ],
    };
    let result = request_github_reviews(
        &reader,
        &writer,
        &reference(),
        &request,
        &CancellationToken::new(),
    )
    .await
    .expect("request");
    assert_eq!(result, None);
    let calls = writer.calls();
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[0].1.field, "requestReviews");
    assert_eq!(
        calls[0].1.variables["input"],
        json!({"pullRequestId": "PR", "union": true, "userIds": ["U"], "teamIds": ["T"]})
    );
    assert_eq!(calls[1].1.field, "requestReviewsByLogin");
    assert_eq!(
        calls[1].1.variables["input"]["botLogins"],
        json!(["dependabot[bot]"])
    );
}

#[tokio::test]
async fn refuses_empty_reviewers_and_bad_teams_without_reading() {
    let reader = FakeReader::new(Vec::new());
    let writer = FakeWriter::new(Vec::new());
    let result = request_github_reviews(
        &reader,
        &writer,
        &reference(),
        &ForgeReviewersRequest {
            reviewers: Vec::new(),
        },
        &CancellationToken::new(),
    )
    .await
    .expect("request");
    assert_eq!(
        result.expect("failure"),
        dsh_forge::ForgeActionFailure {
            code: ActionFailureCode::Failed,
            message: "No reviewer was named".to_owned()
        }
    );
    let result = request_github_reviews(
        &reader,
        &writer,
        &reference(),
        &ForgeReviewersRequest {
            reviewers: vec![reviewer(ReviewerKind::Team, "solo")],
        },
        &CancellationToken::new(),
    )
    .await
    .expect("request");
    assert_eq!(
        result.expect("failure").message,
        "Team \"solo\" is not named organization/slug"
    );
    assert_eq!(reader.calls(), 0);
    assert!(writer.calls().is_empty());
}

#[tokio::test]
async fn reports_an_unknown_reviewer() {
    let reader = FakeReader::new(vec![node("PR", HEAD), json!({"data": {"u0": null}})]);
    let writer = FakeWriter::new(Vec::new());
    let result = request_github_reviews(
        &reader,
        &writer,
        &reference(),
        &ForgeReviewersRequest {
            reviewers: vec![reviewer(ReviewerKind::User, "ghost")],
        },
        &CancellationToken::new(),
    )
    .await
    .expect("request");
    assert_eq!(result.expect("failure").message, "GitHub has no user ghost");
    assert!(writer.calls().is_empty());
}

#[tokio::test]
async fn updates_the_branch_only_at_the_confirmed_head() {
    let reader = FakeReader::new(vec![node("PR", HEAD)]);
    let writer = FakeWriter::new(vec![MutationResult::Applied(
        json!({"clientMutationId": null}),
    )]);
    let result = update_github_branch(
        &reader,
        &writer,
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
    assert_eq!(
        writer.calls()[0].1.variables["input"],
        json!({"pullRequestId": "PR", "expectedHeadOid": HEAD, "updateMethod": "REBASE"})
    );

    let reader = FakeReader::new(vec![node("PR", "89abcdef0123456789abcdef0123456789abcdef")]);
    let writer = FakeWriter::new(Vec::new());
    let result = update_github_branch(
        &reader,
        &writer,
        &reference(),
        &BranchUpdateRequest {
            method: BranchUpdateMethod::Merge,
            head_sha: HEAD.to_owned(),
        },
        &CancellationToken::new(),
    )
    .await
    .expect("update");
    assert_eq!(result.expect("failure").code, ActionFailureCode::Stale);
    assert!(writer.calls().is_empty());
}

#[tokio::test]
async fn turns_auto_merge_on_and_off() {
    let reader = FakeReader::new(vec![node("PR", HEAD)]);
    let writer = FakeWriter::new(vec![MutationResult::Applied(
        json!({"clientMutationId": null}),
    )]);
    let result = set_github_auto_merge(
        &reader,
        &writer,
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
    assert_eq!(result, None);
    assert_eq!(
        writer.calls()[0].1.variables["input"],
        json!({"pullRequestId": "PR", "mergeMethod": "SQUASH", "expectedHeadOid": HEAD})
    );

    let reader = FakeReader::new(vec![node("PR", HEAD)]);
    let writer = FakeWriter::new(vec![MutationResult::Applied(
        json!({"clientMutationId": null}),
    )]);
    let result = set_github_auto_merge(
        &reader,
        &writer,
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
    assert_eq!(result, None);
    assert_eq!(
        writer.calls()[0].1.variables["input"],
        json!({"pullRequestId": "PR"})
    );
}

#[tokio::test]
async fn reads_a_refused_enable_for_a_moved_head() {
    let reader = FakeReader::new(vec![
        node("PR", HEAD),
        node("PR", "89abcdef0123456789abcdef0123456789abcdef"),
    ]);
    let writer = FakeWriter::new(vec![MutationResult::Failed("refused".to_owned())]);
    let result = set_github_auto_merge(
        &reader,
        &writer,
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
    assert_eq!(result.expect("failure").code, ActionFailureCode::Stale);
}

#[tokio::test]
async fn lists_reviewer_candidates_without_the_author() {
    let reader = FakeReader::new(vec![json!({"data": {"repository": {
        "assignableUsers": {"nodes": [
            {"login": "alice", "name": "Alice", "avatarUrl": null},
            {"login": "ALICE", "name": "Duplicate", "avatarUrl": null},
            {"login": "owner", "name": "Author", "avatarUrl": null}
        ]},
        "pullRequest": {
            "author": {"login": "Owner"},
            "suggestedReviewers": [
                {"reviewer": {"login": "suggested", "name": null, "avatarUrl": "https://a"}},
                {"reviewer": {"login": "alice", "name": "Alice", "avatarUrl": null}}
            ]
        }
    }}})]);
    let candidates =
        git_hub_reviewer_candidates(&reader, &reference(), "", &CancellationToken::new())
            .await
            .expect("candidates");
    assert_eq!(candidates.len(), 2);
    assert_eq!(candidates[0].login, "suggested");
    assert!(candidates[0].suggested);
    assert_eq!(candidates[1].login, "alice");
    assert!(candidates[1].suggested);

    let reader = FakeReader::new(vec![json!({"data": {"repository": {
        "assignableUsers": {"nodes": [{"login": "bob", "name": null, "avatarUrl": null}]},
        "pullRequest": {
            "author": {"login": "owner"},
            "suggestedReviewers": [{"reviewer": {"login": "suggested", "name": null, "avatarUrl": null}}]
        }
    }}})]);
    let candidates =
        git_hub_reviewer_candidates(&reader, &reference(), "bo", &CancellationToken::new())
            .await
            .expect("candidates");
    assert_eq!(candidates.len(), 1);
    assert_eq!(candidates[0].login, "bob");
}

#[tokio::test]
async fn reports_an_invisible_repository_and_a_malformed_listing() {
    let reader = FakeReader::new(vec![json!({"data": {"repository": null}})]);
    assert_eq!(
        git_hub_reviewer_candidates(&reader, &reference(), "", &CancellationToken::new())
            .await
            .expect_err("invisible"),
        OverviewError::Failure(ForgeFailure {
            code: "not-found".to_owned(),
            message: "repository octo/demo is not visible".to_owned()
        })
    );
    let reader = FakeReader::new(vec![json!({"data": {}})]);
    assert!(matches!(
        git_hub_reviewer_candidates(&reader, &reference(), "", &CancellationToken::new()).await,
        Err(OverviewError::Failure(_))
    ));
}
