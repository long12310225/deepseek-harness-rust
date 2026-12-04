//! Submitting GitHub reviews through the REST API.

use std::collections::VecDeque;
use std::sync::Mutex;

use async_trait::async_trait;
use dsh_forge::{
    ChangeRequestRef, DiffSide, Forge, ForgeLineComment, ForgeReviewEvent, ForgeReviewRequest,
    ForgeReviewRequestKind, RepositoryRef, ReviewWriteFailureCode,
};
use dsh_forge_github::{GhError, GhOutput, GhRunner, ReviewSubmitError, submit_github_review};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

const HEAD: &str = "0123456789abcdef0123456789abcdef01234567";

type Call = (Vec<String>, Option<Vec<u8>>);

struct FakeRunner {
    outputs: Mutex<VecDeque<Result<GhOutput, GhError>>>,
    calls: Mutex<Vec<Call>>,
}

impl FakeRunner {
    fn new(outputs: Vec<Result<GhOutput, GhError>>) -> Self {
        Self {
            outputs: Mutex::new(outputs.into()),
            calls: Mutex::new(Vec::new()),
        }
    }

    fn calls(&self) -> Vec<Call> {
        self.calls.lock().expect("calls").clone()
    }
}

#[async_trait]
impl GhRunner for FakeRunner {
    async fn run(
        &self,
        args: &[String],
        input: Option<Vec<u8>>,
        _cancellation: &CancellationToken,
    ) -> Result<GhOutput, GhError> {
        self.calls
            .lock()
            .expect("calls")
            .push((args.to_vec(), input));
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
            forge: Forge::GitHub,
            host: "github.com".to_owned(),
            owner: "octo".to_owned(),
            name: "demo".to_owned(),
        },
        number: 7,
    }
}

fn output(stdout: Value) -> GhOutput {
    GhOutput {
        exit_code: 0,
        stdout: stdout.to_string(),
        stderr: String::new(),
    }
}

fn preflight(head: &str, state: &str) -> GhOutput {
    output(json!({"head": {"sha": head}, "state": state}))
}

fn receipt() -> GhOutput {
    output(json!({"html_url": "https://github.com/octo/demo/pull/7#pullrequestreview-1"}))
}

fn comment(path: &str, side: DiffSide, start: u64, end: u64) -> ForgeLineComment {
    ForgeLineComment {
        path: path.to_owned(),
        side,
        start_line: start,
        end_line: end,
        body: "Nit".to_owned(),
    }
}

#[tokio::test]
async fn submits_a_single_comment() {
    let runner = FakeRunner::new(vec![Ok(preflight(HEAD, "open")), Ok(receipt())]);
    let result = submit_github_review(
        &runner,
        &reference(),
        &ForgeReviewRequest {
            head_sha: HEAD.to_owned(),
            kind: ForgeReviewRequestKind::Comment {
                comment: comment("src/lib.rs", DiffSide::Right, 5, 5),
            },
        },
        &CancellationToken::new(),
    )
    .await
    .expect("submit");
    assert!(result.ok);
    assert_eq!(
        result.url.as_deref(),
        Some("https://github.com/octo/demo/pull/7#pullrequestreview-1")
    );
    let calls = runner.calls();
    assert_eq!(calls[0].0[3], "repos/octo/demo/pulls/7");
    assert_eq!(calls[1].0[3], "--method");
    assert_eq!(calls[1].0[5], "repos/octo/demo/pulls/7/comments");
    let body: Value = serde_json::from_slice(calls[1].1.as_deref().expect("body")).expect("json");
    assert_eq!(body["commit_id"], HEAD);
    assert_eq!(body["side"], "RIGHT");
    assert_eq!(body["line"], 5);
    assert!(body.get("start_line").is_none());
}

#[tokio::test]
async fn submits_a_review_with_range_comments() {
    let runner = FakeRunner::new(vec![Ok(preflight(HEAD, "open")), Ok(receipt())]);
    let result = submit_github_review(
        &runner,
        &reference(),
        &ForgeReviewRequest {
            head_sha: HEAD.to_owned(),
            kind: ForgeReviewRequestKind::Review {
                event: ForgeReviewEvent::Approve,
                body: "LGTM".to_owned(),
                comments: vec![comment("src/lib.rs", DiffSide::Left, 1, 3)],
            },
        },
        &CancellationToken::new(),
    )
    .await
    .expect("submit");
    assert!(result.ok);
    let calls = runner.calls();
    assert_eq!(calls[1].0[5], "repos/octo/demo/pulls/7/reviews");
    let body: Value = serde_json::from_slice(calls[1].1.as_deref().expect("body")).expect("json");
    assert_eq!(body["event"], "APPROVE");
    assert_eq!(body["comments"][0]["start_line"], 1);
    assert_eq!(body["comments"][0]["start_side"], "LEFT");
}

#[tokio::test]
async fn refuses_a_moved_head_and_a_closed_pull_request() {
    let runner = FakeRunner::new(vec![Ok(preflight(
        "89abcdef0123456789abcdef0123456789abcdef",
        "open",
    ))]);
    let result = submit_github_review(
        &runner,
        &reference(),
        &ForgeReviewRequest {
            head_sha: HEAD.to_owned(),
            kind: ForgeReviewRequestKind::Comment {
                comment: comment("src/lib.rs", DiffSide::Right, 5, 5),
            },
        },
        &CancellationToken::new(),
    )
    .await
    .expect("submit");
    assert_eq!(result.code, Some(ReviewWriteFailureCode::Stale));
    assert_eq!(runner.calls().len(), 1);

    let runner = FakeRunner::new(vec![Ok(preflight(HEAD, "closed"))]);
    let result = submit_github_review(
        &runner,
        &reference(),
        &ForgeReviewRequest {
            head_sha: HEAD.to_owned(),
            kind: ForgeReviewRequestKind::Comment {
                comment: comment("src/lib.rs", DiffSide::Right, 5, 5),
            },
        },
        &CancellationToken::new(),
    )
    .await
    .expect("submit");
    assert_eq!(result.code, Some(ReviewWriteFailureCode::Failed));
    assert_eq!(
        result.message.as_deref(),
        Some("The pull request is not open")
    );
}

#[tokio::test]
async fn classifies_request_failures() {
    let read_refusal = FakeRunner::new(vec![Ok(GhOutput {
        exit_code: 1,
        stdout: String::new(),
        stderr: "gh: Not Found (HTTP 404)".to_owned(),
    })]);
    let result = submit_github_review(
        &read_refusal,
        &reference(),
        &ForgeReviewRequest {
            head_sha: HEAD.to_owned(),
            kind: ForgeReviewRequestKind::Comment {
                comment: comment("src/lib.rs", DiffSide::Right, 5, 5),
            },
        },
        &CancellationToken::new(),
    )
    .await
    .expect("submit");
    assert_eq!(result.code, Some(ReviewWriteFailureCode::Failed));

    let write_refusal = FakeRunner::new(vec![
        Ok(preflight(HEAD, "open")),
        Ok(GhOutput {
            exit_code: 1,
            stdout: String::new(),
            stderr: "gh: Validation Failed (HTTP 422)".to_owned(),
        }),
    ]);
    let result = submit_github_review(
        &write_refusal,
        &reference(),
        &ForgeReviewRequest {
            head_sha: HEAD.to_owned(),
            kind: ForgeReviewRequestKind::Comment {
                comment: comment("src/lib.rs", DiffSide::Right, 5, 5),
            },
        },
        &CancellationToken::new(),
    )
    .await
    .expect("submit");
    assert_eq!(result.code, Some(ReviewWriteFailureCode::Failed));

    let uncertain = FakeRunner::new(vec![
        Ok(preflight(HEAD, "open")),
        Ok(GhOutput {
            exit_code: 1,
            stdout: String::new(),
            stderr: "connection reset".to_owned(),
        }),
    ]);
    let result = submit_github_review(
        &uncertain,
        &reference(),
        &ForgeReviewRequest {
            head_sha: HEAD.to_owned(),
            kind: ForgeReviewRequestKind::Comment {
                comment: comment("src/lib.rs", DiffSide::Right, 5, 5),
            },
        },
        &CancellationToken::new(),
    )
    .await
    .expect("submit");
    assert_eq!(result.code, Some(ReviewWriteFailureCode::Unknown));

    let unavailable = FakeRunner::new(vec![Err(GhError::Unavailable("not installed".to_owned()))]);
    let result = submit_github_review(
        &unavailable,
        &reference(),
        &ForgeReviewRequest {
            head_sha: HEAD.to_owned(),
            kind: ForgeReviewRequestKind::Comment {
                comment: comment("src/lib.rs", DiffSide::Right, 5, 5),
            },
        },
        &CancellationToken::new(),
    )
    .await
    .expect("submit");
    assert_eq!(result.code, Some(ReviewWriteFailureCode::Failed));
}

#[tokio::test]
async fn refuses_an_invalid_receipt_url() {
    let runner = FakeRunner::new(vec![
        Ok(preflight(HEAD, "open")),
        Ok(output(
            json!({"html_url": "https://ghe.example/octo/demo/pull/7"}),
        )),
    ]);
    let result = submit_github_review(
        &runner,
        &reference(),
        &ForgeReviewRequest {
            head_sha: HEAD.to_owned(),
            kind: ForgeReviewRequestKind::Comment {
                comment: comment("src/lib.rs", DiffSide::Right, 5, 5),
            },
        },
        &CancellationToken::new(),
    )
    .await
    .expect("submit");
    assert_eq!(result.code, Some(ReviewWriteFailureCode::Unknown));
    assert_eq!(
        result.message.as_deref(),
        Some("GitHub returned an invalid review URL")
    );
}

#[tokio::test]
async fn refuses_an_invalid_repository_and_cancellation_before_the_write() {
    let runner = FakeRunner::new(Vec::new());
    let mut invalid = reference();
    invalid.repository.owner = "o o".to_owned();
    assert!(matches!(
        submit_github_review(
            &runner,
            &invalid,
            &ForgeReviewRequest {
                head_sha: HEAD.to_owned(),
                kind: ForgeReviewRequestKind::Comment {
                    comment: comment("src/lib.rs", DiffSide::Right, 5, 5),
                },
            },
            &CancellationToken::new(),
        )
        .await,
        Err(ReviewSubmitError::InvalidRepository(_))
    ));

    let runner = FakeRunner::new(vec![Err(GhError::Cancelled)]);
    let cancellation = CancellationToken::new();
    cancellation.cancel();
    assert_eq!(
        submit_github_review(
            &runner,
            &reference(),
            &ForgeReviewRequest {
                head_sha: HEAD.to_owned(),
                kind: ForgeReviewRequestKind::Comment {
                    comment: comment("src/lib.rs", DiffSide::Right, 5, 5),
                },
            },
            &cancellation,
        )
        .await,
        Err(ReviewSubmitError::Cancelled)
    );
}

#[tokio::test]
async fn a_cancelled_write_is_unknown() {
    let runner = FakeRunner::new(vec![Ok(preflight(HEAD, "open")), Err(GhError::Cancelled)]);
    let result = submit_github_review(
        &runner,
        &reference(),
        &ForgeReviewRequest {
            head_sha: HEAD.to_owned(),
            kind: ForgeReviewRequestKind::Comment {
                comment: comment("src/lib.rs", DiffSide::Right, 5, 5),
            },
        },
        &CancellationToken::new(),
    )
    .await
    .expect("submit");
    assert_eq!(result.code, Some(ReviewWriteFailureCode::Unknown));
}
