//! Retained Git worktrees: create a branch and checkout, enter and exit a
//! checkout pool, restore a removed checkout, and reclaim a clean checkout when
//! its Session is archived.
//!
//! Ports `@deepseek-ai/dsh-experimental-worktree`
//! (`packages/experimental/worktree`). The Cordis service and its Workspace
//! archive listener become plain Rust seams so a host composes them explicitly.

#![forbid(unsafe_code)]

mod config;
mod error;
mod name;
mod process;
mod projection;
mod removal;
mod service;
mod types;

pub use config::{MAX_TIMER_DELAY_MS, WorktreeConfig, WorktreeConfigError, relative_path};
pub use error::{WORKTREE_ERROR_CODES, WorktreeError};
pub use name::generated_worktree_name;
pub use process::CommandOutput;
pub use projection::{
    CREATED_RECORD, ENTERED_RECORD, WorktreeProjectionState, fold_worktree_projection,
    is_plugin_record_type,
};
pub use removal::contains;
pub use service::{DangerFullAccessPolicy, PolicyProvider, WorktreeService};
pub use types::{
    CreateWorktreePhase, CreateWorktreeRequest, CreatedWorktree, EnterWorktreeRequest,
    EnteredWorktree, ExitedWorktree, RestoreWorktreeRequest, RestoredWorktree, WorktreeCleanup,
    WorktreeCleanupStatus, WorktreeCreation,
};

#[cfg(test)]
mod tests;
