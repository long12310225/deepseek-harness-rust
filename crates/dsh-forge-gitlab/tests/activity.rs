//! Reading merge-request activity.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use dsh_forge::{
    ChangeRequestActivityKind, ChangeRequestRef, Forge, ForgeCommit, RepositoryRef, ReviewVerdict,
};
use dsh_forge_gitlab::{
    ActivityNote, GitLabApi, GlabError, GlabOutput, GlabRunner, note_entries, read_activity,
    with_listed_commit_names,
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

fn output(value: Value) -> GlabOutput {
    GlabOutput {
        exit_code: 0,
        stdout: value.to_string(),
        stderr: String::new(),
    }
}

fn note(body: &str, at: &str, system: bool, action: Option<&str>, position: Option<&str>) -> Value {
    json!({
        "system": system,
        "body": body,
        "createdAt": at,
        "url": format!("https://gitlab.com/note/{at}"),
        "author": {"username": "alice", "avatarUrl": null, "bot": false},
        "position": position.map(|kind| json!({"positionType": kind})),
        "systemNoteMetadata": action.map(|action| json!({"action": action}))
    })
}

#[tokio::test]
async fn maps_notes_state_changes_and_truncation() {
    let upload = "0123456789abcdef0123456789abcdef";
    let notes = json!([
        note(
            &format!("hello ](/uploads/{upload}/a.png)"),
            "2026-01-01T00:00:01Z",
            false,
            None,
            None
        ),
        note(
            "approved this merge request",
            "2026-01-01T00:00:02Z",
            true,
            Some("approved"),
            None
        ),
        note(
            "diff one",
            "2026-01-01T00:00:03Z",
            false,
            None,
            Some("text")
        ),
        note(
            "diff two",
            "2026-01-01T00:00:04Z",
            false,
            None,
            Some("text")
        ),
        note(
            "requested review from @bob and @carol",
            "2026-01-01T00:00:05Z",
            true,
            Some("reviewer"),
            None
        ),
        note(
            "<code class=\"idiff\">Old</code> to <code class=\"idiff\">New</code>",
            "2026-01-01T00:00:06Z",
            true,
            Some("title"),
            None
        ),
        note(
            "<ul><li>0123456 - Fix &lt;x&gt;</li></ul>",
            "2026-01-01T00:00:07Z",
            true,
            Some("commit"),
            None
        ),
        note(
            "enabled an automatic merge when the pipeline succeeds",
            "2026-01-01T00:00:08Z",
            true,
            Some("merge"),
            None
        ),
        note(
            "**closed** with `done`",
            "2026-01-01T00:00:09Z",
            true,
            Some("mystery"),
            None
        )
    ]);
    let graphql = json!({"data": {"project": {
        "id": "gid://gitlab/Project/42",
        "mergeRequest": {
            "userPermissions": {"createNote": true},
            "notes": {"pageInfo": {"hasPreviousPage": true}, "nodes": notes}
        }
    }}});
    let states = json!([
        {"state": "merged", "created_at": "2026-01-01T00:00:10Z", "user": {"username": "bob", "avatar_url": null}},
        {"state": "locked", "created_at": "2026-01-01T00:00:11Z", "user": null}
    ]);
    let fake = Fake::new(vec![Ok(output(graphql)), Ok(output(states))]);
    let api = GitLabApi::new(fake);
    let activity = read_activity(&api, &reference(), &CancellationToken::new())
        .await
        .expect("activity");
    assert!(activity.viewer_can_comment);
    assert!(activity.truncated);
    let kinds: Vec<&ChangeRequestActivityKind> =
        activity.items.iter().map(|item| &item.kind).collect();
    assert!(matches!(
        kinds[0],
        ChangeRequestActivityKind::Comment { .. }
    ));
    assert_eq!(
        kinds[1],
        &ChangeRequestActivityKind::Review {
            verdict: ReviewVerdict::Approved,
            body: String::new(),
            comments: 0,
            url: Some("https://gitlab.com/note/2026-01-01T00:00:02Z".to_owned())
        }
    );
    assert_eq!(
        kinds[2],
        &ChangeRequestActivityKind::Review {
            verdict: ReviewVerdict::Commented,
            body: String::new(),
            comments: 2,
            url: Some("https://gitlab.com/note/2026-01-01T00:00:03Z".to_owned())
        }
    );
    assert_eq!(
        kinds[3],
        &ChangeRequestActivityKind::ReviewRequested {
            reviewer: Some("bob".to_owned())
        }
    );
    assert_eq!(
        kinds[4],
        &ChangeRequestActivityKind::ReviewRequested {
            reviewer: Some("carol".to_owned())
        }
    );
    assert_eq!(
        kinds[5],
        &ChangeRequestActivityKind::Renamed {
            from: "Old".to_owned(),
            to: "New".to_owned()
        }
    );
    assert_eq!(
        kinds[6],
        &ChangeRequestActivityKind::Commit {
            sha: "0123456".to_owned(),
            title: "Fix <x>".to_owned()
        }
    );
    assert_eq!(kinds[7], &ChangeRequestActivityKind::AutoMergeEnabled);
    assert_eq!(
        kinds[8],
        &ChangeRequestActivityKind::Other {
            text: "closed with done".to_owned()
        }
    );
    assert_eq!(kinds[9], &ChangeRequestActivityKind::Merged);
    assert_eq!(
        kinds[10],
        &ChangeRequestActivityKind::Other {
            text: "locked".to_owned()
        }
    );
    let ChangeRequestActivityKind::Comment { body, .. } = &kinds[0] else {
        panic!("comment");
    };
    assert!(body.contains(&format!(
        "https://gitlab.com/-/project/42/uploads/{upload}/a.png"
    )));
}

#[tokio::test]
async fn groups_diff_comments_and_expands_commit_names() {
    let notes = vec![ActivityNote {
        system: false,
        body: "x".to_owned(),
        created_at: "2026-01-01T00:00:00Z".to_owned(),
        url: None,
        author: None,
        position: Some("text".to_owned()),
        action: None,
    }];
    let items = note_entries("gitlab.com", "gid://gitlab/Project/42", &notes);
    assert_eq!(items.len(), 1);
    assert_eq!(
        items[0].kind,
        ChangeRequestActivityKind::Review {
            verdict: ReviewVerdict::Commented,
            body: String::new(),
            comments: 1,
            url: None
        }
    );

    let items = vec![
        dsh_forge::ChangeRequestActivityItem {
            at: "t".to_owned(),
            actor: None,
            kind: ChangeRequestActivityKind::Commit {
                sha: "abc".to_owned(),
                title: "One".to_owned(),
            },
        },
        dsh_forge::ChangeRequestActivityItem {
            at: "t".to_owned(),
            actor: None,
            kind: ChangeRequestActivityKind::Commit {
                sha: "def".to_owned(),
                title: "Two".to_owned(),
            },
        },
    ];
    let expanded = with_listed_commit_names(
        items,
        &[
            ForgeCommit {
                sha: "abcdef".to_owned(),
                parent: None,
                title: "One".to_owned(),
                author: None,
                authored_at: "t".to_owned(),
            },
            ForgeCommit {
                sha: "def123".to_owned(),
                parent: None,
                title: "Two".to_owned(),
                author: None,
                authored_at: "t".to_owned(),
            },
        ],
    );
    assert_eq!(
        expanded[0].kind,
        ChangeRequestActivityKind::Commit {
            sha: "abcdef".to_owned(),
            title: "One".to_owned()
        }
    );
    assert_eq!(
        expanded[1].kind,
        ChangeRequestActivityKind::Commit {
            sha: "def123".to_owned(),
            title: "Two".to_owned()
        }
    );
}

#[tokio::test]
async fn refuses_a_missing_merge_request_and_a_bad_state_list() {
    let fake = Fake::new(vec![Ok(output(json!({"data": {"project": {
        "id": "gid://gitlab/Project/42", "mergeRequest": null
    }}})))]);
    let api = GitLabApi::new(fake);
    assert_eq!(
        read_activity(&api, &reference(), &CancellationToken::new())
            .await
            .expect_err("missing")
            .code,
        "not-found"
    );

    let graphql = json!({"data": {"project": {
        "id": "gid://gitlab/Project/42",
        "mergeRequest": {
            "userPermissions": {"createNote": true},
            "notes": {"pageInfo": {"hasPreviousPage": false}, "nodes": []}
        }
    }}});
    let fake = Fake::new(vec![
        Ok(output(graphql)),
        Ok(output(json!({"not": "a list"}))),
    ]);
    let api = GitLabApi::new(fake);
    assert_eq!(
        read_activity(&api, &reference(), &CancellationToken::new())
            .await
            .expect_err("states")
            .message,
        "unexpected GitLab response to the state change read"
    );
}
