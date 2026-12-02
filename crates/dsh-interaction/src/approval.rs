//! The approval seam: `ask`/`never` policy, the one-shot request, and its audit.
//!
//! Port of `@deepseek-ai/dsh-user-approval`. The oracle dispatches a Cordis
//! waterfall (`approval/request`) whose listeners are human or machine
//! answerers, decided only after the session policy. A Rust host implements
//! [`ApprovalChannel`]; without one every ask resolves
//! [`ApprovalOutcome::Unavailable`], the fail-closed outcome consumers must
//! treat as a refusal.
//!
//! Every ask is enclosed by an open turn and appends the log-only
//! `approval/asked` + `approval/decided` pair. A grant applies only to the
//! request that produced it: there is no allow-always, remembered rule, or grant
//! store.

use async_trait::async_trait;
use dsh_session::SessionHandle;
use serde_json::{Map, Value, json};
use std::sync::Arc;
use tokio_util::sync::CancellationToken;
/// A session's approval policy.
///
/// - [`ApprovalPolicy::Ask`] (the default) delegates to the configured
///   answerers; with none, the chain falls through to the fail-closed
///   [`ApprovalOutcome::Unavailable`].
/// - [`ApprovalPolicy::Never`] never prompts anyone: every ask resolves
///   [`ApprovalOutcome::Rejected`] deterministically. The strict headless stance
///   for CI and unattended runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ApprovalPolicy {
    /// Ask the configured answerers.
    Ask,
    /// Never prompt anyone; reject deterministically.
    Never,
}

/// Every [`ApprovalPolicy`], in help order.
pub const APPROVAL_POLICIES: [ApprovalPolicy; 2] = [ApprovalPolicy::Ask, ApprovalPolicy::Never];

impl ApprovalPolicy {
    /// Wire name.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ask => "ask",
            Self::Never => "never",
        }
    }

    /// Parse a wire name; `None` for anything outside the closed vocabulary.
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "ask" => Some(Self::Ask),
            "never" => Some(Self::Never),
            _ => None,
        }
    }

    /// Model-facing policy name used by the switch notice.
    #[must_use]
    pub fn notice_name(self) -> &'static str {
        match self {
            Self::Ask => POLICY_NOTICE_ASK,
            Self::Never => POLICY_NOTICE_NEVER,
        }
    }
}

/// Model-facing statement for the deterministic `never` policy.
pub const NEVER_SENTENCE: &str = "Approval prompts are disabled in this session: actions that \
                                 require approval are rejected automatically — do not request \
                                 sandbox escalation (do not set `sandbox_permissions`).";
/// Model-facing statement for an interactive policy that may still fail closed.
pub const ASK_SENTENCE: &str = "Approval prompts are enabled in this session: operations that \
                                require approval may ask through the configured answerers; \
                                without an available answerer, the request fails closed.";
/// Switch-notice name of [`ApprovalPolicy::Ask`].
pub const POLICY_NOTICE_ASK: &str = "ask the user for approval";
/// Switch-notice name of [`ApprovalPolicy::Never`].
pub const POLICY_NOTICE_NEVER: &str = "never ask the user for approval";
/// Diagnostic for an untrusted policy string.
pub const POLICY_VALIDATION_MESSAGE: &str = "approval policy must be one of \"ask\" or \"never\"";
/// Code of an ask made outside an open turn.
pub const APPROVAL_TURN_REQUIRED_CODE: &str = "APPROVAL_TURN_REQUIRED";
/// Diagnostic of an ask made outside an open turn.
pub const APPROVAL_TURN_REQUIRED_MESSAGE: &str = "approval.request() outside an open turn: the \
                                                  approval/asked + approval/decided audit pair must \
                                                  be turn-enclosed (a bare event between turns is \
                                                  crash-tail garbage on reload). Ask from inside \
                                                  the turn that needs the decision.";
/// Code of an audit append that could not commit.
pub const APPROVAL_AUDIT_FAILED_CODE: &str = "APPROVAL_AUDIT_FAILED";

/// The closed approval outcomes.
///
/// Callers fail closed on [`ApprovalOutcome::Unavailable`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ApprovalOutcome {
    /// A one-shot grant for the requested action.
    AllowedOnce,
    /// Explicit rejection.
    Rejected,
    /// The question was withdrawn or its answer arrived too late.
    Cancelled,
    /// No answerer could decide.
    Unavailable,
}

impl ApprovalOutcome {
    /// Wire name, as recorded in `approval/decided`.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::AllowedOnce => "allowed-once",
            Self::Rejected => "rejected",
            Self::Cancelled => "cancelled",
            Self::Unavailable => "unavailable",
        }
    }

    /// Parse a wire name; `None` outside the closed vocabulary.
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "allowed-once" => Some(Self::AllowedOnce),
            "rejected" => Some(Self::Rejected),
            "cancelled" => Some(Self::Cancelled),
            "unavailable" => Some(Self::Unavailable),
            _ => None,
        }
    }
}

/// Why an answerer could not decide.
///
/// The message is never model-facing: a failing answerer fails the question
/// closed to [`ApprovalOutcome::Unavailable`], exactly as the oracle contains
/// listener failures.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ApprovalFailure {
    /// The answerer's own message, for host diagnostics.
    pub message: String,
}

impl ApprovalFailure {
    /// Build a failure with a message.
    #[must_use]
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

/// One request for a decision.
#[derive(Clone, Debug)]
pub struct ApprovalRequest {
    /// The asking agent's session; also the log that receives the audit pair.
    pub session: SessionHandle,
    /// The tool the question is about.
    pub tool_name: String,
    /// The exact tool call being decided, when the asker has one.
    pub call_id: Option<String>,
    /// The asker's human-readable explanation of why it asks.
    pub reason: Option<String>,
    /// Localized presentation copy for the UI; never persisted in the audit.
    pub display_reason: Option<Value>,
    /// Aborting withdraws the question; a late answer is discarded.
    pub signal: CancellationToken,
}

impl ApprovalRequest {
    /// Build a request for one tool and its session.
    #[must_use]
    pub fn new(session: SessionHandle, tool_name: impl Into<String>) -> Self {
        Self {
            session,
            tool_name: tool_name.into(),
            call_id: None,
            reason: None,
            display_reason: None,
            signal: CancellationToken::new(),
        }
    }

    /// Link the presented tool call.
    #[must_use]
    pub fn with_call_id(mut self, call_id: impl Into<String>) -> Self {
        self.call_id = Some(call_id.into());
        self
    }

    /// Attach the asker's reason.
    #[must_use]
    pub fn with_reason(mut self, reason: impl Into<String>) -> Self {
        self.reason = Some(reason.into());
        self
    }

    /// Attach localized presentation copy for a capable UI.
    #[must_use]
    pub fn with_display_reason(mut self, display_reason: Value) -> Self {
        self.display_reason = Some(display_reason);
        self
    }

    /// Share one cancellation lifetime.
    #[must_use]
    pub fn with_signal(mut self, signal: CancellationToken) -> Self {
        self.signal = signal;
        self
    }
}

/// The seam a host's approval answerer implements.
///
/// The oracle's waterfall listener returns an outcome to claim the request or
/// calls `next()` to delegate. A Rust host composes one terminal channel; it
/// cannot bypass the engine-level `never` policy, which is decided before any
/// dispatch.
#[async_trait]
pub trait ApprovalChannel: Send + Sync {
    /// Decide one request.
    ///
    /// A failure is contained and resolves [`ApprovalOutcome::Unavailable`].
    async fn decide(&self, request: &ApprovalRequest) -> Result<ApprovalOutcome, ApprovalFailure>;
}

/// A coded approval-seam failure.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{code}: {message}")]
pub struct ApprovalError {
    /// Stable machine code.
    pub code: String,
    /// Human-readable diagnostic.
    pub message: String,
}

impl ApprovalError {
    /// Build a coded failure.
    #[must_use]
    pub fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
        }
    }
}

/// Plugin configuration: the default policy for sessions without an override.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ApprovalConfig {
    /// Default [`ApprovalPolicy`].
    pub policy: ApprovalPolicy,
}

impl Default for ApprovalConfig {
    fn default() -> Self {
        Self {
            policy: ApprovalPolicy::Ask,
        }
    }
}

impl ApprovalConfig {
    /// Validate one untrusted policy string, as the headless flag supplies it.
    pub fn resolve(policy: &str) -> Result<Self, String> {
        let policy =
            ApprovalPolicy::parse(policy).ok_or_else(|| POLICY_VALIDATION_MESSAGE.to_owned())?;
        Ok(Self { policy })
    }
}

/// The approval service.
///
/// Reads each session's policy override from its log, applies the configured
/// default, audits every request, and dispatches to the mounted answerer.
pub struct ApprovalService {
    config: ApprovalConfig,
    channel: Option<Arc<dyn ApprovalChannel>>,
}

impl std::fmt::Debug for ApprovalService {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ApprovalService")
            .field("policy", &self.config.policy)
            .field("connected", &self.channel.is_some())
            .finish()
    }
}

impl Default for ApprovalService {
    fn default() -> Self {
        Self::new()
    }
}

impl ApprovalService {
    /// Build the service with the default `ask` policy and no answerer: every
    /// ask audits and fails closed.
    #[must_use]
    pub fn new() -> Self {
        Self {
            config: ApprovalConfig::default(),
            channel: None,
        }
    }

    /// Build the service with an explicit default policy and no answerer.
    #[must_use]
    pub fn with_config(config: ApprovalConfig) -> Self {
        Self {
            config,
            channel: None,
        }
    }

    /// Build the service over a host's answerer.
    #[must_use]
    pub fn with_channel(config: ApprovalConfig, channel: Arc<dyn ApprovalChannel>) -> Self {
        Self {
            config,
            channel: Some(channel),
        }
    }

    /// The configured default policy.
    #[must_use]
    pub fn config(&self) -> &ApprovalConfig {
        &self.config
    }

    /// Whether an answerer is mounted.
    #[must_use]
    pub fn is_connected(&self) -> bool {
        self.channel.is_some()
    }

    /// The session's effective policy: its last logged override, else the
    /// configured default.
    #[must_use]
    pub fn effective_policy(&self, session: &SessionHandle) -> ApprovalPolicy {
        self.override_of(session).unwrap_or(self.config.policy)
    }

    /// The session's last logged policy override, ignoring the default.
    #[must_use]
    pub fn override_of(&self, session: &SessionHandle) -> Option<ApprovalPolicy> {
        session
            .snapshot()
            .events
            .iter()
            .rev()
            .find(|event| event.event_type == "approval/policy")
            .and_then(|event| {
                event
                    .data
                    .get("policy")
                    .and_then(Value::as_str)
                    .and_then(ApprovalPolicy::parse)
            })
    }

    /// The complete current meaning of the session's policy, for the runtime
    /// context snapshot.
    ///
    /// Empty without a session: a bare prompt assembly (diagnostics, tests) has
    /// no session policy to state.
    #[must_use]
    pub fn policy_context(&self, session: Option<&SessionHandle>) -> &'static str {
        let Some(session) = session else {
            return "";
        };
        match self.effective_policy(session) {
            ApprovalPolicy::Never => NEVER_SENTENCE,
            ApprovalPolicy::Ask => ASK_SENTENCE,
        }
    }

    /// Ask for one decision, enclosing it in the session's log.
    ///
    /// # Errors
    ///
    /// [`APPROVAL_TURN_REQUIRED_CODE`] when no turn is open (nothing is
    /// appended), or [`APPROVAL_AUDIT_FAILED_CODE`] when either audit append
    /// fails: a decision that cannot be logged is never returned.
    pub async fn request(
        &self,
        request: ApprovalRequest,
    ) -> Result<ApprovalOutcome, ApprovalError> {
        if !turn_open(&request.session) {
            return Err(ApprovalError::new(
                APPROVAL_TURN_REQUIRED_CODE,
                APPROVAL_TURN_REQUIRED_MESSAGE,
            ));
        }
        let id = uuid::Uuid::new_v4().to_string();
        let mut asked = Map::new();
        asked.insert("id".to_owned(), Value::String(id.clone()));
        asked.insert(
            "toolName".to_owned(),
            Value::String(request.tool_name.clone()),
        );
        if let Some(call_id) = &request.call_id {
            asked.insert("callId".to_owned(), Value::String(call_id.clone()));
        }
        if let Some(reason) = &request.reason {
            asked.insert("reason".to_owned(), Value::String(reason.clone()));
        }
        audit(&request.session, "approval/asked", Value::Object(asked))?;
        let outcome = self.decide(&request).await;
        audit(
            &request.session,
            "approval/decided",
            json!({"id": id, "outcome": outcome.as_str()}),
        )?;
        Ok(outcome)
    }

    /// Switch one session's policy and return the model-facing transition
    /// notice, or `None` when the policy did not change.
    ///
    /// The oracle also injects the notice as a sourced user message; a Rust host
    /// injects the returned text because the agent inbox is host-owned.
    ///
    /// # Errors
    ///
    /// [`APPROVAL_AUDIT_FAILED_CODE`] when the `approval/policy` append fails.
    pub fn set_policy(
        &self,
        session: &SessionHandle,
        policy: ApprovalPolicy,
    ) -> Result<Option<String>, ApprovalError> {
        let previous = self.effective_policy(session);
        if previous == policy {
            return Ok(None);
        }
        Self::set_approval_policy(session, policy)?;
        Ok(Some(switch_notice(previous, policy)))
    }

    /// Write one policy record without a transition notice.
    ///
    /// This is the direct durable path session initialization uses.
    ///
    /// # Errors
    ///
    /// [`APPROVAL_AUDIT_FAILED_CODE`] when the append fails.
    pub fn set_approval_policy(
        session: &SessionHandle,
        policy: ApprovalPolicy,
    ) -> Result<(), ApprovalError> {
        audit(
            session,
            "approval/policy",
            json!({"policy": policy.as_str()}),
        )
    }

    /// Apply the session policy, then dispatch the answerer, contained and raced
    /// against the request's cancellation lifetime.
    async fn decide(&self, request: &ApprovalRequest) -> ApprovalOutcome {
        if request.signal.is_cancelled() {
            return ApprovalOutcome::Cancelled;
        }
        // The `never` policy is decided here, before any dispatch: a channel
        // registered later cannot bypass the deterministic rejection.
        if self.effective_policy(&request.session) == ApprovalPolicy::Never {
            return ApprovalOutcome::Rejected;
        }
        let Some(channel) = &self.channel else {
            return ApprovalOutcome::Unavailable;
        };
        tokio::select! {
            biased;
            () = request.signal.cancelled() => ApprovalOutcome::Cancelled,
            decision = channel.decide(request) => match decision {
                Ok(outcome) => outcome,
                Err(_) => ApprovalOutcome::Unavailable,
            },
        }
    }
}

/// The model-facing notice for one policy transition.
#[must_use]
pub fn switch_notice(previous: ApprovalPolicy, policy: ApprovalPolicy) -> String {
    format!(
        "The user changed the approval policy from \"{}\" to \"{}\".",
        previous.notice_name(),
        policy.notice_name()
    )
}

/// Append one audit record, reporting a failure that would hide a decision.
fn audit(session: &SessionHandle, event_type: &str, data: Value) -> Result<(), ApprovalError> {
    session
        .append(event_type, data, None, Vec::new())
        .map(|_| ())
        .map_err(|error| {
            ApprovalError::new(
                APPROVAL_AUDIT_FAILED_CODE,
                format!("approval log append failed: {error}"),
            )
        })
}

/// Whether the session has a turn that no later `turn/end` closed.
fn turn_open(session: &SessionHandle) -> bool {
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

/// Whether an outcome is a grant; no other outcome is consent.
#[must_use]
pub fn is_allowed(outcome: ApprovalOutcome) -> bool {
    outcome == ApprovalOutcome::AllowedOnce
}

/// Whether an outcome must be treated as a refusal.
#[must_use]
pub fn fails_closed(outcome: ApprovalOutcome) -> bool {
    matches!(
        outcome,
        ApprovalOutcome::Rejected | ApprovalOutcome::Cancelled | ApprovalOutcome::Unavailable
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use dsh_session::{SessionHeader, SessionStore};
    use dsh_types::SessionId;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn session(id: &str) -> SessionHandle {
        SessionHandle::new(SessionStore::new(SessionHeader::new(SessionId::new(id), 1)))
    }

    fn open_turn(session: &SessionHandle, turn: u64) {
        session
            .append("turn/start", json!({"turn": turn}), None, Vec::new())
            .expect("turn start");
    }

    fn events(session: &SessionHandle) -> Vec<(String, Value)> {
        session
            .snapshot()
            .events
            .into_iter()
            .map(|event| (event.event_type, event.data))
            .collect()
    }

    struct Canned {
        outcome: Result<ApprovalOutcome, ApprovalFailure>,
        calls: AtomicUsize,
        requests: Mutex<Vec<ApprovalRequest>>,
    }

    impl Canned {
        fn allowed() -> Arc<Self> {
            Arc::new(Self {
                outcome: Ok(ApprovalOutcome::AllowedOnce),
                calls: AtomicUsize::new(0),
                requests: Mutex::new(Vec::new()),
            })
        }

        fn failing() -> Arc<Self> {
            Arc::new(Self {
                outcome: Err(ApprovalFailure::new("answerer crashed")),
                calls: AtomicUsize::new(0),
                requests: Mutex::new(Vec::new()),
            })
        }
    }

    #[async_trait]
    impl ApprovalChannel for Canned {
        async fn decide(
            &self,
            request: &ApprovalRequest,
        ) -> Result<ApprovalOutcome, ApprovalFailure> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            self.requests
                .lock()
                .expect("requests")
                .push(request.clone());
            match &self.outcome {
                Ok(outcome) => Ok(*outcome),
                Err(failure) => Err(failure.clone()),
            }
        }
    }

    #[test]
    fn policy_sentences_match_the_oracle() {
        let service = ApprovalService::new();
        let ask = session("s-ask");
        assert_eq!(
            service.policy_context(Some(&ask)),
            "Approval prompts are enabled in this session: operations that require approval may \
             ask through the configured answerers; without an available answerer, the request \
             fails closed."
        );
        let never = session("s-never");
        ApprovalService::set_approval_policy(&never, ApprovalPolicy::Never).expect("policy");
        assert_eq!(
            service.policy_context(Some(&never)),
            "Approval prompts are disabled in this session: actions that require approval are \
             rejected automatically — do not request sandbox escalation (do not set \
             `sandbox_permissions`)."
        );
        assert_eq!(service.policy_context(None), "");
        assert_eq!(
            switch_notice(ApprovalPolicy::Ask, ApprovalPolicy::Never),
            "The user changed the approval policy from \"ask the user for approval\" to \"never \
             ask the user for approval\"."
        );
    }

    #[test]
    fn policies_and_outcomes_round_trip() {
        assert_eq!(ApprovalPolicy::parse("ask"), Some(ApprovalPolicy::Ask));
        assert_eq!(ApprovalPolicy::parse("never"), Some(ApprovalPolicy::Never));
        assert_eq!(ApprovalPolicy::parse("sometimes"), None);
        assert_eq!(ApprovalPolicy::Never.as_str(), "never");
        assert_eq!(
            ApprovalConfig::resolve("sometimes").expect_err("invalid"),
            "approval policy must be one of \"ask\" or \"never\""
        );
        assert_eq!(
            ApprovalConfig::resolve("never").expect("valid").policy,
            ApprovalPolicy::Never
        );
        for outcome in [
            ApprovalOutcome::AllowedOnce,
            ApprovalOutcome::Rejected,
            ApprovalOutcome::Cancelled,
            ApprovalOutcome::Unavailable,
        ] {
            assert_eq!(ApprovalOutcome::parse(outcome.as_str()), Some(outcome));
        }
        assert!(is_allowed(ApprovalOutcome::AllowedOnce));
        assert!(fails_closed(ApprovalOutcome::Unavailable));
    }

    #[test]
    fn a_direct_policy_write_is_one_log_only_event() {
        let session = session("s1");
        ApprovalService::set_approval_policy(&session, ApprovalPolicy::Never).expect("policy");
        assert_eq!(
            events(&session),
            vec![("approval/policy".to_owned(), json!({"policy": "never"}))]
        );
        assert_eq!(session.snapshot().events[0].surface_op, None);
        assert!(session.derive_messages().is_empty());
    }

    #[test]
    fn the_last_override_wins_and_the_default_fills_the_gap() {
        let session = session("s1");
        let service = ApprovalService::with_config(ApprovalConfig {
            policy: ApprovalPolicy::Never,
        });
        assert_eq!(service.effective_policy(&session), ApprovalPolicy::Never);
        assert!(service.override_of(&session).is_none());
        ApprovalService::set_approval_policy(&session, ApprovalPolicy::Ask).expect("policy");
        assert_eq!(service.effective_policy(&session), ApprovalPolicy::Ask);
        ApprovalService::set_approval_policy(&session, ApprovalPolicy::Never).expect("policy");
        assert_eq!(service.effective_policy(&session), ApprovalPolicy::Never);
    }

    #[test]
    fn set_policy_reports_one_transition_notice() {
        let session = session("s1");
        let service = ApprovalService::new();
        assert_eq!(
            service
                .set_policy(&session, ApprovalPolicy::Ask)
                .expect("ask"),
            None
        );
        assert!(events(&session).is_empty());
        assert_eq!(
            service
                .set_policy(&session, ApprovalPolicy::Never)
                .expect("never"),
            Some(
                "The user changed the approval policy from \"ask the user for approval\" to \
                 \"never ask the user for approval\"."
                    .to_owned()
            )
        );
        assert_eq!(
            service
                .set_policy(&session, ApprovalPolicy::Never)
                .expect("same"),
            None
        );
        assert_eq!(events(&session).len(), 1);
    }

    #[tokio::test]
    async fn a_request_outside_an_open_turn_fails_before_auditing() {
        let session = session("s1");
        let service = ApprovalService::new();
        let error = service
            .request(ApprovalRequest::new(session.clone(), "bash"))
            .await
            .expect_err("closed turn");
        assert_eq!(error.code, APPROVAL_TURN_REQUIRED_CODE);
        assert_eq!(
            error.message,
            "approval.request() outside an open turn: the approval/asked + approval/decided audit \
             pair must be turn-enclosed (a bare event between turns is crash-tail garbage on \
             reload). Ask from inside the turn that needs the decision."
        );
        assert!(events(&session).is_empty());
    }

    #[tokio::test]
    async fn an_ask_without_an_answerer_audits_and_fails_closed() {
        let session = session("s1");
        open_turn(&session, 1);
        let service = ApprovalService::new();
        let outcome = service
            .request(
                ApprovalRequest::new(session.clone(), "bash")
                    .with_call_id("call-1")
                    .with_reason("needs the network"),
            )
            .await
            .expect("audited");
        assert_eq!(outcome, ApprovalOutcome::Unavailable);
        let recorded = events(&session);
        assert_eq!(recorded.len(), 3);
        assert_eq!(recorded[1].0, "approval/asked");
        let asked = recorded[1].1.as_object().expect("asked object");
        assert_eq!(asked["toolName"], "bash");
        assert_eq!(asked["callId"], "call-1");
        assert_eq!(asked["reason"], "needs the network");
        let id = asked["id"].as_str().expect("id").to_owned();
        assert!(!id.is_empty());
        assert_eq!(
            recorded[2],
            (
                "approval/decided".to_owned(),
                json!({"id": id, "outcome": "unavailable"})
            )
        );
        assert_eq!(session.snapshot().events[2].surface_op, None);
    }

    #[tokio::test]
    async fn the_never_policy_rejects_without_dispatching() {
        let session = session("s1");
        open_turn(&session, 1);
        let channel = Canned::allowed();
        let service = ApprovalService::with_channel(ApprovalConfig::default(), channel.clone());
        ApprovalService::set_approval_policy(&session, ApprovalPolicy::Never).expect("policy");
        let outcome = service
            .request(ApprovalRequest::new(session.clone(), "bash"))
            .await
            .expect("audited");
        assert_eq!(outcome, ApprovalOutcome::Rejected);
        assert_eq!(channel.calls.load(Ordering::SeqCst), 0);
        assert_eq!(events(&session).len(), 4);
    }

    #[tokio::test]
    async fn an_answered_request_returns_and_records_the_outcome() {
        let session = session("s1");
        open_turn(&session, 1);
        let channel = Canned::allowed();
        let service = ApprovalService::with_channel(ApprovalConfig::default(), channel.clone());
        let outcome = service
            .request(
                ApprovalRequest::new(session.clone(), "bash")
                    .with_reason("write outside the tree")
                    .with_display_reason(json!({"en": "Write outside the workspace?"})),
            )
            .await
            .expect("audited");
        assert_eq!(outcome, ApprovalOutcome::AllowedOnce);
        assert_eq!(channel.calls.load(Ordering::SeqCst), 1);
        {
            let seen = channel.requests.lock().expect("requests");
            assert_eq!(seen[0].tool_name, "bash");
            assert_eq!(
                seen[0].display_reason,
                Some(json!({"en": "Write outside the workspace?"}))
            );
        }
        assert_eq!(
            events(&session)[2].1.get("outcome").and_then(Value::as_str),
            Some("allowed-once")
        );
        // Localized presentation copy is never part of the audit record.
        assert!(events(&session)[1].1.get("displayReason").is_none());
    }

    #[tokio::test]
    async fn an_already_aborted_signal_cancels_without_dispatching() {
        let session = session("s1");
        open_turn(&session, 1);
        let channel = Canned::allowed();
        let service = ApprovalService::with_channel(ApprovalConfig::default(), channel.clone());
        let signal = CancellationToken::new();
        signal.cancel();
        let outcome = service
            .request(ApprovalRequest::new(session.clone(), "bash").with_signal(signal))
            .await
            .expect("audited");
        assert_eq!(outcome, ApprovalOutcome::Cancelled);
        assert_eq!(channel.calls.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn a_failing_answerer_fails_the_question_closed() {
        let session = session("s1");
        open_turn(&session, 1);
        let service = ApprovalService::with_channel(ApprovalConfig::default(), Canned::failing());
        let outcome = service
            .request(ApprovalRequest::new(session.clone(), "bash"))
            .await
            .expect("audited");
        assert_eq!(outcome, ApprovalOutcome::Unavailable);
    }
}
