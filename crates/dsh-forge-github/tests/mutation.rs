//! Sending GraphQL mutations and writing viewed marks.

use std::collections::VecDeque;
use std::sync::Mutex;

use async_trait::async_trait;
use dsh_forge::{
    ActionFailureCode, ChangeRequestRef, Forge, ForgeFailure, ForgeViewedRequest, RepositoryRef,
};
use dsh_forge_github::{
    GhError, GhOutput, GhRunner, GraphqlMutation, GraphqlReader, GraphqlWriter, MutationResult,
    ViewedWriteError, pull_request_node, send_mutation, write_viewed,
};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

const HEAD: &str = "0123456789abcdef0123456789abcdef01234567";

struct FakeReader {
    response: Mutex<Option<Result<Value, ForgeFailure>>>,
}

impl FakeReader {
    fn new(response: Result<Value, ForgeFailure>) -> Self {
        Self {
            response: Mutex::new(Some(response)),
        }
    }
}

#[async_trait]
impl GraphqlReader for FakeReader {
    async fn read(
        &self,
        _args: &[String],
        _cancellation: &CancellationToken,
    ) -> Result<Value, ForgeFailure> {
        self.response
            .lock()
            .expect("response")
            .take()
            .expect("response")
    }
}

struct FakeWriter {
    result: MutationResult,
    calls: Mutex<Vec<(String, GraphqlMutation)>>,
}

impl FakeWriter {
    fn new(result: MutationResult) -> Self {
        Self {
            result,
            calls: Mutex::new(Vec::new()),
        }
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
        self.result.clone()
    }
}

type RunnerCall = (Vec<String>, Option<Vec<u8>>);

struct FakeRunner {
    outputs: Mutex<VecDeque<Result<GhOutput, GhError>>>,
    calls: Mutex<Vec<RunnerCall>>,
}

impl FakeRunner {
    fn new(outputs: Vec<Result<GhOutput, GhError>>) -> Self {
        Self {
            outputs: Mutex::new(outputs.into()),
            calls: Mutex::new(Vec::new()),
        }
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

fn mutation() -> GraphqlMutation {
    GraphqlMutation {
        query: "mutation { markFileAsViewed }".to_owned(),
        field: "markFileAsViewed".to_owned(),
        variables: [("id".to_owned(), json!("node"))].into_iter().collect(),
    }
}

#[tokio::test]
async fn applies_a_mutation_with_its_json_input() {
    let runner = FakeRunner::new(vec![Ok(GhOutput {
        exit_code: 0,
        stdout: json!({"data": {"markFileAsViewed": {"clientMutationId": null}}}).to_string(),
        stderr: String::new(),
    })]);
    let result = send_mutation(
        &runner,
        "github.com",
        &mutation(),
        &CancellationToken::new(),
    )
    .await;
    assert!(matches!(result, MutationResult::Applied(_)));
    let calls = runner.calls.lock().expect("calls");
    assert_eq!(calls[0].0[0], "api");
    assert_eq!(calls[0].0[5], "-");
    let input: Value = serde_json::from_slice(calls[0].1.as_deref().expect("input")).expect("json");
    assert_eq!(input["query"], "mutation { markFileAsViewed }");
    assert_eq!(input["variables"]["id"], "node");
}

#[tokio::test]
async fn classifies_refusals_unknowns_and_missing_gh() {
    let refusal = FakeRunner::new(vec![Ok(GhOutput {
        exit_code: 1,
        stdout: json!({"errors": [
            {"message": "forbidden", "type": "FORBIDDEN"},
            {"message": "scopes", "type": "INSUFFICIENT_SCOPES"}
        ]})
        .to_string(),
        stderr: String::new(),
    })]);
    assert_eq!(
        send_mutation(
            &refusal,
            "github.com",
            &mutation(),
            &CancellationToken::new()
        )
        .await,
        MutationResult::Failed("forbidden; scopes".to_owned())
    );

    let unknown = FakeRunner::new(vec![Ok(GhOutput {
        exit_code: 1,
        stdout: json!({"errors": [{"message": "timeout", "type": "TIMEOUT"}]}).to_string(),
        stderr: String::new(),
    })]);
    assert_eq!(
        send_mutation(
            &unknown,
            "github.com",
            &mutation(),
            &CancellationToken::new()
        )
        .await,
        MutationResult::Unknown("timeout".to_owned())
    );

    let http = FakeRunner::new(vec![Ok(GhOutput {
        exit_code: 1,
        stdout: String::new(),
        stderr: "gh: Validation Failed (HTTP 422)".to_owned(),
    })]);
    assert_eq!(
        send_mutation(&http, "github.com", &mutation(), &CancellationToken::new()).await,
        MutationResult::Failed("gh: Validation Failed (HTTP 422)".to_owned())
    );

    let other = FakeRunner::new(vec![Ok(GhOutput {
        exit_code: 1,
        stdout: String::new(),
        stderr: "connection reset".to_owned(),
    })]);
    assert_eq!(
        send_mutation(&other, "github.com", &mutation(), &CancellationToken::new()).await,
        MutationResult::Unknown("connection reset".to_owned())
    );

    let unavailable = FakeRunner::new(vec![Err(GhError::Unavailable("not installed".to_owned()))]);
    assert_eq!(
        send_mutation(
            &unavailable,
            "github.com",
            &mutation(),
            &CancellationToken::new()
        )
        .await,
        MutationResult::Failed("not installed".to_owned())
    );

    let malformed = FakeRunner::new(vec![Ok(GhOutput {
        exit_code: 0,
        stdout: "not json".to_owned(),
        stderr: String::new(),
    })]);
    assert_eq!(
        send_mutation(
            &malformed,
            "github.com",
            &mutation(),
            &CancellationToken::new()
        )
        .await,
        MutationResult::Unknown("unexpected GitHub response to markFileAsViewed".to_owned())
    );
}

#[tokio::test]
async fn reads_a_pull_request_node_and_refuses_a_moved_head() {
    let reader = FakeReader::new(Ok(json!({
        "data": {"repository": {"pullRequest": {"id": "node", "headRefOid": HEAD}}}
    })));
    assert_eq!(
        pull_request_node(&reader, &reference(), Some(HEAD), &CancellationToken::new())
            .await
            .expect("node"),
        dsh_forge_github::NodeResult::Id("node".to_owned())
    );
    let reader = FakeReader::new(Ok(json!({
        "data": {"repository": {"pullRequest": {"id": "node", "headRefOid": "89abcdef0123456789abcdef0123456789abcdef"}}}
    })));
    let result = pull_request_node(&reader, &reference(), Some(HEAD), &CancellationToken::new())
        .await
        .expect("node");
    assert!(matches!(
        result,
        dsh_forge_github::NodeResult::Failure(ref failure)
            if failure.code == ActionFailureCode::Stale
    ));
    let reader = FakeReader::new(Err(ForgeFailure {
        code: "unauthenticated".to_owned(),
        message: "sign in".to_owned(),
    }));
    let result = pull_request_node(&reader, &reference(), Some(HEAD), &CancellationToken::new())
        .await
        .expect("node");
    assert!(matches!(
        result,
        dsh_forge_github::NodeResult::Failure(ref failure)
            if failure.code == ActionFailureCode::Unauthenticated
    ));
}

#[tokio::test]
async fn writes_a_viewed_mark_after_reading_the_node() {
    let reader = FakeReader::new(Ok(json!({
        "data": {"repository": {"pullRequest": {"id": "node", "headRefOid": HEAD}}}
    })));
    let writer = FakeWriter::new(MutationResult::Applied(json!({"clientMutationId": null})));
    let result = write_viewed(
        &reader,
        &writer,
        &reference(),
        &ForgeViewedRequest {
            path: "src/lib.rs".to_owned(),
            viewed: true,
            head_sha: HEAD.to_owned(),
        },
        &CancellationToken::new(),
    )
    .await
    .expect("write");
    assert_eq!(result, None);
    let calls = writer.calls.lock().expect("calls");
    assert_eq!(calls[0].0, "github.com");
    assert_eq!(calls[0].1.field, "markFileAsViewed");
    assert_eq!(calls[0].1.variables["id"], "node");
    assert_eq!(calls[0].1.variables["path"], "src/lib.rs");
}

#[tokio::test]
async fn reports_a_stale_or_unknown_viewed_write() {
    let reader = FakeReader::new(Ok(json!({
        "data": {"repository": {"pullRequest": {"id": "node", "headRefOid": "89abcdef0123456789abcdef0123456789abcdef"}}}
    })));
    let writer = FakeWriter::new(MutationResult::Applied(Value::Null));
    let result = write_viewed(
        &reader,
        &writer,
        &reference(),
        &ForgeViewedRequest {
            path: "src/lib.rs".to_owned(),
            viewed: false,
            head_sha: HEAD.to_owned(),
        },
        &CancellationToken::new(),
    )
    .await
    .expect("write");
    assert_eq!(result.expect("failure").code, ActionFailureCode::Stale);
    assert!(writer.calls.lock().expect("calls").is_empty());

    let reader = FakeReader::new(Ok(json!({
        "data": {"repository": {"pullRequest": {"id": "node", "headRefOid": HEAD}}}
    })));
    let writer = FakeWriter::new(MutationResult::Unknown("timeout".to_owned()));
    let result = write_viewed(
        &reader,
        &writer,
        &reference(),
        &ForgeViewedRequest {
            path: "src/lib.rs".to_owned(),
            viewed: true,
            head_sha: HEAD.to_owned(),
        },
        &CancellationToken::new(),
    )
    .await
    .expect("write");
    assert_eq!(
        result.expect("failure"),
        dsh_forge::ForgeActionFailure {
            code: ActionFailureCode::Unknown,
            message: "timeout".to_owned(),
        }
    );
    assert_eq!(
        write_viewed(
            &FakeReader::new(Ok(Value::Null)),
            &FakeWriter::new(MutationResult::Applied(Value::Null)),
            &reference(),
            &ForgeViewedRequest {
                path: "src/lib.rs".to_owned(),
                viewed: true,
                head_sha: "abc".to_owned(),
            },
            &CancellationToken::new(),
        )
        .await,
        Err(ViewedWriteError::InvalidHead("abc".to_owned()))
    );
}
