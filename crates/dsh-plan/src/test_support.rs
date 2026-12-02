//! Shared fixtures for the plan crate's tests.

use dsh_session::{SessionHandle, SessionHeader, SessionStore};
use dsh_types::SessionId;
use serde_json::json;

/// A fresh empty session.
#[must_use]
pub fn plan_session() -> SessionHandle {
    SessionHandle::new(SessionStore::new(SessionHeader::new(
        SessionId::new("plan-session"),
        1,
    )))
}

/// Append one logged `/plan` selection record (the executor's `command/run` shape).
pub fn run_plan_command(session: &SessionHandle, args: &str, index: u64) -> String {
    let command_id = format!("plan-proj-{index}");
    session
        .append(
            "command/run",
            json!({
                "commandId": command_id,
                "name": "plan",
                "args": args,
                "source": {"kind": "user"},
            }),
            None,
            Vec::new(),
        )
        .expect("command run");
    command_id
}

/// Append the paired settlement for one projected plan command.
pub fn settle_plan_command(session: &SessionHandle, command_id: &str, kind: &str) {
    session
        .append(
            "command/done",
            json!({"commandId": command_id, "kind": kind}),
            None,
            Vec::new(),
        )
        .expect("command done");
}

/// Commit one `plan/mode` flip inside a balanced turn.
pub fn commit_plan_mode(session: &SessionHandle, active: bool, turn: u64) {
    session
        .append("turn/start", json!({"turn": turn}), None, Vec::new())
        .expect("turn start");
    session
        .append("plan/mode", json!({"active": active}), None, Vec::new())
        .expect("plan mode");
    session
        .append(
            "turn/end",
            json!({"turn": turn, "reason": {"kind": "completed"}}),
            None,
            Vec::new(),
        )
        .expect("turn end");
}

/// Open one turn without closing it (the in-turn shape).
pub fn open_turn(session: &SessionHandle, turn: u64) {
    session
        .append("turn/start", json!({"turn": turn}), None, Vec::new())
        .expect("turn start");
}

/// Close the open turn.
pub fn close_turn(session: &SessionHandle, turn: u64) {
    session
        .append(
            "turn/end",
            json!({"turn": turn, "reason": {"kind": "completed"}}),
            None,
            Vec::new(),
        )
        .expect("turn end");
}

/// Append one `plan/mode` event directly (pre-seeded resume shape).
pub fn append_plan_mode(session: &SessionHandle, active: bool) {
    session
        .append("plan/mode", json!({"active": active}), None, Vec::new())
        .expect("plan mode");
}
