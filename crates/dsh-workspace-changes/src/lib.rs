//! Path classification and `git diff-tree --numstat -z` parsing for per-turn
//! workspace change summaries.
//!
//! Ports `packages/deliverables/workspace-changes/src/{paths,numstat}.ts`. The
//! turn recorder, git snapshots, and comparisons are later units.

#![forbid(unsafe_code)]

mod capture;
mod compare;
mod git;
mod numstat;
mod paths;
mod recorder;
mod summary;

pub use capture::{BINARY_PROBE_BYTES, Capture, capture_file, same_capture};
pub use compare::{Comparison, WorkspaceDiffHunk, compare_text};
pub use git::{
    GitError, GitLimits, GitRunOptions, GitRunResult, GitRunner, GitWorkspace, TreeBlob, blob_text,
    diff_trees, gitlink_paths, ignored_paths, locate_git_workspace, snapshot_tree, tree_blob,
};
pub use numstat::{NumstatEntry, NumstatError, parse_numstat};
pub use paths::{
    canonical_path, compare_display, default_temporary_roots, display_path_of, durable_path_of,
    is_inside, is_temporary_path, relative_posix, temporary_roots, to_posix,
};
pub use recorder::{RecorderEnvironment, RecorderError, TurnRecorder};
pub use summary::{
    Snapshot, WorkspaceChangedFile, WorkspaceChangesSummary, WorkspaceFileDiff, changed_file,
    refused_diff, summary_of, text_diff,
};

#[cfg(test)]
mod tests;
