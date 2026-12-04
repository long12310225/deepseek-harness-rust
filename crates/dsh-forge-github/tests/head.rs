//! Head-branch lookup and head/base commit mapping.

use dsh_forge::{ChangeRequestRef, Forge, RepositoryRef};
use dsh_forge_github::{
    HeadLookupError, PullRequestCommits, map_head_response, map_pull_request_commits_response,
};
use serde_json::json;

const HEAD: &str = "0123456789abcdef0123456789abcdef01234567";
const BASE: &str = "89abcdef0123456789abcdef0123456789abcdef";

fn repository() -> RepositoryRef {
    RepositoryRef {
        forge: Forge::GitHub,
        host: "github.com".to_owned(),
        owner: "octo".to_owned(),
        name: "demo".to_owned(),
    }
}

#[test]
fn maps_open_non_fork_pull_requests_for_a_branch() {
    let body = json!({"data": {"repository": {
        "defaultBranchRef": {"name": "main"},
        "pullRequests": {"nodes": [
            {"number": 7, "isCrossRepository": false},
            {"number": 8, "isCrossRepository": true},
            {"number": 9, "isCrossRepository": false}
        ]}
    }}});
    assert_eq!(
        map_head_response(&body, &repository(), "feature").expect("head"),
        vec![
            ChangeRequestRef {
                repository: repository(),
                number: 7
            },
            ChangeRequestRef {
                repository: repository(),
                number: 9
            }
        ]
    );
    assert!(
        map_head_response(&body, &repository(), "main")
            .expect("default branch")
            .is_empty()
    );
}

#[test]
fn refuses_a_malformed_or_invisible_head_lookup() {
    assert_eq!(
        map_head_response(&json!({"data": {}}), &repository(), "feature").expect_err("malformed"),
        HeadLookupError::Malformed
    );
    assert_eq!(
        map_head_response(
            &json!({"data": {"repository": null}}),
            &repository(),
            "feature"
        )
        .expect_err("invisible"),
        HeadLookupError::NotVisible("octo".to_owned(), "demo".to_owned())
    );
    assert_eq!(
        map_head_response(
            &json!({"data": {"repository": {"pullRequests": {"nodes": [{"number": 7}]}}}}),
            &repository(),
            "feature"
        )
        .expect_err("missing flag"),
        HeadLookupError::Malformed
    );
}

#[test]
fn maps_the_head_and_base_commits() {
    let body = json!({"data": {"repository": {"pullRequest": {
        "headRefOid": HEAD, "baseRefOid": BASE
    }}}});
    assert_eq!(
        map_pull_request_commits_response(&body),
        Some(PullRequestCommits {
            head: HEAD.to_owned(),
            base: BASE.to_owned()
        })
    );
    assert_eq!(
        map_pull_request_commits_response(&json!({"data": {"repository": {"pullRequest": {
            "headRefOid": "abc", "baseRefOid": BASE
        }}}})),
        None
    );
    assert_eq!(map_pull_request_commits_response(&json!({})), None);
}
