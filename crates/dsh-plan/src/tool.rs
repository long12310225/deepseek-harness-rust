//! The `exit_plan_mode` tool and its user-review seam.
//!
//! Port of the exit tool in `@deepseek-ai/dsh-plan-mode/src/index.ts`. The
//! oracle presents the plan through the `ctx.userQuestions` seam and applies the
//! answer: exactly one `Approve` selection approves, any custom text or other
//! selection keeps planning, and a dismissed review concludes the turn. The Rust
//! port has no user-questions service, so the review is an explicit
//! [`PlanReviewer`] seam; when no reviewer is wired the call fails closed with
//! the oracle's own no-channel diagnostic.

use crate::service::PlanMode;
use crate::types::{PlanModeError, PlanModeErrorCode};
use async_trait::async_trait;
use dsh_tools::{Tool, ToolContext, ToolError, ToolOutput};
use serde_json::{Value, json};
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

/// The model-facing tool name.
pub const EXIT_PLAN_MODE: &str = "exit_plan_mode";
/// Model-facing description of the exit tool.
pub const EXIT_DESCRIPTION: &str = "Use only in plan mode. Present your plan for the user's review \
     and, on approval, leave plan mode. The user may approve (carry out the plan from your next \
     step) or keep planning — their feedback comes back in the tool result; revise and present \
     again.";
/// Parameter description of the plan argument.
pub const PLAN_PARAMETER_DESCRIPTION: &str =
    "The complete plan, as markdown, starting with a # heading that names it.";
/// The review question's id, echoed in the answer the tool reads.
pub const REVIEW_ID: &str = "plan-review";
/// The review question's header.
pub const REVIEW_HEADER: &str = "Plan review";
/// The review question text.
pub const REVIEW_QUESTION: &str = "Approve this plan and leave plan mode?";
/// The review question's approve option label.
pub const APPROVE_LABEL: &str = "Approve";
/// The review question's keep-planning option label.
pub const KEEP_PLANNING_LABEL: &str = "Keep planning";
/// Approve option description.
pub const APPROVE_DESCRIPTION: &str =
    "Leave plan mode; the plan is carried out from the next step.";
/// Keep-planning option description.
pub const KEEP_PLANNING_DESCRIPTION: &str = "Stay in plan mode; feedback goes back to the model.";
/// Result text after approval.
pub const APPROVED_TEXT: &str =
    "Plan approved — plan mode exited; carry out the plan starting with your next step.";
/// Result text when the user dismissed the review to reply themselves.
pub const DISMISSED_TEXT: &str =
    "The user dismissed the plan review to reply in their own words; plan mode remains active.";
/// Failure text when plan mode is not committed.
pub const NOT_ACTIVE_MESSAGE: &str = "exit_plan_mode is only available in plan mode";
/// Failure text when the plan does not start with a `#` heading.
pub const INVALID_PLAN_MESSAGE: &str =
    "exit_plan_mode requires a non-empty markdown plan starting with a # heading";
/// Failure text when no review channel exists.
pub const NO_REVIEW_CHANNEL_MESSAGE: &str = "no user-questions channel is available to review \
                                              the plan; ask the user to switch the session mode \
                                              instead";
/// Failure text when the plan-mode service reloaded during the review.
pub const INTERRUPTED_MESSAGE: &str = "the plan-mode service was reloaded while the plan was \
                                       under review; present the plan again";
/// Generic keep-planning text.
pub const KEEP_PLANNING_MESSAGE: &str =
    "The user chose to keep planning; revise the plan and present it again.";

/// One option offered by the review question.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlanReviewOption {
    /// Option label the answer reports.
    pub label: &'static str,
    /// Human-readable consequence.
    pub description: &'static str,
}

/// The complete review request handed to a UI/review provider.
#[derive(Clone, Debug)]
pub struct PlanReviewRequest {
    /// Originating tool-call id, echoed in the presentation intent.
    pub call_id: String,
    /// Calling session identity, when known.
    pub session_id: Option<String>,
    /// Question identity (`plan-review`).
    pub question_id: &'static str,
    /// Question header.
    pub header: &'static str,
    /// Question text.
    pub question: &'static str,
    /// The complete plan markdown.
    pub detail: String,
    /// Offered options.
    pub options: Vec<PlanReviewOption>,
    /// Presentation intent for a capable UI.
    pub intent: Value,
    /// Turn cancellation.
    pub signal: CancellationToken,
}

/// One item of a review answer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlanReviewAnswerItem {
    /// Answer identity; only `plan-review` is read.
    pub id: String,
    /// Selected option labels.
    pub selected: Vec<String>,
    /// Free-text feedback supplied alongside or instead of a selection.
    pub custom: Option<String>,
}

/// One complete review answer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlanReviewAnswer {
    /// One item per asked question.
    pub answers: Vec<PlanReviewAnswerItem>,
}

/// Why a review could not produce an answer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PlanReviewFailure {
    /// The user dismissed the review (the oracle's `ASK_CANCELLED`).
    Dismissed,
    /// The service was reloaded while the review was pending.
    Interrupted,
    /// Any other provider/transport failure.
    Failed {
        /// Stable error code.
        code: String,
        /// Human-readable message.
        message: String,
    },
}

/// The interactive review seam.
#[async_trait]
pub trait PlanReviewer: Send + Sync {
    /// Ask the user to review one plan.
    async fn review(
        &self,
        request: PlanReviewRequest,
    ) -> Result<PlanReviewAnswer, PlanReviewFailure>;
}

/// `exit_plan_mode` tool.
pub struct ExitPlanModeTool {
    mode: Arc<PlanMode>,
    reviewer: Option<Arc<dyn PlanReviewer>>,
}

impl ExitPlanModeTool {
    /// Build the tool with no review channel.
    ///
    /// Calls fail closed with the oracle's no-channel diagnostic; a host with an
    /// interaction service uses [`ExitPlanModeTool::with_reviewer`].
    #[must_use]
    pub fn new(mode: Arc<PlanMode>) -> Self {
        Self {
            mode,
            reviewer: None,
        }
    }

    /// Build the tool with an interactive reviewer.
    #[must_use]
    pub fn with_reviewer(mode: Arc<PlanMode>, reviewer: Arc<dyn PlanReviewer>) -> Self {
        Self {
            mode,
            reviewer: Some(reviewer),
        }
    }

    /// The review request this tool would present for one plan.
    #[must_use]
    pub fn review_request(&self, context: &ToolContext, plan: &str) -> PlanReviewRequest {
        PlanReviewRequest {
            call_id: context.call_id.clone(),
            session_id: context.session_id.clone(),
            question_id: REVIEW_ID,
            header: REVIEW_HEADER,
            question: REVIEW_QUESTION,
            detail: plan.to_owned(),
            options: vec![
                PlanReviewOption {
                    label: APPROVE_LABEL,
                    description: APPROVE_DESCRIPTION,
                },
                PlanReviewOption {
                    label: KEEP_PLANNING_LABEL,
                    description: KEEP_PLANNING_DESCRIPTION,
                },
            ],
            intent: json!({
                "kind": "plan-review",
                "approve": APPROVE_LABEL,
                "callId": context.call_id,
            }),
            signal: context.signal.clone(),
        }
    }
}

fn approved_output() -> ToolOutput {
    ToolOutput::new(
        json!({"approved": true}),
        vec![json!({"type": "text", "text": APPROVED_TEXT})],
    )
}

fn dismissed_output() -> ToolOutput {
    let mut output = ToolOutput::new(
        json!({"approved": false}),
        vec![json!({"type": "text", "text": DISMISSED_TEXT})],
    );
    output.meta = Some(json!({"concludeTurn": true}));
    output
}

/// The title a presentation card uses: the plan's first markdown heading.
#[must_use]
pub fn plan_card_title(plan: &str) -> &str {
    first_heading(plan).unwrap_or("Plan")
}

/// The plan's first markdown heading (any level), or `None` when it has none.
#[must_use]
pub fn first_heading(plan: &str) -> Option<&str> {
    for line in plan.split('\n') {
        let trimmed = line.trim_start();
        let hashes = trimmed
            .chars()
            .take_while(|character| *character == '#')
            .count();
        if !(1..=6).contains(&hashes) {
            continue;
        }
        let rest = &trimmed[hashes..];
        if !rest.chars().next().is_some_and(char::is_whitespace) {
            continue;
        }
        let heading = rest.trim();
        if !heading.is_empty() {
            return Some(heading);
        }
    }
    None
}

/// Whether the plan is non-empty markdown starting with a `#` heading.
#[must_use]
pub fn is_valid_plan(plan: &str) -> bool {
    let trimmed = plan.trim();
    let Some(after_hash) = trimmed.strip_prefix('#') else {
        return false;
    };
    after_hash.starts_with(char::is_whitespace) && !after_hash.trim_start().is_empty()
}

fn text_error(code: &str, message: &str) -> ToolError {
    ToolError::new(code, message)
}

#[async_trait]
impl Tool for ExitPlanModeTool {
    fn name(&self) -> &str {
        EXIT_PLAN_MODE
    }

    fn description(&self) -> &str {
        EXIT_DESCRIPTION
    }

    fn parameters(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "plan": {
                    "type": "string",
                    "description": PLAN_PARAMETER_DESCRIPTION,
                }
            },
            "required": ["plan"]
        })
    }

    fn output_schema(&self) -> Value {
        json!({
            "type": "object",
            "additionalProperties": false,
            "properties": {"approved": {"type": "boolean"}},
            "required": ["approved"]
        })
    }

    async fn execute(
        &self,
        arguments: &Value,
        context: &ToolContext,
    ) -> Result<ToolOutput, ToolError> {
        let Some(session) = context.session.clone() else {
            return Err(text_error(
                "TOOL_CONTEXT_UNAVAILABLE",
                &format!("{EXIT_PLAN_MODE} requires a calling agent"),
            ));
        };
        // Admission outlives plan mode and follows the selected state, so the
        // committed state is what gates a call.
        if !self.mode.logged_active(&session) {
            return Err(text_error(
                PlanModeErrorCode::NotActive.as_str(),
                NOT_ACTIVE_MESSAGE,
            ));
        }
        let plan = arguments
            .get("plan")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if !is_valid_plan(plan) {
            return Err(text_error("INVALID_ARGS", INVALID_PLAN_MESSAGE));
        }
        let Some(reviewer) = &self.reviewer else {
            return Err(text_error(
                "TOOL_CONTEXT_UNAVAILABLE",
                NO_REVIEW_CHANNEL_MESSAGE,
            ));
        };
        let request = self.review_request(context, plan);
        match reviewer.review(request).await {
            Ok(answer) => {
                let items: Vec<&PlanReviewAnswerItem> = answer
                    .answers
                    .iter()
                    .filter(|item| item.id == REVIEW_ID)
                    .collect();
                let item = if items.len() == 1 {
                    Some(items[0])
                } else {
                    None
                };
                let approved = item.is_some_and(|item| {
                    item.selected.len() == 1
                        && item.selected[0] == APPROVE_LABEL
                        && item.custom.is_none()
                });
                if approved {
                    // Keep plan guidance for the rest of this assistant tool
                    // batch; the silent selection is appended at the next
                    // accepted in-turn pre-step.
                    self.mode.queue_silent(&session, false);
                    return Ok(approved_output());
                }
                let feedback = item
                    .and_then(|item| item.custom.clone())
                    .unwrap_or_default();
                let message = if feedback.is_empty() {
                    KEEP_PLANNING_MESSAGE.to_owned()
                } else {
                    format!("The user chose to keep planning; their feedback: {feedback}")
                };
                Err(text_error(
                    PlanModeErrorCode::RevisionRequested.as_str(),
                    &message,
                ))
            }
            Err(PlanReviewFailure::Dismissed) => Ok(dismissed_output()),
            Err(PlanReviewFailure::Interrupted) => Err(text_error(
                PlanModeErrorCode::ReviewInterrupted.as_str(),
                INTERRUPTED_MESSAGE,
            )),
            Err(PlanReviewFailure::Failed { code, message }) => Err(text_error(&code, &message)),
        }
    }
}

/// Read the conclude-turn flag a dismissed review sets.
#[must_use]
pub fn concludes_turn(output: &ToolOutput) -> bool {
    output
        .meta
        .as_ref()
        .and_then(|meta| meta.get("concludeTurn"))
        .and_then(Value::as_bool)
        .unwrap_or(false)
}

/// Read the queued silent exit from the service after an approval.
#[must_use]
pub fn approved_exit_pending(mode: &PlanMode, context: &ToolContext) -> bool {
    context
        .session
        .as_ref()
        .is_some_and(|session| mode.get(session).pending == Some(false))
}

/// Convert one plan-mode error into the tool failure the executor reports.
#[must_use]
pub fn tool_error(error: &PlanModeError) -> ToolError {
    ToolError::new(error.code.as_str(), error.message.clone())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::service::PlanModeConfig;
    use crate::test_support::{commit_plan_mode, open_turn, plan_session};
    use dsh_session::SessionHandle;
    use std::sync::Mutex;

    struct CannedReviewer {
        result: Mutex<Option<Result<PlanReviewAnswer, PlanReviewFailure>>>,
        requests: Mutex<Vec<PlanReviewRequest>>,
    }

    impl CannedReviewer {
        fn answer(answers: Vec<PlanReviewAnswerItem>) -> Arc<Self> {
            Arc::new(Self {
                result: Mutex::new(Some(Ok(PlanReviewAnswer { answers }))),
                requests: Mutex::new(Vec::new()),
            })
        }

        fn failure(failure: PlanReviewFailure) -> Arc<Self> {
            Arc::new(Self {
                result: Mutex::new(Some(Err(failure))),
                requests: Mutex::new(Vec::new()),
            })
        }
    }

    #[async_trait]
    impl PlanReviewer for CannedReviewer {
        async fn review(
            &self,
            request: PlanReviewRequest,
        ) -> Result<PlanReviewAnswer, PlanReviewFailure> {
            self.requests.lock().expect("requests").push(request);
            self.result
                .lock()
                .expect("result")
                .take()
                .expect("one review")
        }
    }

    fn item(selected: &[&str], custom: Option<&str>) -> PlanReviewAnswerItem {
        PlanReviewAnswerItem {
            id: REVIEW_ID.to_owned(),
            selected: selected.iter().map(|label| (*label).to_owned()).collect(),
            custom: custom.map(str::to_owned),
        }
    }

    struct Bench {
        mode: Arc<PlanMode>,
        session: SessionHandle,
        context: ToolContext,
    }

    fn fixture(active: bool) -> Bench {
        let mode = Arc::new(
            PlanMode::new(PlanModeConfig {
                section: "Test plan mode instructions.".to_owned(),
            })
            .expect("config"),
        );
        let session = plan_session();
        if active {
            commit_plan_mode(&session, true, 0);
        }
        open_turn(&session, 1);
        let mut context = ToolContext::new("call-exit-1", "/tmp").with_session(session.clone());
        context.session_id = Some(session.header().id.to_string());
        Bench {
            mode,
            session,
            context,
        }
    }

    fn text(output: &ToolOutput) -> &str {
        output.content[0]["text"].as_str().expect("text")
    }

    #[test]
    fn schema_matches_the_tool_catalog() {
        let bench = fixture(false);
        let tool = ExitPlanModeTool::new(Arc::clone(&bench.mode));
        assert_eq!(tool.name(), "exit_plan_mode");
        assert_eq!(
            tool.description(),
            "Use only in plan mode. Present your plan for the user's review and, on approval, \
             leave plan mode. The user may approve (carry out the plan from your next step) or \
             keep planning — their feedback comes back in the tool result; revise and present \
             again."
        );
        assert_eq!(
            tool.parameters(),
            json!({
                "type": "object",
                "properties": {
                    "plan": {
                        "type": "string",
                        "description": "The complete plan, as markdown, starting with a # heading that names it.",
                    }
                },
                "required": ["plan"]
            })
        );
        assert_eq!(
            tool.output_schema(),
            json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {"approved": {"type": "boolean"}},
                "required": ["approved"]
            })
        );
    }

    #[test]
    fn first_heading_and_plan_validation_match_the_oracle() {
        assert_eq!(
            first_heading("## Fix the flake\n\nsteps"),
            Some("Fix the flake")
        );
        assert_eq!(first_heading("no heading here"), None);
        assert_eq!(plan_card_title("no heading here"), "Plan");
        assert!(is_valid_plan("# Plan"));
        assert!(is_valid_plan("  # Plan  "));
        assert!(is_valid_plan("#\tPlan"));
        assert!(!is_valid_plan(""));
        assert!(!is_valid_plan("do things"));
        assert!(!is_valid_plan("## Fix the flake"));
        assert!(!is_valid_plan("#"));
        assert!(!is_valid_plan("# "));
    }

    #[tokio::test]
    async fn rejects_a_direct_execution_without_a_calling_agent() {
        let bench = fixture(true);
        let tool = ExitPlanModeTool::new(Arc::clone(&bench.mode));
        let error = tool
            .execute(&json!({"plan": "# P"}), &ToolContext::new("direct", "/tmp"))
            .await
            .expect_err("agentless");
        assert_eq!(
            (error.code.as_str(), error.message.as_str()),
            (
                "TOOL_CONTEXT_UNAVAILABLE",
                "exit_plan_mode requires a calling agent"
            )
        );
    }

    #[tokio::test]
    async fn rejects_a_call_outside_plan_mode() {
        let bench = fixture(false);
        let tool = ExitPlanModeTool::new(Arc::clone(&bench.mode));
        let error = tool
            .execute(&json!({"plan": "# P"}), &bench.context)
            .await
            .expect_err("inactive");
        assert_eq!(error.code, "PLAN_NOT_ACTIVE");
        assert_eq!(
            error.message,
            "exit_plan_mode is only available in plan mode"
        );
    }

    #[tokio::test]
    async fn rejects_an_empty_or_headingless_plan_before_the_review() {
        let bench = fixture(true);
        let reviewer = CannedReviewer::answer(vec![item(&["Approve"], None)]);
        let tool = ExitPlanModeTool::with_reviewer(Arc::clone(&bench.mode), reviewer.clone());
        for plan in ["", "do things"] {
            let error = tool
                .execute(&json!({"plan": plan}), &bench.context)
                .await
                .expect_err("invalid plan");
            assert_eq!(error.code, "INVALID_ARGS");
            assert_eq!(
                error.message,
                "exit_plan_mode requires a non-empty markdown plan starting with a # heading"
            );
        }
        assert!(reviewer.requests.lock().expect("requests").is_empty());
        assert!(bench.mode.logged_active(&bench.session));
    }

    #[tokio::test]
    async fn degrades_to_the_manual_exit_without_a_review_channel() {
        let bench = fixture(true);
        let tool = ExitPlanModeTool::new(Arc::clone(&bench.mode));
        let error = tool
            .execute(&json!({"plan": "# P"}), &bench.context)
            .await
            .expect_err("no channel");
        assert_eq!(error.code, "TOOL_CONTEXT_UNAVAILABLE");
        assert_eq!(
            error.message,
            "no user-questions channel is available to review the plan; ask the user to switch \
             the session mode instead"
        );
        assert!(bench.mode.logged_active(&bench.session));
    }

    #[tokio::test]
    async fn approve_records_a_silent_pending_exit() {
        let bench = fixture(true);
        let reviewer = CannedReviewer::answer(vec![item(&["Approve"], None)]);
        let tool = ExitPlanModeTool::with_reviewer(Arc::clone(&bench.mode), reviewer.clone());
        let output = tool
            .execute(&json!({"plan": "# The plan\n\ndo things"}), &bench.context)
            .await
            .expect("approved");
        assert_eq!(output.value, json!({"approved": true}));
        assert_eq!(
            text(&output),
            "Plan approved — plan mode exited; carry out the plan starting with your next step."
        );
        assert!(!concludes_turn(&output));
        // The silent selection lands at the next accepted in-turn pre-step.
        assert_eq!(bench.mode.get(&bench.session).pending, Some(false));
        assert!(bench.mode.logged_active(&bench.session));
        let request = reviewer.requests.lock().expect("requests")[0].clone();
        assert_eq!(request.question_id, "plan-review");
        assert_eq!(request.header, "Plan review");
        assert_eq!(request.question, "Approve this plan and leave plan mode?");
        assert_eq!(request.detail, "# The plan\n\ndo things");
        assert_eq!(
            request
                .options
                .iter()
                .map(|option| option.label)
                .collect::<Vec<_>>(),
            vec!["Approve", "Keep planning"]
        );
        assert_eq!(
            request.intent,
            json!({
                "kind": "plan-review",
                "approve": "Approve",
                "callId": "call-exit-1",
            })
        );
        assert_eq!(bench.mode.on_pre_step(&bench.session).expect("flush"), None);
        assert!(!bench.mode.logged_active(&bench.session));
        assert!(!approved_exit_pending(&bench.mode, &bench.context));
    }

    #[tokio::test]
    async fn keep_planning_returns_the_corrective_error() {
        let bench = fixture(true);
        let reviewer = CannedReviewer::answer(vec![item(
            &["Keep planning"],
            Some("consider the resume path"),
        )]);
        let tool = ExitPlanModeTool::with_reviewer(Arc::clone(&bench.mode), reviewer);
        let error = tool
            .execute(&json!({"plan": "# P"}), &bench.context)
            .await
            .expect_err("keep planning");
        assert_eq!(error.code, "PLAN_REVISION_REQUESTED");
        assert_eq!(
            error.message,
            "The user chose to keep planning; their feedback: consider the resume path"
        );
        assert!(bench.mode.logged_active(&bench.session));

        let bench = fixture(true);
        let reviewer = CannedReviewer::answer(vec![item(&["Keep planning"], None)]);
        let tool = ExitPlanModeTool::with_reviewer(Arc::clone(&bench.mode), reviewer);
        let error = tool
            .execute(&json!({"plan": "# P"}), &bench.context)
            .await
            .expect_err("keep planning");
        assert_eq!(
            error.message,
            "The user chose to keep planning; revise the plan and present it again."
        );
    }

    #[tokio::test]
    async fn custom_text_alone_is_feedback_not_consent() {
        let bench = fixture(true);
        let reviewer = CannedReviewer::answer(vec![item(&[], Some("add tests first"))]);
        let tool = ExitPlanModeTool::with_reviewer(Arc::clone(&bench.mode), reviewer);
        let error = tool
            .execute(&json!({"plan": "# P"}), &bench.context)
            .await
            .expect_err("custom only");
        assert_eq!(error.code, "PLAN_REVISION_REQUESTED");
        assert_eq!(
            error.message,
            "The user chose to keep planning; their feedback: add tests first"
        );
    }

    #[tokio::test]
    async fn requires_exactly_the_single_approve_selection() {
        for answers in [
            vec![item(&["Approve", "Keep planning"], None)],
            vec![item(&["Approve"], Some("change the tests"))],
            vec![item(&["Approve"], None), item(&["Keep planning"], None)],
            vec![],
        ] {
            let bench = fixture(true);
            let reviewer = CannedReviewer::answer(answers);
            let tool = ExitPlanModeTool::with_reviewer(Arc::clone(&bench.mode), reviewer);
            let error = tool
                .execute(&json!({"plan": "# P"}), &bench.context)
                .await
                .expect_err("not consent");
            assert_eq!(error.code, "PLAN_REVISION_REQUESTED");
            assert!(bench.mode.logged_active(&bench.session));
        }
    }

    #[tokio::test]
    async fn a_dismissed_review_concludes_the_turn() {
        let bench = fixture(true);
        let reviewer = CannedReviewer::failure(PlanReviewFailure::Dismissed);
        let tool = ExitPlanModeTool::with_reviewer(Arc::clone(&bench.mode), reviewer);
        let output = tool
            .execute(&json!({"plan": "# P"}), &bench.context)
            .await
            .expect("dismissed");
        assert_eq!(output.value, json!({"approved": false}));
        assert!(concludes_turn(&output));
        assert_eq!(
            text(&output),
            "The user dismissed the plan review to reply in their own words; plan mode remains \
             active."
        );
        assert!(bench.mode.logged_active(&bench.session));
    }

    #[tokio::test]
    async fn an_interrupted_review_fails_the_call() {
        let bench = fixture(true);
        let reviewer = CannedReviewer::failure(PlanReviewFailure::Interrupted);
        let tool = ExitPlanModeTool::with_reviewer(Arc::clone(&bench.mode), reviewer);
        let error = tool
            .execute(&json!({"plan": "# P"}), &bench.context)
            .await
            .expect_err("interrupted");
        assert_eq!(error.code, "PLAN_REVIEW_INTERRUPTED");
        assert_eq!(
            error.message,
            "the plan-mode service was reloaded while the plan was under review; present the \
             plan again"
        );
    }

    #[tokio::test]
    async fn provider_failures_keep_their_own_message() {
        let bench = fixture(true);
        let reviewer = CannedReviewer::failure(PlanReviewFailure::Failed {
            code: "ASK_ABORTED".to_owned(),
            message: "ask_user_question was aborted before the user answered".to_owned(),
        });
        let tool = ExitPlanModeTool::with_reviewer(Arc::clone(&bench.mode), reviewer);
        let error = tool
            .execute(&json!({"plan": "# P"}), &bench.context)
            .await
            .expect_err("provider");
        assert_eq!(error.code, "ASK_ABORTED");
        assert_eq!(
            error.message,
            "ask_user_question was aborted before the user answered"
        );
    }

    #[tokio::test]
    async fn forwards_the_execution_abort_signal() {
        let bench = fixture(true);
        let reviewer = CannedReviewer::answer(vec![item(&["Approve"], None)]);
        let tool = ExitPlanModeTool::with_reviewer(Arc::clone(&bench.mode), reviewer.clone());
        tool.execute(&json!({"plan": "# P"}), &bench.context)
            .await
            .expect("approved");
        let request = reviewer.requests.lock().expect("requests")[0].clone();
        assert!(!request.signal.is_cancelled());
        assert_eq!(request.session_id.as_deref(), Some("plan-session"));
    }

    #[test]
    fn converts_plan_errors_into_tool_failures() {
        let error = PlanModeError::new(PlanModeErrorCode::NotActive, "nope");
        assert_eq!(tool_error(&error).code, "PLAN_NOT_ACTIVE");
    }
}
