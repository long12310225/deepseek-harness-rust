//! Argument validation, location/hover rendering, `file:` URI resolution, and
//! UI presentation for the `lsp` tool.
//!
//! Ports `packages/lsp/tool-lsp/src/render.ts` without the Node path/URL
//! built-ins, so a Windows execution world renders on any host.

use dsh_lsp::{LspHover, LspLocation, LspOperation, LspPosition};
use indexmap::IndexMap;
use percent_encoding::percent_decode_str;
use serde::Serialize;
use url::Url;

/// The four operations the tool exposes.
pub const LSP_OPERATIONS: [LspOperation; 4] = [
    LspOperation::GoToDefinition,
    LspOperation::FindReferences,
    LspOperation::GoToImplementation,
    LspOperation::Hover,
];

/// Default cap on rendered locations before an omission marker.
pub const DEFAULT_MAX_LOCATIONS: usize = 100;

/// Default cap on the complete rendered result, including truncation metadata.
pub const DEFAULT_MAX_RESULT_CHARS: usize = 16_000;

/// One coded `lsp` argument failure.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("invalid arguments: {0}")]
pub struct LspToolError(pub String);

impl LspToolError {
    /// The stable code every argument refusal carries.
    #[must_use]
    pub fn code(&self) -> &'static str {
        "INVALID_ARGS"
    }

    fn new(violation: impl Into<String>) -> Self {
        Self(violation.into())
    }
}

/// The raw, schema-typed argument shape.
#[derive(Clone, Debug, PartialEq)]
pub struct LspToolArgs {
    /// Operation name.
    pub operation: String,
    /// Source file relative to the workspace or absolute.
    pub file_path: String,
    /// One-based line.
    pub line: f64,
    /// One-based UTF-16 column.
    pub character: f64,
}

/// Validated arguments after coordinate checks.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LspToolInput {
    /// Validated operation.
    pub operation: LspOperation,
    /// Source file relative to the workspace or absolute.
    pub file_path: String,
    /// Zero-based UTF-16 position converted from the one-based model coordinates.
    pub position: LspPosition,
}

/// Validate and convert model arguments.
///
/// # Errors
///
/// `INVALID_ARGS` when the operation is unknown, `file_path` is blank, or a
/// coordinate is not a positive integer.
pub fn parse_lsp_args(args: &LspToolArgs) -> Result<LspToolInput, LspToolError> {
    let operation = LSP_OPERATIONS
        .iter()
        .copied()
        .find(|operation| operation.as_str() == args.operation)
        .ok_or_else(|| {
            let names = LSP_OPERATIONS
                .iter()
                .map(|operation| operation.as_str())
                .collect::<Vec<_>>()
                .join(", ");
            LspToolError::new(format!("operation must be one of {names}"))
        })?;
    if args.file_path.trim().is_empty() {
        return Err(LspToolError::new("file_path must be a non-empty string"));
    }
    let line = one_based(args.line, "line")?;
    let character = one_based(args.character, "character")?;
    Ok(LspToolInput {
        operation,
        file_path: args.file_path.clone(),
        position: LspPosition {
            line: line - 1,
            character: character - 1,
        },
    })
}

fn one_based(value: f64, name: &str) -> Result<i64, LspToolError> {
    if !value.is_finite() || value.fract() != 0.0 || value < 1.0 || value > i64::MAX as f64 {
        return Err(LspToolError::new(format!(
            "{name} must be a positive integer (one-based)"
        )));
    }
    Ok(value as i64)
}

/// Render a locations result grouped by file.
#[must_use]
pub fn format_locations(
    locations: &[LspLocation],
    workspace_uri: &str,
    max_locations: usize,
    max_result_chars: usize,
) -> String {
    if locations.is_empty() {
        return bound_result("No results.", max_result_chars, "locations");
    }
    let shown = &locations[..locations.len().min(max_locations)];
    let omitted = locations.len() - shown.len();
    let mut grouped: IndexMap<String, Vec<String>> = IndexMap::new();
    for location in shown {
        let path = render_uri(&location.uri, workspace_uri);
        let line = location.range.start.line + 1;
        let character = location.range.start.character + 1;
        grouped
            .entry(path.clone())
            .or_default()
            .push(format!("{path}:{line}:{character}"));
    }
    let mut lines: Vec<String> = Vec::new();
    for entries in grouped.into_values() {
        lines.extend(entries);
    }
    if omitted > 0 {
        let plural = if omitted == 1 { "" } else { "s" };
        lines.push(format!(
            "… {omitted} more location{plural} omitted (limit {max_locations})."
        ));
    }
    bound_result(&lines.join("\n"), max_result_chars, "locations")
}

/// Render a hover result.
#[must_use]
pub fn format_hover(hover: String, max_result_chars: usize) -> String {
    bound_result(&hover, max_result_chars, "hover")
}

/// Render the normalized hover, or the no-result line.
#[must_use]
pub fn format_hover_result(hover: Option<&LspHover>, max_result_chars: usize) -> String {
    match hover {
        Some(hover) => format_hover(hover.contents.clone(), max_result_chars),
        None => format_hover("No hover information.".to_owned(), max_result_chars),
    }
}

/// Bound a complete rendered result, including the truncation notice itself.
fn bound_result(text: &str, max_chars: usize, label: &str) -> String {
    if utf16_units(text) <= max_chars {
        return text.to_owned();
    }
    let notice = format!("\n… {label} truncated (limit {max_chars} characters).");
    let notice_units = utf16_units(&notice);
    if notice_units >= max_chars {
        return take_utf16(&notice, max_chars);
    }
    format!("{}{notice}", take_utf16(text, max_chars - notice_units))
}

fn utf16_units(text: &str) -> usize {
    text.encode_utf16().count()
}

/// The longest prefix of `text` that fits in `units` UTF-16 code units without
/// splitting a character (Rust strings cannot carry a lone surrogate).
fn take_utf16(text: &str, units: usize) -> String {
    let mut used = 0;
    let mut end = 0;
    for (index, character) in text.char_indices() {
        let width = character.len_utf16();
        if used + width > units {
            break;
        }
        used += width;
        end = index + character.len_utf8();
    }
    text[..end].to_owned()
}

/// Resolve a location URI into a display path.
#[must_use]
pub fn render_uri(uri: &str, workspace_uri: &str) -> String {
    if !uri.starts_with("file:") {
        return uri.to_owned();
    }
    let (Ok(target), Ok(workspace)) = (Url::parse(uri), Url::parse(workspace_uri)) else {
        return uri.to_owned();
    };
    if workspace.scheme() != "file" {
        return uri.to_owned();
    }
    let windows =
        !workspace.host_str().unwrap_or("").is_empty() || has_drive_path(workspace.path());
    let target_windows =
        windows && (!target.host_str().unwrap_or("").is_empty() || has_drive_path(target.path()));
    let Some(workspace_path) = file_path(&workspace, windows) else {
        return uri.to_owned();
    };
    let Some(target_path) = file_path(&target, target_windows) else {
        return uri.to_owned();
    };
    if windows != target_windows {
        return target_path;
    }
    let rendered = relative_path(&workspace_path, &target_path, windows);
    if windows {
        rendered.replace('\\', "/")
    } else {
        rendered
    }
}

fn valid_percent_encoding(value: &str) -> bool {
    let bytes = value.as_bytes();
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' {
            if index + 2 >= bytes.len()
                || !bytes[index + 1].is_ascii_hexdigit()
                || !bytes[index + 2].is_ascii_hexdigit()
            {
                return false;
            }
            index += 3;
        } else {
            index += 1;
        }
    }
    true
}

fn has_drive_path(path: &str) -> bool {
    let bytes = path.as_bytes();
    bytes.len() >= 3
        && bytes[0] == b'/'
        && bytes[1].is_ascii_alphabetic()
        && (bytes[2] == b':'
            || path
                .get(2..5)
                .is_some_and(|part| part.eq_ignore_ascii_case("%3A")))
}

fn file_path(url: &Url, windows: bool) -> Option<String> {
    let raw = url.path();
    if !valid_percent_encoding(raw) {
        return None;
    }
    let lower = raw.to_ascii_lowercase();
    if lower.contains("%2f") || (windows && lower.contains("%5c")) {
        return None;
    }
    let decoded = percent_decode_str(raw).decode_utf8().ok()?.into_owned();
    if decoded.contains('\0') {
        return None;
    }
    let host = url.host_str().unwrap_or("");
    if windows {
        let mut path = decoded.replace('/', "\\");
        if !host.is_empty() {
            return Some(format!("\\\\{host}{path}"));
        }
        if path.len() >= 3
            && path.as_bytes()[0] == b'\\'
            && path.as_bytes()[1].is_ascii_alphabetic()
            && path.as_bytes()[2] == b':'
        {
            path.remove(0);
        }
        Some(path)
    } else if host.is_empty() {
        Some(decoded)
    } else {
        None
    }
}

fn relative_path(workspace: &str, target: &str, windows: bool) -> String {
    let separator = if windows { '\\' } else { '/' };
    let workspace_parts: Vec<&str> = workspace
        .split(separator)
        .filter(|part| !part.is_empty())
        .collect();
    let target_parts: Vec<&str> = target
        .split(separator)
        .filter(|part| !part.is_empty())
        .collect();
    let mut common = 0;
    while common < workspace_parts.len()
        && common < target_parts.len()
        && same_component(workspace_parts[common], target_parts[common], windows)
    {
        common += 1;
    }
    if common < workspace_parts.len() {
        return target.to_owned();
    }
    let rest = &target_parts[common..];
    if rest.is_empty() {
        return ".".to_owned();
    }
    rest.join(&separator.to_string())
}

fn same_component(left: &str, right: &str, windows: bool) -> bool {
    if windows {
        left.eq_ignore_ascii_case(right)
    } else {
        left == right
    }
}

/// UI presentation for a pending `lsp` call.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct GenericCallView {
    /// Always `generic`.
    pub card: &'static str,
    /// Always `search`.
    pub kind: &'static str,
    /// Operation and one-based cursor.
    pub title: String,
    /// The queried file and line.
    pub locations: Vec<PresentLocation>,
}

/// One focus location in a call view.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct PresentLocation {
    /// The queried file path.
    pub path: String,
    /// The one-based line.
    pub line: f64,
}

/// Present a pending `lsp` call.
#[must_use]
pub fn present_lsp_call(args: &LspToolArgs) -> GenericCallView {
    GenericCallView {
        card: "generic",
        kind: "search",
        title: format!(
            "LSP {} {}:{}:{}",
            args.operation, args.file_path, args.line, args.character
        ),
        locations: vec![PresentLocation {
            path: args.file_path.clone(),
            line: args.line,
        }],
    }
}
