//! Pure plan-mode types.
//!
//! Port of `@deepseek-ai/dsh-plan-mode/src/types.ts` and `src/error.ts`.

use std::fmt;

/// The plan projection's wire value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PlanProjection {
    /// The logged state in force (the last `plan/mode`, inactive before the first).
    pub active: bool,
    /// True while a logged selection targets a state other than `active`.
    pub pending: bool,
}

/// One `/plan` command awaiting its paired settlement.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlanCommandRun {
    /// Command identity.
    pub command_id: String,
    /// Mode the selection targets.
    pub wanted: bool,
}

/// Host state used to derive [`PlanProjection`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PlanUnitState {
    /// Logged plan mode.
    pub active: bool,
    /// The selection's target mode; `None` when no selection is outstanding.
    pub wanted: Option<bool>,
    /// The latest plan command awaiting its paired settlement.
    pub running: Option<PlanCommandRun>,
    /// Whether a logged `plan/mode` has ever activated plan mode.
    pub entered: bool,
}

/// Every machine-routable plan-mode failure.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlanModeErrorCode {
    /// The caller's committed state is not plan mode.
    NotActive,
    /// Plan mode was reloaded during the review; present the plan again.
    ReviewInterrupted,
    /// The user chose to keep planning.
    RevisionRequested,
    /// The plan projection reader is not registered yet.
    StateUnavailable,
    /// The durable `plan/mode` write failed; the selection stays retryable.
    AppendFailed,
}

impl PlanModeErrorCode {
    /// Stable wire code.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::NotActive => "PLAN_NOT_ACTIVE",
            Self::ReviewInterrupted => "PLAN_REVIEW_INTERRUPTED",
            Self::RevisionRequested => "PLAN_REVISION_REQUESTED",
            Self::StateUnavailable => "PLAN_STATE_UNAVAILABLE",
            Self::AppendFailed => "PLAN_APPEND_FAILED",
        }
    }
}

/// Typed plan-mode failure.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{}: {message}", code.as_str())]
pub struct PlanModeError {
    /// Failure class.
    pub code: PlanModeErrorCode,
    /// Reason and next step for the caller.
    pub message: String,
}

impl PlanModeError {
    /// Build an error.
    #[must_use]
    pub fn new(code: PlanModeErrorCode, message: impl Into<String>) -> Self {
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

/// What one `set` call did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SetOutcome {
    /// Logged immediately.
    Committed,
    /// Awaiting the next accepted in-turn pre-step.
    Queued,
    /// An opposite pending selection was cleared; the logged state already matches.
    Cancelled,
    /// Already in that state.
    Noop,
}

/// Current logged state plus any selected state awaiting the next pre-step.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PlanSelection {
    /// Logged state used to assemble the current step.
    pub active: bool,
    /// Selected state waiting to be appended, when one differs.
    pub pending: Option<bool>,
}

/// One model-visible mode notice a committed user selection contributes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlanNarration {
    /// Message identity.
    pub id: String,
    /// Text block.
    pub content: Vec<serde_json::Value>,
    /// `{ kind: 'plan-mode', form: 'notice', summary }`.
    pub source: serde_json::Value,
}

impl PlanNarration {
    /// Encode the notice as a session `user/message` payload.
    #[must_use]
    pub fn to_value(&self) -> serde_json::Value {
        serde_json::json!({
            "role": "user",
            "id": self.id,
            "content": self.content,
            "source": self.source,
        })
    }
}

impl fmt::Display for PlanSelection {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "active={}", self.active)?;
        if let Some(pending) = self.pending {
            write!(formatter, ", pending={pending}")?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn error_codes_are_stable() {
        assert_eq!(PlanModeErrorCode::NotActive.as_str(), "PLAN_NOT_ACTIVE");
        assert_eq!(
            PlanModeErrorCode::ReviewInterrupted.as_str(),
            "PLAN_REVIEW_INTERRUPTED"
        );
        assert_eq!(
            PlanModeErrorCode::RevisionRequested.as_str(),
            "PLAN_REVISION_REQUESTED"
        );
        assert_eq!(
            PlanModeErrorCode::StateUnavailable.as_str(),
            "PLAN_STATE_UNAVAILABLE"
        );
        let error = PlanModeError::new(PlanModeErrorCode::NotActive, "nope");
        assert_eq!(error.to_string(), "PLAN_NOT_ACTIVE: nope");
        assert_eq!(error.harness().code, "PLAN_NOT_ACTIVE");
    }

    #[test]
    fn narration_encodes_a_notice_message() {
        let narration = PlanNarration {
            id: "m".to_owned(),
            content: vec![serde_json::json!({"type": "text", "text": "hi"})],
            source: serde_json::json!({
                "kind": "plan-mode", "form": "notice", "summary": "hi",
            }),
        };
        assert_eq!(narration.to_value()["source"]["kind"], "plan-mode");
        assert_eq!(narration.to_value()["role"], "user");
    }
}
