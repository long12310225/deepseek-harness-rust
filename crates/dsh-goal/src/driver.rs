//! Same-session goal-round driver.
//!
//! Port of `@deepseek-ai/dsh-goal-round-driver`. The oracle drives rounds from
//! Cordis events (`agent/status` idle, `goal/changed`, `agent/inbox/*`,
//! `session/event`, `agent/pre-step`) and fences admissions with an `inbox`
//! reservation. The Rust port has no agent inbox or event bus, so the same state
//! machine is an explicit API the agent loop calls between turns:
//!
//! ```text
//! loop {
//!     match driver.drive(&session, idle, competing_queued)? {
//!         DriveDecision::Checkpoint => flush(session),
//!         DriveDecision::Queue(message) => queue(message),
//!         DriveDecision::Blocked { .. } | DriveDecision::Idle => break,
//!     }
//! }
//! ```
//!
//! The driver never arms a goal: mounting it over an existing session leaves
//! activation disarmed until an explicit human-authorized resume. At the cap it
//! records the stable `round-limit` blocker; a rejected prompt records
//! `prompt-rejected`; a rejected queue records `queue-failed`.

use crate::prompt::render_goal_round_prompt;
use crate::service::GoalDomain;
use crate::types::{
    GoalActivation, GoalError, GoalId, GoalMessageSource, GoalOperation, GoalPhase, GoalRef,
    GoalView,
};
use dsh_session::SessionHandle;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};

/// Stable blocker code recorded at the configured round cap.
pub const ROUND_LIMIT_CODE: &str = "round-limit";
/// Stable blocker code recorded when the agent rejects the queued round.
pub const QUEUE_FAILED_CODE: &str = "queue-failed";
/// Stable blocker code recorded when a step rejects the claimed round.
pub const PROMPT_REJECTED_CODE: &str = "prompt-rejected";

/// One reserved continuation round, ready to be queued as a user message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RoundMessage {
    /// Identity of the reserved user message.
    pub message_id: String,
    /// One text block carrying `<goal_round>`.
    pub content: Vec<Value>,
    /// `{ kind: 'goal', goalId, revision, round }`.
    pub source: Value,
    /// Positive reserved round.
    pub round: u64,
    /// Exact goal revision the round belongs to.
    pub goal_ref: GoalRef,
}

/// What one drive pass decided.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DriveDecision {
    /// No round may start now.
    Idle,
    /// Flush the session for durability, then call `drive` again.
    Checkpoint,
    /// Queue this message through the agent's normal follow-up path.
    Queue(RoundMessage),
    /// The goal stopped; the durable blocker was already committed.
    Blocked {
        /// Stable blocker code.
        code: &'static str,
        /// Human-readable blocker message.
        message: String,
    },
}

/// The caller must abort the live turn (a host-initiated pause landed mid-step).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CancelTurn;

/// How one finished turn settles continuation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TurnEndOutcome {
    /// Nothing to change.
    None,
    /// Continuation authority was removed; the goal stays in its durable phase.
    Disarmed,
    /// A cancelled goal round is pending; settle it at the next idle point.
    CancelPending,
}

/// Result of settling reserved work at whole-agent idle.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct IdleSettlement {
    /// Identity of a still-queued reservation the caller must withdraw.
    pub withdraw: Option<String>,
    /// Whether the goal was paused.
    pub paused: bool,
}

/// Admission fence outcome for one claimed goal round.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Admission {
    /// The step may enter; the caller marks it as a new request series.
    Enter,
    /// The reservation is stale; reject the step and drive again.
    Reject,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AttemptPhase {
    Queued,
    Claimed,
    Admitted,
}

struct RoundAttempt {
    goal_id: GoalId,
    revision: u64,
    round: u64,
    message_id: String,
    phase: AttemptPhase,
    cancelled: bool,
    stale: bool,
}

struct DriverState {
    session: SessionHandle,
    attempt: Option<RoundAttempt>,
    competing_queued: bool,
    needs_checkpoint: bool,
    stopped: bool,
}

impl DriverState {
    fn new(session: SessionHandle) -> Self {
        Self {
            session,
            attempt: None,
            competing_queued: false,
            needs_checkpoint: false,
            stopped: false,
        }
    }
}

/// The automatic same-session continuation driver.
pub struct GoalRoundDriver {
    domain: Arc<GoalDomain>,
    states: Mutex<HashMap<String, DriverState>>,
}

impl GoalRoundDriver {
    /// Build the driver over one goal domain.
    #[must_use]
    pub fn new(domain: Arc<GoalDomain>) -> Self {
        Self {
            domain,
            states: Mutex::new(HashMap::new()),
        }
    }

    /// Reserve the next round when an idle agent may continue.
    ///
    /// `idle` is whole-agent idle with the agent's progressing descendants
    /// settled; `competing_queued` says that other work is already queued and
    /// must run first.
    pub fn drive(
        &self,
        session: &SessionHandle,
        idle: bool,
        competing_queued: bool,
    ) -> Result<DriveDecision, GoalError> {
        let id = session.header().id.to_string();
        {
            let mut states = self.lock();
            let state = states
                .entry(id.clone())
                .or_insert_with(|| DriverState::new(session.clone()));
            if state.stopped || !idle || competing_queued || state.competing_queued {
                return Ok(DriveDecision::Idle);
            }
            if state.attempt.is_some() {
                state.attempt = None;
                state.needs_checkpoint = true;
            }
            if state.needs_checkpoint {
                state.needs_checkpoint = false;
                return Ok(DriveDecision::Checkpoint);
            }
        }

        let Some(goal) = self.domain.get(session)? else {
            return Ok(DriveDecision::Idle);
        };
        if goal.phase() != GoalPhase::Active || goal.activation != GoalActivation::Armed {
            return Ok(DriveDecision::Idle);
        }
        if goal.rounds_started >= goal.max_goal_rounds() {
            let message = format!(
                "Goal reached its configured limit of {} rounds.",
                goal.max_goal_rounds()
            );
            self.block_or_disarm(session, &goal.goal_ref(), ROUND_LIMIT_CODE, &message)?;
            return Ok(DriveDecision::Blocked {
                code: ROUND_LIMIT_CODE,
                message,
            });
        }
        let round = goal.rounds_started + 1;
        let message = RoundMessage {
            message_id: uuid::Uuid::new_v4().to_string(),
            content: render_goal_round_prompt(&goal, round),
            source: GoalMessageSource {
                goal_id: goal.id().clone(),
                revision: goal.revision(),
                round,
            }
            .to_value(),
            round,
            goal_ref: goal.goal_ref(),
        };
        self.lock()
            .entry(id)
            .or_insert_with(|| DriverState::new(session.clone()))
            .attempt = Some(RoundAttempt {
            goal_id: goal.id().clone(),
            revision: goal.revision(),
            round,
            message_id: message.message_id.clone(),
            phase: AttemptPhase::Queued,
            cancelled: false,
            stale: false,
        });
        Ok(DriveDecision::Queue(message))
    }

    /// Record that the agent rejected the queued round.
    pub fn queue_failed(
        &self,
        session: &SessionHandle,
        message: &RoundMessage,
        error: &str,
    ) -> Result<Option<GoalView>, GoalError> {
        {
            let mut states = self.lock();
            let state = states
                .entry(session.header().id.to_string())
                .or_insert_with(|| DriverState::new(session.clone()));
            if state
                .attempt
                .as_ref()
                .is_some_and(|attempt| attempt.message_id == message.message_id)
            {
                state.attempt = None;
            }
        }
        let Some(latest) = self.domain.get(session)? else {
            return Ok(None);
        };
        if latest.id() == &message.goal_ref.id
            && latest.revision() == message.goal_ref.revision
            && latest.phase() == GoalPhase::Active
            && latest.activation == GoalActivation::Armed
        {
            let blocker = format!("Could not queue goal round {}: {error}", message.round);
            let view =
                self.block_or_disarm(session, &latest.goal_ref(), QUEUE_FAILED_CODE, &blocker)?;
            return Ok(Some(view));
        }
        Ok(None)
    }

    /// Note a committed goal mutation.
    ///
    /// Returns [`CancelTurn`] when a host-initiated pause must abort the live
    /// turn; a pause made inside the model's own turn finishes normally.
    pub fn on_goal_changed(
        &self,
        session: &SessionHandle,
        operation: GoalOperation,
        initiated_by_self: bool,
    ) -> Option<CancelTurn> {
        self.lock()
            .entry(session.header().id.to_string())
            .or_insert_with(|| DriverState::new(session.clone()))
            .needs_checkpoint = true;
        if operation == GoalOperation::Pause && !initiated_by_self {
            return Some(CancelTurn);
        }
        None
    }

    /// Settle continuation after one turn ends.
    pub fn on_turn_end(
        &self,
        session: &SessionHandle,
        reason: &Value,
    ) -> Result<TurnEndOutcome, GoalError> {
        match reason.get("kind").and_then(Value::as_str) {
            Some("max-tokens") => {
                let _ = self.domain.disarm(session);
                Ok(TurnEndOutcome::Disarmed)
            }
            Some("aborted") => {
                let abort = reason
                    .get("reason")
                    .and_then(|reason| reason.get("kind"))
                    .and_then(Value::as_str);
                if abort == Some("disposed") {
                    let _ = self.domain.disarm(session);
                    return Ok(TurnEndOutcome::Disarmed);
                }
                let cancelled = {
                    let mut states = self.lock();
                    let state = states
                        .entry(session.header().id.to_string())
                        .or_insert_with(|| DriverState::new(session.clone()));
                    match state.attempt.as_mut() {
                        Some(attempt)
                            if matches!(
                                attempt.phase,
                                AttemptPhase::Claimed | AttemptPhase::Admitted
                            ) =>
                        {
                            attempt.cancelled = true;
                            true
                        }
                        _ => false,
                    }
                };
                if cancelled {
                    return Ok(TurnEndOutcome::CancelPending);
                }
                let _ = self.domain.disarm(session);
                Ok(TurnEndOutcome::Disarmed)
            }
            _ => Ok(TurnEndOutcome::None),
        }
    }

    /// Settle reserved work once the agent is idle.
    pub fn settle_idle(&self, session: &SessionHandle) -> Result<IdleSettlement, GoalError> {
        let id = session.header().id.to_string();
        let attempt = {
            let mut states = self.lock();
            let state = states
                .entry(id.clone())
                .or_insert_with(|| DriverState::new(session.clone()));
            state.competing_queued = false;
            state.attempt.take()
        };
        let Some(attempt) = attempt else {
            return Ok(IdleSettlement::default());
        };
        let goal = match self.domain.get(session) {
            Ok(goal) => goal,
            Err(error) => {
                let _ = self.domain.disarm(session);
                return Err(error);
            }
        };
        let pausable = matches!(attempt.phase, AttemptPhase::Queued | AttemptPhase::Claimed)
            || attempt.cancelled;
        let pause = pausable
            && goal.as_ref().is_some_and(|goal| {
                goal.phase() == GoalPhase::Active
                    && goal.activation == GoalActivation::Armed
                    && *goal.id() == attempt.goal_id
                    && goal.revision() == attempt.revision
            });
        let withdraw = (attempt.phase == AttemptPhase::Queued).then(|| attempt.message_id.clone());
        if !pause && attempt.phase != AttemptPhase::Queued {
            self.lock()
                .entry(id)
                .or_insert_with(|| DriverState::new(session.clone()))
                .attempt = Some(attempt);
            return Ok(IdleSettlement::default());
        }
        if !pause {
            return Ok(IdleSettlement {
                withdraw,
                paused: false,
            });
        }
        let Some(goal) = goal else {
            return Ok(IdleSettlement {
                withdraw,
                paused: false,
            });
        };
        match self.domain.pause(session, &goal.goal_ref()) {
            Ok(_) => Ok(IdleSettlement {
                withdraw,
                paused: true,
            }),
            Err(error) => {
                let _ = self.domain.disarm(session);
                Err(error)
            }
        }
    }

    /// Note that a message was claimed by an upcoming step.
    pub fn on_claimed(&self, session: &SessionHandle, message_id: &str) {
        let mut states = self.lock();
        let state = states
            .entry(session.header().id.to_string())
            .or_insert_with(|| DriverState::new(session.clone()));
        if let Some(attempt) = state
            .attempt
            .as_mut()
            .filter(|attempt| attempt.message_id == message_id)
        {
            attempt.phase = AttemptPhase::Claimed;
        }
    }

    /// Note that the reserved message entered model history.
    pub fn on_admitted(&self, session: &SessionHandle, message_id: &str) {
        let mut states = self.lock();
        let state = states
            .entry(session.header().id.to_string())
            .or_insert_with(|| DriverState::new(session.clone()));
        if let Some(attempt) = state
            .attempt
            .as_mut()
            .filter(|attempt| attempt.message_id == message_id)
        {
            attempt.phase = AttemptPhase::Admitted;
        }
    }

    /// Note that the reserved message was discarded before entering history.
    pub fn on_discarded(&self, session: &SessionHandle, message_id: &str) {
        let mut states = self.lock();
        let state = states
            .entry(session.header().id.to_string())
            .or_insert_with(|| DriverState::new(session.clone()));
        if let Some(attempt) = state
            .attempt
            .as_mut()
            .filter(|attempt| attempt.message_id == message_id)
        {
            attempt.cancelled = true;
        }
    }

    /// Note that non-goal work was queued behind (or before) the reservation.
    pub fn on_competing_queued(&self, session: &SessionHandle, message_id: &str) {
        let mut states = self.lock();
        let state = states
            .entry(session.header().id.to_string())
            .or_insert_with(|| DriverState::new(session.clone()));
        if state
            .attempt
            .as_ref()
            .is_some_and(|attempt| attempt.message_id == message_id)
        {
            return;
        }
        state.competing_queued = true;
        if let Some(attempt) = state
            .attempt
            .as_mut()
            .filter(|attempt| attempt.phase == AttemptPhase::Queued)
        {
            attempt.stale = true;
        }
    }

    /// Verify a claimed reservation immediately before its step enters.
    pub fn admit(&self, session: &SessionHandle, message_id: &str) -> Result<Admission, GoalError> {
        let goal = self.domain.get(session)?;
        let mut states = self.lock();
        let state = states
            .entry(session.header().id.to_string())
            .or_insert_with(|| DriverState::new(session.clone()));
        let Some(attempt) = state.attempt.as_ref() else {
            return Ok(Admission::Reject);
        };
        let valid_shape = attempt.phase == AttemptPhase::Claimed
            && !attempt.stale
            && attempt.message_id == message_id;
        if !valid_shape {
            state.attempt = None;
            return Ok(Admission::Reject);
        }
        let valid_goal = goal.as_ref().is_some_and(|goal| {
            goal.phase() == GoalPhase::Active
                && goal.activation == GoalActivation::Armed
                && *goal.id() == attempt.goal_id
                && goal.revision() == attempt.revision
                && attempt.round == goal.rounds_started + 1
        });
        if !valid_goal {
            state.attempt = None;
            return Ok(Admission::Reject);
        }
        Ok(Admission::Enter)
    }

    /// Record that a downstream pre-step hook rejected the claimed goal round.
    pub fn on_step_rejected(&self, session: &SessionHandle) -> Result<Option<GoalView>, GoalError> {
        let attempt = {
            let mut states = self.lock();
            states
                .entry(session.header().id.to_string())
                .or_insert_with(|| DriverState::new(session.clone()))
                .attempt
                .take()
        };
        let Some(attempt) = attempt else {
            return Ok(None);
        };
        let goal = self.domain.get(session)?;
        if let Some(goal) = goal.filter(|goal| {
            goal.phase() == GoalPhase::Active
                && goal.activation == GoalActivation::Armed
                && *goal.id() == attempt.goal_id
                && goal.revision() == attempt.revision
        }) {
            let view = self.block_or_disarm(
                session,
                &goal.goal_ref(),
                PROMPT_REJECTED_CODE,
                "Goal round was rejected before entering its step.",
            )?;
            return Ok(Some(view));
        }
        Ok(None)
    }

    /// Note an agent error: continuation is disarmed before another round starts.
    pub fn on_agent_error(&self, session: &SessionHandle) {
        // A corrupt read cannot be repaired here; the failed pass leaves the
        // goal disarmed and the caller reports the retained failure.
        let _ = self.domain.disarm(session);
    }

    /// Reset per-agent state on a session-start edge.
    pub fn on_agent_created(&self, session: &SessionHandle) {
        let mut states = self.lock();
        let state = states
            .entry(session.header().id.to_string())
            .or_insert_with(|| DriverState::new(session.clone()));
        state.attempt = None;
        state.competing_queued = false;
        state.needs_checkpoint = false;
    }

    /// Release all state for one disposed agent.
    pub fn on_agent_disposed(&self, session: &SessionHandle) {
        let id = session.header().id.to_string();
        self.lock().remove(&id);
        self.domain.forget(&id);
    }

    /// Fail closed for teardown: stop every driver and disarm every live goal.
    pub fn begin_unload(&self) -> Vec<String> {
        let mut states = self.lock();
        let mut ids = Vec::with_capacity(states.len());
        for (id, state) in states.iter_mut() {
            state.stopped = true;
            state.attempt = None;
            ids.push(id.clone());
            let _ = self.domain.disarm(&state.session);
        }
        ids
    }

    /// Whether the driver for this session has been stopped by teardown.
    #[must_use]
    pub fn stopped(&self, session: &SessionHandle) -> bool {
        self.lock()
            .get(&session.header().id.to_string())
            .is_some_and(|state| state.stopped)
    }

    /// The round currently reserved, if any.
    #[must_use]
    pub fn reserved_round(&self, session: &SessionHandle) -> Option<u64> {
        self.lock()
            .get(&session.header().id.to_string())
            .and_then(|state| state.attempt.as_ref())
            .map(|attempt| attempt.round)
    }

    fn block_or_disarm(
        &self,
        session: &SessionHandle,
        reference: &GoalRef,
        code: &str,
        message: &str,
    ) -> Result<GoalView, GoalError> {
        match self.domain.block(session, reference, code, message) {
            Ok(view) => Ok(view),
            Err(error) => {
                let _ = self.domain.disarm(session);
                Err(error)
            }
        }
    }

    fn lock(&self) -> MutexGuard<'_, HashMap<String, DriverState>> {
        self.states
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

/// Render the round prompt for one goal and round (re-export for callers).
#[must_use]
pub fn goal_round_prompt(goal: &GoalView, round: u64) -> Vec<Value> {
    render_goal_round_prompt(goal, round)
}

/// Render the observable source of one reserved round.
#[must_use]
pub fn round_source(goal_ref: &GoalRef, round: u64) -> Value {
    json!({
        "kind": "goal",
        "goalId": goal_ref.id.to_string(),
        "revision": goal_ref.revision,
        "round": round,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::service::FixedClock;
    use crate::test_support::{append_goal_round, append_human_message, goal_session, open_turn};
    use crate::types::CreateGoalRequest;

    struct Bench {
        domain: Arc<GoalDomain>,
        driver: GoalRoundDriver,
        session: SessionHandle,
        goal: GoalView,
    }

    fn fixture(max_rounds: u64) -> Bench {
        let domain = Arc::new(GoalDomain::new().with_clock(Arc::new(FixedClock::new(100))));
        let driver = GoalRoundDriver::new(Arc::clone(&domain));
        let session = goal_session();
        open_turn(&session, 0);
        append_human_message(&session, "m0");
        let goal = domain
            .create(
                &session,
                CreateGoalRequest {
                    objective: "finish twice".to_owned(),
                    max_goal_rounds: Some(max_rounds),
                },
            )
            .expect("create");
        session
            .append("turn/end", json!({"turn": 0}), None, Vec::new())
            .expect("turn end");
        Bench {
            domain,
            driver,
            session,
            goal,
        }
    }

    fn queue(bench: &Bench, round: u64) -> RoundMessage {
        let decision = bench
            .driver
            .drive(&bench.session, true, false)
            .expect("drive");
        match decision {
            DriveDecision::Queue(message) => {
                assert_eq!(message.round, round);
                message
            }
            other => panic!("expected queue, got {other:?}"),
        }
    }

    #[test]
    fn renders_the_round_prompt_and_source() {
        let bench = fixture(9);
        let view = bench
            .domain
            .get(&bench.session)
            .expect("get")
            .expect("goal");
        let prompt = goal_round_prompt(&view, 3);
        let text = prompt[0]["text"].as_str().expect("text");
        assert!(text.starts_with("<goal_round>\nObjective: \"finish twice\"\nRound: 3/9\n"));
        assert_eq!(
            round_source(&bench.goal.goal_ref(), 1),
            json!({
                "kind": "goal",
                "goalId": bench.goal.id().as_str(),
                "revision": bench.goal.revision(),
                "round": 1,
            })
        );
    }

    #[test]
    fn queues_one_numbered_round_then_stops_at_the_cap() {
        let bench = fixture(1);
        let message = queue(&bench, 1);
        assert_eq!(
            message.source,
            json!({
                "kind": "goal",
                "goalId": message.goal_ref.id.as_str(),
                "revision": message.goal_ref.revision,
                "round": 1,
            })
        );
        let text = message.content[0]["text"].as_str().expect("text");
        assert!(text.contains("Round: 1/1"));
        // The reservation is only a process-local guess until the round enters.
        assert_eq!(bench.driver.reserved_round(&bench.session), Some(1));
        bench.driver.on_claimed(&bench.session, &message.message_id);
        assert_eq!(
            bench
                .driver
                .admit(&bench.session, &message.message_id)
                .expect("admit"),
            Admission::Enter
        );
        bench
            .driver
            .on_admitted(&bench.session, &message.message_id);
        append_goal_round(&bench.session, &message.goal_ref, 1);
        assert_eq!(
            bench
                .driver
                .on_turn_end(&bench.session, &json!({"kind": "completed"}))
                .expect("turn end"),
            TurnEndOutcome::None
        );
        assert_eq!(
            bench.driver.settle_idle(&bench.session).expect("settle"),
            IdleSettlement::default()
        );
        assert_eq!(
            bench
                .driver
                .drive(&bench.session, true, false)
                .expect("checkpoint"),
            DriveDecision::Checkpoint
        );
        let blocked = bench
            .driver
            .drive(&bench.session, true, false)
            .expect("cap");
        assert_eq!(
            blocked,
            DriveDecision::Blocked {
                code: "round-limit",
                message: "Goal reached its configured limit of 1 rounds.".to_owned(),
            }
        );
        let goal = bench
            .domain
            .get(&bench.session)
            .expect("get")
            .expect("goal");
        assert_eq!(goal.phase(), GoalPhase::Blocked);
        assert_eq!(
            goal.blocked_reason(),
            Some(&crate::types::GoalBlockReason::new(
                "round-limit",
                "Goal reached its configured limit of 1 rounds."
            ))
        );
        assert_eq!(goal.rounds_started, 1);
        assert_eq!(goal.activation, GoalActivation::Disarmed);
        assert_eq!(
            bench
                .driver
                .drive(&bench.session, true, false)
                .expect("stopped"),
            DriveDecision::Idle
        );
    }

    #[test]
    fn never_drives_without_an_armed_active_goal() {
        let domain = Arc::new(GoalDomain::new().with_clock(Arc::new(FixedClock::new(100))));
        let driver = GoalRoundDriver::new(Arc::clone(&domain));
        let session = goal_session();
        assert_eq!(
            driver.drive(&session, true, false).expect("no goal"),
            DriveDecision::Idle
        );
        open_turn(&session, 0);
        append_human_message(&session, "m0");
        let goal = domain
            .create(
                &session,
                CreateGoalRequest {
                    objective: "wait".to_owned(),
                    max_goal_rounds: Some(2),
                },
            )
            .expect("create");
        let _ = domain.disarm(&session);
        assert_eq!(
            driver.drive(&session, true, false).expect("disarmed"),
            DriveDecision::Idle
        );
        let resumed = domain.resume(&session, &goal.goal_ref()).expect("resume");
        assert_eq!(resumed.activation, GoalActivation::Armed);
        assert!(matches!(
            driver.drive(&session, true, false).expect("armed"),
            DriveDecision::Queue(_)
        ));
        assert_eq!(
            driver.drive(&session, false, false).expect("busy"),
            DriveDecision::Idle
        );
    }

    #[test]
    fn competing_queued_work_blocks_and_stales_the_reservation() {
        let bench = fixture(3);
        let message = queue(&bench, 1);
        bench.driver.on_competing_queued(&bench.session, "human-1");
        assert_eq!(
            bench
                .driver
                .drive(&bench.session, true, false)
                .expect("yield"),
            DriveDecision::Idle
        );
        bench.driver.on_claimed(&bench.session, &message.message_id);
        assert_eq!(
            bench
                .driver
                .admit(&bench.session, &message.message_id)
                .expect("stale"),
            Admission::Reject
        );
        assert_eq!(bench.driver.reserved_round(&bench.session), None);
    }

    #[test]
    fn a_paused_or_edited_goal_rejects_the_reservation() {
        let bench = fixture(3);
        let message = queue(&bench, 1);
        bench.driver.on_claimed(&bench.session, &message.message_id);
        bench
            .domain
            .pause(&bench.session, &bench.goal.goal_ref())
            .expect("pause");
        assert_eq!(
            bench
                .driver
                .admit(&bench.session, &message.message_id)
                .expect("reject"),
            Admission::Reject
        );

        let resumed = bench
            .domain
            .get(&bench.session)
            .expect("get")
            .expect("goal");
        bench
            .domain
            .resume(&bench.session, &resumed.goal_ref())
            .expect("resume");
        let message = queue(&bench, 1);
        bench.driver.on_claimed(&bench.session, &message.message_id);
        let current = bench
            .domain
            .get(&bench.session)
            .expect("get")
            .expect("goal");
        bench
            .domain
            .edit(
                &bench.session,
                &current.goal_ref(),
                crate::types::EditGoalRequest {
                    objective: Some("edited".to_owned()),
                    max_goal_rounds: None,
                },
            )
            .expect("edit");
        assert_eq!(
            bench
                .driver
                .admit(&bench.session, &message.message_id)
                .expect("reject"),
            Admission::Reject
        );
    }

    #[test]
    fn rejects_the_round_when_it_is_not_the_next_admitted_one() {
        let bench = fixture(3);
        let message = queue(&bench, 1);
        append_goal_round(&bench.session, &bench.goal.goal_ref(), 1);
        bench.driver.on_claimed(&bench.session, &message.message_id);
        assert_eq!(
            bench
                .domain
                .get(&bench.session)
                .expect("get")
                .expect("goal")
                .rounds_started,
            1
        );
        assert_eq!(
            bench
                .driver
                .admit(&bench.session, &message.message_id)
                .expect("reject"),
            Admission::Reject
        );
    }

    #[test]
    fn withdraws_a_queued_reservation_that_reached_idle() {
        let bench = fixture(3);
        let message = queue(&bench, 1);
        let settlement = bench.driver.settle_idle(&bench.session).expect("settle");
        assert_eq!(settlement.withdraw, Some(message.message_id));
        // A queued round that reached idle could not run, so its goal pauses too.
        assert!(settlement.paused);
        assert_eq!(bench.driver.reserved_round(&bench.session), None);
        assert_eq!(
            bench
                .domain
                .get(&bench.session)
                .expect("get")
                .expect("goal")
                .phase(),
            GoalPhase::Paused
        );
    }

    #[test]
    fn pauses_a_cancelled_reservation_at_idle() {
        let bench = fixture(3);
        let message = queue(&bench, 1);
        bench.driver.on_claimed(&bench.session, &message.message_id);
        assert_eq!(
            bench
                .driver
                .on_turn_end(
                    &bench.session,
                    &json!({"kind": "aborted", "reason": {"kind": "user"}})
                )
                .expect("turn end"),
            TurnEndOutcome::CancelPending
        );
        let settlement = bench.driver.settle_idle(&bench.session).expect("settle");
        assert!(settlement.paused);
        assert_eq!(settlement.withdraw, None);
        assert_eq!(
            bench
                .domain
                .get(&bench.session)
                .expect("get")
                .expect("goal")
                .phase(),
            GoalPhase::Paused
        );
    }

    #[test]
    fn disarms_after_max_tokens_and_disposal() {
        let bench = fixture(3);
        assert_eq!(
            bench
                .driver
                .on_turn_end(&bench.session, &json!({"kind": "max-tokens"}))
                .expect("max tokens"),
            TurnEndOutcome::Disarmed
        );
        assert_eq!(
            bench
                .domain
                .get(&bench.session)
                .expect("get")
                .expect("goal")
                .activation,
            GoalActivation::Disarmed
        );
        let resumed = bench
            .domain
            .get(&bench.session)
            .expect("get")
            .expect("goal");
        bench
            .domain
            .resume(&bench.session, &resumed.goal_ref())
            .expect("resume");
        assert_eq!(
            bench
                .driver
                .on_turn_end(
                    &bench.session,
                    &json!({"kind": "aborted", "reason": {"kind": "disposed"}})
                )
                .expect("disposed"),
            TurnEndOutcome::Disarmed
        );
        assert_eq!(
            bench
                .domain
                .get(&bench.session)
                .expect("get")
                .expect("goal")
                .phase(),
            GoalPhase::Active
        );
    }

    #[test]
    fn disarms_after_an_unrelated_cancellation() {
        let bench = fixture(3);
        assert_eq!(
            bench
                .driver
                .on_turn_end(
                    &bench.session,
                    &json!({"kind": "aborted", "reason": {"kind": "user"}})
                )
                .expect("abort"),
            TurnEndOutcome::Disarmed
        );
        assert_eq!(
            bench
                .domain
                .get(&bench.session)
                .expect("get")
                .expect("goal")
                .activation,
            GoalActivation::Disarmed
        );
    }

    #[test]
    fn a_host_pause_asks_to_cancel_the_live_turn() {
        let bench = fixture(3);
        assert_eq!(
            bench
                .driver
                .on_goal_changed(&bench.session, GoalOperation::Pause, false),
            Some(CancelTurn)
        );
        assert_eq!(
            bench
                .driver
                .on_goal_changed(&bench.session, GoalOperation::Pause, true),
            None
        );
        assert_eq!(
            bench
                .driver
                .on_goal_changed(&bench.session, GoalOperation::Edit, false),
            None
        );
    }

    #[test]
    fn records_queue_and_prompt_failures_as_blockers() {
        let bench = fixture(3);
        let message = queue(&bench, 1);
        let blocked = bench
            .driver
            .queue_failed(&bench.session, &message, "queue rejected")
            .expect("queue failure")
            .expect("blocked goal");
        assert_eq!(
            blocked.blocked_reason(),
            Some(&crate::types::GoalBlockReason::new(
                "queue-failed",
                "Could not queue goal round 1: queue rejected"
            ))
        );

        let bench = fixture(3);
        let message = queue(&bench, 1);
        bench.driver.on_claimed(&bench.session, &message.message_id);
        let blocked = bench
            .driver
            .on_step_rejected(&bench.session)
            .expect("step rejection")
            .expect("blocked goal");
        assert_eq!(
            blocked.blocked_reason(),
            Some(&crate::types::GoalBlockReason::new(
                "prompt-rejected",
                "Goal round was rejected before entering its step."
            ))
        );
        assert_eq!(blocked.rounds_started, 0);
    }

    #[test]
    fn does_not_block_a_goal_paused_before_rejection() {
        let bench = fixture(3);
        let message = queue(&bench, 1);
        bench.driver.on_claimed(&bench.session, &message.message_id);
        bench
            .domain
            .pause(&bench.session, &bench.goal.goal_ref())
            .expect("pause");
        assert_eq!(
            bench
                .driver
                .on_step_rejected(&bench.session)
                .expect("reject"),
            None
        );
        assert_eq!(
            bench
                .domain
                .get(&bench.session)
                .expect("get")
                .expect("goal")
                .phase(),
            GoalPhase::Paused
        );
    }

    #[test]
    fn unload_stops_every_driver_disarms_and_never_queues_again() {
        let bench = fixture(3);
        let _message = queue(&bench, 1);
        let ids = bench.driver.begin_unload();
        assert_eq!(ids, vec![bench.session.header().id.to_string()]);
        assert!(bench.driver.stopped(&bench.session));
        assert_eq!(
            bench
                .domain
                .get(&bench.session)
                .expect("get")
                .expect("goal")
                .activation,
            GoalActivation::Disarmed
        );
        assert_eq!(
            bench
                .driver
                .drive(&bench.session, true, false)
                .expect("stopped"),
            DriveDecision::Idle
        );
    }

    #[test]
    fn agent_creation_resets_reserved_state() {
        let bench = fixture(3);
        let _message = queue(&bench, 1);
        bench.driver.on_agent_created(&bench.session);
        assert_eq!(bench.driver.reserved_round(&bench.session), None);
        // The composed goal service disarms on the same session-start edge, so
        // no automatic round restarts.
        bench
            .domain
            .on_agent_created(bench.session.header().id.as_str());
        assert_eq!(
            bench
                .driver
                .drive(&bench.session, true, false)
                .expect("drive"),
            DriveDecision::Idle
        );
    }
}
