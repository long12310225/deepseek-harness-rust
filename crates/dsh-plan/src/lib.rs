//! Logged plan mode, the `exit_plan_mode` tool, and the `/plan` command surface.
//!
//! Port of the pinned oracle's `packages/plan/plan-mode` package:
//!
//! - durable state is one log-only, whole-value-replace `plan/mode` event
//!   ([`fold_plan`], [`apply_plan_event`]); the last logged value wins and the
//!   `plan` projection derives `{ active, pending }` from the log alone;
//! - [`PlanMode`] owns selection (`set`/`get`), the accepted in-turn pre-step
//!   append ([`PlanMode::on_pre_step`]), the `plan:policy` / `plan:status`
//!   guidance, and progressive exit-tool admission;
//! - [`ExitPlanModeTool`] validates the plan, presents it for review through the
//!   explicit [`PlanReviewer`] seam, and applies the answer;
//! - [`execute_plan_command`] is the human `/plan` grammar and rendering.
//!
//! Plan mode is guidance, not enforcement: every tool stays callable, exactly as
//! in the oracle. Not ported, with the oracle behavior recorded: the
//! `ctx.planMode` Cordis service key, the `plan` projection unit and its
//! checkpoint, the `/plan` command registration (no Rust command registry yet),
//! and the live `ctx.userQuestions` interaction service. The review is a trait
//! seam; without one the exit tool fails closed with the oracle's no-channel
//! diagnostic.

#![forbid(unsafe_code)]

pub mod command;
pub mod fold;
pub mod service;
pub mod tool;
pub mod types;

#[cfg(test)]
mod test_support;

pub use command::{
    ALREADY_INACTIVE_TEXT, ENTERED_TEXT, ENTERING_TEXT, ENTRY_CANCELLED_TEXT, LEAVING_TEXT,
    LEFT_TEXT, OFF_ATTACHMENTS_TEXT, PLAN_COMMAND_ATTACHMENTS, PLAN_COMMAND_DESCRIPTION,
    PLAN_COMMAND_INPUT_HINT, PLAN_COMMAND_NAME, PlanCommandInvocation, PlanCommandResult,
    PlanSteerMessage, execute_plan_command,
};
pub use fold::{apply_plan_event, fold_plan, plan_projection, selected_active};
pub use service::{
    NARRATION_ENTER, NARRATION_LEAVE, PLAN_POLICY_RETIREMENT, PLAN_POLICY_SECTION,
    PLAN_STATUS_RETIREMENT, PLAN_STATUS_SECTION, POLICY_INTRODUCTION, PlanMode, PlanModeConfig,
    STATUS_ACTIVE, STATUS_INACTIVE, narration, resolve_config,
};
pub use tool::{
    APPROVE_DESCRIPTION, APPROVE_LABEL, APPROVED_TEXT, DISMISSED_TEXT, EXIT_DESCRIPTION,
    EXIT_PLAN_MODE, ExitPlanModeTool, INTERRUPTED_MESSAGE, INVALID_PLAN_MESSAGE,
    KEEP_PLANNING_DESCRIPTION, KEEP_PLANNING_LABEL, KEEP_PLANNING_MESSAGE,
    NO_REVIEW_CHANNEL_MESSAGE, NOT_ACTIVE_MESSAGE, PLAN_PARAMETER_DESCRIPTION, PlanReviewAnswer,
    PlanReviewAnswerItem, PlanReviewFailure, PlanReviewOption, PlanReviewRequest, PlanReviewer,
    REVIEW_HEADER, REVIEW_ID, REVIEW_QUESTION, approved_exit_pending, concludes_turn,
    first_heading, is_valid_plan, plan_card_title, tool_error,
};
pub use types::{
    PlanCommandRun, PlanModeError, PlanModeErrorCode, PlanNarration, PlanProjection, PlanSelection,
    PlanUnitState, SetOutcome,
};
