//! Model-facing UTF-8 `read`: a bounded, line-numbered window rendered in the
//! oracle's `<path>/<type>/<content>` envelope with its exact pagination footer.

use crate::{FsTarget, invalid_arguments, text, text_output};
use dsh_tools::{Tool, ToolContext, ToolError, ToolOutput, object_schema};
use serde_json::{Value, json};
use std::sync::Arc;

/// Default and maximum number of lines returned by one `read` call.
pub const READ_LIMIT: u64 = 2000;

/// Files at or above this size stream instead of loading whole into memory.
pub const STREAM_MIN_SIZE: u64 = 10 * 1024 * 1024;

/// Default maximum characters returned for a single line.
pub const READ_MAX_LINE_LENGTH: usize = 2000;

/// Default maximum bytes returned for the selected lines of one `read` call.
pub const READ_MAX_BYTES: usize = 50 * 1024;

#[derive(Debug)]
struct ReadInput {
    file_path: String,
    offset: u64,
    limit: u64,
}

fn parse_read_args(arguments: &Value) -> Result<ReadInput, ToolError> {
    let file_path = arguments
        .get("file_path")
        .and_then(Value::as_str)
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| invalid_arguments("file_path must be a non-empty string"))?
        .to_owned();
    let offset = match arguments.get("offset") {
        None | Some(Value::Null) => 1,
        Some(value) => value
            .as_u64()
            .filter(|value| *value >= 1)
            .ok_or_else(|| invalid_arguments("offset must be a positive integer"))?,
    };
    let limit = match arguments.get("limit") {
        None | Some(Value::Null) => READ_LIMIT,
        Some(value) => value
            .as_u64()
            .filter(|value| *value >= 1)
            .ok_or_else(|| invalid_arguments("limit must be a positive integer"))?,
    };
    if limit > READ_LIMIT {
        return Err(invalid_arguments(format!(
            "limit must be less than or equal to {READ_LIMIT}"
        )));
    }
    Ok(ReadInput {
        file_path,
        offset,
        limit,
    })
}

#[derive(Debug)]
struct WindowLine {
    number: u64,
    text: String,
}

#[derive(Debug)]
struct ReadWindow {
    lines: Vec<WindowLine>,
    total_lines: u64,
    truncated_by_bytes: bool,
}

fn truncate_line(line: &str, max_line_length: usize) -> String {
    if line.chars().count() > max_line_length {
        let mut truncated: String = line.chars().take(max_line_length).collect();
        truncated.push_str(&format!("... (line truncated to {max_line_length} chars)"));
        truncated
    } else {
        line.to_owned()
    }
}

fn build_window(
    input: &ReadInput,
    content: &str,
    max_line_length: usize,
) -> Result<ReadWindow, ToolError> {
    let mut lines: Vec<&str> = content.split('\n').collect();
    if content.ends_with('\n') {
        lines.pop();
    }
    if content.is_empty() {
        lines.clear();
    }
    let mut window = ReadWindow {
        lines: Vec::new(),
        total_lines: 0,
        truncated_by_bytes: false,
    };
    let mut output_bytes = 0usize;
    for raw_line in lines {
        let wanted = !window.truncated_by_bytes
            && window.total_lines + 1 >= input.offset
            && (window.lines.len() as u64) < input.limit;
        window.total_lines += 1;
        if !wanted {
            continue;
        }
        let raw_line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        let line = truncate_line(raw_line, max_line_length);
        let separator = usize::from(!window.lines.is_empty());
        let bytes = line.len() + separator;
        if output_bytes + bytes > READ_MAX_BYTES {
            window.truncated_by_bytes = true;
            continue;
        }
        output_bytes += bytes;
        let number = window.total_lines;
        window.lines.push(WindowLine { number, text: line });
    }
    Ok(window)
}

fn format_read_output(display_path: &str, input: &ReadInput, window: &ReadWindow) -> String {
    let end_line = window
        .lines
        .last()
        .map(|line| line.number)
        .unwrap_or_else(|| input.offset.saturating_sub(1));
    let truncated_by_bytes =
        (window.lines.len() as u64) < input.limit && end_line < window.total_lines;
    let footer = if truncated_by_bytes {
        format!(
            "(Output capped. Showing lines {}-{end_line}. Use offset={} to continue.)",
            input.offset,
            end_line + 1
        )
    } else if end_line < window.total_lines {
        format!(
            "(Showing lines {}-{end_line} of {}. Use offset={} to continue.)",
            input.offset,
            window.total_lines,
            end_line + 1
        )
    } else {
        format!("(End of file - total {} lines)", window.total_lines)
    };
    let body = if window.lines.is_empty() {
        footer
    } else {
        let lines = window
            .lines
            .iter()
            .map(|line| format!("{}: {}", line.number, line.text))
            .collect::<Vec<_>>()
            .join("\n");
        format!("{lines}\n\n{footer}")
    };
    format!("<path>{display_path}</path>\n<type>file</type>\n<content>\n{body}\n</content>")
}

/// `read` tool.
pub struct ReadTool {
    fs: Arc<crate::Fs>,
}

impl ReadTool {
    /// Build the tool.
    #[must_use]
    pub fn new(fs: Arc<crate::Fs>) -> Self {
        Self { fs }
    }
}

#[async_trait::async_trait]
impl Tool for ReadTool {
    fn name(&self) -> &str {
        "read"
    }

    fn description(&self) -> &str {
        "Read a UTF-8 text file and return line-numbered content."
    }

    fn parameters(&self) -> Value {
        object_schema(
            &[
                (
                    "file_path",
                    json!({"type": "string", "description": "Path to read, resolved by the filesystem backend."}),
                ),
                (
                    "offset",
                    json!({"type": "number", "description": "1-based first line to return. Defaults to 1."}),
                ),
                (
                    "limit",
                    json!({"type": "number", "description": format!("Maximum number of lines to return. Defaults to {READ_LIMIT}.")}),
                ),
            ],
            &["file_path"],
        )
    }

    fn output_schema(&self) -> Value {
        object_schema(
            &[
                (
                    "path",
                    json!({"type": "string", "description": "Canonical absolute path in the filesystem execution world."}),
                ),
                ("offset", json!({"type": "integer"})),
                (
                    "lines",
                    json!({
                        "type": "array",
                        "items": object_schema(
                            &[
                                ("number", json!({"type": "integer"})),
                                ("text", json!({"type": "string"})),
                            ],
                            &["number", "text"],
                        ),
                    }),
                ),
                ("totalLines", json!({"type": "integer"})),
            ],
            &["path", "offset", "lines", "totalLines"],
        )
    }

    async fn execute(
        &self,
        arguments: &Value,
        _context: &ToolContext,
    ) -> Result<ToolOutput, ToolError> {
        let input = parse_read_args(arguments)?;
        let target: FsTarget = self.fs.resolve_read_target(&input.file_path)?;
        let content = text::read_whole_text(&target, "read")?;
        let window = build_window(&input, &content, READ_MAX_LINE_LENGTH)?;
        if !window.truncated_by_bytes
            && input.offset > window.total_lines
            && !(window.total_lines == 0 && input.offset == 1)
        {
            return Err(ToolError::new(
                "FS_NOT_FOUND",
                format!(
                    "offset {} is out of range for \"{}\" ({} lines)",
                    input.offset,
                    target.display.display(),
                    window.total_lines
                ),
            ));
        }
        let display_path = target.canonical_string();
        let rendered = format_read_output(&display_path, &input, &window);
        let lines: Vec<Value> = window
            .lines
            .iter()
            .map(|line| json!({"number": line.number, "text": line.text}))
            .collect();
        Ok(ToolOutput::new(
            json!({
                "path": display_path,
                "offset": input.offset,
                "lines": lines,
                "totalLines": window.total_lines,
            }),
            text_output(rendered),
        ))
    }
}
