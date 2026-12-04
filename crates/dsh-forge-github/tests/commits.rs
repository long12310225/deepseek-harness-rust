//! Listing pull-request commits through GraphQL pages.

use std::collections::VecDeque;
use std::sync::Mutex;

use async_trait::async_trait;
use dsh_forge::{ChangeRequestRef, Forge, ForgeFailure, RepositoryRef};
use dsh_forge_github::{CommitListingError, GraphqlReader, list_commits};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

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

fn node(
    sha: &str,
    title: &str,
    user: Option<&str>,
    name: Option<&str>,
    parent: Option<&str>,
) -> Value {
    json!({
        "commit": {
            "oid": sha,
            "messageHeadline": title,
            "authoredDate": "2026-01-01T00:00:00Z",
            "author": if user.is_none() && name.is_none() {
                Value::Null
            } else {
                json!({
                    "name": name,
                    "user": user.map(|login| json!({"login": login}))
                })
            },
            "parents": {"nodes": parent.map(|oid| vec![json!({"oid": oid})]).unwrap_or_default()}
        }
    })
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
            "commits": {
                "totalCount": total,
                "pageInfo": {"hasNextPage": has_next, "endCursor": end_cursor},
                "nodes": nodes
            }
        }}}
    })
}

#[tokio::test]
async fn lists_commits_with_their_authors_and_first_parent() {
    let reader = FakeReader::new(vec![Ok(page(
        "head",
        3,
        false,
        None,
        vec![
            node("a", "One", Some("alice"), None, None),
            node("b", "Two", None, Some("Bob"), Some("a")),
            node("c", "Three", None, None, Some("b")),
        ],
    ))]);
    let list = list_commits(&reader, &reference(), 250, &CancellationToken::new())
        .await
        .expect("list");
    assert_eq!(list.head_sha, "head");
    assert!(!list.truncated);
    assert_eq!(list.commits.len(), 3);
    assert_eq!(list.commits[0].author.as_deref(), Some("alice"));
    assert_eq!(list.commits[1].author.as_deref(), Some("Bob"));
    assert_eq!(list.commits[2].author, None);
    assert_eq!(list.commits[1].parent.as_deref(), Some("a"));
    let calls = reader.calls();
    assert_eq!(calls.len(), 1);
    assert!(calls[0].contains(&"first=100".to_owned()));
    assert!(calls[0].contains(&"owner=octo".to_owned()));
    assert!(!calls[0].iter().any(|arg| arg.starts_with("cursor=")));
}

#[tokio::test]
async fn follows_cursors_and_keeps_the_first_head() {
    let reader = FakeReader::new(vec![
        Ok(page(
            "head",
            4,
            true,
            Some("c1"),
            vec![
                node("a", "One", None, None, None),
                node("b", "Two", None, None, None),
            ],
        )),
        Ok(page(
            "head",
            4,
            false,
            None,
            vec![
                node("c", "Three", None, None, None),
                node("d", "Four", None, None, None),
            ],
        )),
    ]);
    let list = list_commits(&reader, &reference(), 10, &CancellationToken::new())
        .await
        .expect("list");
    assert_eq!(list.commits.len(), 4);
    let calls = reader.calls();
    assert_eq!(calls.len(), 2);
    assert!(calls[1].contains(&"cursor=c1".to_owned()));
}

#[tokio::test]
async fn fails_when_the_head_changes_or_pagination_does_not_advance() {
    let reader = FakeReader::new(vec![
        Ok(page("head", 4, true, Some("c1"), Vec::new())),
        Ok(page("other", 4, false, None, Vec::new())),
    ]);
    assert_eq!(
        list_commits(&reader, &reference(), 10, &CancellationToken::new())
            .await
            .expect_err("head changed"),
        CommitListingError::Failure(
            "The pull request head changed while its commits were read".to_owned()
        )
    );

    let reader = FakeReader::new(vec![
        Ok(page("head", 4, true, Some("c1"), Vec::new())),
        Ok(page("head", 4, true, Some("c1"), Vec::new())),
    ]);
    assert_eq!(
        list_commits(&reader, &reference(), 10, &CancellationToken::new())
            .await
            .expect_err("cursor repeat"),
        CommitListingError::Failure("GitHub commit pagination did not advance".to_owned())
    );
}

#[tokio::test]
async fn reports_a_missing_pull_request_and_an_unexpected_body() {
    let reader = FakeReader::new(vec![Ok(json!({
        "data": {"repository": {"pullRequest": null}}
    }))]);
    assert_eq!(
        list_commits(&reader, &reference(), 10, &CancellationToken::new())
            .await
            .expect_err("missing"),
        CommitListingError::Failure("pull request 7 was not found".to_owned())
    );
    let reader = FakeReader::new(vec![Ok(json!({"data": {"repository": {}}}))]);
    assert_eq!(
        list_commits(&reader, &reference(), 10, &CancellationToken::new())
            .await
            .expect_err("malformed"),
        CommitListingError::Failure("unexpected GitHub response to the commit listing".to_owned())
    );
}

#[tokio::test]
async fn stops_at_the_limit_and_reports_truncation() {
    let reader = FakeReader::new(vec![Ok(page(
        "head",
        5,
        true,
        Some("c1"),
        vec![
            node("a", "One", None, None, None),
            node("b", "Two", None, None, None),
        ],
    ))]);
    let list = list_commits(&reader, &reference(), 2, &CancellationToken::new())
        .await
        .expect("list");
    assert_eq!(list.commits.len(), 2);
    assert!(list.truncated);
    assert_eq!(reader.calls().len(), 1);
}

#[tokio::test]
async fn refuses_an_invalid_repository() {
    let reader = FakeReader::new(Vec::new());
    let mut reference = reference();
    reference.repository.owner = "o o".to_owned();
    assert!(matches!(
        list_commits(&reader, &reference, 10, &CancellationToken::new()).await,
        Err(CommitListingError::InvalidRepository(_))
    ));
    assert!(reader.calls().is_empty());
}
