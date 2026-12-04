//! Writing to review threads and the pending review.

use std::collections::VecDeque;
use std::sync::Mutex;

use async_trait::async_trait;
use dsh_forge::{
    ChangeRequestRef, DiffSide, Forge, ForgeLineComment, ForgeReviewEvent, ForgeReviewWrite,
    ForgeReviewWriteKind, ForgeReviewWriteResult, RepositoryRef, ReviewWriteFailureCode,
};
use dsh_forge_github::{
    GhError, GhOutput, GhRunner, GraphqlReader, ReviewWriteError, write_github_review,
};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

const HEAD: &str = "0123456789abcdef0123456789abcdef01234567";

struct FakeReader {
    body: Mutex<Option<Value>>,
    calls: Mutex<usize>,
}

impl FakeReader {
    fn new(body: Value) -> Self {
        Self {
            body: Mutex::new(Some(body)),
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
    ) -> Result<Value, dsh_forge::ForgeFailure> {
        *self.calls.lock().expect("calls") += 1;
        Ok(self.body.lock().expect("body").take().expect("body"))
    }
}

struct FakeRunner {
    outputs: Mutex<VecDeque<Result<GhOutput, GhError>>>,
    calls: Mutex<Vec<Vec<u8>>>,
}

impl FakeRunner {
    fn new(outputs: Vec<GhOutput>) -> Self {
        Self {
            outputs: Mutex::new(outputs.into_iter().map(Ok).collect()),
            calls: Mutex::new(Vec::new()),
        }
    }

    fn inputs(&self) -> Vec<Value> {
        self.calls
            .lock()
            .expect("calls")
            .iter()
            .map(|input| serde_json::from_slice(input).expect("json"))
            .collect()
    }
}

#[async_trait]
impl GhRunner for FakeRunner {
    async fn run(
        &self,
        _args: &[String],
        input: Option<Vec<u8>>,
        _cancellation: &CancellationToken,
    ) -> Result<GhOutput, GhError> {
        self.calls
            .lock()
            .expect("calls")
            .push(input.expect("mutation input"));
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

fn check(pending: bool, target: Option<&str>) -> Value {
    let reviews = if pending {
        json!([{"id": "R1", "viewerDidAuthor": true}])
    } else {
        json!([])
    };
    let mut data = json!({
        "repository": {"pullRequest": {
            "id": "PR", "headRefOid": HEAD,
            "reviews": {"nodes": reviews}
        }}
    });
    if let Some(target) = target {
        data["target"] = if target == "PR" {
            json!({"pullRequest": {"id": "PR"}})
        } else {
            json!({"pullRequest": {"id": target}})
        };
    }
    json!({"data": data})
}

fn output(field: &str, payload: Value) -> GhOutput {
    GhOutput {
        exit_code: 0,
        stdout: json!({"data": {field: payload}}).to_string(),
        stderr: String::new(),
    }
}

fn write(kind: ForgeReviewWriteKind) -> ForgeReviewWrite {
    ForgeReviewWrite {
        head_sha: HEAD.to_owned(),
        kind,
    }
}

fn comment() -> ForgeLineComment {
    ForgeLineComment {
        path: "src/lib.rs".to_owned(),
        side: DiffSide::Right,
        start_line: 2,
        end_line: 4,
        body: "Nit".to_owned(),
    }
}

async fn run(
    check_body: Value,
    outputs: Vec<GhOutput>,
    kind: ForgeReviewWriteKind,
) -> (Result<Option<()>, ReviewWriteError>, FakeRunner, FakeReader) {
    let reader = FakeReader::new(check_body);
    let runner = FakeRunner::new(outputs);
    let result = write_github_review(
        &reader,
        &runner,
        &reference(),
        &write(kind),
        &CancellationToken::new(),
    )
    .await;
    let mapped = result.map(|result| {
        assert_eq!(
            result,
            ForgeReviewWriteResult {
                ok: true,
                code: None,
                message: None
            }
        );
        Some(())
    });
    (mapped, runner, reader)
}

async fn run_raw(
    check_body: Value,
    outputs: Vec<GhOutput>,
    kind: ForgeReviewWriteKind,
) -> (
    Result<ForgeReviewWriteResult, ReviewWriteError>,
    FakeRunner,
    FakeReader,
) {
    let reader = FakeReader::new(check_body);
    let runner = FakeRunner::new(outputs);
    let result = write_github_review(
        &reader,
        &runner,
        &reference(),
        &write(kind),
        &CancellationToken::new(),
    )
    .await;
    (result, runner, reader)
}

#[tokio::test]
async fn replies_inside_or_outside_the_pending_review() {
    let (result, runner, _reader) = run(
        check(true, Some("PR")),
        vec![output(
            "addPullRequestReviewThreadReply",
            json!({"comment": {"id": "C"}}),
        )],
        ForgeReviewWriteKind::Reply {
            thread: "T".to_owned(),
            body: "Hi".to_owned(),
            pending: true,
        },
    )
    .await;
    assert_eq!(result, Ok(Some(())));
    let inputs = runner.inputs();
    assert_eq!(inputs.len(), 1);
    assert_eq!(
        inputs[0]["variables"],
        json!({"thread": "T", "body": "Hi", "review": "R1"})
    );

    let (result, runner, _reader) = run_raw(
        check(true, Some("PR")),
        Vec::new(),
        ForgeReviewWriteKind::Reply {
            thread: "T".to_owned(),
            body: "Hi".to_owned(),
            pending: false,
        },
    )
    .await;
    assert_eq!(
        result.expect("write"),
        ForgeReviewWriteResult {
            ok: false,
            code: Some(ReviewWriteFailureCode::Failed),
            message: Some(
                "GitHub adds a reply to the pending review while one exists; submit or discard it first"
                    .to_owned()
            ),
        }
    );
    assert!(runner.inputs().is_empty());
}

#[tokio::test]
async fn a_pending_reply_starts_a_review_when_none_exists() {
    let (result, runner, _reader) = run(
        check(false, Some("PR")),
        vec![
            output(
                "addPullRequestReview",
                json!({"pullRequestReview": {"id": "NEW"}}),
            ),
            output(
                "addPullRequestReviewThreadReply",
                json!({"comment": {"id": "C"}}),
            ),
        ],
        ForgeReviewWriteKind::Reply {
            thread: "T".to_owned(),
            body: "Hi".to_owned(),
            pending: true,
        },
    )
    .await;
    assert_eq!(result, Ok(Some(())));
    let inputs = runner.inputs();
    assert_eq!(inputs.len(), 2);
    assert_eq!(inputs[0]["variables"]["threads"], Value::Null);
    assert_eq!(inputs[1]["variables"]["review"], "NEW");
}

#[tokio::test]
async fn resolves_and_edits_or_deletes_comments() {
    let (_, runner, _reader) = run(
        check(false, Some("PR")),
        vec![output(
            "resolveReviewThread",
            json!({"thread": {"id": "T"}}),
        )],
        ForgeReviewWriteKind::Resolve {
            thread: "T".to_owned(),
            resolved: true,
        },
    )
    .await;
    assert_eq!(runner.inputs()[0]["variables"], json!({"thread": "T"}));

    let (_, runner, _reader) = run(
        check(false, Some("PR")),
        vec![output(
            "updatePullRequestReviewComment",
            json!({"pullRequestReviewComment": {"id": "C"}}),
        )],
        ForgeReviewWriteKind::EditComment {
            comment: "C".to_owned(),
            body: "New".to_owned(),
        },
    )
    .await;
    assert_eq!(
        runner.inputs()[0]["variables"],
        json!({"comment": "C", "body": "New"})
    );

    let (_, runner, _reader) = run(
        check(false, Some("PR")),
        vec![output(
            "deletePullRequestReviewComment",
            json!({"clientMutationId": null}),
        )],
        ForgeReviewWriteKind::DeleteComment {
            comment: "C".to_owned(),
        },
    )
    .await;
    assert_eq!(runner.inputs()[0]["variables"], json!({"comment": "C"}));
}

#[tokio::test]
async fn adds_pending_threads_with_or_without_a_review() {
    let (_, runner, _reader) = run(
        check(true, None),
        vec![output(
            "addPullRequestReviewThread",
            json!({"thread": {"id": "T"}}),
        )],
        ForgeReviewWriteKind::AddPending { comment: comment() },
    )
    .await;
    let variables = &runner.inputs()[0]["variables"];
    assert_eq!(variables["review"], "R1");
    assert_eq!(variables["path"], "src/lib.rs");
    assert_eq!(variables["startLine"], 2);
    assert_eq!(variables["startSide"], "RIGHT");

    let (_, runner, _reader) = run(
        check(false, None),
        vec![output(
            "addPullRequestReview",
            json!({"pullRequestReview": {"id": "NEW"}}),
        )],
        ForgeReviewWriteKind::AddPending { comment: comment() },
    )
    .await;
    let variables = &runner.inputs()[0]["variables"];
    assert_eq!(variables["threads"][0]["line"], 4);
    assert_eq!(variables["threads"][0]["startLine"], 2);
}

#[tokio::test]
async fn submits_or_discards_only_the_current_pending_review() {
    let (_, runner, _reader) = run(
        check(true, None),
        vec![output(
            "submitPullRequestReview",
            json!({"pullRequestReview": {"id": "R1"}}),
        )],
        ForgeReviewWriteKind::SubmitPending {
            review: "R1".to_owned(),
            event: ForgeReviewEvent::Approve,
            body: "LGTM".to_owned(),
        },
    )
    .await;
    assert_eq!(
        runner.inputs()[0]["variables"],
        json!({"review": "R1", "event": "APPROVE", "body": "LGTM"})
    );

    let (_, runner, _reader) = run(
        check(true, None),
        vec![output(
            "deletePullRequestReview",
            json!({"pullRequestReview": {"id": "R1"}}),
        )],
        ForgeReviewWriteKind::DiscardPending {
            review: "R1".to_owned(),
        },
    )
    .await;
    assert_eq!(runner.inputs()[0]["variables"], json!({"review": "R1"}));
}

#[tokio::test]
async fn refuses_a_moved_head_a_foreign_target_or_a_missing_review() {
    let (result, runner, _reader) = run_raw(
        json!({"data": {"repository": {"pullRequest": {"id": "PR", "headRefOid": "89abcdef0123456789abcdef0123456789abcdef", "reviews": {"nodes": []}}}}}),
        Vec::new(),
        ForgeReviewWriteKind::Resolve {
            thread: "T".to_owned(),
            resolved: true,
        },
    )
    .await;
    assert_eq!(
        result.expect("write").code,
        Some(ReviewWriteFailureCode::Stale)
    );
    assert!(runner.inputs().is_empty());

    let (result, runner, _reader) = run_raw(
        check(false, Some("OTHER")),
        Vec::new(),
        ForgeReviewWriteKind::Resolve {
            thread: "T".to_owned(),
            resolved: true,
        },
    )
    .await;
    assert_eq!(
        result.expect("write").code,
        Some(ReviewWriteFailureCode::Failed)
    );
    assert!(runner.inputs().is_empty());

    let reader = FakeReader::new(check(true, None));
    let runner = FakeRunner::new(Vec::new());
    let result = write_github_review(
        &reader,
        &runner,
        &reference(),
        &write(ForgeReviewWriteKind::SubmitPending {
            review: "OTHER".to_owned(),
            event: ForgeReviewEvent::Comment,
            body: String::new(),
        }),
        &CancellationToken::new(),
    )
    .await
    .expect("write");
    assert_eq!(result.code, Some(ReviewWriteFailureCode::Failed));
    assert_eq!(
        result.message.as_deref(),
        Some("the pending review OTHER is no longer the signed-in user's pending review")
    );
}

#[tokio::test]
async fn refuses_an_invalid_repository_and_cancellation() {
    let reader = FakeReader::new(check(false, None));
    let runner = FakeRunner::new(Vec::new());
    let mut invalid = reference();
    invalid.repository.name = "..".to_owned();
    assert!(matches!(
        write_github_review(
            &reader,
            &runner,
            &invalid,
            &write(ForgeReviewWriteKind::DeleteComment {
                comment: "C".to_owned()
            }),
            &CancellationToken::new(),
        )
        .await,
        Err(ReviewWriteError::InvalidRepository(_))
    ));
    assert_eq!(reader.calls(), 0);

    let reader = FakeReader::new(check(false, None));
    let runner = FakeRunner::new(Vec::new());
    let cancellation = CancellationToken::new();
    cancellation.cancel();
    assert_eq!(
        write_github_review(
            &reader,
            &runner,
            &reference(),
            &write(ForgeReviewWriteKind::AddPending { comment: comment() }),
            &cancellation,
        )
        .await,
        Err(ReviewWriteError::Cancelled)
    );
    assert!(runner.inputs().is_empty());
}
