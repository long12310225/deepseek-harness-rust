//! Model-facing `write`: atomic create-or-replace of a UTF-8 text file.

use crate::{FsTarget, invalid_arguments, text, text_output};
use dsh_tools::{Tool, ToolContext, ToolError, ToolOutput, object_schema};
use serde_json::{Value, json};
use std::sync::Arc;

fn parse_write_args(arguments: &Value) -> Result<(String, String), ToolError> {
    let file_path = arguments
        .get("file_path")
        .and_then(Value::as_str)
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| invalid_arguments("file_path must be a non-empty string"))?
        .to_owned();
    let content = arguments
        .get("content")
        .and_then(Value::as_str)
        .ok_or_else(|| invalid_arguments("content must be a string"))?
        .to_owned();
    Ok((file_path, content))
}

fn format_write_output(display_path: &str, operation: &str) -> String {
    let verb = if operation == "create" {
        "Created"
    } else {
        "Updated"
    };
    format!("<path>{display_path}</path>\n<type>file</type>\n<content>\n{verb} file\n</content>")
}

/// `write` tool.
pub struct WriteTool {
    fs: Arc<crate::Fs>,
}

impl WriteTool {
    /// Build the tool.
    #[must_use]
    pub fn new(fs: Arc<crate::Fs>) -> Self {
        Self { fs }
    }
}

#[async_trait::async_trait]
impl Tool for WriteTool {
    fn name(&self) -> &str {
        "write"
    }

    fn description(&self) -> &str {
        "Create or fully replace a UTF-8 text file."
    }

    fn parameters(&self) -> Value {
        object_schema(
            &[
                (
                    "file_path",
                    json!({
                        "type": "string",
                        "description": "Path to write, resolved by the filesystem backend. Provide `file_path` before `content` in the arguments.",
                    }),
                ),
                (
                    "content",
                    json!({"type": "string", "description": "Full UTF-8 text content to write."}),
                ),
            ],
            &["file_path", "content"],
        )
    }

    fn output_schema(&self) -> Value {
        object_schema(
            &[
                (
                    "path",
                    json!({"type": "string", "description": "Canonical absolute path in the filesystem execution world."}),
                ),
                (
                    "operation",
                    json!({"type": "string", "enum": ["create", "update"]}),
                ),
                (
                    "before",
                    json!({"oneOf": [{"type": "string"}, {"type": "null"}]}),
                ),
                ("after", json!({"type": "string"})),
            ],
            &["path", "operation", "before", "after"],
        )
    }

    async fn execute(
        &self,
        arguments: &Value,
        _context: &ToolContext,
    ) -> Result<ToolOutput, ToolError> {
        let (file_path, content) = parse_write_args(arguments)?;
        let target: FsTarget = self.fs.resolve_write_target(&file_path)?;
        let existing = match std::fs::metadata(&target.canonical) {
            Ok(metadata) => Some(metadata),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            Err(error) => return Err(text::io_error("write", &target.display, &error)),
        };
        if let Some(metadata) = &existing {
            if !metadata.is_file() {
                return Err(ToolError::new(
                    "FS_NOT_REGULAR_FILE",
                    format!(
                        "cannot write \"{}\": not a regular file",
                        target.display.display()
                    ),
                ));
            }
        }
        let before = if existing.is_some() && (content.len() as u64) < text::DIFF_BASIS_MAX_BYTES {
            text::read_text_for_diff(&target)
        } else {
            None
        };
        let mode = existing.as_ref().and_then(text::file_mode);
        text::write_file_atomic(&target, &content, mode)?;
        let canonical =
            crate::canonical_path(&target.canonical).unwrap_or_else(|_| target.canonical.clone());
        let display_path = canonical.display().to_string();
        let operation = if existing.is_some() {
            "update"
        } else {
            "create"
        };
        let after = text::normalize_line_endings(&content);
        Ok(ToolOutput::new(
            json!({
                "path": display_path,
                "operation": operation,
                "before": before,
                "after": after,
            }),
            text_output(format_write_output(&display_path, operation)),
        ))
    }
}
