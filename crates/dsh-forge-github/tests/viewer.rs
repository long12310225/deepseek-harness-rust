//! Reading the signed-in user's pull-request lists through search.

use std::sync::Mutex;

use async_trait::async_trait;
use dsh_forge::{
    ChangeRequestRef, ChecksRollup, Forge, ForgeFailure, ForgeViewerFilter, ForgeViewerQuery,
    RepositoryName, RepositoryRef, ReviewDecision, ReviewVerdict,
};
use dsh_forge_github::{
    GraphqlReader, ViewerReadError, count_viewer_lists, read_viewer_list, search_text,
};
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

fn query(filter: ForgeViewerFilter, repository: Option<RepositoryName>) -> ForgeViewerQuery {
    ForgeViewerQuery {
        host: "github.com".to_owned(),
        filter,
        repository,
        limit: 10,
    }
}

fn row(owner: &str, name: &str, number: u64, author: Value) -> Value {
    json!({
        "__typename": "PullRequest",
        "number": number,
        "title": "Title",
        "url": format!("https://github.com/{owner}/{name}/pull/{number}"),
        "isDraft": false,
        "updatedAt": "2026-01-01T00:00:00Z",
        "headRefOid": "abc",
        "reviewDecision": "CHANGES_REQUESTED",
        "repository": {"name": name, "owner": {"login": owner}},
        "author": author,
        "commits": {"nodes": [{"commit": {"statusCheckRollup": {"state": "SUCCESS"}}}]},
        "viewerLatestReview": {"state": "APPROVED", "commit": {"oid": "sha"}},
        "viewerLatestReviewRequest": {"requestedReviewer": {"__typename": "Team", "combinedSlug": "org/team"}}
    })
}

#[test]
fn builds_the_search_text_for_each_list() {
    assert_eq!(
        search_text(ForgeViewerFilter::ReviewRequested, None).as_deref(),
        Some("is:pr is:open archived:false review-requested:@me sort:updated-desc")
    );
    assert_eq!(
        search_text(ForgeViewerFilter::Authored, None).as_deref(),
        Some("is:pr is:open archived:false author:@me sort:updated-desc")
    );
    assert_eq!(
        search_text(ForgeViewerFilter::Involved, None).as_deref(),
        Some(
            "is:pr is:open archived:false involves:@me -author:@me -review-requested:@me sort:updated-desc"
        )
    );
    let repository = RepositoryName {
        owner: "octo".to_owned(),
        name: "demo".to_owned(),
    };
    assert_eq!(
        search_text(ForgeViewerFilter::Authored, Some(&repository)).as_deref(),
        Some("is:pr is:open archived:false author:@me repo:octo/demo sort:updated-desc")
    );
    let invalid = RepositoryName {
        owner: "o o".to_owned(),
        name: "demo".to_owned(),
    };
    assert_eq!(
        search_text(ForgeViewerFilter::Authored, Some(&invalid)),
        None
    );
}

#[tokio::test]
async fn reads_a_list_and_maps_each_row() {
    let reader = FakeReader::new(json!({
        "data": {
            "viewer": {"login": "me"},
            "search": {"issueCount": 3, "nodes": [
                row("octo", "demo", 7, json!({"__typename": "Bot", "login": "ci", "avatarUrl": null})),
                {"__typename": "Issue", "number": 1},
                row("o o", "demo", 8, Value::Null)
            ]}
        }
    }));
    let list = read_viewer_list(
        &reader,
        &query(ForgeViewerFilter::Authored, None),
        &CancellationToken::new(),
    )
    .await
    .expect("list");
    assert_eq!(list.viewer, "me");
    assert_eq!(list.total, 3);
    assert_eq!(list.items.len(), 1);
    let item = &list.items[0];
    assert_eq!(
        item.reference,
        ChangeRequestRef {
            repository: RepositoryRef {
                forge: Forge::GitHub,
                host: "github.com".to_owned(),
                owner: "octo".to_owned(),
                name: "demo".to_owned(),
            },
            number: 7,
        }
    );
    assert_eq!(item.url, "https://github.com/octo/demo/pull/7");
    assert_eq!(item.title, "Title");
    assert!(!item.draft);
    assert_eq!(item.head_sha, "abc");
    assert_eq!(item.checks_rollup, ChecksRollup::Success);
    assert_eq!(item.review_decision, ReviewDecision::ChangesRequested);
    assert_eq!(item.author.as_ref().expect("author").login, "ci");
    assert!(item.author.as_ref().expect("author").bot);
    let review = item.viewer_review.as_ref().expect("review");
    assert_eq!(review.verdict, ReviewVerdict::Approved);
    assert_eq!(review.reviewed_sha.as_deref(), Some("sha"));
    assert_eq!(
        item.viewer_request
            .as_ref()
            .expect("request")
            .team
            .as_deref(),
        Some("org/team")
    );
    assert_eq!(item.updated_at, "2026-01-01T00:00:00Z");
}

#[tokio::test]
async fn maps_absent_reviews_and_checks() {
    let mut node = row("octo", "demo", 7, Value::Null);
    node["viewerLatestReview"] = Value::Null;
    node["viewerLatestReviewRequest"] = Value::Null;
    node["commits"]["nodes"][0]["commit"]["statusCheckRollup"] = Value::Null;
    node["reviewDecision"] = Value::Null;
    let reader = FakeReader::new(json!({
        "data": {"viewer": {"login": "me"}, "search": {"issueCount": 1, "nodes": [node]}}
    }));
    let list = read_viewer_list(
        &reader,
        &query(ForgeViewerFilter::Involved, None),
        &CancellationToken::new(),
    )
    .await
    .expect("list");
    let item = &list.items[0];
    assert_eq!(item.checks_rollup, ChecksRollup::None);
    assert_eq!(item.review_decision, ReviewDecision::None);
    assert_eq!(item.author, None);
    assert_eq!(item.viewer_review, None);
    assert_eq!(item.viewer_request, None);
}

#[tokio::test]
async fn counts_every_list() {
    let reader = FakeReader::new(json!({
        "data": {
            "review": {"issueCount": 1},
            "authored": {"issueCount": 2},
            "involved": {"issueCount": 3}
        }
    }));
    let counts = count_viewer_lists(&reader, "github.com", &CancellationToken::new())
        .await
        .expect("counts");
    assert_eq!(counts[&ForgeViewerFilter::ReviewRequested], 1);
    assert_eq!(counts[&ForgeViewerFilter::Authored], 2);
    assert_eq!(counts[&ForgeViewerFilter::Involved], 3);
}

#[tokio::test]
async fn refuses_an_unsearchable_repository_and_malformed_answers() {
    let reader = FakeReader::new(json!(null));
    let repository = RepositoryName {
        owner: "..".to_owned(),
        name: "demo".to_owned(),
    };
    assert_eq!(
        read_viewer_list(
            &reader,
            &query(ForgeViewerFilter::Authored, Some(repository)),
            &CancellationToken::new(),
        )
        .await
        .expect_err("search text"),
        ViewerReadError::Failure("the repository name cannot be searched".to_owned())
    );
    let reader = FakeReader::new(json!({"data": {"viewer": {"login": "me"}}}));
    assert_eq!(
        read_viewer_list(
            &reader,
            &query(ForgeViewerFilter::Authored, None),
            &CancellationToken::new(),
        )
        .await
        .expect_err("list"),
        ViewerReadError::Failure(
            "unexpected GitHub response to the pull request search".to_owned()
        )
    );
    let reader = FakeReader::new(json!({"data": {"review": {"issueCount": 1}}}));
    assert_eq!(
        count_viewer_lists(&reader, "github.com", &CancellationToken::new())
            .await
            .expect_err("counts"),
        ViewerReadError::Failure("unexpected GitHub response to the pull request count".to_owned())
    );
}
