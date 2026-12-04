//! GitLab review writes over a fake API.

use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use dsh_forge::{
    ChangeRequestRef, DiffSide, Forge, ForgeLineComment, ForgeReviewEvent, ForgeReviewRequest,
    ForgeReviewRequestKind, ForgeReviewWrite, ForgeReviewWriteKind, RepositoryRef,
    ReviewWriteFailureCode,
};
use dsh_forge_gitlab::{
    GitLabApi, GlabError, GlabOutput, GlabRunner, VersionFiles, write_gitlab_review,
};
use serde_json::{Value, json};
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

    fn calls(&self) -> Vec<Vec<String>> {
        self.calls.lock().expect("calls").clone()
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

fn output(value: Value) -> GlabOutput {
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

fn version() -> GlabOutput {
    output(json!([{
        "id": 12, "head_commit_sha": HEAD,
        "base_commit_sha": "base", "start_commit_sha": "start", "real_size": null
    }]))
}

fn files() -> VersionFiles {
    Arc::new(|_version| {
        Box::pin(async {
            Some(BTreeMap::from([(
                "src/a.rs".to_owned(),
                dsh_forge_gitlab_position_file(),
            )]))
        })
    })
}

fn dsh_forge_gitlab_position_file() -> dsh_forge_gitlab::VersionFile {
    dsh_forge_gitlab::VersionFile {
        old_path: "src/a.rs".to_owned(),
        new_path: "src/a.rs".to_owned(),
        diff: "@@ -1,3 +1,3 @@\n a\n-b\n+B\n c\n".to_owned(),
    }
}

fn comment() -> ForgeLineComment {
    ForgeLineComment {
        path: "src/a.rs".to_owned(),
        side: DiffSide::Right,
        start_line: 2,
        end_line: 2,
        body: "Nit".to_owned(),
    }
}

fn write(kind: ForgeReviewWriteKind) -> ForgeReviewWrite {
    ForgeReviewWrite {
        head_sha: HEAD.to_owned(),
        kind,
    }
}

#[tokio::test]
async fn replies_and_refuses_an_unknown_thread() {
    let fake = Fake::new(vec![Ok(version()), Ok(output(json!({})))]);
    let api = GitLabApi::new(fake.clone());
    let result = write_gitlab_review(
        &api,
        &files(),
        &reference(),
        &write(ForgeReviewWriteKind::Reply {
            thread: DISCUSSION.to_owned(),
            body: "Hi".to_owned(),
            pending: false,
        }),
        &CancellationToken::new(),
    )
    .await;
    assert!(result.ok);
    assert!(
        fake.calls()[1]
            .iter()
            .any(|arg| arg.contains(&format!("/discussions/{DISCUSSION}/notes")))
    );

    let fake = Fake::new(vec![Ok(version())]);
    let api = GitLabApi::new(fake.clone());
    let result = write_gitlab_review(
        &api,
        &files(),
        &reference(),
        &write(ForgeReviewWriteKind::Reply {
            thread: "draft-1".to_owned(),
            body: "Hi".to_owned(),
            pending: false,
        }),
        &CancellationToken::new(),
    )
    .await;
    assert_eq!(result.code, Some(ReviewWriteFailureCode::Failed));
    assert_eq!(fake.calls().len(), 1);
}

#[tokio::test]
async fn adds_a_pending_comment_at_its_position() {
    let fake = Fake::new(vec![Ok(version()), Ok(output(json!({"id": 5})))]);
    let api = GitLabApi::new(fake.clone());
    let result = write_gitlab_review(
        &api,
        &files(),
        &reference(),
        &write(ForgeReviewWriteKind::AddPending { comment: comment() }),
        &CancellationToken::new(),
    )
    .await;
    assert!(result.ok);
    let call = &fake.calls()[1];
    assert!(call.iter().any(|arg| arg.contains("/draft_notes")));
}

#[tokio::test]
async fn submits_a_comment_and_refuses_a_review_with_pending_notes() {
    let fake = Fake::new(vec![
        Ok(version()),
        Ok(output(json!({"notes": [{"id": 9}]}))),
    ]);
    let api = GitLabApi::new(fake);
    let result = dsh_forge_gitlab::submit_gitlab_review(
        &api,
        &files(),
        &reference(),
        &ForgeReviewRequest {
            head_sha: HEAD.to_owned(),
            kind: ForgeReviewRequestKind::Comment { comment: comment() },
        },
        &CancellationToken::new(),
    )
    .await;
    assert!(result.ok);
    assert_eq!(
        result.url.as_deref(),
        Some("https://gitlab.com/group/sub/app/-/merge_requests/4#note_9")
    );

    let fake = Fake::new(vec![Ok(version()), Ok(output(json!([{"id": 1}])))]);
    let api = GitLabApi::new(fake);
    let result = dsh_forge_gitlab::submit_gitlab_review(
        &api,
        &files(),
        &reference(),
        &ForgeReviewRequest {
            head_sha: HEAD.to_owned(),
            kind: ForgeReviewRequestKind::Review {
                event: ForgeReviewEvent::Comment,
                body: "x".to_owned(),
                comments: Vec::new(),
            },
        },
        &CancellationToken::new(),
    )
    .await;
    assert_eq!(result.code, Some(ReviewWriteFailureCode::Failed));
    assert!(
        result
            .message
            .expect("message")
            .contains("submit or discard them first")
    );
}

#[tokio::test]
async fn discards_pending_notes() {
    let fake = Fake::new(vec![
        Ok(version()),
        Ok(output(json!([{"id": 1}, {"id": 2}]))),
        Ok(output(json!({}))),
        Ok(output(json!({}))),
    ]);
    let api = GitLabApi::new(fake.clone());
    let result = write_gitlab_review(
        &api,
        &files(),
        &reference(),
        &write(ForgeReviewWriteKind::DiscardPending {
            review: dsh_forge_gitlab::DRAFT_REVIEW.to_owned(),
        }),
        &CancellationToken::new(),
    )
    .await;
    assert!(result.ok);
    assert_eq!(fake.calls().len(), 4);
}
