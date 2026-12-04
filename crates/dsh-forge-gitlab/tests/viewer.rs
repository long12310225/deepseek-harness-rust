//! Reading the signed-in user's merge-request lists.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use dsh_forge::{
    ChangeRequestRef, ChecksRollup, Forge, ForgeViewerFilter, ForgeViewerQuery, RepositoryName,
    RepositoryRef, ReviewDecision,
};
use dsh_forge_gitlab::{
    GitLabApi, GlabError, GlabOutput, GlabRunner, count_viewer_lists, read_involved_list,
    read_viewer_list, read_viewer_name,
};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

struct Fake {
    outputs: Mutex<VecDeque<Result<GlabOutput, GlabError>>>,
}

impl Fake {
    fn new(outputs: Vec<Result<GlabOutput, GlabError>>) -> Arc<Self> {
        Arc::new(Self {
            outputs: Mutex::new(outputs.into()),
        })
    }
}

#[async_trait]
impl GlabRunner for Fake {
    async fn run(
        &self,
        _args: &[String],
        _input: Option<Vec<u8>>,
        _cancellation: &CancellationToken,
    ) -> Result<GlabOutput, GlabError> {
        self.outputs
            .lock()
            .expect("outputs")
            .pop_front()
            .expect("output")
    }
}

fn data(value: Value) -> GlabOutput {
    GlabOutput {
        exit_code: 0,
        stdout: json!({"data": value}).to_string(),
        stderr: String::new(),
    }
}

fn scope(filter: ForgeViewerFilter) -> ForgeViewerQuery {
    ForgeViewerQuery {
        host: "gitlab.com".to_owned(),
        filter,
        repository: None,
        limit: 10,
    }
}

fn row(iid: &str, updated_at: &str, reviewer_state: Option<&str>) -> Value {
    json!({
        "iid": iid,
        "title": "Title",
        "webUrl": format!("https://gitlab.com/group/sub/app/-/merge_requests/{iid}"),
        "draft": false,
        "updatedAt": updated_at,
        "diffHeadSha": "0123456789abcdef0123456789abcdef01234567",
        "approved": true,
        "author": {"username": "bob", "avatarUrl": "/uploads/bob.png", "bot": false},
        "project": {"fullPath": "group/sub/app"},
        "headPipeline": {"status": "SUCCESS"},
        "reviewers": {"nodes": [{"username": "me", "mergeRequestInteraction": {"reviewState": reviewer_state}}]}
    })
}

#[tokio::test]
async fn reads_the_review_requested_list() {
    let mut missing_head = row("5", "2026-01-03T00:00:00Z", None);
    missing_head["diffHeadSha"] = Value::Null;
    let fake = Fake::new(vec![Ok(data(json!({"currentUser": {
        "username": "me",
        "list": {"count": 2, "nodes": [
            row("4", "2026-01-02T00:00:00Z", Some("UNREVIEWED")),
            missing_head
        ]}
    }})))]);
    let api = GitLabApi::new(fake);
    let list = read_viewer_list(
        &api,
        ForgeViewerFilter::ReviewRequested,
        &scope(ForgeViewerFilter::ReviewRequested),
        &CancellationToken::new(),
    )
    .await
    .expect("list");
    assert_eq!(list.viewer, "me");
    assert_eq!(list.total, 2);
    assert_eq!(list.items.len(), 1);
    let item = &list.items[0];
    assert_eq!(
        item.reference,
        ChangeRequestRef {
            repository: RepositoryRef {
                forge: Forge::GitLab,
                host: "gitlab.com".to_owned(),
                owner: "group/sub".to_owned(),
                name: "app".to_owned(),
            },
            number: 4,
        }
    );
    assert_eq!(item.checks_rollup, ChecksRollup::Success);
    assert_eq!(item.review_decision, ReviewDecision::Approved);
    assert_eq!(item.author.as_ref().expect("author").login, "bob");
    assert_eq!(
        item.author.as_ref().expect("author").avatar_url.as_deref(),
        Some("https://gitlab.com/uploads/bob.png")
    );
    assert!(item.viewer_request.is_some());
}

#[tokio::test]
async fn merges_the_involved_connections() {
    let fake = Fake::new(vec![Ok(data(json!({"currentUser": {
        "username": "me",
        "reviewed": {"count": 1, "nodes": [row("4", "2026-01-01T00:00:00Z", Some("APPROVED"))]},
        "assigned": {"count": 2, "nodes": [row("6", "2026-01-03T00:00:00Z", None)]}
    }})))]);
    let api = GitLabApi::new(fake);
    let mut query = scope(ForgeViewerFilter::Involved);
    query.limit = 1;
    let list = read_involved_list(&api, &query, "me", &CancellationToken::new())
        .await
        .expect("list");
    assert_eq!(list.total, 3);
    assert_eq!(list.items.len(), 1);
    assert_eq!(list.items[0].reference.number, 6);
}

#[tokio::test]
async fn counts_lists_and_reads_the_name() {
    let fake = Fake::new(vec![
        Ok(data(json!({"currentUser": {
            "username": "me",
            "awaited": {"count": 1},
            "authored": {"count": 2},
            "reviewed": {"count": 3},
            "assigned": {"count": 4}
        }}))),
        Ok(data(json!({"currentUser": {"username": "me"}}))),
    ]);
    let api = GitLabApi::new(fake);
    let counts = count_viewer_lists(&api, "gitlab.com", "me", &CancellationToken::new())
        .await
        .expect("counts");
    assert_eq!(counts.viewer, "me");
    assert_eq!(counts.counts[&ForgeViewerFilter::ReviewRequested], 1);
    assert_eq!(counts.counts[&ForgeViewerFilter::Authored], 2);
    assert_eq!(counts.counts[&ForgeViewerFilter::Involved], 7);
    assert_eq!(
        read_viewer_name(&api, "gitlab.com", &CancellationToken::new())
            .await
            .expect("name"),
        "me"
    );
}

#[tokio::test]
async fn refuses_an_unsearchable_project_and_an_anonymous_answer() {
    let fake = Fake::new(Vec::new());
    let api = GitLabApi::new(fake);
    let mut query = scope(ForgeViewerFilter::Authored);
    query.repository = Some(RepositoryName {
        owner: "group/..".to_owned(),
        name: "app".to_owned(),
    });
    assert_eq!(
        read_viewer_list(
            &api,
            ForgeViewerFilter::Authored,
            &query,
            &CancellationToken::new()
        )
        .await
        .expect_err("project")
        .message,
        "the project path cannot be searched"
    );

    let fake = Fake::new(vec![Ok(data(json!({"currentUser": null})))]);
    let api = GitLabApi::new(fake);
    assert_eq!(
        read_viewer_name(&api, "gitlab.com", &CancellationToken::new())
            .await
            .expect_err("anonymous")
            .code,
        "unauthenticated"
    );
}
