//! The model-facing `ask_user_question` tool in its blocking and timed forms.
//!
//! Port of `@deepseek-ai/dsh-tool-ask-user`. Exactly one definition is in effect
//! per profile, selected by [`AskUserMode`]: the blocking legacy tool shipped by
//! the presets, or the opt-in timed tool whose foreground wait can release the
//! model while the question stays answerable. Both return the same answer
//! vocabulary as one compact JSON text block.
//!
//! The tool forwards the calling agent and the turn's cancellation to
//! [`QuestionService`]; it owns no state of its own.

use crate::service::{QuestionService, TimedAnswer};
use crate::types::{
    Answer, Caller, Question, QuestionError, QuestionOption, QuestionRequest, WaitKey, codes,
};
use dsh_tools::{Tool, ToolContext, ToolError, ToolOutput, ToolRegistry};
use serde_json::{Value, json};
use std::sync::Arc;

/// The model-facing tool name shared by both definitions.
pub const ASK_USER_QUESTION_TOOL: &str = "ask_user_question";

/// Model-facing meaning of a skipped answer item, shared by both descriptions.
pub const SKIPPED_ANSWER_GUIDANCE: &str = "An answer item with empty selected and no custom means \
                                           the user skipped that question: continue without it, \
                                           do not ask it again, and do not treat the skip as \
                                           permission.";

/// Model-facing description of the blocking legacy tool.
pub const LEGACY_DESCRIPTION: &str = "Ask the user a concise question when you need confirmation, \
                                      a choice, or missing information before proceeding. An \
                                      answer item with empty selected and no custom means the user \
                                      skipped that question: continue without it, do not ask it \
                                      again, and do not treat the skip as permission.";

/// Model-facing description of the timed tool.
pub const TIMED_DESCRIPTION: &str = "Ask brief, direct, self-contained questions about missing \
                                     information, preferences, or decisions. Use user-facing terms; \
                                     assume no knowledge of background work or internal names. Use \
                                     distinct stable question IDs. An answer item with empty \
                                     selected and no custom means the user skipped that question: \
                                     continue without it, do not ask it again, and do not treat the \
                                     skip as permission. A pending result instead means no answer \
                                     batch arrived before the timeout and the user can still \
                                     answer.";

/// Instruction the pending result carries in its `message` field.
///
/// It is a field of the result value rather than prose beside it because the
/// recorded result text is read back as one JSON object.
pub const PENDING_NOTICE: &str = "No answer batch arrived before the timeout. This is pending, \
                                  not a skipped answer. Continue useful independent work. The user \
                                  can still answer; their reply will be a user message identified \
                                  as answer_to_pending_question with this callId and the original \
                                  questions. Do not treat this as permission.";

/// Legacy parameter description of the `questions` array.
pub const QUESTIONS_PARAMETER_DESCRIPTION: &str = "Questions to ask the user before continuing.";
/// Timed parameter description of the `questions` array.
pub const TIMED_QUESTIONS_PARAMETER_DESCRIPTION: &str = "Questions to ask the user.";
/// Parameter description of a question id.
pub const ID_PARAMETER_DESCRIPTION: &str = "Stable id for this question; echoed in the answer.";
/// Parameter description of the question text.
pub const QUESTION_PARAMETER_DESCRIPTION: &str = "The specific question to ask the user.";
/// Parameter description of an optional heading.
pub const HEADER_PARAMETER_DESCRIPTION: &str = "Optional short heading for the question, such as \
                                                \"Confirm\" or \"Choose Mode\".";
/// Parameter description of the optional option list.
pub const OPTIONS_PARAMETER_DESCRIPTION: &str = "Optional choices to show the user. If you \
                                                 recommend one, put it first and append \
                                                 \"(Recommended)\" to that label.";
/// Parameter description of one option label.
pub const LABEL_PARAMETER_DESCRIPTION: &str = "Short user-facing option label.";
/// Parameter description of one option's explanation.
pub const OPTION_DESCRIPTION_PARAMETER_DESCRIPTION: &str =
    "One sentence explaining the tradeoff or impact.";
/// Parameter description of the multi-select flag.
pub const MULTI_SELECT_PARAMETER_DESCRIPTION: &str = "Whether the user may select more than one \
                                                      option. Defaults to false.";

/// Message of a rejected per-call timeout.
pub const TIMEOUT_PARAMETER_MESSAGE: &str =
    "timeout must be -1 or a positive integer up to 2147483 seconds";
/// Message of a timed call without a live calling agent.
pub const TIMED_REQUIRES_LIVE_AGENT_MESSAGE: &str = "timed questions require a live agent";

/// Default `tool-ask-user` row timeout, in seconds.
pub const DEFAULT_TIMEOUT_SECONDS: i64 = 120;
/// Largest accepted per-call timeout, in seconds.
pub const MAX_TIMEOUT_SECONDS: i64 = 2_147_483;

const PENDING_PROPERTY_DESCRIPTION: &str = "True when the foreground wait expired before the user \
                                            submitted an answer batch. The questions remain \
                                            answerable; this is not a skipped answer.";
const PENDING_CALL_ID_DESCRIPTION: &str = "Tool call whose unanswered questions remain pending.";
const PENDING_MESSAGE_DESCRIPTION: &str = "How to continue while the questions stay answerable.";
const TIMED_ANSWERS_DESCRIPTION: &str = "Submitted answer batch with one item per question. A \
                                         skipped question has empty selected and no custom; unlike \
                                         pending, the user has completed the batch.";
const ANSWER_ID_DESCRIPTION: &str = "Stable question id echoed from the request.";
const ANSWER_SELECTED_DESCRIPTION: &str = "Selected option labels. Empty with no custom means the \
                                           user explicitly skipped this question.";
const ANSWER_CUSTOM_DESCRIPTION: &str =
    "Optional free-form answer; omitted for a skipped question.";

/// Which `ask_user_question` definition a profile exposes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AskUserMode {
    /// The blocking tool shipped by the presets.
    Legacy,
    /// The opt-in timed tool.
    Timed,
}

/// The `tool-ask-user` row configuration.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AskUserConfig {
    /// Selected definition.
    pub mode: AskUserMode,
    /// Default foreground wait for timed calls, in seconds; `-1` waits
    /// indefinitely.
    pub timeout: i64,
}

impl Default for AskUserConfig {
    fn default() -> Self {
        Self {
            mode: AskUserMode::Legacy,
            timeout: DEFAULT_TIMEOUT_SECONDS,
        }
    }
}

impl AskUserConfig {
    /// Resolve one plugin row, validating both fields explicitly.
    ///
    /// # Errors
    ///
    /// A mode outside `legacy`/`timed`, or a timeout that is neither `-1` nor
    /// `1..=MAX_TIMEOUT_SECONDS`.
    pub fn resolve(mode: Option<&str>, timeout: Option<i64>) -> Result<Self, String> {
        let mode = match mode {
            None | Some("legacy") => AskUserMode::Legacy,
            Some("timed") => AskUserMode::Timed,
            Some(other) => {
                return Err(format!(
                    "mode must be one of \"legacy\" or \"timed\" (got {})",
                    serde_json::to_string(other).unwrap_or_default()
                ));
            }
        };
        let timeout = timeout.unwrap_or(DEFAULT_TIMEOUT_SECONDS);
        validate_config_timeout(timeout)?;
        Ok(Self { mode, timeout })
    }
}

/// Validate one configured default timeout.
fn validate_config_timeout(timeout: i64) -> Result<(), String> {
    if timeout == -1 || (1..=MAX_TIMEOUT_SECONDS).contains(&timeout) {
        Ok(())
    } else {
        Err(TIMEOUT_PARAMETER_MESSAGE.to_owned())
    }
}

/// The `timeout` parameter description for one configured default.
#[must_use]
pub fn timed_timeout_description(timeout: i64) -> String {
    format!(
        "Wait seconds for the entire batch (default {timeout}); omit unless the user specifies a \
         duration. Use -1 only when an answer is required before proceeding."
    )
}

/// The canonical value of one expired foreground wait.
#[must_use]
pub fn pending_value(call_id: &str) -> Value {
    json!({"pending": true, "callId": call_id, "message": PENDING_NOTICE})
}

fn option_parameter_schema() -> Value {
    json!({
        "type": "object",
        "additionalProperties": true,
        "properties": {
            "label": {
                "type": "string",
                "description": LABEL_PARAMETER_DESCRIPTION,
            },
            "description": {
                "type": "string",
                "description": OPTION_DESCRIPTION_PARAMETER_DESCRIPTION,
            }
        },
        "required": ["label"]
    })
}

fn question_parameter_schema() -> Value {
    json!({
        "type": "object",
        "additionalProperties": true,
        "properties": {
            "id": {"type": "string", "description": ID_PARAMETER_DESCRIPTION},
            "question": {"type": "string", "description": QUESTION_PARAMETER_DESCRIPTION},
            "header": {"type": "string", "description": HEADER_PARAMETER_DESCRIPTION},
            "options": {
                "type": "array",
                "description": OPTIONS_PARAMETER_DESCRIPTION,
                "items": option_parameter_schema(),
            },
            "multi_select": {
                "type": "boolean",
                "description": MULTI_SELECT_PARAMETER_DESCRIPTION,
            }
        },
        "required": ["id", "question"]
    })
}

fn legacy_parameters() -> Value {
    json!({
        "type": "object",
        "properties": {
            "questions": {
                "type": "array",
                "description": QUESTIONS_PARAMETER_DESCRIPTION,
                "items": question_parameter_schema(),
            }
        },
        "required": ["questions"]
    })
}

fn timed_parameters(timeout: i64) -> Value {
    json!({
        "type": "object",
        "properties": {
            "questions": {
                "type": "array",
                "description": TIMED_QUESTIONS_PARAMETER_DESCRIPTION,
                "items": question_parameter_schema(),
            },
            "timeout": {
                "type": "integer",
                "description": timed_timeout_description(timeout),
            }
        },
        "required": ["questions"]
    })
}

fn answer_item_schema() -> Value {
    json!({
        "type": "object",
        "additionalProperties": false,
        "properties": {
            "id": {"type": "string"},
            "selected": {"type": "array", "items": {"type": "string"}},
            "custom": {"type": "string"}
        },
        "required": ["id", "selected"]
    })
}

fn legacy_output_schema() -> Value {
    json!({
        "type": "object",
        "additionalProperties": false,
        "properties": {
            "answers": {
                "type": "array",
                "items": answer_item_schema(),
            }
        },
        "required": ["answers"]
    })
}

fn timed_output_schema() -> Value {
    let mut answer_properties = serde_json::Map::new();
    answer_properties.insert(
        "id".to_owned(),
        json!({"type": "string", "description": ANSWER_ID_DESCRIPTION}),
    );
    answer_properties.insert(
        "selected".to_owned(),
        json!({
            "type": "array",
            "items": {"type": "string"},
            "description": ANSWER_SELECTED_DESCRIPTION,
        }),
    );
    answer_properties.insert(
        "custom".to_owned(),
        json!({"type": "string", "description": ANSWER_CUSTOM_DESCRIPTION}),
    );
    json!({
        "oneOf": [
            {
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "pending": {
                        "type": "boolean",
                        "enum": [true],
                        "description": PENDING_PROPERTY_DESCRIPTION,
                    },
                    "callId": {"type": "string", "description": PENDING_CALL_ID_DESCRIPTION},
                    "message": {"type": "string", "description": PENDING_MESSAGE_DESCRIPTION},
                },
                "required": ["pending", "callId", "message"],
            },
            {
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "answers": {
                        "type": "array",
                        "description": TIMED_ANSWERS_DESCRIPTION,
                        "items": {
                            "type": "object",
                            "additionalProperties": false,
                            "properties": answer_properties,
                            "required": ["id", "selected"],
                        },
                    }
                },
                "required": ["answers"],
            }
        ]
    })
}

/// The `ask_user_question` tool in its blocking legacy form.
pub struct AskUserQuestionTool {
    service: Arc<QuestionService>,
}

impl AskUserQuestionTool {
    /// Build the tool over one question service.
    #[must_use]
    pub fn new(service: Arc<QuestionService>) -> Self {
        Self { service }
    }

    /// The question service this tool asks.
    #[must_use]
    pub fn service(&self) -> &Arc<QuestionService> {
        &self.service
    }
}

/// The `ask_user_question` tool in its opt-in timed form.
pub struct TimedAskUserQuestionTool {
    service: Arc<QuestionService>,
    timeout: i64,
}

impl TimedAskUserQuestionTool {
    /// Build the timed tool with an explicit default wait.
    ///
    /// # Errors
    ///
    /// A timeout that is neither `-1` nor `1..=MAX_TIMEOUT_SECONDS`.
    pub fn with_timeout(service: Arc<QuestionService>, timeout: i64) -> Result<Self, String> {
        validate_config_timeout(timeout)?;
        Ok(Self { service, timeout })
    }

    /// Build the timed tool with the shipped 120-second default.
    ///
    /// # Errors
    ///
    /// Never with the shipped default; kept fallible so callers use one shape.
    pub fn new(service: Arc<QuestionService>) -> Result<Self, String> {
        Self::with_timeout(service, DEFAULT_TIMEOUT_SECONDS)
    }

    /// The configured default foreground wait, in seconds.
    #[must_use]
    pub fn timeout(&self) -> i64 {
        self.timeout
    }

    /// The question service this tool asks.
    #[must_use]
    pub fn service(&self) -> &Arc<QuestionService> {
        &self.service
    }
}

/// Parse one call's `questions` array into the service vocabulary.
fn parse_questions(arguments: &Value) -> Result<Vec<Question>, ToolError> {
    let raw = arguments
        .get("questions")
        .and_then(Value::as_array)
        .ok_or_else(|| {
            ToolError::new(
                codes::INVALID_ARGS,
                "invalid arguments: $.questions must be of type array",
            )
        })?;
    raw.iter()
        .enumerate()
        .map(|(index, item)| parse_question(index, item))
        .collect()
}

fn type_violation(path: &str, kind: &str) -> ToolError {
    ToolError::new(
        codes::INVALID_ARGS,
        format!("invalid arguments: {path} must be of type {kind}"),
    )
}

fn optional_string(item: &Value, field: &str) -> Option<String> {
    item.get(field).and_then(Value::as_str).map(str::to_owned)
}

fn parse_question(index: usize, item: &Value) -> Result<Question, ToolError> {
    let id = item
        .get("id")
        .and_then(Value::as_str)
        .ok_or_else(|| type_violation(&format!("$.questions[{index}].id"), "string"))?;
    let text = item
        .get("question")
        .and_then(Value::as_str)
        .ok_or_else(|| type_violation(&format!("$.questions[{index}].question"), "string"))?;
    let options = match item.get("options") {
        None => None,
        Some(Value::Array(list)) => {
            let mut options = Vec::with_capacity(list.len());
            for (option_index, option) in list.iter().enumerate() {
                let label = option.get("label").and_then(Value::as_str).ok_or_else(|| {
                    type_violation(
                        &format!("$.questions[{index}].options[{option_index}].label"),
                        "string",
                    )
                })?;
                options.push(QuestionOption {
                    label: label.to_owned(),
                    description: optional_string(option, "description"),
                });
            }
            Some(options)
        }
        Some(_) => {
            return Err(type_violation(
                &format!("$.questions[{index}].options"),
                "array",
            ));
        }
    };
    let multi_select = match item.get("multi_select") {
        None => None,
        Some(Value::Bool(value)) => Some(*value),
        Some(_) => {
            return Err(type_violation(
                &format!("$.questions[{index}].multi_select"),
                "boolean",
            ));
        }
    };
    Ok(Question {
        id: id.to_owned(),
        question: text.to_owned(),
        detail: None,
        header: optional_string(item, "header"),
        options,
        multi_select,
        intent: None,
    })
}

/// The caller this execution speaks for.
///
/// A host supplies the agent's session; that is the port's attestation of the
/// exact live caller. An agent identity with no session is passed unattested, so
/// the service reports `CALLER_NOT_LIVE`, the oracle's answer for an agent its
/// registry cannot find.
fn request_caller(context: &ToolContext) -> Option<Caller> {
    if let Some(session) = &context.session {
        let header = session.header();
        return Some(Caller::live(header.id.to_string(), header.origin));
    }
    context.agent_id.as_ref().map(|agent_id| {
        Caller::unattested(
            context
                .session_id
                .clone()
                .unwrap_or_else(|| agent_id.clone()),
        )
    })
}

fn tool_error(error: &QuestionError) -> ToolError {
    ToolError::new(error.code.clone(), error.message.clone())
}

fn answer_output(answer: &Answer) -> ToolOutput {
    let value = answer.to_value();
    let text = serde_json::to_string(&value)
        .unwrap_or_else(|_| crate::types::PROVIDER_ERROR_FALLBACK_MESSAGE.to_owned());
    ToolOutput::new(value, vec![json!({"type": "text", "text": text})])
}

fn pending_output(call_id: &str) -> ToolOutput {
    let value = pending_value(call_id);
    let text = serde_json::to_string(&value).unwrap_or_default();
    ToolOutput::new(value, vec![json!({"type": "text", "text": text})])
}

/// Validate one per-call timeout argument.
fn call_timeout(arguments: &Value, default: i64) -> Result<i64, QuestionError> {
    let Some(raw) = arguments.get("timeout") else {
        return Ok(default);
    };
    raw.as_i64()
        .or_else(|| raw.as_u64().and_then(|value| i64::try_from(value).ok()))
        .filter(|timeout| *timeout == -1 || (1..=MAX_TIMEOUT_SECONDS).contains(timeout))
        .ok_or_else(|| {
            QuestionError::new(
                codes::INVALID_ARGS,
                format!("invalid arguments: {TIMEOUT_PARAMETER_MESSAGE}"),
            )
        })
}

/// Reject repeated question ids within one call.
fn validate_question_ids(questions: &[Question]) -> Result<(), QuestionError> {
    let mut seen = std::collections::HashSet::new();
    for question in questions {
        if !seen.insert(question.id.as_str()) {
            return Err(QuestionError::new(
                codes::INVALID_ARGS,
                format!(
                    "invalid arguments: question id {} must be unique within this call",
                    serde_json::to_string(&question.id).unwrap_or_default()
                ),
            ));
        }
    }
    Ok(())
}

#[async_trait::async_trait]
impl Tool for AskUserQuestionTool {
    fn name(&self) -> &str {
        ASK_USER_QUESTION_TOOL
    }

    fn description(&self) -> &str {
        LEGACY_DESCRIPTION
    }

    fn parameters(&self) -> Value {
        legacy_parameters()
    }

    fn output_schema(&self) -> Value {
        legacy_output_schema()
    }

    async fn execute(
        &self,
        arguments: &Value,
        context: &ToolContext,
    ) -> Result<ToolOutput, ToolError> {
        let questions = parse_questions(arguments)?;
        let request = QuestionRequest {
            questions,
            caller: request_caller(context),
            signal: context.signal.clone(),
            wait: None,
        };
        match self.service.ask(request).await {
            Ok(answer) => Ok(answer_output(&answer)),
            Err(error) => Err(tool_error(&error)),
        }
    }
}

#[async_trait::async_trait]
impl Tool for TimedAskUserQuestionTool {
    fn name(&self) -> &str {
        ASK_USER_QUESTION_TOOL
    }

    fn description(&self) -> &str {
        TIMED_DESCRIPTION
    }

    fn parameters(&self) -> Value {
        timed_parameters(self.timeout)
    }

    fn output_schema(&self) -> Value {
        timed_output_schema()
    }

    async fn execute(
        &self,
        arguments: &Value,
        context: &ToolContext,
    ) -> Result<ToolOutput, ToolError> {
        let questions = parse_questions(arguments)?;
        let timeout = call_timeout(arguments, self.timeout).map_err(|error| tool_error(&error))?;
        validate_question_ids(&questions).map_err(|error| tool_error(&error))?;
        let caller = request_caller(context);
        let request = QuestionRequest {
            questions,
            caller,
            signal: context.signal.clone(),
            wait: None,
        };
        if timeout == -1 {
            // The indefinite form still keys its client card by the tool call, so
            // a UI can reopen a closed panel from that row.
            let request = request.with_wait(WaitKey {
                call_id: context.call_id.clone(),
                timed: false,
            });
            return match self.service.ask(request).await {
                Ok(answer) => Ok(answer_output(&answer)),
                Err(error) => Err(tool_error(&error)),
            };
        }
        if request.caller.is_none() {
            return Err(ToolError::new(
                codes::TOOL_CONTEXT_UNAVAILABLE,
                TIMED_REQUIRES_LIVE_AGENT_MESSAGE,
            ));
        }
        match self
            .service
            .ask_timed(request, &context.call_id, timeout * 1_000)
            .await
        {
            Ok(TimedAnswer::Answer(answer)) => Ok(answer_output(&answer)),
            Ok(TimedAnswer::Pending { call_id }) => Ok(pending_output(&call_id)),
            Err(error) => Err(tool_error(&error)),
        }
    }
}

/// Register the shipped blocking `ask_user_question` tool.
pub fn register_tools(
    registry: &mut ToolRegistry,
    service: Arc<QuestionService>,
) -> Result<(), String> {
    register_tools_with(registry, service, AskUserConfig::default())
}

/// Register the definition one configuration selects.
///
/// # Errors
///
/// A registration failure (a duplicate name or an unsupported schema) or an
/// invalid configured timeout.
pub fn register_tools_with(
    registry: &mut ToolRegistry,
    service: Arc<QuestionService>,
    config: AskUserConfig,
) -> Result<(), String> {
    let registration = match config.mode {
        AskUserMode::Legacy => registry.register(Arc::new(AskUserQuestionTool::new(service))),
        AskUserMode::Timed => {
            let tool = TimedAskUserQuestionTool::with_timeout(service, config.timeout)?;
            registry.register(Arc::new(tool))
        }
    };
    registration.map_err(|error| format!("tool-ask-user: {error}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{Answer, AnswerItem, QuestionFailure};
    use dsh_session::{SessionHandle, SessionHeader, SessionStore};
    use dsh_tools::{ToolCall, ToolExecutionResult, ToolFailure, ToolPipeline, ToolRegistry};
    use dsh_types::SessionId;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio_util::sync::CancellationToken;

    /// One recorded answerer.
    struct RecordingChannel {
        result: Mutex<Option<Result<Answer, QuestionFailure>>>,
        requests: Mutex<Vec<QuestionRequest>>,
        calls: AtomicUsize,
        /// Signals already observed, so a test can prove identity propagation.
        signals: Mutex<Vec<CancellationToken>>,
    }

    impl RecordingChannel {
        fn answer(answers: Vec<AnswerItem>) -> Arc<Self> {
            Self::with(Ok(Answer::new(answers)))
        }

        fn failure(failure: QuestionFailure) -> Arc<Self> {
            Self::with(Err(failure))
        }

        fn with(result: Result<Answer, QuestionFailure>) -> Arc<Self> {
            Arc::new(Self {
                result: Mutex::new(Some(result)),
                requests: Mutex::new(Vec::new()),
                calls: AtomicUsize::new(0),
                signals: Mutex::new(Vec::new()),
            })
        }

        fn requests(&self) -> Vec<QuestionRequest> {
            self.requests.lock().expect("requests").clone()
        }

        fn calls(&self) -> usize {
            self.calls.load(Ordering::SeqCst)
        }
    }

    #[async_trait::async_trait]
    impl crate::service::QuestionChannel for RecordingChannel {
        async fn ask(&self, request: QuestionRequest) -> Result<Answer, QuestionFailure> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            self.requests
                .lock()
                .expect("requests")
                .push(request.clone());
            self.signals
                .lock()
                .expect("signals")
                .push(request.signal.clone());
            self.result
                .lock()
                .expect("result")
                .take()
                .unwrap_or(Err(QuestionFailure::failed("only one answer")))
        }
    }

    fn session(id: &str) -> SessionHandle {
        SessionHandle::new(SessionStore::new(SessionHeader::new(SessionId::new(id), 1)))
    }

    fn context(session: SessionHandle) -> ToolContext {
        let mut context = ToolContext::new("call-1", "/tmp").with_session(session.clone());
        context.session_id = Some(session.header().id.to_string());
        context.agent_id = Some("agent-1".to_owned());
        context
    }

    fn bench(answer: Vec<AnswerItem>) -> (Arc<QuestionService>, Arc<RecordingChannel>) {
        let channel = RecordingChannel::answer(answer);
        (
            Arc::new(QuestionService::with_channel(channel.clone())),
            channel,
        )
    }

    fn rendered(output: &ToolOutput) -> &str {
        output.content[0]["text"].as_str().expect("text")
    }

    fn item(id: &str, selected: &[&str]) -> AnswerItem {
        AnswerItem::new(
            id,
            selected.iter().map(|label| (*label).to_owned()).collect(),
        )
    }

    #[test]
    fn legacy_schema_matches_the_tool_catalog() {
        let tool = AskUserQuestionTool::new(Arc::new(QuestionService::new()));
        assert_eq!(tool.name(), "ask_user_question");
        assert_eq!(
            tool.description(),
            "Ask the user a concise question when you need confirmation, a choice, or missing \
             information before proceeding. An answer item with empty selected and no custom means \
             the user skipped that question: continue without it, do not ask it again, and do not \
             treat the skip as permission."
        );
        assert_eq!(
            tool.parameters(),
            json!({
                "type": "object",
                "properties": {
                    "questions": {
                        "type": "array",
                        "description": "Questions to ask the user before continuing.",
                        "items": {
                            "type": "object",
                            "additionalProperties": true,
                            "properties": {
                                "id": {
                                    "type": "string",
                                    "description": "Stable id for this question; echoed in the answer.",
                                },
                                "question": {
                                    "type": "string",
                                    "description": "The specific question to ask the user.",
                                },
                                "header": {
                                    "type": "string",
                                    "description": "Optional short heading for the question, such as \"Confirm\" or \"Choose Mode\".",
                                },
                                "options": {
                                    "type": "array",
                                    "description": "Optional choices to show the user. If you recommend one, put it first and append \"(Recommended)\" to that label.",
                                    "items": {
                                        "type": "object",
                                        "additionalProperties": true,
                                        "properties": {
                                            "label": {
                                                "type": "string",
                                                "description": "Short user-facing option label.",
                                            },
                                            "description": {
                                                "type": "string",
                                                "description": "One sentence explaining the tradeoff or impact.",
                                            }
                                        },
                                        "required": ["label"]
                                    }
                                },
                                "multi_select": {
                                    "type": "boolean",
                                    "description": "Whether the user may select more than one option. Defaults to false.",
                                }
                            },
                            "required": ["id", "question"]
                        }
                    }
                },
                "required": ["questions"]
            })
        );
        assert_eq!(
            tool.output_schema(),
            json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "answers": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "additionalProperties": false,
                            "properties": {
                                "id": {"type": "string"},
                                "selected": {"type": "array", "items": {"type": "string"}},
                                "custom": {"type": "string"}
                            },
                            "required": ["id", "selected"]
                        }
                    }
                },
                "required": ["answers"]
            })
        );
        // The implicit parameter root stays open, like the oracle's DSL.
        assert!(
            !tool
                .parameters()
                .as_object()
                .expect("root object")
                .contains_key("additionalProperties")
        );
    }

    #[test]
    fn timed_schema_declares_the_wait_parameter() {
        let tool = TimedAskUserQuestionTool::new(Arc::new(QuestionService::new())).expect("tool");
        assert_eq!(tool.name(), "ask_user_question");
        assert_eq!(
            tool.description(),
            "Ask brief, direct, self-contained questions about missing information, preferences, \
             or decisions. Use user-facing terms; assume no knowledge of background work or \
             internal names. Use distinct stable question IDs. An answer item with empty selected \
             and no custom means the user skipped that question: continue without it, do not ask \
             it again, and do not treat the skip as permission. A pending result instead means no \
             answer batch arrived before the timeout and the user can still answer."
        );
        let parameters = tool.parameters();
        assert_eq!(
            parameters["properties"]["questions"]["description"],
            "Questions to ask the user."
        );
        assert_eq!(
            parameters["properties"]["timeout"]["description"],
            "Wait seconds for the entire batch (default 120); omit unless the user specifies a \
             duration. Use -1 only when an answer is required before proceeding."
        );
        assert_eq!(parameters["required"], json!(["questions"]));
        assert_eq!(parameters["properties"]["timeout"]["type"], "integer");
        assert!(
            !parameters
                .as_object()
                .expect("root object")
                .contains_key("additionalProperties")
        );
        assert_eq!(
            tool.output_schema(),
            json!({
                "oneOf": [
                    {
                        "type": "object",
                        "additionalProperties": false,
                        "properties": {
                            "pending": {
                                "type": "boolean",
                                "enum": [true],
                                "description": "True when the foreground wait expired before the user submitted an answer batch. The questions remain answerable; this is not a skipped answer.",
                            },
                            "callId": {
                                "type": "string",
                                "description": "Tool call whose unanswered questions remain pending.",
                            },
                            "message": {
                                "type": "string",
                                "description": "How to continue while the questions stay answerable.",
                            }
                        },
                        "required": ["pending", "callId", "message"]
                    },
                    {
                        "type": "object",
                        "additionalProperties": false,
                        "properties": {
                            "answers": {
                                "type": "array",
                                "description": "Submitted answer batch with one item per question. A skipped question has empty selected and no custom; unlike pending, the user has completed the batch.",
                                "items": {
                                    "type": "object",
                                    "additionalProperties": false,
                                    "properties": {
                                        "id": {
                                            "type": "string",
                                            "description": "Stable question id echoed from the request.",
                                        },
                                        "selected": {
                                            "type": "array",
                                            "items": {"type": "string"},
                                            "description": "Selected option labels. Empty with no custom means the user explicitly skipped this question.",
                                        },
                                        "custom": {
                                            "type": "string",
                                            "description": "Optional free-form answer; omitted for a skipped question.",
                                        }
                                    },
                                    "required": ["id", "selected"]
                                }
                            }
                        },
                        "required": ["answers"]
                    }
                ]
            })
        );
    }

    #[test]
    fn timed_schema_uses_the_configured_default() {
        let tool = TimedAskUserQuestionTool::with_timeout(Arc::new(QuestionService::new()), 45)
            .expect("tool");
        let parameters = tool.parameters();
        assert_eq!(
            parameters["properties"]["timeout"]["description"],
            "Wait seconds for the entire batch (default 45); omit unless the user specifies a \
             duration. Use -1 only when an answer is required before proceeding."
        );
        assert_eq!(tool.timeout(), 45);
    }

    #[test]
    fn the_row_config_resolves_explicitly() {
        assert_eq!(AskUserConfig::default().mode, AskUserMode::Legacy);
        assert_eq!(AskUserConfig::default().timeout, 120);
        assert_eq!(
            AskUserConfig::resolve(None, None).expect("default"),
            AskUserConfig::default()
        );
        assert_eq!(
            AskUserConfig::resolve(Some("timed"), Some(-1))
                .expect("timed")
                .mode,
            AskUserMode::Timed
        );
        assert_eq!(
            AskUserConfig::resolve(Some("bespoke"), None).expect_err("mode"),
            "mode must be one of \"legacy\" or \"timed\" (got \"bespoke\")"
        );
        for timeout in [0, -2, MAX_TIMEOUT_SECONDS + 1] {
            assert_eq!(
                AskUserConfig::resolve(None, Some(timeout)).expect_err("timeout"),
                "timeout must be -1 or a positive integer up to 2147483 seconds"
            );
        }
    }

    #[test]
    fn descriptions_carry_the_skipped_answer_guidance() {
        assert!(LEGACY_DESCRIPTION.ends_with(SKIPPED_ANSWER_GUIDANCE));
        assert!(TIMED_DESCRIPTION.contains(SKIPPED_ANSWER_GUIDANCE));
        assert_eq!(
            SKIPPED_ANSWER_GUIDANCE,
            "An answer item with empty selected and no custom \
                                            means the user skipped that question: continue without \
                                            it, do not ask it again, and do not treat the skip as \
                                            permission."
        );
    }

    #[tokio::test]
    async fn answers_a_single_choice() {
        let (service, channel) = bench(vec![item("pkg", &["pnpm"])]);
        let tool = AskUserQuestionTool::new(service);
        let output = tool
            .execute(
                &json!({"questions": [{
                    "id": "pkg",
                    "question": "Which package manager should I use?",
                    "options": [{"label": "pnpm", "description": "Use pnpm workspaces."}],
                }]}),
                &context(session("s1")),
            )
            .await
            .expect("answer");
        assert_eq!(
            output.value,
            json!({"answers": [{"id": "pkg", "selected": ["pnpm"]}]})
        );
        assert_eq!(
            rendered(&output),
            "{\"answers\":[{\"id\":\"pkg\",\"selected\":[\"pnpm\"]}]}"
        );
        assert_eq!(channel.calls(), 1);
    }

    #[tokio::test]
    async fn projects_custom_answers_and_multi_select_choices() {
        let (service, _channel) = bench(vec![
            AnswerItem::new("targets", vec!["tests".to_owned(), "docs".to_owned()])
                .with_custom("release notes"),
            item("labels-only", &["tests"]),
            AnswerItem::new("notes", Vec::new()).with_custom("ship today"),
            item("optional", &[]),
        ]);
        let tool = AskUserQuestionTool::new(service);
        let output = tool
            .execute(
                &json!({"questions": [
                    {
                        "id": "targets",
                        "question": "What should I update?",
                        "options": [{"label": "tests"}, {"label": "docs"}],
                        "multi_select": true,
                    },
                    {
                        "id": "labels-only",
                        "question": "Which labels should I keep?",
                        "options": [{"label": "tests"}, {"label": "docs"}],
                        "multi_select": true,
                    },
                    {"id": "notes", "question": "Any note?"},
                    {"id": "optional", "question": "Anything else?"},
                ]}),
                &context(session("s1")),
            )
            .await
            .expect("answer");
        assert_eq!(
            rendered(&output),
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

    #[tokio::test]
    async fn a_custom_answer_replaces_a_single_choice() {
        let (service, _channel) =
            bench(vec![AnswerItem::new("pkg", Vec::new()).with_custom("bun")]);
        let tool = AskUserQuestionTool::new(service);
        let output = tool
            .execute(
                &json!({"questions": [{
                    "id": "pkg",
                    "question": "Which package manager?",
                    "options": [{"label": "pnpm (Recommended)"}, {"label": "npm"}],
                }]}),
                &context(session("s1")),
            )
            .await
            .expect("answer");
        assert_eq!(
            rendered(&output),
            "{\"answers\":[{\"id\":\"pkg\",\"selected\":[],\"custom\":\"bun\"}]}"
        );
    }

    #[tokio::test]
    async fn forwards_optional_fields_and_recommended_labels() {
        let (service, channel) = bench(vec![item("pkg", &["pnpm (Recommended)"])]);
        let tool = AskUserQuestionTool::new(service);
        tool.execute(
            &json!({"questions": [{
                "id": "pkg",
                "question": "Which package manager?",
                "header": "Setup",
                "multi_select": false,
                "options": [
                    {"label": "pnpm (Recommended)", "description": "Workspace default."},
                    {"label": "npm"},
                ],
            }]}),
            &context(session("s1")),
        )
        .await
        .expect("answer");
        let request = channel.requests().remove(0);
        assert_eq!(
            request.questions[0].to_value(),
            json!({
                "id": "pkg",
                "question": "Which package manager?",
                "header": "Setup",
                "multiSelect": false,
                "options": [
                    {"label": "pnpm (Recommended)", "description": "Workspace default."},
                    {"label": "npm"},
                ],
            })
        );
        assert!(request.wait.is_none());
        let caller = request.caller.as_ref().expect("caller");
        assert_eq!(caller.session_id, "s1");
        assert!(caller.live);
        assert!(!caller.is_delegated());
    }

    #[tokio::test]
    async fn forwards_the_execution_abort_signal() {
        let (service, channel) = bench(vec![item("continue", &["ok"])]);
        let tool = AskUserQuestionTool::new(service);
        let context = context(session("s1"));
        tool.execute(
            &json!({"questions": [{"id": "continue", "question": "Continue?"}]}),
            &context,
        )
        .await
        .expect("answer");
        let observed = channel.signals.lock().expect("signals").remove(0);
        assert!(!observed.is_cancelled());
        context.signal.cancel();
        assert!(observed.is_cancelled());
    }

    #[tokio::test]
    async fn a_dismissal_fails_the_call() {
        let channel = RecordingChannel::failure(QuestionFailure::Dismissed);
        let tool = AskUserQuestionTool::new(Arc::new(QuestionService::with_channel(channel)));
        let error = tool
            .execute(
                &json!({"questions": [{"id": "continue", "question": "Continue?"}]}),
                &context(session("s1")),
            )
            .await
            .expect_err("dismissed");
        assert_eq!(error.code, "ASK_CANCELLED");
        assert_eq!(error.message, "the user cancelled ask_user_question");
    }

    #[tokio::test]
    async fn an_aborted_request_never_reaches_the_channel() {
        let (service, channel) = bench(vec![item("continue", &["too late"])]);
        let tool = AskUserQuestionTool::new(service);
        let context = context(session("s1"));
        context.signal.cancel();
        let error = tool
            .execute(
                &json!({"questions": [{"id": "continue", "question": "Continue?"}]}),
                &context,
            )
            .await
            .expect_err("aborted");
        assert_eq!(error.code, "ASK_ABORTED");
        assert_eq!(
            error.message,
            "ask_user_question was aborted before the user answered"
        );
        assert_eq!(channel.calls(), 0);
    }

    #[tokio::test]
    async fn no_channel_fails_closed() {
        let tool = AskUserQuestionTool::new(Arc::new(QuestionService::new()));
        let error = tool
            .execute(
                &json!({"questions": [{"id": "continue", "question": "Continue?"}]}),
                &context(session("s1")),
            )
            .await
            .expect_err("no channel");
        assert_eq!(error.code, "NO_PROVIDER");
        assert_eq!(
            error.message,
            "no user-questions answerer accepted the request"
        );
    }

    #[tokio::test]
    async fn rejects_an_empty_question_batch() {
        let (service, channel) = bench(Vec::new());
        let tool = AskUserQuestionTool::new(service);
        let error = tool
            .execute(&json!({"questions": []}), &context(session("s1")))
            .await
            .expect_err("empty");
        assert_eq!(error.code, "EMPTY_QUESTIONS");
        assert_eq!(
            error.message,
            "ask_user_question requires at least one question"
        );
        assert_eq!(channel.calls(), 0);
    }

    #[tokio::test]
    async fn rejects_a_live_subagent() {
        let channel = RecordingChannel::answer(vec![item("continue", &["ok"])]);
        let tool =
            AskUserQuestionTool::new(Arc::new(QuestionService::with_channel(channel.clone())));
        let mut header = SessionHeader::new(SessionId::new("child"), 1);
        header.origin = Some("subagent".to_owned());
        let child = SessionHandle::new(SessionStore::new(header));
        let error = tool
            .execute(
                &json!({"questions": [{"id": "continue", "question": "Continue?"}]}),
                &context(child),
            )
            .await
            .expect_err("delegated");
        assert_eq!(error.code, "DELEGATED_CALLER");
        assert_eq!(
            error.message,
            "human interaction is unavailable while the calling agent is owned by another live \
             agent; include the unresolved question or decision in the child agent's final result"
        );
        assert_eq!(channel.calls(), 0);
    }

    #[tokio::test]
    async fn a_timed_call_keys_its_foreground_wait() {
        let (service, channel) = bench(vec![item("continue", &["yes"])]);
        let tool = TimedAskUserQuestionTool::with_timeout(service, 30).expect("tool");
        let context = context(session("s1"));
        let output = tool
            .execute(
                &json!({"questions": [{"id": "continue", "question": "Continue?"}]}),
                &context,
            )
            .await
            .expect("answer");
        assert_eq!(
            rendered(&output),
            "{\"answers\":[{\"id\":\"continue\",\"selected\":[\"yes\"]}]}"
        );
        let wait = channel.requests().remove(0).wait.expect("wait");
        assert_eq!(wait.call_id, "call-1");
        assert!(wait.timed);
    }

    #[tokio::test]
    async fn a_timed_minus_one_call_keeps_a_keyed_indefinite_wait() {
        let channel = RecordingChannel::answer(vec![item("continue", &["ok"])]);
        let service = Arc::new(QuestionService::with_channel(channel.clone()));
        let tool = TimedAskUserQuestionTool::with_timeout(service, 30).expect("tool");
        let output = tool
            .execute(
                &json!({
                    "questions": [{"id": "continue", "question": "Continue?"}],
                    "timeout": -1,
                }),
                &context(session("s1")),
            )
            .await
            .expect("answer");
        assert_eq!(
            rendered(&output),
            "{\"answers\":[{\"id\":\"continue\",\"selected\":[\"ok\"]}]}"
        );
        let wait = channel.requests().remove(0).wait.expect("wait");
        assert_eq!(wait.call_id, "call-1");
        assert!(!wait.timed);
    }

    #[tokio::test]
    async fn a_timed_call_reports_the_pending_result_at_its_deadline() {
        struct Never;
        #[async_trait::async_trait]
        impl crate::service::QuestionChannel for Never {
            async fn ask(&self, request: QuestionRequest) -> Result<Answer, QuestionFailure> {
                request.signal.cancelled().await;
                Err(QuestionFailure::Aborted)
            }
        }
        let service = Arc::new(QuestionService::with_channel(Arc::new(Never)));
        let tool = TimedAskUserQuestionTool::with_timeout(service, 1).expect("tool");
        let output = tool
            .execute(
                &json!({"questions": [{"id": "continue", "question": "Continue?"}]}),
                &context(session("s1")),
            )
            .await
            .expect("pending");
        assert_eq!(output.value, pending_value("call-1"));
        assert_eq!(
            PENDING_NOTICE,
            "No answer batch arrived before the timeout. This is pending, not a skipped answer. \
             Continue useful independent work. The user can still answer; their reply will be a \
             user message identified as answer_to_pending_question with this callId and the \
             original questions. Do not treat this as permission."
        );
        let text = rendered(&output);
        assert_eq!(
            serde_json::from_str::<Value>(text).expect("one JSON object"),
            output.value
        );
        assert!(text.contains("This is pending, not a skipped answer."));
        assert!(text.contains("Do not treat this as permission."));
    }

    #[tokio::test]
    async fn a_client_countdown_rejection_becomes_the_pending_result() {
        let channel = RecordingChannel::failure(QuestionFailure::TimedOut);
        let service = Arc::new(QuestionService::with_channel(channel));
        let tool = TimedAskUserQuestionTool::with_timeout(service, 45).expect("tool");
        let output = tool
            .execute(
                &json!({"questions": [{"id": "continue", "question": "Continue?"}]}),
                &context(session("s1")),
            )
            .await
            .expect("pending");
        assert_eq!(output.value["pending"], json!(true));
        assert_eq!(output.value["callId"], "call-1");
    }

    #[tokio::test]
    async fn a_timed_dismissal_is_an_error_not_a_pending_result() {
        let channel = RecordingChannel::failure(QuestionFailure::Dismissed);
        let service = Arc::new(QuestionService::with_channel(channel));
        let tool = TimedAskUserQuestionTool::with_timeout(service, 45).expect("tool");
        let error = tool
            .execute(
                &json!({"questions": [{"id": "continue", "question": "Continue?"}]}),
                &context(session("s1")),
            )
            .await
            .expect_err("dismissed");
        assert_eq!(error.code, "ASK_CANCELLED");
        assert_eq!(error.message, "the user cancelled ask_user_question");
    }

    #[tokio::test]
    async fn a_timed_call_rejects_invalid_timeouts() {
        let (service, channel) = bench(vec![item("continue", &["ok"])]);
        let tool = TimedAskUserQuestionTool::with_timeout(service, 30).expect("tool");
        for timeout in [0, -2, MAX_TIMEOUT_SECONDS + 1] {
            let error = tool
                .execute(
                    &json!({
                        "questions": [{"id": "continue", "question": "Continue?"}],
                        "timeout": timeout,
                    }),
                    &context(session("s1")),
                )
                .await
                .expect_err("invalid timeout");
            assert_eq!(error.code, "INVALID_ARGS", "{timeout}");
            assert_eq!(
                error.message,
                "invalid arguments: timeout must be -1 or a positive integer up to 2147483 seconds"
            );
        }
        assert_eq!(channel.calls(), 0);
    }

    #[tokio::test]
    async fn a_timed_call_rejects_duplicate_question_ids() {
        let (service, channel) = bench(vec![item("scope", &["Tools"])]);
        let tool = TimedAskUserQuestionTool::with_timeout(service, 30).expect("tool");
        let error = tool
            .execute(
                &json!({
                    "questions": [
                        {"id": "scope", "question": "Choose a scope."},
                        {"id": "scope", "question": "Confirm the scope."},
                    ],
                    "timeout": -1,
                }),
                &context(session("s1")),
            )
            .await
            .expect_err("duplicate ids");
        assert_eq!(error.code, "INVALID_ARGS");
        assert_eq!(
            error.message,
            "invalid arguments: question id \"scope\" must be unique within this call"
        );
        assert_eq!(channel.calls(), 0);
    }

    #[tokio::test]
    async fn a_timed_call_requires_a_live_agent() {
        let service = Arc::new(QuestionService::new());
        let tool = TimedAskUserQuestionTool::with_timeout(service, 30).expect("tool");
        let error = tool
            .execute(
                &json!({"questions": [{"id": "continue", "question": "Continue?"}]}),
                &ToolContext::new("call-1", "/tmp"),
            )
            .await
            .expect_err("no agent");
        assert_eq!(error.code, "TOOL_CONTEXT_UNAVAILABLE");
        assert_eq!(error.message, "timed questions require a live agent");
    }

    #[test]
    fn registration_exposes_exactly_one_definition() {
        let service = Arc::new(QuestionService::new());
        let mut registry = ToolRegistry::new();
        register_tools(&mut registry, service.clone()).expect("legacy");
        assert_eq!(registry.names(), vec!["ask_user_question"]);
        let tool = registry.get("ask_user_question").expect("registered");
        assert_eq!(tool.description(), LEGACY_DESCRIPTION);

        let mut timed = ToolRegistry::new();
        register_tools_with(
            &mut timed,
            service,
            AskUserConfig {
                mode: AskUserMode::Timed,
                timeout: 45,
            },
        )
        .expect("timed");
        assert_eq!(timed.names(), vec!["ask_user_question"]);
        let tool = timed.get("ask_user_question").expect("registered");
        assert_eq!(tool.description(), TIMED_DESCRIPTION);
        assert_eq!(
            tool.parameters()["properties"]["timeout"]["description"],
            "Wait seconds for the entire batch (default 45); omit unless the user specifies a \
             duration. Use -1 only when an answer is required before proceeding."
        );
    }

    #[tokio::test]
    async fn the_registry_rejects_malformed_arguments_before_execute() {
        let (service, channel) = bench(vec![item("x", &["ok"])]);
        let mut registry = ToolRegistry::new();
        register_tools(&mut registry, service.clone()).expect("legacy");
        let context = context(session("s1"));
        for arguments in [
            json!({"questions": "nope"}),
            json!({"questions": [{"id": "a"}]}),
            json!({"questions": [{"id": "a", "question": "Q?", "options": "no"}]}),
        ] {
            let result = registry
                .execute(
                    ToolCall::new("call-1", "ask_user_question", arguments),
                    &context,
                    &ToolPipeline::default(),
                )
                .await;
            assert!(matches!(
                result,
                ToolExecutionResult::Failure(ToolFailure { error, .. })
                    if error.code == "INVALID_ARGUMENTS"
            ));
        }
        assert_eq!(channel.calls(), 0);

        let mut timed = ToolRegistry::new();
        register_tools_with(
            &mut timed,
            service,
            AskUserConfig {
                mode: AskUserMode::Timed,
                timeout: 30,
            },
        )
        .expect("timed");
        let result = timed
            .execute(
                ToolCall::new(
                    "call-1",
                    "ask_user_question",
                    json!({
                        "questions": [{"id": "a", "question": "Q?"}],
                        "timeout": 1.5,
                    }),
                ),
                &context,
                &ToolPipeline::default(),
            )
            .await;
        assert!(matches!(
            result,
            ToolExecutionResult::Failure(ToolFailure { error, .. })
                if error.code == "INVALID_ARGUMENTS" && error.message.contains("timeout")
                    && error.message.contains("integer")
        ));
        assert_eq!(channel.calls(), 0);
    }
}
