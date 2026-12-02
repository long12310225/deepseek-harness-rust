//! `PlanMode`: logged plan state, the step-boundary append, prompt guidance,
//! and progressive exit-tool admission.
//!
//! Port of `PlanModeController` (`ctx.planMode`) in
//! `@deepseek-ai/dsh-plan-mode/src/index.ts`. The oracle keeps the state in a
//! session-projection unit and appends `plan/mode` from a prepended
//! `agent/pre-step` listener. The Rust port has no projection registry, so state
//! is always folded from the owning session log, and the step boundary is the
//! explicit [`PlanMode::on_pre_step`] call.

use crate::fold::{fold_plan, plan_projection, selected_active};
use crate::types::{
    PlanModeError, PlanModeErrorCode, PlanNarration, PlanProjection, PlanSelection, PlanUnitState,
    SetOutcome,
};
use dsh_session::SessionHandle;
use serde_json::json;
use std::collections::HashMap;
use std::sync::Mutex;

/// System-prompt section name carrying the deployment guidance.
pub const PLAN_POLICY_SECTION: &str = "plan:policy";
/// System-prompt section name stating whether plan mode is in force.
pub const PLAN_STATUS_SECTION: &str = "plan:status";
/// Retirement notice shown after the plan-mode plugin unloads.
pub const PLAN_POLICY_RETIREMENT: &str =
    "Plan mode is no longer available. Its instructions no longer apply.";
/// Retirement notice for the status section.
pub const PLAN_STATUS_RETIREMENT: &str = "Plan mode is inactive.";
/// Conditional introduction that precedes the configured guidance.
pub const POLICY_INTRODUCTION: &str =
    "The following instructions apply only while plan mode is active.";
/// Status text while plan mode is active.
pub const STATUS_ACTIVE: &str = "Plan mode is active. Follow the plan-mode instructions.";
/// Status text after plan mode has been left.
pub const STATUS_INACTIVE: &str =
    "Plan mode is inactive. The plan-mode instructions no longer apply.";
/// Notice appended when a user selection enters plan mode.
pub const NARRATION_ENTER: &str = "The user switched this session to plan mode.";
/// Notice appended when a user selection leaves plan mode.
pub const NARRATION_LEAVE: &str = "The user switched this session back to the default mode.";

/// Deployment-owned plan guidance.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlanModeConfig {
    /// Guidance rendered as the `plan:policy` prompt section.
    pub section: String,
}

/// Validate deployment-owned plan guidance.
///
/// A missing or non-string `section` and unknown keys are rejected by the Rust
/// type; only the oracle's blank-section failure is representable:
/// `PlanModeConfig needs a non-empty `section``.
pub fn resolve_config(config: PlanModeConfig) -> Result<PlanModeConfig, String> {
    if config.section.trim().is_empty() {
        return Err("PlanModeConfig needs a non-empty `section`".to_owned());
    }
    Ok(config)
}

/// Latest selection per session awaiting the next accepted in-turn pre-step.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct PendingIntent {
    active: bool,
    narrate: bool,
}

/// `ctx.planMode`: logged plan state, step-boundary append, and prompt guidance.
pub struct PlanMode {
    section: String,
    pending: Mutex<HashMap<String, PendingIntent>>,
}

impl std::fmt::Debug for PlanMode {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("PlanMode")
            .field("section", &self.section)
            .finish_non_exhaustive()
    }
}

impl PlanMode {
    /// Build the service from deployment configuration.
    pub fn new(config: PlanModeConfig) -> Result<Self, String> {
        let config = resolve_config(config)?;
        Ok(Self {
            section: config.section,
            pending: Mutex::new(HashMap::new()),
        })
    }

    /// The validated deployment guidance.
    #[must_use]
    pub fn section(&self) -> &str {
        &self.section
    }

    /// Folded host state for one session.
    #[must_use]
    pub fn state(&self, session: &SessionHandle) -> PlanUnitState {
        fold_plan(&session.snapshot().events)
    }

    /// The projection's `{ active, pending }` wire value, folded from the log.
    #[must_use]
    pub fn projection(&self, session: &SessionHandle) -> PlanProjection {
        plan_projection(&self.state(session))
    }

    /// The logged state plus a selected state awaiting the next pre-step.
    #[must_use]
    pub fn get(&self, session: &SessionHandle) -> PlanSelection {
        PlanSelection {
            active: self.state(session).active,
            pending: self.pending_flag(session),
        }
    }

    /// Whether the committed state is plan mode.
    #[must_use]
    pub fn logged_active(&self, session: &SessionHandle) -> bool {
        self.state(session).active
    }

    /// Whether `exit_plan_mode` should be offered to this session.
    ///
    /// Disclosure is progressive: the tool appears once plan mode is selected
    /// or has been entered, and stays after leaving.
    #[must_use]
    pub fn should_offer_exit(&self, session: &SessionHandle) -> bool {
        let state = self.state(session);
        selected_active(&state, self.pending_flag(session)) || state.entered
    }

    /// Select whether plan mode should be active.
    ///
    /// Between turns the change is appended immediately because no in-turn
    /// pre-step will run until another prompt starts a turn. During an open turn
    /// the selection stays pending until the next accepted in-turn pre-step.
    pub fn set(&self, session: &SessionHandle, active: bool) -> Result<SetOutcome, PlanModeError> {
        let id = session_id(session);
        let logged = self.logged_active(session);
        let pending = self.pending_intent(&id);
        let target = pending.map_or(logged, |pending| pending.active);
        if active == target {
            return Ok(SetOutcome::Noop);
        }
        if has_open_turn(session) {
            self.pending
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .insert(
                    id,
                    PendingIntent {
                        active,
                        narrate: true,
                    },
                );
            return Ok(if logged == active {
                SetOutcome::Cancelled
            } else {
                SetOutcome::Queued
            });
        }
        if active == logged {
            self.pending
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .remove(&id);
            return Ok(SetOutcome::Cancelled);
        }
        self.append_mode(session, active)?;
        self.pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&id);
        let narration = narration(active);
        self.append_narration(session, &narration)?;
        Ok(SetOutcome::Committed)
    }

    /// Commit a pending selection at an accepted in-turn pre-step.
    ///
    /// The caller invokes this only after the step proposal is accepted. The
    /// `plan/mode` event and, for a user selection, its notice are appended
    /// here; the returned narration is for presentation and must not be
    /// appended a second time. An append failure leaves the selection pending
    /// for a later accepted step and must not block the turn.
    pub fn on_pre_step(
        &self,
        session: &SessionHandle,
    ) -> Result<Option<PlanNarration>, PlanModeError> {
        let id = session_id(session);
        let Some(pending) = self.pending_intent(&id) else {
            return Ok(None);
        };
        let logged = self.logged_active(session);
        if pending.active == logged {
            self.pending
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .remove(&id);
            return Ok(None);
        }
        self.append_mode(session, pending.active)?;
        // Delete only after the durable write succeeds so a later accepted
        // in-turn pre-step can retry a failed append.
        self.pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&id);
        if !pending.narrate {
            return Ok(None);
        }
        let narration = narration(pending.active);
        self.append_narration(session, &narration)?;
        Ok(Some(narration))
    }

    /// Queue a silent transition whose result already narrates itself.
    ///
    /// The exit tool uses this after an approved review so plan guidance stays in
    /// force for the rest of the assistant's current tool batch.
    pub fn queue_silent(&self, session: &SessionHandle, active: bool) {
        self.pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(
                session_id(session),
                PendingIntent {
                    active,
                    narrate: false,
                },
            );
    }

    /// The `plan:policy` section text, when plan mode has been entered or selected.
    #[must_use]
    pub fn policy_text(&self, session: &SessionHandle) -> Option<String> {
        let state = self.state(session);
        let selected = self.pending_flag(session);
        if !state.entered && selected != Some(true) {
            return None;
        }
        Some(format!("{POLICY_INTRODUCTION}\n\n{}", self.section))
    }

    /// The `plan:status` section text, when plan mode has ever been entered.
    #[must_use]
    pub fn status_text(&self, session: &SessionHandle) -> Option<String> {
        let state = self.state(session);
        let active = self.pending_flag(session).unwrap_or(state.active);
        if !state.entered && !active {
            return None;
        }
        Some(
            if active {
                STATUS_ACTIVE
            } else {
                STATUS_INACTIVE
            }
            .to_owned(),
        )
    }

    /// Release process-local selection state for one disposed session.
    pub fn forget(&self, session: &SessionHandle) {
        self.pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&session_id(session));
    }

    fn pending_intent(&self, id: &str) -> Option<PendingIntent> {
        self.pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(id)
            .copied()
    }

    fn pending_flag(&self, session: &SessionHandle) -> Option<bool> {
        self.pending_intent(&session_id(session))
            .map(|pending| pending.active)
    }

    fn append_mode(&self, session: &SessionHandle, active: bool) -> Result<(), PlanModeError> {
        session
            .append("plan/mode", json!({"active": active}), None, Vec::new())
            .map(|_| ())
            .map_err(|error| PlanModeError::new(PlanModeErrorCode::AppendFailed, error.to_string()))
    }

    fn append_narration(
        &self,
        session: &SessionHandle,
        narration: &PlanNarration,
    ) -> Result<(), PlanModeError> {
        session
            .append_user_message(
                narration.id.clone(),
                narration.content.clone(),
                narration.source.clone(),
            )
            .map(|_| ())
            .map_err(|error| PlanModeError::new(PlanModeErrorCode::AppendFailed, error.to_string()))
    }
}

/// Build the notice accompanying a committed user-selected transition.
#[must_use]
pub fn narration(active: bool) -> PlanNarration {
    let text = if active {
        NARRATION_ENTER
    } else {
        NARRATION_LEAVE
    };
    PlanNarration {
        id: uuid::Uuid::new_v4().to_string(),
        content: vec![json!({"type": "text", "text": text})],
        source: json!({"kind": "plan-mode", "form": "notice", "summary": text}),
    }
}

fn session_id(session: &SessionHandle) -> String {
    session.header().id.to_string()
}

/// Whether the log has an open (unclosed) turn.
fn has_open_turn(session: &SessionHandle) -> bool {
    let mut open = false;
    for event in session.snapshot().events {
        match event.event_type.as_str() {
            "turn/start" => open = true,
            "turn/end" => open = false,
            _ => {}
        }
    }
    open
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{
        append_plan_mode, close_turn, commit_plan_mode, open_turn, plan_session, run_plan_command,
    };

    fn mode() -> PlanMode {
        PlanMode::new(PlanModeConfig {
            section: "Test plan mode instructions.".to_owned(),
        })
        .expect("config")
    }

    fn notice_texts(session: &SessionHandle) -> Vec<String> {
        session
            .snapshot()
            .events
            .iter()
            .filter(|event| {
                event.event_type == "user/message"
                    && event.data["source"]["kind"].as_str() != Some("user")
            })
            .map(|event| {
                event.data["content"]
                    .as_array()
                    .map(|content| {
                        content
                            .iter()
                            .filter_map(|block| block["text"].as_str())
                            .collect::<Vec<_>>()
                            .join("")
                    })
                    .unwrap_or_default()
            })
            .collect()
    }

    #[test]
    fn requires_non_empty_guidance() {
        assert_eq!(
            PlanMode::new(PlanModeConfig {
                section: "   ".to_owned()
            })
            .expect_err("blank section"),
            "PlanModeConfig needs a non-empty `section`"
        );
        let resolved = resolve_config(PlanModeConfig {
            section: "Policy.".to_owned(),
        })
        .expect("config");
        assert_eq!(resolved.section, "Policy.");
        assert_eq!(mode().section(), "Test plan mode instructions.");
    }

    #[test]
    fn reads_the_folded_state() {
        let session = plan_session();
        let mode = mode();
        assert_eq!(
            mode.get(&session),
            PlanSelection {
                active: false,
                pending: None
            }
        );
        append_plan_mode(&session, true);
        assert_eq!(
            mode.get(&session),
            PlanSelection {
                active: true,
                pending: None
            }
        );
        assert_eq!(
            mode.projection(&session),
            PlanProjection {
                active: true,
                pending: false
            }
        );
    }

    #[test]
    fn selects_inactive_as_the_exit_target_during_an_open_turn() {
        let session = plan_session();
        let mode = mode();
        append_plan_mode(&session, true);
        open_turn(&session, 0);
        assert_eq!(mode.set(&session, false).expect("set"), SetOutcome::Queued);
        assert_eq!(
            mode.get(&session),
            PlanSelection {
                active: true,
                pending: Some(false)
            }
        );
        // The log-only projection still reports the committed state until the
        // selected state is appended at the next accepted pre-step.
        assert_eq!(
            mode.projection(&session),
            PlanProjection {
                active: true,
                pending: false
            }
        );
    }

    #[test]
    fn drops_a_noop_selection() {
        let session = plan_session();
        let mode = mode();
        open_turn(&session, 0);
        assert_eq!(mode.set(&session, false).expect("noop"), SetOutcome::Noop);
        assert_eq!(mode.get(&session).pending, None);
        assert_eq!(mode.set(&session, true).expect("queue"), SetOutcome::Queued);
        assert_eq!(mode.set(&session, true).expect("repeat"), SetOutcome::Noop);
        assert_eq!(
            mode.get(&session),
            PlanSelection {
                active: false,
                pending: Some(true)
            }
        );
    }

    #[test]
    fn a_between_turns_selection_commits_immediately() {
        let session = plan_session();
        let mode = mode();
        assert_eq!(
            mode.set(&session, true).expect("set"),
            SetOutcome::Committed
        );
        assert!(mode.logged_active(&session));
        assert_eq!(
            mode.get(&session),
            PlanSelection {
                active: true,
                pending: None
            }
        );
        assert_eq!(
            notice_texts(&session),
            vec!["The user switched this session to plan mode."]
        );
        assert_eq!(
            mode.set(&session, false).expect("set"),
            SetOutcome::Committed
        );
        assert!(!mode.logged_active(&session));
        // A later boundary finds nothing pending — no double append.
        assert_eq!(mode.on_pre_step(&session).expect("boundary"), None);
        assert_eq!(
            session
                .snapshot()
                .events
                .iter()
                .filter(|event| event.event_type == "plan/mode")
                .count(),
            2
        );
    }

    #[test]
    fn a_between_turns_reversal_cancels_without_logging() {
        let session = plan_session();
        let mode = mode();
        open_turn(&session, 0);
        assert_eq!(mode.set(&session, true).expect("queue"), SetOutcome::Queued);
        close_turn(&session, 0);
        assert_eq!(
            mode.set(&session, false).expect("cancel"),
            SetOutcome::Cancelled
        );
        assert!(
            session
                .snapshot()
                .events
                .iter()
                .all(|event| event.event_type != "plan/mode")
        );
        assert_eq!(mode.get(&session).pending, None);
    }

    #[test]
    fn narrates_every_between_turns_transition() {
        let session = plan_session();
        let mode = mode();
        mode.set(&session, true).expect("on");
        mode.set(&session, false).expect("off");
        mode.set(&session, true).expect("on");
        assert_eq!(mode.set(&session, true).expect("noop"), SetOutcome::Noop);
        assert_eq!(
            notice_texts(&session),
            vec![
                "The user switched this session to plan mode.",
                "The user switched this session back to the default mode.",
                "The user switched this session to plan mode.",
            ]
        );
        let notices: Vec<_> = session
            .snapshot()
            .events
            .into_iter()
            .filter(|event| event.event_type == "user/message")
            .collect();
        assert_eq!(notices[0].data["source"]["kind"], "plan-mode");
        assert_eq!(notices[0].data["source"]["form"], "notice");
        assert_eq!(notices[0].data["source"]["summary"], NARRATION_ENTER);
    }

    #[test]
    fn the_boundary_flush_is_inert_without_a_selection() {
        let session = plan_session();
        let mode = mode();
        assert_eq!(mode.on_pre_step(&session).expect("inert"), None);
        assert!(
            session
                .snapshot()
                .events
                .iter()
                .all(|event| event.event_type != "plan/mode")
        );
    }

    #[test]
    fn flushes_from_the_pre_step_boundary() {
        let session = plan_session();
        let mode = mode();
        open_turn(&session, 0);
        mode.set(&session, true).expect("queue");
        let narration = mode.on_pre_step(&session).expect("flush").expect("notice");
        assert!(mode.logged_active(&session));
        assert_eq!(
            mode.get(&session),
            PlanSelection {
                active: true,
                pending: None
            }
        );
        assert_eq!(narration.source["kind"], "plan-mode");
        assert_eq!(
            notice_texts(&session),
            vec!["The user switched this session to plan mode."]
        );
    }

    #[test]
    fn nets_out_a_flip_sequence_that_returns_to_the_folded_mode() {
        let session = plan_session();
        let mode = mode();
        open_turn(&session, 0);
        mode.set(&session, true).expect("on");
        mode.set(&session, false).expect("off");
        assert_eq!(mode.on_pre_step(&session).expect("flush"), None);
        assert!(
            session
                .snapshot()
                .events
                .iter()
                .all(|event| event.event_type != "plan/mode")
        );
        assert!(notice_texts(&session).is_empty());
    }

    #[test]
    fn narrates_a_pending_transition_only_once() {
        let session = plan_session();
        let mode = mode();
        open_turn(&session, 0);
        mode.set(&session, true).expect("queue");
        assert!(mode.on_pre_step(&session).expect("flush").is_some());
        assert_eq!(mode.on_pre_step(&session).expect("flush"), None);
        assert_eq!(notice_texts(&session).len(), 1);
    }

    #[test]
    fn renders_policy_and_status_sections() {
        let session = plan_session();
        let mode = mode();
        assert_eq!(mode.policy_text(&session), None);
        assert_eq!(mode.status_text(&session), None);
        mode.set(&session, true).expect("on");
        assert_eq!(
            mode.policy_text(&session),
            Some(
                "The following instructions apply only while plan mode is active.\n\nTest plan \
                 mode instructions."
                    .to_owned()
            )
        );
        assert_eq!(mode.status_text(&session), Some(STATUS_ACTIVE.to_owned()));
        mode.set(&session, false).expect("off");
        // The policy stays registered after exit; only the status changes.
        assert!(mode.policy_text(&session).is_some());
        assert_eq!(mode.status_text(&session), Some(STATUS_INACTIVE.to_owned()));
        assert_eq!(
            PLAN_POLICY_RETIREMENT,
            "Plan mode is no longer available. Its instructions no longer apply."
        );
        assert_eq!(PLAN_STATUS_RETIREMENT, "Plan mode is inactive.");
        assert_eq!(PLAN_POLICY_SECTION, "plan:policy");
        assert_eq!(PLAN_STATUS_SECTION, "plan:status");
    }

    #[test]
    fn offers_the_exit_tool_once_selected_or_entered() {
        let session = plan_session();
        let mode = mode();
        assert!(!mode.should_offer_exit(&session));
        open_turn(&session, 0);
        mode.set(&session, true).expect("select");
        assert!(mode.should_offer_exit(&session));
        mode.set(&session, false).expect("cancel");
        assert!(!mode.should_offer_exit(&session));
        commit_plan_mode(&session, true, 0);
        assert!(mode.should_offer_exit(&session));
        commit_plan_mode(&session, false, 1);
        assert!(mode.should_offer_exit(&session));
    }

    #[test]
    fn queues_a_silent_exit_without_narration() {
        let session = plan_session();
        let mode = mode();
        append_plan_mode(&session, true);
        open_turn(&session, 0);
        mode.queue_silent(&session, false);
        assert_eq!(
            mode.get(&session),
            PlanSelection {
                active: true,
                pending: Some(false)
            }
        );
        assert_eq!(mode.on_pre_step(&session).expect("flush"), None);
        assert!(!mode.logged_active(&session));
        assert!(notice_texts(&session).is_empty());
    }

    #[test]
    fn a_logged_plan_selection_reads_pending_until_plan_mode_records_it() {
        let session = plan_session();
        let mode = mode();
        run_plan_command(&session, "", 0);
        assert!(mode.projection(&session).pending);
        commit_plan_mode(&session, true, 1);
        let projection = mode.projection(&session);
        assert!(projection.active);
        assert!(!projection.pending);
    }

    #[test]
    fn forget_releases_process_local_state() {
        let session = plan_session();
        let mode = mode();
        open_turn(&session, 0);
        mode.set(&session, true).expect("queue");
        assert_eq!(mode.get(&session).pending, Some(true));
        mode.forget(&session);
        assert_eq!(mode.get(&session).pending, None);
    }
}
