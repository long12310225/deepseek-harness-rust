//! `todo_write` tool: replace the agent's visible task list.

use crate::{Tool, ToolContext, ToolError, ToolOutput, object_schema};
use serde_json::{Value, json};
use std::sync::Mutex;

/// One todo entry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TodoItem {
    /// Stable id, generated when omitted.
    pub id: String,
    /// Task text.
    pub content: String,
    /// `pending`, `in_progress`, or `completed`.
    pub status: String,
}

/// Stateful todo list tool.
pub struct TodoWriteTool {
    todos: Mutex<Vec<TodoItem>>,
    next_id: Mutex<u64>,
}

impl Default for TodoWriteTool {
    fn default() -> Self {
        Self::new()
    }
}

impl TodoWriteTool {
    /// Build an empty tool.
    #[must_use]
    pub fn new() -> Self {
        Self {
            todos: Mutex::new(Vec::new()),
            next_id: Mutex::new(0),
        }
    }

    /// Current list.
    #[must_use]
    pub fn todos(&self) -> Vec<TodoItem> {
        self.todos
            .lock()
            .map(|todos| todos.clone())
            .unwrap_or_default()
    }
}

#[async_trait::async_trait]
impl Tool for TodoWriteTool {
    fn name(&self) -> &str {
        "todo_write"
    }

    fn description(&self) -> &str {
        "Replace the current todo list with the provided items."
    }

    fn parameters(&self) -> Value {
        object_schema(
            &[(
                "todos",
                json!({
                    "type": "array",
                    "items": object_schema(
                        &[
                            ("id", json!({"type": "string"})),
                            ("content", json!({"type": "string"})),
                            ("status", json!({"type": "string", "enum": ["pending", "in_progress", "completed"]})),
                        ],
                        &["content", "status"],
                    ),
                }),
            )],
            &["todos"],
        )
    }

    fn output_schema(&self) -> Value {
        object_schema(
            &[(
                "todos",
                json!({
                    "type": "array",
                    "items": object_schema(
                        &[
                            ("id", json!({"type": "string"})),
                            ("content", json!({"type": "string"})),
                            ("status", json!({"type": "string"})),
                        ],
                        &["id", "content", "status"],
                    ),
                }),
            )],
            &["todos"],
        )
    }

    async fn execute(
        &self,
        arguments: &Value,
        _context: &ToolContext,
    ) -> Result<ToolOutput, ToolError> {
        let todos = arguments
            .get("todos")
            .and_then(Value::as_array)
            .ok_or_else(|| ToolError::new("INVALID_ARGUMENTS", "todos must be an array"))?;
        let mut next = self
            .next_id
            .lock()
            .map_err(|_| ToolError::new("TODO_STATE", "todo id lock poisoned"))?;
        let mut parsed = Vec::with_capacity(todos.len());
        for todo in todos {
            let content = todo
                .get("content")
                .and_then(Value::as_str)
                .filter(|content| !content.trim().is_empty())
                .ok_or_else(|| {
                    ToolError::new("INVALID_ARGUMENTS", "todo content must be non-empty")
                })?;
            let status = todo
                .get("status")
                .and_then(Value::as_str)
                .filter(|status| matches!(*status, "pending" | "in_progress" | "completed"))
                .ok_or_else(|| ToolError::new("INVALID_ARGUMENTS", "todo status is invalid"))?;
            let id = match todo.get("id").and_then(Value::as_str) {
                Some(id) if !id.is_empty() => id.to_owned(),
                _ => {
                    *next += 1;
                    format!("todo-{}", *next)
                }
            };
            parsed.push(TodoItem {
                id,
                content: content.to_owned(),
                status: status.to_owned(),
            });
        }
        let mut stored = self
            .todos
            .lock()
            .map_err(|_| ToolError::new("TODO_STATE", "todo lock poisoned"))?;
        *stored = parsed.clone();
        let body = if parsed.is_empty() {
            "Todo list cleared".to_owned()
        } else {
            parsed
                .iter()
                .map(|todo| format!("[{}] {} ({})", todo.status, todo.content, todo.id))
                .collect::<Vec<_>>()
                .join("\n")
        };
        Ok(ToolOutput::new(
            json!({"todos": parsed.iter().map(|todo| json!({"id": todo.id, "content": todo.content, "status": todo.status})).collect::<Vec<_>>() }),
            vec![json!({"type": "text", "text": body})],
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn replaces_the_list() {
        let tool = TodoWriteTool::new();
        let context = ToolContext::new("call", "/tmp");
        tool.execute(
            &json!({"todos": [{"content": "first", "status": "pending"}]}),
            &context,
        )
        .await
        .expect("write");
        assert_eq!(tool.todos().len(), 1);
        tool.execute(
            &json!({"todos": [{"content": "done", "status": "completed"}]}),
            &context,
        )
        .await
        .expect("write");
        assert_eq!(tool.todos()[0].content, "done");
        assert!(
            tool.execute(
                &json!({"todos": [{"content": "x", "status": "bogus"}]}),
                &context
            )
            .await
            .is_err()
        );
    }
}
