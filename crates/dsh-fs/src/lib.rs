//! Filesystem tools: read, write, edit, glob, and grep.

#![forbid(unsafe_code)]
#![allow(
    clippy::collapsible_if,
    clippy::items_after_test_module,
    clippy::if_same_then_else
)]

use dsh_tools::{Tool, ToolContext, ToolError, ToolOutput, object_schema};
use globset::{Glob, GlobSet, GlobSetBuilder};
use regex::Regex;
use serde_json::{Value, json};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use walkdir::WalkDir;

/// Filesystem roots and the mutation policy.
#[derive(Clone, Debug)]
pub struct Fs {
    working_dir: PathBuf,
    writable_roots: Vec<PathBuf>,
}

impl Fs {
    /// Build a filesystem rooted at `working_dir`.
    pub fn new(working_dir: impl AsRef<Path>) -> Result<Self, ToolError> {
        let working_dir = working_dir.as_ref().canonicalize().map_err(|error| {
            ToolError::new(
                "FS_NOT_FOUND",
                format!("cannot resolve working directory: {error}"),
            )
        })?;
        Ok(Self {
            writable_roots: vec![working_dir.clone()],
            working_dir,
        })
    }

    /// Add one additional writable root (`--add-dir`).
    pub fn with_writable_root(mut self, root: impl AsRef<Path>) -> Result<Self, ToolError> {
        let root = root.as_ref().canonicalize().map_err(|error| {
            ToolError::new(
                "FS_NOT_FOUND",
                format!("cannot resolve writable root: {error}"),
            )
        })?;
        self.writable_roots.push(root);
        Ok(self)
    }

    /// Working directory.
    #[must_use]
    pub fn working_dir(&self) -> &Path {
        &self.working_dir
    }

    fn candidate(&self, path: &str) -> PathBuf {
        let path = Path::new(path);
        if path.is_absolute() {
            normalize(path)
        } else {
            normalize(&self.working_dir.join(path))
        }
    }

    /// Resolve a read path inside the working directory.
    pub fn resolve_read(&self, path: &str) -> Result<PathBuf, ToolError> {
        let candidate = self.candidate(path);
        if !candidate.starts_with(&self.working_dir) {
            return Err(ToolError::new(
                "FS_PERMISSION_DENIED",
                format!("path {} is outside the workspace", candidate.display()),
            ));
        }
        let canonical = candidate.canonicalize().map_err(|error| {
            ToolError::new(
                "FS_NOT_FOUND",
                format!("cannot read {}: {error}", candidate.display()),
            )
        })?;
        if !canonical.starts_with(&self.working_dir) {
            return Err(ToolError::new(
                "FS_PERMISSION_DENIED",
                format!("path {} escapes the workspace", candidate.display()),
            ));
        }
        Ok(canonical)
    }

    /// Resolve a write path inside a writable root.
    pub fn resolve_write(&self, path: &str) -> Result<PathBuf, ToolError> {
        let candidate = self.candidate(path);
        if !self
            .writable_roots
            .iter()
            .any(|root| candidate.starts_with(root))
        {
            return Err(ToolError::new(
                "FS_PERMISSION_DENIED",
                format!("path {} is outside the writable roots", candidate.display()),
            ));
        }
        if candidate.file_name().is_none() {
            return Err(ToolError::new(
                "FS_INVALID_PATH",
                "write path must name a file",
            ));
        }
        Ok(candidate)
    }

    /// Display a path relative to the workspace when possible.
    #[must_use]
    pub fn display(&self, path: &Path) -> String {
        path.strip_prefix(&self.working_dir)
            .unwrap_or(path)
            .display()
            .to_string()
    }
}

fn normalize(path: &Path) -> PathBuf {
    let mut output = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                output.pop();
            }
            other => output.push(other.as_os_str()),
        }
    }
    output
}

fn read_text(path: &Path) -> Result<String, ToolError> {
    std::fs::read_to_string(path).map_err(|error| {
        ToolError::new(
            "FS_NOT_FOUND",
            format!("cannot read {}: {error}", path.display()),
        )
    })
}

fn invalid_arguments(message: impl Into<String>) -> ToolError {
    ToolError::new("INVALID_ARGUMENTS", message)
}

/// `read` tool.
pub struct ReadTool {
    fs: Arc<Fs>,
}

impl ReadTool {
    /// Build the tool.
    #[must_use]
    pub fn new(fs: Arc<Fs>) -> Self {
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
                    json!({"type": "string", "description": "Path to read."}),
                ),
                (
                    "offset",
                    json!({"type": "number", "description": "1-based first line. Defaults to 1."}),
                ),
                (
                    "limit",
                    json!({"type": "number", "description": "Maximum lines. Defaults to 2000."}),
                ),
            ],
            &["file_path"],
        )
    }

    fn output_schema(&self) -> Value {
        object_schema(
            &[
                ("path", json!({"type": "string"})),
                ("offset", json!({"type": "number"})),
                ("totalLines", json!({"type": "number"})),
                (
                    "lines",
                    json!({
                        "type": "array",
                        "items": object_schema(
                            &[("number", json!({"type": "number"})), ("text", json!({"type": "string"}))],
                            &["number", "text"],
                        ),
                    }),
                ),
            ],
            &["path", "offset", "totalLines", "lines"],
        )
    }

    async fn execute(
        &self,
        arguments: &Value,
        _context: &ToolContext,
    ) -> Result<ToolOutput, ToolError> {
        let file_path = arguments
            .get("file_path")
            .and_then(Value::as_str)
            .filter(|value| !value.trim().is_empty())
            .ok_or_else(|| invalid_arguments("file_path must be a non-empty string"))?;
        let offset = arguments
            .get("offset")
            .and_then(Value::as_u64)
            .unwrap_or(1)
            .max(1);
        let limit = arguments
            .get("limit")
            .and_then(Value::as_u64)
            .unwrap_or(2000)
            .max(1);
        let path = self.fs.resolve_read(file_path)?;
        let text = read_text(&path)?;
        let mut lines: Vec<&str> = text.split('\n').collect();
        if text.ends_with('\n') {
            lines.pop();
        }
        if text.is_empty() {
            lines.clear();
        }
        let total = lines.len() as u64;
        if offset > total && !(total == 0 && offset == 1) {
            return Err(ToolError::new(
                "FS_NOT_FOUND",
                format!(
                    "offset {offset} is out of range for \"{}\" ({total} lines)",
                    self.fs.display(&path)
                ),
            ));
        }
        let start = (offset as usize).saturating_sub(1);
        let end = start.saturating_add(limit as usize).min(lines.len());
        let window: Vec<Value> = lines[start..end]
            .iter()
            .enumerate()
            .map(|(index, line)| {
                let line = line.strip_suffix('\r').unwrap_or(line);
                let line = if line.chars().count() > 2000 {
                    let mut truncated: String = line.chars().take(2000).collect();
                    truncated.push_str("... (line truncated to 2000 chars)");
                    truncated
                } else {
                    line.to_owned()
                };
                json!({"number": offset + index as u64, "text": line})
            })
            .collect();
        let end_line = window
            .last()
            .and_then(|line| line.get("number"))
            .and_then(Value::as_u64)
            .unwrap_or(offset.saturating_sub(1));
        let footer = if end_line < total {
            format!(
                "(Showing lines {offset}-{end_line} of {total}. Use offset={} to continue.)",
                end_line + 1
            )
        } else {
            format!("(End of file - total {total} lines)")
        };
        let body = window
            .iter()
            .map(|line| {
                format!(
                    "{}: {}",
                    line["number"].as_u64().unwrap_or(0),
                    line["text"].as_str().unwrap_or("")
                )
            })
            .collect::<Vec<_>>()
            .join("\n");
        let display = self.fs.display(&path);
        let content = format!(
            "<path>{display}</path>\n<type>file</type>\n<content>\n{body}\n\n{footer}\n</content>"
        );
        Ok(ToolOutput::new(
            json!({"path": display, "offset": offset, "totalLines": total, "lines": window}),
            vec![json!({"type": "text", "text": content})],
        ))
    }
}

/// `write` tool.
pub struct WriteTool {
    fs: Arc<Fs>,
}

impl WriteTool {
    /// Build the tool.
    #[must_use]
    pub fn new(fs: Arc<Fs>) -> Self {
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
                    json!({"type": "string", "description": "Path to write."}),
                ),
                (
                    "content",
                    json!({"type": "string", "description": "Full UTF-8 text content."}),
                ),
            ],
            &["file_path", "content"],
        )
    }

    fn output_schema(&self) -> Value {
        object_schema(
            &[
                ("path", json!({"type": "string"})),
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
        let file_path = arguments
            .get("file_path")
            .and_then(Value::as_str)
            .filter(|value| !value.trim().is_empty())
            .ok_or_else(|| invalid_arguments("file_path must be a non-empty string"))?;
        let content = arguments
            .get("content")
            .and_then(Value::as_str)
            .ok_or_else(|| invalid_arguments("content must be a string"))?;
        let path = self.fs.resolve_write(file_path)?;
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|error| {
                ToolError::new(
                    "FS_WRITE_FAILED",
                    format!("cannot create {}: {error}", parent.display()),
                )
            })?;
        }
        let before = std::fs::read_to_string(&path).ok();
        std::fs::write(&path, content).map_err(|error| {
            ToolError::new(
                "FS_WRITE_FAILED",
                format!("cannot write {}: {error}", path.display()),
            )
        })?;
        let operation = if before.is_some() { "update" } else { "create" };
        let verb = if operation == "create" {
            "Created"
        } else {
            "Updated"
        };
        let display = self.fs.display(&path);
        let body = format!(
            "<path>{display}</path>\n<type>file</type>\n<content>\n{verb} file\n</content>"
        );
        Ok(ToolOutput::new(
            json!({"path": display, "operation": operation, "before": before, "after": content}),
            vec![json!({"type": "text", "text": body})],
        ))
    }
}

/// `edit` tool.
pub struct EditTool {
    fs: Arc<Fs>,
}

impl EditTool {
    /// Build the tool.
    #[must_use]
    pub fn new(fs: Arc<Fs>) -> Self {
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
                    json!({"type": "string", "description": "Path to edit."}),
                ),
                (
                    "old_string",
                    json!({"type": "string", "description": "Literal text to replace."}),
                ),
                (
                    "new_string",
                    json!({"type": "string", "description": "Literal replacement."}),
                ),
                (
                    "replace_all",
                    json!({"type": "boolean", "description": "Replace all matches."}),
                ),
            ],
            &["file_path", "old_string", "new_string"],
        )
    }

    fn output_schema(&self) -> Value {
        object_schema(
            &[
                ("path", json!({"type": "string"})),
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
        let file_path = arguments
            .get("file_path")
            .and_then(Value::as_str)
            .filter(|value| !value.trim().is_empty())
            .ok_or_else(|| invalid_arguments("file_path must be a non-empty string"))?;
        let old_string = arguments
            .get("old_string")
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty())
            .ok_or_else(|| invalid_arguments("old_string must be a non-empty string"))?;
        let new_string = arguments
            .get("new_string")
            .and_then(Value::as_str)
            .ok_or_else(|| invalid_arguments("new_string must be a string"))?;
        if old_string == new_string {
            return Err(invalid_arguments("old_string and new_string must differ"));
        }
        let replace_all = arguments
            .get("replace_all")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let path = self.fs.resolve_write(file_path)?;
        let before = read_text(&path)?;
        let count = before.matches(old_string).count();
        if count == 0 {
            return Err(ToolError::new(
                "INVALID_EDIT",
                format!("old_string was not found in \"{}\"", self.fs.display(&path)),
            ));
        }
        if !replace_all && count != 1 {
            return Err(ToolError::new(
                "INVALID_EDIT",
                format!(
                    "old_string appears {count} times in \"{}\"; pass replace_all or provide a unique match",
                    self.fs.display(&path)
                ),
            ));
        }
        let after = if replace_all {
            before.replace(old_string, new_string)
        } else {
            before.replacen(old_string, new_string, 1)
        };
        std::fs::write(&path, &after).map_err(|error| {
            ToolError::new(
                "FS_WRITE_FAILED",
                format!("cannot write {}: {error}", path.display()),
            )
        })?;
        let display = self.fs.display(&path);
        let message = if replace_all {
            format!(
                "The file {display} has been updated. All occurrences were successfully replaced."
            )
        } else {
            format!("The file {display} has been updated successfully.")
        };
        Ok(ToolOutput::new(
            json!({"path": display, "before": before, "after": after}),
            vec![json!({"type": "text", "text": message})],
        ))
    }
}

/// `glob` tool.
pub struct GlobTool {
    fs: Arc<Fs>,
}

impl GlobTool {
    /// Build the tool.
    #[must_use]
    pub fn new(fs: Arc<Fs>) -> Self {
        Self { fs }
    }
}

#[async_trait::async_trait]
impl Tool for GlobTool {
    fn name(&self) -> &str {
        "glob"
    }

    fn description(&self) -> &str {
        "Find files whose paths match a glob pattern."
    }

    fn parameters(&self) -> Value {
        object_schema(
            &[
                (
                    "pattern",
                    json!({"type": "string", "description": "Glob pattern."}),
                ),
                (
                    "path",
                    json!({"type": "string", "description": "Directory to search."}),
                ),
            ],
            &["pattern"],
        )
    }

    fn output_schema(&self) -> Value {
        object_schema(
            &[
                (
                    "files",
                    json!({"type": "array", "items": {"type": "string"}}),
                ),
                ("truncated", json!({"type": "boolean"})),
            ],
            &["files", "truncated"],
        )
    }

    async fn execute(
        &self,
        arguments: &Value,
        _context: &ToolContext,
    ) -> Result<ToolOutput, ToolError> {
        let pattern = arguments
            .get("pattern")
            .and_then(Value::as_str)
            .filter(|value| !value.trim().is_empty())
            .ok_or_else(|| invalid_arguments("pattern must be a non-empty string"))?;
        let root = match arguments.get("path").and_then(Value::as_str) {
            Some(path) if !path.trim().is_empty() => self.fs.resolve_read(path)?,
            _ => self.fs.working_dir().to_path_buf(),
        };
        let basename_only = !pattern.contains('/');
        let mut builder = GlobSetBuilder::new();
        builder.add(
            Glob::new(pattern)
                .map_err(|error| invalid_arguments(format!("invalid glob: {error}")))?,
        );
        let set: GlobSet = builder
            .build()
            .map_err(|error| invalid_arguments(format!("invalid glob: {error}")))?;
        let mut files = Vec::new();
        for entry in WalkDir::new(&root)
            .follow_links(false)
            .into_iter()
            .filter_map(Result::ok)
        {
            if !entry.file_type().is_file() {
                continue;
            }
            let relative = entry.path().strip_prefix(&root).unwrap_or(entry.path());
            let candidate = if basename_only {
                entry.file_name().to_string_lossy()
            } else {
                relative.to_string_lossy()
            };
            if set.is_match(candidate.as_ref()) {
                files.push(self.fs.display(entry.path()));
            }
        }
        files.sort();
        let truncated = files.len() > 100;
        files.truncate(100);
        let content = if files.is_empty() {
            "No files found".to_owned()
        } else {
            files.join("\n")
        };
        Ok(ToolOutput::new(
            json!({"files": files, "truncated": truncated}),
            vec![json!({"type": "text", "text": content})],
        ))
    }
}

/// `grep` tool.
pub struct GrepTool {
    fs: Arc<Fs>,
}

impl GrepTool {
    /// Build the tool.
    #[must_use]
    pub fn new(fs: Arc<Fs>) -> Self {
        Self { fs }
    }
}

#[async_trait::async_trait]
impl Tool for GrepTool {
    fn name(&self) -> &str {
        "grep"
    }

    fn description(&self) -> &str {
        "Search file contents with a regular expression."
    }

    fn parameters(&self) -> Value {
        object_schema(
            &[
                (
                    "pattern",
                    json!({"type": "string", "description": "Regular expression."}),
                ),
                (
                    "path",
                    json!({"type": "string", "description": "File or directory to search."}),
                ),
                (
                    "include",
                    json!({"type": "string", "description": "One glob filter."}),
                ),
            ],
            &["pattern"],
        )
    }

    fn output_schema(&self) -> Value {
        object_schema(
            &[
                ("matches", json!({"type": "number"})),
                ("truncated", json!({"type": "boolean"})),
            ],
            &["matches", "truncated"],
        )
    }

    async fn execute(
        &self,
        arguments: &Value,
        _context: &ToolContext,
    ) -> Result<ToolOutput, ToolError> {
        let pattern = arguments
            .get("pattern")
            .and_then(Value::as_str)
            .filter(|value| !value.trim().is_empty())
            .ok_or_else(|| invalid_arguments("pattern must be a non-empty string"))?;
        let regex = Regex::new(pattern)
            .map_err(|error| invalid_arguments(format!("invalid regex: {error}")))?;
        let root = match arguments.get("path").and_then(Value::as_str) {
            Some(path) if !path.trim().is_empty() => self.fs.resolve_read(path)?,
            _ => self.fs.working_dir().to_path_buf(),
        };
        let include = arguments
            .get("include")
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty())
            .map(|pattern| {
                Glob::new(pattern)
                    .map(|glob| glob.compile_matcher())
                    .map_err(|error| invalid_arguments(format!("invalid include glob: {error}")))
            })
            .transpose()?;
        let mut groups: Vec<(String, Vec<String>)> = Vec::new();
        let mut seen = 0u64;
        let files: Vec<PathBuf> = if root.is_file() {
            vec![root.clone()]
        } else {
            WalkDir::new(&root)
                .follow_links(false)
                .into_iter()
                .filter_map(Result::ok)
                .filter(|entry| entry.file_type().is_file())
                .map(|entry| entry.into_path())
                .collect()
        };
        'files: for path in files {
            if let Some(include) = &include {
                if !include.is_match(path.file_name().unwrap_or_default()) {
                    continue;
                }
            }
            let Ok(text) = std::fs::read_to_string(&path) else {
                continue;
            };
            let mut matches = Vec::new();
            for (index, line) in text.split('\n').enumerate() {
                let line = line.strip_suffix('\r').unwrap_or(line);
                if regex.is_match(line) {
                    seen += 1;
                    if matches.len() < 250 {
                        matches.push(format!("Line {}: {}", index + 1, line));
                    }
                    if seen >= 250 {
                        groups.push((self.fs.display(&path), matches));
                        break 'files;
                    }
                }
            }
            if !matches.is_empty() {
                groups.push((self.fs.display(&path), matches));
            }
        }
        let truncated = seen > 250;
        let content = if seen == 0 {
            "No matches found".to_owned()
        } else {
            let mut body = if truncated {
                format!("Found 250 of {seen} matches")
            } else {
                format!("Found {seen} matches")
            };
            for (path, matches) in &groups {
                body.push_str(&format!("\n\n{path}\n{}", matches.join("\n")));
            }
            body
        };
        Ok(ToolOutput::new(
            json!({"matches": seen, "truncated": truncated}),
            vec![json!({"type": "text", "text": content})],
        ))
    }
}

/// Register the standard filesystem tools.
pub fn register_tools(registry: &mut dsh_tools::ToolRegistry, fs: Arc<Fs>) -> Result<(), String> {
    registry.register(Arc::new(ReadTool::new(fs.clone())))?;
    registry.register(Arc::new(WriteTool::new(fs.clone())))?;
    registry.register(Arc::new(EditTool::new(fs.clone())))?;
    registry.register(Arc::new(PatchTool::new(fs.clone())))?;
    registry.register(Arc::new(GlobTool::new(fs.clone())))?;
    registry.register(Arc::new(GrepTool::new(fs)))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn temp_fs() -> (tempfile::TempDir, Arc<Fs>) {
        let dir = tempfile::tempdir().expect("tempdir");
        let fs = Arc::new(Fs::new(dir.path()).expect("fs"));
        (dir, fs)
    }

    fn context() -> ToolContext {
        ToolContext::new("call", "/tmp")
    }

    #[tokio::test]
    async fn read_write_edit_round_trip() {
        let (_dir, fs) = temp_fs();
        let write = WriteTool::new(fs.clone());
        write
            .execute(
                &json!({"file_path": "a.txt", "content": "one\ntwo\n"}),
                &context(),
            )
            .await
            .expect("write");
        let read = ReadTool::new(fs.clone());
        let output = read
            .execute(&json!({"file_path": "a.txt"}), &context())
            .await
            .expect("read");
        assert_eq!(output.value["totalLines"], 2);
        let edit = EditTool::new(fs.clone());
        edit.execute(
            &json!({"file_path": "a.txt", "old_string": "two", "new_string": "three"}),
            &context(),
        )
        .await
        .expect("edit");
        let text = fs::read_to_string(fs.working_dir().join("a.txt")).expect("text");
        assert_eq!(text, "one\nthree\n");
    }

    #[tokio::test]
    async fn write_cannot_escape_workspace() {
        let (_dir, fs) = temp_fs();
        let write = WriteTool::new(fs);
        let error = write
            .execute(
                &json!({"file_path": "../escape.txt", "content": "x"}),
                &context(),
            )
            .await
            .expect_err("denied");
        assert_eq!(error.code, "FS_PERMISSION_DENIED");
    }

    #[tokio::test]
    async fn apply_patch_add_update_delete_and_move() {
        let (_dir, fs) = temp_fs();
        let patch = PatchTool::new(fs.clone());
        patch
            .execute(
                &json!({"input": "*** Begin Patch\n*** Add File: a.txt\n+one\n+two\n*** End Patch\n"}),
                &context(),
            )
            .await
            .expect("add");
        assert_eq!(
            fs::read_to_string(fs.working_dir().join("a.txt")).unwrap(),
            "one\ntwo\n"
        );
        patch
            .execute(
                &json!({"input": "*** Begin Patch\n*** Update File: a.txt\n@@\n one\n-two\n+three\n*** End Patch\n"}),
                &context(),
            )
            .await
            .expect("update");
        assert_eq!(
            fs::read_to_string(fs.working_dir().join("a.txt")).unwrap(),
            "one\nthree\n"
        );
        patch
            .execute(
                &json!({"input": "*** Begin Patch\n*** Update File: a.txt\n*** Move to: b.txt\n*** End Patch\n"}),
                &context(),
            )
            .await
            .expect("move");
        assert!(!fs.working_dir().join("a.txt").exists());
        assert!(fs.working_dir().join("b.txt").exists());
        patch
            .execute(
                &json!({"input": "*** Begin Patch\n*** Delete File: b.txt\n*** End Patch\n"}),
                &context(),
            )
            .await
            .expect("delete");
        assert!(!fs.working_dir().join("b.txt").exists());
    }

    #[tokio::test]
    async fn glob_and_grep_find_files() {
        let (_dir, fs) = temp_fs();
        fs::create_dir_all(fs.working_dir().join("src")).expect("mkdir");
        fs::write(fs.working_dir().join("src/a.ts"), "let answer = 42;\n").expect("write");
        fs::write(fs.working_dir().join("src/b.js"), "let other = 1;\n").expect("write");
        let glob = GlobTool::new(fs.clone());
        let output = glob
            .execute(&json!({"pattern": "**/*.ts"}), &context())
            .await
            .expect("glob");
        assert_eq!(output.value["files"][0], "src/a.ts");
        let grep = GrepTool::new(fs);
        let output = grep
            .execute(&json!({"pattern": "answer", "include": "*.ts"}), &context())
            .await
            .expect("grep");
        assert_eq!(output.value["matches"], 1);
        assert!(
            output.content[0]["text"]
                .as_str()
                .unwrap()
                .contains("Line 1")
        );
    }
}

/// `apply_patch` tool.
pub struct PatchTool {
    fs: Arc<Fs>,
}

impl PatchTool {
    /// Build the tool.
    #[must_use]
    pub fn new(fs: Arc<Fs>) -> Self {
        Self { fs }
    }
}

#[async_trait::async_trait]
impl Tool for PatchTool {
    fn name(&self) -> &str {
        "apply_patch"
    }

    fn description(&self) -> &str {
        "Create, update, delete, or move UTF-8 text files with one patch."
    }

    fn parameters(&self) -> Value {
        object_schema(
            &[(
                "input",
                json!({"type": "string", "description": "Patch text from *** Begin Patch to *** End Patch."}),
            )],
            &["input"],
        )
    }

    fn output_schema(&self) -> Value {
        object_schema(
            &[
                (
                    "files",
                    json!({"type": "array", "items": {"type": "string"}}),
                ),
                ("summary", json!({"type": "string"})),
            ],
            &["files", "summary"],
        )
    }

    async fn execute(
        &self,
        arguments: &Value,
        _context: &ToolContext,
    ) -> Result<ToolOutput, ToolError> {
        let input = arguments
            .get("input")
            .and_then(Value::as_str)
            .ok_or_else(|| invalid_arguments("input must be a string"))?;
        let changes = parse_patch(input)?;
        let mut pending: Vec<PendingChange> = Vec::new();
        let mut summary = Vec::new();
        let mut files = Vec::new();
        for change in changes {
            match change {
                PatchChange::Add { path, content } => {
                    let target = self.fs.resolve_write(&path)?;
                    pending.push(PendingChange::Write {
                        path: target.clone(),
                        content,
                    });
                    summary.push(format!("Added {}", self.fs.display(&target)));
                    files.push(self.fs.display(&target));
                }
                PatchChange::Update {
                    path,
                    hunks,
                    move_to,
                } => {
                    let target = self.fs.resolve_write(&path)?;
                    let before = read_text(&target)?;
                    let after = apply_hunks(&before, &hunks)?;
                    pending.push(PendingChange::Write {
                        path: target.clone(),
                        content: after,
                    });
                    if let Some(move_to) = move_to {
                        let moved = self.fs.resolve_write(&move_to)?;
                        summary.push(format!(
                            "Moved {} -> {}",
                            self.fs.display(&target),
                            self.fs.display(&moved)
                        ));
                        files.push(self.fs.display(&moved));
                        pending.push(PendingChange::Move {
                            from: target,
                            to: moved,
                        });
                    } else {
                        summary.push(format!("Updated {}", self.fs.display(&target)));
                        files.push(self.fs.display(&target));
                    }
                }
                PatchChange::Delete { path } => {
                    let target = self.fs.resolve_write(&path)?;
                    pending.push(PendingChange::Delete {
                        path: target.clone(),
                    });
                    summary.push(format!("Deleted {}", self.fs.display(&target)));
                    files.push(self.fs.display(&target));
                }
            }
        }
        for change in &pending {
            match change {
                PendingChange::Write { path, content } => {
                    if let Some(parent) = path.parent() {
                        std::fs::create_dir_all(parent).map_err(|error| {
                            ToolError::new(
                                "FS_WRITE_FAILED",
                                format!("cannot create {}: {error}", parent.display()),
                            )
                        })?;
                    }
                    std::fs::write(path, content).map_err(|error| {
                        ToolError::new(
                            "FS_WRITE_FAILED",
                            format!("cannot write {}: {error}", path.display()),
                        )
                    })?;
                }
                PendingChange::Delete { path } => {
                    std::fs::remove_file(path).map_err(|error| {
                        ToolError::new(
                            "FS_WRITE_FAILED",
                            format!("cannot delete {}: {error}", path.display()),
                        )
                    })?;
                }
                PendingChange::Move { from, to } => {
                    std::fs::rename(from, to)
                        .or_else(|_| {
                            let text = read_text(from)
                                .map_err(|error| std::io::Error::other(error.message))?;
                            std::fs::write(to, text)?;
                            std::fs::remove_file(from)
                        })
                        .map_err(|error| {
                            ToolError::new(
                                "FS_WRITE_FAILED",
                                format!("cannot move {}: {error}", from.display()),
                            )
                        })?;
                }
            }
        }
        let text = summary.join("\n");
        Ok(ToolOutput::new(
            json!({"files": files, "summary": text}),
            vec![json!({"type": "text", "text": text})],
        ))
    }
}

enum PendingChange {
    Write { path: PathBuf, content: String },
    Delete { path: PathBuf },
    Move { from: PathBuf, to: PathBuf },
}

enum PatchChange {
    Add {
        path: String,
        content: String,
    },
    Update {
        path: String,
        hunks: Vec<Hunk>,
        move_to: Option<String>,
    },
    Delete {
        path: String,
    },
}

struct Hunk {
    old: Vec<String>,
    new: Vec<String>,
    end_of_file: bool,
}

fn parse_patch(input: &str) -> Result<Vec<PatchChange>, ToolError> {
    let lines: Vec<&str> = input.lines().collect();
    if lines.first().is_none_or(|line| *line != "*** Begin Patch") {
        return Err(ToolError::new(
            "INVALID_PATCH",
            "patch must start with *** Begin Patch",
        ));
    }
    if lines.last().is_none_or(|line| *line != "*** End Patch") {
        return Err(ToolError::new(
            "INVALID_PATCH",
            "patch must end with *** End Patch",
        ));
    }
    let mut changes = Vec::new();
    let mut index = 1;
    while index < lines.len() - 1 {
        let line = lines[index];
        if let Some(path) = line.strip_prefix("*** Add File: ") {
            index += 1;
            let mut content = Vec::new();
            while index < lines.len() - 1 && !lines[index].starts_with("*** ") {
                let body = lines[index].strip_prefix('+').ok_or_else(|| {
                    ToolError::new("INVALID_PATCH", "add-file lines must start with +")
                })?;
                content.push(body.to_owned());
                index += 1;
            }
            changes.push(PatchChange::Add {
                path: path.to_owned(),
                content: content.join("\n") + if content.is_empty() { "" } else { "\n" },
            });
            continue;
        }
        if let Some(path) = line.strip_prefix("*** Update File: ") {
            index += 1;
            let mut move_to = None;
            if let Some(next) = lines
                .get(index)
                .and_then(|line| line.strip_prefix("*** Move to: "))
            {
                move_to = Some(next.to_owned());
                index += 1;
            }
            let mut hunks = Vec::new();
            while index < lines.len() - 1 && !lines[index].starts_with("*** ") {
                if lines[index].starts_with("@@") {
                    index += 1;
                    let mut old = Vec::new();
                    let mut new = Vec::new();
                    let mut end_of_file = false;
                    while index < lines.len() - 1
                        && !lines[index].starts_with("@@")
                        && !lines[index].starts_with("*** ")
                    {
                        let line = lines[index];
                        if line == "*** End of File" {
                            end_of_file = true;
                            index += 1;
                            continue;
                        }
                        if let Some(rest) = line.strip_prefix('+') {
                            new.push(rest.to_owned());
                        } else if let Some(rest) = line.strip_prefix('-') {
                            old.push(rest.to_owned());
                        } else if let Some(rest) = line.strip_prefix(' ') {
                            old.push(rest.to_owned());
                            new.push(rest.to_owned());
                        } else if line.is_empty() {
                            old.push(String::new());
                            new.push(String::new());
                        } else {
                            return Err(ToolError::new(
                                "INVALID_PATCH",
                                format!("invalid patch line {line:?}"),
                            ));
                        }
                        index += 1;
                    }
                    hunks.push(Hunk {
                        old,
                        new,
                        end_of_file,
                    });
                    continue;
                }
                return Err(ToolError::new(
                    "INVALID_PATCH",
                    format!("unexpected patch line {line:?}"),
                ));
            }
            changes.push(PatchChange::Update {
                path: path.to_owned(),
                hunks,
                move_to,
            });
            continue;
        }
        if let Some(path) = line.strip_prefix("*** Delete File: ") {
            changes.push(PatchChange::Delete {
                path: path.to_owned(),
            });
            index += 1;
            continue;
        }
        return Err(ToolError::new(
            "INVALID_PATCH",
            format!("unexpected patch directive {line:?}"),
        ));
    }
    if changes.is_empty() {
        return Err(ToolError::new("INVALID_PATCH", "patch contains no changes"));
    }
    Ok(changes)
}

fn apply_hunks(before: &str, hunks: &[Hunk]) -> Result<String, ToolError> {
    let mut lines: Vec<String> = before.split('\n').map(str::to_owned).collect();
    if before.ends_with('\n') {
        lines.pop();
    }
    let mut search_from = 0;
    for hunk in hunks {
        if hunk.old.is_empty() {
            lines.extend(hunk.new.clone());
            continue;
        }
        let search_start = if hunk.end_of_file {
            lines.len().saturating_sub(hunk.old.len())
        } else {
            search_from
        };
        let mut found = None;
        for start in search_start..=lines.len().saturating_sub(hunk.old.len()) {
            if lines[start..start + hunk.old.len()] == hunk.old[..] {
                found = Some(start);
                break;
            }
        }
        let Some(start) = found else {
            return Err(ToolError::new(
                "INVALID_PATCH",
                format!(
                    "patch context not found: {:?}",
                    hunk.old.first().unwrap_or(&String::new())
                ),
            ));
        };
        lines.splice(start..start + hunk.old.len(), hunk.new.iter().cloned());
        search_from = start;
    }
    let mut output = lines.join("\n");
    if !output.is_empty() {
        output.push('\n');
    }
    Ok(output)
}
