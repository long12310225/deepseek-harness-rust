//! Pure replay fold of logged plan-mode state.
//!
//! Port of the `planProjectionDefinition.apply` fold in
//! `@deepseek-ai/dsh-plan-mode/src/index.ts`. `/plan` command runs become a
//! candidate target, the paired `command/done` settles it, and each
//! `plan/mode` event commits the logged state.

use crate::types::{PlanCommandRun, PlanProjection, PlanUnitState};
use dsh_session::SessionEvent;
use serde_json::Value;

/// Apply one committed session event to the plan fold.
#[must_use]
pub fn apply_plan_event(state: &PlanUnitState, event: &SessionEvent) -> PlanUnitState {
    match event.event_type.as_str() {
        "command/run" => {
            if event.data.get("name").and_then(Value::as_str) != Some("plan") {
                return state.clone();
            }
            let Some(args) = event.data.get("args").and_then(Value::as_str) else {
                return state.clone();
            };
            let wanted = args.trim() != "off";
            let command_id = event
                .data
                .get("commandId")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            PlanUnitState {
                running: Some(PlanCommandRun { command_id, wanted }),
                ..state.clone()
            }
        }
        "command/done" => {
            let Some(running) = state.running.as_ref() else {
                return state.clone();
            };
            if event.data.get("commandId").and_then(Value::as_str)
                != Some(running.command_id.as_str())
            {
                return state.clone();
            }
            let success = event.data.get("kind").and_then(Value::as_str) == Some("success");
            PlanUnitState {
                wanted: (success && running.wanted != state.active).then_some(running.wanted),
                running: None,
                ..state.clone()
            }
        }
        "plan/mode" => {
            let active = event
                .data
                .get("active")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            PlanUnitState {
                active,
                wanted: None,
                entered: state.entered || active,
                ..state.clone()
            }
        }
        _ => state.clone(),
    }
}

/// Fold the complete plan state from a contiguous session event log.
#[must_use]
pub fn fold_plan(events: &[SessionEvent]) -> PlanUnitState {
    events
        .iter()
        .fold(PlanUnitState::default(), |state, event| {
            apply_plan_event(&state, event)
        })
}

/// Derive the wire projection from logged host state.
#[must_use]
pub fn plan_projection(state: &PlanUnitState) -> PlanProjection {
    let wanted = state
        .running
        .as_ref()
        .map_or(state.wanted, |running| Some(running.wanted));
    PlanProjection {
        active: state.active,
        pending: wanted.is_some_and(|wanted| wanted != state.active),
    }
}

/// The state a proposed step presents: a pending selection, else the logged state.
#[must_use]
pub fn selected_active(state: &PlanUnitState, wanted: Option<bool>) -> bool {
    wanted.unwrap_or(state.active)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{
        commit_plan_mode, plan_session, run_plan_command, settle_plan_command,
    };

    #[test]
    fn folds_the_empty_log_to_inactive_and_not_pending() {
        let state = fold_plan(&[]);
        assert_eq!(state, PlanUnitState::default());
        assert_eq!(
            plan_projection(&state),
            PlanProjection {
                active: false,
                pending: false
            }
        );
    }

    #[test]
    fn a_logged_selection_reads_pending_until_plan_mode_records_it() {
        let session = plan_session();
        let command_id = run_plan_command(&session, "", 0);
        let state = fold_plan(&session.snapshot().events);
        assert_eq!(
            plan_projection(&state),
            PlanProjection {
                active: false,
                pending: true
            }
        );
        settle_plan_command(&session, &command_id, "success");
        assert!(plan_projection(&fold_plan(&session.snapshot().events)).pending);
        commit_plan_mode(&session, true, 0);
        let state = fold_plan(&session.snapshot().events);
        assert_eq!(
            plan_projection(&state),
            PlanProjection {
                active: true,
                pending: false
            }
        );
        assert!(state.entered);
    }

    #[test]
    fn a_failed_settlement_drops_the_selection() {
        let session = plan_session();
        commit_plan_mode(&session, true, 0);
        let command_id = run_plan_command(&session, "off", 0);
        assert!(plan_projection(&fold_plan(&session.snapshot().events)).pending);
        settle_plan_command(&session, &command_id, "error");
        let state = fold_plan(&session.snapshot().events);
        assert_eq!(
            plan_projection(&state),
            PlanProjection {
                active: true,
                pending: false
            }
        );
    }

    #[test]
    fn folds_off_args_other_commands_and_omitted_input() {
        let session = plan_session();
        commit_plan_mode(&session, true, 0);
        session
            .append(
                "command/run",
                serde_json::json!({
                    "commandId": "other-1", "name": "compact", "args": "", "source": {"kind": "user"},
                }),
                None,
                Vec::new(),
            )
            .expect("other command");
        assert!(!plan_projection(&fold_plan(&session.snapshot().events)).pending);
        session
            .append(
                "command/run",
                serde_json::json!({"commandId": "plan-no-input", "name": "plan", "source": {"kind": "user"}}),
                None,
                Vec::new(),
            )
            .expect("no input");
        assert!(!plan_projection(&fold_plan(&session.snapshot().events)).pending);
        run_plan_command(&session, " off", 1);
        assert!(plan_projection(&fold_plan(&session.snapshot().events)).pending);
        commit_plan_mode(&session, false, 1);
        let state = fold_plan(&session.snapshot().events);
        assert_eq!(
            plan_projection(&state),
            PlanProjection {
                active: false,
                pending: false
            }
        );
        assert!(state.entered);
        // Selecting the already-committed state folds to not-pending.
        run_plan_command(&session, "off", 2);
        assert!(!plan_projection(&fold_plan(&session.snapshot().events)).pending);
    }

    #[test]
    fn a_message_argument_targets_plan_mode() {
        let session = plan_session();
        run_plan_command(&session, " sketch the refactor first", 0);
        assert!(plan_projection(&fold_plan(&session.snapshot().events)).pending);
    }

    #[test]
    fn records_that_plan_mode_was_entered_and_keeps_it_after_leaving() {
        let session = plan_session();
        commit_plan_mode(&session, false, 0);
        assert!(!fold_plan(&session.snapshot().events).entered);
        commit_plan_mode(&session, true, 1);
        let state = fold_plan(&session.snapshot().events);
        assert!(state.active);
        assert!(state.entered);
        commit_plan_mode(&session, false, 2);
        let state = fold_plan(&session.snapshot().events);
        assert!(!state.active);
        assert!(state.entered);
    }

    #[test]
    fn cold_replay_recovers_pending_from_the_log_alone() {
        let source = plan_session();
        run_plan_command(&source, "", 0);
        let cold = plan_session();
        for event in source.snapshot().events {
            cold.append(event.event_type, event.data, None, Vec::new())
                .expect("replay");
        }
        assert_eq!(
            plan_projection(&fold_plan(&cold.snapshot().events)),
            PlanProjection {
                active: false,
                pending: true
            }
        );
    }

    #[test]
    fn selected_state_prefers_the_pending_selection() {
        let state = PlanUnitState {
            active: true,
            wanted: Some(false),
            ..PlanUnitState::default()
        };
        assert!(!selected_active(&state, Some(false)));
        assert!(selected_active(&state, None));
    }
}
