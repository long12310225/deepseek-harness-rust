//! Model-facing `get_goal`, `create_goal`, and `update_goal` tools.
//!
//! Port of `@deepseek-ai/dsh-tool-goal`. The tools read and mutate the persisted
//! goal through [`GoalDomain`] and append `goal/change` to the calling agent's
//! session. Authority is execution-time: `create`, `edit`, `pause`, and `resume`
//! require host-attested direct human input in the current top-level turn, while
//! `complete` and `blocked` also accept the exact current goal round.
//!
//! The oracle resolves that authority from live `Agent` state
//! (`ctx.agents.get(..)`, `agent.status`, `ctx.agents.currentInitiator()`,
//! `turnBoundaryOf(..)`). A Rust [`ToolContext`] carries the owning session and
//! agent id but no registry, so the turn half is derived from the session log by
//! the default [`SessionTurnContext`] and the registry half is an explicit seam:
//! hosts that own a live agent registry implement [`GoalToolContext`] and pass
//! it to [`register_goal_tools_with`]. The default implementation documents that
//! an owning session is treated as the live caller.

use crate::prompt::{guidance, render_wrapup_context};
use crate::service::GoalDomain;
use crate::types::{
    CreateGoalRequest, EditGoalRequest, GoalError, GoalId, GoalPhase, GoalRef, GoalView,
    safe_json_integer,
};
use dsh_session::{SessionArtifact, SessionHandle};
use dsh_tools::{Tool, ToolContext, ToolError, ToolOutput, ToolRegistry};
use serde_json::{Map, Value, json};
use std::sync::Arc;

/// Tool name for reading the current goal.
pub const GET_GOAL: &str = "get_goal";
/// Tool name for creating a goal.
pub const CREATE_GOAL: &str = "create_goal";
/// Tool name for updating the current goal.
pub const UPDATE_GOAL: &str = "update_goal";

/// Model-facing description of `get_goal`.
pub const GET_DESCRIPTION: &str = "Read the current session goal, including the id and revision \
     that update_goal requires.";

/// Model-facing description of `create_goal`.
pub const CREATE_DESCRIPTION: &str = "Create a persisted goal that keeps this session working \
     across automatic continuation rounds. Use it when the direct human request is a long-running \
     objective, even if the user did not say \"goal\"; not for single-turn work.";

/// Model-facing description of `update_goal`.
pub const UPDATE_DESCRIPTION: &str = "Update the current goal.";

/// Default minimum admitted goal rounds before the model may self-report `blocked`.
pub const DEFAULT_BLOCKED_AFTER_CONSECUTIVE_ROUNDS: u64 = 3;

const AUTHORITY_REQUIRED: &str = "this goal operation requires a direct human turn on a \
                                  top-level agent";
const COMPLETION_AUTHORITY_REQUIRED: &str =
    "complete and blocked require a direct human turn or the current goal round";
/// The diagnostic a registry-backed authority resolver returns when the caller
/// is not the exact live agent inside its active driver.
pub const DRIVER_REQUIRED_DIAGNOSTIC: &str = "goal tools require the exact live calling agent \
                                              inside its active driver";
const OPEN_TURN_REQUIRED: &str = "goal tools require an open model turn";
const AGENT_REQUIRED: &str = "goal tools require a calling agent";
const INVALID_UPDATE: &str =
    "goal_id must be non-empty and revision must be a positive safe integer";

/// Model policy and hard lower bounds for goal-state updates.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GoalToolsConfig {
    /// Minimum admitted goal rounds before the model may self-report `blocked`.
    pub blocked_after_consecutive_rounds: u64,
}

impl Default for GoalToolsConfig {
    fn default() -> Self {
        Self {
            blocked_after_consecutive_rounds: DEFAULT_BLOCKED_AFTER_CONSECUTIVE_ROUNDS,
        }
    }
}

impl GoalToolsConfig {
    /// Validate direct application of the configuration.
    pub fn resolve(blocked_after_consecutive_rounds: u64) -> Result<Self, String> {
        if !(1..=crate::types::MAX_SAFE_INTEGER).contains(&blocked_after_consecutive_rounds) {
            return Err("blockedAfterConsecutiveRounds must be a positive safe integer".to_owned());
        }
        Ok(Self {
            blocked_after_consecutive_rounds,
        })
    }

    /// The system-prompt guidance this configuration renders.
    #[must_use]
    pub fn guidance(&self) -> String {
        guidance(self.blocked_after_consecutive_rounds)
    }
}

/// Attribution of one goal-sourced user message inside the open turn.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GoalRoundAttribution {
    /// Goal identity carried by the message source.
    pub goal_id: GoalId,
    /// Revision carried by the message source.
    pub revision: u64,
    /// Positive round carried by the message source.
    pub round: u64,
}

/// The authority one calling turn grants, derived from its events.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GoalTurnContext {
    /// Sequence of the open turn's `turn/start`.
    pub open_turn_start: u64,
    /// Whether a host-attested human message arrived in this turn.
    pub direct_human: bool,
    /// Goal-sourced messages accepted in this turn.
    pub goal_rounds: Vec<GoalRoundAttribution>,
}

/// Execution-time authority resolver for the goal tools.
pub trait GoalToolContext: Send + Sync {
    /// Resolve the calling turn's authority from the session log.
    ///
    /// Returns the oracle's structured failures: `GOAL_TOOL_AGENT_REQUIRED` when
    /// there is no calling agent, and `GOAL_TOOL_DRIVER_REQUIRED` when the caller
    /// is not inside an open model turn of its active driver.
    fn turn_context(
        &self,
        context: &ToolContext,
        log: &SessionArtifact,
    ) -> Result<GoalTurnContext, ToolError>;
}

/// The session-derived authority resolver shipped with this crate.
///
/// It implements every check the session log can prove: the calling agent, the
/// open turn, host-attested human input on a non-subagent session, and the
/// attributed goal round. The oracle additionally verifies the exact live agent
/// instance, `agent.status === 'running'`, and `currentInitiator()`; those need
/// the agent registry and are supplied by a host implementation of
/// [`GoalToolContext`].
#[derive(Clone, Copy, Debug, Default)]
pub struct SessionTurnContext;

impl GoalToolContext for SessionTurnContext {
    fn turn_context(
        &self,
        context: &ToolContext,
        log: &SessionArtifact,
    ) -> Result<GoalTurnContext, ToolError> {
        if context.agent_id.is_none() || context.session.is_none() {
            return Err(ToolError::new("GOAL_TOOL_AGENT_REQUIRED", AGENT_REQUIRED));
        }
        let Some(open_turn_start) = open_turn_start(log) else {
            return Err(ToolError::new(
                "GOAL_TOOL_DRIVER_REQUIRED",
                OPEN_TURN_REQUIRED,
            ));
        };
        let mut direct_human = false;
        let mut goal_rounds = Vec::new();
        for event in &log.events {
            if event.seq.get() <= open_turn_start || event.event_type != "user/message" {
                continue;
            }
            let Some(source) = event.data.get("source").and_then(Value::as_object) else {
                continue;
            };
            match source.get("kind").and_then(Value::as_str) {
                Some("user") => direct_human = true,
                Some("goal") => {
                    let goal_id = source
                        .get("goalId")
                        .and_then(Value::as_str)
                        .unwrap_or_default();
                    let revision = source.get("revision").and_then(safe_json_integer);
                    let round = source.get("round").and_then(safe_json_integer);
                    if let (Some(revision), Some(round)) = (revision, round) {
                        goal_rounds.push(GoalRoundAttribution {
                            goal_id: GoalId::new(goal_id),
                            revision,
                            round,
                        });
                    }
                }
                _ => {}
            }
        }
        if log.header.origin.as_deref() == Some("subagent") {
            direct_human = false;
        }
        Ok(GoalTurnContext {
            open_turn_start,
            direct_human,
            goal_rounds,
        })
    }
}

/// The highest `turn/start` that no later `turn/end` closed.
fn open_turn_start(log: &SessionArtifact) -> Option<u64> {
    let mut open = None;
    for event in &log.events {
        match event.event_type.as_str() {
            "turn/start" => open = Some(event.seq.get()),
            "turn/end" => open = None,
            _ => {}
        }
    }
    open
}

/// Hard authority granted to one state-changing call.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GoalCallAuthority {
    /// Host-attested human input in the current top-level turn.
    DirectHuman,
    /// The exact current goal round.
    GoalRound(GoalView),
}

/// Which update verb the model selected.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum UpdateAction {
    Edit,
    Pause,
    Resume,
    Complete,
    Blocked,
}

impl UpdateAction {
    fn parse(value: &str) -> Option<Self> {
        match value {
            "edit" => Some(Self::Edit),
            "pause" => Some(Self::Pause),
            "resume" => Some(Self::Resume),
            "complete" => Some(Self::Complete),
            "blocked" => Some(Self::Blocked),
            _ => None,
        }
    }
}

fn invalid_arguments(message: impl Into<String>) -> ToolError {
    ToolError::new("INVALID_ARGS", message)
}

fn domain_error(error: GoalError) -> ToolError {
    ToolError::new(error.code.as_str(), error.message)
}

fn text_content(text: impl Into<String>) -> Vec<Value> {
    vec![json!({"type": "text", "text": text.into()})]
}

/// The compact goal result shared by all three tools.
#[must_use]
pub fn goal_value(view: Option<&GoalView>) -> Value {
    let Some(view) = view else {
        return json!({"goal": null});
    };
    let mut goal = Map::new();
    goal.insert("id".to_owned(), Value::String(view.id().to_string()));
    goal.insert("revision".to_owned(), json!(view.revision()));
    goal.insert(
        "objective".to_owned(),
        Value::String(view.objective().to_owned()),
    );
    goal.insert(
        "phase".to_owned(),
        Value::String(view.phase().as_str().to_owned()),
    );
    goal.insert("roundsStarted".to_owned(), json!(view.rounds_started));
    goal.insert("maxGoalRounds".to_owned(), json!(view.max_goal_rounds()));
    if let Some(reason) = view.blocked_reason() {
        goal.insert("blockedReason".to_owned(), reason.to_value());
    }
    json!({
        "goal": Value::Object(goal),
        "activation": view.activation.as_str(),
    })
}

fn goal_value_schema() -> Value {
    json!({
        "oneOf": [
            {
                "type": "object",
                "additionalProperties": false,
                "properties": {"goal": {"type": "null"}},
                "required": ["goal"]
            },
            {
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "goal": {
                        "type": "object",
                        "additionalProperties": false,
                        "properties": {
                            "id": {"type": "string"},
                            "revision": {"type": "integer"},
                            "objective": {"type": "string"},
                            "phase": {
                                "type": "string",
                                "enum": ["active", "paused", "blocked", "complete"]
                            },
                            "roundsStarted": {"type": "integer"},
                            "maxGoalRounds": {"type": "integer"},
                            "blockedReason": {
                                "type": "object",
                                "additionalProperties": false,
                                "properties": {
                                    "code": {"type": "string"},
                                    "message": {"type": "string"}
                                },
                                "required": ["code", "message"]
                            }
                        },
                        "required": [
                            "id", "revision", "objective", "phase", "roundsStarted",
                            "maxGoalRounds"
                        ]
                    },
                    "activation": {"type": "string", "enum": ["armed", "disarmed"]}
                },
                "required": ["goal", "activation"]
            }
        ]
    })
}

/// Build an implicit open object parameter root, matching `defineTool`'s compile.
fn parameters(properties: &[(&str, Value)], required: &[&str]) -> Value {
    let mut property_map = Map::new();
    for (name, schema) in properties {
        property_map.insert((*name).to_owned(), schema.clone());
    }
    let mut object = Map::new();
    object.insert("type".to_owned(), Value::String("object".to_owned()));
    object.insert("properties".to_owned(), Value::Object(property_map));
    if !required.is_empty() {
        object.insert(
            "required".to_owned(),
            Value::Array(
                required
                    .iter()
                    .map(|name| Value::String((*name).to_owned()))
                    .collect(),
            ),
        );
    }
    Value::Object(object)
}

fn get_parameters() -> Value {
    parameters(&[], &[])
}

fn create_parameters() -> Value {
    parameters(
        &[
            (
                "objective",
                json!({
                    "type": "string",
                    "description": "The concrete completion objective inferred from the direct human request.",
                }),
            ),
            (
                "max_goal_rounds",
                json!({
                    "type": "number",
                    "description": "Optional positive safe-integer limit on automatic continuation rounds.",
                }),
            ),
        ],
        &["objective"],
    )
}

fn update_parameters() -> Value {
    parameters(
        &[
            (
                "goal_id",
                json!({"type": "string", "description": "Exact id returned by get_goal."}),
            ),
            (
                "revision",
                json!({
                    "type": "number",
                    "description": "Exact positive revision returned by get_goal.",
                }),
            ),
            (
                "action",
                json!({
                    "type": "string",
                    "enum": ["edit", "pause", "resume", "complete", "blocked"],
                    "description": "edit, pause, and resume require a direct top-level human request. complete and blocked are also allowed during an automatic continuation of this goal; blocked is rejected before the configured minimum round count.",
                }),
            ),
            (
                "objective",
                json!({"type": "string", "description": "Replacement objective; valid only with action edit."}),
            ),
            (
                "max_goal_rounds",
                json!({"type": "number", "description": "Replacement cap; valid only with action edit."}),
            ),
            (
                "blocked_reason",
                json!({
                    "type": "string",
                    "description": "Required only with action blocked: the concrete condition that persisted across rounds and blocks progress.",
                }),
            ),
        ],
        &["goal_id", "revision", "action"],
    )
}

fn goal_output(value: Value) -> ToolOutput {
    let text = serde_json::to_string(&value).unwrap_or_else(|_| "{}".to_owned());
    ToolOutput::new(value, text_content(text))
}

/// Build the exact compare-and-set ref from model arguments.
fn goal_ref_from_args(arguments: &Value) -> Result<GoalRef, ToolError> {
    let goal_id = arguments
        .get("goal_id")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let revision = arguments
        .get("revision")
        .and_then(safe_json_integer)
        .filter(|revision| *revision >= 1);
    if goal_id.is_empty() || goal_id != goal_id.trim() || revision.is_none() {
        return Err(ToolError::new("GOAL_TOOL_INVALID_UPDATE", INVALID_UPDATE));
    }
    Ok(GoalRef::new(goal_id, revision.expect("checked")))
}

/// Resolve one optional text argument, rejecting a present non-string value.
fn optional_text(arguments: &Value, field: &str) -> Result<Option<String>, ToolError> {
    match arguments.get(field) {
        None => Ok(None),
        Some(Value::String(text)) if text.is_empty() => Ok(None),
        Some(Value::String(text)) => Ok(Some(text.clone())),
        Some(_) => Err(invalid_arguments(format!("{field} must be a string"))),
    }
}

/// Resolve the create cap: zero is a value, not an omission.
fn create_rounds(arguments: &Value) -> Result<Option<u64>, ToolError> {
    let Some(value) = arguments.get("max_goal_rounds") else {
        return Ok(None);
    };
    match safe_json_integer(value).filter(|rounds| *rounds >= 1) {
        Some(rounds) => Ok(Some(rounds)),
        None => Err(ToolError::new(
            "GOAL_INVALID_MAX_ROUNDS",
            "maxGoalRounds must be a positive safe integer",
        )),
    }
}

/// Resolve the edit cap: an exact zero counts as omitted.
fn edit_rounds(arguments: &Value) -> Result<Option<u64>, ToolError> {
    let Some(value) = arguments.get("max_goal_rounds") else {
        return Ok(None);
    };
    match safe_json_integer(value) {
        Some(0) => Ok(None),
        Some(rounds) => Ok(Some(rounds)),
        None => Err(ToolError::new(
            "GOAL_INVALID_MAX_ROUNDS",
            "maxGoalRounds must be a positive safe integer",
        )),
    }
}

/// The shared state behind the three goal tools.
struct GoalToolSet {
    domain: Arc<GoalDomain>,
    context: Arc<dyn GoalToolContext>,
    config: GoalToolsConfig,
}

impl GoalToolSet {
    fn session(&self, context: &ToolContext) -> Result<SessionHandle, ToolError> {
        context
            .session
            .clone()
            .ok_or_else(|| ToolError::new("GOAL_TOOL_AGENT_REQUIRED", AGENT_REQUIRED))
    }

    fn turn(&self, context: &ToolContext) -> Result<(SessionHandle, GoalTurnContext), ToolError> {
        let session = self.session(context)?;
        let log = session.snapshot();
        let turn = self.context.turn_context(context, &log)?;
        Ok((session, turn))
    }

    fn require_direct_human(turn: &GoalTurnContext) -> Result<(), ToolError> {
        if turn.direct_human {
            return Ok(());
        }
        Err(ToolError::new(
            "GOAL_TOOL_AUTHORITY_REQUIRED",
            AUTHORITY_REQUIRED,
        ))
    }

    fn completion_authority(
        &self,
        session: &SessionHandle,
        turn: &GoalTurnContext,
    ) -> Result<GoalCallAuthority, ToolError> {
        if turn.direct_human {
            return Ok(GoalCallAuthority::DirectHuman);
        }
        let goal = self.domain.get(session).map_err(domain_error)?;
        if let Some(goal) = goal {
            let matching = turn.goal_rounds.iter().any(|attribution| {
                attribution.goal_id == *goal.id()
                    && attribution.revision == goal.revision()
                    && attribution.round == goal.rounds_started
            });
            if matching {
                return Ok(GoalCallAuthority::GoalRound(goal));
            }
        }
        Err(ToolError::new(
            "GOAL_TOOL_AUTHORITY_REQUIRED",
            COMPLETION_AUTHORITY_REQUIRED,
        ))
    }
}

/// `get_goal` tool.
pub struct GetGoalTool {
    set: Arc<GoalToolSet>,
}

impl GetGoalTool {
    /// Build the tool over one goal domain.
    #[must_use]
    pub fn new(domain: Arc<GoalDomain>) -> Self {
        Self::with_context(domain, Arc::new(SessionTurnContext))
    }

    /// Build the tool with an explicit authority resolver.
    #[must_use]
    pub fn with_context(domain: Arc<GoalDomain>, context: Arc<dyn GoalToolContext>) -> Self {
        Self {
            set: Arc::new(GoalToolSet {
                domain,
                context,
                config: GoalToolsConfig::default(),
            }),
        }
    }
}

#[async_trait::async_trait]
impl Tool for GetGoalTool {
    fn name(&self) -> &str {
        GET_GOAL
    }

    fn description(&self) -> &str {
        GET_DESCRIPTION
    }

    fn parameters(&self) -> Value {
        get_parameters()
    }

    fn output_schema(&self) -> Value {
        goal_value_schema()
    }

    async fn execute(
        &self,
        _arguments: &Value,
        context: &ToolContext,
    ) -> Result<ToolOutput, ToolError> {
        let (session, _turn) = self.set.turn(context)?;
        let goal = self.set.domain.get(&session).map_err(domain_error)?;
        Ok(goal_output(goal_value(goal.as_ref())))
    }
}

/// `create_goal` tool.
pub struct CreateGoalTool {
    set: Arc<GoalToolSet>,
}

impl CreateGoalTool {
    /// Build the tool over one goal domain.
    #[must_use]
    pub fn new(domain: Arc<GoalDomain>) -> Self {
        Self::with_context(domain, Arc::new(SessionTurnContext))
    }

    /// Build the tool with an explicit authority resolver.
    #[must_use]
    pub fn with_context(domain: Arc<GoalDomain>, context: Arc<dyn GoalToolContext>) -> Self {
        Self {
            set: Arc::new(GoalToolSet {
                domain,
                context,
                config: GoalToolsConfig::default(),
            }),
        }
    }
}

#[async_trait::async_trait]
impl Tool for CreateGoalTool {
    fn name(&self) -> &str {
        CREATE_GOAL
    }

    fn description(&self) -> &str {
        CREATE_DESCRIPTION
    }

    fn parameters(&self) -> Value {
        create_parameters()
    }

    fn output_schema(&self) -> Value {
        goal_value_schema()
    }

    async fn execute(
        &self,
        arguments: &Value,
        context: &ToolContext,
    ) -> Result<ToolOutput, ToolError> {
        let (session, turn) = self.set.turn(context)?;
        GoalToolSet::require_direct_human(&turn)?;
        let objective = arguments
            .get("objective")
            .and_then(Value::as_str)
            .ok_or_else(|| invalid_arguments("objective must be a string"))?;
        let goal = self
            .set
            .domain
            .create(
                &session,
                CreateGoalRequest {
                    objective: objective.to_owned(),
                    max_goal_rounds: create_rounds(arguments)?,
                },
            )
            .map_err(domain_error)?;
        Ok(goal_output(goal_value(Some(&goal))))
    }
}

/// `update_goal` tool.
pub struct UpdateGoalTool {
    set: Arc<GoalToolSet>,
}

impl UpdateGoalTool {
    /// Build the tool over one goal domain.
    #[must_use]
    pub fn new(domain: Arc<GoalDomain>) -> Self {
        Self::with_config(domain, GoalToolsConfig::default())
    }

    /// Build the tool with an explicit blocked threshold.
    #[must_use]
    pub fn with_config(domain: Arc<GoalDomain>, config: GoalToolsConfig) -> Self {
        Self::with_context_config(domain, config, Arc::new(SessionTurnContext))
    }

    /// Build the tool with explicit policy and authority.
    #[must_use]
    pub fn with_context_config(
        domain: Arc<GoalDomain>,
        config: GoalToolsConfig,
        context: Arc<dyn GoalToolContext>,
    ) -> Self {
        Self {
            set: Arc::new(GoalToolSet {
                domain,
                context,
                config,
            }),
        }
    }

    fn edit(
        &self,
        session: &SessionHandle,
        reference: &GoalRef,
        arguments: &Value,
    ) -> Result<ToolOutput, ToolError> {
        let goal = self
            .set
            .domain
            .edit(
                session,
                reference,
                EditGoalRequest {
                    objective: optional_text(arguments, "objective")?,
                    max_goal_rounds: edit_rounds(arguments)?,
                },
            )
            .map_err(domain_error)?;
        Ok(goal_output(goal_value(Some(&goal))))
    }
}

#[async_trait::async_trait]
impl Tool for UpdateGoalTool {
    fn name(&self) -> &str {
        UPDATE_GOAL
    }

    fn description(&self) -> &str {
        UPDATE_DESCRIPTION
    }

    fn parameters(&self) -> Value {
        update_parameters()
    }

    fn output_schema(&self) -> Value {
        goal_value_schema()
    }

    async fn execute(
        &self,
        arguments: &Value,
        context: &ToolContext,
    ) -> Result<ToolOutput, ToolError> {
        let (session, turn) = self.set.turn(context)?;
        let reference = goal_ref_from_args(arguments)?;
        let action = arguments
            .get("action")
            .and_then(Value::as_str)
            .and_then(UpdateAction::parse)
            .ok_or_else(|| {
                invalid_arguments("action must be one of edit, pause, resume, complete, blocked")
            })?;
        match action {
            UpdateAction::Edit => {
                GoalToolSet::require_direct_human(&turn)?;
                self.edit(&session, &reference, arguments)
            }
            UpdateAction::Pause | UpdateAction::Resume => {
                GoalToolSet::require_direct_human(&turn)?;
                if action == UpdateAction::Resume {
                    let current = self.set.domain.get(&session).map_err(domain_error)?;
                    let paused = current.is_some_and(|current| {
                        *current.id() == reference.id
                            && current.revision() == reference.revision
                            && current.phase() == GoalPhase::Paused
                    });
                    if paused {
                        return Err(ToolError::new(
                            "GOAL_TOOL_RESUME_PAUSED",
                            "the model cannot resume a paused goal; the user must resume it",
                        ));
                    }
                }
                let goal = if action == UpdateAction::Pause {
                    self.set.domain.pause(&session, &reference)
                } else {
                    self.set.domain.resume(&session, &reference)
                }
                .map_err(domain_error)?;
                Ok(goal_output(goal_value(Some(&goal))))
            }
            UpdateAction::Complete | UpdateAction::Blocked => {
                let authority = self.set.completion_authority(&session, &turn)?;
                let blocked_reason = if action == UpdateAction::Blocked {
                    optional_text(arguments, "blocked_reason")?.unwrap_or_default()
                } else {
                    String::new()
                };
                if action == UpdateAction::Blocked && blocked_reason.trim().is_empty() {
                    return Err(ToolError::new(
                        "GOAL_TOOL_INVALID_UPDATE",
                        "blocked_reason is required with action blocked",
                    ));
                }
                match (&authority, action) {
                    (GoalCallAuthority::GoalRound(current), UpdateAction::Blocked)
                        if current.rounds_started
                            < self.set.config.blocked_after_consecutive_rounds =>
                    {
                        return Err(ToolError::new(
                            "GOAL_TOOL_BLOCK_THRESHOLD",
                            format!(
                                "blocked requires at least {} consecutive goal rounds; current \
                                 round is {}",
                                self.set.config.blocked_after_consecutive_rounds,
                                current.rounds_started
                            ),
                        ));
                    }
                    _ => {}
                }
                let goal = if action == UpdateAction::Complete {
                    self.set.domain.complete(&session, &reference)
                } else {
                    self.set
                        .domain
                        .block(&session, &reference, "model-reported", &blocked_reason)
                }
                .map_err(domain_error)?;
                let mut output = goal_output(goal_value(Some(&goal)));
                if matches!(authority, GoalCallAuthority::GoalRound(_)) {
                    let action_label = if action == UpdateAction::Complete {
                        "complete"
                    } else {
                        "blocked"
                    };
                    let context_content = if action == UpdateAction::Complete {
                        render_wrapup_context(goal.objective(), None)
                    } else {
                        render_wrapup_context(goal.objective(), Some(&blocked_reason))
                    };
                    output.meta = Some(json!({
                        "additionalContexts": [{
                            "content": context_content,
                            "source": {
                                "kind": "tool-goal",
                                "form": "notice",
                                "summary": format!("{action_label}: {}", goal.objective()),
                            },
                        }],
                    }));
                }
                Ok(output)
            }
        }
    }
}

/// Register all three goal tools over one domain.
pub fn register_goal_tools(
    registry: &mut ToolRegistry,
    domain: Arc<GoalDomain>,
) -> Result<(), String> {
    register_goal_tools_with(
        registry,
        domain,
        GoalToolsConfig::default(),
        Arc::new(SessionTurnContext),
    )
}

/// Register all three goal tools with explicit policy and authority.
pub fn register_goal_tools_with(
    registry: &mut ToolRegistry,
    domain: Arc<GoalDomain>,
    config: GoalToolsConfig,
    context: Arc<dyn GoalToolContext>,
) -> Result<(), String> {
    registry.register(Arc::new(GetGoalTool::with_context(
        domain.clone(),
        context.clone(),
    )))?;
    registry.register(Arc::new(CreateGoalTool::with_context(
        domain.clone(),
        context.clone(),
    )))?;
    registry.register(Arc::new(UpdateGoalTool::with_context_config(
        domain, config, context,
    )))?;
    Ok(())
}

/// Read the deferred model context one successful autonomous update produced.
#[must_use]
pub fn deferred_context(output: &ToolOutput) -> Option<&Value> {
    output.meta.as_ref()?.get("additionalContexts")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::service::FixedClock;
    use crate::test_support::{
        append_goal_round_message, append_human_message, goal_session, open_turn,
    };
    use dsh_tools::ToolRegistry;

    struct Bench {
        domain: Arc<GoalDomain>,
        session: SessionHandle,
        context: ToolContext,
        get: GetGoalTool,
        create: CreateGoalTool,
        update: UpdateGoalTool,
    }

    fn bench() -> Bench {
        let clock = Arc::new(FixedClock::new(1_700_000_000_000));
        let domain = Arc::new(GoalDomain::new().with_clock(clock));
        let session = goal_session();
        let mut context = ToolContext::new("call-1", "/tmp").with_session(session.clone());
        context.agent_id = Some("goal-session".to_owned());
        context.session_id = Some("goal-session".to_owned());
        let get = GetGoalTool::new(Arc::clone(&domain));
        let create = CreateGoalTool::new(Arc::clone(&domain));
        let update = UpdateGoalTool::new(Arc::clone(&domain));
        Bench {
            domain,
            session,
            context,
            get,
            create,
            update,
        }
    }

    fn text(output: &ToolOutput) -> &str {
        output.content[0]["text"].as_str().expect("text content")
    }

    fn code(error: &ToolError) -> (String, String) {
        (error.code.clone(), error.message.clone())
    }

    fn open_human_turn(bench: &Bench) {
        open_turn(&bench.session, 1);
        append_human_message(&bench.session, "m1");
    }

    fn open_goal_turn(bench: &Bench, round: u64) {
        let goal = bench
            .domain
            .get(&bench.session)
            .expect("get")
            .expect("goal");
        open_turn(&bench.session, round);
        append_goal_round_message(&bench.session, &goal.goal_ref(), round);
    }

    async fn create_goal(bench: &Bench, arguments: Value) -> Value {
        let output = bench
            .create
            .execute(&arguments, &bench.context)
            .await
            .expect("create");
        output.value.clone()
    }

    #[test]
    fn registers_three_exclusive_tools_with_the_oracle_schemas() {
        let mut registry = ToolRegistry::new();
        let domain = Arc::new(GoalDomain::new());
        register_goal_tools(&mut registry, domain).expect("register");
        assert_eq!(
            registry.names(),
            vec![
                CREATE_GOAL.to_owned(),
                GET_GOAL.to_owned(),
                UPDATE_GOAL.to_owned()
            ]
        );
        let get = registry.get(GET_GOAL).expect("get");
        assert_eq!(
            get.description(),
            "Read the current session goal, including the id and revision that update_goal \
             requires."
        );
        assert_eq!(
            get.parameters(),
            json!({"type": "object", "properties": {}})
        );
        let create = registry.get(CREATE_GOAL).expect("create");
        assert_eq!(
            create.description(),
            "Create a persisted goal that keeps this session working across automatic \
             continuation rounds. Use it when the direct human request is a long-running \
             objective, even if the user did not say \"goal\"; not for single-turn work."
        );
        let parameters = create.parameters();
        assert_eq!(parameters["type"], "object");
        assert_eq!(parameters["required"], json!(["objective"]));
        assert_eq!(
            parameters["properties"]["objective"]["description"],
            "The concrete completion objective inferred from the direct human request."
        );
        assert_eq!(
            parameters["properties"]["max_goal_rounds"]["type"],
            "number"
        );
        assert_eq!(
            parameters["properties"]["max_goal_rounds"]["description"],
            "Optional positive safe-integer limit on automatic continuation rounds."
        );
        assert!(
            !parameters
                .as_object()
                .expect("root")
                .contains_key("additionalProperties")
        );
        let update = registry.get(UPDATE_GOAL).expect("update");
        assert_eq!(update.description(), "Update the current goal.");
        let parameters = update.parameters();
        assert_eq!(
            parameters["required"],
            json!(["goal_id", "revision", "action"])
        );
        assert_eq!(
            parameters["properties"]["action"]["enum"],
            json!(["edit", "pause", "resume", "complete", "blocked"])
        );
        assert_eq!(
            parameters["properties"]["action"]["description"],
            "edit, pause, and resume require a direct top-level human request. complete and \
             blocked are also allowed during an automatic continuation of this goal; blocked is \
             rejected before the configured minimum round count."
        );
        assert_eq!(
            parameters["properties"]["blocked_reason"]["description"],
            "Required only with action blocked: the concrete condition that persisted across \
             rounds and blocks progress."
        );
    }

    #[test]
    fn output_schema_is_the_compact_one_of() {
        let schema = GetGoalTool::new(Arc::new(GoalDomain::new())).output_schema();
        let branches = schema["oneOf"].as_array().expect("oneOf");
        assert_eq!(branches.len(), 2);
        assert_eq!(branches[0]["required"], json!(["goal"]));
        assert_eq!(branches[0]["properties"]["goal"]["type"], "null");
        assert_eq!(branches[0]["additionalProperties"], json!(false));
        assert_eq!(branches[1]["required"], json!(["goal", "activation"]));
        assert_eq!(
            branches[1]["properties"]["goal"]["required"],
            json!([
                "id",
                "revision",
                "objective",
                "phase",
                "roundsStarted",
                "maxGoalRounds"
            ])
        );
        assert_eq!(
            branches[1]["properties"]["goal"]["properties"]["phase"]["enum"],
            json!(["active", "paused", "blocked", "complete"])
        );
        assert_eq!(
            branches[1]["properties"]["activation"]["enum"],
            json!(["armed", "disarmed"])
        );
        assert_eq!(
            branches[1]["properties"]["goal"]["properties"]["blockedReason"]["required"],
            json!(["code", "message"])
        );
    }

    #[test]
    fn rejects_invalid_direct_config() {
        assert_eq!(
            GoalToolsConfig::resolve(0).expect_err("zero"),
            "blockedAfterConsecutiveRounds must be a positive safe integer"
        );
        assert_eq!(
            GoalToolsConfig::resolve(u64::MAX).expect_err("unsafe"),
            "blockedAfterConsecutiveRounds must be a positive safe integer"
        );
        assert!(GoalToolsConfig::resolve(1).is_ok());
    }

    #[tokio::test]
    async fn reads_null_then_the_created_goal() {
        let bench = bench();
        open_human_turn(&bench);
        let output = bench
            .get
            .execute(&json!({}), &bench.context)
            .await
            .expect("get");
        assert_eq!(output.value, json!({"goal": null}));
        assert_eq!(text(&output), "{\"goal\":null}");
        let created = create_goal(&bench, json!({"objective": "Finish the feature"})).await;
        assert_eq!(created["goal"]["objective"], "Finish the feature");
        assert_eq!(created["goal"]["revision"], 1);
        assert_eq!(created["goal"]["phase"], "active");
        assert_eq!(created["goal"]["roundsStarted"], 0);
        assert_eq!(created["goal"]["maxGoalRounds"], 256);
        assert_eq!(created["activation"], "armed");
        let output = bench
            .get
            .execute(&json!({}), &bench.context)
            .await
            .expect("get");
        assert_eq!(output.value, created);
        assert_eq!(
            text(&output),
            serde_json::to_string(&created).expect("json")
        );
    }

    #[tokio::test]
    async fn requires_a_calling_agent_a_driver_and_an_open_turn() {
        let bench = bench();
        let agentless = bench
            .get
            .execute(&json!({}), &ToolContext::new("call", "/tmp"))
            .await
            .expect_err("agentless");
        assert_eq!(
            code(&agentless),
            (
                "GOAL_TOOL_AGENT_REQUIRED".to_owned(),
                "goal tools require a calling agent".to_owned()
            )
        );
        let driverless = bench
            .get
            .execute(&json!({}), &bench.context)
            .await
            .expect_err("closed turn");
        assert_eq!(
            code(&driverless),
            (
                "GOAL_TOOL_DRIVER_REQUIRED".to_owned(),
                "goal tools require an open model turn".to_owned()
            )
        );
        open_turn(&bench.session, 1);
        open_turn(&bench.session, 2);
        bench
            .session
            .append("turn/end", json!({"turn": 2}), None, Vec::new())
            .expect("end");
        let after = bench
            .get
            .execute(&json!({}), &bench.context)
            .await
            .expect_err("after end");
        assert_eq!(after.code, "GOAL_TOOL_DRIVER_REQUIRED");
    }

    #[tokio::test]
    async fn a_registry_backed_resolver_can_refuse_the_live_caller() {
        struct Denied;
        impl GoalToolContext for Denied {
            fn turn_context(
                &self,
                _context: &ToolContext,
                _log: &SessionArtifact,
            ) -> Result<GoalTurnContext, ToolError> {
                Err(ToolError::new(
                    "GOAL_TOOL_DRIVER_REQUIRED",
                    DRIVER_REQUIRED_DIAGNOSTIC,
                ))
            }
        }
        let bench = bench();
        open_human_turn(&bench);
        let tool = GetGoalTool::with_context(Arc::clone(&bench.domain), Arc::new(Denied));
        let error = tool
            .execute(&json!({}), &bench.context)
            .await
            .expect_err("not live");
        assert_eq!(
            code(&error),
            (
                "GOAL_TOOL_DRIVER_REQUIRED".to_owned(),
                "goal tools require the exact live calling agent inside its active driver"
                    .to_owned()
            )
        );
    }

    #[tokio::test]
    async fn a_non_human_turn_cannot_create() {
        let bench = bench();
        open_turn(&bench.session, 1);
        bench
            .session
            .append_user_message(
                "m1",
                vec![json!({"type": "text", "text": "fake"})],
                json!({"kind": "test"}),
            )
            .expect("non-human message");
        let error = bench
            .create
            .execute(&json!({"objective": "forged"}), &bench.context)
            .await
            .expect_err("forged");
        assert_eq!(
            code(&error),
            (
                "GOAL_TOOL_AUTHORITY_REQUIRED".to_owned(),
                "this goal operation requires a direct human turn on a top-level agent".to_owned()
            )
        );
        assert_eq!(bench.domain.get(&bench.session).expect("get"), None);
    }

    #[tokio::test]
    async fn a_subagent_session_cannot_supply_direct_human_authority() {
        let bench = bench();
        // Rebuild the session with the subagent origin the oracle checks.
        let header = dsh_session::SessionHeader {
            origin: Some("subagent".to_owned()),
            ..bench.session.header()
        };
        let subagent_session = SessionHandle::new(dsh_session::SessionStore::from_artifact(
            dsh_session::SessionArtifact {
                header,
                inherited_event_count: None,
                events: Vec::new(),
            },
        ));
        let mut context = ToolContext::new("call", "/tmp").with_session(subagent_session.clone());
        context.agent_id = Some("child".to_owned());
        open_turn(&subagent_session, 1);
        append_human_message(&subagent_session, "m1");
        let error = bench
            .create
            .execute(&json!({"objective": "child goal"}), &context)
            .await
            .expect_err("subagent");
        assert_eq!(error.code, "GOAL_TOOL_AUTHORITY_REQUIRED");
    }

    #[tokio::test]
    async fn trims_the_objective_and_rejects_domain_failures() {
        let bench = bench();
        open_human_turn(&bench);
        let invalid = bench
            .create
            .execute(&json!({"objective": " "}), &bench.context)
            .await
            .expect_err("blank");
        assert_eq!(invalid.code, "GOAL_INVALID_OBJECTIVE");
        assert_eq!(invalid.message, "goal objective must be a non-empty string");
        let invalid_cap = bench
            .create
            .execute(
                &json!({"objective": "x", "max_goal_rounds": 0}),
                &bench.context,
            )
            .await
            .expect_err("zero cap");
        assert_eq!(invalid_cap.code, "GOAL_INVALID_MAX_ROUNDS");
        let invalid_fraction = bench
            .create
            .execute(
                &json!({"objective": "x", "max_goal_rounds": 1.5}),
                &bench.context,
            )
            .await
            .expect_err("fraction");
        assert_eq!(invalid_fraction.code, "GOAL_INVALID_MAX_ROUNDS");
        let created = create_goal(&bench, json!({"objective": "  trimmed  "})).await;
        assert_eq!(created["goal"]["objective"], "trimmed");
    }

    #[tokio::test]
    async fn edits_and_pauses_by_exact_revision() {
        let bench = bench();
        open_human_turn(&bench);
        let goal = create_goal(&bench, json!({"objective": "old"})).await;
        let edited = bench
            .update
            .execute(
                &json!({
                    "goal_id": goal["goal"]["id"],
                    "revision": goal["goal"]["revision"],
                    "action": "edit",
                    "objective": "new",
                    "max_goal_rounds": 8,
                }),
                &bench.context,
            )
            .await
            .expect("edit");
        assert_eq!(edited.value["goal"]["objective"], "new");
        assert_eq!(edited.value["goal"]["revision"], 2);
        assert_eq!(edited.value["goal"]["maxGoalRounds"], 8);
        let paused = bench
            .update
            .execute(
                &json!({
                    "goal_id": edited.value["goal"]["id"],
                    "revision": edited.value["goal"]["revision"],
                    "action": "pause",
                }),
                &bench.context,
            )
            .await
            .expect("pause");
        assert_eq!(paused.value["goal"]["phase"], "paused");
        assert_eq!(paused.value["goal"]["revision"], 3);
        let rejected = bench
            .update
            .execute(
                &json!({
                    "goal_id": paused.value["goal"]["id"],
                    "revision": paused.value["goal"]["revision"],
                    "action": "resume",
                }),
                &bench.context,
            )
            .await
            .expect_err("model cannot resume paused");
        assert_eq!(
            code(&rejected),
            (
                "GOAL_TOOL_RESUME_PAUSED".to_owned(),
                "the model cannot resume a paused goal; the user must resume it".to_owned()
            )
        );
        let resumed = bench
            .domain
            .resume(
                &bench.session,
                &GoalRef::new(
                    paused.value["goal"]["id"].as_str().expect("id"),
                    paused.value["goal"]["revision"].as_u64().expect("revision"),
                ),
            )
            .expect("user resume");
        assert_eq!(resumed.phase(), GoalPhase::Active);
    }

    #[tokio::test]
    async fn rejects_empty_edits_and_stale_or_malformed_refs() {
        let bench = bench();
        open_human_turn(&bench);
        let goal = create_goal(&bench, json!({"objective": "valid"})).await;
        let empty = bench
            .update
            .execute(
                &json!({
                    "goal_id": goal["goal"]["id"],
                    "revision": goal["goal"]["revision"],
                    "action": "edit",
                    "objective": "",
                    "max_goal_rounds": 0,
                }),
                &bench.context,
            )
            .await
            .expect_err("empty edit");
        assert_eq!(
            code(&empty),
            (
                "GOAL_INVALID_EDIT".to_owned(),
                "goal edit requires objective and/or maxGoalRounds".to_owned()
            )
        );
        let stale = bench
            .update
            .execute(
                &json!({
                    "goal_id": goal["goal"]["id"],
                    "revision": 2,
                    "action": "complete",
                }),
                &bench.context,
            )
            .await
            .expect_err("stale");
        assert_eq!(stale.code, "GOAL_STALE_REVISION");
        let malformed = bench
            .update
            .execute(
                &json!({"goal_id": "", "revision": 0, "action": "edit", "objective": "x"}),
                &bench.context,
            )
            .await
            .expect_err("malformed");
        assert_eq!(
            code(&malformed),
            (
                "GOAL_TOOL_INVALID_UPDATE".to_owned(),
                "goal_id must be non-empty and revision must be a positive safe integer".to_owned()
            )
        );
    }

    #[tokio::test]
    async fn rejects_invalid_objective_and_cap_through_edit() {
        let bench = bench();
        open_human_turn(&bench);
        let goal = create_goal(&bench, json!({"objective": "valid"})).await;
        for (arguments, expected) in [
            (
                json!({
                    "goal_id": goal["goal"]["id"],
                    "revision": goal["goal"]["revision"],
                    "action": "edit",
                    "objective": " ",
                    "blocked_reason": "ignored",
                }),
                "GOAL_INVALID_OBJECTIVE",
            ),
            (
                json!({
                    "goal_id": goal["goal"]["id"],
                    "revision": goal["goal"]["revision"],
                    "action": "edit",
                    "max_goal_rounds": -1,
                    "blocked_reason": "ignored",
                }),
                "GOAL_INVALID_MAX_ROUNDS",
            ),
        ] {
            let error = bench
                .update
                .execute(&arguments, &bench.context)
                .await
                .expect_err("invalid edit");
            assert_eq!(error.code, expected);
        }
    }

    #[tokio::test]
    async fn completes_from_a_human_turn_without_deferred_context() {
        let bench = bench();
        open_human_turn(&bench);
        let goal = create_goal(&bench, json!({"objective": "finish now"})).await;
        let complete = bench
            .update
            .execute(
                &json!({
                    "goal_id": goal["goal"]["id"],
                    "revision": goal["goal"]["revision"],
                    "action": "complete",
                }),
                &bench.context,
            )
            .await
            .expect("complete");
        assert_eq!(complete.value["goal"]["phase"], "complete");
        assert_eq!(complete.value["activation"], "disarmed");
        assert!(deferred_context(&complete).is_none());
    }

    #[tokio::test]
    async fn completes_from_the_exact_goal_round_with_wrap_up_context() {
        let bench = bench();
        open_human_turn(&bench);
        let goal = create_goal(&bench, json!({"objective": "pause cleanly"})).await;
        bench
            .session
            .append("turn/end", json!({"turn": 1}), None, Vec::new())
            .expect("end human turn");
        open_goal_turn(&bench, 1);
        let complete = bench
            .update
            .execute(
                &json!({
                    "goal_id": goal["goal"]["id"],
                    "revision": goal["goal"]["revision"],
                    "action": "complete",
                }),
                &bench.context,
            )
            .await
            .expect("complete");
        assert_eq!(complete.value["goal"]["phase"], "complete");
        let contexts = deferred_context(&complete).expect("deferred context");
        assert_eq!(contexts.as_array().expect("array").len(), 1);
        assert_eq!(
            contexts[0]["source"],
            json!({"kind": "tool-goal", "form": "notice", "summary": "complete: pause cleanly"})
        );
        let text = contexts[0]["content"][0]["text"].as_str().expect("text");
        assert!(text.contains("<goal_complete>"));
        assert!(text.contains("\"pause cleanly\""));
        assert!(text.contains(
            "Do not call any more tools in this run; further work waits for the user's next \
             instruction."
        ));
    }

    #[tokio::test]
    async fn a_goal_round_cannot_edit_or_pause() {
        let bench = bench();
        open_human_turn(&bench);
        let goal = create_goal(&bench, json!({"objective": "round-owned"})).await;
        bench
            .session
            .append("turn/end", json!({"turn": 1}), None, Vec::new())
            .expect("end human turn");
        open_goal_turn(&bench, 1);
        let error = bench
            .update
            .execute(
                &json!({
                    "goal_id": goal["goal"]["id"],
                    "revision": goal["goal"]["revision"],
                    "action": "edit",
                    "objective": "forbidden",
                }),
                &bench.context,
            )
            .await
            .expect_err("goal round edit");
        assert_eq!(error.code, "GOAL_TOOL_AUTHORITY_REQUIRED");
    }

    #[tokio::test]
    async fn enforces_the_configured_self_block_lower_bound() {
        let clock = Arc::new(FixedClock::new(100));
        let domain = Arc::new(GoalDomain::new().with_clock(clock));
        let session = goal_session();
        let mut context = ToolContext::new("call", "/tmp").with_session(session.clone());
        context.agent_id = Some("goal-session".to_owned());
        let create = CreateGoalTool::new(Arc::clone(&domain));
        let update = UpdateGoalTool::with_config(
            Arc::clone(&domain),
            GoalToolsConfig::resolve(3).expect("config"),
        );
        open_turn(&session, 0);
        append_human_message(&session, "m0");
        let goal = create
            .execute(&json!({"objective": "blocked eventually"}), &context)
            .await
            .expect("create")
            .value
            .clone();
        session
            .append("turn/end", json!({"turn": 0}), None, Vec::new())
            .expect("end");
        for round in 1..=2 {
            open_goal_turn_for(&session, &domain, round);
            let error = update
                .execute(
                    &json!({
                        "goal_id": goal["goal"]["id"],
                        "revision": goal["goal"]["revision"],
                        "action": "blocked",
                        "blocked_reason": "The required credential is still unavailable.",
                    }),
                    &context,
                )
                .await
                .expect_err("below threshold");
            assert_eq!(
                code(&error),
                (
                    "GOAL_TOOL_BLOCK_THRESHOLD".to_owned(),
                    format!(
                        "blocked requires at least 3 consecutive goal rounds; current round is \
                         {round}"
                    )
                )
            );
            session
                .append("turn/end", json!({"turn": round}), None, Vec::new())
                .expect("end");
        }
        open_goal_turn_for(&session, &domain, 3);
        let blocked = update
            .execute(
                &json!({
                    "goal_id": goal["goal"]["id"],
                    "revision": goal["goal"]["revision"],
                    "action": "blocked",
                    "blocked_reason": "The required credential is still unavailable.",
                }),
                &context,
            )
            .await
            .expect("blocked");
        assert_eq!(blocked.value["goal"]["phase"], "blocked");
        assert_eq!(
            blocked.value["goal"]["blockedReason"],
            json!({
                "code": "model-reported",
                "message": "The required credential is still unavailable.",
            })
        );
        assert_eq!(blocked.value["goal"]["roundsStarted"], 3);
        let contexts = deferred_context(&blocked).expect("wrap up");
        let text = contexts[0]["content"][0]["text"].as_str().expect("text");
        assert!(text.contains("<goal_blocked>"));
    }

    fn open_goal_turn_for(session: &SessionHandle, domain: &GoalDomain, round: u64) {
        let goal = domain.get(session).expect("get").expect("goal");
        open_turn(session, round);
        append_goal_round_message(session, &goal.goal_ref(), round);
    }

    #[tokio::test]
    async fn requires_a_blocked_reason_and_lets_human_authority_block_early() {
        let bench = bench();
        open_human_turn(&bench);
        let goal = create_goal(&bench, json!({"objective": "human stop"})).await;
        let missing = bench
            .update
            .execute(
                &json!({
                    "goal_id": goal["goal"]["id"],
                    "revision": goal["goal"]["revision"],
                    "action": "blocked",
                }),
                &bench.context,
            )
            .await
            .expect_err("missing reason");
        assert_eq!(
            code(&missing),
            (
                "GOAL_TOOL_INVALID_UPDATE".to_owned(),
                "blocked_reason is required with action blocked".to_owned()
            )
        );
        let blank = bench
            .update
            .execute(
                &json!({
                    "goal_id": goal["goal"]["id"],
                    "revision": goal["goal"]["revision"],
                    "action": "blocked",
                    "blocked_reason": " ",
                }),
                &bench.context,
            )
            .await
            .expect_err("blank reason");
        assert_eq!(blank.code, "GOAL_TOOL_INVALID_UPDATE");
        let blocked = bench
            .update
            .execute(
                &json!({
                    "goal_id": goal["goal"]["id"],
                    "revision": goal["goal"]["revision"],
                    "action": "blocked",
                    "blocked_reason": "The user asked to stop until a prerequisite is available.",
                }),
                &bench.context,
            )
            .await
            .expect("blocked");
        assert_eq!(blocked.value["goal"]["phase"], "blocked");
        assert_eq!(blocked.value["goal"]["roundsStarted"], 0);
        assert!(deferred_context(&blocked).is_none());
    }

    #[tokio::test]
    async fn ignores_unused_fields_for_every_action() {
        for action in ["edit", "pause", "resume", "complete", "blocked"] {
            let bench = bench();
            open_human_turn(&bench);
            let goal = bench
                .domain
                .create(
                    &bench.session,
                    CreateGoalRequest {
                        objective: "keep this objective".to_owned(),
                        max_goal_rounds: Some(4),
                    },
                )
                .expect("create");
            if action == "resume" {
                let _ = bench.domain.disarm(&bench.session);
            }
            let revision = bench
                .domain
                .get(&bench.session)
                .expect("get")
                .expect("goal")
                .revision();
            let output = bench
                .update
                .execute(
                    &json!({
                        "goal_id": goal.id().as_str(),
                        "revision": revision,
                        "action": action,
                        "objective": "replacement objective",
                        "max_goal_rounds": 12,
                        "blocked_reason": "a concrete blocker",
                    }),
                    &bench.context,
                )
                .await
                .expect("update");
            let value = &output.value["goal"];
            assert_eq!(
                value["objective"],
                if action == "edit" {
                    "replacement objective"
                } else {
                    "keep this objective"
                }
            );
            assert_eq!(
                value["maxGoalRounds"],
                if action == "edit" { 12 } else { 4 }
            );
            assert_eq!(value["revision"], revision + 1);
            assert_eq!(
                value["phase"],
                match action {
                    "pause" => "paused",
                    "complete" => "complete",
                    "blocked" => "blocked",
                    _ => "active",
                }
            );
            let blocked = bench
                .domain
                .get(&bench.session)
                .expect("get")
                .expect("goal");
            let expected_reason = (action == "blocked").then(|| {
                crate::types::GoalBlockReason::new("model-reported", "a concrete blocker")
            });
            assert_eq!(blocked.blocked_reason(), expected_reason.as_ref());
        }
    }

    #[tokio::test]
    async fn accepts_empty_fillers_in_fields_unused_by_the_selected_action() {
        let bench = bench();
        open_human_turn(&bench);
        let goal = create_goal(&bench, json!({"objective": "valid"})).await;
        let edited = bench
            .update
            .execute(
                &json!({
                    "goal_id": goal["goal"]["id"],
                    "revision": goal["goal"]["revision"],
                    "action": "edit",
                    "objective": "edited",
                    "max_goal_rounds": 0,
                    "blocked_reason": "",
                }),
                &bench.context,
            )
            .await
            .expect("edit objective");
        assert_eq!(edited.value["goal"]["objective"], "edited");
        assert_eq!(edited.value["goal"]["maxGoalRounds"], 256);
        let capped = bench
            .update
            .execute(
                &json!({
                    "goal_id": edited.value["goal"]["id"],
                    "revision": edited.value["goal"]["revision"],
                    "action": "edit",
                    "objective": "",
                    "max_goal_rounds": 8,
                    "blocked_reason": "",
                }),
                &bench.context,
            )
            .await
            .expect("edit cap");
        assert_eq!(capped.value["goal"]["objective"], "edited");
        assert_eq!(capped.value["goal"]["maxGoalRounds"], 8);
        let paused = bench
            .update
            .execute(
                &json!({
                    "goal_id": capped.value["goal"]["id"],
                    "revision": capped.value["goal"]["revision"],
                    "action": "pause",
                    "objective": "",
                    "max_goal_rounds": 0,
                    "blocked_reason": "",
                }),
                &bench.context,
            )
            .await
            .expect("pause");
        assert_eq!(paused.value["goal"]["phase"], "paused");
        assert_eq!(paused.value["goal"]["objective"], "edited");
    }

    #[tokio::test]
    async fn registry_rejects_malformed_arguments_before_execute() {
        let bench = bench();
        open_human_turn(&bench);
        let mut registry = ToolRegistry::new();
        register_goal_tools(&mut registry, Arc::clone(&bench.domain)).expect("register");
        for (name, arguments) in [
            (
                UPDATE_GOAL,
                json!({"goal_id": "x", "revision": 1, "action": "explode"}),
            ),
            (CREATE_GOAL, json!({"objective": 5})),
            (UPDATE_GOAL, json!({"goal_id": "x"})),
        ] {
            let result = registry
                .execute(
                    dsh_tools::ToolCall::new("call", name, arguments),
                    &bench.context,
                    &dsh_tools::ToolPipeline::default(),
                )
                .await;
            assert!(result.is_error());
        }
        assert_eq!(bench.domain.get(&bench.session).expect("get"), None);
    }
}
