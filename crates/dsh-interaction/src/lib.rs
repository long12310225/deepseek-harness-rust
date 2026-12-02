//! The human-interaction tools and the question/answer seam behind them.
//!
//! Port of the pinned oracle's `packages/interaction` group, limited to the
//! model-facing contract and the service contract it consumes:
//!
//! - `interaction/tool-ask-user` — the blocking [`AskUserQuestionTool`] and the
//!   opt-in timed [`TimedAskUserQuestionTool`], both registered under
//!   `ask_user_question` by [`register_tools`] / [`register_tools_with`];
//! - `interaction/user-questions` — [`QuestionService`]: request validation, the
//!   fail-closed no-answerer default, the timed foreground wait, and the
//!   answer-batch validation the oracle's `answer` RPC performs;
//! - `interaction/user-approval` — [`ApprovalService`], the `ask`/`never` policy,
//!   the log-only `approval/asked` + `approval/decided` audit pair, and the
//!   model-facing policy sentences the headless profile exposes.
//!
//! The oracle reaches a human through Cordis waterfalls
//! (`user-questions/request`, `approval/request`) whose listeners are UI
//! presenters. A Rust host owner implements [`QuestionChannel`] or
//! [`ApprovalChannel`] instead; without one every seam fails closed with the
//! oracle's own diagnostic ([`QuestionService::new`] resolves `NO_PROVIDER`,
//! [`ApprovalService::new`] resolves `unavailable`), exactly like
//! `dsh_plan::PlanReviewer`.
//!
//! Not ported, with the oracle behavior recorded:
//!
//! - the `ctx.userQuestions` / `ctx.approval` Cordis service keys, the
//!   `user-questions/request` and `approval/request` waterfalls, and their
//!   agent-scoped dispatch — replaced by the two channel traits;
//! - the `userQuestions` Session projection and the `answer` / `attachWait`
//!   Client RPCs. They authorize late answers from the recorded log and steer
//!   the reply through the agent inbox; neither the projection registry nor the
//!   inbox exists in this port yet. [`late_reply`] builds the exact reply
//!   message both need, and [`answer_batch_problem`] enforces the batch rule;
//! - the presenter-claim half of a timed wait (`attachWait`, remaining-duration
//!   frames, and a client-owned countdown) and the service-fiber unload that
//!   closes every pending wait with `ASK_ABORTED`. A host owns client claims, and
//!   closing a foreground wait is cancelling its request lifetime;
//! - `interaction/action-cards` — a Remote service with a Session projection and
//!   a browser half. It registers no tool, contributes no question or approval
//!   vocabulary, and its only model-facing input is an `action-card` fenced
//!   block in ordinary answer text, so this unit has no model-facing contract to
//!   port. The card manager is host/UI work owned by the Web host;
//! - the model-facing `--approval-policy` command-line grammar, which already
//!   lives in `dsh-cli`; this crate supplies the policy vocabulary and the
//!   durable policy record the headless runner applies.

#![forbid(unsafe_code)]

pub mod approval;
pub mod service;
pub mod tools;
pub mod types;

pub use approval::{
    APPROVAL_POLICIES, APPROVAL_TURN_REQUIRED_CODE, APPROVAL_TURN_REQUIRED_MESSAGE, ASK_SENTENCE,
    ApprovalChannel, ApprovalConfig, ApprovalError, ApprovalFailure, ApprovalOutcome,
    ApprovalPolicy, ApprovalRequest, ApprovalService, NEVER_SENTENCE, POLICY_NOTICE_ASK,
    POLICY_NOTICE_NEVER, POLICY_VALIDATION_MESSAGE, switch_notice,
};
pub use service::{QuestionChannel, QuestionService, TimedAnswer};
pub use tools::{
    ASK_USER_QUESTION_TOOL, AskUserConfig, AskUserMode, AskUserQuestionTool,
    HEADER_PARAMETER_DESCRIPTION, ID_PARAMETER_DESCRIPTION, LABEL_PARAMETER_DESCRIPTION,
    LEGACY_DESCRIPTION, MULTI_SELECT_PARAMETER_DESCRIPTION,
    OPTION_DESCRIPTION_PARAMETER_DESCRIPTION, OPTIONS_PARAMETER_DESCRIPTION, PENDING_NOTICE,
    QUESTION_PARAMETER_DESCRIPTION, QUESTIONS_PARAMETER_DESCRIPTION, SKIPPED_ANSWER_GUIDANCE,
    TIMED_DESCRIPTION, TIMED_QUESTIONS_PARAMETER_DESCRIPTION, TimedAskUserQuestionTool,
    pending_value, register_tools, register_tools_with, timed_timeout_description,
};
pub use types::{
    Answer, AnswerItem, ApprovalIntent, ApprovalSubject, Caller, Question, QuestionError,
    QuestionFailure, QuestionIntent, QuestionOption, QuestionRequest, WaitKey,
    answer_batch_problem, codes, late_reply, late_reply_payload, late_reply_source,
    validate_intents,
};
