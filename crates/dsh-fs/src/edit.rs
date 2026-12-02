//! Model-facing `edit`: a literal replacement requiring a unique match unless
//! `replace_all` is set, preserving the file's line-ending style.

use crate::{FsTarget, invalid_arguments, text, text_output};
use dsh_tools::{Tool, ToolContext, ToolError, ToolOutput, object_schema};
use serde_json::{Value, json};
use std::sync::Arc;

struct EditInput {
    file_path: String,
    old_string: String,
    new_string: String,
    replace_all: bool,
}

impl EditInput {
    fn parse(arguments: &Value) -> Result<Self, ToolError> {
        let file_path = arguments
            .get("file_path")
            .and_then(Value::as_str)
            .filter(|value| !value.trim().is_empty())
            .ok_or_else(|| invalid_arguments("file_path must be a non-empty string"))?
            .to_owned();
        let old_string = arguments
            .get("old_string")
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty())
            .ok_or_else(|| invalid_arguments("old_string must be a non-empty string"))?
            .to_owned();
        let new_string = arguments
            .get("new_string")
            .and_then(Value::as_str)
            .ok_or_else(|| invalid_arguments("new_string must be a string"))?
            .to_owned();
        if old_string == new_string {
            return Err(invalid_arguments("old_string and new_string must differ"));
        }
        let replace_all = arguments
            .get("replace_all")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        Ok(Self {
            file_path,
            old_string,
            new_string,
            replace_all,
        })
    }
}

fn count_occurrences(content: &str, needle: &str) -> usize {
    content.matches(needle).count()
}

fn apply_literal_edit(
    content: &str,
    old_string: &str,
    new_string: &str,
    replace_all: bool,
    display: &std::path::Path,
) -> Result<String, ToolError> {
    let old_normalized = text::normalize_line_endings(old_string);
    if old_normalized.is_empty() {
        return Err(ToolError::new(
            "FS_EDIT_NOT_FOUND",
            "old_string must be a non-empty string",
        ));
    }
    let new_normalized = text::normalize_line_endings(new_string);
    let count = count_occurrences(content, &old_normalized);
    if count == 0 {
        return Err(ToolError::new(
            "FS_EDIT_NOT_FOUND",
            format!("old_string was not found in \"{}\"", display.display()),
        ));
    }
    if !replace_all && count > 1 {
        return Err(ToolError::new(
            "FS_AMBIGUOUS_EDIT",
            format!(
                "old_string matched {count} times in \"{}\"; provide a more specific old_string or set replace_all to true",
                display.display()
            ),
        ));
    }
    Ok(content.replace(&old_normalized, &new_normalized))
}

fn format_edit_output(display_path: &str, replace_all: bool) -> String {
    if replace_all {
        format!(
            "The file {display_path} has been updated. All occurrences were successfully replaced."
        )
    } else {
        format!("The file {display_path} has been updated successfully.")
    }
}

/// `edit` tool.
pub struct EditTool {
    fs: Arc<crate::Fs>,
}

impl EditTool {
    /// Build the tool.
    #[must_use]
    pub fn new(fs: Arc<crate::Fs>) -> Self {
        Self { fs }
    }
}

#[async_trait::async_trait]
impl Tool for EditTool {
    fn name(&self) -> &str {
        "edit"
    }

    fn description(&self) -> &str {
        "Edit an existing UTF-8 text file by replacing literal text."
    }

    fn parameters(&self) -> Value {
        object_schema(
            &[
                (
                    "file_path",
                    json!({
                        "type": "string",
                        "description": "Path to edit, resolved by the filesystem backend. Provide `file_path` before `old_string` and `new_string` in the arguments.",
                    }),
                ),
                (
                    "old_string",
                    json!({"type": "string", "description": "Literal text to replace."}),
                ),
                (
                    "new_string",
                    json!({"type": "string", "description": "Literal replacement text. Use an empty string to delete the match."}),
                ),
                (
                    "replace_all",
                    json!({"type": "boolean", "description": "Replace all matches. Defaults to false; when false, old_string must appear exactly once."}),
                ),
            ],
            &["file_path", "old_string", "new_string"],
        )
    }

    fn output_schema(&self) -> Value {
        object_schema(
            &[
                (
                    "path",
                    json!({"type": "string", "description": "Canonical absolute path in the filesystem execution world."}),
                ),
                ("before", json!({"type": "string"})),
                ("after", json!({"type": "string"})),
            ],
            &["path", "before", "after"],
        )
    }

    async fn execute(
        &self,
        arguments: &Value,
        _context: &ToolContext,
    ) -> Result<ToolOutput, ToolError> {
        let input = EditInput::parse(arguments)?;
        let target: FsTarget = self.fs.resolve_write_target(&input.file_path)?;
        match std::fs::metadata(&target.canonical) {
            Ok(metadata) => {
                if !metadata.is_file() {
                    return Err(ToolError::new(
                        "FS_NOT_REGULAR_FILE",
                        format!(
                            "cannot edit \"{}\": not a regular file",
                            target.display.display()
                        ),
                    ));
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Err(ToolError::new(
                    "FS_STALE_VERSION",
                    format!(
                        "cannot edit \"{}\": file changed since it was read",
                        target.display.display()
                    ),
                ));
            }
            Err(error) => return Err(text::io_error("edit", &target.display, &error)),
        }
        let (before, line_endings) = text::read_for_edit(&target)?;
        let after = apply_literal_edit(
            &before,
            &input.old_string,
            &input.new_string,
            input.replace_all,
            &target.display,
        )?;
        let content = text::restore_line_endings(&after, line_endings);
        let mode = std::fs::metadata(&target.canonical)
            .ok()
            .and_then(|metadata| text::file_mode(&metadata));
        text::write_file_atomic(&target, &content, mode)?;
        let canonical =
            crate::canonical_path(&target.canonical).unwrap_or_else(|_| target.canonical.clone());
        let display_path = canonical.display().to_string();
        Ok(ToolOutput::new(
            json!({"path": display_path, "before": before, "after": after}),
            text_output(format_edit_output(&display_path, input.replace_all)),
        ))
    }
}
