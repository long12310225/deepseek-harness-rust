//! The shared Team task board: mode selection, durable task revisions, and the
//! compare-and-set transitions the model-facing tools expose.
//!
//! The board is owned by one Team Lead Session. Every committed task revision
//! is appended to that Session as a `team/task` event, and the mode selection is
//! appended as `team/mode`, so the whole board is reconstructible from the log.

use crate::error::{TeamError, TeamOutcome, codes};
use crate::task::{
    TeamTaskSnapshot, TeamTaskStatus, TeamTaskView, assert_task_graph_candidate, project_task_view,
    required_text, task_ready, write_scope,
};
use dsh_session::{SessionEvent, SessionHandle};
use serde_json::{Value, json};
use std::sync::Mutex;

/// Default maximum non-deleted tasks retained by one Team (the bundle setting).
pub const DEFAULT_MAX_TASKS: usize = 256;

/// Input for creating one shared task.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CreateTaskRequest {
    /// Concise task title.
    pub subject: String,
    /// Complete details and acceptance criteria.
    pub description: String,
    /// Task ids that must complete first.
    pub blocked_by: Vec<String>,
    /// Advisory workspace-relative write scopes.
    pub write_scopes: Vec<String>,
}

/// Supported task mutation actions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TeamTaskAction {
    /// Take ownership of a ready pending task.
    Claim,
    /// Return an in-progress task to the unowned pending state.
    Release,
    /// Replace subject, description, or write scopes.
    Edit,
    /// Replace the complete blocker list.
    SetDependencies,
    /// Finish an in-progress task.
    Complete,
    /// Return a completed task to pending.
    Reopen,
    /// Team-Lead assignment or unassignment.
    Reassign,
    /// Remove the task, retaining a tombstone.
    Delete,
}

impl TeamTaskAction {
    /// Parse one model-supplied action.
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "claim" => Some(Self::Claim),
            "release" => Some(Self::Release),
            "edit" => Some(Self::Edit),
            "set_dependencies" => Some(Self::SetDependencies),
            "complete" => Some(Self::Complete),
            "reopen" => Some(Self::Reopen),
            "reassign" => Some(Self::Reassign),
            "delete" => Some(Self::Delete),
            _ => None,
        }
    }
}

/// Compare-and-set mutation of one shared task.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct UpdateTaskRequest {
    /// Addressed task.
    pub task_id: String,
    /// Current revision used as the precondition.
    pub expected_revision: u64,
    /// Transition to apply.
    pub action: Option<TeamTaskAction>,
    /// Replacement title for `edit`.
    pub subject: Option<String>,
    /// Replacement details for `edit`.
    pub description: Option<String>,
    /// Complete blocker list for `set_dependencies`.
    pub blocked_by: Option<Vec<String>>,
    /// Replacement write scopes for `edit`.
    pub write_scopes: Option<Vec<String>>,
    /// Resolved assignee for `reassign`; omission unassigns.
    pub owner: Option<String>,
    /// The assignee's model-facing name, captured at assignment.
    pub owner_name: Option<String>,
    /// The calling agent's model-facing name, captured at claim.
    pub caller_name: Option<String>,
}

#[derive(Debug)]
struct TeamState {
    root_id: String,
    enabled: bool,
    tasks: Vec<TeamTaskSnapshot>,
    next_task_number: u64,
}

/// One Team's shared task board, owned by its Lead Session.
#[derive(Debug)]
pub struct TeamBoard {
    state: Mutex<TeamState>,
    session: Mutex<Option<SessionHandle>>,
    max_tasks: usize,
}

impl TeamBoard {
    /// Create a disabled board for one Team root.
    #[must_use]
    pub fn new(root_id: impl Into<String>, max_tasks: usize) -> Self {
        Self {
            state: Mutex::new(TeamState {
                root_id: root_id.into(),
                enabled: false,
                tasks: Vec::new(),
                next_task_number: 1,
            }),
            session: Mutex::new(None),
            max_tasks,
        }
    }

    /// Attach the Lead Session and fold its committed Team history.
    pub fn attach_session(&self, session: SessionHandle) {
        let events = session.snapshot().events;
        let mut state = lock(&self.state);
        for event in &events {
            apply_event(&mut state, event);
        }
        *lock(&self.session) = Some(session);
    }

    /// The Team root's identity.
    #[must_use]
    pub fn root_id(&self) -> String {
        lock(&self.state).root_id.clone()
    }

    /// Whether Team mode is on for this Team.
    #[must_use]
    pub fn is_enabled(&self) -> bool {
        lock(&self.state).enabled
    }

    /// Select Team mode, appending the durable selection.
    pub fn set_enabled(&self, enabled: bool) -> TeamOutcome<()> {
        {
            let mut state = lock(&self.state);
            if state.enabled == enabled {
                return Ok(());
            }
            state.enabled = enabled;
        }
        self.append("team/mode", json!({"enabled": enabled}))
    }

    /// Maximum non-deleted tasks retained by this Team.
    #[must_use]
    pub fn max_tasks(&self) -> usize {
        self.max_tasks
    }

    /// Create one unowned pending task.
    pub fn create_task(
        &self,
        _caller: &str,
        request: CreateTaskRequest,
    ) -> TeamOutcome<TeamTaskView> {
        let mut state = lock(&self.state);
        require_enabled(&state)?;
        let active = state
            .tasks
            .iter()
            .filter(|task| task.status != TeamTaskStatus::Deleted)
            .count();
        if active >= self.max_tasks {
            return Err(TeamError::new(
                codes::TEAM_TASK_LIMIT,
                format!("Team task limit {} reached", self.max_tasks),
            ));
        }
        let id = format!("task-{}", state.next_task_number);
        if state.tasks.iter().any(|task| task.id == id) {
            return Err(TeamError::new(
                codes::TEAM_TASK_LIMIT,
                "Team task id space exhausted",
            ));
        }
        let blocked_by = dependencies(&request.blocked_by, &state.tasks, None)?;
        let write_scopes = normalize_write_scopes(&request.write_scopes)?;
        let task = TeamTaskSnapshot {
            id,
            revision: 1,
            subject: required_text(&request.subject, "subject", 200)?,
            description: required_text(&request.description, "description", 16_384)?,
            status: TeamTaskStatus::Pending,
            owner_id: None,
            owner_name: None,
            blocked_by,
            write_scopes,
        };
        assert_task_graph_candidate(&state.tasks, &task)?;
        let view = project_task_view(&state.tasks, &task);
        publish(&mut state, task)?;
        drop(state);
        self.append_task(&view)?;
        Ok(view)
    }

    /// Return one task, including a deleted tombstone.
    pub fn get_task(&self, id: &str) -> TeamOutcome<TeamTaskView> {
        let state = lock(&self.state);
        require_enabled(&state)?;
        let task = state
            .tasks
            .iter()
            .find(|task| task.id == id)
            .ok_or_else(|| {
                TeamError::new(
                    codes::TEAM_TASK_NOT_FOUND,
                    format!("team task {} not found", quote(id)),
                )
            })?;
        Ok(project_task_view(&state.tasks, task))
    }

    /// Current non-deleted tasks in numeric creation order.
    #[must_use]
    pub fn list_tasks(&self) -> Vec<TeamTaskView> {
        let state = lock(&self.state);
        state
            .tasks
            .iter()
            .filter(|task| task.status != TeamTaskStatus::Deleted)
            .map(|task| project_task_view(&state.tasks, task))
            .collect()
    }

    /// Compare-and-set one authorized task transition.
    pub fn update_task(
        &self,
        caller: &str,
        request: UpdateTaskRequest,
    ) -> TeamOutcome<TeamTaskView> {
        let mut state = lock(&self.state);
        require_enabled(&state)?;
        let current = state
            .tasks
            .iter()
            .find(|task| task.id == request.task_id)
            .cloned()
            .ok_or_else(|| {
                TeamError::new(
                    codes::TEAM_TASK_NOT_FOUND,
                    format!("team task {} not found", quote(&request.task_id)),
                )
            })?;
        if current.revision != request.expected_revision {
            return Err(TeamError::new(
                codes::TEAM_TASK_STALE_REVISION,
                format!(
                    "stale team task {} revision {}; current revision is {}",
                    quote(&current.id),
                    request.expected_revision,
                    current.revision
                ),
            ));
        }
        if current.status == TeamTaskStatus::Deleted {
            return Err(TeamError::new(
                codes::TEAM_TASK_DELETED,
                format!("team task {} is deleted", quote(&current.id)),
            ));
        }
        let lead = caller == state.root_id;
        let owner = current.owner_id.as_deref() == Some(caller);
        let authorize_owner = || -> TeamOutcome<()> {
            if !lead && !owner {
                return Err(TeamError::new(
                    codes::TEAM_TASK_UNAUTHORIZED,
                    "task mutation requires its owner or Team Lead",
                ));
            }
            Ok(())
        };
        let action = request.action.ok_or_else(|| {
            TeamError::new(
                codes::TEAM_INVALID_ARGUMENT,
                "unsupported task action undefined",
            )
        })?;
        let next: TeamTaskSnapshot = match action {
            TeamTaskAction::Claim => {
                if current.owner_id.is_some() && current.owner_id.as_deref() != Some(caller) {
                    return Err(TeamError::new(
                        codes::TEAM_TASK_ALREADY_CLAIMED,
                        format!(
                            "team task {} is owned by another member",
                            quote(&current.id)
                        ),
                    ));
                }
                if current.status != TeamTaskStatus::Pending {
                    return Err(TeamError::new(
                        codes::TEAM_TASK_BLOCKED,
                        format!(
                            "team task {} is {}; claim requires pending",
                            quote(&current.id),
                            current.status.as_str()
                        ),
                    ));
                }
                if !task_ready(&state.tasks, &current) {
                    return Err(TeamError::new(
                        codes::TEAM_TASK_BLOCKED,
                        format!(
                            "team task {} has unfinished dependencies; complete them before claiming",
                            quote(&current.id)
                        ),
                    ));
                }
                TeamTaskSnapshot {
                    owner_id: Some(caller.to_owned()),
                    owner_name: request.caller_name.clone(),
                    status: TeamTaskStatus::InProgress,
                    ..current.clone()
                }
            }
            TeamTaskAction::Release => {
                authorize_owner()?;
                if current.status != TeamTaskStatus::InProgress {
                    return Err(TeamError::new(
                        codes::TEAM_TASK_INVALID_TRANSITION,
                        "only an in-progress task can be released",
                    ));
                }
                TeamTaskSnapshot {
                    status: TeamTaskStatus::Pending,
                    owner_id: None,
                    owner_name: None,
                    ..current.clone()
                }
            }
            TeamTaskAction::Edit => {
                authorize_owner()?;
                if request.subject.is_none()
                    && request.description.is_none()
                    && request.write_scopes.is_none()
                {
                    return Err(TeamError::new(
                        codes::TEAM_INVALID_ARGUMENT,
                        "task edit requires subject, description, or write_scopes",
                    ));
                }
                let subject = match &request.subject {
                    Some(value) => required_text(value, "subject", 200)?,
                    None => current.subject.clone(),
                };
                let description = match &request.description {
                    Some(value) => required_text(value, "description", 16_384)?,
                    None => current.description.clone(),
                };
                let write_scopes = match &request.write_scopes {
                    Some(values) => normalize_write_scopes(values)?,
                    None => current.write_scopes.clone(),
                };
                TeamTaskSnapshot {
                    subject,
                    description,
                    write_scopes,
                    ..current.clone()
                }
            }
            TeamTaskAction::SetDependencies => {
                authorize_owner()?;
                let Some(values) = &request.blocked_by else {
                    return Err(TeamError::new(
                        codes::TEAM_INVALID_ARGUMENT,
                        "set_dependencies requires blocked_by",
                    ));
                };
                TeamTaskSnapshot {
                    blocked_by: dependencies(values, &state.tasks, Some(&current.id))?,
                    ..current.clone()
                }
            }
            TeamTaskAction::Complete => {
                authorize_owner()?;
                if current.status != TeamTaskStatus::InProgress {
                    return Err(TeamError::new(
                        codes::TEAM_TASK_INVALID_TRANSITION,
                        "only an in-progress task can complete",
                    ));
                }
                TeamTaskSnapshot {
                    status: TeamTaskStatus::Completed,
                    ..current.clone()
                }
            }
            TeamTaskAction::Reopen => {
                authorize_owner()?;
                if current.status != TeamTaskStatus::Completed {
                    return Err(TeamError::new(
                        codes::TEAM_TASK_INVALID_TRANSITION,
                        "only a completed task can reopen",
                    ));
                }
                TeamTaskSnapshot {
                    status: TeamTaskStatus::Pending,
                    owner_id: None,
                    owner_name: None,
                    ..current.clone()
                }
            }
            TeamTaskAction::Reassign => {
                if !lead {
                    return Err(TeamError::new(
                        codes::TEAM_LEAD_REQUIRED,
                        "only the Team Lead can reassign tasks",
                    ));
                }
                if !matches!(
                    current.status,
                    TeamTaskStatus::Pending | TeamTaskStatus::InProgress
                ) {
                    return Err(TeamError::new(
                        codes::TEAM_TASK_INVALID_TRANSITION,
                        "only a pending or in-progress task can be reassigned",
                    ));
                }
                let Some(owner_id) = &request.owner else {
                    return self.commit_pending(
                        &mut state,
                        TeamTaskSnapshot {
                            status: TeamTaskStatus::Pending,
                            owner_id: None,
                            owner_name: None,
                            ..current.clone()
                        },
                    );
                };
                if !task_ready(&state.tasks, &current) {
                    return Err(TeamError::new(
                        codes::TEAM_TASK_BLOCKED,
                        format!("team task {} is blocked", quote(&current.id)),
                    ));
                }
                TeamTaskSnapshot {
                    status: TeamTaskStatus::InProgress,
                    owner_id: Some(owner_id.clone()),
                    owner_name: request.owner_name.clone(),
                    ..current.clone()
                }
            }
            TeamTaskAction::Delete => {
                authorize_owner()?;
                let dependent = state.tasks.iter().find(|task| {
                    task.status != TeamTaskStatus::Deleted
                        && task.id != current.id
                        && task.blocked_by.contains(&current.id)
                });
                if let Some(dependent) = dependent {
                    return Err(TeamError::new(
                        codes::TEAM_TASK_HAS_DEPENDENTS,
                        format!(
                            "team task {} still blocks {}",
                            quote(&current.id),
                            quote(&dependent.id)
                        ),
                    ));
                }
                TeamTaskSnapshot {
                    status: TeamTaskStatus::Deleted,
                    ..current.clone()
                }
            }
        };
        let task = TeamTaskSnapshot {
            revision: current.revision + 1,
            ..next
        };
        assert_task_graph_candidate(&state.tasks, &task)?;
        let view = project_task_view(&state.tasks, &task);
        publish(&mut state, task)?;
        drop(state);
        self.append_task(&view)?;
        Ok(view)
    }

    fn commit_pending(
        &self,
        state: &mut TeamState,
        next: TeamTaskSnapshot,
    ) -> TeamOutcome<TeamTaskView> {
        let task = TeamTaskSnapshot {
            revision: state
                .tasks
                .iter()
                .find(|task| task.id == next.id)
                .map_or(1, |task| task.revision + 1),
            ..next
        };
        assert_task_graph_candidate(&state.tasks, &task)?;
        let view = project_task_view(&state.tasks, &task);
        publish(state, task)?;
        self.append_task(&view)?;
        Ok(view)
    }

    fn append_task(&self, view: &TeamTaskView) -> TeamOutcome<()> {
        let snapshot = TeamTaskSnapshot {
            id: view.id.clone(),
            revision: view.revision,
            subject: view.subject.clone(),
            description: view.description.clone(),
            status: view.status,
            owner_id: view.owner_id.clone(),
            owner_name: view.owner_name.clone(),
            blocked_by: view.blocked_by.clone(),
            write_scopes: view.write_scopes.clone(),
        };
        let team_id = self.root_id();
        let mut task = serde_json::Map::new();
        task.insert("id".to_owned(), json!(snapshot.id));
        task.insert("revision".to_owned(), json!(snapshot.revision));
        task.insert("subject".to_owned(), json!(snapshot.subject));
        task.insert("description".to_owned(), json!(snapshot.description));
        task.insert("status".to_owned(), json!(snapshot.status.as_str()));
        if let Some(owner_id) = &snapshot.owner_id {
            task.insert("ownerId".to_owned(), json!(owner_id));
        }
        if let Some(owner_name) = &snapshot.owner_name {
            task.insert("ownerName".to_owned(), json!(owner_name));
        }
        task.insert("blockedBy".to_owned(), json!(snapshot.blocked_by));
        task.insert("writeScopes".to_owned(), json!(snapshot.write_scopes));
        self.append(
            "team/task",
            json!({"version": 2, "teamId": team_id, "task": Value::Object(task)}),
        )
    }

    fn append(&self, event_type: &str, data: Value) -> TeamOutcome<()> {
        let session = lock(&self.session).clone();
        let Some(session) = session else {
            // Without a durable Lead Session the board stays process-local.
            return Ok(());
        };
        session
            .append(event_type, data, None, Vec::new())
            .map_err(|error| {
                TeamError::new(codes::TEAM_TASK_PERSISTENCE_UNCONFIRMED, error.to_string())
            })?;
        Ok(())
    }
}

fn require_enabled(state: &TeamState) -> TeamOutcome<()> {
    if state.enabled {
        return Ok(());
    }
    Err(TeamError::new(
        codes::TEAM_DISABLED,
        "enable Agent Teams for this Session before using the task board",
    ))
}

fn publish(state: &mut TeamState, task: TeamTaskSnapshot) -> TeamOutcome<()> {
    let index = state
        .tasks
        .iter()
        .position(|candidate| candidate.id == task.id);
    if let Some(index) = index {
        state.tasks[index] = task;
    } else {
        state.tasks.push(task);
    }
    state.enabled = true;
    let highest = state
        .tasks
        .iter()
        .filter_map(|task| {
            task.id
                .strip_prefix("task-")
                .and_then(|suffix| suffix.parse::<u64>().ok())
        })
        .max()
        .unwrap_or(0);
    state.next_task_number = state.next_task_number.max(highest + 1);
    Ok(())
}

fn dependencies(
    values: &[String],
    tasks: &[TeamTaskSnapshot],
    self_id: Option<&str>,
) -> TeamOutcome<Vec<String>> {
    let mut seen: Vec<String> = Vec::new();
    let mut result = Vec::new();
    for id in values {
        if Some(id.as_str()) == self_id {
            return Err(TeamError::new(
                codes::TEAM_TASK_DEPENDENCY_CYCLE,
                "a team task cannot block itself",
            ));
        }
        if seen.contains(id) {
            return Err(TeamError::new(
                codes::TEAM_INVALID_ARGUMENT,
                format!("duplicate blocker {}", quote(id)),
            ));
        }
        let exists = tasks
            .iter()
            .any(|task| task.id == *id && task.status != TeamTaskStatus::Deleted);
        if !exists {
            return Err(TeamError::new(
                codes::TEAM_TASK_NOT_FOUND,
                format!("blocker task {} not found", quote(id)),
            ));
        }
        seen.push(id.clone());
        result.push(id.clone());
    }
    Ok(result)
}

fn normalize_write_scopes(values: &[String]) -> TeamOutcome<Vec<String>> {
    let mut result: Vec<String> = Vec::new();
    for value in values {
        let normalized = write_scope(value)?;
        if !result.contains(&normalized) {
            result.push(normalized);
        }
    }
    Ok(result)
}

fn apply_event(state: &mut TeamState, event: &SessionEvent) {
    match event.event_type.as_str() {
        "team/mode" => {
            if let Some(enabled) = event.data.get("enabled").and_then(Value::as_bool) {
                state.enabled = enabled;
            }
        }
        "team/task" => {
            if event.data.get("version").and_then(Value::as_u64) != Some(2) {
                return;
            }
            if event.data.get("teamId").and_then(Value::as_str) != Some(state.root_id.as_str()) {
                return;
            }
            let Some(task) = event.data.get("task").and_then(parse_snapshot) else {
                return;
            };
            let _ = publish(state, task);
        }
        _ => {}
    }
}

fn parse_snapshot(value: &Value) -> Option<TeamTaskSnapshot> {
    let id = value.get("id")?.as_str()?.to_owned();
    let revision = value.get("revision")?.as_u64()?;
    let status = TeamTaskStatus::parse(value.get("status")?.as_str()?)?;
    Some(TeamTaskSnapshot {
        id,
        revision,
        subject: value.get("subject")?.as_str()?.to_owned(),
        description: value.get("description")?.as_str()?.to_owned(),
        status,
        owner_id: value
            .get("ownerId")
            .and_then(Value::as_str)
            .map(str::to_owned),
        owner_name: value
            .get("ownerName")
            .and_then(Value::as_str)
            .map(str::to_owned),
        blocked_by: value
            .get("blockedBy")?
            .as_array()?
            .iter()
            .map(|id| id.as_str().map(str::to_owned))
            .collect::<Option<Vec<_>>>()?,
        write_scopes: value
            .get("writeScopes")?
            .as_array()?
            .iter()
            .map(|scope| scope.as_str().map(str::to_owned))
            .collect::<Option<Vec<_>>>()?,
    })
}

fn quote(value: &str) -> String {
    Value::String(value.to_owned()).to_string()
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use super::*;
    use dsh_session::{SessionHeader, SessionStore};
    use dsh_types::SessionId;

    fn board() -> TeamBoard {
        let board = TeamBoard::new("lead", DEFAULT_MAX_TASKS);
        board.set_enabled(true).expect("enable");
        board
    }

    #[test]
    fn creates_claims_and_completes_tasks() {
        let board = board();
        let created = board
            .create_task(
                "lead",
                CreateTaskRequest {
                    subject: "Port fs tools".to_owned(),
                    description: "Do it".to_owned(),
                    blocked_by: Vec::new(),
                    write_scopes: vec!["./crates/dsh-fs/".to_owned()],
                },
            )
            .expect("create");
        assert_eq!(created.id, "task-1");
        assert_eq!(created.revision, 1);
        assert_eq!(created.status, TeamTaskStatus::Pending);
        assert!(created.ready);
        assert_eq!(created.write_scopes, vec!["crates/dsh-fs".to_owned()]);

        let claimed = board
            .update_task(
                "agent-1",
                UpdateTaskRequest {
                    task_id: "task-1".to_owned(),
                    expected_revision: 1,
                    action: Some(TeamTaskAction::Claim),
                    caller_name: Some("agent-1".to_owned()),
                    ..UpdateTaskRequest::default()
                },
            )
            .expect("claim");
        assert_eq!(claimed.status, TeamTaskStatus::InProgress);
        assert_eq!(claimed.revision, 2);
        assert_eq!(claimed.owner_id.as_deref(), Some("agent-1"));
        assert_eq!(claimed.owner_name.as_deref(), Some("agent-1"));

        let completed = board
            .update_task(
                "agent-1",
                UpdateTaskRequest {
                    task_id: "task-1".to_owned(),
                    expected_revision: 2,
                    action: Some(TeamTaskAction::Complete),
                    ..UpdateTaskRequest::default()
                },
            )
            .expect("complete");
        assert_eq!(completed.status, TeamTaskStatus::Completed);
        assert_eq!(
            crate::task::named_task_value(&completed)["owner"],
            json!("agent-1")
        );
    }

    #[test]
    fn transitions_enforce_the_oracle_errors() {
        let board = board();
        board
            .create_task(
                "lead",
                CreateTaskRequest {
                    subject: "one".to_owned(),
                    description: "d".to_owned(),
                    ..CreateTaskRequest::default()
                },
            )
            .expect("create");
        let stale = board
            .update_task(
                "lead",
                UpdateTaskRequest {
                    task_id: "task-1".to_owned(),
                    expected_revision: 9,
                    action: Some(TeamTaskAction::Claim),
                    ..UpdateTaskRequest::default()
                },
            )
            .expect_err("stale");
        assert_eq!(stale.code, codes::TEAM_TASK_STALE_REVISION);
        assert_eq!(
            stale.message,
            "stale team task \"task-1\" revision 9; current revision is 1"
        );
        let unowned = board
            .update_task(
                "agent-1",
                UpdateTaskRequest {
                    task_id: "task-1".to_owned(),
                    expected_revision: 1,
                    action: Some(TeamTaskAction::Release),
                    ..UpdateTaskRequest::default()
                },
            )
            .expect_err("unauthorized");
        assert_eq!(unowned.code, codes::TEAM_TASK_UNAUTHORIZED);
        let not_found = board
            .update_task(
                "lead",
                UpdateTaskRequest {
                    task_id: "task-9".to_owned(),
                    expected_revision: 1,
                    action: Some(TeamTaskAction::Claim),
                    ..UpdateTaskRequest::default()
                },
            )
            .expect_err("missing");
        assert_eq!(not_found.code, codes::TEAM_TASK_NOT_FOUND);
        assert_eq!(not_found.message, "team task \"task-9\" not found");
    }

    #[test]
    fn a_disabled_board_refuses_work() {
        let board = TeamBoard::new("lead", DEFAULT_MAX_TASKS);
        let error = board
            .create_task(
                "lead",
                CreateTaskRequest {
                    subject: "s".to_owned(),
                    description: "d".to_owned(),
                    ..CreateTaskRequest::default()
                },
            )
            .expect_err("disabled");
        assert_eq!(error.code, codes::TEAM_DISABLED);
        assert_eq!(
            error.message,
            "enable Agent Teams for this Session before using the task board"
        );
    }

    #[test]
    fn committed_events_rebuild_the_board() {
        let session = SessionHandle::new(SessionStore::new(SessionHeader::new(
            SessionId::new("lead-session"),
            1,
        )));
        let first = TeamBoard::new("lead", DEFAULT_MAX_TASKS);
        first.attach_session(session.clone());
        first.set_enabled(true).expect("enable");
        first
            .create_task(
                "lead",
                CreateTaskRequest {
                    subject: "rebuild".to_owned(),
                    description: "d".to_owned(),
                    ..CreateTaskRequest::default()
                },
            )
            .expect("create");
        let events = session.snapshot().events;
        assert_eq!(events[0].event_type, "team/mode");
        assert_eq!(events[0].data, json!({"enabled": true}));
        assert_eq!(events[1].event_type, "team/task");
        assert_eq!(events[1].data["version"], 2);
        assert_eq!(events[1].data["teamId"], "lead");
        assert_eq!(events[1].data["task"]["id"], "task-1");

        let rebuilt = TeamBoard::new("lead", DEFAULT_MAX_TASKS);
        rebuilt.attach_session(session);
        assert!(rebuilt.is_enabled());
        assert_eq!(rebuilt.list_tasks().len(), 1);
        assert_eq!(rebuilt.list_tasks()[0].subject, "rebuild");
        // The rebuilt board continues the numeric id space.
        assert_eq!(
            rebuilt
                .create_task(
                    "lead",
                    CreateTaskRequest {
                        subject: "next".to_owned(),
                        description: "d".to_owned(),
                        ..CreateTaskRequest::default()
                    },
                )
                .expect("create")
                .id,
            "task-2"
        );
    }
}
