//! `todo_write`: model-facing whole-list replacement of an agent's task list.
//!
//! Port of the pinned oracle `@deepseek-ai/dsh-tool-todo`. Each call appends a
//! `todo/write` snapshot to the calling agent's session; replay is
//! last-write-wins, and the tool keeps no state of its own. A non-agent caller
//! has no owning list and is rejected.

use crate::{Tool, ToolContext, ToolError, ToolOutput};
use serde_json::{Value, json};
use std::collections::HashSet;

const DESCRIPTION_HEAD: &str = "Record and update a task list to plan multi-step work and show \
     progress; skip it for trivial single-step tasks. Add one todo per concrete step before you \
     start. ";

const DESCRIPTION_PARALLEL: &str = "While work remains, keep the todos being worked on \
     `in_progress`, several only when work runs in parallel. ";

const DESCRIPTION_SINGLE: &str = "While work remains, keep exactly one todo `in_progress`. ";

const DESCRIPTION_TAIL: &str = "Mark each todo `completed` as soon as it is done.";

const STATUSES: [&str; 3] = ["pending", "in_progress", "completed"];

/// One entry in an agent's todo list.
///
/// Deliberately minimal: a human-readable `content` line and a three-state
/// `status`. The list is replaced wholesale on every write, so entries need no
/// stable identity.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TodoItem {
    /// What the task is — a short imperative line.
    pub content: String,
    /// Lifecycle state.
    pub status: TodoStatus,
}

impl TodoItem {
    /// Canonical JSON form written to the session and returned as the value.
    fn to_value(&self) -> Value {
        json!({"content": self.content, "status": self.status.as_str()})
    }
}

/// Lifecycle state of one todo entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TodoStatus {
    /// Not started.
    Pending,
    /// Being worked on now; parallel work may mark several.
    InProgress,
    /// Finished.
    Completed,
}

impl TodoStatus {
    /// Wire name.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::InProgress => "in_progress",
            Self::Completed => "completed",
        }
    }

    /// Parse a wire name.
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "pending" => Some(Self::Pending),
            "in_progress" => Some(Self::InProgress),
            "completed" => Some(Self::Completed),
            _ => None,
        }
    }
}

/// Model-facing todo tool configuration.
#[derive(Clone, Debug)]
pub struct TodoConfig {
    /// Whether several todos may be `in_progress` at once. True suits agents
    /// that run work concurrently; false restores the single-active discipline,
    /// where the description asks for exactly one and a call marking more is
    /// rejected.
    pub allow_parallel_in_progress: bool,
}

impl Default for TodoConfig {
    fn default() -> Self {
        Self {
            allow_parallel_in_progress: true,
        }
    }
}

/// The `todo_write` tool.
pub struct TodoWriteTool {
    config: TodoConfig,
    description: String,
}

impl Default for TodoWriteTool {
    fn default() -> Self {
        Self::new()
    }
}

impl TodoWriteTool {
    /// Build the tool with the shipped deployment policy.
    #[must_use]
    pub fn new() -> Self {
        Self::with_config(TodoConfig::default())
    }

    /// Build the tool with an explicit policy.
    #[must_use]
    pub fn with_config(config: TodoConfig) -> Self {
        let description = describe(config.allow_parallel_in_progress);
        Self {
            config,
            description,
        }
    }

    /// The policy this tool was built with.
    #[must_use]
    pub fn config(&self) -> &TodoConfig {
        &self.config
    }
}

/// The model-facing description for one activation. The active-status clause is
/// the only part that varies with the parallel policy.
fn describe(allow_parallel: bool) -> String {
    let mut description = String::from(DESCRIPTION_HEAD);
    description.push_str(if allow_parallel {
        DESCRIPTION_PARALLEL
    } else {
        DESCRIPTION_SINGLE
    });
    description.push_str(DESCRIPTION_TAIL);
    description
}

/// Validate the value constraints the schema cannot express and build the
/// canonical list: trimmed non-empty unique content, and at most one
/// `in_progress` item unless the deployment allows parallel work.
fn to_todo_list(raw: &[Value], allow_parallel: bool) -> Result<Vec<TodoItem>, ToolError> {
    let mut todos = Vec::with_capacity(raw.len());
    let mut seen = HashSet::new();
    let mut active = 0usize;
    for (index, item) in raw.iter().enumerate() {
        let content = item
            .get("content")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or_default();
        if content.is_empty() {
            return Err(ToolError::new(
                "INVALID_ARGUMENTS",
                format!("todos[{index}].content must be a non-empty string"),
            ));
        }
        if !seen.insert(content.to_owned()) {
            return Err(ToolError::new(
                "INVALID_ARGUMENTS",
                format!("todos[{index}].content duplicates {}", quoted(content)),
            ));
        }
        let status = item
            .get("status")
            .and_then(Value::as_str)
            .and_then(TodoStatus::parse)
            .ok_or_else(|| {
                ToolError::new(
                    "INVALID_ARGUMENTS",
                    format!(
                        "todos[{index}].status must be one of {}",
                        STATUSES.join(", ")
                    ),
                )
            })?;
        if status == TodoStatus::InProgress {
            active += 1;
        }
        todos.push(TodoItem {
            content: content.to_owned(),
            status,
        });
    }
    if !allow_parallel && active > 1 {
        return Err(ToolError::new(
            "INVALID_ARGUMENTS",
            format!("at most one task may be in_progress (got {active})"),
        ));
    }
    Ok(todos)
}

/// Quote a content string the way the oracle's `JSON.stringify` does.
fn quoted(content: &str) -> String {
    serde_json::to_string(content).unwrap_or_else(|_| format!("\"{content}\""))
}

fn parameters_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "todos": {
                "type": "array",
                "description": "The COMPLETE task list, replacing any previous list.",
                "items": {
                    "type": "object",
                    "additionalProperties": false,
                    "properties": {
                        "content": {
                            "type": "string",
                            "description": "What the task is — a short imperative line."
                        },
                        "status": {
                            "type": "string",
                            "description": "pending (not started) | in_progress (now) | completed (done).",
                            "enum": STATUSES
                        }
                    },
                    "required": ["content", "status"]
                }
            }
        },
        "required": ["todos"]
    })
}

fn output_schema() -> Value {
    json!({
        "type": "object",
        "additionalProperties": false,
        "properties": {
            "todos": {
                "type": "array",
                "items": {
                    "type": "object",
                    "additionalProperties": false,
                    "properties": {
                        "content": {"type": "string"},
                        "status": {"type": "string", "enum": STATUSES}
                    },
                    "required": ["content", "status"]
                }
            },
            "counts": {
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "pending": {"type": "integer"},
                    "inProgress": {"type": "integer"},
                    "completed": {"type": "integer"}
                },
                "required": ["pending", "inProgress", "completed"]
            }
        },
        "required": ["todos", "counts"]
    })
}

#[async_trait::async_trait]
impl Tool for TodoWriteTool {
    fn name(&self) -> &str {
        "todo_write"
    }

    fn description(&self) -> &str {
        &self.description
    }

    fn parameters(&self) -> Value {
        parameters_schema()
    }

    fn output_schema(&self) -> Value {
        output_schema()
    }

    async fn execute(
        &self,
        arguments: &Value,
        context: &ToolContext,
    ) -> Result<ToolOutput, ToolError> {
        let raw = arguments
            .get("todos")
            .and_then(Value::as_array)
            .ok_or_else(|| ToolError::new("INVALID_ARGUMENTS", "todos must be an array"))?;
        let todos = to_todo_list(raw, self.config.allow_parallel_in_progress)?;
        let session = context.session.as_ref().ok_or_else(|| {
            // The list is per-agent-session state; a non-agent caller (no
            // owning session) has nowhere to write it. Reject rather than
            // silently no-op.
            ToolError::new(
                "TOOL_CONTEXT_UNAVAILABLE",
                "todo_write requires an owning agent session",
            )
        })?;
        let values: Vec<Value> = todos.iter().map(TodoItem::to_value).collect();
        session
            .append(
                "todo/write",
                json!({"todos": values.clone()}),
                None,
                Vec::new(),
            )
            .map_err(|error| ToolError::new("SESSION_APPEND_FAILED", error.to_string()))?;
        let count = |status: TodoStatus| todos.iter().filter(|todo| todo.status == status).count();
        let pending = count(TodoStatus::Pending);
        let in_progress = count(TodoStatus::InProgress);
        let completed = count(TodoStatus::Completed);
        let text = format!(
            "Updated todo list: {pending} pending, {in_progress} in progress, {completed} completed."
        );
        Ok(ToolOutput::new(
            json!({
                "todos": values,
                "counts": {
                    "pending": pending,
                    "inProgress": in_progress,
                    "completed": completed,
                }
            }),
            vec![json!({"type": "text", "text": text})],
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ToolCall, ToolExecutionResult, ToolFailure, ToolPipeline, ToolRegistry};
    use dsh_session::{SessionHandle, SessionHeader, SessionStore};
    use dsh_types::SessionId;
    use serde_json::json;
    use std::sync::Arc;

    fn session() -> SessionHandle {
        SessionHandle::new(SessionStore::new(SessionHeader::new(
            SessionId::new("s1"),
            1,
        )))
    }

    fn context(session: SessionHandle) -> ToolContext {
        ToolContext::new("call", "/tmp").with_session(session)
    }

    fn rendered(output: &ToolOutput) -> String {
        output
            .content
            .iter()
            .filter_map(|block| block.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join("")
    }

    fn todo_events(session: &SessionHandle) -> Vec<Value> {
        session
            .snapshot()
            .events
            .into_iter()
            .filter(|event| event.event_type == "todo/write")
            .map(|event| event.data)
            .collect()
    }

    #[test]
    fn schema_is_an_array_of_content_and_status() {
        let tool = TodoWriteTool::new();
        let parameters = tool.parameters();
        let properties = parameters["properties"]
            .as_object()
            .expect("properties object");
        assert_eq!(properties.len(), 1);
        assert!(properties.contains_key("todos"));
        let todos = &properties["todos"];
        assert_eq!(todos["type"], "array");
        assert_eq!(
            todos["description"],
            "The COMPLETE task list, replacing any previous list."
        );
        let item = &todos["items"];
        assert_eq!(item["type"], "object");
        assert_eq!(item["additionalProperties"], json!(false));
        assert_eq!(item["required"], json!(["content", "status"]));
        let item_properties = item["properties"]
            .as_object()
            .expect("item properties object");
        assert_eq!(item_properties.len(), 2);
        assert!(item_properties.contains_key("content"));
        assert!(item_properties.contains_key("status"));
        assert_eq!(item_properties["content"]["type"], "string");
        assert_eq!(
            item_properties["content"]["description"],
            "What the task is — a short imperative line."
        );
        assert_eq!(item_properties["status"]["type"], "string");
        assert_eq!(
            item_properties["status"]["description"],
            "pending (not started) | in_progress (now) | completed (done)."
        );
        assert_eq!(
            item_properties["status"]["enum"],
            json!(["pending", "in_progress", "completed"])
        );
        assert_eq!(parameters["required"], json!(["todos"]));
        // The implicit parameter root stays open, like the oracle's DSL.
        assert!(
            !parameters
                .as_object()
                .expect("root object")
                .contains_key("additionalProperties")
        );
    }

    #[test]
    fn output_schema_closes_every_object() {
        let schema = TodoWriteTool::new().output_schema();
        assert_eq!(schema["type"], "object");
        assert_eq!(schema["additionalProperties"], json!(false));
        assert_eq!(schema["required"], json!(["todos", "counts"]));
        assert_eq!(schema["properties"]["todos"]["type"], "array");
        assert_eq!(
            schema["properties"]["todos"]["items"]["required"],
            json!(["content", "status"])
        );
        assert_eq!(
            schema["properties"]["counts"]["required"],
            json!(["pending", "inProgress", "completed"])
        );
        assert_eq!(
            schema["properties"]["counts"]["properties"]["pending"]["type"],
            "integer"
        );
    }

    #[tokio::test]
    async fn appends_the_whole_list_and_returns_counts() {
        let tool = TodoWriteTool::new();
        let session = session();
        let result = tool
            .execute(
                &json!({"todos": [
                    {"content": "plan", "status": "in_progress"},
                    {"content": "build", "status": "pending"}
                ]}),
                &context(session.clone()),
            )
            .await
            .expect("write");
        assert_eq!(
            result.value,
            json!({
                "todos": [
                    {"content": "plan", "status": "in_progress"},
                    {"content": "build", "status": "pending"}
                ],
                "counts": {"pending": 1, "inProgress": 1, "completed": 0}
            })
        );
        assert_eq!(
            rendered(&result),
            "Updated todo list: 1 pending, 1 in progress, 0 completed."
        );
        assert_eq!(
            todo_events(&session),
            vec![json!({"todos": [
                {"content": "plan", "status": "in_progress"},
                {"content": "build", "status": "pending"}
            ]})]
        );
    }

    #[tokio::test]
    async fn stores_the_trimmed_content() {
        let tool = TodoWriteTool::new();
        let session = session();
        tool.execute(
            &json!({"todos": [{"content": "  plan the work  ", "status": "pending"}]}),
            &context(session.clone()),
        )
        .await
        .expect("write");
        assert_eq!(
            todo_events(&session),
            vec![json!({"todos": [{"content": "plan the work", "status": "pending"}]})]
        );
    }

    #[tokio::test]
    async fn replaces_the_list_on_a_second_call() {
        let tool = TodoWriteTool::new();
        let session = session();
        tool.execute(
            &json!({"todos": [{"content": "a", "status": "pending"}]}),
            &context(session.clone()),
        )
        .await
        .expect("write");
        tool.execute(
            &json!({"todos": [
                {"content": "a", "status": "completed"},
                {"content": "b", "status": "in_progress"}
            ]}),
            &context(session.clone()),
        )
        .await
        .expect("write");
        let events = todo_events(&session);
        assert_eq!(events.len(), 2);
        assert_eq!(
            events.last().expect("last write"),
            &json!({"todos": [
                {"content": "a", "status": "completed"},
                {"content": "b", "status": "in_progress"}
            ]})
        );
    }

    #[tokio::test]
    async fn rejects_empty_content_after_trimming() {
        let tool = TodoWriteTool::new();
        let session = session();
        let error = tool
            .execute(
                &json!({"todos": [{"content": "   ", "status": "pending"}]}),
                &context(session.clone()),
            )
            .await
            .expect_err("blank content");
        assert_eq!(error.code, "INVALID_ARGUMENTS");
        assert_eq!(error.message, "todos[0].content must be a non-empty string");
        assert!(todo_events(&session).is_empty());
    }

    #[tokio::test]
    async fn rejects_duplicate_content_after_trimming() {
        let tool = TodoWriteTool::new();
        let session = session();
        let error = tool
            .execute(
                &json!({"todos": [
                    {"content": "dup", "status": "pending"},
                    {"content": "  dup ", "status": "completed"}
                ]}),
                &context(session.clone()),
            )
            .await
            .expect_err("duplicate");
        assert_eq!(error.code, "INVALID_ARGUMENTS");
        assert_eq!(error.message, "todos[1].content duplicates \"dup\"");
        assert!(todo_events(&session).is_empty());
    }

    #[tokio::test]
    async fn accepts_several_in_progress_items_when_parallel() {
        let tool = TodoWriteTool::new();
        let session = session();
        let result = tool
            .execute(
                &json!({"todos": [
                    {"content": "run subagent a", "status": "in_progress"},
                    {"content": "run subagent b", "status": "in_progress"},
                    {"content": "merge results", "status": "pending"}
                ]}),
                &context(session.clone()),
            )
            .await
            .expect("write");
        assert_eq!(
            result.value,
            json!({
                "todos": [
                    {"content": "run subagent a", "status": "in_progress"},
                    {"content": "run subagent b", "status": "in_progress"},
                    {"content": "merge results", "status": "pending"}
                ],
                "counts": {"pending": 1, "inProgress": 2, "completed": 0}
            })
        );
        assert_eq!(todo_events(&session).len(), 1);
    }

    #[tokio::test]
    async fn single_active_policy_rejects_several_in_progress() {
        let tool = TodoWriteTool::with_config(TodoConfig {
            allow_parallel_in_progress: false,
        });
        let session = session();
        let error = tool
            .execute(
                &json!({"todos": [
                    {"content": "run subagent a", "status": "in_progress"},
                    {"content": "run subagent b", "status": "in_progress"}
                ]}),
                &context(session.clone()),
            )
            .await
            .expect_err("parallel rejected");
        assert_eq!(error.code, "INVALID_ARGUMENTS");
        assert_eq!(error.message, "at most one task may be in_progress (got 2)");
        // A rejected call must not reach the durable log.
        assert!(todo_events(&session).is_empty());
    }

    #[tokio::test]
    async fn single_active_policy_accepts_one_active_item() {
        let tool = TodoWriteTool::with_config(TodoConfig {
            allow_parallel_in_progress: false,
        });
        let result = tool
            .execute(
                &json!({"todos": [
                    {"content": "run subagent a", "status": "in_progress"},
                    {"content": "run subagent b", "status": "pending"}
                ]}),
                &context(session()),
            )
            .await
            .expect("write");
        assert_eq!(result.value["counts"]["inProgress"], 1);
    }

    #[tokio::test]
    async fn parallel_policy_accepts_the_list_the_single_policy_rejects() {
        let parallel = json!({"todos": [
            {"content": "run subagent a", "status": "in_progress"},
            {"content": "run subagent b", "status": "in_progress"}
        ]});
        assert!(
            TodoWriteTool::new()
                .execute(&parallel, &context(session()))
                .await
                .is_ok()
        );
        assert!(
            TodoWriteTool::with_config(TodoConfig {
                allow_parallel_in_progress: false,
            })
            .execute(&parallel, &context(session()))
            .await
            .is_err()
        );
    }

    #[test]
    fn description_tracks_the_parallel_policy() {
        let parallel = describe(true);
        assert_eq!(
            parallel,
            "Record and update a task list to plan multi-step work and show progress; \
             skip it for trivial single-step tasks. Add one todo per concrete step before you start. \
             While work remains, keep the todos being worked on `in_progress`, several only when \
             work runs in parallel. Mark each todo `completed` as soon as it is done."
        );
        assert!(parallel.contains("several only when work runs in parallel"));
        assert!(!parallel.contains("exactly one"));

        let single = describe(false);
        assert_eq!(
            single,
            "Record and update a task list to plan multi-step work and show progress; \
             skip it for trivial single-step tasks. Add one todo per concrete step before you start. \
             While work remains, keep exactly one todo `in_progress`. \
             Mark each todo `completed` as soon as it is done."
        );
        assert!(single.contains("keep exactly one todo `in_progress`"));
        assert!(!single.contains("several only"));

        assert_eq!(TodoWriteTool::new().description(), parallel);
        assert_eq!(
            TodoWriteTool::with_config(TodoConfig {
                allow_parallel_in_progress: false,
            })
            .description(),
            single
        );
    }

    #[tokio::test]
    async fn rejects_a_caller_without_an_owning_session() {
        let tool = TodoWriteTool::new();
        let error = tool
            .execute(
                &json!({"todos": [{"content": "a", "status": "pending"}]}),
                &ToolContext::new("call", "/tmp"),
            )
            .await
            .expect_err("no session");
        assert_eq!(error.code, "TOOL_CONTEXT_UNAVAILABLE");
        assert_eq!(error.message, "todo_write requires an owning agent session");
    }

    #[tokio::test]
    async fn clears_the_list_with_an_empty_array() {
        let tool = TodoWriteTool::new();
        let session = session();
        tool.execute(
            &json!({"todos": [{"content": "a", "status": "pending"}]}),
            &context(session.clone()),
        )
        .await
        .expect("first write");
        let result = tool
            .execute(&json!({"todos": []}), &context(session.clone()))
            .await
            .expect("clear");
        assert_eq!(
            result.value,
            json!({
                "todos": [],
                "counts": {"pending": 0, "inProgress": 0, "completed": 0}
            })
        );
        assert_eq!(
            rendered(&result),
            "Updated todo list: 0 pending, 0 in progress, 0 completed."
        );
        assert_eq!(
            todo_events(&session).last().expect("last write"),
            &json!({"todos": []})
        );
    }

    #[tokio::test]
    async fn appends_no_derived_message() {
        let tool = TodoWriteTool::new();
        let session = session();
        tool.execute(
            &json!({"todos": [{"content": "a", "status": "pending"}]}),
            &context(session.clone()),
        )
        .await
        .expect("write");
        assert!(session.derive_messages().is_empty());
        assert_eq!(session.snapshot().events[0].surface_op, None);
    }

    #[tokio::test]
    async fn registry_rejects_malformed_arguments_before_execute() {
        let mut registry = ToolRegistry::new();
        registry
            .register(Arc::new(TodoWriteTool::new()))
            .expect("register");
        let session = session();
        let context = context(session.clone());
        for arguments in [
            json!({"todos": [{"content": "x", "status": "doing"}]}),
            json!({"todos": "nope"}),
            json!({"todos": [{"content": "a", "status": "pending", "children": []}]}),
        ] {
            let result = registry
                .execute(
                    ToolCall::new("call", "todo_write", arguments),
                    &context,
                    &ToolPipeline::default(),
                )
                .await;
            assert!(matches!(
                result,
                ToolExecutionResult::Failure(ToolFailure { error, .. })
                    if error.code == "INVALID_ARGUMENTS"
            ));
        }
        assert!(todo_events(&session).is_empty());
    }
}
