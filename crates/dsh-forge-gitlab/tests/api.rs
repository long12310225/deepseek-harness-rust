//! GitLab REST/GraphQL transport over a fake CLI runner.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use dsh_forge::ActionFailureCode;
use dsh_forge_gitlab::{
    GitLabApi, GlabError, GlabOutput, GlabRunner, MutationOutcome, WriteResult,
};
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

fn output(stdout: &str, code: i32) -> GlabOutput {
    GlabOutput {
        exit_code: code,
        stdout: stdout.to_owned(),
        stderr: String::new(),
    }
}

fn failure_output(stderr: &str, code: i32) -> GlabOutput {
    GlabOutput {
        exit_code: code,
        stdout: String::new(),
        stderr: stderr.to_owned(),
    }
}

#[tokio::test]
async fn reads_rest_json_pages_and_text() {
    let fake = Fake::new(vec![
        Ok(output("{\"id\": 1}", 0)),
        Ok(output("HTTP/2 200\r\nx-total: 12\r\n\r\n[{\"id\": 1}]", 0)),
        Ok(output("raw text\n", 0)),
    ]);
    let api = GitLabApi::new(fake.clone());
    assert_eq!(
        api.rest("gitlab.com", "projects", &CancellationToken::new())
            .await
            .expect("rest"),
        json!({"id": 1})
    );
    let page = api
        .rest_page("gitlab.com", "projects?page=1", &CancellationToken::new())
        .await
        .expect("page");
    assert_eq!(page.total, Some(12));
    assert_eq!(page.body, json!([{"id": 1}]));
    assert_eq!(
        api.rest_text("gitlab.com", "raw", &CancellationToken::new())
            .await
            .expect("text"),
        "raw text\n"
    );
    assert_eq!(fake.calls.lock().expect("calls")[1][1], "-i");
}

#[tokio::test]
async fn classifies_rest_failures() {
    let cases = [
        ("gh: Not Found (HTTP 404)", "not-found"),
        ("error: 401 Unauthorized (HTTP 401)", "unauthenticated"),
        ("gh: Too large (HTTP 413)", "too-large"),
        ("connection reset", "unavailable"),
    ];
    for (stderr, code) in cases {
        let fake = Fake::new(vec![Ok(failure_output(stderr, 1))]);
        let api = GitLabApi::new(fake);
        let failure = api
            .rest("gitlab.com", "projects", &CancellationToken::new())
            .await
            .expect_err("failure");
        assert_eq!(failure.code, code, "{stderr}");
    }
    let fake = Fake::new(vec![Ok(output("not json", 0))]);
    let api = GitLabApi::new(fake);
    assert_eq!(
        api.rest("gitlab.com", "projects", &CancellationToken::new())
            .await
            .expect_err("not json")
            .message,
        "GitLab returned output that is not JSON"
    );
}

#[tokio::test]
async fn reads_graphql_data_and_classifies_errors() {
    let fake = Fake::new(vec![Ok(output(
        "{\"data\": {\"project\": {\"id\": 1}}}",
        0,
    ))]);
    let api = GitLabApi::new(fake);
    assert_eq!(
        api.graphql(
            "gitlab.com",
            "query {}",
            &json!({}),
            &CancellationToken::new()
        )
        .await
        .expect("data"),
        json!({"project": {"id": 1}})
    );

    let fake = Fake::new(vec![Ok(output(
        "{\"errors\": [{\"message\": \"query exceeds max complexity\"}]}",
        0,
    ))]);
    let api = GitLabApi::new(fake);
    assert_eq!(
        api.graphql(
            "gitlab.com",
            "query {}",
            &json!({}),
            &CancellationToken::new()
        )
        .await
        .expect_err("limit")
        .code,
        "too-large"
    );

    let fake = Fake::new(vec![Ok(output(
        "{\"errors\": [{\"message\": \"401 Unauthorized\"}]}",
        0,
    ))]);
    let api = GitLabApi::new(fake);
    assert_eq!(
        api.graphql(
            "gitlab.com",
            "query {}",
            &json!({}),
            &CancellationToken::new()
        )
        .await
        .expect_err("auth")
        .code,
        "unauthenticated"
    );

    let fake = Fake::new(vec![Ok(output("{\"data\": null}", 0))]);
    let api = GitLabApi::new(fake);
    assert_eq!(
        api.graphql(
            "gitlab.com",
            "query {}",
            &json!({}),
            &CancellationToken::new()
        )
        .await
        .expect_err("no data")
        .message,
        "GitLab returned no GraphQL data"
    );
}

#[tokio::test]
async fn classifies_writes() {
    let fake = Fake::new(vec![Ok(output("{\"id\": 1}", 0))]);
    let api = GitLabApi::new(fake);
    assert_eq!(
        api.write(
            "gitlab.com",
            &["-X".to_owned(), "POST".to_owned()],
            &CancellationToken::new(),
            None
        )
        .await,
        WriteResult::Accepted(json!({"id": 1}))
    );

    let cases = [
        ("gh: Forbidden (HTTP 403)", 1, ActionFailureCode::Failed),
        (
            "gh: Unauthorized (HTTP 401)",
            1,
            ActionFailureCode::Unauthenticated,
        ),
        ("gh: Server Error (HTTP 500)", 1, ActionFailureCode::Unknown),
        ("connection reset", 1, ActionFailureCode::Unknown),
    ];
    for (stderr, code, expected) in cases {
        let fake = Fake::new(vec![Ok(failure_output(stderr, code))]);
        let api = GitLabApi::new(fake);
        let WriteResult::Refused { failure, .. } = api
            .write(
                "gitlab.com",
                &["-X".to_owned(), "POST".to_owned()],
                &CancellationToken::new(),
                None,
            )
            .await
        else {
            panic!("refused");
        };
        assert_eq!(failure.code, expected, "{stderr}");
    }

    let fake = Fake::new(vec![Err(GlabError::Timeout {
        command: "api".to_owned(),
        millis: 10,
    })]);
    let api = GitLabApi::new(fake);
    let WriteResult::Refused { failure, .. } = api
        .write("gitlab.com", &[], &CancellationToken::new(), None)
        .await
    else {
        panic!("refused");
    };
    assert_eq!(failure.code, ActionFailureCode::Unknown);
}

#[tokio::test]
async fn classifies_mutations() {
    let fake = Fake::new(vec![Ok(output(
        "{\"data\": {\"mutation\": {\"errors\": [\"bad\"]}}}",
        0,
    ))]);
    let api = GitLabApi::new(fake);
    assert_eq!(
        api.mutate(
            "gitlab.com",
            "mutation {}",
            &json!({}),
            "mutation",
            &CancellationToken::new()
        )
        .await,
        MutationOutcome::Failure(dsh_forge::ForgeActionFailure {
            code: ActionFailureCode::Failed,
            message: "bad".to_owned()
        })
    );

    let fake = Fake::new(vec![Ok(output(
        "{\"errors\": [{\"message\": \"forbidden\"}]}",
        0,
    ))]);
    let api = GitLabApi::new(fake);
    assert_eq!(
        api.mutate(
            "gitlab.com",
            "mutation {}",
            &json!({}),
            "mutation",
            &CancellationToken::new()
        )
        .await,
        MutationOutcome::Failure(dsh_forge::ForgeActionFailure {
            code: ActionFailureCode::Failed,
            message: "forbidden".to_owned()
        })
    );

    let fake = Fake::new(vec![Ok(output("{}", 0))]);
    let api = GitLabApi::new(fake);
    let MutationOutcome::Failure(failure) = api
        .mutate(
            "gitlab.com",
            "mutation {}",
            &json!({}),
            "mutation",
            &CancellationToken::new(),
        )
        .await
    else {
        panic!("failure");
    };
    assert_eq!(failure.code, ActionFailureCode::Unknown);
}
