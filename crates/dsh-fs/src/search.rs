//! Model-facing `glob` and `grep` searches.
//!
//! The oracle spawns ripgrep; this port walks the workspace natively while
//! keeping the same schemas, argument validation, retention caps, display
//! paths, and model-facing result text.

use crate::{FsTarget, invalid_arguments, text_output};
use dsh_tools::{Tool, ToolContext, ToolError, ToolOutput, object_schema};
use globset::{GlobBuilder, GlobMatcher};
use regex::Regex;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;
use walkdir::WalkDir;

/// Default cap on paths retained inline by one `glob` call.
pub const GLOB_MAX_RESULTS: usize = 100;

/// Default cap on matches retained inline by one `grep` call.
pub const GREP_MAX_MATCHES: usize = 250;

/// Default cap in bytes on one matched-line preview.
pub const GREP_MAX_LINE_BYTES: usize = 2000;

/// Directory names never descended into for a discovery listing.
const VCS_EXCLUDES: [&str; 6] = [".git", ".svn", ".hg", ".bzr", ".jj", ".sl"];

fn is_vcs_name(name: &str) -> bool {
    VCS_EXCLUDES.contains(&name)
}

fn has_vcs_component(path: &Path) -> bool {
    path.components()
        .any(|component| component.as_os_str().to_str().is_some_and(is_vcs_name))
}

fn compile_glob(pattern: &str) -> Result<GlobMatcher, String> {
    GlobBuilder::new(pattern)
        .literal_separator(true)
        .build()
        .map(|glob| glob.compile_matcher())
        .map_err(|error| error.to_string())
}

fn glob_path(path: &str) -> String {
    if cfg!(windows) {
        path.replace('\\', "/")
    } else {
        path.to_owned()
    }
}

/// Match one file against a glob: patterns without a separator match the
/// basename at any depth, patterns with one match the workdir-relative path.
fn glob_matches(
    matcher: &GlobMatcher,
    pattern: &str,
    workdir_relative: &str,
    file_name: &str,
) -> bool {
    if pattern.contains('/') {
        matcher.is_match(workdir_relative)
    } else {
        matcher.is_match(file_name)
    }
}

fn relative_display(path: &Path, workdir: &Path) -> String {
    let relative = path.strip_prefix(workdir).unwrap_or(path);
    if relative.as_os_str().is_empty() {
        ".".to_owned()
    } else {
        relative.display().to_string()
    }
}

/// Display one search result the way ripgrep prints it: an explicit relative
/// root keeps its spelling as a prefix; an absolute root is workdir-relative.
fn entry_display(raw: Option<&str>, root: &Path, entry: &Path, workdir: &Path) -> String {
    match raw {
        None => relative_display(entry, workdir),
        Some(raw) if Path::new(raw).is_absolute() => relative_display(entry, workdir),
        Some(raw) => {
            if entry == root {
                return raw.to_owned();
            }
            let relative = entry.strip_prefix(root).unwrap_or(entry);
            let mut display = PathBuf::from(raw);
            for component in relative.components() {
                display.push(component.as_os_str());
            }
            display.display().to_string()
        }
    }
}

/// Root display spelling: a relative path argument keeps its spelling, an
/// absolute one becomes workdir-relative when possible.
fn root_display(raw: Option<&str>, target: &Path, workdir: &Path) -> String {
    match raw {
        None => ".".to_owned(),
        Some(raw) if Path::new(raw).is_absolute() => relative_display(target, workdir),
        Some(raw) => raw.to_owned(),
    }
}

fn match_noun(count: usize) -> &'static str {
    if count == 1 { "match" } else { "matches" }
}

fn preview_line(line: &str, max_bytes: usize) -> String {
    if line.len() <= max_bytes {
        return line.to_owned();
    }
    let mut end = max_bytes;
    while end > 0 && !line.is_char_boundary(end) {
        end -= 1;
    }
    format!("{} (line truncated)", &line[..end])
}

fn format_grep_matches(matches: &[(String, u64, String)]) -> String {
    let mut sections: Vec<String> = Vec::new();
    let mut order: Vec<&str> = Vec::new();
    for (path, _, _) in matches {
        if !order.contains(&path.as_str()) {
            order.push(path);
        }
    }
    for path in order {
        let lines: Vec<String> = matches
            .iter()
            .filter(|(candidate, _, _)| candidate == path)
            .map(|(_, number, line)| format!("Line {number}: {line}"))
            .collect();
        sections.push(format!("{path}\n{}", lines.join("\n")));
    }
    sections.join("\n\n")
}

fn format_grep_output(
    matches: &[(String, u64, String)],
    seen: usize,
    max_matches: usize,
    max_line_bytes: usize,
) -> String {
    if seen == 0 {
        return "No matches found".to_owned();
    }
    let kept: Vec<(String, u64, String)> = matches
        .iter()
        .take(max_matches)
        .map(|(path, number, line)| (path.clone(), *number, preview_line(line, max_line_bytes)))
        .collect();
    let truncated = seen > kept.len();
    let header = if truncated {
        format!("Found {} of {seen} matches", kept.len())
    } else {
        format!("Found {seen} {}", match_noun(seen))
    };
    let body = format_grep_matches(&kept);
    if truncated {
        format!(
            "{header}\n\n{body}\n\n(The complete result could not be saved; narrow pattern, path, or include to see more.)"
        )
    } else {
        format!("{header}\n\n{body}")
    }
}

// --- glob sampling -------------------------------------------------------

fn strip_leading_separators(path: &str) -> &str {
    let separator = std::path::MAIN_SEPARATOR;
    path.trim_start_matches(separator)
}

fn relative_to_search_root(path: &str, root: &str) -> String {
    let separator = std::path::MAIN_SEPARATOR;
    if root == "." {
        let prefix = format!(".{separator}");
        return path.strip_prefix(&prefix).unwrap_or(path).to_owned();
    }
    let trimmed_root = root.trim_end_matches(separator);
    if trimmed_root.is_empty() {
        return strip_leading_separators(path).to_owned();
    }
    if path == trimmed_root {
        return String::new();
    }
    let prefix = format!("{trimmed_root}{separator}");
    if let Some(rest) = path.strip_prefix(&prefix) {
        return rest.to_owned();
    }
    path.to_owned()
}

fn top_level_segment(path: &str) -> String {
    let separator = std::path::MAIN_SEPARATOR;
    let trimmed = strip_leading_separators(path);
    match trimmed.find(separator) {
        Some(index) => trimmed[..index].to_owned(),
        None => trimmed.to_owned(),
    }
}

struct GlobSample {
    items: Vec<String>,
    shown: usize,
    total: usize,
}

fn sample_across_top_level(paths: &[String], max_items: usize, root: &str) -> GlobSample {
    let mut groups: Vec<(String, Vec<String>)> = Vec::new();
    for path in paths {
        let key = top_level_segment(&relative_to_search_root(path, root));
        match groups.iter_mut().find(|(existing, _)| *existing == key) {
            Some((_, items)) => items.push(path.clone()),
            None => groups.push((key, vec![path.clone()])),
        }
    }
    let mut taken: Vec<(String, Vec<String>)> = Vec::new();
    let mut count = 0usize;
    let mut indices = vec![0usize; groups.len()];
    loop {
        if count >= max_items {
            break;
        }
        let mut progressed = false;
        for (group_index, (key, items)) in groups.iter().enumerate() {
            if count >= max_items {
                break;
            }
            let index = indices[group_index];
            let Some(current) = items.get(index) else {
                continue;
            };
            progressed = true;
            count += 1;
            match taken.iter_mut().find(|(existing, _)| existing == key) {
                Some((_, bucket)) => bucket.push(current.clone()),
                None => taken.push((key.clone(), vec![current.clone()])),
            }
            indices[group_index] = index + 1;
        }
        if !progressed {
            break;
        }
    }
    GlobSample {
        items: taken.into_iter().flat_map(|(_, items)| items).collect(),
        shown: indices.iter().filter(|index| **index > 0).count(),
        total: groups.len(),
    }
}

fn format_glob_page(items: &[String], seen: usize, basis: &str) -> String {
    let body = items.join("\n");
    format!(
        "{body}\n\n(Showing {} of {seen} paths{basis} The complete result could not be saved; narrow pattern or path to see more.)",
        items.len()
    )
}

fn render_glob_paths(paths: &[String], root: &str, max_results: usize) -> String {
    if paths.is_empty() {
        return "No files found".to_owned();
    }
    if paths.len() <= max_results {
        return paths.join("\n");
    }
    let sample = sample_across_top_level(paths, max_results, root);
    let basis = if sample.total == paths.len() {
        ".".to_owned()
    } else {
        let narrowing = if sample.shown < sample.total {
            " Narrow path to inspect a specific subtree."
        } else {
            ""
        };
        format!(
            ", sampled across {} of the {} top-level entries this pattern matched instead of taken in modification-time order.{narrowing}",
            sample.shown, sample.total
        )
    };
    format_glob_page(&sample.items, paths.len(), &basis)
}

// --- error mapping -------------------------------------------------------

fn invalid_pattern(tool: &str, detail: &str) -> ToolError {
    ToolError::new(
        "SEARCH_INVALID_PATTERN",
        format!("{tool} pattern rejected by ripgrep: {detail}"),
    )
}

fn search_failed(tool: &str, detail: impl std::fmt::Display) -> ToolError {
    ToolError::new("SEARCH_FAILED", format!("{tool} search failed: {detail}"))
}

fn resolve_search_root(
    fs: &crate::Fs,
    path: Option<&str>,
    tool: &str,
) -> Result<FsTarget, ToolError> {
    match path {
        Some(path) => {
            let target = fs
                .resolve_read_target(path)
                .map_err(|error| search_failed(tool, error.message))?;
            std::fs::metadata(&target.canonical).map_err(|error| {
                search_failed(
                    tool,
                    format!("cannot search \"{}\": {}", target.display.display(), error),
                )
            })?;
            Ok(target)
        }
        None => Ok(FsTarget {
            display: fs.working_dir().to_path_buf(),
            canonical: fs.working_dir().to_path_buf(),
        }),
    }
}

fn mtime(path: &Path) -> SystemTime {
    std::fs::metadata(path)
        .and_then(|metadata| metadata.modified())
        .unwrap_or(SystemTime::UNIX_EPOCH)
}

// --- glob tool -----------------------------------------------------------

/// `glob` tool.
pub struct GlobTool {
    fs: Arc<crate::Fs>,
}

impl GlobTool {
    /// Build the tool.
    #[must_use]
    pub fn new(fs: Arc<crate::Fs>) -> Self {
        Self { fs }
    }
}

#[async_trait::async_trait]
impl Tool for GlobTool {
    fn name(&self) -> &str {
        "glob"
    }

    fn description(&self) -> &str {
        "Find files, not directories, whose paths match a glob pattern, including hidden and ignored files. Returns up to 100 paths in modification-time order; a larger result is sampled across top-level entries and reports where the complete list was saved."
    }

    fn parameters(&self) -> Value {
        object_schema(
            &[
                (
                    "pattern",
                    json!({
                        "type": "string",
                        "description": "Glob pattern to match file paths against (e.g. \"**/*.ts\", \"src/**/*.test.js\"). A pattern with no \"/\" matches the basename at any depth, so \"*\" and \"*.ts\" both search the whole tree; include a separator to anchor the depth.",
                    }),
                ),
                (
                    "path",
                    json!({"type": "string", "description": "Directory to search in. Defaults to the session workspace; a relative path resolves against it."}),
                ),
            ],
            &["pattern"],
        )
    }

    fn output_schema(&self) -> Value {
        object_schema(
            &[
                ("root", json!({"type": "string"})),
                (
                    "paths",
                    json!({"type": "array", "items": {"type": "string"}}),
                ),
            ],
            &["root", "paths"],
        )
    }

    async fn execute(
        &self,
        arguments: &Value,
        context: &ToolContext,
    ) -> Result<ToolOutput, ToolError> {
        let pattern = arguments
            .get("pattern")
            .and_then(Value::as_str)
            .filter(|value| !value.trim().is_empty())
            .ok_or_else(|| invalid_arguments("pattern must be a non-empty string"))?
            .to_owned();
        let path = match arguments.get("path").and_then(Value::as_str) {
            Some(value) if value.trim().is_empty() => {
                return Err(invalid_arguments(
                    "path must be a non-empty string when given",
                ));
            }
            Some(value) => Some(value.to_owned()),
            None => None,
        };
        if context.signal.is_cancelled() {
            return Err(ToolError::new(
                "SEARCH_ABORTED",
                "glob was aborted before completion (tool timeout or caller cancellation)",
            ));
        }
        let (negated, positive) = match pattern.strip_prefix('!') {
            Some(rest) => (true, rest),
            None => (false, pattern.as_str()),
        };
        let matcher = compile_glob(positive).map_err(|error| invalid_pattern("glob", &error))?;
        let search_root = resolve_search_root(&self.fs, path.as_deref(), "glob")?;
        let workdir = self.fs.working_dir();
        let mut found: Vec<(SystemTime, String)> = Vec::new();
        let walker = WalkDir::new(&search_root.canonical)
            .follow_links(false)
            .into_iter()
            .filter_entry(|entry| {
                !(entry.file_type().is_dir() && entry.file_name().to_str().is_some_and(is_vcs_name))
            });
        for entry in walker.filter_map(Result::ok) {
            if context.signal.is_cancelled() {
                return Err(ToolError::new(
                    "SEARCH_ABORTED",
                    "glob was aborted before completion (tool timeout or caller cancellation)",
                ));
            }
            if !entry.file_type().is_file() {
                continue;
            }
            if has_vcs_component(entry.path()) {
                continue;
            }
            let workdir_relative = relative_display(entry.path(), workdir);
            let file_name = entry.file_name().to_string_lossy();
            let matched = glob_matches(
                &matcher,
                positive,
                &glob_path(&workdir_relative),
                &file_name,
            );
            if matched != negated {
                found.push((
                    mtime(entry.path()),
                    entry_display(
                        path.as_deref(),
                        &search_root.canonical,
                        entry.path(),
                        workdir,
                    ),
                ));
            }
        }
        found.sort_by(|left, right| left.0.cmp(&right.0).then_with(|| left.1.cmp(&right.1)));
        let paths: Vec<String> = found.into_iter().map(|(_, path)| path).collect();
        let root = root_display(path.as_deref(), &search_root.canonical, workdir);
        let rendered = render_glob_paths(&paths, &root, GLOB_MAX_RESULTS);
        Ok(ToolOutput::new(
            json!({"root": root, "paths": paths}),
            text_output(rendered),
        ))
    }
}

// --- grep tool -----------------------------------------------------------

/// `grep` tool.
pub struct GrepTool {
    fs: Arc<crate::Fs>,
}

impl GrepTool {
    /// Build the tool.
    #[must_use]
    pub fn new(fs: Arc<crate::Fs>) -> Self {
        Self { fs }
    }
}

fn validate_include(include: &str) -> Result<(), ToolError> {
    if include.trim().is_empty() {
        return Err(invalid_arguments(
            "include must be a non-empty glob when given",
        ));
    }
    if include.starts_with('!') {
        return Err(invalid_arguments(
            "include must be a positive glob filter; negated patterns (\"!…\") are not supported",
        ));
    }
    let mut brace_depth = 0usize;
    for character in include.chars() {
        match character {
            '{' => brace_depth += 1,
            '}' => brace_depth = brace_depth.saturating_sub(1),
            ',' if brace_depth == 0 => {
                return Err(invalid_arguments(
                    "include must be one glob, not a comma-separated list (use {a,b} alternation instead)",
                ));
            }
            _ => {}
        }
    }
    Ok(())
}

fn parse_grep_args(
    arguments: &Value,
) -> Result<(String, Option<String>, Option<String>), ToolError> {
    let pattern = arguments
        .get("pattern")
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| invalid_arguments("pattern must be a non-empty string"))?
        .to_owned();
    let path = match arguments.get("path").and_then(Value::as_str) {
        Some(value) if value.trim().is_empty() => {
            return Err(invalid_arguments(
                "path must be a non-empty string when given",
            ));
        }
        Some(value) => Some(value.to_owned()),
        None => None,
    };
    let include = match arguments.get("include").and_then(Value::as_str) {
        None | Some("") => None,
        Some(value) => {
            validate_include(value)?;
            Some(value.to_owned())
        }
    };
    Ok((pattern, path, include))
}

fn collect_grep_file(
    path: &Path,
    display: &str,
    regex: &Regex,
    matches: &mut Vec<(String, u64, String)>,
) {
    let Ok(bytes) = std::fs::read(path) else {
        return;
    };
    if bytes[..bytes.len().min(8192)].contains(&0) {
        return;
    }
    let mut segments: Vec<&[u8]> = bytes.split(|byte| *byte == b'\n').collect();
    if bytes.ends_with(b"\n") {
        segments.pop();
    }
    for (index, line) in segments.into_iter().enumerate() {
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        match std::str::from_utf8(line) {
            Ok(text) => {
                if regex.is_match(text) {
                    matches.push((display.to_owned(), index as u64 + 1, text.to_owned()));
                }
            }
            Err(_) => {
                let text = String::from_utf8_lossy(line);
                if regex.is_match(&text) {
                    matches.push((
                        display.to_owned(),
                        index as u64 + 1,
                        "(line is not valid UTF-8)".to_owned(),
                    ));
                }
            }
        }
    }
}

#[async_trait::async_trait]
impl Tool for GrepTool {
    fn name(&self) -> &str {
        "grep"
    }

    fn description(&self) -> &str {
        "Search file contents with a ripgrep regular expression. Returns matching lines with line numbers, grouped by file. Returns up to 250 matches; a larger result reports where the complete match list was saved."
    }

    fn parameters(&self) -> Value {
        object_schema(
            &[
                (
                    "pattern",
                    json!({"type": "string", "description": "Regular expression to search for (ripgrep syntax)."}),
                ),
                (
                    "path",
                    json!({"type": "string", "description": "File or directory to search. Defaults to the session workspace; a relative path resolves against it."}),
                ),
                (
                    "include",
                    json!({"type": "string", "description": "One glob filter for which files to search (e.g. \"*.ts\", \"*.{js,jsx}\"). Not a list; negation is not supported."}),
                ),
            ],
            &["pattern"],
        )
    }

    fn output_schema(&self) -> Value {
        object_schema(
            &[(
                "matches",
                json!({
                    "type": "array",
                    "items": object_schema(
                        &[
                            ("path", json!({"type": "string"})),
                            ("lineNumber", json!({"type": "integer"})),
                            ("line", json!({"type": "string"})),
                        ],
                        &["path", "lineNumber", "line"],
                    ),
                }),
            )],
            &["matches"],
        )
    }

    async fn execute(
        &self,
        arguments: &Value,
        context: &ToolContext,
    ) -> Result<ToolOutput, ToolError> {
        let (pattern, path, include) = parse_grep_args(arguments)?;
        if context.signal.is_cancelled() {
            return Err(ToolError::new(
                "SEARCH_ABORTED",
                "grep was aborted before completion (tool timeout or caller cancellation)",
            ));
        }
        let regex =
            Regex::new(&pattern).map_err(|error| invalid_pattern("grep", &error.to_string()))?;
        let include_matcher = match &include {
            Some(include) => {
                Some(compile_glob(include).map_err(|error| invalid_pattern("grep", &error))?)
            }
            None => None,
        };
        let search_root = resolve_search_root(&self.fs, path.as_deref(), "grep")?;
        let workdir = self.fs.working_dir();
        let mut matches: Vec<(String, u64, String)> = Vec::new();
        if search_root.canonical.is_file() {
            let display = entry_display(
                path.as_deref(),
                &search_root.canonical,
                &search_root.canonical,
                workdir,
            );
            collect_grep_file(&search_root.canonical, &display, &regex, &mut matches);
        } else {
            let walker = WalkDir::new(&search_root.canonical)
                .follow_links(false)
                .into_iter()
                .filter_entry(|entry| {
                    if entry.depth() == 0 {
                        return true;
                    }
                    !entry.file_name().to_string_lossy().starts_with('.')
                });
            for entry in walker.filter_map(Result::ok) {
                if context.signal.is_cancelled() {
                    return Err(ToolError::new(
                        "SEARCH_ABORTED",
                        "grep was aborted before completion (tool timeout or caller cancellation)",
                    ));
                }
                if !entry.file_type().is_file() {
                    continue;
                }
                let name = entry.file_name().to_string_lossy();
                if name.starts_with('.') {
                    continue;
                }
                if has_vcs_component(entry.path()) {
                    continue;
                }
                let workdir_relative = relative_display(entry.path(), workdir);
                if let Some(matcher) = &include_matcher {
                    let include_pattern = include.as_deref().unwrap_or_default();
                    if !glob_matches(
                        matcher,
                        include_pattern,
                        &glob_path(&workdir_relative),
                        &name,
                    ) {
                        continue;
                    }
                }
                let display = entry_display(
                    path.as_deref(),
                    &search_root.canonical,
                    entry.path(),
                    workdir,
                );
                collect_grep_file(entry.path(), &display, &regex, &mut matches);
            }
        }
        let seen = matches.len();
        let rendered = format_grep_output(&matches, seen, GREP_MAX_MATCHES, GREP_MAX_LINE_BYTES);
        let values: Vec<Value> = matches
            .into_iter()
            .map(|(path, line_number, line)| {
                json!({"path": path, "lineNumber": line_number, "line": line})
            })
            .collect();
        Ok(ToolOutput::new(
            json!({"matches": values}),
            text_output(rendered),
        ))
    }
}
