//! GitLab review ids and hunk cutting.

use dsh_forge_gitlab::{discussion_of, draft_comment_id, hunk_until, note_of};

#[test]
fn reads_draft_and_published_note_ids() {
    assert_eq!(draft_comment_id(7), "draft-7");
    assert_eq!(note_of("721587"), Some((false, "721587".to_owned())));
    assert_eq!(note_of("draft-4646"), Some((true, "4646".to_owned())));
    for id in [
        "",
        "0",
        "draft-",
        "draft-x",
        "1/2",
        "../1",
        "12345678901234567890",
    ] {
        assert_eq!(note_of(id), None, "{id}");
    }
    let discussion = "a".repeat(40);
    assert_eq!(discussion_of(&discussion), Some(discussion.clone()));
    for id in [
        "draft-42".to_owned(),
        "A".repeat(40),
        "a".repeat(39),
        format!("{discussion}/notes"),
    ] {
        assert_eq!(discussion_of(&id), None, "{id}");
    }
}

#[test]
fn cuts_the_hunk_that_holds_a_line() {
    let patch = "--- a/f\n+++ b/f\n@@ -1,3 +1,3 @@\n a\n-b\n+B\n c\n\\ No newline at end of file\n@@ -10,2 +10,3 @@\n x\n+y\n z\n";
    assert_eq!(
        hunk_until(Some(patch), 'R', 2).as_deref(),
        Some("@@ -1,2 +1,2 @@\n a\n-b\n+B")
    );
    assert_eq!(
        hunk_until(Some(patch), 'L', 2).as_deref(),
        Some("@@ -1,2 +1,1 @@\n a\n-b")
    );
    assert_eq!(
        hunk_until(Some(patch), 'R', 11).as_deref(),
        Some("@@ -10,1 +10,2 @@\n x\n+y")
    );
    assert_eq!(
        hunk_until(Some(patch), 'R', 3).as_deref(),
        Some("@@ -1,3 +1,3 @@\n a\n-b\n+B\n c")
    );
    assert_eq!(hunk_until(None, 'R', 1), None);
    assert_eq!(hunk_until(Some(patch), 'R', 7), None);
    assert_eq!(hunk_until(Some(""), 'R', 1), None);
    assert_eq!(
        hunk_until(Some("@@ -1,5 +1,5 @@\n a\n@@ -9 +9 @@\n b\n"), 'R', 1),
        None
    );
}

use async_trait::async_trait;
use dsh_forge::{
    ChangeRequestRef, DiffSide, Forge, ForgeReviewEvent, RepositoryRef, ReviewSubject,
};
use dsh_forge_gitlab::{
    GitLabApi, GlabError, GlabOutput, GlabRunner, ReviewLimits, VersionFilePatch,
    read_review_threads,
};
use serde_json::json;
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use tokio_util::sync::CancellationToken;

const HEAD: &str = "0123456789abcdef0123456789abcdef01234567";
const DISCUSSION: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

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

fn output(value: serde_json::Value) -> GlabOutput {
    GlabOutput {
        exit_code: 0,
        stdout: value.to_string(),
        stderr: String::new(),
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

fn rights() -> serde_json::Value {
    json!({"data": {
        "currentUser": {"username": "me", "avatarUrl": null},
        "project": {"mergeRequest": {
            "userPermissions": {"createNote": true},
            "reviewers": {"nodes": []},
            "discussions": {
                "pageInfo": {"hasNextPage": false, "endCursor": null},
                "nodes": [{
                    "id": format!("gid://gitlab/Discussion/{DISCUSSION}"),
                    "resolvable": true,
                    "userPermissions": {"resolveNote": true},
                    "notes": {"pageInfo": {"hasNextPage": false}, "nodes": [
                        {"id": "gid://gitlab/Note/11", "userPermissions": {"adminNote": true}}
                    ]}
                }]
            }
        }}
    }})
}

fn discussion() -> serde_json::Value {
    json!([{
        "id": DISCUSSION,
        "notes": [{
            "id": 11, "type": "DiffNote", "body": "Hi", "system": false,
            "created_at": "2026-01-01T00:00:00Z", "resolved": false,
            "author": {"username": "alice", "avatar_url": null},
            "position": {
                "base_sha": "base", "head_sha": HEAD, "position_type": "text",
                "old_path": "src/a.rs", "new_path": "src/a.rs",
                "old_line": null, "new_line": 2, "line_range": null
            }
        }]
    }])
}

fn versions(head: &str) -> serde_json::Value {
    json!([{"id": 12, "head_commit_sha": head, "state": "with_files"}])
}

fn limits() -> ReviewLimits {
    ReviewLimits {
        max_review_threads: 100,
        max_output_bytes: 1_000_000,
        max_concurrent_requests: 2,
    }
}

fn file_patch() -> VersionFilePatch {
    Arc::new(|_file| Box::pin(async { Some("@@ -1,3 +1,3 @@\n a\n-b\n+B\n c\n".to_owned()) }))
}

#[tokio::test]
async fn reads_review_threads_with_permissions() {
    let fake = Fake::new(vec![
        Ok(output(rights())),
        Ok(output(discussion())),
        Ok(output(json!([]))),
        Ok(output(
            json!({"user_has_approved": false, "user_can_approve": true}),
        )),
        Ok(output(versions(HEAD))),
    ]);
    let api = GitLabApi::new(fake);
    let data = read_review_threads(
        &api,
        &reference(),
        HEAD,
        limits(),
        &file_patch(),
        &CancellationToken::new(),
    )
    .await
    .expect("threads");
    assert_eq!(data.viewer.as_deref(), Some("me"));
    assert!(data.viewer_can_review);
    assert_eq!(
        data.review_events,
        vec![ForgeReviewEvent::Comment, ForgeReviewEvent::Approve]
    );
    let thread = &data.threads[0];
    assert_eq!(thread.id, DISCUSSION);
    assert_eq!(thread.path, "src/a.rs");
    assert_eq!(thread.side, DiffSide::Right);
    assert_eq!(thread.subject, ReviewSubject::Line);
    assert_eq!(thread.current.as_ref().expect("current").commit, HEAD);
    assert_eq!(thread.comments[0].body, "Hi");
    assert!(thread.comments[0].viewer_can_edit);
    assert_eq!(data.pending_review, None);
    assert!(!data.truncated);
}

#[tokio::test]
async fn refuses_a_moved_head() {
    let fake = Fake::new(vec![
        Ok(output(rights())),
        Ok(output(discussion())),
        Ok(output(json!([]))),
        Ok(output(
            json!({"user_has_approved": false, "user_can_approve": false}),
        )),
        Ok(output(versions("89abcdef0123456789abcdef0123456789abcdef"))),
    ]);
    let api = GitLabApi::new(fake);
    assert_eq!(
        read_review_threads(
            &api,
            &reference(),
            HEAD,
            limits(),
            &file_patch(),
            &CancellationToken::new()
        )
        .await
        .expect_err("stale")
        .code,
        "stale"
    );
}
