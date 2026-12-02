//! Shared Team task snapshots, views, readiness, write scopes, and the
//! dependency-graph validator.

use crate::error::{TeamError, TeamOutcome, codes};
use serde_json::{Map, Value, json};

/// Durable task lifecycle.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TeamTaskStatus {
    /// Not started.
    Pending,
    /// Being worked.
    InProgress,
    /// Finished.
    Completed,
    /// Removed; retained as a tombstone.
    Deleted,
}

impl TeamTaskStatus {
    /// Stable wire string.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::InProgress => "in_progress",
            Self::Completed => "completed",
            Self::Deleted => "deleted",
        }
    }

    /// Parse one durable status.
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "pending" => Some(Self::Pending),
            "in_progress" => Some(Self::InProgress),
            "completed" => Some(Self::Completed),
            "deleted" => Some(Self::Deleted),
            _ => None,
        }
    }
}

/// Whole durable task value; every mutation increments `revision`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TeamTaskSnapshot {
    /// Team-local task identity.
    pub id: String,
    /// Monotone revision.
    pub revision: u64,
    /// Short title.
    pub subject: String,
    /// Complete details.
    pub description: String,
    /// Lifecycle state.
    pub status: TeamTaskStatus,
    /// Owning member's Session identity.
    pub owner_id: Option<String>,
    /// Immutable agent path captured at assignment.
    pub owner_name: Option<String>,
    /// Tasks that must complete first.
    pub blocked_by: Vec<String>,
    /// Advisory workspace-relative write scopes.
    pub write_scopes: Vec<String>,
}

/// Runtime-enriched task view returned to tools and hosts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TeamTaskView {
    /// Team-local task identity.
    pub id: String,
    /// Monotone revision.
    pub revision: u64,
    /// Short title.
    pub subject: String,
    /// Complete details.
    pub description: String,
    /// Lifecycle state.
    pub status: TeamTaskStatus,
    /// Owning member's Session identity.
    pub owner_id: Option<String>,
    /// Immutable agent path captured at assignment.
    pub owner_name: Option<String>,
    /// Tasks that must complete first.
    pub blocked_by: Vec<String>,
    /// Advisory workspace-relative write scopes.
    pub write_scopes: Vec<String>,
    /// Whether every current blocker completed and the task is pending.
    pub ready: bool,
    /// Advisory overlaps with other in-progress tasks.
    pub write_scope_warnings: Vec<String>,
}

/// The declared output schema for one task view.
#[must_use]
pub fn task_view_schema() -> Value {
    json!({
        "type": "object",
        "additionalProperties": false,
        "properties": {
            "id": {"type": "string"},
            "revision": {"type": "integer"},
            "subject": {"type": "string"},
            "description": {"type": "string"},
            "status": {
                "type": "string",
                "enum": ["pending", "in_progress", "completed", "deleted"],
            },
            "owner": {"type": "string"},
            "blockedBy": {"type": "array", "items": {"type": "string"}},
            "writeScopes": {"type": "array", "items": {"type": "string"}},
            "ready": {"type": "boolean"},
            "writeScopeWarnings": {"type": "array", "items": {"type": "string"}},
        },
        "required": [
            "id", "revision", "subject", "description", "status",
            "blockedBy", "writeScopes", "ready", "writeScopeWarnings",
        ],
    })
}

/// The model-facing value of one task: the owner's Session id is replaced by
/// its agent name.
#[must_use]
pub fn named_task_value(view: &TeamTaskView) -> Value {
    let mut object = Map::new();
    object.insert("id".to_owned(), json!(view.id));
    object.insert("revision".to_owned(), json!(view.revision));
    object.insert("subject".to_owned(), json!(view.subject));
    object.insert("description".to_owned(), json!(view.description));
    object.insert("status".to_owned(), json!(view.status.as_str()));
    object.insert("blockedBy".to_owned(), json!(view.blocked_by));
    object.insert("writeScopes".to_owned(), json!(view.write_scopes));
    object.insert("ready".to_owned(), json!(view.ready));
    object.insert(
        "writeScopeWarnings".to_owned(),
        json!(view.write_scope_warnings),
    );
    if let Some(owner) = view.owner_name.as_ref().or(view.owner_id.as_ref()) {
        object.insert("owner".to_owned(), json!(owner));
    }
    Value::Object(object)
}

/// Whether every current blocker of one task completed.
#[must_use]
pub fn task_ready(tasks: &[TeamTaskSnapshot], task: &TeamTaskSnapshot) -> bool {
    task.blocked_by.iter().all(|id| {
        tasks
            .iter()
            .find(|candidate| candidate.id == *id)
            .is_some_and(|candidate| candidate.status == TeamTaskStatus::Completed)
    })
}

fn scopes_overlap(left: &str, right: &str) -> bool {
    left == right
        || left.starts_with(&format!("{right}/"))
        || right.starts_with(&format!("{left}/"))
}

/// Derive one task view with saved owner identity, readiness, and advisory
/// write overlaps. Only pending and in-progress tasks warn about other
/// in-progress tasks.
#[must_use]
pub fn project_task_view(tasks: &[TeamTaskSnapshot], task: &TeamTaskSnapshot) -> TeamTaskView {
    let mut warnings = Vec::new();
    if matches!(
        task.status,
        TeamTaskStatus::Pending | TeamTaskStatus::InProgress
    ) {
        for other in tasks {
            if other.id == task.id || other.status != TeamTaskStatus::InProgress {
                continue;
            }
            if task.write_scopes.iter().any(|left| {
                other
                    .write_scopes
                    .iter()
                    .any(|right| scopes_overlap(left, right))
            }) {
                let warning = format!("write scopes overlap with {}", other.id);
                if !warnings.contains(&warning) {
                    warnings.push(warning);
                }
            }
        }
    }
    TeamTaskView {
        id: task.id.clone(),
        revision: task.revision,
        subject: task.subject.clone(),
        description: task.description.clone(),
        status: task.status,
        owner_id: task.owner_id.clone(),
        owner_name: task.owner_name.clone(),
        blocked_by: task.blocked_by.clone(),
        write_scopes: task.write_scopes.clone(),
        ready: task.status == TeamTaskStatus::Pending && task_ready(tasks, task),
        write_scope_warnings: warnings,
    }
}

/// Normalize one required human-authored string.
pub fn required_text(value: &str, field: &str, max_length: usize) -> TeamOutcome<String> {
    let text = value.trim();
    if text.is_empty() {
        return Err(TeamError::new(
            codes::TEAM_INVALID_ARGUMENT,
            format!("{field} must be non-empty"),
        ));
    }
    // Count characters, matching the oracle's string length semantics.
    if text.chars().count() > max_length {
        return Err(TeamError::new(
            codes::TEAM_INVALID_ARGUMENT,
            format!("{field} exceeds {max_length} characters"),
        ));
    }
    Ok(text.to_owned())
}

/// Normalize one workspace-relative path prefix without treating it as a lock.
pub fn write_scope(value: &str) -> TeamOutcome<String> {
    let mut normalized = value.replace('\\', "/");
    if let Some(rest) = normalized.strip_prefix("./") {
        normalized = rest.to_owned();
    }
    while normalized.ends_with('/') {
        normalized.pop();
    }
    let drive_prefix = normalized
        .as_bytes()
        .first()
        .is_some_and(u8::is_ascii_alphabetic)
        && normalized.as_bytes().get(1) == Some(&b':');
    let invalid = normalized.is_empty()
        || normalized.starts_with('/')
        || drive_prefix
        || normalized
            .split('/')
            .any(|segment| segment.is_empty() || segment == "." || segment == "..");
    if invalid {
        return Err(TeamError::new(
            codes::TEAM_INVALID_WRITE_SCOPE,
            format!(
                "invalid workspace-relative write scope {}",
                serde_json::Value::String(value.to_owned())
            ),
        ));
    }
    Ok(normalized)
}

/// Dependency-graph violation categories.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TaskGraphViolation {
    /// An active dependency names a missing or deleted task.
    Missing,
    /// One task repeats a blocker.
    Duplicate,
    /// The graph contains a self-reference or a cycle.
    Cycle,
}

impl TaskGraphViolation {
    /// The stable command error code for this violation.
    #[must_use]
    pub fn code(self) -> &'static str {
        match self {
            Self::Missing => codes::TEAM_TASK_NOT_FOUND,
            Self::Duplicate => codes::TEAM_INVALID_ARGUMENT,
            Self::Cycle => codes::TEAM_TASK_DEPENDENCY_CYCLE,
        }
    }
}

/// Validate the complete active task graph after replacing one candidate snapshot.
pub fn assert_task_graph_candidate(
    current: &[TeamTaskSnapshot],
    candidate: &TeamTaskSnapshot,
) -> TeamOutcome<()> {
    let mut tasks: Vec<TeamTaskSnapshot> = current.to_vec();
    match tasks.iter_mut().find(|task| task.id == candidate.id) {
        Some(existing) => *existing = candidate.clone(),
        None => tasks.push(candidate.clone()),
    }
    for task in tasks
        .iter()
        .filter(|task| task.status != TeamTaskStatus::Deleted)
    {
        let mut seen = Vec::new();
        for blocker in &task.blocked_by {
            if *blocker == task.id {
                return Err(TeamError::new(
                    TaskGraphViolation::Cycle.code(),
                    format!("team task {} cannot block itself", quote(&task.id)),
                ));
            }
            if seen.contains(blocker) {
                return Err(TeamError::new(
                    TaskGraphViolation::Duplicate.code(),
                    format!(
                        "team task {} repeats blocker {}",
                        quote(&task.id),
                        quote(blocker)
                    ),
                ));
            }
            let missing = tasks
                .iter()
                .find(|candidate| candidate.id == *blocker)
                .is_none_or(|candidate| candidate.status == TeamTaskStatus::Deleted);
            if missing {
                return Err(TeamError::new(
                    TaskGraphViolation::Missing.code(),
                    format!(
                        "blocker task {} for {} is missing or deleted",
                        quote(blocker),
                        quote(&task.id)
                    ),
                ));
            }
            seen.push(blocker.clone());
        }
    }
    // Depth-first cycle detection over active tasks.
    let active: Vec<&TeamTaskSnapshot> = tasks
        .iter()
        .filter(|task| task.status != TeamTaskStatus::Deleted)
        .collect();
    let mut visiting: Vec<String> = Vec::new();
    let mut visited: Vec<String> = Vec::new();
    for task in &active {
        visit(task, &active, &mut visiting, &mut visited)?;
    }
    Ok(())
}

fn visit(
    task: &TeamTaskSnapshot,
    tasks: &[&TeamTaskSnapshot],
    visiting: &mut Vec<String>,
    visited: &mut Vec<String>,
) -> TeamOutcome<()> {
    if visiting.contains(&task.id) {
        return Err(TeamError::new(
            TaskGraphViolation::Cycle.code(),
            format!("task dependency cycle includes {}", quote(&task.id)),
        ));
    }
    if visited.contains(&task.id) {
        return Ok(());
    }
    visiting.push(task.id.clone());
    for blocker in &task.blocked_by {
        if let Some(next) = tasks.iter().find(|candidate| candidate.id == *blocker) {
            visit(next, tasks, visiting, visited)?;
        }
    }
    visiting.retain(|id| id != &task.id);
    visited.push(task.id.clone());
    Ok(())
}

fn quote(value: &str) -> String {
    serde_json::Value::String(value.to_owned()).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn task(id: &str, status: TeamTaskStatus, blocked_by: &[&str]) -> TeamTaskSnapshot {
        TeamTaskSnapshot {
            id: id.to_owned(),
            revision: 1,
            subject: "s".to_owned(),
            description: "d".to_owned(),
            status,
            owner_id: None,
            owner_name: None,
            blocked_by: blocked_by.iter().map(|id| (*id).to_owned()).collect(),
            write_scopes: Vec::new(),
        }
    }

    #[test]
    fn readiness_and_write_scope_warnings_follow_the_oracle() {
        let mut blocker = task("task-1", TeamTaskStatus::Completed, &[]);
        blocker.write_scopes = vec!["crates/dsh-fs".to_owned()];
        let mut candidate = task("task-2", TeamTaskStatus::Pending, &["task-1"]);
        candidate.write_scopes = vec!["crates/dsh-fs/src".to_owned()];
        let mut other = task("task-3", TeamTaskStatus::InProgress, &[]);
        other.write_scopes = vec!["crates/dsh-fs".to_owned()];
        let tasks = vec![blocker, candidate.clone(), other];
        let view = project_task_view(&tasks, &candidate);
        assert!(view.ready);
        assert_eq!(
            view.write_scope_warnings,
            vec!["write scopes overlap with task-3".to_owned()]
        );
        assert_eq!(named_task_value(&view)["status"], json!("pending"));
        assert_eq!(named_task_value(&view)["owner"], Value::Null);
    }

    #[test]
    fn write_scopes_normalize_and_reject_escapes() {
        assert_eq!(
            write_scope("./crates/fs/").expect("normalized"),
            "crates/fs"
        );
        assert_eq!(write_scope("crates\\fs").expect("normalized"), "crates/fs");
        for invalid in ["/abs", "../up", "a/../b", "C:/drive", "", "."] {
            let error = write_scope(invalid).expect_err("invalid");
            assert_eq!(error.code, codes::TEAM_INVALID_WRITE_SCOPE);
            assert_eq!(
                error.message,
                format!(
                    "invalid workspace-relative write scope {}",
                    serde_json::Value::String(invalid.to_owned())
                )
            );
        }
    }

    #[test]
    fn the_graph_validator_reports_stable_categories() {
        let a = task("task-1", TeamTaskStatus::Pending, &[]);
        let self_block = task("task-1", TeamTaskStatus::Pending, &["task-1"]);
        let error =
            assert_task_graph_candidate(std::slice::from_ref(&a), &self_block).expect_err("self");
        assert_eq!(error.code, codes::TEAM_TASK_DEPENDENCY_CYCLE);
        let duplicate = task("task-2", TeamTaskStatus::Pending, &["task-1", "task-1"]);
        let error =
            assert_task_graph_candidate(std::slice::from_ref(&a), &duplicate).expect_err("dup");
        assert_eq!(error.code, codes::TEAM_INVALID_ARGUMENT);
        let missing = task("task-3", TeamTaskStatus::Pending, &["task-9"]);
        let error =
            assert_task_graph_candidate(std::slice::from_ref(&a), &missing).expect_err("missing");
        assert_eq!(error.code, codes::TEAM_TASK_NOT_FOUND);
        let first = task("task-1", TeamTaskStatus::Pending, &["task-2"]);
        let second = task("task-2", TeamTaskStatus::Pending, &["task-1"]);
        let error = assert_task_graph_candidate(&[first], &second).expect_err("cycle");
        assert_eq!(error.code, codes::TEAM_TASK_DEPENDENCY_CYCLE);
    }

    #[test]
    fn required_text_trims_and_bounds() {
        assert_eq!(
            required_text("  subject ", "subject", 200).expect("ok"),
            "subject"
        );
        assert_eq!(
            required_text("   ", "subject", 200)
                .expect_err("empty")
                .message,
            "subject must be non-empty"
        );
        assert_eq!(
            required_text(&"a".repeat(201), "subject", 200)
                .expect_err("long")
                .message,
            "subject exceeds 200 characters"
        );
    }
}
