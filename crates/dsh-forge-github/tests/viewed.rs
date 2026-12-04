//! Reading the viewer's marks on pull-request files.

use std::collections::VecDeque;
use std::sync::Mutex;

use async_trait::async_trait;
use dsh_forge::{ChangeRequestRef, Forge, ForgeFailure, ForgeViewedState, RepositoryRef};
use dsh_forge_github::{GraphqlReader, ViewedReadError, read_viewed};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

const HEAD: &str = "0123456789abcdef0123456789abcdef01234567";

struct FakeReader {
    calls: Mutex<Vec<Vec<String>>>,
    responses: Mutex<VecDeque<Result<Value, ForgeFailure>>>,
}

impl FakeReader {
    fn new(responses: Vec<Result<Value, ForgeFailure>>) -> Self {
        Self {
            calls: Mutex::new(Vec::new()),
            responses: Mutex::new(responses.into()),
        }
    }

    fn calls(&self) -> Vec<Vec<String>> {
        self.calls.lock().expect("calls").clone()
    }
}

#[async_trait]
impl GraphqlReader for FakeReader {
    async fn read(
        &self,
        args: &[String],
        _cancellation: &CancellationToken,
    ) -> Result<Value, ForgeFailure> {
        self.calls.lock().expect("calls").push(args.to_vec());
        self.responses
            .lock()
            .expect("responses")
            .pop_front()
            .expect("response")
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

fn page(
    head: &str,
    total: u64,
    has_next: bool,
    end_cursor: Option<&str>,
    nodes: Vec<Value>,
) -> Value {
    json!({
        "data": {"repository": {"pullRequest": {
            "headRefOid": head,
            "files": {
                "totalCount": total,
                "pageInfo": {"hasNextPage": has_next, "endCursor": end_cursor},
                "nodes": nodes
            }
        }}}
    })
}

fn node(path: &str, state: &str) -> Value {
    json!({"path": path, "viewerViewedState": state})
}

#[tokio::test]
async fn maps_every_mark_state_and_unknown_values() {
    let reader = FakeReader::new(vec![Ok(page(
        HEAD,
        4,
        false,
        None,
        vec![
            node("a.rs", "VIEWED"),
            node("b.rs", "UNVIEWED"),
            node("c.rs", "DISMISSED"),
            node("__proto__", "SOMETHING_NEW"),
        ],
    ))]);
    let files = read_viewed(&reader, &reference(), HEAD, 100, &CancellationToken::new())
        .await
        .expect("marks");
    assert_eq!(files.head_sha, HEAD);
    assert_eq!(files.files["a.rs"], ForgeViewedState::Viewed);
    assert_eq!(files.files["b.rs"], ForgeViewedState::Unviewed);
    assert_eq!(files.files["c.rs"], ForgeViewedState::Dismissed);
    assert_eq!(files.files["__proto__"], ForgeViewedState::Unviewed);
    assert!(!files.truncated);
    let calls = reader.calls();
    assert!(calls[0].contains(&"first=100".to_owned()));
}

#[tokio::test]
async fn follows_file_pages_and_stops_at_the_limit() {
    let reader = FakeReader::new(vec![
        Ok(page(
            HEAD,
            3,
            true,
            Some("c1"),
            vec![node("a.rs", "VIEWED")],
        )),
        Ok(page(HEAD, 3, false, None, vec![node("b.rs", "VIEWED")])),
    ]);
    let files = read_viewed(&reader, &reference(), HEAD, 10, &CancellationToken::new())
        .await
        .expect("marks");
    assert_eq!(files.files.len(), 2);
    let calls = reader.calls();
    assert!(calls[1].contains(&"cursor=c1".to_owned()));

    let reader = FakeReader::new(vec![Ok(page(
        HEAD,
        5,
        true,
        Some("c1"),
        vec![node("a.rs", "VIEWED")],
    ))]);
    let files = read_viewed(&reader, &reference(), HEAD, 1, &CancellationToken::new())
        .await
        .expect("marks");
    assert!(files.truncated);
    assert_eq!(reader.calls().len(), 1);
}

#[tokio::test]
async fn refuses_a_moved_head_and_unreadable_files_or_pages() {
    let reader = FakeReader::new(vec![Ok(page(
        "89abcdef0123456789abcdef0123456789abcdef",
        1,
        false,
        None,
        Vec::new(),
    ))]);
    let error = read_viewed(&reader, &reference(), HEAD, 10, &CancellationToken::new())
        .await
        .expect_err("moved");
    assert_eq!(
        error,
        ViewedReadError::Failure(format!(
            "the pull request head moved from {HEAD} to 89abcdef0123456789abcdef0123456789abcdef"
        ))
    );

    let reader = FakeReader::new(vec![Ok(json!({
        "data": {"repository": {"pullRequest": {"headRefOid": HEAD, "files": null}}}
    }))]);
    assert_eq!(
        read_viewed(&reader, &reference(), HEAD, 10, &CancellationToken::new())
            .await
            .expect_err("files null"),
        ViewedReadError::Failure("GitHub did not list the pull request files".to_owned())
    );

    let reader = FakeReader::new(vec![Ok(json!({
        "data": {"repository": {"pullRequest": null}}
    }))]);
    assert_eq!(
        read_viewed(&reader, &reference(), HEAD, 10, &CancellationToken::new())
            .await
            .expect_err("missing"),
        ViewedReadError::Failure("pull request 7 was not found".to_owned())
    );

    let reader = FakeReader::new(vec![Ok(json!({"data": {"repository": {}}}))]);
    assert_eq!(
        read_viewed(&reader, &reference(), HEAD, 10, &CancellationToken::new())
            .await
            .expect_err("malformed"),
        ViewedReadError::Failure("unexpected GitHub response to the viewed file read".to_owned())
    );

    let reader = FakeReader::new(vec![
        Ok(page(HEAD, 3, true, Some("c1"), Vec::new())),
        Ok(page(HEAD, 3, true, Some("c1"), Vec::new())),
    ]);
    assert_eq!(
        read_viewed(&reader, &reference(), HEAD, 10, &CancellationToken::new())
            .await
            .expect_err("cursor repeat"),
        ViewedReadError::Failure("GitHub file pagination did not advance".to_owned())
    );
}

#[tokio::test]
async fn refuses_an_invalid_head_or_repository() {
    let reader = FakeReader::new(Vec::new());
    assert_eq!(
        read_viewed(&reader, &reference(), "abc", 10, &CancellationToken::new())
            .await
            .expect_err("head"),
        ViewedReadError::InvalidHead("abc".to_owned())
    );
    let mut reference = reference();
    reference.repository.name = "..".to_owned();
    assert!(matches!(
        read_viewed(&reader, &reference, HEAD, 10, &CancellationToken::new()).await,
        Err(ViewedReadError::InvalidRepository(_))
    ));
    assert!(reader.calls().is_empty());
}
