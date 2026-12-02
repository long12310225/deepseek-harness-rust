//! Shared fixtures for the goal crate's tests.
//!
//! Every fixture builds a real [`SessionHandle`] and appends the same events the
//! oracle's specs append, so folds and tools are exercised against the durable
//! log rather than an in-memory mirror.

use crate::types::{
    GoalChange, GoalId, GoalPhase, GoalRef, GoalSnapshot, GoalSnapshotChange, GoalSnapshotOperation,
};
use dsh_session::{SessionHandle, SessionHeader, SessionStore};
use dsh_types::SessionId;
use serde_json::json;

/// A fresh empty session.
#[must_use]
pub fn goal_session() -> SessionHandle {
    SessionHandle::new(SessionStore::new(SessionHeader::new(
        SessionId::new("goal-session"),
        1,
    )))
}

/// One valid create change used as the base of replay-validation tests.
#[must_use]
pub fn snapshot_change() -> GoalSnapshotChange {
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

/// Encode one decoded change as one `goal/change` event.
#[must_use]
pub fn goal_change_event(change: &GoalChange) -> dsh_session::SessionEvent {
    dsh_session::SessionEvent {
        seq: dsh_types::SessionSeq::new(0),
        time: 1,
        event_type: "goal/change".to_owned(),
        data: change.to_value(),
        ignorable: false,
        source_event_seqs: Vec::new(),
        surface_op: None,
    }
}

/// Encode one decoded change as the event list a fold consumes.
#[must_use]
pub fn goal_round_event(change: &GoalChange) -> Vec<dsh_session::SessionEvent> {
    vec![goal_change_event(change)]
}

/// Open one turn without closing it (the in-turn shape).
pub fn open_turn(session: &SessionHandle, turn: u64) {
    session
        .append("turn/start", json!({"turn": turn}), None, Vec::new())
        .expect("turn start");
}

/// Append one accepted human user message in the open turn.
pub fn append_human_message(session: &SessionHandle, id: &str) {
    session
        .append_user_message(
            id,
            vec![json!({"type": "text", "text": "human prompt"})],
            json!({"kind": "user"}),
        )
        .expect("human message");
}

/// Append one admitted goal round in the open turn.
pub fn append_goal_round_message(session: &SessionHandle, goal_ref: &GoalRef, round: u64) {
    session
        .append_user_message(
            format!("round-{round}"),
            vec![json!({"type": "text", "text": format!("round {round}")})],
            json!({
                "kind": "goal",
                "goalId": goal_ref.id.to_string(),
                "revision": goal_ref.revision,
                "round": round,
            }),
        )
        .expect("goal round message");
}

/// Append one admitted goal round as a balanced turn.
pub fn append_goal_round(session: &SessionHandle, goal_ref: &GoalRef, round: u64) {
    open_turn(session, round);
    append_goal_round_message(session, goal_ref, round);
    session
        .append(
            "turn/end",
            json!({"turn": round, "reason": {"kind": "completed"}}),
            None,
            Vec::new(),
        )
        .expect("turn end");
}
