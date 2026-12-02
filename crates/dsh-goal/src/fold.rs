//! Pure replay fold and strict decoder for durable goal changes.
//!
//! Port of `@deepseek-ai/dsh-goal/src/fold.ts`. The fold derives lifecycle
//! mutations only from `goal/change` and rejects malformed payloads,
//! discontinuous revisions, illegal phase transitions, non-monotonic
//! timestamps, and non-sequential admitted rounds. Positive rounds advance only
//! on admitted goal-sourced `user/message` events.

use crate::types::{
    GOAL_CHANGE_VERSION, GoalChange, GoalClearChange, GoalError, GoalErrorCode, GoalId,
    GoalMessageSource, GoalOperation, GoalPhase, GoalRef, GoalSnapshot, GoalSnapshotChange,
    GoalSnapshotOperation, is_lower_kebab_case,
};
use dsh_session::SessionEvent;
use dsh_types::SessionSeq;
use serde_json::Value;
use std::collections::BTreeSet;
use std::fmt;

/// A replay failure with the message the oracle's fold throws.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GoalReplayError {
    /// Raw failure message (byte-identical to the oracle's `Error.message`).
    pub message: String,
    /// Session event position that produced the failure, when known.
    pub seq: Option<u64>,
}

impl GoalReplayError {
    /// Build an event-independent failure.
    #[must_use]
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            seq: None,
        }
    }

    /// Build a failure attributed to one session event.
    #[must_use]
    pub fn at(seq: SessionSeq, message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            seq: Some(seq.get()),
        }
    }

    /// The retained projection failure text (`goal replay failed at session
    /// event N: …`), which is what goal access reports as `GOAL_STATE_CORRUPT`.
    #[must_use]
    pub fn strict_message(&self) -> String {
        match self.seq {
            Some(seq) => format!(
                "goal replay failed at session event {seq}: {}",
                self.message
            ),
            None => self.message.clone(),
        }
    }

    /// Project into the domain error used for corrupt state.
    #[must_use]
    pub fn into_goal_error(self) -> GoalError {
        GoalError::new(GoalErrorCode::StateCorrupt, self.strict_message())
    }
}

impl fmt::Display for GoalReplayError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for GoalReplayError {}

const SNAPSHOT_KEYS: &str = "createdAt,goal,kind,operation,roundsStarted,updatedAt,version";
const CLEAR_KEYS: &str = "cleared,clearedAt,kind,operation,version";

/// Mutable accumulator kept private to the pure fold.
#[derive(Clone, Debug, Default)]
pub struct GoalFoldState {
    goal: Option<GoalSnapshot>,
    rounds_started: u64,
    created_at: Option<u64>,
    updated_at: Option<u64>,
    last_ref: Option<GoalRef>,
    seen_goal_ids: BTreeSet<GoalId>,
}

impl GoalFoldState {
    /// The current goal, absent after a clear or before the first create.
    #[must_use]
    pub fn goal(&self) -> Option<&GoalSnapshot> {
        self.goal.as_ref()
    }

    /// Highest admitted round for the current goal.
    #[must_use]
    pub fn rounds_started(&self) -> u64 {
        self.rounds_started
    }

    /// Latest mutation ref, including a clear tombstone.
    #[must_use]
    pub fn last_ref(&self) -> Option<&GoalRef> {
        self.last_ref.as_ref()
    }
}

/// Build an empty replay accumulator.
#[must_use]
pub fn empty_goal_fold_state() -> GoalFoldState {
    GoalFoldState::default()
}

/// Detached result of a complete replay fold.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FoldedGoal {
    /// Current goal, absent after a clear or before the first create.
    pub goal: Option<GoalSnapshot>,
    /// Highest admitted round for the current goal.
    pub rounds_started: u64,
    /// Current goal creation time, absent without a current goal.
    pub created_at: Option<u64>,
    /// Current goal mutation time, absent without a current goal.
    pub updated_at: Option<u64>,
    /// Latest mutation ref, including a clear tombstone.
    pub last_ref: Option<GoalRef>,
}

fn is_record(value: &Value) -> bool {
    value.is_object()
}

fn sorted_keys(value: &Value) -> Option<String> {
    let object = value.as_object()?;
    let mut keys: Vec<&str> = object.keys().map(String::as_str).collect();
    keys.sort_unstable();
    Some(keys.join(","))
}

/// An exact JSON integer inside the safe range (JS `Number.isSafeInteger`).
fn safe_integer(value: &Value) -> Option<u64> {
    crate::types::safe_json_integer(value)
}

fn positive_integer(value: &Value, field: &str) -> Result<u64, GoalReplayError> {
    match safe_integer(value) {
        Some(number) if number >= 1 => Ok(number),
        _ => Err(GoalReplayError::new(format!(
            "goal change {field} must be a positive safe integer"
        ))),
    }
}

fn non_negative_integer(value: &Value, field: &str) -> Result<u64, GoalReplayError> {
    safe_integer(value).ok_or_else(|| {
        GoalReplayError::new(format!(
            "goal change {field} must be a non-negative safe integer"
        ))
    })
}

/// Decode one canonical blocker explanation.
pub fn decode_block_reason(
    value: &Value,
) -> Result<crate::types::GoalBlockReason, GoalReplayError> {
    if sorted_keys(value).as_deref() != Some("code,message") {
        return Err(GoalReplayError::new(
            "goal change goal.blockedReason must have exactly code and message fields",
        ));
    }
    let object = value.as_object().expect("record");
    let code = object
        .get("code")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if !is_lower_kebab_case(code) {
        return Err(GoalReplayError::new(
            "goal change goal.blockedReason.code must be lower-kebab-case",
        ));
    }
    let message = object
        .get("message")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if message.trim().is_empty() || message != message.trim() {
        return Err(GoalReplayError::new(
            "goal change goal.blockedReason.message must be non-empty and normalized",
        ));
    }
    Ok(crate::types::GoalBlockReason::new(code, message))
}

/// Decode and validate one snapshot.
pub fn decode_snapshot(value: &Value) -> Result<GoalSnapshot, GoalReplayError> {
    if !is_record(value) {
        return Err(GoalReplayError::new("goal change goal must be a record"));
    }
    let object = value.as_object().expect("record");
    let id = object.get("id").and_then(Value::as_str).unwrap_or_default();
    if id.is_empty() {
        return Err(GoalReplayError::new(
            "goal change goal.id must be a non-empty string",
        ));
    }
    let objective = object
        .get("objective")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if objective.trim().is_empty() || objective != objective.trim() {
        return Err(GoalReplayError::new(
            "goal change goal.objective must be non-empty and normalized",
        ));
    }
    let phase = object
        .get("phase")
        .and_then(Value::as_str)
        .and_then(GoalPhase::parse)
        .ok_or_else(|| GoalReplayError::new("goal change goal.phase is invalid"))?;
    let expected_keys = if phase == GoalPhase::Blocked {
        "blockedReason,id,maxGoalRounds,objective,phase,revision"
    } else {
        "id,maxGoalRounds,objective,phase,revision"
    };
    if sorted_keys(value).as_deref() != Some(expected_keys) {
        return Err(GoalReplayError::new(format!(
            "goal change goal for phase {} must have exactly {expected_keys} fields",
            phase.as_str()
        )));
    }
    let blocked_reason = if phase == GoalPhase::Blocked {
        Some(decode_block_reason(
            object.get("blockedReason").expect("exact keys checked"),
        )?)
    } else {
        None
    };
    Ok(GoalSnapshot {
        id: GoalId::new(id),
        revision: positive_integer(
            object.get("revision").expect("exact keys checked"),
            "goal.revision",
        )?,
        objective: objective.to_owned(),
        phase,
        blocked_reason,
        max_goal_rounds: positive_integer(
            object.get("maxGoalRounds").expect("exact keys checked"),
            "goal.maxGoalRounds",
        )?,
    })
}

/// Decode and validate one ref.
pub fn decode_ref(value: &Value) -> Result<GoalRef, GoalReplayError> {
    if sorted_keys(value).as_deref() != Some("id,revision") {
        return Err(GoalReplayError::new(
            "goal clear tombstone must have exactly id and revision fields",
        ));
    }
    let object = value.as_object().expect("record");
    let id = object.get("id").and_then(Value::as_str).unwrap_or_default();
    if id.is_empty() {
        return Err(GoalReplayError::new(
            "goal clear tombstone id must be a non-empty string",
        ));
    }
    Ok(GoalRef::new(
        id,
        positive_integer(
            object.get("revision").expect("exact keys checked"),
            "cleared.revision",
        )?,
    ))
}

/// Render a scalar for the unsupported-version message the way `String(value)` does.
fn render_scalar(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

/// Decode a value that declares itself as a goal change. Unrelated values
/// return `Ok(None)`; malformed goal changes fail replay loudly.
pub fn decode_goal_change(value: &Value) -> Result<Option<GoalChange>, GoalReplayError> {
    let Some(object) = value.as_object() else {
        return Ok(None);
    };
    if object.get("kind").and_then(Value::as_str) != Some("goal/change") {
        return Ok(None);
    }
    let version = object.get("version").cloned().unwrap_or(Value::Null);
    if crate::types::safe_json_integer(&version) != Some(GOAL_CHANGE_VERSION) {
        return Err(GoalReplayError::new(format!(
            "unsupported goal change version {}",
            render_scalar(&version)
        )));
    }
    let operation = object
        .get("operation")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if operation == "clear" {
        if sorted_keys(value).as_deref() != Some(CLEAR_KEYS) {
            return Err(GoalReplayError::new(format!(
                "goal clear change must have exactly {CLEAR_KEYS} fields"
            )));
        }
        return Ok(Some(GoalChange::Clear(GoalClearChange {
            cleared: decode_ref(object.get("cleared").expect("exact keys checked"))?,
            cleared_at: non_negative_integer(
                object.get("clearedAt").expect("exact keys checked"),
                "clearedAt",
            )?,
        })));
    }
    let Some(operation) = GoalSnapshotOperation::parse(operation) else {
        return Err(GoalReplayError::new("goal change operation is invalid"));
    };
    if sorted_keys(value).as_deref() != Some(SNAPSHOT_KEYS) {
        return Err(GoalReplayError::new(format!(
            "goal snapshot change must have exactly {SNAPSHOT_KEYS} fields"
        )));
    }
    let created_at = non_negative_integer(
        object.get("createdAt").expect("exact keys checked"),
        "createdAt",
    )?;
    let updated_at = non_negative_integer(
        object.get("updatedAt").expect("exact keys checked"),
        "updatedAt",
    )?;
    if updated_at < created_at {
        return Err(GoalReplayError::new(
            "goal change updatedAt cannot precede createdAt",
        ));
    }
    Ok(Some(GoalChange::Snapshot(GoalSnapshotChange {
        operation,
        goal: decode_snapshot(object.get("goal").expect("exact keys checked"))?,
        rounds_started: non_negative_integer(
            object.get("roundsStarted").expect("exact keys checked"),
            "roundsStarted",
        )?,
        created_at,
        updated_at,
    })))
}

/// Narrow one user-message source to a valid goal attribution.
fn goal_source(source: Option<&Value>) -> Result<Option<GoalMessageSource>, GoalReplayError> {
    let Some(object) = source.and_then(Value::as_object) else {
        return Ok(None);
    };
    if object.get("kind").and_then(Value::as_str) != Some("goal") {
        return Ok(None);
    }
    let goal_id = object
        .get("goalId")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let revision = object.get("revision").and_then(safe_integer);
    let round = object.get("round").and_then(safe_integer);
    match (goal_id.is_empty(), revision, round) {
        (false, Some(revision), Some(round)) if revision >= 1 && round >= 1 => {
            Ok(Some(GoalMessageSource {
                goal_id: GoalId::new(goal_id),
                revision,
                round,
            }))
        }
        _ => Err(GoalReplayError::new("goal message source is invalid")),
    }
}

fn require_same_definition(
    current: &GoalSnapshot,
    next: &GoalSnapshot,
    operation: GoalOperation,
) -> Result<(), GoalReplayError> {
    if next.objective != current.objective || next.max_goal_rounds != current.max_goal_rounds {
        return Err(GoalReplayError::new(format!(
            "goal {} cannot change objective or maxGoalRounds",
            operation.as_str()
        )));
    }
    Ok(())
}

fn require_next_revision(
    current: &GoalSnapshot,
    next: &GoalRef,
    operation: GoalOperation,
) -> Result<(), GoalReplayError> {
    if next.id != current.id || next.revision != current.revision + 1 {
        return Err(GoalReplayError::new(format!(
            "goal {} must advance the current goal by one revision",
            operation.as_str()
        )));
    }
    Ok(())
}

fn validate_snapshot_transition(
    state: &GoalFoldState,
    change: &GoalSnapshotChange,
    current: &GoalSnapshot,
) -> Result<(), GoalReplayError> {
    let next = &change.goal;
    let operation = change.operation.operation();
    require_next_revision(current, &next.goal_ref(), operation)?;
    let Some(current_updated_at) = state.updated_at else {
        return Err(GoalReplayError::new("current goal fold lacks updatedAt"));
    };
    if change.created_at != state.created_at.unwrap_or_default()
        || change.updated_at < current_updated_at
        || change.rounds_started != state.rounds_started
    {
        return Err(GoalReplayError::new(format!(
            "goal {} does not preserve the current counters and timestamps",
            operation.as_str()
        )));
    }
    match change.operation {
        GoalSnapshotOperation::Edit => {
            if next.phase != current.phase || next.blocked_reason != current.blocked_reason {
                return Err(GoalReplayError::new(
                    "goal edit cannot change phase or blocked reason",
                ));
            }
        }
        GoalSnapshotOperation::Pause => {
            require_same_definition(current, next, operation)?;
            if current.phase != GoalPhase::Active || next.phase != GoalPhase::Paused {
                return Err(GoalReplayError::new(
                    "goal pause has an invalid phase transition",
                ));
            }
        }
        GoalSnapshotOperation::Resume => {
            require_same_definition(current, next, operation)?;
            let resumable = matches!(
                current.phase,
                GoalPhase::Active | GoalPhase::Paused | GoalPhase::Blocked
            );
            if !resumable
                || next.phase != GoalPhase::Active
                || state.rounds_started >= next.max_goal_rounds
            {
                return Err(GoalReplayError::new(
                    "goal resume has an invalid phase transition or exhausted round budget",
                ));
            }
        }
        GoalSnapshotOperation::Complete => {
            require_same_definition(current, next, operation)?;
            if current.phase == GoalPhase::Complete || next.phase != GoalPhase::Complete {
                return Err(GoalReplayError::new(
                    "goal complete has an invalid phase transition",
                ));
            }
        }
        GoalSnapshotOperation::Block => {
            require_same_definition(current, next, operation)?;
            if current.phase != GoalPhase::Active || next.phase != GoalPhase::Blocked {
                return Err(GoalReplayError::new(
                    "goal block has an invalid phase transition",
                ));
            }
        }
        GoalSnapshotOperation::Create => {
            return Err(GoalReplayError::new(
                "goal create cannot be validated as a current-goal transition",
            ));
        }
    }
    Ok(())
}

/// Return the revision identity carried by a snapshot or tombstone.
#[must_use]
pub fn goal_change_ref(change: &GoalChange) -> GoalRef {
    change.goal_ref()
}

/// Validate and apply one decoded change to a mutable accumulator.
pub fn apply_goal_change(
    state: &mut GoalFoldState,
    change: &GoalChange,
) -> Result<(), GoalReplayError> {
    let reference = goal_change_ref(change);
    match change {
        GoalChange::Clear(clear) => {
            let Some(current) = state.goal.clone() else {
                return Err(GoalReplayError::new("goal clear requires a current goal"));
            };
            require_next_revision(&current, &clear.cleared, GoalOperation::Clear)?;
            let Some(updated_at) = state.updated_at else {
                return Err(GoalReplayError::new("current goal fold lacks updatedAt"));
            };
            if clear.cleared_at < updated_at {
                return Err(GoalReplayError::new(
                    "goal clear timestamp cannot precede the current goal update",
                ));
            }
            state.goal = None;
            state.rounds_started = 0;
            state.created_at = None;
            state.updated_at = None;
            state.last_ref = Some(reference);
        }
        GoalChange::Snapshot(snapshot) => {
            if snapshot.operation == GoalSnapshotOperation::Create {
                let blocked_by_current = state
                    .goal
                    .as_ref()
                    .is_some_and(|goal| goal.phase != GoalPhase::Complete);
                if snapshot.goal.revision != 1
                    || snapshot.goal.phase != GoalPhase::Active
                    || snapshot.rounds_started != 0
                    || blocked_by_current
                    || state.seen_goal_ids.contains(&snapshot.goal.id)
                {
                    return Err(GoalReplayError::new(
                        "goal create requires a fresh active revision-one goal with zero rounds",
                    ));
                }
                state.seen_goal_ids.insert(snapshot.goal.id.clone());
            } else {
                let Some(current) = state.goal.clone() else {
                    return Err(GoalReplayError::new(format!(
                        "goal {} requires a current goal",
                        snapshot.operation.as_str()
                    )));
                };
                validate_snapshot_transition(state, snapshot, &current)?;
            }
            state.goal = Some(snapshot.goal.clone());
            state.rounds_started = snapshot.rounds_started;
            state.created_at = Some(snapshot.created_at);
            state.updated_at = Some(snapshot.updated_at);
            state.last_ref = Some(reference);
        }
    }
    Ok(())
}

/// Apply one session event to the strict durable goal fold.
pub fn apply_goal_event(
    state: &mut GoalFoldState,
    event: &SessionEvent,
) -> Result<(), GoalReplayError> {
    apply_goal_event_inner(state, event).map_err(|mut error| {
        if error.seq.is_none() {
            error.seq = Some(event.seq.get());
        }
        error
    })
}

fn apply_goal_event_inner(
    state: &mut GoalFoldState,
    event: &SessionEvent,
) -> Result<(), GoalReplayError> {
    match event.event_type.as_str() {
        "goal/change" => {
            let Some(change) = decode_goal_change(&event.data)? else {
                return Err(GoalReplayError::new(format!(
                    "goal change at session event {} has an invalid kind",
                    event.seq
                )));
            };
            apply_goal_change(state, &change)
        }
        "user/message" => {
            let Some(source) = goal_source(event.data.get("source"))? else {
                return Ok(());
            };
            let current = state.goal.as_ref();
            let invalid = match current {
                None => true,
                Some(current) => {
                    current.phase != GoalPhase::Active
                        || source.goal_id != current.id
                        || source.revision != current.revision
                        || source.round != state.rounds_started + 1
                        || source.round > current.max_goal_rounds
                }
            };
            if invalid {
                return Err(GoalReplayError::new(format!(
                    "goal round at session event {} is not the next admitted round of the active goal",
                    event.seq
                )));
            }
            state.rounds_started = source.round;
            Ok(())
        }
        _ => Ok(()),
    }
}

/// Fold current goal state from a contiguous session event log.
pub fn fold_goal(events: &[SessionEvent]) -> Result<FoldedGoal, GoalReplayError> {
    let mut state = empty_goal_fold_state();
    for event in events {
        apply_goal_event(&mut state, event)?;
    }
    Ok(FoldedGoal {
        goal: state.goal,
        rounds_started: state.rounds_started,
        created_at: state.created_at,
        updated_at: state.updated_at,
        last_ref: state.last_ref,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{goal_round_event, goal_session, snapshot_change};
    use dsh_session::SessionHandle;
    use serde_json::json;

    fn create_change() -> GoalSnapshotChange {
        GoalSnapshotChange {
            operation: GoalSnapshotOperation::Create,
            goal: GoalSnapshot {
                id: GoalId::new("goal-validation"),
                revision: 1,
                objective: "validate".to_owned(),
                phase: GoalPhase::Active,
                blocked_reason: None,
                max_goal_rounds: 2,
            },
            rounds_started: 0,
            created_at: 10,
            updated_at: 10,
        }
    }

    fn mutation(
        current: &GoalSnapshotChange,
        operation: GoalSnapshotOperation,
        phase: GoalPhase,
        rounds_started: u64,
        revision: u64,
    ) -> GoalSnapshotChange {
        GoalSnapshotChange {
            operation,
            goal: GoalSnapshot {
                id: current.goal.id.clone(),
                revision,
                objective: current.goal.objective.clone(),
                phase,
                blocked_reason: (phase == GoalPhase::Blocked).then(|| {
                    crate::types::GoalBlockReason::new(
                        "test-blocker",
                        "Blocked for replay validation.",
                    )
                }),
                max_goal_rounds: current.goal.max_goal_rounds,
            },
            rounds_started,
            created_at: current.created_at,
            updated_at: current.updated_at + 1,
        }
    }

    fn change_value(change: &GoalSnapshotChange) -> Value {
        change.to_value()
    }

    #[test]
    fn folds_an_empty_log() {
        assert_eq!(
            fold_goal(&[]).expect("fold"),
            FoldedGoal {
                goal: None,
                rounds_started: 0,
                created_at: None,
                updated_at: None,
                last_ref: None,
            }
        );
    }

    #[test]
    fn decodes_a_create_and_applies_it() {
        let change = decode_goal_change(&change_value(&create_change()))
            .expect("decode")
            .expect("goal change");
        assert_eq!(change.operation(), GoalOperation::Create);
        let mut state = empty_goal_fold_state();
        apply_goal_change(&mut state, &change).expect("apply");
        assert_eq!(state.rounds_started(), 0);
        assert_eq!(state.goal().expect("goal").objective, "validate");
        assert_eq!(state.last_ref(), Some(&GoalRef::new("goal-validation", 1)));
    }

    #[test]
    fn ignores_unrelated_values_and_non_goal_round_sources() {
        assert!(decode_goal_change(&Value::Null).expect("decode").is_none());
        assert!(
            decode_goal_change(&json!({"kind": "other"}))
                .expect("decode")
                .is_none()
        );
        let handle = goal_session();
        handle
            .append_user_message(
                "m1",
                vec![json!({"type": "text", "text": "hello"})],
                json!({"kind": "user"}),
            )
            .expect("append");
        assert_eq!(
            fold_goal(&handle.snapshot().events).expect("fold"),
            FoldedGoal {
                goal: None,
                rounds_started: 0,
                created_at: None,
                updated_at: None,
                last_ref: None,
            }
        );
    }

    #[test]
    fn rejects_unsupported_versions_operations_and_extra_fields() {
        let base = create_change();
        let mut versioned = change_value(&base);
        versioned["version"] = json!(2);
        assert_eq!(
            decode_goal_change(&versioned).expect_err("version").message,
            "unsupported goal change version 2"
        );
        let mut exploded = change_value(&base);
        exploded["operation"] = json!("explode");
        assert_eq!(
            decode_goal_change(&exploded)
                .expect_err("operation")
                .message,
            "goal change operation is invalid"
        );
        let mut extra = change_value(&base);
        extra["extra"] = json!(true);
        assert!(
            decode_goal_change(&extra)
                .expect_err("extra")
                .message
                .contains("snapshot change must have exactly")
        );
        let clear = json!({
            "kind": "goal/change", "version": 1, "operation": "clear",
            "cleared": {"id": "x", "revision": 2}, "clearedAt": 1, "extra": true,
        });
        assert!(
            decode_goal_change(&clear)
                .expect_err("clear extra")
                .message
                .contains("clear change must have exactly")
        );
    }

    #[test]
    fn rejects_invalid_create_and_missing_current_mutations() {
        let base = create_change();
        for invalid in [
            GoalSnapshotChange {
                goal: GoalSnapshot {
                    revision: 2,
                    ..base.goal.clone()
                },
                ..base.clone()
            },
            GoalSnapshotChange {
                goal: GoalSnapshot {
                    phase: GoalPhase::Paused,
                    ..base.goal.clone()
                },
                ..base.clone()
            },
            GoalSnapshotChange {
                rounds_started: 1,
                ..base.clone()
            },
        ] {
            let events = goal_round_event(&GoalChange::Snapshot(invalid));
            assert!(
                fold_goal(&events)
                    .expect_err("invalid create")
                    .message
                    .contains("goal create requires")
            );
        }
        let edit = mutation(&base, GoalSnapshotOperation::Edit, GoalPhase::Active, 0, 2);
        assert!(
            fold_goal(&goal_round_event(&GoalChange::Snapshot(edit)))
                .expect_err("edit without goal")
                .message
                .contains("requires a current goal")
        );
        let clear = GoalChange::Clear(GoalClearChange {
            cleared: GoalRef::new(base.goal.id.clone(), 2),
            cleared_at: 12,
        });
        assert!(
            fold_goal(&goal_round_event(&clear))
                .expect_err("clear without goal")
                .message
                .contains("clear requires a current goal")
        );
        let second = GoalSnapshotChange {
            goal: GoalSnapshot {
                id: GoalId::new("goal-second"),
                ..base.goal.clone()
            },
            created_at: 20,
            updated_at: 20,
            ..base.clone()
        };
        let events = goal_round_event(&GoalChange::Snapshot(second));
        let mut with_first = goal_round_event(&GoalChange::Snapshot(base));
        with_first.extend(events);
        assert!(
            fold_goal(&with_first)
                .expect_err("second create")
                .message
                .contains("goal create requires")
        );
    }

    #[test]
    fn rejects_stale_identity_counters_timestamps_and_definition_changes() {
        let base = create_change();
        let invalid = [
            GoalSnapshotChange {
                goal: GoalSnapshot {
                    id: GoalId::new("goal-wrong"),
                    revision: 2,
                    ..base.goal.clone()
                },
                ..mutation(&base, GoalSnapshotOperation::Edit, GoalPhase::Active, 0, 2)
            },
            mutation(&base, GoalSnapshotOperation::Edit, GoalPhase::Active, 0, 3),
            GoalSnapshotChange {
                created_at: 11,
                ..mutation(&base, GoalSnapshotOperation::Edit, GoalPhase::Active, 0, 2)
            },
            GoalSnapshotChange {
                updated_at: 9,
                ..mutation(&base, GoalSnapshotOperation::Edit, GoalPhase::Active, 0, 2)
            },
            mutation(&base, GoalSnapshotOperation::Edit, GoalPhase::Active, 1, 2),
        ];
        for change in invalid {
            let mut events = goal_round_event(&GoalChange::Snapshot(base.clone()));
            events.extend(goal_round_event(&GoalChange::Snapshot(change)));
            assert!(fold_goal(&events).is_err());
        }
    }

    #[test]
    fn rejects_invalid_replayed_lifecycle_transitions() {
        let base = create_change();
        for (operation, phase) in [
            (GoalSnapshotOperation::Edit, GoalPhase::Paused),
            (GoalSnapshotOperation::Pause, GoalPhase::Active),
            (GoalSnapshotOperation::Resume, GoalPhase::Paused),
            (GoalSnapshotOperation::Complete, GoalPhase::Active),
            (GoalSnapshotOperation::Block, GoalPhase::Active),
        ] {
            let change = mutation(&base, operation, phase, 0, 2);
            let mut events = goal_round_event(&GoalChange::Snapshot(base.clone()));
            events.extend(goal_round_event(&GoalChange::Snapshot(change)));
            assert!(fold_goal(&events).is_err(), "{operation:?} {phase:?}");
        }
        let paused = mutation(&base, GoalSnapshotOperation::Pause, GoalPhase::Paused, 2, 2);
        let exhausted = mutation(
            &GoalSnapshotChange {
                goal: GoalSnapshot {
                    max_goal_rounds: 2,
                    ..paused.goal.clone()
                },
                ..paused.clone()
            },
            GoalSnapshotOperation::Resume,
            GoalPhase::Active,
            2,
            3,
        );
        let mut events = goal_round_event(&GoalChange::Snapshot(base.clone()));
        events.push(goal_round(1));
        events.push(goal_round(2));
        events.extend(goal_round_event(&GoalChange::Snapshot(paused)));
        events.extend(goal_round_event(&GoalChange::Snapshot(exhausted)));
        assert!(
            fold_goal(&events)
                .expect_err("exhausted")
                .message
                .contains("exhausted round budget")
        );
    }

    fn goal_round(round: u64) -> SessionEvent {
        goal_round_event_for("goal-validation", 1, round)
    }

    fn goal_round_event_for(goal_id: &str, revision: u64, round: u64) -> SessionEvent {
        SessionEvent {
            seq: SessionSeq::new(0),
            time: 1,
            event_type: "user/message".to_owned(),
            data: json!({
                "role": "user",
                "id": format!("round-{round}"),
                "content": [{"type": "text", "text": format!("round {round}")}],
                "source": {
                    "kind": "goal", "goalId": goal_id, "revision": revision, "round": round,
                },
            }),
            ignorable: false,
            source_event_seqs: Vec::new(),
            surface_op: Some(dsh_session::SurfaceOp::Append),
        }
    }

    #[test]
    fn rejects_invalid_clear_continuity_and_goal_id_reuse() {
        let base = create_change();
        let stale_clear = GoalChange::Clear(GoalClearChange {
            cleared: GoalRef::new(base.goal.id.clone(), 3),
            cleared_at: 11,
        });
        let mut events = goal_round_event(&GoalChange::Snapshot(base.clone()));
        events.extend(goal_round_event(&stale_clear));
        assert!(
            fold_goal(&events)
                .expect_err("stale clear")
                .message
                .contains("advance the current goal")
        );
        let early_clear = GoalChange::Clear(GoalClearChange {
            cleared: GoalRef::new(base.goal.id.clone(), 2),
            cleared_at: 9,
        });
        let mut events = goal_round_event(&GoalChange::Snapshot(base.clone()));
        events.extend(goal_round_event(&early_clear));
        assert!(
            fold_goal(&events)
                .expect_err("early clear")
                .message
                .contains("timestamp cannot precede")
        );

        let complete = mutation(
            &base,
            GoalSnapshotOperation::Complete,
            GoalPhase::Complete,
            0,
            2,
        );
        let same_id = GoalSnapshotChange {
            goal: GoalSnapshot {
                revision: 1,
                ..base.goal.clone()
            },
            created_at: 20,
            updated_at: 20,
            ..base.clone()
        };
        let mut events = goal_round_event(&GoalChange::Snapshot(base.clone()));
        events.extend(goal_round_event(&GoalChange::Snapshot(complete.clone())));
        events.extend(goal_round_event(&GoalChange::Snapshot(same_id.clone())));
        assert!(
            fold_goal(&events)
                .expect_err("reuse after complete")
                .message
                .contains("fresh active revision-one")
        );

        let second = GoalSnapshotChange {
            goal: GoalSnapshot {
                id: GoalId::new("goal-second"),
                ..base.goal.clone()
            },
            created_at: 20,
            updated_at: 20,
            ..base.clone()
        };
        let second_complete = mutation(
            &second,
            GoalSnapshotOperation::Complete,
            GoalPhase::Complete,
            0,
            2,
        );
        let reused = GoalSnapshotChange {
            created_at: 30,
            updated_at: 30,
            ..same_id.clone()
        };
        let mut events = goal_round_event(&GoalChange::Snapshot(base.clone()));
        events.extend(goal_round_event(&GoalChange::Snapshot(complete.clone())));
        events.extend(goal_round_event(&GoalChange::Snapshot(second)));
        events.extend(goal_round_event(&GoalChange::Snapshot(second_complete)));
        events.extend(goal_round_event(&GoalChange::Snapshot(reused)));
        assert!(
            fold_goal(&events)
                .expect_err("non-adjacent reuse")
                .message
                .contains("fresh active revision-one")
        );

        let clear = GoalChange::Clear(GoalClearChange {
            cleared: GoalRef::new(base.goal.id.clone(), 2),
            cleared_at: 11,
        });
        let mut events = goal_round_event(&GoalChange::Snapshot(base));
        events.extend(goal_round_event(&clear));
        events.extend(goal_round_event(&GoalChange::Snapshot(same_id)));
        assert!(
            fold_goal(&events)
                .expect_err("reuse after clear")
                .message
                .contains("fresh active revision-one")
        );
    }

    #[test]
    fn rejects_non_positive_goal_round_sources() {
        let event = goal_round_event_for("goal-missing-meta", 1, 0);
        assert_eq!(
            fold_goal(&[event]).expect_err("round zero").message,
            "goal message source is invalid"
        );
    }

    #[test]
    fn rejects_rounds_attributed_to_another_goal() {
        let base = create_change();
        let mut events = goal_round_event(&GoalChange::Snapshot(base));
        events.push(goal_round_event_for("goal-other", 1, 1));
        assert!(
            fold_goal(&events)
                .expect_err("other goal round")
                .message
                .contains("not the next admitted round")
        );
    }

    #[test]
    fn rejects_malformed_snapshots_refs_counters_and_timestamps() {
        let base = create_change();
        let value = change_value(&base);
        let bad_goals = [
            json!(null),
            json!({"extra": true}),
            json!({"id": "", "revision": 1, "objective": "x", "phase": "active", "maxGoalRounds": 4}),
            json!({"id": "x", "revision": 1, "objective": " ", "phase": "active", "maxGoalRounds": 4}),
            json!({"id": "x", "revision": 1, "objective": " padded ", "phase": "active", "maxGoalRounds": 4}),
            json!({"id": "x", "revision": 1, "objective": "x", "phase": "unknown", "maxGoalRounds": 4}),
            json!({"id": "x", "revision": 1, "objective": "x", "phase": "active", "blockedReason": {"code": "unexpected", "message": "Only blocked goals have reasons."}, "maxGoalRounds": 4}),
            json!({"id": "x", "revision": 1, "objective": "x", "phase": "blocked", "maxGoalRounds": 4}),
            json!({"id": "x", "revision": 1, "objective": "x", "phase": "blocked", "blockedReason": null, "maxGoalRounds": 4}),
            json!({"id": "x", "revision": 1, "objective": "x", "phase": "blocked", "blockedReason": {"code": "test-blocker", "message": "Valid.", "extra": true}, "maxGoalRounds": 4}),
            json!({"id": "x", "revision": 1, "objective": "x", "phase": "blocked", "blockedReason": {"code": "NOT_CANONICAL", "message": "Bad code."}, "maxGoalRounds": 4}),
            json!({"id": "x", "revision": 1, "objective": "x", "phase": "blocked", "blockedReason": {"code": "test-blocker", "message": " padded "}, "maxGoalRounds": 4}),
            json!({"id": "x", "revision": 0, "objective": "x", "phase": "active", "maxGoalRounds": 4}),
            json!({"id": "x", "revision": 1, "objective": "x", "phase": "active", "maxGoalRounds": -1}),
        ];
        for goal in bad_goals {
            let mut candidate = value.clone();
            candidate["goal"] = goal;
            assert!(decode_goal_change(&candidate).is_err());
        }

        let mut negative_rounds = value.clone();
        negative_rounds["roundsStarted"] = json!(-1);
        assert!(
            decode_goal_change(&negative_rounds)
                .expect_err("rounds")
                .message
                .contains("roundsStarted")
        );
        let mut negative_created = value.clone();
        negative_created["createdAt"] = json!(-1);
        assert!(
            decode_goal_change(&negative_created)
                .expect_err("createdAt")
                .message
                .contains("createdAt")
        );
        let mut early_update = value.clone();
        early_update["updatedAt"] = json!(9);
        assert!(
            decode_goal_change(&early_update)
                .expect_err("precede")
                .message
                .contains("cannot precede")
        );
        let null_cleared = json!({
            "kind": "goal/change", "version": 1, "operation": "clear", "cleared": null, "clearedAt": 1,
        });
        assert!(
            decode_goal_change(&null_cleared)
                .expect_err("tombstone")
                .message
                .contains("tombstone")
        );
        let empty_cleared = json!({
            "kind": "goal/change", "version": 1, "operation": "clear",
            "cleared": {"id": "", "revision": 1}, "clearedAt": 1,
        });
        assert!(
            decode_goal_change(&empty_cleared)
                .expect_err("empty id")
                .message
                .contains("non-empty")
        );
        let zero_revision = json!({
            "kind": "goal/change", "version": 1, "operation": "clear",
            "cleared": {"id": "x", "revision": 0}, "clearedAt": 1,
        });
        assert!(
            decode_goal_change(&zero_revision)
                .expect_err("zero revision")
                .message
                .contains("positive safe integer")
        );
    }

    #[test]
    fn folds_a_clear_tombstone_after_a_snapshot() {
        let base = create_change();
        let clear = GoalChange::Clear(GoalClearChange {
            cleared: GoalRef::new(base.goal.id.clone(), 2),
            cleared_at: 20,
        });
        let mut events = goal_round_event(&GoalChange::Snapshot(base.clone()));
        events.extend(goal_round_event(&clear));
        assert_eq!(
            fold_goal(&events).expect("fold"),
            FoldedGoal {
                goal: None,
                rounds_started: 0,
                created_at: None,
                updated_at: None,
                last_ref: Some(GoalRef::new(base.goal.id, 2)),
            }
        );
    }

    #[test]
    fn retained_failure_uses_the_event_position() {
        let mut state = empty_goal_fold_state();
        let mut event = goal_round_event_for("goal-validation", 1, 1);
        event.seq = SessionSeq::new(7);
        let error = apply_goal_event(&mut state, &event).expect_err("no current goal");
        assert_eq!(
            error.strict_message(),
            "goal replay failed at session event 7: goal round at session event 7 is not the next admitted round of the active goal"
        );
        assert_eq!(error.into_goal_error().code, GoalErrorCode::StateCorrupt);
    }

    #[test]
    fn snapshot_change_helper_matches_the_decoder() {
        let session: SessionHandle = goal_session();
        let change = snapshot_change();
        session
            .append("goal/change", change.to_value(), None, Vec::new())
            .expect("append");
        let folded = fold_goal(&session.snapshot().events).expect("fold");
        assert_eq!(folded.goal.expect("goal").objective, change.goal.objective);
    }
}
