//! Session working directories, durable `workspace-root/change` events, and
//! the model-visible current-directory context.
//!
//! Ports `@deepseek-ai/dsh-working-directory`. The service owns each Session's
//! directory, validates it against the filesystem, restores the original
//! project when the current directory disappears, and records every committed
//! move in the session log.

#![forbid(unsafe_code)]

mod error;
mod service;

pub use error::{WORKING_DIRECTORY_ERROR_CODES, WorkingDirectoryError};
pub use service::{
    NoticeSink, WORKSPACE_ROOT_CHANGE, WorkingDirectoryConfig, WorkingDirectoryService,
    transition_notice,
};

#[cfg(test)]
mod tests;
