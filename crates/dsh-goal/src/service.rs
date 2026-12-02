//! The persisted same-session goal service.
//!
//! Port of `@deepseek-ai/dsh-goal/src/index.ts`. State lives exclusively in the
//! owning session log: every accepted mutation appends one `goal/change` event
//! carrying the complete post-mutation snapshot (or a revisioned clear
//! tombstone), and every read folds that log through [`crate::fold`]. Activation
//! is process-local and never persisted: a fresh cache and every session-start
//! edge leave continuation disarmed.
//!
//! The oracle's Cordis surface (`ctx.goals`, `goal/changed`,
//! `goal/activation-changed`, the projection registry, and the exact-live-agent
//! registry check) has no counterpart in the Rust port, so [`GoalDomain`] takes
//! the owning [`SessionHandle`] and exposes mutations and views directly.

use crate::fold::{GoalReplayError, fold_goal};
use crate::types::{
    CreateGoalRequest, EditGoalRequest, GoalActivation, GoalBlockReason, GoalChange, GoalError,
    GoalErrorCode, GoalId, GoalOperation, GoalPhase, GoalRef, GoalSnapshot, GoalSnapshotChange,
    GoalSnapshotOperation, GoalView, MAX_SAFE_INTEGER, is_lower_kebab_case,
};
use dsh_session::{SessionEvent, SessionHandle};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

/// Deployment default for the goal round cap.
pub const DEFAULT_MAX_GOAL_ROUNDS: u64 = 256;

/// Wall-clock seam so mutation timestamps are deterministic in tests.
pub trait Clock: Send + Sync {
    /// Current Unix epoch milliseconds.
    fn now_millis(&self) -> u64;
}

/// The host wall clock.
#[derive(Clone, Copy, Debug, Default)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now_millis(&self) -> u64 {
        dsh_session::now_millis()
    }
}

/// A settable clock for tests and replay fixtures.
#[derive(Debug, Default)]
pub struct FixedClock {
    now: Mutex<u64>,
}

impl FixedClock {
    /// Start at one exact instant.
    #[must_use]
    pub fn new(now: u64) -> Self {
        Self {
            now: Mutex::new(now),
        }
    }

    /// Move the clock to another instant.
    pub fn set(&self, now: u64) {
        *self
            .now
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = now;
    }
}

impl Clock for FixedClock {
    fn now_millis(&self) -> u64 {
        *self
            .now
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

/// Deployment defaults for goal creation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GoalConfig {
    /// Total rounds used when a create request omits its own cap.
    pub default_max_goal_rounds: u64,
}

impl Default for GoalConfig {
    fn default() -> Self {
        Self {
            default_max_goal_rounds: DEFAULT_MAX_GOAL_ROUNDS,
        }
    }
}

impl GoalConfig {
    /// Validate one deployment configuration.
    pub fn resolve(default_max_goal_rounds: u64) -> Result<Self, GoalError> {
        Ok(Self {
            default_max_goal_rounds: resolve_max_goal_rounds(default_max_goal_rounds)?,
        })
    }
}

/// Process-local activation cache for one session.
#[derive(Clone, Copy, Debug, Default)]
struct SessionRuntime {
    activation: GoalActivation,
    /// Guard: the next append made by this domain, and the activation it grants.
    pending: Option<(u64, GoalActivation)>,
    /// The last append this domain committed, so a host that forwards every
    /// committed event back through [`GoalDomain::observe_event`] does not
    /// disarm the domain's own mutation.
    last_commit: Option<(u64, GoalActivation)>,
}

/// One folded current goal before activation is attached.
#[derive(Clone, Debug, PartialEq, Eq)]
struct CurrentGoal {
    goal: GoalSnapshot,
    rounds_started: u64,
    created_at: u64,
    updated_at: u64,
}

impl CurrentGoal {
    fn to_view(&self, activation: GoalActivation) -> GoalView {
        GoalView {
            goal: self.goal.clone(),
            rounds_started: self.rounds_started,
            created_at: self.created_at,
            updated_at: self.updated_at,
            activation,
        }
    }
}

/// The goal service, backed exclusively by the owning session log.
pub struct GoalDomain {
    config: GoalConfig,
    clock: Arc<dyn Clock>,
    sessions: Mutex<HashMap<String, SessionRuntime>>,
}

impl Default for GoalDomain {
    fn default() -> Self {
        Self::new()
    }
}

impl std::fmt::Debug for GoalDomain {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("GoalDomain")
            .field("config", &self.config)
            .finish_non_exhaustive()
    }
}

impl GoalDomain {
    /// Build the service with the shipped deployment default.
    #[must_use]
    pub fn new() -> Self {
        Self {
            config: GoalConfig::default(),
            clock: Arc::new(SystemClock),
            sessions: Mutex::new(HashMap::new()),
        }
    }

    /// Build the service with an explicit default round cap.
    pub fn with_default_max_goal_rounds(default_max_goal_rounds: u64) -> Result<Self, GoalError> {
        Ok(Self {
            config: GoalConfig::resolve(default_max_goal_rounds)?,
            ..Self::new()
        })
    }

    /// Replace the wall clock (test and replay seam).
    #[must_use]
    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self
    }

    /// The deployment configuration in force.
    #[must_use]
    pub fn config(&self) -> GoalConfig {
        self.config
    }

    /// Read the current goal for one session.
    pub fn get(&self, session: &SessionHandle) -> Result<Option<GoalView>, GoalError> {
        let state = self.state(session)?;
        let activation = self.activation(&session_id(session));
        Ok(state.map(|current| current.to_view(activation)))
    }

    /// Remove process-local continuation authority without writing a revision.
    ///
    /// A corrupt log still fails the read, exactly like the oracle's
    /// `GOAL_STATE_CORRUPT` refusal.
    pub fn disarm(&self, session: &SessionHandle) -> Result<Option<GoalView>, GoalError> {
        let id = session_id(session);
        self.set_activation(&id, GoalActivation::Disarmed);
        self.get(session)
    }

    /// Create and arm a goal. A completed goal may be replaced.
    pub fn create(
        &self,
        session: &SessionHandle,
        request: CreateGoalRequest,
    ) -> Result<GoalView, GoalError> {
        let objective = resolve_objective(&request.objective)?;
        let max_goal_rounds = match request.max_goal_rounds {
            Some(rounds) => resolve_max_goal_rounds(rounds)?,
            None => self.config.default_max_goal_rounds,
        };
        if let Some(current) = self
            .state(session)?
            .filter(|current| current.goal.phase != GoalPhase::Complete)
        {
            return Err(GoalError::new(
                GoalErrorCode::AlreadyExists,
                format!(
                    "goal \"{}\" already exists with phase \"{}\"",
                    current.goal.id,
                    current.goal.phase.as_str()
                ),
            ));
        }
        let now = self.clock.now_millis();
        let goal = GoalSnapshot {
            id: GoalId::new(format!("goal-{}", uuid::Uuid::new_v4())),
            revision: 1,
            objective,
            phase: GoalPhase::Active,
            blocked_reason: None,
            max_goal_rounds,
        };
        let change = GoalChange::Snapshot(GoalSnapshotChange {
            operation: GoalSnapshotOperation::Create,
            goal: goal.clone(),
            rounds_started: 0,
            created_at: now,
            updated_at: now,
        });
        self.commit(session, change, GoalActivation::Armed)?;
        Ok(GoalView {
            goal,
            rounds_started: 0,
            created_at: now,
            updated_at: now,
            activation: GoalActivation::Armed,
        })
    }

    /// Edit objective and/or round cap without changing phase.
    pub fn edit(
        &self,
        session: &SessionHandle,
        reference: &GoalRef,
        request: EditGoalRequest,
    ) -> Result<GoalView, GoalError> {
        let current = self.expect_current(self.state(session)?, reference)?;
        if request.is_empty() {
            return Err(GoalError::new(
                GoalErrorCode::InvalidEdit,
                "goal edit requires objective and/or maxGoalRounds",
            ));
        }
        let objective = match request.objective {
            Some(objective) => resolve_objective(&objective)?,
            None => current.goal.objective.clone(),
        };
        let max_goal_rounds = match request.max_goal_rounds {
            Some(rounds) => resolve_max_goal_rounds(rounds)?,
            None => current.goal.max_goal_rounds,
        };
        let goal = GoalSnapshot {
            id: current.goal.id.clone(),
            revision: current.goal.revision + 1,
            objective,
            phase: current.goal.phase,
            blocked_reason: current.goal.blocked_reason.clone(),
            max_goal_rounds,
        };
        let activation = self.activation(&session_id(session));
        self.commit_current(
            session,
            &current,
            GoalSnapshotOperation::Edit,
            goal,
            activation,
        )
    }

    /// Pause an active goal and disarm automatic continuation.
    pub fn pause(
        &self,
        session: &SessionHandle,
        reference: &GoalRef,
    ) -> Result<GoalView, GoalError> {
        self.transition(
            session,
            reference,
            GoalSnapshotOperation::Pause,
            &[GoalPhase::Active],
            GoalPhase::Paused,
            GoalActivation::Disarmed,
        )
    }

    /// Resume and arm a stopped goal, or rearm an active one.
    pub fn resume(
        &self,
        session: &SessionHandle,
        reference: &GoalRef,
    ) -> Result<GoalView, GoalError> {
        let current = self.expect_current(self.state(session)?, reference)?;
        let activation = self.activation(&session_id(session));
        let resumable = [GoalPhase::Active, GoalPhase::Paused, GoalPhase::Blocked];
        if !resumable.contains(&current.goal.phase) {
            return Err(transition_error(
                &current.goal,
                GoalOperation::Resume,
                &resumable,
            ));
        }
        if current.goal.phase == GoalPhase::Active && activation == GoalActivation::Armed {
            return Err(GoalError::new(
                GoalErrorCode::InvalidTransition,
                format!("goal \"{}\" is already active and armed", current.goal.id),
            ));
        }
        if current.rounds_started >= current.goal.max_goal_rounds {
            return Err(GoalError::new(
                GoalErrorCode::InvalidTransition,
                format!(
                    "goal \"{}\" exhausted {} goal rounds; increase maxGoalRounds before resuming",
                    current.goal.id, current.goal.max_goal_rounds
                ),
            ));
        }
        let goal = with_phase(&current.goal, GoalPhase::Active);
        self.commit_current(
            session,
            &current,
            GoalSnapshotOperation::Resume,
            goal,
            GoalActivation::Armed,
        )
    }

    /// Mark a current non-complete goal complete and disarm it.
    pub fn complete(
        &self,
        session: &SessionHandle,
        reference: &GoalRef,
    ) -> Result<GoalView, GoalError> {
        self.transition(
            session,
            reference,
            GoalSnapshotOperation::Complete,
            &[GoalPhase::Active, GoalPhase::Paused, GoalPhase::Blocked],
            GoalPhase::Complete,
            GoalActivation::Disarmed,
        )
    }

    /// Mark an active goal blocked and disarm it.
    pub fn block(
        &self,
        session: &SessionHandle,
        reference: &GoalRef,
        code: &str,
        message: &str,
    ) -> Result<GoalView, GoalError> {
        let current = self.expect_current(self.state(session)?, reference)?;
        if current.goal.phase != GoalPhase::Active {
            return Err(transition_error(
                &current.goal,
                GoalOperation::Block,
                &[GoalPhase::Active],
            ));
        }
        let reason = resolve_block_reason(code, message)?;
        let mut goal = with_phase(&current.goal, GoalPhase::Blocked);
        goal.blocked_reason = Some(reason);
        self.commit_current(
            session,
            &current,
            GoalSnapshotOperation::Block,
            goal,
            GoalActivation::Disarmed,
        )
    }

    /// Clear the current goal while retaining a durable tombstone.
    pub fn clear(
        &self,
        session: &SessionHandle,
        reference: &GoalRef,
    ) -> Result<GoalRef, GoalError> {
        let current = self.expect_current(self.state(session)?, reference)?;
        let tombstone = GoalRef::new(current.goal.id.clone(), current.goal.revision + 1);
        let change = GoalChange::Clear(crate::types::GoalClearChange {
            cleared: tombstone.clone(),
            cleared_at: self.next_mutation_time(&current),
        });
        self.commit(session, change, GoalActivation::Disarmed)?;
        Ok(tombstone)
    }

    /// Note one committed session event.
    ///
    /// A `goal/change` this domain committed keeps its granted activation, so a
    /// host may forward every committed event here. Any other `goal/change`
    /// disarms continuation, exactly like the oracle's `session/event` listener.
    pub fn observe_event(&self, session_id: &str, event: &SessionEvent) {
        if event.event_type != "goal/change" {
            return;
        }
        let mut sessions = self
            .sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let runtime = sessions.entry(session_id.to_owned()).or_default();
        let own = runtime
            .last_commit
            .filter(|(seq, _)| *seq == event.seq.get())
            .map(|(_, activation)| activation);
        runtime.activation = own.unwrap_or(GoalActivation::Disarmed);
        runtime.pending = None;
    }

    /// A session-start edge: disarm continuation without writing a revision.
    pub fn on_agent_created(&self, session_id: &str) {
        self.set_activation(session_id, GoalActivation::Disarmed);
    }

    /// Release process-local state for one disposed session.
    pub fn forget(&self, session_id: &str) {
        self.sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(session_id);
    }

    /// Current process-local activation for one session (default disarmed).
    #[must_use]
    pub fn activation(&self, session_id: &str) -> GoalActivation {
        self.sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(session_id)
            .map_or(GoalActivation::Disarmed, |runtime| runtime.activation)
    }

    fn set_activation(&self, session_id: &str, activation: GoalActivation) {
        self.sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .entry(session_id.to_owned())
            .or_default()
            .activation = activation;
    }

    /// Fold the complete log into the current goal or its absence.
    fn state(&self, session: &SessionHandle) -> Result<Option<CurrentGoal>, GoalError> {
        let events = session.snapshot().events;
        let folded = fold_goal(&events).map_err(GoalReplayError::into_goal_error)?;
        match (folded.goal, folded.created_at, folded.updated_at) {
            (Some(goal), Some(created_at), Some(updated_at)) => Ok(Some(CurrentGoal {
                goal,
                rounds_started: folded.rounds_started,
                created_at,
                updated_at,
            })),
            (None, _, _) => Ok(None),
            _ => Err(GoalError::new(
                GoalErrorCode::StateCorrupt,
                "current goal fold lacks timestamps",
            )),
        }
    }

    fn expect_current(
        &self,
        state: Option<CurrentGoal>,
        reference: &GoalRef,
    ) -> Result<CurrentGoal, GoalError> {
        let Some(current) = state else {
            return Err(GoalError::new(GoalErrorCode::NotFound, "no current goal"));
        };
        if reference.id != current.goal.id || reference.revision != current.goal.revision {
            return Err(GoalError::new(
                GoalErrorCode::StaleRevision,
                format!(
                    "stale goal ref \"{}\" revision {}; current is \"{}\" revision {}",
                    reference.id, reference.revision, current.goal.id, current.goal.revision
                ),
            ));
        }
        Ok(current)
    }

    fn transition(
        &self,
        session: &SessionHandle,
        reference: &GoalRef,
        operation: GoalSnapshotOperation,
        allowed: &[GoalPhase],
        phase: GoalPhase,
        activation: GoalActivation,
    ) -> Result<GoalView, GoalError> {
        let current = self.expect_current(self.state(session)?, reference)?;
        if !allowed.contains(&current.goal.phase) {
            return Err(transition_error(
                &current.goal,
                operation.operation(),
                allowed,
            ));
        }
        let goal = with_phase(&current.goal, phase);
        self.commit_current(session, &current, operation, goal, activation)
    }

    fn commit_current(
        &self,
        session: &SessionHandle,
        current: &CurrentGoal,
        operation: GoalSnapshotOperation,
        goal: GoalSnapshot,
        activation: GoalActivation,
    ) -> Result<GoalView, GoalError> {
        let updated_at = self.next_mutation_time(current);
        let change = GoalChange::Snapshot(GoalSnapshotChange {
            operation,
            goal: goal.clone(),
            rounds_started: current.rounds_started,
            created_at: current.created_at,
            updated_at,
        });
        self.commit(session, change, activation)?;
        Ok(GoalView {
            goal,
            rounds_started: current.rounds_started,
            created_at: current.created_at,
            updated_at,
            activation,
        })
    }

    /// Clamp a current goal's next timestamp across backward wall-clock movement.
    fn next_mutation_time(&self, current: &CurrentGoal) -> u64 {
        self.clock.now_millis().max(current.updated_at)
    }

    /// Append one durable mutation and settle process-local activation.
    fn commit(
        &self,
        session: &SessionHandle,
        change: GoalChange,
        activation: GoalActivation,
    ) -> Result<(), GoalError> {
        let id = session_id(session);
        let next_seq = session.next_seq().get();
        {
            let mut sessions = self
                .sessions
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            sessions.entry(id.clone()).or_default().pending = Some((next_seq, activation));
        }
        let appended = session.append("goal/change", change.to_value(), None, Vec::new());
        {
            let mut sessions = self
                .sessions
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let runtime = sessions.entry(id).or_default();
            runtime.pending = None;
            if appended
                .as_ref()
                .is_ok_and(|event| event.seq.get() == next_seq)
            {
                runtime.activation = activation;
                runtime.last_commit = Some((next_seq, activation));
            }
        }
        appended
            .map(|_| ())
            .map_err(|error| GoalError::new(GoalErrorCode::StateCorrupt, error.to_string()))
    }
}

fn session_id(session: &SessionHandle) -> String {
    session.header().id.to_string()
}

fn resolve_objective(value: &str) -> Result<String, GoalError> {
    if value.trim().is_empty() {
        return Err(GoalError::new(
            GoalErrorCode::InvalidObjective,
            "goal objective must be a non-empty string",
        ));
    }
    Ok(value.trim().to_owned())
}

fn resolve_max_goal_rounds(value: u64) -> Result<u64, GoalError> {
    if !(1..=MAX_SAFE_INTEGER).contains(&value) {
        return Err(GoalError::new(
            GoalErrorCode::InvalidMaxRounds,
            "maxGoalRounds must be a positive safe integer",
        ));
    }
    Ok(value)
}

fn resolve_block_reason(code: &str, message: &str) -> Result<GoalBlockReason, GoalError> {
    if !is_lower_kebab_case(code) || message.trim().is_empty() {
        return Err(GoalError::new(
            GoalErrorCode::InvalidBlockReason,
            "goal block reason requires a lower-kebab-case code and a non-empty message",
        ));
    }
    Ok(GoalBlockReason::new(code, message.trim()))
}

fn transition_error(
    current: &GoalSnapshot,
    operation: GoalOperation,
    allowed: &[GoalPhase],
) -> GoalError {
    let expected = allowed
        .iter()
        .map(|phase| phase.as_str())
        .collect::<Vec<_>>()
        .join(" or ");
    GoalError::new(
        GoalErrorCode::InvalidTransition,
        format!(
            "cannot {} goal \"{}\" from phase \"{}\"; expected {expected}",
            operation.as_str(),
            current.id,
            current.phase.as_str()
        ),
    )
}

fn with_phase(current: &GoalSnapshot, phase: GoalPhase) -> GoalSnapshot {
    GoalSnapshot {
        id: current.id.clone(),
        revision: current.revision + 1,
        objective: current.objective.clone(),
        phase,
        blocked_reason: None,
        max_goal_rounds: current.max_goal_rounds,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{
        append_goal_round, append_human_message, goal_session, open_turn, snapshot_change,
    };
    use serde_json::json;

    fn domain_with_clock(now: u64) -> (GoalDomain, Arc<FixedClock>) {
        let clock = Arc::new(FixedClock::new(now));
        (GoalDomain::new().with_clock(clock.clone()), clock)
    }

    fn create(domain: &GoalDomain, session: &SessionHandle, objective: &str) -> GoalView {
        domain
            .create(
                session,
                CreateGoalRequest {
                    objective: objective.to_owned(),
                    max_goal_rounds: None,
                },
            )
            .expect("create")
    }

    #[test]
    fn creates_one_durable_change_with_the_configured_default() {
        let session = goal_session();
        let domain = GoalDomain::with_default_max_goal_rounds(17).expect("config");
        let goal = domain
            .create(
                &session,
                CreateGoalRequest {
                    objective: "  finish the feature  ".to_owned(),
                    max_goal_rounds: None,
                },
            )
            .expect("create");
        assert_eq!(goal.objective(), "finish the feature");
        assert_eq!(goal.phase(), GoalPhase::Active);
        assert_eq!(goal.revision(), 1);
        assert_eq!(goal.max_goal_rounds(), 17);
        assert_eq!(goal.rounds_started, 0);
        assert_eq!(goal.created_at, goal.updated_at);
        assert_eq!(goal.activation, GoalActivation::Armed);
        assert!(goal.id().as_str().starts_with("goal-"));
        let events = session.snapshot().events;
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].event_type, "goal/change");
        assert_eq!(events[0].data["operation"], "create");
        assert_eq!(events[0].data["goal"]["id"], goal.id().as_str());
        assert_eq!(events[0].data["goal"]["maxGoalRounds"], 17);
        assert!(session.derive_messages().is_empty());
        assert!(events[0].surface_op.is_none());
    }

    #[test]
    fn defaults_to_256_rounds_and_validates_create_input() {
        let session = goal_session();
        let domain = GoalDomain::new();
        let error = domain
            .create(
                &session,
                CreateGoalRequest {
                    objective: "   ".to_owned(),
                    max_goal_rounds: None,
                },
            )
            .expect_err("blank objective");
        assert_eq!(error.code, GoalErrorCode::InvalidObjective);
        assert_eq!(error.message, "goal objective must be a non-empty string");
        let error = domain
            .create(
                &session,
                CreateGoalRequest {
                    objective: "x".to_owned(),
                    max_goal_rounds: Some(0),
                },
            )
            .expect_err("zero cap");
        assert_eq!(error.code, GoalErrorCode::InvalidMaxRounds);
        assert_eq!(
            error.message,
            "maxGoalRounds must be a positive safe integer"
        );
        let goal = create(&domain, &session, "x");
        assert_eq!(goal.max_goal_rounds(), DEFAULT_MAX_GOAL_ROUNDS);
        let error = GoalDomain::with_default_max_goal_rounds(0).expect_err("bad default");
        assert_eq!(error.code, GoalErrorCode::InvalidMaxRounds);
    }

    #[test]
    fn rejects_invalid_direct_configuration() {
        let error = GoalDomain::with_default_max_goal_rounds(u64::MAX).expect_err("unsafe");
        assert_eq!(error.code, GoalErrorCode::InvalidMaxRounds);
        let error = GoalDomain::with_default_max_goal_rounds(0).expect_err("zero");
        assert_eq!(
            error.harness(),
            dsh_types::HarnessError::new(
                "GOAL_INVALID_MAX_ROUNDS",
                "maxGoalRounds must be a positive safe integer"
            )
        );
    }

    #[test]
    fn reads_none_before_the_first_create_and_after_clear() {
        let session = goal_session();
        let domain = GoalDomain::new();
        assert_eq!(domain.get(&session).expect("get"), None);
        let goal = create(&domain, &session, "temporary");
        let tombstone = domain.clear(&session, &goal.goal_ref()).expect("clear");
        assert_eq!(tombstone, GoalRef::new(goal.id().clone(), 2));
        assert_eq!(domain.get(&session).expect("get"), None);
        let error = domain
            .clear(&session, &goal.goal_ref())
            .expect_err("clear twice");
        assert_eq!(error.code, GoalErrorCode::NotFound);
        assert_eq!(error.message, "no current goal");
        let next = create(&domain, &session, "fresh");
        assert_ne!(next.id(), goal.id());
    }

    #[test]
    fn edits_with_compare_and_set_and_rejects_empty_edits() {
        let session = goal_session();
        let domain = GoalDomain::new();
        let created = create(&domain, &session, "old");
        let error = domain
            .edit(&session, &created.goal_ref(), EditGoalRequest::default())
            .expect_err("empty edit");
        assert_eq!(error.code, GoalErrorCode::InvalidEdit);
        assert_eq!(
            error.message,
            "goal edit requires objective and/or maxGoalRounds"
        );
        let edited = domain
            .edit(
                &session,
                &created.goal_ref(),
                EditGoalRequest {
                    objective: Some(" new ".to_owned()),
                    max_goal_rounds: None,
                },
            )
            .expect("edit");
        assert_eq!(edited.objective(), "new");
        assert_eq!(edited.max_goal_rounds(), DEFAULT_MAX_GOAL_ROUNDS);
        assert_eq!(edited.revision(), 2);
        assert_eq!(edited.activation, GoalActivation::Armed);
        let error = domain
            .edit(
                &session,
                &created.goal_ref(),
                EditGoalRequest {
                    objective: None,
                    max_goal_rounds: Some(8),
                },
            )
            .expect_err("stale ref");
        assert_eq!(error.code, GoalErrorCode::StaleRevision);
        assert_eq!(
            error.message,
            format!(
                "stale goal ref \"{}\" revision 1; current is \"{}\" revision 2",
                created.id(),
                edited.id()
            )
        );
        let capped = domain
            .edit(
                &session,
                &edited.goal_ref(),
                EditGoalRequest {
                    objective: None,
                    max_goal_rounds: Some(8),
                },
            )
            .expect("cap");
        assert_eq!(capped.max_goal_rounds(), 8);
        let error = domain
            .edit(
                &session,
                &capped.goal_ref(),
                EditGoalRequest {
                    objective: Some(" ".to_owned()),
                    max_goal_rounds: None,
                },
            )
            .expect_err("blank objective");
        assert_eq!(error.code, GoalErrorCode::InvalidObjective);
    }

    #[test]
    fn supports_pause_resume_block_complete_and_clear_revisions() {
        let session = goal_session();
        let domain = GoalDomain::new();
        let mut goal = create(&domain, &session, "lifecycle");
        goal = domain.pause(&session, &goal.goal_ref()).expect("pause");
        assert_eq!(goal.phase(), GoalPhase::Paused);
        assert_eq!(goal.revision(), 2);
        assert_eq!(goal.activation, GoalActivation::Disarmed);
        goal = domain.resume(&session, &goal.goal_ref()).expect("resume");
        assert_eq!(goal.phase(), GoalPhase::Active);
        assert_eq!(goal.revision(), 3);
        assert_eq!(goal.activation, GoalActivation::Armed);
        goal = domain
            .block(
                &session,
                &goal.goal_ref(),
                "needs-input",
                "A choice is required.",
            )
            .expect("block");
        assert_eq!(
            goal.blocked_reason(),
            Some(&GoalBlockReason::new(
                "needs-input",
                "A choice is required."
            ))
        );
        assert_eq!(goal.activation, GoalActivation::Disarmed);
        let resumed = domain.resume(&session, &goal.goal_ref()).expect("resume");
        assert_eq!(resumed.blocked_reason(), None);
        let paused = domain.pause(&session, &resumed.goal_ref()).expect("pause");
        let complete = domain
            .complete(&session, &paused.goal_ref())
            .expect("complete");
        assert_eq!(complete.phase(), GoalPhase::Complete);
        let error = domain
            .resume(&session, &complete.goal_ref())
            .expect_err("complete cannot resume");
        assert_eq!(error.code, GoalErrorCode::InvalidTransition);
        assert_eq!(
            error.message,
            format!(
                "cannot resume goal \"{}\" from phase \"complete\"; expected active or paused or blocked",
                complete.id()
            )
        );
        let tombstone = domain.clear(&session, &complete.goal_ref()).expect("clear");
        assert_eq!(
            tombstone,
            GoalRef::new(complete.id().clone(), complete.revision() + 1)
        );
    }

    #[test]
    fn allows_completion_from_every_stopped_phase_and_replacement_only_after_it() {
        for phase in [GoalPhase::Paused, GoalPhase::Blocked] {
            let session = goal_session();
            let domain = GoalDomain::new();
            let goal = create(&domain, &session, "phase");
            let stopped = if phase == GoalPhase::Paused {
                domain.pause(&session, &goal.goal_ref()).expect("pause")
            } else {
                domain
                    .block(
                        &session,
                        &goal.goal_ref(),
                        "test-blocker",
                        "Blocked for the test.",
                    )
                    .expect("block")
            };
            let complete = domain
                .complete(&session, &stopped.goal_ref())
                .expect("complete");
            assert_eq!(complete.phase(), GoalPhase::Complete);
            let replacement = create(&domain, &session, "replacement");
            assert_ne!(replacement.id(), complete.id());
            assert_eq!(replacement.revision(), 1);
            assert_eq!(replacement.activation, GoalActivation::Armed);
        }
    }

    #[test]
    fn rejects_replacement_and_invalid_transitions_while_resumable() {
        let session = goal_session();
        let domain = GoalDomain::new();
        let goal = create(&domain, &session, "still active");
        let error = domain
            .create(
                &session,
                CreateGoalRequest {
                    objective: "replacement".to_owned(),
                    max_goal_rounds: None,
                },
            )
            .expect_err("replacement");
        assert_eq!(error.code, GoalErrorCode::AlreadyExists);
        assert_eq!(
            error.message,
            format!(
                "goal \"{}\" already exists with phase \"active\"",
                goal.id()
            )
        );
        let error = domain
            .resume(&session, &goal.goal_ref())
            .expect_err("armed resume");
        assert_eq!(error.code, GoalErrorCode::InvalidTransition);
        assert_eq!(
            error.message,
            format!("goal \"{}\" is already active and armed", goal.id())
        );
        let paused = domain.pause(&session, &goal.goal_ref()).expect("pause");
        let error = domain
            .pause(&session, &paused.goal_ref())
            .expect_err("double pause");
        assert_eq!(
            error.message,
            format!(
                "cannot pause goal \"{}\" from phase \"paused\"; expected active",
                goal.id()
            )
        );
        let error = domain
            .block(
                &session,
                &paused.goal_ref(),
                "test-blocker",
                "Blocked for the test.",
            )
            .expect_err("block paused");
        assert_eq!(error.code, GoalErrorCode::InvalidTransition);
    }

    #[test]
    fn records_canonical_blocker_reasons_and_enforces_the_round_cap() {
        let session = goal_session();
        let clock = Arc::new(FixedClock::new(100));
        let domain = GoalDomain::new().with_clock(clock.clone());
        let goal = domain
            .create(
                &session,
                CreateGoalRequest {
                    objective: "bounded".to_owned(),
                    max_goal_rounds: Some(2),
                },
            )
            .expect("create");
        for (code, message) in [
            ("Not Canonical", "invalid code"),
            ("round-limit", "   "),
            ("", "missing code"),
        ] {
            let error = domain
                .block(&session, &goal.goal_ref(), code, message)
                .expect_err("invalid reason");
            assert_eq!(error.code, GoalErrorCode::InvalidBlockReason);
            assert_eq!(
                error.message,
                "goal block reason requires a lower-kebab-case code and a non-empty message"
            );
        }
        append_goal_round(&session, &goal.goal_ref(), 1);
        assert_eq!(
            domain
                .get(&session)
                .expect("get")
                .expect("goal")
                .rounds_started,
            1
        );
        append_goal_round(&session, &goal.goal_ref(), 2);
        let blocked = domain
            .block(
                &session,
                &goal.goal_ref(),
                "round-limit",
                "  Goal round limit reached.  ",
            )
            .expect("block");
        assert_eq!(
            blocked.blocked_reason(),
            Some(&GoalBlockReason::new(
                "round-limit",
                "Goal round limit reached."
            ))
        );
        assert_eq!(blocked.rounds_started, 2);
        assert_eq!(blocked.activation, GoalActivation::Disarmed);
        let error = domain
            .resume(&session, &blocked.goal_ref())
            .expect_err("exhausted");
        assert_eq!(
            error.message,
            format!(
                "goal \"{}\" exhausted 2 goal rounds; increase maxGoalRounds before resuming",
                blocked.id()
            )
        );
        clock.set(101);
        let edited = domain
            .edit(
                &session,
                &blocked.goal_ref(),
                EditGoalRequest {
                    objective: None,
                    max_goal_rounds: Some(3),
                },
            )
            .expect("cap");
        assert_eq!(
            edited.blocked_reason(),
            Some(&GoalBlockReason::new(
                "round-limit",
                "Goal round limit reached."
            ))
        );
        let resumed = domain.resume(&session, &edited.goal_ref()).expect("resume");
        assert_eq!(resumed.phase(), GoalPhase::Active);
        assert_eq!(resumed.max_goal_rounds(), 3);
        assert_eq!(resumed.blocked_reason(), None);
    }

    #[test]
    fn keeps_mutation_timestamps_monotonic_when_the_wall_clock_moves_backward() {
        let session = goal_session();
        let (domain, clock) = domain_with_clock(100);
        let goal = create(&domain, &session, "monotonic time");
        assert_eq!(goal.created_at, 100);
        clock.set(90);
        let paused = domain.pause(&session, &goal.goal_ref()).expect("pause");
        assert_eq!(paused.updated_at, 100);
        clock.set(80);
        domain.clear(&session, &paused.goal_ref()).expect("clear");
        let clear = session
            .snapshot()
            .events
            .into_iter()
            .rfind(|event| event.event_type == "goal/change")
            .expect("clear event");
        assert_eq!(clear.data["operation"], "clear");
        assert_eq!(clear.data["clearedAt"], 100);
        assert_eq!(
            crate::fold::fold_goal(&session.snapshot().events),
            Ok(crate::fold::FoldedGoal {
                goal: None,
                rounds_started: 0,
                created_at: None,
                updated_at: None,
                last_ref: Some(GoalRef::new(goal.id().clone(), 3)),
            })
        );
    }

    #[test]
    fn folds_replayed_events_into_a_disarmed_view() {
        let first = goal_session();
        let domain = GoalDomain::new();
        let created = domain
            .create(
                &first,
                CreateGoalRequest {
                    objective: "seed me".to_owned(),
                    max_goal_rounds: Some(9),
                },
            )
            .expect("create");
        append_goal_round(&first, &created.goal_ref(), 1);
        append_goal_round(&first, &created.goal_ref(), 2);
        assert_eq!(
            domain
                .get(&first)
                .expect("get")
                .expect("goal")
                .rounds_started,
            2
        );

        // A fresh process folds the same durable log and starts disarmed.
        let resumed = GoalDomain::new();
        let view = resumed.get(&first).expect("get").expect("goal");
        assert_eq!(view.id(), created.id());
        assert_eq!(view.rounds_started, 2);
        assert_eq!(view.activation, GoalActivation::Disarmed);
        assert_eq!(view.objective(), "seed me");
    }

    #[test]
    fn disarms_on_a_session_start_edge_without_writing_a_revision() {
        let session = goal_session();
        let domain = GoalDomain::new();
        let goal = create(&domain, &session, "stay stopped after resume");
        assert_eq!(goal.activation, GoalActivation::Armed);
        let before = session.snapshot().events.len();
        domain.on_agent_created(session.header().id.as_str());
        let view = domain.get(&session).expect("get").expect("goal");
        assert_eq!(view.activation, GoalActivation::Disarmed);
        assert_eq!(session.snapshot().events.len(), before);
        let resumed = domain.resume(&session, &view.goal_ref()).expect("resume");
        assert_eq!(resumed.revision(), 2);
        assert_eq!(resumed.activation, GoalActivation::Armed);
    }

    #[test]
    fn disarm_keeps_the_revision_and_a_lifecycle_owner_can_resume() {
        let session = goal_session();
        let domain = GoalDomain::new();
        let goal = create(&domain, &session, "survive driver reload");
        let before = session.snapshot().events.len();
        let disarmed = domain.disarm(&session).expect("disarm").expect("view");
        assert_eq!(disarmed.id(), goal.id());
        assert_eq!(disarmed.revision(), goal.revision());
        assert_eq!(disarmed.phase(), GoalPhase::Active);
        assert_eq!(disarmed.activation, GoalActivation::Disarmed);
        assert_eq!(session.snapshot().events.len(), before);
        let resumed = domain
            .resume(&session, &disarmed.goal_ref())
            .expect("resume");
        assert_eq!(resumed.revision(), 2);
        assert_eq!(resumed.activation, GoalActivation::Armed);
    }

    #[test]
    fn an_external_goal_change_disarms_local_activation() {
        let session = goal_session();
        let domain = GoalDomain::new();
        let created = create(&domain, &session, "before external edit");
        assert_eq!(created.activation, GoalActivation::Armed);
        let change = GoalChange::Snapshot(GoalSnapshotChange {
            operation: GoalSnapshotOperation::Edit,
            goal: GoalSnapshot {
                id: created.id().clone(),
                revision: created.revision() + 1,
                objective: "observe external append".to_owned(),
                phase: GoalPhase::Active,
                blocked_reason: None,
                max_goal_rounds: created.max_goal_rounds(),
            },
            rounds_started: created.rounds_started,
            created_at: created.created_at,
            updated_at: created.updated_at,
        });
        let event = session
            .append("goal/change", change.to_value(), None, Vec::new())
            .expect("external append");
        domain.observe_event(session.header().id.as_str(), &event);
        let view = domain.get(&session).expect("get").expect("goal");
        assert_eq!(view.objective(), "observe external append");
        assert_eq!(view.activation, GoalActivation::Disarmed);
    }

    #[test]
    fn rejects_access_after_a_retained_replay_failure() {
        let session = goal_session();
        let domain = GoalDomain::new();
        session
            .append(
                "goal/change",
                json!({"kind": "goal/change", "version": 1, "operation": "create"}),
                None,
                Vec::new(),
            )
            .expect("malformed durable event");
        let error = domain.get(&session).expect_err("corrupt");
        assert_eq!(error.code, GoalErrorCode::StateCorrupt);
        assert_eq!(
            error.message,
            "goal replay failed at session event 0: goal snapshot change must have exactly createdAt,goal,kind,operation,roundsStarted,updatedAt,version fields"
        );
    }

    #[test]
    fn forwarding_an_own_mutation_keeps_its_activation() {
        let session = goal_session();
        let domain = GoalDomain::new();
        let created = create(&domain, &session, "forwarded create");
        assert_eq!(created.activation, GoalActivation::Armed);
        let event = session.snapshot().events[0].clone();
        domain.observe_event(session.header().id.as_str(), &event);
        assert_eq!(
            domain.get(&session).expect("get").expect("goal").activation,
            GoalActivation::Armed
        );
        // Forwarding it again stays idempotent.
        domain.observe_event(session.header().id.as_str(), &event);
        assert_eq!(
            domain.activation(session.header().id.as_str()),
            GoalActivation::Armed
        );
    }

    #[test]
    fn disarm_refuses_corrupt_state() {
        let session = goal_session();
        let domain = GoalDomain::new();
        session
            .append(
                "goal/change",
                json!({"kind": "goal/change", "version": 1, "operation": "create"}),
                None,
                Vec::new(),
            )
            .expect("malformed");
        let error = domain.disarm(&session).expect_err("corrupt");
        assert_eq!(error.code, GoalErrorCode::StateCorrupt);
    }

    #[test]
    fn open_turn_human_input_does_not_change_goal_state() {
        let session = goal_session();
        let domain = GoalDomain::new();
        open_turn(&session, 1);
        append_human_message(&session, "m1");
        assert_eq!(domain.get(&session).expect("get"), None);
        let created = create(&domain, &session, "unaffected");
        assert_eq!(
            crate::fold::fold_goal(&session.snapshot().events)
                .expect("fold")
                .goal
                .expect("goal")
                .id,
            created.id().clone()
        );
    }

    #[test]
    fn appends_no_derived_message_and_keeps_events_unattributed() {
        let session = goal_session();
        let domain = GoalDomain::new();
        let goal = create(&domain, &session, "no model context");
        let _ = goal;
        assert!(session.derive_messages().is_empty());
        assert!(
            session
                .snapshot()
                .events
                .iter()
                .all(|event| event.surface_op.is_none())
        );
        assert_eq!(session.snapshot().events[0].event_type, "goal/change");
        let snapshot = snapshot_change();
        assert_eq!(snapshot.operation, GoalSnapshotOperation::Create);
    }
}
