//! Shared-team task coordination: the durable task board, its model-facing
//! tools, and the collaboration guidance the system prompt renders while Team
//! mode is on.
//!
//! Every committed task revision is a `team/task` session event on the Team
//! Lead's log; the mode selection is a `team/mode` event. Agent-to-agent
//! messaging is the subagent inbox (`send_message`), not a second Team
//! mailbox.
//!
//! # Wiring
//!
//! `dsh-cli::wiring` creates one [`TeamBoard`] for the root agent's session,
//! selects the mode with [`TeamBoard::set_enabled`], and registers the four
//! tools with [`register_team_tools`]. Team mode is a deployment selection
//! (`DSH_TEAM`); while it is off the tools stay mounted and every call fails
//! closed with [`codes::TEAM_DISABLED`], the same refusal the board returns.

#![forbid(unsafe_code)]

mod board;
mod error;
#[cfg(test)]
mod integration_tests;
mod task;
mod tools;

pub use board::{
    CreateTaskRequest, DEFAULT_MAX_TASKS, TeamBoard, TeamTaskAction, UpdateTaskRequest,
};
pub use error::{TeamError, TeamOutcome, codes};
pub use task::{
    TaskGraphViolation, TeamTaskSnapshot, TeamTaskStatus, TeamTaskView,
    assert_task_graph_candidate, named_task_value, project_task_view, required_text, task_ready,
    task_view_schema, write_scope,
};
pub use tools::{
    TEAM_POLICY, TEAM_POLICY_RETIREMENT, TEAM_TOOL_NAMES, TeamTaskCreateTool, TeamTaskGetTool,
    TeamTaskListTool, TeamTaskUpdateTool, register_team_tools, team_policy_text,
};
