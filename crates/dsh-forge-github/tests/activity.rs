//! Reading pull-request activity from the timeline.

use std::sync::Mutex;

use async_trait::async_trait;
use dsh_forge::{
    ChangeRequestActivityKind, ChangeRequestRef, Forge, ForgeFailure, RepositoryRef, ReviewVerdict,
};
use dsh_forge_github::{ActivityReadError, GraphqlReader, read_activity, viewer_may_comment};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

struct FakeReader {
    body: Mutex<Option<Value>>,
}

impl FakeReader {
    fn new(body: Value) -> Self {
        Self {
            body: Mutex::new(Some(body)),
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
        Ok(self.body.lock().expect("body").take().expect("body"))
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

fn body(
    archived: bool,
    permission: Option<&str>,
    locked: bool,
    merged: bool,
    has_previous: bool,
    nodes: Vec<Value>,
) -> Value {
    json!({
        "data": {"repository": {
            "isArchived": archived,
            "viewerPermission": permission,
            "pullRequest": {
                "locked": locked,
                "merged": merged,
                "timelineItems": {
                    "pageInfo": {"hasPreviousPage": has_previous},
                    "nodes": nodes
                }
            }
        }}
    })
}

fn account(typename: &str, login: &str, avatar: Option<&str>) -> Value {
    json!({"__typename": typename, "login": login, "avatarUrl": avatar})
}

#[tokio::test]
async fn maps_every_timeline_entry() {
    let nodes = vec![
        json!({"__typename": "PullRequestCommit", "commit": {
            "oid": "abc", "messageHeadline": "Commit", "committedDate": "2026-01-01T00:00:00Z",
            "author": {"user": account("User", "alice", None)}
        }}),
        json!({"__typename": "IssueComment", "createdAt": "2026-01-01T00:01:00Z", "url": "https://github.com/c", "body": "Hi", "author": account("User", "bob", Some("https://a"))}),
        json!({"__typename": "PullRequestReview", "createdAt": "2026-01-01T00:02:00Z", "submittedAt": null, "url": "https://github.com/r", "body": "LGTM", "state": "APPROVED", "author": null, "comments": {"totalCount": 2}}),
        json!({"__typename": "PullRequestReview", "createdAt": "2026-01-01T00:03:00Z", "submittedAt": "2026-01-01T00:03:00Z", "url": "https://github.com/p", "body": "", "state": "PENDING", "author": null, "comments": {"totalCount": 0}}),
        json!({"__typename": "ReviewRequestedEvent", "createdAt": "2026-01-01T00:04:00Z", "actor": account("User", "carol", None), "requestedReviewer": {"combinedSlug": "org/team"}}),
        json!({"__typename": "RenamedTitleEvent", "createdAt": "2026-01-01T00:05:00Z", "actor": null, "previousTitle": "Old", "currentTitle": "New"}),
        json!({"__typename": "MergedEvent", "createdAt": "2026-01-01T00:06:00Z", "actor": null}),
        json!({"__typename": "ClosedEvent", "createdAt": "2026-01-01T00:07:00Z", "actor": null}),
        json!({"__typename": "ReopenedEvent", "createdAt": "2026-01-01T00:08:00Z", "actor": null}),
        json!({"__typename": "ReadyForReviewEvent", "createdAt": "2026-01-01T00:09:00Z", "actor": null}),
        json!({"__typename": "ConvertToDraftEvent", "createdAt": "2026-01-01T00:10:00Z", "actor": null}),
        json!({"__typename": "HeadRefForcePushedEvent", "createdAt": "2026-01-01T00:11:00Z", "actor": null}),
        json!({"__typename": "AutoMergeEnabledEvent", "createdAt": "2026-01-01T00:12:00Z", "actor": null}),
        json!({"__typename": "AutoMergeDisabledEvent", "createdAt": "2026-01-01T00:13:00Z", "actor": null}),
        Value::Null,
    ];
    let reader = FakeReader::new(body(false, Some("READ"), false, false, true, nodes));
    let activity = read_activity(&reader, &reference(), &CancellationToken::new())
        .await
        .expect("activity");
    assert_eq!(activity.items.len(), 13);
    assert!(activity.truncated);
    assert!(activity.viewer_can_comment);
    assert!(matches!(
        activity.items[0].kind,
        ChangeRequestActivityKind::Commit { .. }
    ));
    assert_eq!(
        activity.items[0].actor.as_ref().expect("actor").login,
        "alice"
    );
    assert_eq!(
        activity.items[1].kind,
        ChangeRequestActivityKind::Comment {
            body: "Hi".to_owned(),
            url: Some("https://github.com/c".to_owned())
        }
    );
    assert_eq!(
        activity.items[2].kind,
        ChangeRequestActivityKind::Review {
            verdict: ReviewVerdict::Approved,
            body: "LGTM".to_owned(),
            comments: 2,
            url: Some("https://github.com/r".to_owned())
        }
    );
    assert_eq!(
        activity.items[3].kind,
        ChangeRequestActivityKind::ReviewRequested {
            reviewer: Some("org/team".to_owned())
        }
    );
    assert_eq!(
        activity.items[4].kind,
        ChangeRequestActivityKind::Renamed {
            from: "Old".to_owned(),
            to: "New".to_owned()
        }
    );
    assert_eq!(activity.items[5].kind, ChangeRequestActivityKind::Merged);
    assert_eq!(activity.items[6].kind, ChangeRequestActivityKind::Closed);
    assert_eq!(activity.items[7].kind, ChangeRequestActivityKind::Reopened);
    assert_eq!(
        activity.items[8].kind,
        ChangeRequestActivityKind::ReadyForReview
    );
    assert_eq!(
        activity.items[9].kind,
        ChangeRequestActivityKind::ConvertedToDraft
    );
    assert_eq!(
        activity.items[10].kind,
        ChangeRequestActivityKind::ForcePushed
    );
    assert_eq!(
        activity.items[11].kind,
        ChangeRequestActivityKind::AutoMergeEnabled
    );
    assert_eq!(
        activity.items[12].kind,
        ChangeRequestActivityKind::AutoMergeDisabled
    );
}

#[tokio::test]
async fn skips_the_close_a_merge_recorded() {
    let nodes = vec![
        json!({"__typename": "ClosedEvent", "createdAt": "t1", "actor": null}),
        json!({"__typename": "ReopenedEvent", "createdAt": "t2", "actor": null}),
        json!({"__typename": "ClosedEvent", "createdAt": "t3", "actor": null}),
    ];
    let reader = FakeReader::new(body(false, Some("WRITE"), false, true, false, nodes));
    let activity = read_activity(&reader, &reference(), &CancellationToken::new())
        .await
        .expect("activity");
    assert_eq!(
        activity
            .items
            .iter()
            .map(|item| item.kind.clone())
            .collect::<Vec<_>>(),
        vec![
            ChangeRequestActivityKind::Closed,
            ChangeRequestActivityKind::Reopened
        ]
    );
    assert!(!activity.truncated);
}

#[test]
fn decides_whether_the_viewer_may_comment() {
    assert!(viewer_may_comment(false, Some("READ"), false));
    assert!(!viewer_may_comment(true, Some("WRITE"), false));
    assert!(!viewer_may_comment(false, Some("READ"), true));
    assert!(viewer_may_comment(false, Some("WRITE"), true));
    assert!(viewer_may_comment(false, Some("ADMIN"), true));
    assert!(!viewer_may_comment(false, None, true));
}

#[tokio::test]
async fn marks_bot_accounts_and_skips_unknown_states() {
    let nodes = vec![
        json!({"__typename": "PullRequestCommit", "commit": {
            "oid": "abc", "messageHeadline": "Commit", "committedDate": "t",
            "author": {"user": account("Bot", "ci", None)}
        }}),
        json!({"__typename": "IssueComment", "createdAt": "t", "url": "u", "body": "b", "author": account("User", "helper[bot]", None)}),
        json!({"__typename": "PullRequestReview", "createdAt": "t", "submittedAt": null, "url": "u", "body": "", "state": "PENDING", "author": null, "comments": {"totalCount": 0}}),
    ];
    let reader = FakeReader::new(body(false, None, false, false, false, nodes));
    let activity = read_activity(&reader, &reference(), &CancellationToken::new())
        .await
        .expect("activity");
    assert_eq!(activity.items.len(), 2);
    assert!(activity.items[0].actor.as_ref().expect("actor").bot);
    assert!(activity.items[1].actor.as_ref().expect("actor").bot);
}

#[tokio::test]
async fn refuses_a_missing_pull_request_and_an_unexpected_entry() {
    let reader = FakeReader::new(body(false, None, false, false, false, Vec::new()));
    let mut missing = body(false, None, false, false, false, Vec::new());
    missing["data"]["repository"]["pullRequest"] = Value::Null;
    let reader_missing = FakeReader::new(missing);
    assert_eq!(
        read_activity(&reader_missing, &reference(), &CancellationToken::new())
            .await
            .expect_err("missing"),
        ActivityReadError::Failure("pull request 7 was not found".to_owned())
    );
    let _ = reader;

    let reader = FakeReader::new(body(
        false,
        None,
        false,
        false,
        false,
        vec![json!({"__typename": "UnknownEvent", "createdAt": "t"})],
    ));
    assert_eq!(
        read_activity(&reader, &reference(), &CancellationToken::new())
            .await
            .expect_err("unknown"),
        ActivityReadError::Failure("unexpected GitHub response to the activity read".to_owned())
    );

    let mut invalid = reference();
    invalid.repository.owner = "o o".to_owned();
    let reader = FakeReader::new(body(false, None, false, false, false, Vec::new()));
    assert!(matches!(
        read_activity(&reader, &invalid, &CancellationToken::new()).await,
        Err(ActivityReadError::InvalidRepository(_))
    ));
}
