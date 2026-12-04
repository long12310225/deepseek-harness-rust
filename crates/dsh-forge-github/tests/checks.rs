//! Mapping check contexts.

use dsh_forge::{CheckRerun, CheckState};
use dsh_forge_github::{
    CheckPageError, actions_run_of, check_run_state, map_check_page_response, status_context_state,
};
use serde_json::{Value, json};

fn run(database_id: Value, conclusion: Option<&str>, name: &str) -> Value {
    json!({
        "__typename": "CheckRun",
        "id": "CR1",
        "databaseId": database_id,
        "name": name,
        "status": "COMPLETED",
        "conclusion": conclusion,
        "detailsUrl": "https://github.com/check",
        "startedAt": "2026-01-01T00:00:00Z",
        "completedAt": "2026-01-01T00:01:00Z",
        "checkSuite": {
            "app": {"id": "APP"},
            "workflowRun": {"databaseId": 99, "event": "push", "workflow": {"id": "W", "name": "CI"}}
        }
    })
}

fn page(nodes: Vec<Value>) -> Value {
    json!({"data": {"node": {"contexts": {
        "pageInfo": {"hasNextPage": false, "endCursor": null},
        "nodes": nodes
    }}}})
}

#[tokio::test]
async fn maps_check_runs_and_status_contexts() {
    let body = page(vec![
        run(json!(10), Some("SUCCESS"), "build"),
        json!({"__typename": "StatusContext", "context": "ci/legacy", "state": "FAILURE", "targetUrl": "https://status", "createdAt": "2026-01-01T00:00:00Z"}),
        json!({"__typename": "Other"}),
    ]);
    let page = map_check_page_response(&body).expect("page");
    assert_eq!(page.checks.len(), 2);
    assert_eq!(page.checks[0].name, "build");
    assert_eq!(page.checks[0].state, CheckState::Success);
    assert_eq!(page.checks[0].workflow.as_deref(), Some("CI"));
    assert_eq!(page.checks[0].rerun, Some(CheckRerun { database_id: 99 }));
    assert_eq!(
        page.checks[0].started_at.as_deref(),
        Some("2026-01-01T00:00:00Z")
    );
    assert_eq!(page.checks[1].name, "ci/legacy");
    assert_eq!(page.checks[1].state, CheckState::Failure);
    assert_eq!(page.checks[1].workflow, None);
    assert!(!page.truncated);
}

#[tokio::test]
async fn keeps_the_latest_run_of_one_identity_and_unranked_runs_by_id() {
    let body = page(vec![
        run(json!(10), Some("SUCCESS"), "build"),
        run(json!(20), Some("FAILURE"), "build"),
        run(Value::Null, Some("SUCCESS"), "queued"),
    ]);
    let page = map_check_page_response(&body).expect("page");
    assert_eq!(page.checks.len(), 2);
    assert_eq!(page.checks[0].state, CheckState::Failure);
    assert_eq!(
        page.checks[0].completed_at.as_deref(),
        Some("2026-01-01T00:01:00Z")
    );
    assert_eq!(page.checks[1].name, "queued");
}

#[tokio::test]
async fn reports_a_missing_page_or_malformed_fields() {
    let body = json!({"data": {"node": null}});
    assert_eq!(
        map_check_page_response(&body).expect_err("missing"),
        CheckPageError::Failure(dsh_forge::ForgeFailure {
            code: "unavailable".to_owned(),
            message: "GitHub check page is unavailable".to_owned()
        })
    );
    let body = json!({"errors": [{"message": "boom"}]});
    assert_eq!(
        map_check_page_response(&body).expect_err("errors"),
        CheckPageError::Failure(dsh_forge::ForgeFailure {
            code: "unavailable".to_owned(),
            message: "boom".to_owned()
        })
    );
    let body = json!({"data": {"node": {"contexts": {"pageInfo": {}, "nodes": []}}}});
    assert_eq!(
        map_check_page_response(&body).expect_err("malformed"),
        CheckPageError::Failure(dsh_forge::ForgeFailure {
            code: "unavailable".to_owned(),
            message: "unexpected GitHub check page".to_owned()
        })
    );
}

#[test]
fn maps_states_and_actions_ids() {
    assert_eq!(
        check_run_state("COMPLETED", Some("CANCELLED")),
        CheckState::Cancelled
    );
    assert_eq!(
        check_run_state("COMPLETED", Some("SKIPPED")),
        CheckState::Skipped
    );
    assert_eq!(
        check_run_state("COMPLETED", Some("NEUTRAL")),
        CheckState::Neutral
    );
    assert_eq!(
        check_run_state("IN_PROGRESS", Some("SUCCESS")),
        CheckState::Pending
    );
    assert_eq!(check_run_state("COMPLETED", None), CheckState::Pending);
    assert_eq!(status_context_state("ERROR"), CheckState::Failure);
    assert_eq!(status_context_state("PENDING"), CheckState::Pending);
    assert_eq!(actions_run_of("actions:123"), Some(123));
    assert_eq!(actions_run_of("actions:0123"), Some(123));
    assert_eq!(actions_run_of("actions:1234567890123456"), None);
    assert_eq!(actions_run_of("other:123"), None);
}
