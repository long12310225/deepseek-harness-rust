//! Diff-note positions on the lines of one file of a GitLab merge-request diff
//! version.
//!
//! Ports `packages/experimental/forge-gitlab/src/position.ts`.

use std::sync::LazyLock;

use dsh_forge::{DiffSide, ForgeLineComment};
use regex::Regex;
use serde_json::{Value, json};
use sha1::{Digest as _, Sha1};

/// One changed file of a diff version.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VersionFile {
    /// Path on the old side.
    pub old_path: String,
    /// Path on the new side.
    pub new_path: String,
    /// Unified diff, with or without its `---`/`+++` lines.
    pub diff: String,
}

/// The commits of the diff version a position addresses.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PositionVersion {
    /// Merge base the diff starts at.
    pub base: String,
    /// Target branch tip GitLab recorded with the version.
    pub start: String,
    /// Head the diff ends at.
    pub head: String,
}

static HUNK: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^@@ -(\d+)(?:,(\d+))? \+(\d+)(?:,(\d+))? @@").expect("hunk"));

pub(crate) struct Hunk {
    pub(crate) old_start: i64,
    pub(crate) old_count: i64,
    pub(crate) new_start: i64,
    pub(crate) new_count: i64,
    pub(crate) lines: Vec<String>,
}

/// Build the `position` of a diff note on a comment's lines.
///
/// GitLab places a note only on a line whose numbers on both sides it can
/// match: an added line names its new line, a deleted line its old line, and a
/// line both sides hold names both. A range is its last line with a
/// `line_range` from the first line to the last.
#[must_use]
pub fn text_position(
    version: &PositionVersion,
    file: &VersionFile,
    comment: &ForgeLineComment,
) -> Option<Value> {
    let hash = hex(&Sha1::digest(file.new_path.as_bytes()));
    let end = line_of(&file.diff, comment.side, comment.end_line, &hash)?;
    let start = if comment.start_line == comment.end_line {
        end.clone()
    } else {
        line_of(&file.diff, comment.side, comment.start_line, &hash)?
    };
    let mut position = json!({
        "position_type": "text",
        "base_sha": version.base,
        "start_sha": version.start,
        "head_sha": version.head,
        "old_path": file.old_path,
        "new_path": file.new_path,
        "old_line": end.get("old_line").cloned().unwrap_or(Value::Null),
        "new_line": end.get("new_line").cloned().unwrap_or(Value::Null),
    });
    if comment.start_line != comment.end_line {
        position["line_range"] = json!({"start": start, "end": end});
    }
    Some(position)
}

fn line_of(diff: &str, side: DiffSide, line: u64, hash: &str) -> Option<Value> {
    if line < 1 {
        return None;
    }
    let hunks = parse_hunks(diff)?;
    let found = |kind: Option<&str>, old_pos: i64, new_pos: i64| {
        json!({
            "type": kind,
            "old_line": if kind == Some("new") { Value::Null } else { json!(old_pos) },
            "new_line": if kind == Some("old") { Value::Null } else { json!(new_pos) },
            "line_code": format!("{hash}_{old_pos}_{new_pos}"),
        })
    };
    let line = i64::try_from(line).ok()?;
    let mut shift = 0;
    for hunk in &hunks {
        let mut old_pos = if hunk.old_count == 0 {
            hunk.old_start - 1
        } else {
            hunk.old_start
        };
        let mut new_pos = if hunk.new_count == 0 {
            hunk.new_start - 1
        } else {
            hunk.new_start
        };
        let first = if side == DiffSide::Right {
            new_pos
        } else {
            old_pos
        };
        if line < first {
            break;
        }
        for text in &hunk.lines {
            if text.starts_with('+') {
                if side == DiffSide::Right && new_pos == line {
                    return Some(found(Some("new"), old_pos, new_pos));
                }
                new_pos += 1;
            } else if text.starts_with('-') {
                if side == DiffSide::Left && old_pos == line {
                    return Some(found(Some("old"), old_pos, new_pos));
                }
                old_pos += 1;
            } else if !text.starts_with('\\') {
                let current = if side == DiffSide::Right {
                    new_pos
                } else {
                    old_pos
                };
                if current == line {
                    return Some(found(None, old_pos, new_pos));
                }
                old_pos += 1;
                new_pos += 1;
            }
        }
        shift = new_pos - old_pos;
    }
    Some(if side == DiffSide::Right {
        found(None, line - shift, line)
    } else {
        found(None, line, line + shift)
    })
}

pub(crate) fn parse_hunks(diff: &str) -> Option<Vec<Hunk>> {
    let mut hunks = Vec::new();
    let mut current: Option<Hunk> = None;
    for line in diff.lines() {
        if line.starts_with("@@") {
            if let Some(hunk) = current.take() {
                validate(&hunk)?;
                hunks.push(hunk);
            }
            let captures = HUNK.captures(line)?;
            let number = |index: usize| -> Option<i64> {
                match captures.get(index) {
                    Some(value) => value.as_str().parse().ok(),
                    None => Some(1),
                }
            };
            let mut old_start: i64 = captures.get(1)?.as_str().parse().ok()?;
            let old_count = number(2)?;
            let mut new_start: i64 = captures.get(3)?.as_str().parse().ok()?;
            let new_count = number(4)?;
            // Unified diff uses `-0,0`/`+0,0` for an empty side; the parser
            // numbers that side from the line before 1.
            if old_count == 0 && old_start == 0 {
                old_start = 1;
            }
            if new_count == 0 && new_start == 0 {
                new_start = 1;
            }
            current = Some(Hunk {
                old_start,
                old_count,
                new_start,
                new_count,
                lines: Vec::new(),
            });
        } else if let Some(hunk) = current.as_mut() {
            hunk.lines.push(line.to_owned());
        }
    }
    if let Some(hunk) = current.take() {
        validate(&hunk)?;
        hunks.push(hunk);
    }
    Some(hunks)
}

fn validate(hunk: &Hunk) -> Option<()> {
    let (mut old, mut new) = (0_i64, 0_i64);
    for line in &hunk.lines {
        if line.starts_with('+') {
            new += 1;
        } else if line.starts_with('-') {
            old += 1;
        } else if !line.starts_with('\\') {
            old += 1;
            new += 1;
        }
    }
    (old == hunk.old_count && new == hunk.new_count).then_some(())
}

fn hex(bytes: &[u8]) -> String {
    let mut text = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        use std::fmt::Write as _;
        let _ = write!(text, "{byte:02x}");
    }
    text
}
