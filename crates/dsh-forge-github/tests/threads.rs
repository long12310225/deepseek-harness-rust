//! Reading review threads at one head commit.

use std::collections::VecDeque;
use std::sync::Mutex;

use async_trait::async_trait;
use dsh_forge::{
    ChangeRequestRef, DiffSide, Forge, ForgeFailure, ForgeReviewEvent, RepositoryRef, ReviewSubject,
};
use dsh_forge_github::{GraphqlReader, ReviewLimits, ReviewReadError, read_review_threads};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

const HEAD: &str = "0123456789abcdef0123456789abcdef01234567";

struct FakeReader {
    responses: Mutex<VecDeque<Value>>,
    calls: Mutex<Vec<Vec<String>>>,
}

impl FakeReader {
    fn new(responses: Vec<Value>) -> Self {
        Self {
            responses: Mutex::new(responses.into()),
            calls: Mutex::new(Vec::new()),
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
        Ok(self
            .responses
            .lock()
            .expect("responses")
            .pop_front()
            .expect("response"))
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

fn limits() -> ReviewLimits {
    ReviewLimits {
        max_review_threads: 100,
        max_output_bytes: 1_000_000,
    }
}

fn comment(id: &str, state: &str, bot: bool) -> Value {
    json!({
        "id": id,
        "state": state,
        "createdAt": "2026-01-01T00:00:00Z",
        "url": "https://github.com/c",
        "body": "Comment",
        "viewerCanUpdate": true,
        "viewerCanDelete": false,
        "author": {"__typename": if bot { "Bot" } else { "User" }, "login": "author", "avatarUrl": null}
    })
}

fn thread(id: &str, resolved: bool, comments: Value) -> Value {
    json!({
        "id": id,
        "isOutdated": false,
        "isResolved": resolved,
        "path": "src/lib.rs",
        "diffSide": "RIGHT",
        "startDiffSide": "RIGHT",
        "line": 5,
        "startLine": 3,
        "originalLine": 4,
        "originalStartLine": 2,
        "subjectType": "LINE",
        "viewerCanReply": true,
        "viewerCanResolve": true,
        "viewerCanUnresolve": false,
        "root": {"nodes": [{
            "diffHunk": "@@ -1 +1 @@",
            "commit": {"oid": HEAD},
            "originalCommit": {"oid": "orig"}
        }]},
        "comments": comments
    })
}

fn page(has_next: bool, end_cursor: Option<&str>, nodes: Vec<Value>) -> Value {
    json!({"pageInfo": {"hasNextPage": has_next, "endCursor": end_cursor}, "nodes": nodes})
}

fn first(
    archived: bool,
    permission: Option<&str>,
    locked: bool,
    viewer_did_author: bool,
    pending: bool,
    threads: Value,
) -> Value {
    json!({"data": {
        "viewer": {"login": "me"},
        "repository": {
            "isArchived": archived,
            "viewerPermission": permission,
            "pullRequest": {
                "id": "PR", "headRefOid": HEAD, "locked": locked, "viewerDidAuthor": viewer_did_author,
                "reviews": {"nodes": if pending {
                    json!([{"id": "R1", "viewerDidAuthor": true, "comments": {"totalCount": 2}}])
                } else { json!([]) }},
                "reviewThreads": threads
            }
        }
    }})
}

#[tokio::test]
async fn maps_threads_comments_and_review_data() {
    let threads = page(
        false,
        None,
        vec![thread(
            "T1",
            false,
            json!({"pageInfo": {"hasNextPage": false, "endCursor": null}, "nodes": [comment("C1", "PENDING", true)]}),
        )],
    );
    let reader = FakeReader::new(vec![first(
        false,
        Some("WRITE"),
        false,
        false,
        true,
        threads,
    )]);
    let data = read_review_threads(
        &reader,
        &reference(),
        HEAD,
        limits(),
        &CancellationToken::new(),
    )
    .await
    .expect("threads");
    assert_eq!(data.head_sha, HEAD);
    assert_eq!(data.viewer.as_deref(), Some("me"));
    assert_eq!(data.pending_review.as_ref().expect("pending").id, "R1");
    assert_eq!(data.pending_review.as_ref().expect("pending").comments, 2);
    assert!(data.viewer_can_review);
    assert_eq!(
        data.review_events,
        vec![
            ForgeReviewEvent::Comment,
            ForgeReviewEvent::Approve,
            ForgeReviewEvent::RequestChanges
        ]
    );
    let thread = &data.threads[0];
    assert_eq!(thread.id, "T1");
    assert_eq!(thread.path, "src/lib.rs");
    assert_eq!(thread.side, DiffSide::Right);
    assert_eq!(thread.subject, ReviewSubject::Line);
    let current = thread.current.as_ref().expect("current");
    assert_eq!(current.commit, HEAD);
    assert_eq!(current.start_line, 3);
    assert_eq!(current.end_line, 5);
    let original = thread.original.as_ref().expect("original");
    assert_eq!(original.commit, "orig");
    assert_eq!(original.start_line, 2);
    assert_eq!(original.end_line, 4);
    assert_eq!(thread.diff_hunk.as_deref(), Some("@@ -1 +1 @@"));
    assert!(!thread.resolved);
    assert!(thread.viewer_can_reply);
    assert!(thread.viewer_can_resolve);
    let comment = &thread.comments[0];
    assert!(comment.pending);
    assert!(comment.author.as_ref().expect("author").bot);
    assert!(comment.viewer_can_edit);
    assert!(!comment.viewer_can_delete);
}

#[tokio::test]
async fn the_author_reviews_with_comment_only_and_a_locked_read_only_allows_none() {
    let threads = page(false, None, Vec::new());
    let reader = FakeReader::new(vec![first(
        false,
        Some("WRITE"),
        false,
        true,
        false,
        threads,
    )]);
    let data = read_review_threads(
        &reader,
        &reference(),
        HEAD,
        limits(),
        &CancellationToken::new(),
    )
    .await
    .expect("threads");
    assert_eq!(data.review_events, vec![ForgeReviewEvent::Comment]);

    let threads = page(false, None, Vec::new());
    let reader = FakeReader::new(vec![first(
        false,
        Some("READ"),
        true,
        false,
        false,
        threads,
    )]);
    let data = read_review_threads(
        &reader,
        &reference(),
        HEAD,
        limits(),
        &CancellationToken::new(),
    )
    .await
    .expect("threads");
    assert!(!data.viewer_can_review);
    assert!(data.review_events.is_empty());
}

#[tokio::test]
async fn reads_following_comment_pages() {
    let threads = page(
        false,
        None,
        vec![thread(
            "T1",
            false,
            json!({"pageInfo": {"hasNextPage": true, "endCursor": "c1"}, "nodes": [comment("C1", "SUBMITTED", false)]}),
        )],
    );
    let reader = FakeReader::new(vec![
        first(false, Some("WRITE"), false, false, false, threads),
        json!({"data": {"node": {"comments": {
            "pageInfo": {"hasNextPage": false, "endCursor": null},
            "nodes": [comment("C2", "SUBMITTED", false)]
        }}}}),
    ]);
    let data = read_review_threads(
        &reader,
        &reference(),
        HEAD,
        limits(),
        &CancellationToken::new(),
    )
    .await
    .expect("threads");
    assert_eq!(data.threads[0].comments.len(), 2);
    assert!(reader.calls()[1].iter().any(|arg| arg == "cursor=c1"));
}

#[tokio::test]
async fn stops_at_the_thread_limit_and_reports_truncation() {
    let threads = page(
        true,
        Some("t1"),
        vec![thread(
            "T1",
            false,
            json!({"pageInfo": {"hasNextPage": false, "endCursor": null}, "nodes": [comment("C1", "SUBMITTED", false)]}),
        )],
    );
    let reader = FakeReader::new(vec![first(
        false,
        Some("WRITE"),
        false,
        false,
        false,
        threads,
    )]);
    let mut limits = limits();
    limits.max_review_threads = 1;
    let data = read_review_threads(
        &reader,
        &reference(),
        HEAD,
        limits,
        &CancellationToken::new(),
    )
    .await
    .expect("threads");
    assert_eq!(data.threads.len(), 1);
    assert!(data.truncated);
    assert_eq!(reader.calls().len(), 1);
}

#[tokio::test]
async fn refuses_a_moved_head_a_missing_pull_request_and_an_unexpected_body() {
    let moved = json!({"data": {"viewer": {"login": "me"}, "repository": {
        "isArchived": false, "viewerPermission": "WRITE", "pullRequest": {
            "id": "PR", "headRefOid": "89abcdef0123456789abcdef0123456789abcdef", "locked": false,
            "viewerDidAuthor": false, "reviews": {"nodes": []},
            "reviewThreads": {"pageInfo": {"hasNextPage": false, "endCursor": null}, "nodes": []}
        }
    }}});
    let reader = FakeReader::new(vec![moved]);
    let error = read_review_threads(
        &reader,
        &reference(),
        HEAD,
        limits(),
        &CancellationToken::new(),
    )
    .await
    .expect_err("moved");
    assert!(matches!(
        error,
        ReviewReadError::Failure(ref failure) if failure.code == "stale"
    ));

    let reader = FakeReader::new(vec![
        json!({"data": {"viewer": {"login": "me"}, "repository": null}}),
    ]);
    let error = read_review_threads(
        &reader,
        &reference(),
        HEAD,
        limits(),
        &CancellationToken::new(),
    )
    .await
    .expect_err("missing");
    assert!(matches!(
        error,
        ReviewReadError::Failure(ref failure) if failure.code == "not-found"
    ));

    let reader = FakeReader::new(vec![json!({"data": {}})]);
    let error = read_review_threads(
        &reader,
        &reference(),
        HEAD,
        limits(),
        &CancellationToken::new(),
    )
    .await
    .expect_err("malformed");
    assert!(matches!(
        error,
        ReviewReadError::Failure(ref failure) if failure.code == "unavailable"
    ));
}
