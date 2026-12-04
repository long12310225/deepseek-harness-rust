//! Check contexts of a status rollup.
//!
//! Ports `checkRunState`, `statusContextState`, `actionsRunOf`,
//! `mapCheckPageResponse`, and the check merge used by a snapshot from
//! `packages/experimental/forge-github/src/graphql.ts`.

use std::sync::LazyLock;

use dsh_forge::{ChangeRequestCheck, CheckRerun, CheckState, ForgeFailure};
use regex::Regex;
use serde_json::Value;

/// Continue reading the same commit's rollup.
pub const CHECKS_QUERY: &str = &*concat!(
    "query($id: ID!, $cursor: String!) {\n  node(id: $id) { ... on StatusCheckRollup { contexts(first: 100, after: $cursor) { ",
    "pageInfo { hasNextPage endCursor } nodes { __typename ... on CheckRun { id databaseId name status conclusion detailsUrl startedAt completedAt checkSuite { app { id } workflowRun { databaseId event workflow { id name } } } } ... on StatusContext { context state targetUrl createdAt } }",
    " } } }\n}"
);

static ACTIONS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^actions:(\d{1,15})$").expect("actions"));

/// One page of checks and whether more exist.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CheckPage {
    /// Checks merged by identity, in first-appearance order.
    pub checks: Vec<ChangeRequestCheck>,
    /// Whether a later page exists.
    pub truncated: bool,
    /// Cursor of the next page.
    pub end_cursor: Option<String>,
}

/// Why a check page was not mapped.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum CheckPageError {
    /// GitHub did not provide the page.
    #[error("{}", .0.message)]
    Failure(ForgeFailure),
}

/// Map one check continuation page.
///
/// # Errors
///
/// A coded failure when the node is missing, an error is reported, or the
/// fields are malformed.
pub fn map_check_page_response(body: &Value) -> Result<CheckPage, CheckPageError> {
    let errors = body.get("errors").and_then(Value::as_array);
    if errors.is_some_and(|errors| !errors.is_empty()) {
        return Err(CheckPageError::Failure(ForgeFailure {
            code: "unavailable".to_owned(),
            message: errors
                .and_then(|errors| errors.first())
                .and_then(|error| error.get("message"))
                .and_then(Value::as_str)
                .unwrap_or("GitHub check page is unavailable")
                .to_owned(),
        }));
    }
    let node = body
        .get("data")
        .and_then(|data| data.get("node"))
        .filter(|node| !node.is_null());
    let Some(node) = node else {
        return Err(CheckPageError::Failure(ForgeFailure {
            code: "unavailable".to_owned(),
            message: "GitHub check page is unavailable".to_owned(),
        }));
    };
    let Some(contexts) = node.get("contexts") else {
        return Err(CheckPageError::Failure(ForgeFailure {
            code: "unavailable".to_owned(),
            message: "unexpected GitHub check page".to_owned(),
        }));
    };
    let Some(page) = checks_of(contexts) else {
        return Err(CheckPageError::Failure(ForgeFailure {
            code: "unavailable".to_owned(),
            message: "unexpected GitHub check page".to_owned(),
        }));
    };
    Ok(page)
}

pub(crate) fn checks_of(connection: &Value) -> Option<CheckPage> {
    let nodes = connection.get("nodes")?.as_array()?;
    let page_info = connection.get("pageInfo")?;
    let truncated = page_info.get("hasNextPage")?.as_bool()?;
    let end_cursor = match page_info.get("endCursor")? {
        Value::Null => None,
        Value::String(cursor) => Some(cursor.clone()),
        _ => return None,
    };
    let mut retained: Vec<(String, i64, ChangeRequestCheck)> = Vec::new();
    for context in nodes {
        let typename = context.get("__typename")?.as_str()?;
        match typename {
            "CheckRun" => {
                let check = check_run(context)?;
                retain(&mut retained, check.0, check.1, check.2);
            }
            "StatusContext" => {
                let check = status_context(context)?;
                retain(&mut retained, check.0, check.1, check.2);
            }
            _ => {}
        }
    }
    Some(CheckPage {
        checks: retained.into_iter().map(|(_, _, check)| check).collect(),
        truncated,
        end_cursor,
    })
}

fn retain(
    retained: &mut Vec<(String, i64, ChangeRequestCheck)>,
    key: String,
    order: i64,
    check: ChangeRequestCheck,
) {
    if let Some(entry) = retained.iter_mut().find(|entry| entry.0 == key) {
        if order > entry.1 {
            entry.1 = order;
            entry.2 = check;
        }
    } else {
        retained.push((key, order, check));
    }
}

fn check_run(context: &Value) -> Option<(String, i64, ChangeRequestCheck)> {
    let id = context.get("id")?.as_str()?;
    let name = context.get("name")?.as_str()?;
    let status = context.get("status")?.as_str()?;
    let conclusion = match context.get("conclusion")? {
        Value::Null => None,
        Value::String(value) => Some(value.as_str()),
        _ => return None,
    };
    let suite = context.get("checkSuite").filter(|suite| !suite.is_null());
    let workflow_run = suite
        .and_then(|suite| suite.get("workflowRun"))
        .filter(|run| !run.is_null());
    let app_id = suite
        .and_then(|suite| suite.get("app"))
        .filter(|app| !app.is_null())
        .and_then(|app| app.get("id"));
    let workflow_id = workflow_run
        .and_then(|run| run.get("workflow"))
        .and_then(|workflow| workflow.get("id"));
    let workflow_name = workflow_run
        .and_then(|run| run.get("workflow"))
        .and_then(|workflow| workflow.get("name"))
        .and_then(Value::as_str)
        .map(str::to_owned);
    let event = workflow_run
        .and_then(|run| run.get("event"))
        .and_then(Value::as_str);
    let database_id = match context.get("databaseId")? {
        Value::Null => None,
        Value::Number(number) => number.as_u64(),
        _ => return None,
    };
    let key = match database_id {
        None => format!("unranked-run:{id}"),
        Some(_) => format!(
            "run:{}:{}:{}:{}",
            name,
            app_id.map_or_else(String::new, Value::to_string),
            workflow_id.map_or_else(String::new, Value::to_string),
            event.unwrap_or_default()
        ),
    };
    let rerun = workflow_run
        .and_then(|run| run.get("databaseId"))
        .filter(|value| !value.is_null())
        .and_then(Value::as_u64)
        .map(|database_id| CheckRerun { database_id });
    Some((
        key,
        database_id.map_or(0, |id| i64::try_from(id).unwrap_or(i64::MAX)),
        ChangeRequestCheck {
            name: name.to_owned(),
            state: check_run_state(status, conclusion),
            url: optional_string(context.get("detailsUrl")),
            workflow: workflow_name,
            started_at: optional_string(context.get("startedAt")),
            completed_at: optional_string(context.get("completedAt")),
            rerun,
        },
    ))
}

fn status_context(context: &Value) -> Option<(String, i64, ChangeRequestCheck)> {
    let name = context.get("context")?.as_str()?;
    let state = context.get("state")?.as_str()?;
    Some((
        format!("status:{name}"),
        0,
        ChangeRequestCheck {
            name: name.to_owned(),
            state: status_context_state(state),
            url: optional_string(context.get("targetUrl")),
            workflow: None,
            started_at: None,
            completed_at: None,
            rerun: None,
        },
    ))
}

fn optional_string(value: Option<&Value>) -> Option<String> {
    value
        .filter(|value| !value.is_null())
        .and_then(Value::as_str)
        .map(str::to_owned)
}

/// Map a check run's status and conclusion.
#[must_use]
pub fn check_run_state(status: &str, conclusion: Option<&str>) -> CheckState {
    if status != "COMPLETED" {
        return CheckState::Pending;
    }
    match conclusion {
        Some("SUCCESS") => CheckState::Success,
        Some("ACTION_REQUIRED" | "FAILURE" | "TIMED_OUT" | "STARTUP_FAILURE") => {
            CheckState::Failure
        }
        Some("CANCELLED") => CheckState::Cancelled,
        Some("SKIPPED") => CheckState::Skipped,
        Some("NEUTRAL") => CheckState::Neutral,
        _ => CheckState::Pending,
    }
}

/// Map a status context state.
#[must_use]
pub fn status_context_state(state: &str) -> CheckState {
    match state {
        "SUCCESS" => CheckState::Success,
        "FAILURE" | "ERROR" => CheckState::Failure,
        _ => CheckState::Pending,
    }
}

/// Read the Actions run id from a rerun identity.
#[must_use]
pub fn actions_run_of(id: &str) -> Option<u64> {
    ACTIONS
        .captures(id)
        .and_then(|captures| captures.get(1))
        .and_then(|digits| digits.as_str().parse().ok())
}
