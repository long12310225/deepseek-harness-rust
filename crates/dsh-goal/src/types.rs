//! Client-safe goal domain types.
//!
//! Port of `@deepseek-ai/dsh-goal/src/types.ts` and the durable payload
//! vocabulary of `src/domain.ts`. Every value here is a detached snapshot: the
//! session log is the only durable store, and the replay fold in [`crate::fold`]
//! reconstructs these values from it.

use serde_json::{Map, Value, json};
use std::fmt;

/// Largest integer a JSON number can carry without losing precision
/// (`Number.MAX_SAFE_INTEGER` in the oracle).
pub const MAX_SAFE_INTEGER: u64 = 9_007_199_254_740_991;

/// Version of the change payload carried by `goal/change` events.
pub const GOAL_CHANGE_VERSION: u64 = 1;

/// Identifies one goal across its durable revisions.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct GoalId(String);

impl GoalId {
    /// Admit one opaque goal identifier.
    #[must_use]
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    /// Borrow the underlying string.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Consume the identifier.
    #[must_use]
    pub fn into_string(self) -> String {
        self.0
    }
}

impl fmt::Display for GoalId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl From<String> for GoalId {
    fn from(value: String) -> Self {
        Self(value)
    }
}

impl From<&str> for GoalId {
    fn from(value: &str) -> Self {
        Self(value.to_owned())
    }
}

impl AsRef<str> for GoalId {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

/// Compare-and-set identity for one exact goal revision.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GoalRef {
    /// Stable goal identity.
    pub id: GoalId,
    /// Positive revision; every durable mutation increments it.
    pub revision: u64,
}

impl GoalRef {
    /// Build a ref.
    #[must_use]
    pub fn new(id: impl Into<GoalId>, revision: u64) -> Self {
        Self {
            id: id.into(),
            revision,
        }
    }
}

/// Durable continuation phase. Activation is process-local and separate.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GoalPhase {
    /// Continuation may be armed.
    Active,
    /// Stopped by the user or the round driver.
    Paused,
    /// Stopped by a policy-owned blocker.
    Blocked,
    /// The objective was achieved.
    Complete,
}

impl GoalPhase {
    /// Wire name.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Paused => "paused",
            Self::Blocked => "blocked",
            Self::Complete => "complete",
        }
    }

    /// Parse a wire name.
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "active" => Some(Self::Active),
            "paused" => Some(Self::Paused),
            "blocked" => Some(Self::Blocked),
            "complete" => Some(Self::Complete),
            _ => None,
        }
    }
}

/// Machine-routable and human-readable explanation for a blocked goal.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GoalBlockReason {
    /// Stable lower-kebab-case classification chosen by the blocking policy.
    pub code: String,
    /// Non-empty explanation shown to humans and models.
    pub message: String,
}

impl GoalBlockReason {
    /// Build a reason.
    #[must_use]
    pub fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
        }
    }
}

/// Full durable state written by every non-clear goal mutation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GoalSnapshot {
    /// Stable goal identity.
    pub id: GoalId,
    /// Positive revision; every durable mutation increments it.
    pub revision: u64,
    /// Human-requested completion objective.
    pub objective: String,
    /// Durable lifecycle phase.
    pub phase: GoalPhase,
    /// Present exactly while `phase` is `blocked`.
    pub blocked_reason: Option<GoalBlockReason>,
    /// Total admitted goal-round cap.
    pub max_goal_rounds: u64,
}

impl GoalSnapshot {
    /// Serialize the snapshot with the oracle's field order.
    #[must_use]
    pub fn to_value(&self) -> Value {
        let mut object = Map::new();
        object.insert("id".to_owned(), Value::String(self.id.to_string()));
        object.insert("revision".to_owned(), json!(self.revision));
        object.insert(
            "objective".to_owned(),
            Value::String(self.objective.clone()),
        );
        object.insert(
            "phase".to_owned(),
            Value::String(self.phase.as_str().to_owned()),
        );
        if let Some(reason) = &self.blocked_reason {
            object.insert("blockedReason".to_owned(), reason.to_value());
        }
        object.insert("maxGoalRounds".to_owned(), json!(self.max_goal_rounds));
        Value::Object(object)
    }

    /// The compare-and-set ref of this snapshot.
    #[must_use]
    pub fn goal_ref(&self) -> GoalRef {
        GoalRef::new(self.id.clone(), self.revision)
    }
}

impl GoalBlockReason {
    /// Serialize the reason with the oracle's field order.
    #[must_use]
    pub fn to_value(&self) -> Value {
        json!({"code": self.code, "message": self.message})
    }
}

/// Whether this live process may automatically continue an active goal.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum GoalActivation {
    /// Another round may start.
    Armed,
    /// No automatic work may start.
    #[default]
    Disarmed,
}

impl GoalActivation {
    /// Wire name.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Armed => "armed",
            Self::Disarmed => "disarmed",
        }
    }
}

/// Current goal projection, including values derived from the session log.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GoalView {
    /// Durable snapshot (`id`, `revision`, `objective`, `phase`, blocker, cap).
    pub goal: GoalSnapshot,
    /// Highest admitted round number for this goal.
    pub rounds_started: u64,
    /// Epoch milliseconds of the create mutation.
    pub created_at: u64,
    /// Epoch milliseconds of the latest mutation.
    pub updated_at: u64,
    /// Process-local continuation eligibility; never persisted.
    pub activation: GoalActivation,
}

impl GoalView {
    /// Stable goal identity.
    #[must_use]
    pub fn id(&self) -> &GoalId {
        &self.goal.id
    }

    /// Current revision.
    #[must_use]
    pub fn revision(&self) -> u64 {
        self.goal.revision
    }

    /// The objective.
    #[must_use]
    pub fn objective(&self) -> &str {
        &self.goal.objective
    }

    /// The durable phase.
    #[must_use]
    pub fn phase(&self) -> GoalPhase {
        self.goal.phase
    }

    /// The durable cap.
    #[must_use]
    pub fn max_goal_rounds(&self) -> u64 {
        self.goal.max_goal_rounds
    }

    /// The durable blocker, when blocked.
    #[must_use]
    pub fn blocked_reason(&self) -> Option<&GoalBlockReason> {
        self.goal.blocked_reason.as_ref()
    }

    /// Compare-and-set identity for this exact view.
    #[must_use]
    pub fn goal_ref(&self) -> GoalRef {
        self.goal.goal_ref()
    }
}

/// Goal state-changing verbs recorded in the durable source change.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GoalOperation {
    /// Start an active goal.
    Create,
    /// Replace objective and/or cap without changing phase.
    Edit,
    /// Stop automatic continuation.
    Pause,
    /// Restart continuation.
    Resume,
    /// Mark the objective achieved.
    Complete,
    /// Record a policy-owned blocker.
    Block,
    /// Remove the current goal while keeping its history.
    Clear,
}

impl GoalOperation {
    /// Wire name.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Create => "create",
            Self::Edit => "edit",
            Self::Pause => "pause",
            Self::Resume => "resume",
            Self::Complete => "complete",
            Self::Block => "block",
            Self::Clear => "clear",
        }
    }

    /// Parse a wire name.
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "create" => Some(Self::Create),
            "edit" => Some(Self::Edit),
            "pause" => Some(Self::Pause),
            "resume" => Some(Self::Resume),
            "complete" => Some(Self::Complete),
            "block" => Some(Self::Block),
            "clear" => Some(Self::Clear),
            _ => None,
        }
    }
}

/// Operations that write a full snapshot (`clear` writes a tombstone instead).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GoalSnapshotOperation {
    /// Start an active goal.
    Create,
    /// Replace objective and/or cap.
    Edit,
    /// Pause continuation.
    Pause,
    /// Restart continuation.
    Resume,
    /// Mark the objective achieved.
    Complete,
    /// Record a policy-owned blocker.
    Block,
}

impl GoalSnapshotOperation {
    /// Wire name.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Create => "create",
            Self::Edit => "edit",
            Self::Pause => "pause",
            Self::Resume => "resume",
            Self::Complete => "complete",
            Self::Block => "block",
        }
    }

    /// Parse one snapshot operation name.
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "create" => Some(Self::Create),
            "edit" => Some(Self::Edit),
            "pause" => Some(Self::Pause),
            "resume" => Some(Self::Resume),
            "complete" => Some(Self::Complete),
            "block" => Some(Self::Block),
            _ => None,
        }
    }

    /// The public operation of this snapshot write.
    #[must_use]
    pub fn operation(self) -> GoalOperation {
        match self {
            Self::Create => GoalOperation::Create,
            Self::Edit => GoalOperation::Edit,
            Self::Pause => GoalOperation::Pause,
            Self::Resume => GoalOperation::Resume,
            Self::Complete => GoalOperation::Complete,
            Self::Block => GoalOperation::Block,
        }
    }
}

/// Full-snapshot goal mutation committed by a durable `goal/change` event.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GoalSnapshotChange {
    /// State-changing verb.
    pub operation: GoalSnapshotOperation,
    /// Complete post-mutation snapshot.
    pub goal: GoalSnapshot,
    /// Highest admitted round at commit time.
    pub rounds_started: u64,
    /// Creation time of the current goal.
    pub created_at: u64,
    /// Mutation time.
    pub updated_at: u64,
}

impl GoalSnapshotChange {
    /// Serialize the change with the oracle's field order.
    #[must_use]
    pub fn to_value(&self) -> Value {
        let mut object = Map::new();
        object.insert("kind".to_owned(), Value::String("goal/change".to_owned()));
        object.insert("version".to_owned(), json!(GOAL_CHANGE_VERSION));
        object.insert(
            "operation".to_owned(),
            Value::String(self.operation.as_str().to_owned()),
        );
        object.insert("goal".to_owned(), self.goal.to_value());
        object.insert("roundsStarted".to_owned(), json!(self.rounds_started));
        object.insert("createdAt".to_owned(), json!(self.created_at));
        object.insert("updatedAt".to_owned(), json!(self.updated_at));
        Value::Object(object)
    }
}

/// Tombstone retained when the current goal is cleared.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GoalClearChange {
    /// Cleared goal identity at one revision past the cleared snapshot.
    pub cleared: GoalRef,
    /// Clear time.
    pub cleared_at: u64,
}

impl GoalClearChange {
    /// Serialize the tombstone with the oracle's field order.
    #[must_use]
    pub fn to_value(&self) -> Value {
        json!({
            "kind": "goal/change",
            "version": GOAL_CHANGE_VERSION,
            "operation": "clear",
            "cleared": {"id": self.cleared.id.to_string(), "revision": self.cleared.revision},
            "clearedAt": self.cleared_at,
        })
    }
}

/// Durable change union carried by the goal domain's own session event.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GoalChange {
    /// Complete post-mutation snapshot.
    Snapshot(GoalSnapshotChange),
    /// Clear tombstone.
    Clear(GoalClearChange),
}

impl GoalChange {
    /// The operation this change records.
    #[must_use]
    pub fn operation(&self) -> GoalOperation {
        match self {
            Self::Snapshot(change) => change.operation.operation(),
            Self::Clear(_) => GoalOperation::Clear,
        }
    }

    /// The revision identity carried by the snapshot or tombstone.
    #[must_use]
    pub fn goal_ref(&self) -> GoalRef {
        match self {
            Self::Snapshot(change) => change.goal.goal_ref(),
            Self::Clear(change) => change.cleared.clone(),
        }
    }

    /// Serialize the change.
    #[must_use]
    pub fn to_value(&self) -> Value {
        match self {
            Self::Snapshot(change) => change.to_value(),
            Self::Clear(change) => change.to_value(),
        }
    }
}

/// Message attribution for admitted continuation rounds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GoalMessageSource {
    /// Goal identity at admission time.
    pub goal_id: GoalId,
    /// Exact admitted revision.
    pub revision: u64,
    /// Positive admitted continuation round.
    pub round: u64,
}

impl GoalMessageSource {
    /// Serialize the source with the oracle's field order.
    #[must_use]
    pub fn to_value(&self) -> Value {
        json!({
            "kind": "goal",
            "goalId": self.goal_id.to_string(),
            "revision": self.revision,
            "round": self.round,
        })
    }
}

/// Input whose omitted round cap is resolved by the service configuration.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CreateGoalRequest {
    /// Requested objective; trimmed and validated by the domain.
    pub objective: String,
    /// Caller cap; `None` resolves the deployment default.
    pub max_goal_rounds: Option<u64>,
}

/// Wire-safe acknowledgement of one created goal.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CreateGoalResult {
    /// Created goal identity.
    pub goal_ref: GoalRef,
}

/// Fields changed by an edit; at least one must be present.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct EditGoalRequest {
    /// Replacement objective.
    pub objective: Option<String>,
    /// Replacement round cap.
    pub max_goal_rounds: Option<u64>,
}

impl EditGoalRequest {
    /// Whether the request names no replacement at all.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.objective.is_none() && self.max_goal_rounds.is_none()
    }
}

/// Stable error codes for rejected goal reads and mutations.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GoalErrorCode {
    /// The caller is not the registry's live agent instance.
    AgentNotLive,
    /// No goal is current.
    NotFound,
    /// An unfinished goal must be cleared or finished first.
    AlreadyExists,
    /// The compare-and-set ref is stale.
    StaleRevision,
    /// The objective was empty or blank.
    InvalidObjective,
    /// The round cap was not a positive safe integer.
    InvalidMaxRounds,
    /// The blocker code or message was invalid.
    InvalidBlockReason,
    /// The edit named no replacement field.
    InvalidEdit,
    /// The requested transition is not legal from the current phase.
    InvalidTransition,
    /// Durable replay failed; goal access is refused.
    StateCorrupt,
}

impl GoalErrorCode {
    /// Stable wire code.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::AgentNotLive => "GOAL_AGENT_NOT_LIVE",
            Self::NotFound => "GOAL_NOT_FOUND",
            Self::AlreadyExists => "GOAL_ALREADY_EXISTS",
            Self::StaleRevision => "GOAL_STALE_REVISION",
            Self::InvalidObjective => "GOAL_INVALID_OBJECTIVE",
            Self::InvalidMaxRounds => "GOAL_INVALID_MAX_ROUNDS",
            Self::InvalidBlockReason => "GOAL_INVALID_BLOCK_REASON",
            Self::InvalidEdit => "GOAL_INVALID_EDIT",
            Self::InvalidTransition => "GOAL_INVALID_TRANSITION",
            Self::StateCorrupt => "GOAL_STATE_CORRUPT",
        }
    }
}

/// Error returned by the goal domain boundary.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{}: {message}", code.as_str())]
pub struct GoalError {
    /// Stable machine-routable classification.
    pub code: GoalErrorCode,
    /// Human-readable rejection reason.
    pub message: String,
}

impl GoalError {
    /// Build an error.
    #[must_use]
    pub fn new(code: GoalErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }

    /// Project into the shared harness error type.
    #[must_use]
    pub fn harness(&self) -> dsh_types::HarnessError {
        dsh_types::HarnessError::new(self.code.as_str(), self.message.clone())
    }
}

/// An exact JSON integer inside the safe range (JS `Number.isSafeInteger`).
#[must_use]
pub fn safe_json_integer(value: &Value) -> Option<u64> {
    if let Some(raw) = value.as_u64() {
        return (raw <= MAX_SAFE_INTEGER).then_some(raw);
    }
    if let Some(raw) = value.as_i64() {
        return (raw >= 0 && (raw as u64) <= MAX_SAFE_INTEGER).then_some(raw as u64);
    }
    let float = value.as_f64()?;
    if float.fract() != 0.0 || float < 0.0 || float > MAX_SAFE_INTEGER as f64 {
        return None;
    }
    Some(float as u64)
}

/// Whether `code` is one lower-kebab-case token (`^[a-z][a-z0-9]*(?:-[a-z0-9]+)*$`).
#[must_use]
pub fn is_lower_kebab_case(code: &str) -> bool {
    let mut characters = code.chars();
    match characters.next() {
        Some(first) if first.is_ascii_lowercase() => {}
        _ => return false,
    }
    let mut previous_dash = false;
    for character in characters {
        if character.is_ascii_lowercase() || character.is_ascii_digit() {
            previous_dash = false;
        } else if character == '-' {
            if previous_dash {
                return false;
            }
            previous_dash = true;
        } else {
            return false;
        }
    }
    !previous_dash
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn phases_round_trip() {
        for phase in [
            GoalPhase::Active,
            GoalPhase::Paused,
            GoalPhase::Blocked,
            GoalPhase::Complete,
        ] {
            assert_eq!(GoalPhase::parse(phase.as_str()), Some(phase));
        }
        assert_eq!(GoalPhase::parse("running"), None);
    }

    #[test]
    fn snapshot_serializes_in_oracle_field_order() {
        let snapshot = GoalSnapshot {
            id: GoalId::new("goal-1"),
            revision: 2,
            objective: "ship it".to_owned(),
            phase: GoalPhase::Active,
            blocked_reason: None,
            max_goal_rounds: 4,
        };
        assert_eq!(
            serde_json::to_string(&snapshot.to_value()).expect("encode"),
            r#"{"id":"goal-1","revision":2,"objective":"ship it","phase":"active","maxGoalRounds":4}"#
        );
        let blocked = GoalSnapshot {
            phase: GoalPhase::Blocked,
            blocked_reason: Some(GoalBlockReason::new("round-limit", "done")),
            ..snapshot
        };
        assert_eq!(
            serde_json::to_string(&blocked.to_value()).expect("encode"),
            r#"{"id":"goal-1","revision":2,"objective":"ship it","phase":"blocked","blockedReason":{"code":"round-limit","message":"done"},"maxGoalRounds":4}"#
        );
    }

    #[test]
    fn change_serializes_in_oracle_field_order() {
        let change = GoalChange::Snapshot(GoalSnapshotChange {
            operation: GoalSnapshotOperation::Create,
            goal: GoalSnapshot {
                id: GoalId::new("goal-1"),
                revision: 1,
                objective: "objective".to_owned(),
                phase: GoalPhase::Active,
                blocked_reason: None,
                max_goal_rounds: 256,
            },
            rounds_started: 0,
            created_at: 10,
            updated_at: 10,
        });
        assert_eq!(
            serde_json::to_string(&change.to_value()).expect("encode"),
            r#"{"kind":"goal/change","version":1,"operation":"create","goal":{"id":"goal-1","revision":1,"objective":"objective","phase":"active","maxGoalRounds":256},"roundsStarted":0,"createdAt":10,"updatedAt":10}"#
        );
        let clear = GoalChange::Clear(GoalClearChange {
            cleared: GoalRef::new("goal-1", 2),
            cleared_at: 20,
        });
        assert_eq!(
            serde_json::to_string(&clear.to_value()).expect("encode"),
            r#"{"kind":"goal/change","version":1,"operation":"clear","cleared":{"id":"goal-1","revision":2},"clearedAt":20}"#
        );
    }

    #[test]
    fn message_source_serializes_with_goal_id_camel_case() {
        let source = GoalMessageSource {
            goal_id: GoalId::new("goal-1"),
            revision: 3,
            round: 2,
        };
        assert_eq!(
            serde_json::to_string(&source.to_value()).expect("encode"),
            r#"{"kind":"goal","goalId":"goal-1","revision":3,"round":2}"#
        );
    }

    #[test]
    fn lower_kebab_case_matches_the_oracle_pattern() {
        for valid in ["a", "round-limit", "model-reported", "prompt2-rejected-3"] {
            assert!(is_lower_kebab_case(valid), "{valid}");
        }
        for invalid in [
            "",
            "Not Canonical",
            "-lead",
            "trail-",
            "double--dash",
            "Uppercase",
            "a_b",
        ] {
            assert!(!is_lower_kebab_case(invalid), "{invalid}");
        }
    }

    #[test]
    fn error_codes_are_stable() {
        assert_eq!(GoalErrorCode::StaleRevision.as_str(), "GOAL_STALE_REVISION");
        let error = GoalError::new(GoalErrorCode::InvalidEdit, "goal edit requires objective");
        assert_eq!(
            error.to_string(),
            "GOAL_INVALID_EDIT: goal edit requires objective"
        );
        assert_eq!(error.harness().code, "GOAL_INVALID_EDIT");
        assert_eq!(error.harness().message, "goal edit requires objective");
    }

    #[test]
    fn edit_request_reports_emptiness() {
        assert!(EditGoalRequest::default().is_empty());
        assert!(
            !EditGoalRequest {
                objective: Some(json!("x").as_str().unwrap().to_owned()),
                max_goal_rounds: None
            }
            .is_empty()
        );
        assert!(
            !EditGoalRequest {
                objective: None,
                max_goal_rounds: Some(0)
            }
            .is_empty()
        );
    }
}
