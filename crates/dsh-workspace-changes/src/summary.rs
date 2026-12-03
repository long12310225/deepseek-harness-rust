//! Per-turn workspace change summaries and file comparisons.
//!
//! Ports the types and the summary/diff shaping of
//! `packages/deliverables/workspace-changes/src/{types,recorder}.ts`; the
//! recorder's turn/event wiring is a later unit.

use crate::compare::{Comparison, WorkspaceDiffHunk, compare_text};
use crate::paths::{compare_display, display_path_of, durable_path_of};
use serde::Serialize;
use std::path::Path;

/// One file changed during a turn.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct WorkspaceChangedFile {
    /// Relative inside the working directory, absolute elsewhere.
    pub path: String,
    /// Sort key and label: cwd-relative, `../`, `~`, or absolute.
    pub display: String,
    /// Lines added; zero for binary or oversized files.
    pub added: i64,
    /// Lines deleted; zero for binary or oversized files.
    pub deleted: i64,
    /// Present when git reported binary content or a captured side holds a NUL.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub binary: bool,
    /// Present when a captured side exceeded the byte cap.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub oversized: bool,
}

/// Git tree ids of the turn-start and turn-end snapshots.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Snapshot {
    /// Tree at turn start.
    pub before: String,
    /// Tree at turn end.
    pub after: String,
}

/// Files changed during one top-level turn.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct WorkspaceChangesSummary {
    /// Turn number.
    pub turn: u64,
    /// Session working directory `path` values are relative to.
    pub cwd: String,
    /// Changed files in display order, capped by `maxFiles`.
    pub files: Vec<WorkspaceChangedFile>,
    /// Complete changed-file count including omitted files.
    pub total: usize,
    /// Lines added over every changed file, including omitted files.
    pub added: i64,
    /// Lines deleted over every changed file, including omitted files.
    pub deleted: i64,
    /// Snapshot tree ids, when one was taken.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub snapshot: Option<Snapshot>,
}

/// The comparison of one listed file's turn-start and turn-end contents.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum WorkspaceFileDiff {
    /// A line comparison.
    Text {
        /// Listed `path`.
        path: String,
        /// Listed `display`.
        display: String,
        /// Whether the file existed at turn start.
        before: bool,
        /// Whether the file existed at turn end.
        after: bool,
        /// Hunks in file order.
        hunks: Vec<WorkspaceDiffHunk>,
        /// Whether the line comparison timed out and every line is shown replaced.
        coarse: bool,
    },
    /// A side git reported binary or a captured side holds a NUL.
    Binary {
        /// Listed `path`.
        path: String,
        /// Listed `display`.
        display: String,
    },
    /// A side larger than the byte cap.
    Oversized {
        /// Listed `path`.
        path: String,
        /// Listed `display`.
        display: String,
    },
}

/// Build the summary: display order, the cap, and totals over every file.
#[must_use]
pub fn summary_of(
    turn: u64,
    cwd: String,
    mut files: Vec<WorkspaceChangedFile>,
    max_files: usize,
    snapshot: Option<Snapshot>,
) -> WorkspaceChangesSummary {
    files.sort_by(|left, right| compare_display(&left.display, &right.display));
    let total = files.len();
    let added = files.iter().map(|file| file.added).sum();
    let deleted = files.iter().map(|file| file.deleted).sum();
    files.truncate(max_files);
    WorkspaceChangesSummary {
        turn,
        cwd,
        files,
        total,
        added,
        deleted,
        snapshot,
    }
}

/// One listing with its durable and display paths.
#[expect(
    clippy::too_many_arguments,
    reason = "mirrors the oracle's changedFile(paths, root, absolute, counts)"
)]
#[must_use]
pub fn changed_file(
    cwd: &Path,
    root: &Path,
    absolute: &Path,
    home: &Path,
    added: i64,
    deleted: i64,
    binary: bool,
    oversized: bool,
) -> WorkspaceChangedFile {
    WorkspaceChangedFile {
        path: durable_path_of(absolute, cwd),
        display: display_path_of(absolute, cwd, root, home),
        added,
        deleted,
        binary,
        oversized,
    }
}

/// Compare two text sides; `None` means that side did not exist.
#[must_use]
pub fn text_diff(
    path: String,
    display: String,
    before: Option<&str>,
    after: Option<&str>,
    timeout_ms: u64,
) -> WorkspaceFileDiff {
    let Comparison { hunks, coarse, .. } = compare_text(before, after, timeout_ms);
    WorkspaceFileDiff::Text {
        path,
        display,
        before: before.is_some(),
        after: after.is_some(),
        hunks,
        coarse,
    }
}

/// A refusal decided when the turn was recorded.
#[must_use]
pub fn refused_diff(path: String, display: String, binary: bool) -> WorkspaceFileDiff {
    if binary {
        WorkspaceFileDiff::Binary { path, display }
    } else {
        WorkspaceFileDiff::Oversized { path, display }
    }
}
