//! Question, answer, intent, and failure vocabulary for human interaction.
//!
//! Port of `@deepseek-ai/dsh-user-questions/src/types.ts` plus the request
//! validation and answer-batch rule the oracle's service definition owns. The
//! vocabulary is the question-form contract only: selectable options plus
//! optional free text.
//!
//! The oracle carries a live `Agent` and `AbortSignal` across its Cordis
//! waterfall. A Rust request carries [`Caller`] and a [`CancellationToken`]
//! instead, so the seam stays free of host types.

use serde_json::{Map, Value, json};
use std::collections::HashSet;
use tokio_util::sync::CancellationToken;

/// Coded failures of the question and approval seams, spelled as the oracle
/// reports them (`UserQuestionError` names and codes).
pub mod codes {
    /// The asking call was cancelled before the user answered.
    pub const ASK_ABORTED: &str = "ASK_ABORTED";
    /// The user dismissed the question.
    pub const ASK_CANCELLED: &str = "ASK_CANCELLED";
    /// A timed foreground wait expired before an answer batch arrived.
    pub const ASK_TIMED_OUT: &str = "ASK_TIMED_OUT";
    /// An answer batch did not name each question of the call exactly once.
    pub const BAD_ANSWER: &str = "BAD_ANSWER";
    /// A presentation intent contradicts its own question.
    pub const BAD_INTENT: &str = "BAD_INTENT";
    /// A foreground wait is not a positive platform-compatible duration.
    pub const BAD_TIMEOUT: &str = "BAD_TIMEOUT";
    /// The supplied caller is not the exact live agent instance.
    pub const CALLER_NOT_LIVE: &str = "CALLER_NOT_LIVE";
    /// The calling agent is owned by another live agent.
    pub const DELEGATED_CALLER: &str = "DELEGATED_CALLER";
    /// The call already owns a foreground wait.
    pub const DUPLICATE_WAIT: &str = "DUPLICATE_WAIT";
    /// The request carried no questions.
    pub const EMPTY_QUESTIONS: &str = "EMPTY_QUESTIONS";
    /// No answerer accepted the request.
    pub const NO_PROVIDER: &str = "NO_PROVIDER";
    /// An answerer failed with a value that is not a coded question error.
    pub const PROVIDER_ERROR: &str = "PROVIDER_ERROR";
    /// A reply to this question is already queued for admission.
    pub const REPLY_QUEUED: &str = "REPLY_QUEUED";
    /// Model arguments violate the tool contract.
    pub const INVALID_ARGS: &str = "INVALID_ARGS";
    /// A tool call has no human-interaction context.
    pub const TOOL_CONTEXT_UNAVAILABLE: &str = "TOOL_CONTEXT_UNAVAILABLE";
}

/// Message of [`codes::ASK_ABORTED`].
pub const ASK_ABORTED_MESSAGE: &str = "ask_user_question was aborted before the user answered";
/// Message of [`codes::ASK_CANCELLED`].
pub const ASK_CANCELLED_MESSAGE: &str = "the user cancelled ask_user_question";
/// Message of [`codes::ASK_TIMED_OUT`].
pub const ASK_TIMED_OUT_MESSAGE: &str = "ask_user_question timed out before the user answered";
/// Message of [`codes::BAD_TIMEOUT`].
pub const BAD_TIMEOUT_MESSAGE: &str = "timeout must fit a positive platform timer";
/// Message of [`codes::CALLER_NOT_LIVE`].
pub const CALLER_NOT_LIVE_MESSAGE: &str =
    "human interaction requires the exact live calling agent when an agent is supplied";
/// Message of [`codes::DELEGATED_CALLER`].
pub const DELEGATED_CALLER_MESSAGE: &str = "human interaction is unavailable while the calling \
                                            agent is owned by another live agent; include the \
                                            unresolved question or decision in the child agent's \
                                            final result";
/// Message of [`codes::DUPLICATE_WAIT`].
pub const DUPLICATE_WAIT_MESSAGE: &str = "the question call already has a foreground wait";
/// Message of [`codes::EMPTY_QUESTIONS`].
pub const EMPTY_QUESTIONS_MESSAGE: &str = "ask_user_question requires at least one question";
/// Message of [`codes::NO_PROVIDER`].
pub const NO_PROVIDER_MESSAGE: &str = "no user-questions answerer accepted the request";
/// Message of [`codes::PROVIDER_ERROR`] when the answerer supplied none.
pub const PROVIDER_ERROR_FALLBACK_MESSAGE: &str =
    "the user-questions answerer failed before the user answered";
/// Message of [`codes::REPLY_QUEUED`].
pub const REPLY_QUEUED_MESSAGE: &str = "a reply is already queued for this question";

/// One selectable answer offered to the user.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QuestionOption {
    /// User-facing label the answer echoes back verbatim.
    pub label: String,
    /// Optional extra context rendered by capable UIs.
    pub description: Option<String>,
}

impl QuestionOption {
    /// Build a labelled option.
    #[must_use]
    pub fn new(label: impl Into<String>) -> Self {
        Self {
            label: label.into(),
            description: None,
        }
    }

    /// Attach the option's one-sentence consequence.
    #[must_use]
    pub fn with_description(mut self, description: impl Into<String>) -> Self {
        self.description = Some(description.into());
        self
    }

    /// Service vocabulary form handed to a presenter.
    #[must_use]
    pub fn to_value(&self) -> Value {
        let mut object = Map::new();
        object.insert("label".to_owned(), Value::String(self.label.clone()));
        if let Some(description) = &self.description {
            object.insert("description".to_owned(), Value::String(description.clone()));
        }
        Value::Object(object)
    }
}

/// Metadata that helps a human recognize an approval subject.
///
/// Never an authorization identity; the caller owns any icon source it admits.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ApprovalSubject {
    /// Subject name shown with the question.
    pub name: String,
    /// Optional icon source the UI may load.
    pub icon: Option<String>,
}

/// The fixed-action approval presentation of one question.
#[derive(Clone, Debug, PartialEq)]
pub struct ApprovalIntent {
    /// Option label granting the scope the caller describes.
    pub approve: String,
    /// Option label refusing the requested access.
    pub reject: String,
    /// Optional persistent grant, offered only when the caller supports it.
    pub always: Option<String>,
    /// Metadata for human recognition.
    pub subject: Option<ApprovalSubject>,
    /// Localized presentation copy, opaque to this crate and never persisted.
    pub display: Option<Value>,
}

impl ApprovalIntent {
    /// The action labels the question's options must cover.
    #[must_use]
    pub fn labels(&self) -> Vec<String> {
        let mut labels = vec![self.approve.clone(), self.reject.clone()];
        if let Some(always) = &self.always {
            labels.push(always.clone());
        }
        labels
    }
}

/// A caller-declared presentation intent.
///
/// Tagged so further intents can be added. A UI that does not know a tag
/// renders the generic option list, and the answer encoding is identical
/// either way: an intent changes presentation only, never the protocol.
#[derive(Clone, Debug, PartialEq)]
pub enum QuestionIntent {
    /// A plan submitted for review; `detail` is the plan markdown.
    PlanReview {
        /// The option label that approves the plan; every other option declines.
        approve: String,
        /// Logged tool invocation whose arguments contain the reviewed plan.
        call_id: Option<String>,
    },
    /// A blocking permission decision with fixed actions and no free-text answer.
    Approval(ApprovalIntent),
}

impl QuestionIntent {
    /// Wire tag of this intent.
    #[must_use]
    pub fn kind(&self) -> &'static str {
        match self {
            Self::PlanReview { .. } => "plan-review",
            Self::Approval(_) => "approval",
        }
    }

    /// Service vocabulary form handed to a presenter.
    #[must_use]
    pub fn to_value(&self) -> Value {
        match self {
            Self::PlanReview { approve, call_id } => {
                let mut object = Map::new();
                object.insert("kind".to_owned(), Value::String("plan-review".to_owned()));
                object.insert("approve".to_owned(), Value::String(approve.clone()));
                if let Some(call_id) = call_id {
                    object.insert("callId".to_owned(), Value::String(call_id.clone()));
                }
                Value::Object(object)
            }
            Self::Approval(intent) => {
                let mut object = Map::new();
                object.insert("kind".to_owned(), Value::String("approval".to_owned()));
                object.insert("approve".to_owned(), Value::String(intent.approve.clone()));
                object.insert("reject".to_owned(), Value::String(intent.reject.clone()));
                if let Some(always) = &intent.always {
                    object.insert("always".to_owned(), Value::String(always.clone()));
                }
                if let Some(subject) = &intent.subject {
                    let mut value = Map::new();
                    value.insert("name".to_owned(), Value::String(subject.name.clone()));
                    if let Some(icon) = &subject.icon {
                        value.insert("icon".to_owned(), Value::String(icon.clone()));
                    }
                    object.insert("subject".to_owned(), Value::Object(value));
                }
                if let Some(display) = &intent.display {
                    object.insert("display".to_owned(), display.clone());
                }
                Value::Object(object)
            }
        }
    }
}

/// One question in a user-questions request.
#[derive(Clone, Debug, PartialEq)]
pub struct Question {
    /// Stable caller-provided id, echoed in the answer.
    pub id: String,
    /// The question to display.
    pub question: String,
    /// Optional supporting detail kept out of option labels.
    pub detail: Option<String>,
    /// Optional short heading or group label.
    pub header: Option<String>,
    /// Optional choices a UI can render as a menu.
    pub options: Option<Vec<QuestionOption>>,
    /// Whether more than one option may be selected; absent means single-select.
    pub multi_select: Option<bool>,
    /// Optional presentation intent.
    pub intent: Option<QuestionIntent>,
}

impl Question {
    /// Build a question with no optional fields.
    #[must_use]
    pub fn new(id: impl Into<String>, question: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            question: question.into(),
            detail: None,
            header: None,
            options: None,
            multi_select: None,
            intent: None,
        }
    }

    /// Attach the reviewed or described detail.
    #[must_use]
    pub fn with_detail(mut self, detail: impl Into<String>) -> Self {
        self.detail = Some(detail.into());
        self
    }

    /// Attach a short heading.
    #[must_use]
    pub fn with_header(mut self, header: impl Into<String>) -> Self {
        self.header = Some(header.into());
        self
    }

    /// Attach selectable options.
    #[must_use]
    pub fn with_options(mut self, options: Vec<QuestionOption>) -> Self {
        self.options = Some(options);
        self
    }

    /// Allow more than one selection.
    #[must_use]
    pub fn with_multi_select(mut self, multi_select: bool) -> Self {
        self.multi_select = Some(multi_select);
        self
    }

    /// Attach a presentation intent.
    #[must_use]
    pub fn with_intent(mut self, intent: QuestionIntent) -> Self {
        self.intent = Some(intent);
        self
    }

    /// Service vocabulary form handed to a presenter or recorded in a late reply.
    #[must_use]
    pub fn to_value(&self) -> Value {
        let mut object = Map::new();
        object.insert("id".to_owned(), Value::String(self.id.clone()));
        object.insert("question".to_owned(), Value::String(self.question.clone()));
        if let Some(detail) = &self.detail {
            object.insert("detail".to_owned(), Value::String(detail.clone()));
        }
        if let Some(header) = &self.header {
            object.insert("header".to_owned(), Value::String(header.clone()));
        }
        if let Some(options) = &self.options {
            object.insert(
                "options".to_owned(),
                Value::Array(options.iter().map(QuestionOption::to_value).collect()),
            );
        }
        if let Some(multi_select) = self.multi_select {
            object.insert("multiSelect".to_owned(), Value::Bool(multi_select));
        }
        Value::Object(object)
    }
}

/// Answer to one question.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AnswerItem {
    /// The answered question id.
    pub id: String,
    /// Selected option labels; may accompany custom text for a multi-select question.
    pub selected: Vec<String>,
    /// Optional free-text answer.
    pub custom: Option<String>,
}

impl AnswerItem {
    /// Build an answer item.
    #[must_use]
    pub fn new(id: impl Into<String>, selected: Vec<String>) -> Self {
        Self {
            id: id.into(),
            selected,
            custom: None,
        }
    }

    /// Attach free-text answer text.
    #[must_use]
    pub fn with_custom(mut self, custom: impl Into<String>) -> Self {
        self.custom = Some(custom.into());
        self
    }

    /// Canonical form: `id`, `selected`, then `custom` when present.
    #[must_use]
    pub fn to_value(&self) -> Value {
        let mut object = Map::new();
        object.insert("id".to_owned(), Value::String(self.id.clone()));
        object.insert(
            "selected".to_owned(),
            Value::Array(
                self.selected
                    .iter()
                    .map(|label| Value::String(label.clone()))
                    .collect(),
            ),
        );
        if let Some(custom) = &self.custom {
            object.insert("custom".to_owned(), Value::String(custom.clone()));
        }
        Value::Object(object)
    }
}

/// The human's complete answer.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Answer {
    /// One item per asked question.
    pub answers: Vec<AnswerItem>,
}

impl Answer {
    /// Build an answer batch.
    #[must_use]
    pub fn new(answers: Vec<AnswerItem>) -> Self {
        Self { answers }
    }

    /// Canonical value the `ask_user_question` tool returns.
    #[must_use]
    pub fn to_value(&self) -> Value {
        json!({"answers": self.answers.iter().map(AnswerItem::to_value).collect::<Vec<_>>()})
    }
}

/// The calling agent, as the host attests it.
///
/// The oracle authenticates the exact live `Agent` instance through its registry
/// and rejects `origin: 'subagent'`. A Rust host attests the caller when it
/// supplies the agent's [`dsh_session::SessionHandle`]; an identity it cannot
/// attest is passed with [`Caller::live`] unset, which the service rejects with
/// `CALLER_NOT_LIVE`, the same failure the oracle returns for an agent it cannot
/// find in its registry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Caller {
    /// Session identity the request speaks for.
    pub session_id: String,
    /// Session origin; `Some("subagent")` marks a delegated caller.
    pub origin: Option<String>,
    /// Whether the host attested this as its exact live caller.
    pub live: bool,
}

impl Caller {
    /// A host-attested live caller.
    #[must_use]
    pub fn live(session_id: impl Into<String>, origin: Option<String>) -> Self {
        Self {
            session_id: session_id.into(),
            origin,
            live: true,
        }
    }

    /// An identity the host could not attest.
    #[must_use]
    pub fn unattested(session_id: impl Into<String>) -> Self {
        Self {
            session_id: session_id.into(),
            origin: None,
            live: false,
        }
    }

    /// Whether the caller is owned by another live agent.
    #[must_use]
    pub fn is_delegated(&self) -> bool {
        self.origin.as_deref() == Some("subagent")
    }
}

/// The tool call a presenter keys its card by.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WaitKey {
    /// Tool call identity.
    pub call_id: String,
    /// True for a foreground wait that requires a client claim.
    pub timed: bool,
}

/// One request for a human answer.
#[derive(Clone, Debug)]
pub struct QuestionRequest {
    /// Questions to display.
    pub questions: Vec<Question>,
    /// Calling agent when the request stands for one.
    pub caller: Option<Caller>,
    /// Cancellation lifetime of the pending request.
    pub signal: CancellationToken,
    /// Tool call a presenter keys this request by; absent for the unkeyed
    /// blocking legacy tool.
    pub wait: Option<WaitKey>,
}

impl QuestionRequest {
    /// Build a request with no caller, no wait, and a fresh cancellation token.
    #[must_use]
    pub fn new(questions: Vec<Question>) -> Self {
        Self {
            questions,
            caller: None,
            signal: CancellationToken::new(),
            wait: None,
        }
    }

    /// Attach the calling agent.
    #[must_use]
    pub fn with_caller(mut self, caller: Caller) -> Self {
        self.caller = Some(caller);
        self
    }

    /// Share one cancellation lifetime.
    #[must_use]
    pub fn with_signal(mut self, signal: CancellationToken) -> Self {
        self.signal = signal;
        self
    }

    /// Key the request by a tool call.
    #[must_use]
    pub fn with_wait(mut self, wait: WaitKey) -> Self {
        self.wait = Some(wait);
        self
    }
}

/// Why an answerer could not produce an answer.
///
/// The variants are the oracle's closed rejection vocabulary. A coded failure
/// outside it keeps its own code ([`QuestionFailure::Coded`]), exactly as the
/// oracle preserves a `HarnessError` raised by an answerer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum QuestionFailure {
    /// The user dismissed the question (`ASK_CANCELLED`).
    Dismissed,
    /// A client's foreground countdown ended (`ASK_TIMED_OUT`).
    TimedOut,
    /// The request's cancellation lifetime ended (`ASK_ABORTED`).
    Aborted,
    /// A coded failure from the answerer, kept verbatim.
    Coded {
        /// Stable machine code.
        code: String,
        /// Human-readable message.
        message: String,
    },
    /// An uncoded answerer failure, reported as `PROVIDER_ERROR`.
    Failed {
        /// The answerer's own message; `None` uses the oracle's fallback text.
        message: Option<String>,
    },
}

impl QuestionFailure {
    /// A coded failure with its own code.
    #[must_use]
    pub fn coded(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self::Coded {
            code: code.into(),
            message: message.into(),
        }
    }

    /// An uncoded answerer failure.
    #[must_use]
    pub fn failed(message: impl Into<String>) -> Self {
        Self::Failed {
            message: Some(message.into()),
        }
    }
}

/// A coded question-seam failure.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{code}: {message}")]
pub struct QuestionError {
    /// Stable machine code.
    pub code: String,
    /// Human-readable, model-facing message.
    pub message: String,
}

impl QuestionError {
    /// Build a coded failure.
    #[must_use]
    pub fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
        }
    }

    /// The oracle's abort diagnostic.
    #[must_use]
    pub fn aborted() -> Self {
        Self::new(codes::ASK_ABORTED, ASK_ABORTED_MESSAGE)
    }

    /// The oracle's dismissal diagnostic.
    #[must_use]
    pub fn cancelled() -> Self {
        Self::new(codes::ASK_CANCELLED, ASK_CANCELLED_MESSAGE)
    }

    /// The oracle's expired-foreground-wait diagnostic.
    #[must_use]
    pub fn timed_out() -> Self {
        Self::new(codes::ASK_TIMED_OUT, ASK_TIMED_OUT_MESSAGE)
    }

    /// The oracle's no-answerer diagnostic.
    #[must_use]
    pub fn no_provider() -> Self {
        Self::new(codes::NO_PROVIDER, NO_PROVIDER_MESSAGE)
    }
}

/// Quote one string the way the oracle's `JSON.stringify` does.
fn quoted(value: &str) -> String {
    serde_json::to_string(value).unwrap_or_else(|_| format!("\"{value}\""))
}

/// Validate every presentation intent against the question that carries it.
///
/// The oracle validates an intent before dispatching any answerer, so a UI can
/// never show an approval whose action labels do not exist or a plan review with
/// no plan. `wait` is the request's tool-call key: an approval must stay a
/// blocking request.
pub fn validate_intents(
    questions: &[Question],
    wait: Option<&WaitKey>,
) -> Result<(), QuestionError> {
    for question in questions {
        let Some(intent) = &question.intent else {
            continue;
        };
        let labels = match intent {
            QuestionIntent::PlanReview { approve, .. } => vec![approve.clone()],
            QuestionIntent::Approval(intent) => intent.labels(),
        };
        let options = question.options.as_deref().unwrap_or_default();
        let unoffered = labels
            .iter()
            .find(|label| !options.iter().any(|option| &option.label == *label));
        if let Some(unoffered) = unoffered {
            let message = match intent {
                QuestionIntent::PlanReview { approve, .. } => format!(
                    "question {} declares intent {} whose approve label {} names none of its \
                     options",
                    question.id,
                    intent.kind(),
                    quoted(approve)
                ),
                QuestionIntent::Approval(_) => format!(
                    "question {} declares intent {} whose action label {} names none of its \
                     options",
                    question.id,
                    intent.kind(),
                    quoted(unoffered)
                ),
            };
            return Err(QuestionError::new(codes::BAD_INTENT, message));
        }
        if question.detail.is_none() {
            let detail = match intent {
                QuestionIntent::Approval(_) => "scope detail it requires",
                QuestionIntent::PlanReview { .. } => "detail it reviews",
            };
            return Err(QuestionError::new(
                codes::BAD_INTENT,
                format!(
                    "question {} declares intent {} without the {detail}",
                    question.id,
                    intent.kind()
                ),
            ));
        }
        if let QuestionIntent::Approval(_) = intent {
            if questions.len() != 1 {
                return Err(QuestionError::new(
                    codes::BAD_INTENT,
                    format!(
                        "approval presentation requires one question; received {}",
                        questions.len()
                    ),
                ));
            }
            if question.multi_select == Some(true) {
                return Err(QuestionError::new(
                    codes::BAD_INTENT,
                    format!(
                        "approval question {} does not support multiSelect",
                        question.id
                    ),
                ));
            }
            if wait.is_some() {
                return Err(QuestionError::new(
                    codes::BAD_INTENT,
                    format!(
                        "approval question {} requires a blocking request without wait",
                        question.id
                    ),
                ));
            }
            if labels.iter().collect::<HashSet<_>>().len() != labels.len() {
                let rendered = serde_json::to_string(&labels).unwrap_or_default();
                return Err(QuestionError::new(
                    codes::BAD_INTENT,
                    format!(
                        "approval question {} requires distinct action labels; received {rendered}",
                        question.id
                    ),
                ));
            }
            if options.len() != labels.len() {
                return Err(QuestionError::new(
                    codes::BAD_INTENT,
                    format!(
                        "approval question {} requires {} options matching its actions; received \
                         {}",
                        question.id,
                        labels.len(),
                        options.len()
                    ),
                ));
            }
        }
    }
    Ok(())
}

/// Check one submitted answer batch against the questions it answers.
///
/// The gateway validates the batch's shape from types; this is the rule only the
/// owner of the asked questions can check before the batch reaches the model:
/// every question id exactly once.
#[must_use]
pub fn answer_batch_problem(
    call_id: &str,
    questions: &[Question],
    answer: &Answer,
) -> Option<QuestionError> {
    let answered: HashSet<&str> = answer.answers.iter().map(|item| item.id.as_str()).collect();
    if answered.len() != answer.answers.len()
        || questions.len() != answer.answers.len()
        || !questions
            .iter()
            .all(|question| answered.contains(question.id.as_str()))
    {
        return Some(QuestionError::new(
            codes::BAD_ANSWER,
            format!(
                "the answer batch for {call_id} must name each of its {} questions exactly once",
                questions.len()
            ),
        ));
    }
    None
}

/// The recorded text of a late answer to a continued question.
///
/// The oracle steers this JSON as a user message so the model can pair the answer
/// with the timed-out call.
#[must_use]
pub fn late_reply_payload(call_id: &str, questions: &[Question], answer: &Answer) -> Value {
    json!({
        "kind": "answer_to_pending_question",
        "tool": crate::tools::ASK_USER_QUESTION_TOOL,
        "callId": call_id,
        "questions": questions.iter().map(Question::to_value).collect::<Vec<_>>(),
        "answers": answer.answers.iter().map(AnswerItem::to_value).collect::<Vec<_>>(),
    })
}

/// The message source that records a late answer's origin.
#[must_use]
pub fn late_reply_source(call_id: &str) -> Value {
    json!({
        "kind": "user-question-reply",
        "callId": call_id,
        "outcome": "answered",
    })
}

/// Build the content blocks and message source of a late answer.
///
/// Admission belongs to the host: the oracle steers this message into the agent
/// inbox, and the admitted `user/message` event is what settles the question in
/// its Session projection.
#[must_use]
pub fn late_reply(call_id: &str, questions: &[Question], answer: &Answer) -> (Vec<Value>, Value) {
    let text = serde_json::to_string(&late_reply_payload(call_id, questions, answer))
        .unwrap_or_else(|_| "{}".to_owned());
    (
        vec![json!({"type": "text", "text": text})],
        late_reply_source(call_id),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn plan_review(approve: &str, detail: bool) -> Question {
        let mut question = Question::new("plan-review", "Approve?")
            .with_options(vec![
                QuestionOption::new("Approve"),
                QuestionOption::new("Keep planning"),
            ])
            .with_intent(QuestionIntent::PlanReview {
                approve: approve.to_owned(),
                call_id: None,
            });
        if detail {
            question = question.with_detail("# Plan");
        }
        question
    }

    fn approval(detail: bool) -> Question {
        let mut question = Question::new("access", "Allow access?")
            .with_options(vec![
                QuestionOption::new("Task"),
                QuestionOption::new("Deny"),
                QuestionOption::new("Always"),
            ])
            .with_intent(QuestionIntent::Approval(ApprovalIntent {
                approve: "Task".to_owned(),
                reject: "Deny".to_owned(),
                always: Some("Always".to_owned()),
                subject: None,
                display: None,
            }));
        if detail {
            question = question.with_detail("Scope of access");
        }
        question
    }

    #[test]
    fn answer_value_omits_absent_custom_and_keeps_the_oracle_order() {
        let answer = Answer::new(vec![
            AnswerItem::new("targets", vec!["tests".to_owned(), "docs".to_owned()])
                .with_custom("release notes"),
            AnswerItem::new("labels-only", vec!["tests".to_owned()]),
            AnswerItem::new("notes", Vec::new()).with_custom("ship today"),
            AnswerItem::new("optional", Vec::new()),
        ]);
        assert_eq!(
            serde_json::to_string(&answer.to_value()).expect("json"),
            concat!(
                "{\"answers\":[",
                "{\"id\":\"targets\",\"selected\":[\"tests\",\"docs\"],\
                 \"custom\":\"release notes\"},",
                "{\"id\":\"labels-only\",\"selected\":[\"tests\"]},",
                "{\"id\":\"notes\",\"selected\":[],\"custom\":\"ship today\"},",
                "{\"id\":\"optional\",\"selected\":[]}",
                "]}"
            )
        );
    }

    #[test]
    fn question_value_uses_the_service_vocabulary() {
        let question = Question::new("pkg", "Which package manager?")
            .with_detail("detail")
            .with_header("Setup")
            .with_options(vec![
                QuestionOption::new("pnpm (Recommended)").with_description("Workspace default."),
                QuestionOption::new("npm"),
            ])
            .with_multi_select(false);
        assert_eq!(
            question.to_value(),
            json!({
                "id": "pkg",
                "question": "Which package manager?",
                "detail": "detail",
                "header": "Setup",
                "options": [
                    {"label": "pnpm (Recommended)", "description": "Workspace default."},
                    {"label": "npm"},
                ],
                "multiSelect": false,
            })
        );
    }

    #[test]
    fn intent_values_carry_their_own_tag() {
        let review = QuestionIntent::PlanReview {
            approve: "Approve".to_owned(),
            call_id: Some("call-1".to_owned()),
        };
        assert_eq!(review.kind(), "plan-review");
        assert_eq!(
            review.to_value(),
            json!({"kind": "plan-review", "approve": "Approve", "callId": "call-1"})
        );

        let approval = QuestionIntent::Approval(ApprovalIntent {
            approve: "Task".to_owned(),
            reject: "Deny".to_owned(),
            always: None,
            subject: Some(ApprovalSubject {
                name: "Terminal".to_owned(),
                icon: None,
            }),
            display: Some(json!({"question": {"en": "Allow?"}})),
        });
        assert_eq!(approval.kind(), "approval");
        assert_eq!(
            approval.to_value(),
            json!({
                "kind": "approval",
                "approve": "Task",
                "reject": "Deny",
                "subject": {"name": "Terminal"},
                "display": {"question": {"en": "Allow?"}},
            })
        );
    }

    #[test]
    fn a_plan_review_intent_must_name_an_offered_approve_label() {
        for options in [Some(vec![QuestionOption::new("Approve")]), None] {
            let mut question = plan_review("Ship it", true);
            question.options = options;
            let error = validate_intents(&[question], None).expect_err("unoffered");
            assert_eq!(error.code, codes::BAD_INTENT);
            assert_eq!(
                error.message,
                "question plan-review declares intent plan-review whose approve label \"Ship it\" \
                 names none of its options"
            );
        }
    }

    #[test]
    fn a_plan_review_intent_requires_the_plan_it_reviews() {
        let error = validate_intents(&[plan_review("Approve", false)], None).expect_err("detail");
        assert_eq!(error.code, codes::BAD_INTENT);
        assert_eq!(
            error.message,
            "question plan-review declares intent plan-review without the detail it reviews"
        );
    }

    #[test]
    fn a_valid_intent_passes_through() {
        let questions = vec![
            Question::new("plain", "Proceed?").with_options(vec![QuestionOption::new("Approve")]),
            plan_review("Approve", true),
        ];
        validate_intents(&questions, None).expect("valid");
    }

    #[test]
    fn approval_actions_are_validated_before_display() {
        let mut unoffered = approval(true);
        unoffered.intent = Some(QuestionIntent::Approval(ApprovalIntent {
            approve: "Unknown".to_owned(),
            reject: "Deny".to_owned(),
            always: None,
            subject: None,
            display: None,
        }));
        let mut duplicate = approval(true);
        duplicate.intent = Some(QuestionIntent::Approval(ApprovalIntent {
            approve: "Task".to_owned(),
            reject: "Deny".to_owned(),
            always: Some("Task".to_owned()),
            subject: None,
            display: None,
        }));
        let mut extra = approval(true);
        extra.options = Some(vec![
            QuestionOption::new("Task"),
            QuestionOption::new("Deny"),
            QuestionOption::new("Always"),
            QuestionOption::new("Something else"),
        ]);
        let timed = (
            vec![approval(true)],
            Some(WaitKey {
                call_id: "call".to_owned(),
                timed: true,
            }),
        );
        let cases: [(&str, Vec<Question>, Option<WaitKey>, &str); 7] = [
            (
                "unoffered",
                vec![unoffered],
                None,
                "question access declares intent approval whose action label \"Unknown\" names \
                 none of its options",
            ),
            (
                "duplicate",
                vec![duplicate],
                None,
                "approval question access requires distinct action labels; received \
                 [\"Task\",\"Deny\",\"Task\"]",
            ),
            (
                "extra",
                vec![extra],
                None,
                "approval question access requires 3 options matching its actions; received 4",
            ),
            (
                "multiple",
                vec![approval(true), approval(true)],
                None,
                "approval presentation requires one question; received 2",
            ),
            (
                "multiselect",
                vec![approval(true).with_multi_select(true)],
                None,
                "approval question access does not support multiSelect",
            ),
            (
                "timed",
                timed.0,
                timed.1,
                "approval question access requires a blocking request without wait",
            ),
            (
                "detail",
                vec![approval(false)],
                None,
                "question access declares intent approval without the scope detail it requires",
            ),
        ];
        for (name, questions, wait, message) in cases {
            let error = validate_intents(&questions, wait.as_ref()).expect_err(name);
            assert_eq!(error.code, codes::BAD_INTENT, "{name}");
            assert_eq!(error.message, message, "{name}");
        }
    }

    #[test]
    fn an_answer_batch_must_name_each_question_exactly_once() {
        let questions = vec![plan_review("Approve", true)];
        let item = |id: &str| AnswerItem::new(id, Vec::new());
        for answers in [
            vec![],
            vec![item("other")],
            vec![item("plan-review"), item("plan-review")],
            vec![item("plan-review"), item("other")],
        ] {
            let error = answer_batch_problem("call-1", &questions, &Answer::new(answers))
                .expect("malformed");
            assert_eq!(error.code, codes::BAD_ANSWER);
            assert_eq!(
                error.message,
                "the answer batch for call-1 must name each of its 1 questions exactly once"
            );
        }
        assert!(
            answer_batch_problem(
                "call-1",
                &questions,
                &Answer::new(vec![item("plan-review")])
            )
            .is_none()
        );
    }

    #[test]
    fn a_late_reply_names_the_call_the_questions_and_the_answers() {
        let questions = vec![
            Question::new("scope", "Which scope?")
                .with_options(vec![QuestionOption::new("Tool only")]),
        ];
        let answer = Answer::new(vec![AnswerItem::new("scope", vec!["Tool only".to_owned()])]);
        assert_eq!(
            late_reply_payload("ask-timed", &questions, &answer),
            json!({
                "kind": "answer_to_pending_question",
                "tool": "ask_user_question",
                "callId": "ask-timed",
                "questions": [{
                    "id": "scope",
                    "question": "Which scope?",
                    "options": [{"label": "Tool only"}],
                }],
                "answers": [{"id": "scope", "selected": ["Tool only"]}],
            })
        );
        let (content, source) = late_reply("ask-timed", &questions, &answer);
        let text = concat!(
            "{\"kind\":\"answer_to_pending_question\",\"tool\":\"ask_user_question\",",
            "\"callId\":\"ask-timed\",",
            "\"questions\":[{\"id\":\"scope\",\"question\":\"Which scope?\",",
            "\"options\":[{\"label\":\"Tool only\"}]}],",
            "\"answers\":[{\"id\":\"scope\",\"selected\":[\"Tool only\"]}]}"
        );
        assert_eq!(content, vec![json!({"type": "text", "text": text})]);
        assert_eq!(
            source,
            json!({"kind": "user-question-reply", "callId": "ask-timed", "outcome": "answered"})
        );
    }

    #[test]
    fn a_caller_knows_when_it_is_delegated() {
        assert!(!Caller::live("s1", None).is_delegated());
        assert!(Caller::live("s1", Some("subagent".to_owned())).is_delegated());
        assert!(!Caller::unattested("s1").live);
    }
}
