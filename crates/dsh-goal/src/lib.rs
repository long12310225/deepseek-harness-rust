//! Persisted same-session goal domain and its model-facing tool surface.
//!
//! Port of the pinned oracle's `packages/goal` group:
//!
//! - `goal/goal` — the event-sourced domain ([`GoalDomain`], [`fold_goal`]);
//! - `goal/tool-goal` — `get_goal`, `create_goal`, `update_goal`
//!   ([`register_goal_tools`], [`GetGoalTool`], [`CreateGoalTool`],
//!   [`UpdateGoalTool`]) plus the `tool:goal` system-prompt guidance;
//! - `goal/goal-round-driver` — automatic continuation as an explicit
//!   between-turns API ([`GoalRoundDriver`], [`DriveDecision`]);
//! - `goal/command-goal` — the human `/goal` grammar and rendering
//!   ([`parse_goal_command`], [`execute_goal_command`]).
//!
//! State is durable only in the owning session's `goal/change` events; replay
//! is strict and last-write-wins, and every model-visible mutation is
//! reconstructible from that log. Process-local activation (armed/disarmed) is
//! never persisted.
//!
//! Not ported, with the oracle behavior recorded: the `ctx.goals` Cordis
//! service key and its `goal/changed` / `goal/activation-changed` emits, the
//! `goal` session-projection unit, and the exact-live-agent registry check. The
//! Rust port exposes the same operations over a [`dsh_session::SessionHandle`]
//! and keeps the registry half of goal-tool authority behind the explicit
//! [`GoalToolContext`] seam.

#![forbid(unsafe_code)]

pub mod command;
pub mod driver;
pub mod fold;
pub mod prompt;
pub mod service;
pub mod tools;
pub mod types;

#[cfg(test)]
mod test_support;

pub use command::{
    ATTACHMENT_OBJECTIVE_TEXT, COMMAND_ATTACHMENTS, COMMAND_DESCRIPTION, COMMAND_INPUT_HINT,
    COMMAND_NAME, FollowupMessage, GoalCommand, GoalCommandInvocation, GoalCommandResult, USAGE,
    command_error_for, command_hint, execute_goal_command, parse_goal_command, phase_label,
    render_goal_status,
};
pub use driver::{
    Admission, CancelTurn, DriveDecision, GoalRoundDriver, IdleSettlement, PROMPT_REJECTED_CODE,
    QUEUE_FAILED_CODE, ROUND_LIMIT_CODE, RoundMessage, TurnEndOutcome, goal_round_prompt,
    round_source,
};
pub use fold::{
    FoldedGoal, GoalFoldState, GoalReplayError, apply_goal_change, apply_goal_event,
    decode_block_reason, decode_goal_change, decode_ref, decode_snapshot, empty_goal_fold_state,
    fold_goal, goal_change_ref,
};
pub use prompt::{
    GOAL_POLICY_RETIREMENT, GOAL_POLICY_SECTION, guidance, render_goal_round_prompt,
    render_wrapup_context,
};
pub use service::{
    Clock, DEFAULT_MAX_GOAL_ROUNDS, FixedClock, GoalConfig, GoalDomain, SystemClock,
};
pub use tools::{
    CREATE_DESCRIPTION, CREATE_GOAL, CreateGoalTool, DEFAULT_BLOCKED_AFTER_CONSECUTIVE_ROUNDS,
    DRIVER_REQUIRED_DIAGNOSTIC, GET_DESCRIPTION, GET_GOAL, GetGoalTool, GoalCallAuthority,
    GoalRoundAttribution, GoalToolContext, GoalToolsConfig, GoalTurnContext, SessionTurnContext,
    UPDATE_DESCRIPTION, UPDATE_GOAL, UpdateGoalTool, deferred_context, goal_value,
    register_goal_tools, register_goal_tools_with,
};
pub use types::{
    CreateGoalRequest, CreateGoalResult, EditGoalRequest, GOAL_CHANGE_VERSION, GoalActivation,
    GoalBlockReason, GoalChange, GoalClearChange, GoalError, GoalErrorCode, GoalId,
    GoalMessageSource, GoalOperation, GoalPhase, GoalRef, GoalSnapshot, GoalSnapshotChange,
    GoalSnapshotOperation, GoalView, MAX_SAFE_INTEGER, is_lower_kebab_case, safe_json_integer,
};
