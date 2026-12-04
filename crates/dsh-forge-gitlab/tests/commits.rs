//! Reading merge-request commits.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use dsh_forge::{ChangeRequestRef, Forge, RepositoryRef};
use dsh_forge_gitlab::{GitLabApi, GlabError, GlabOutput, GlabRunner, read_commits};
use serde_json::{Value, json};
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

fn commit(id: &str, parent: Option<&str>, index: u64) -> Value {
    json!({
        "id": id,
        "parent_ids": parent.map(|parent| vec![parent]).unwrap_or_default(),
        "title": format!("Commit {index}"),
        "author_name": if index.is_multiple_of(2) { Value::Null } else { json!("Author") },
        "authored_date": "2026-01-01T00:00:00Z"
    })
}

fn page_body(ids: &[String], total: u64) -> GlabOutput {
    let entries: Vec<Value> = ids
        .iter()
        .enumerate()
        .map(|(index, id)| commit(id, None, index as u64))
        .collect();
    GlabOutput {
        exit_code: 0,
        stdout: format!(
            "HTTP/2 200\r\nx-total: {total}\r\n\r\n{}",
            Value::Array(entries)
        ),
        stderr: String::new(),
    }
}

#[tokio::test]
async fn lists_the_oldest_commits_first() {
    let ids: Vec<String> = (0..3).map(|index| format!("sha{index}")).collect();
    let fake = Fake::new(vec![Ok(page_body(&ids, 3))]);
    let api = GitLabApi::new(fake);
    let list = read_commits(&api, &reference(), 10, &CancellationToken::new())
        .await
        .expect("commits");
    assert_eq!(list.head_sha, "sha0");
    assert_eq!(
        list.commits
            .iter()
            .map(|commit| commit.sha.as_str())
            .collect::<Vec<_>>(),
        vec!["sha2", "sha1", "sha0"]
    );
    assert!(!list.truncated);
    assert_eq!(list.commits[0].author, None);
    assert_eq!(list.commits[1].author.as_deref(), Some("Author"));
}

#[tokio::test]
async fn limits_to_the_oldest_entries() {
    let ids: Vec<String> = (0..3).map(|index| format!("sha{index}")).collect();
    let fake = Fake::new(vec![Ok(page_body(&ids, 3))]);
    let api = GitLabApi::new(fake);
    let list = read_commits(&api, &reference(), 1, &CancellationToken::new())
        .await
        .expect("commits");
    assert_eq!(list.commits.len(), 1);
    assert_eq!(list.commits[0].sha, "sha2");
    assert!(list.truncated);
}

#[tokio::test]
async fn follows_each_page_holding_the_oldest_entries() {
    let first: Vec<String> = (0..100).map(|index| format!("sha{index:03}")).collect();
    let second: Vec<String> = (100..200).map(|index| format!("sha{index:03}")).collect();
    let third: Vec<String> = (200..250).map(|index| format!("sha{index:03}")).collect();
    let fake = Fake::new(vec![
        Ok(page_body(&first, 250)),
        Ok(page_body(&second, 250)),
        Ok(page_body(&third, 250)),
    ]);
    let api = GitLabApi::new(fake.clone());
    let list = read_commits(&api, &reference(), 250, &CancellationToken::new())
        .await
        .expect("commits");
    assert_eq!(list.commits.len(), 250);
    assert_eq!(list.commits[0].sha, "sha249");
    assert_eq!(list.commits[249].sha, "sha000");
    assert!(!list.truncated);
    let calls = fake.calls.lock().expect("calls");
    assert_eq!(calls.len(), 3);
    assert!(calls[1][4].contains("page=2"));
}

#[tokio::test]
async fn refuses_an_empty_or_malformed_listing() {
    let fake = Fake::new(vec![Ok(GlabOutput {
        exit_code: 0,
        stdout: "HTTP/2 200\r\nx-total: 0\r\n\r\n[]".to_owned(),
        stderr: String::new(),
    })]);
    let api = GitLabApi::new(fake);
    assert_eq!(
        read_commits(&api, &reference(), 10, &CancellationToken::new())
            .await
            .expect_err("empty")
            .message,
        "merge request 4 lists no commits"
    );

    let fake = Fake::new(vec![Ok(GlabOutput {
        exit_code: 0,
        stdout: "HTTP/2 200\r\nx-total: 1\r\n\r\n[{\"id\": 4}]".to_owned(),
        stderr: String::new(),
    })]);
    let api = GitLabApi::new(fake);
    assert_eq!(
        read_commits(&api, &reference(), 10, &CancellationToken::new())
            .await
            .expect_err("malformed")
            .message,
        "unexpected GitLab response to the commit listing"
    );

    let fake = Fake::new(vec![Ok(GlabOutput {
        exit_code: 1,
        stdout: String::new(),
        stderr: "glab: Not Found (HTTP 404)".to_owned(),
    })]);
    let api = GitLabApi::new(fake);
    assert_eq!(
        read_commits(&api, &reference(), 10, &CancellationToken::new())
            .await
            .expect_err("not found")
            .code,
        "not-found"
    );
}
