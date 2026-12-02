//! The model-facing Team tools and the shared collaboration guidance.
//!
//! Every task result is the fixed record declared by [`task_view_schema`]; the
//! rendered text is its compact JSON so the model reads the same value the tool
//! returns.

use crate::board::{CreateTaskRequest, TeamBoard, TeamTaskAction, UpdateTaskRequest};
use crate::error::TeamError;
use crate::task::{TeamTaskStatus, TeamTaskView, named_task_value, task_view_schema};
use dsh_subagent::SubagentManager;
use dsh_tools::{Tool, ToolContext, ToolError, ToolOutput};
use serde_json::{Value, json};
use std::sync::Arc;

/// Model-facing collaboration guidance shared by Lead and teammates.
pub const TEAM_POLICY: &str = "Agent Teams is available in this session.\n\n\
The Team Lead and all teammates share the same working directory and filesystem. Edits are \
immediately visible to every member. Split write work into disjoint scopes, record expected write \
scopes on shared tasks, and use task dependencies when work must be ordered. Write-scope overlap is \
advisory, not a lock.\n\n\
Use the names returned by subagent, subagent_fork, or list_agents as owner when assigning or \
filtering shared tasks. The root can reassign tasks to itself or any continuable descendant; other \
agents claim ready tasks themselves. Shared-task workflow is list, get, claim with the current \
revision, perform the work, then complete. Task readiness never starts an owner. The root agent \
must wait for required teammates before giving the final answer.\n\n\
Task changes do not end wait_agent calls, add inbox messages, or start idle agents. Use send_message \
when another agent needs to act on a task.";

/// Retirement notice for the Team policy section.
pub const TEAM_POLICY_RETIREMENT: &str =
    "The shared task board is no longer available. Its instructions no longer apply.";

/// Names of the Team tools.
pub const TEAM_TOOL_NAMES: [&str; 4] = [
    "team_task_create",
    "team_task_list",
    "team_task_get",
    "team_task_update",
];

fn text(value: impl Into<String>) -> Value {
    json!({"type": "text", "text": value.into()})
}

fn require_agent(context: &ToolContext, tool_name: &str) -> Result<String, ToolError> {
    context.agent_id.clone().ok_or_else(|| {
        ToolError::new(
            "TOOL_CONTEXT_UNAVAILABLE",
            format!("{tool_name} requires a calling Agent"),
        )
    })
}

fn args_error(violations: &[String]) -> ToolError {
    ToolError::new(
        "INVALID_ARGS",
        format!("invalid arguments: {}", violations.join("; ")),
    )
}

fn team_error(error: TeamError) -> ToolError {
    ToolError::new(error.code, error.message)
}

fn require_board(context: &ToolContext) -> Result<(), ToolError> {
    if context.session.is_none() {
        return Err(ToolError::new(
            "TOOL_CONTEXT_UNAVAILABLE",
            "the shared task board requires a Session",
        ));
    }
    Ok(())
}

fn task_render(value: &Value) -> Vec<Value> {
    vec![text(value.to_string())]
}

fn attach(manager: &SubagentManager, context: &ToolContext, agent: &str) {
    if let Some(session) = context.session.clone() {
        manager.attach_agent(agent, session);
    }
}

/// Create one unowned pending task on the shared board.
pub struct TeamTaskCreateTool {
    board: Arc<TeamBoard>,
    manager: Arc<SubagentManager>,
}

impl TeamTaskCreateTool {
    /// Build the creation tool.
    #[must_use]
    pub fn new(board: Arc<TeamBoard>, manager: Arc<SubagentManager>) -> Self {
        Self { board, manager }
    }
}

#[async_trait::async_trait]
impl Tool for TeamTaskCreateTool {
    fn name(&self) -> &str {
        "team_task_create"
    }

    fn description(&self) -> &str {
        "Create one unowned pending task on the shared Team task board."
    }

    fn parameters(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "subject": {"type": "string", "description": "Concise task title."},
                "description": {
                    "type": "string",
                    "description": "Complete task details and acceptance criteria.",
                },
                "blocked_by": {
                    "type": "array",
                    "items": {"type": "string"},
                    "description": "Task ids that must complete first.",
                },
                "write_scopes": {
                    "type": "array",
                    "items": {"type": "string"},
                    "description": "Advisory file or directory prefixes relative to the workspace root; no absolute paths or \"..\" segments. Omit or pass [] if no workspace files will be modified.",
                },
            },
            "required": ["subject", "description"],
        })
    }

    fn output_schema(&self) -> Value {
        task_view_schema()
    }

    async fn execute(
        &self,
        arguments: &Value,
        context: &ToolContext,
    ) -> Result<ToolOutput, ToolError> {
        let caller = require_agent(context, "team_task_create")?;
        require_board(context)?;
        attach(&self.manager, context, &caller);
        let request = CreateTaskRequest {
            subject: arguments["subject"].as_str().unwrap_or_default().to_owned(),
            description: arguments["description"]
                .as_str()
                .unwrap_or_default()
                .to_owned(),
            blocked_by: string_list(arguments.get("blocked_by")),
            write_scopes: string_list(arguments.get("write_scopes")),
        };
        let view = self
            .board
            .create_task(&caller, request)
            .map_err(team_error)?;
        let value = named_task_value(&view);
        Ok(ToolOutput {
            content: task_render(&value),
            value,
            meta: None,
        })
    }
}

/// List shared tasks with readiness, ownership, and write-scope diagnostics.
pub struct TeamTaskListTool {
    board: Arc<TeamBoard>,
    manager: Arc<SubagentManager>,
}

impl TeamTaskListTool {
    /// Build the listing tool.
    #[must_use]
    pub fn new(board: Arc<TeamBoard>, manager: Arc<SubagentManager>) -> Self {
        Self { board, manager }
    }
}

#[async_trait::async_trait]
impl Tool for TeamTaskListTool {
    fn name(&self) -> &str {
        "team_task_list"
    }

    fn description(&self) -> &str {
        "List shared tasks, including readiness, owner, revision, blockers, and write-scope warnings."
    }

    fn parameters(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "status": {
                    "type": "string",
                    "enum": ["pending", "in_progress", "completed"],
                    "description": "Optional exact status filter.",
                },
                "owner": {
                    "type": "string",
                    "description": "Optional owner agent name filter; cannot be combined with unowned.",
                },
                "unowned": {
                    "type": "boolean",
                    "description": "Filter tasks by whether they have no owner; cannot be combined with owner.",
                },
                "ready": {"type": "boolean", "description": "Optional readiness filter."},
                "cursor": {
                    "type": "integer",
                    "description": "Zero-based result offset. Defaults to 0.",
                },
                "limit": {
                    "type": "integer",
                    "description": "Number of rows, 1 through 100. Defaults to 50.",
                },
            },
        })
    }

    fn output_schema(&self) -> Value {
        json!({
            "type": "object",
            "additionalProperties": false,
            "properties": {
                "tasks": {"type": "array", "items": task_view_schema()},
                "nextCursor": {"type": "integer"},
            },
            "required": ["tasks"],
        })
    }

    async fn execute(
        &self,
        arguments: &Value,
        context: &ToolContext,
    ) -> Result<ToolOutput, ToolError> {
        let caller = require_agent(context, "team_task_list")?;
        require_board(context)?;
        attach(&self.manager, context, &caller);
        let mut violations = Vec::new();
        let cursor = match arguments.get("cursor") {
            None => 0,
            Some(value) => match value.as_u64() {
                Some(value) => value,
                None => {
                    violations.push("cursor must be a non-negative safe integer".to_owned());
                    0
                }
            },
        };
        let limit = arguments.get("limit").and_then(Value::as_u64).unwrap_or(50);
        if !(1..=100).contains(&limit) {
            violations.push("limit must be an integer from 1 through 100".to_owned());
        }
        let owner_filter = arguments.get("owner").and_then(Value::as_str);
        let unowned = arguments.get("unowned").and_then(Value::as_bool);
        if owner_filter.is_some() && unowned.is_some() {
            violations.push("owner and unowned filters cannot be combined".to_owned());
        }
        if !violations.is_empty() {
            return Err(args_error(&violations));
        }
        let owner = match owner_filter {
            Some(name) => Some(
                self.manager
                    .resolve_name(&caller, name, &context.signal)
                    .await
                    .map_err(|error| ToolError::new(error.code.as_str(), error.message))?,
            ),
            None => None,
        };
        let status = arguments
            .get("status")
            .and_then(Value::as_str)
            .and_then(TeamTaskStatus::parse);
        let ready = arguments.get("ready").and_then(Value::as_bool);
        let filtered: Vec<TeamTaskView> = self
            .board
            .list_tasks()
            .into_iter()
            .filter(|task| status.is_none_or(|status| task.status == status))
            .filter(|task| {
                owner
                    .as_ref()
                    .is_none_or(|owner| task.owner_id.as_deref() == Some(owner.as_str()))
            })
            .filter(|task| unowned.is_none_or(|unowned| task.owner_id.is_none() == unowned))
            .filter(|task| ready.is_none_or(|ready| task.ready == ready))
            .collect();
        let total = filtered.len() as u64;
        let page: Vec<Value> = filtered
            .iter()
            .skip(cursor as usize)
            .take(limit as usize)
            .map(named_task_value)
            .collect();
        let mut value = json!({"tasks": page});
        if cursor + limit < total {
            value["nextCursor"] = json!(cursor + limit);
        }
        Ok(ToolOutput {
            content: task_render(&value),
            value,
            meta: None,
        })
    }
}

/// Read the complete latest value of one shared task.
pub struct TeamTaskGetTool {
    board: Arc<TeamBoard>,
    manager: Arc<SubagentManager>,
}

impl TeamTaskGetTool {
    /// Build the read tool.
    #[must_use]
    pub fn new(board: Arc<TeamBoard>, manager: Arc<SubagentManager>) -> Self {
        Self { board, manager }
    }
}

#[async_trait::async_trait]
impl Tool for TeamTaskGetTool {
    fn name(&self) -> &str {
        "team_task_get"
    }

    fn description(&self) -> &str {
        "Read the complete latest value of one shared task before changing or executing it."
    }

    fn parameters(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "task_id": {"type": "string", "description": "Shared task id."},
            },
            "required": ["task_id"],
        })
    }

    fn output_schema(&self) -> Value {
        task_view_schema()
    }

    async fn execute(
        &self,
        arguments: &Value,
        context: &ToolContext,
    ) -> Result<ToolOutput, ToolError> {
        let caller = require_agent(context, "team_task_get")?;
        require_board(context)?;
        attach(&self.manager, context, &caller);
        let view = self
            .board
            .get_task(arguments["task_id"].as_str().unwrap_or_default())
            .map_err(team_error)?;
        let value = named_task_value(&view);
        Ok(ToolOutput {
            content: task_render(&value),
            value,
            meta: None,
        })
    }
}

/// Compare-and-set one shared task action.
pub struct TeamTaskUpdateTool {
    board: Arc<TeamBoard>,
    manager: Arc<SubagentManager>,
}

impl TeamTaskUpdateTool {
    /// Build the mutation tool.
    #[must_use]
    pub fn new(board: Arc<TeamBoard>, manager: Arc<SubagentManager>) -> Self {
        Self { board, manager }
    }
}

#[async_trait::async_trait]
impl Tool for TeamTaskUpdateTool {
    fn name(&self) -> &str {
        "team_task_update"
    }

    fn description(&self) -> &str {
        "Compare-and-set a shared task action using the latest revision from team_task_get or team_task_list."
    }

    fn parameters(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "task_id": {"type": "string", "description": "Shared task id."},
                "expected_revision": {
                    "type": "integer",
                    "description": "Current task revision used as the CAS precondition.",
                },
                "action": {
                    "type": "string",
                    "enum": [
                        "claim", "release", "edit", "set_dependencies",
                        "complete", "reopen", "reassign", "delete",
                    ],
                    "description": "Task transition to apply.",
                },
                "subject": {"type": "string", "description": "Replacement title for edit."},
                "description": {
                    "type": "string",
                    "description": "Replacement details for edit.",
                },
                "blocked_by": {
                    "type": "array",
                    "items": {"type": "string"},
                    "description": "Complete blocker list for set_dependencies.",
                },
                "write_scopes": {
                    "type": "array",
                    "items": {"type": "string"},
                    "description": "Replacement workspace-relative write scopes for edit. Omit to keep current scopes; [] clears them.",
                },
                "owner": {
                    "type": "string",
                    "description": "Agent name of the root or any continuable descendant for root-only reassign; omit to unassign.",
                },
            },
            "required": ["task_id", "expected_revision", "action"],
        })
    }

    fn output_schema(&self) -> Value {
        task_view_schema()
    }

    async fn execute(
        &self,
        arguments: &Value,
        context: &ToolContext,
    ) -> Result<ToolOutput, ToolError> {
        let caller = require_agent(context, "team_task_update")?;
        require_board(context)?;
        attach(&self.manager, context, &caller);
        let action_name = arguments["action"].as_str().unwrap_or_default();
        let action = TeamTaskAction::parse(action_name).ok_or_else(|| {
            args_error(&[format!(
                "action must be one of the supported task actions; got {action_name:?}"
            )])
        })?;
        let (owner, owner_name) = match arguments.get("owner").and_then(Value::as_str) {
            Some(name) => {
                let resolved = self
                    .manager
                    .resolve_name(&caller, name, &context.signal)
                    .await
                    .map_err(|error| ToolError::new(error.code.as_str(), error.message))?;
                (Some(resolved), Some(name.to_owned()))
            }
            None => (None, None),
        };
        // Capture the caller's model-facing name for a claim's owner name. An
        // unnamed member is addressed by its Session id; that adds no name.
        let session_id = context
            .session
            .as_ref()
            .map(|session| session.header().id.to_string());
        let caller_name = self
            .manager
            .names_of(&caller)
            .ok()
            .map(|names| names.self_name)
            .filter(|name| Some(name) != session_id.as_ref());
        let request = UpdateTaskRequest {
            task_id: arguments["task_id"].as_str().unwrap_or_default().to_owned(),
            expected_revision: arguments["expected_revision"].as_u64().unwrap_or(0),
            action: Some(action),
            subject: arguments
                .get("subject")
                .and_then(Value::as_str)
                .map(str::to_owned),
            description: arguments
                .get("description")
                .and_then(Value::as_str)
                .map(str::to_owned),
            blocked_by: arguments
                .get("blocked_by")
                .map(|_| string_list(arguments.get("blocked_by"))),
            write_scopes: arguments
                .get("write_scopes")
                .map(|_| string_list(arguments.get("write_scopes"))),
            owner,
            owner_name,
            caller_name,
        };
        let view = self
            .board
            .update_task(&caller, request)
            .map_err(team_error)?;
        let value = named_task_value(&view);
        Ok(ToolOutput {
            content: task_render(&value),
            value,
            meta: None,
        })
    }
}

fn string_list(value: Option<&Value>) -> Vec<String> {
    value
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

/// Register the four Team tools on one registry for one board.
pub fn register_team_tools(
    registry: &mut dsh_tools::ToolRegistry,
    board: Arc<TeamBoard>,
    manager: Arc<SubagentManager>,
) -> Result<(), String> {
    registry.register(Arc::new(TeamTaskCreateTool::new(
        board.clone(),
        manager.clone(),
    )))?;
    registry.register(Arc::new(TeamTaskListTool::new(
        board.clone(),
        manager.clone(),
    )))?;
    registry.register(Arc::new(TeamTaskGetTool::new(
        board.clone(),
        manager.clone(),
    )))?;
    registry.register(Arc::new(TeamTaskUpdateTool::new(board, manager)))?;
    Ok(())
}

/// The Team policy text exposed to the system prompt when the board is enabled.
#[must_use]
pub fn team_policy_text(enabled: bool) -> &'static str {
    if enabled { TEAM_POLICY } else { "" }
}
