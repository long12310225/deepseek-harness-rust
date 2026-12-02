//! The sandbox-escalation vocabulary and its approval choreography.
//!
//! Port of the oracle's `@deepseek-ai/dsh-sandbox` `escalation.ts`. A
//! `sandbox_permissions` request travels with a `justification`; widening the
//! sandbox is an execution check against the call's effective mode, and the
//! strictly-wider target must be resolved through the approval seam before the
//! operation runs. This module owns the approval half so a tool family and this
//! pipeline share one vocabulary and one set of texts.
//!
//! Every failure is coded [`SandboxEscalationError`]; nothing executes after a
//! refusal, and an approval grant applies to this one call only.

use crate::PermissionMode;
use dsh_interaction::{ApprovalOutcome, ApprovalRequest, ApprovalService};
use dsh_session::SessionHandle;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

/// The escalation fields are unpaired, the justification is blank, or the
/// target cannot be reached from the call's effective mode.
pub const SANDBOX_ESCALATION_INVALID_ARGUMENT: &str = "SANDBOX_ESCALATION_INVALID_ARGUMENT";
/// The composition cannot ask for approval: no service, no session, or no
/// approved channel.
pub const SANDBOX_ESCALATION_UNAVAILABLE: &str = "SANDBOX_ESCALATION_UNAVAILABLE";
/// The user declined the escalation; the operation stays denied.
pub const SANDBOX_ESCALATION_REJECTED: &str = "SANDBOX_ESCALATION_REJECTED";
/// The approval request ended without a decision while the call itself was not
/// cancelled.
pub const SANDBOX_ESCALATION_CANCELLED: &str = "SANDBOX_ESCALATION_CANCELLED";

/// A coded escalation refusal; nothing executed.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{code}: {message}")]
pub struct SandboxEscalationError {
    /// Stable machine code.
    pub code: String,
    /// Model-facing explanation and the safe next step.
    pub message: String,
}

impl SandboxEscalationError {
    /// Build a coded refusal.
    #[must_use]
    pub fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
        }
    }
}

/// The closed escalation-target vocabulary.
///
/// Every mode a call could ever escalate to. `read-only` is the floor, so
/// nothing escalates to it.
pub const ESCALATION_TARGETS: [&str; 2] = ["workspace-write", "danger-full-access"];

/// The strictly-wider table: what a call whose effective mode is `mode` may
/// escalate to.
#[must_use]
pub fn wider_modes(mode: &str) -> &'static [&'static str] {
    match mode {
        "read-only" => &["workspace-write", "danger-full-access"],
        "workspace-write" => &["danger-full-access"],
        _ => &[],
    }
}

/// Validate the escalation argument pairing a tool schema cannot express.
///
/// `sandbox_permissions` and `justification` travel together — an approval
/// prompt without a reason, or a reason driving nothing, is a malformed ask —
/// and the justification must be a non-empty sentence.
///
/// # Errors
///
/// [`SANDBOX_ESCALATION_INVALID_ARGUMENT`] for each malformed pairing.
pub fn validate_escalation_args(
    sandbox_permissions: Option<&str>,
    justification: Option<&str>,
) -> Result<(), SandboxEscalationError> {
    if sandbox_permissions.is_some() && justification.is_none() {
        return Err(SandboxEscalationError::new(
            SANDBOX_ESCALATION_INVALID_ARGUMENT,
            "invalid escalation: sandbox_permissions requires a justification",
        ));
    }
    if justification.is_some() && sandbox_permissions.is_none() {
        return Err(SandboxEscalationError::new(
            SANDBOX_ESCALATION_INVALID_ARGUMENT,
            "invalid escalation: justification is only valid together with sandbox_permissions",
        ));
    }
    if justification.is_some_and(|value| value.trim().is_empty()) {
        return Err(SandboxEscalationError::new(
            SANDBOX_ESCALATION_INVALID_ARGUMENT,
            "invalid justification: expected a non-empty sentence",
        ));
    }
    Ok(())
}

/// The model-facing denial marker both enforcing tool families report.
#[must_use]
pub fn sandbox_denial_marker(mode: &str) -> String {
    format!("[sandbox: file access denied under {mode} mode]")
}

/// The same-turn escalation hint that rides a denial when the composition
/// advertises the escalation fields.
#[must_use]
pub fn escalation_hint_marker(subject: &str) -> String {
    format!(
        "[sandbox: escalation available — retry this exact {subject} once with sandbox_permissions \
         (the narrowest wider mode that suffices) + justification; the approval prompt asks the user]"
    )
}

/// The model-facing `sandbox_permissions` parameter description.
#[must_use]
pub fn sandbox_permissions_description(subject: &str) -> String {
    format!(
        "The narrowest wider sandbox mode for a one-shot retry of the exact {subject} the sandbox \
         just denied; the retry asks the user for approval."
    )
}

/// Localized presentation copy for one escalation ask.
///
/// The audit record keeps the raw justification; this map is display-only and is
/// never persisted.
#[must_use]
pub fn escalation_display_reason(mode: &str, justification: &str) -> Value {
    json!({
        "en": format!("Allow this operation with {mode} permissions: {justification}"),
        "zh": format!("允许本次操作使用 {mode} 权限：{justification}"),
        "ja": format!("{mode} 権限でこの操作を許可します：{justification}"),
        "es": format!("Permitir esta operación con permisos {mode}: {justification}"),
        "fr": format!("Autoriser cette opération avec les permissions {mode} : {justification}"),
        "de": format!("Diesen Vorgang mit {mode}-Berechtigungen zulassen: {justification}"),
        "ru": format!("Разрешить эту операцию с правами {mode}: {justification}"),
        "pt": format!("Permitir esta operação com permissões {mode}: {justification}"),
    })
}

/// The escalation to judge.
pub struct EscalationRequest<'a> {
    /// The requested target mode, pinned to [`ESCALATION_TARGETS`] when the
    /// tool schema advertises the escalation fields.
    pub requested_mode: &'a str,
    /// The model's one-sentence reason, shown verbatim inside the audit reason.
    pub justification: &'a str,
    /// The call's effective mode; requesting it or a weaker mode needs no
    /// approval.
    pub effective_mode: PermissionMode,
    /// The family's noun for the escalated action (`command` for bash,
    /// `operation` for filesystem mutations).
    pub subject: &'a str,
}

/// The approval ingredients an escalating tool holds.
pub struct EscalationApproval<'a> {
    /// The approval requester, or `None` when no approval service is composed.
    pub service: Option<&'a ApprovalService>,
    /// The calling session, or `None` for an agent-less execution.
    pub session: Option<&'a SessionHandle>,
    /// The tool-call id the approval prompt attaches to.
    pub call_id: &'a str,
    /// The tool name recorded on the approval request.
    pub tool_name: &'a str,
    /// The tool-execution cancellation lifetime the request rides.
    pub signal: Option<&'a CancellationToken>,
}

/// Resolve a sandbox permission request before execution.
///
/// The sandbox never narrows a call: a target that is the call's effective mode
/// or weaker is a no-op that returns the effective mode without approval. A
/// strictly wider mode requires approval and applies only to this call.
///
/// # Errors
///
/// A [`SandboxEscalationError`] for an unreachable target, a composition that
/// cannot ask, or a non-grant outcome. A cancelled outcome while the call's own
/// signal is aborted returns the canonical `ABORTED` code so the registry
/// records the call as aborted.
#[allow(clippy::too_many_lines)] // one ordered choreography; splitting hides the ordering
pub async fn approve_escalation(
    request: EscalationRequest<'_>,
    approval: EscalationApproval<'_>,
) -> Result<PermissionMode, SandboxEscalationError> {
    let mode = request.requested_mode;
    let effective = request.effective_mode.as_str();
    if mode == effective || wider_modes(mode).contains(&effective) {
        return Ok(request.effective_mode);
    }
    // Widening is an execution check against the call's effective mode, not a
    // schema constraint.
    if !wider_modes(effective).contains(&mode) {
        return Err(SandboxEscalationError::new(
            SANDBOX_ESCALATION_INVALID_ARGUMENT,
            format!("unsupported sandbox escalation from \"{effective}\" to \"{mode}\""),
        ));
    }
    let target = PermissionMode::parse(mode).ok_or_else(|| {
        SandboxEscalationError::new(
            SANDBOX_ESCALATION_INVALID_ARGUMENT,
            format!("unsupported sandbox escalation from \"{effective}\" to \"{mode}\""),
        )
    })?;
    let Some(service) = approval.service else {
        return Err(SandboxEscalationError::new(
            SANDBOX_ESCALATION_UNAVAILABLE,
            format!(
                "sandbox escalation to \"{mode}\" requires approval, but no approval service is composed"
            ),
        ));
    };
    let Some(session) = approval.session else {
        return Err(SandboxEscalationError::new(
            SANDBOX_ESCALATION_UNAVAILABLE,
            format!(
                "sandbox escalation to \"{mode}\" requires approval, but the call has no agent to route it through"
            ),
        ));
    };
    // Self-contained for the audit trail: the target mode is part of the
    // grant's identity, so the ask repeats it.
    let mut ask = ApprovalRequest::new(session.clone(), approval.tool_name)
        .with_call_id(approval.call_id)
        .with_reason(format!(
            "escalate sandbox to {mode}: {}",
            request.justification
        ))
        .with_display_reason(escalation_display_reason(mode, request.justification));
    if let Some(signal) = approval.signal {
        ask = ask.with_signal(signal.clone());
    }
    let outcome = service
        .request(ask)
        .await
        .map_err(|error| SandboxEscalationError::new(error.code, error.message))?;
    match outcome {
        ApprovalOutcome::AllowedOnce => Ok(target),
        ApprovalOutcome::Rejected => Err(SandboxEscalationError::new(
            SANDBOX_ESCALATION_REJECTED,
            format!(
                "the user rejected escalating this {} to \"{mode}\"; it stays denied, so stop and \
                 explain instead of working around it",
                request.subject
            ),
        )),
        ApprovalOutcome::Cancelled => {
            // A cancelled call keeps its own cancellation so the registry
            // records it as aborted.
            if approval.signal.is_some_and(CancellationToken::is_cancelled) {
                return Err(SandboxEscalationError::new(
                    "ABORTED",
                    "tool call cancelled",
                ));
            }
            Err(SandboxEscalationError::new(
                SANDBOX_ESCALATION_CANCELLED,
                format!("approval for escalating to \"{mode}\" was cancelled"),
            ))
        }
        ApprovalOutcome::Unavailable => Err(SandboxEscalationError::new(
            SANDBOX_ESCALATION_UNAVAILABLE,
            format!(
                "sandbox escalation to \"{mode}\" requires approval, but no approval channel is available"
            ),
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dsh_interaction::{
        ApprovalChannel, ApprovalConfig, ApprovalFailure as ChannelFailure, ApprovalPolicy,
    };
    use dsh_session::{SessionHeader, SessionStore};
    use dsh_types::SessionId;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn session() -> SessionHandle {
        let session = SessionHandle::new(SessionStore::new(SessionHeader::new(
            SessionId::new("escalation"),
            1,
        )));
        session
            .append("turn/start", json!({"turn": 1}), None, Vec::new())
            .expect("turn start");
        session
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
        outcome: ApprovalOutcome,
        calls: AtomicUsize,
    }

    #[async_trait::async_trait]
    impl ApprovalChannel for Canned {
        async fn decide(
            &self,
            _request: &ApprovalRequest,
        ) -> Result<ApprovalOutcome, ChannelFailure> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            Ok(self.outcome)
        }
    }

    fn service(outcome: ApprovalOutcome) -> (ApprovalService, Arc<Canned>) {
        let channel = Arc::new(Canned {
            outcome,
            calls: AtomicUsize::new(0),
        });
        (
            ApprovalService::with_channel(ApprovalConfig::default(), channel.clone()),
            channel,
        )
    }

    fn widening() -> EscalationRequest<'static> {
        EscalationRequest {
            requested_mode: "danger-full-access",
            justification: "need to write /etc",
            effective_mode: PermissionMode::WorkspaceWrite,
            subject: "command",
        }
    }

    fn approval<'a>(
        service: Option<&'a ApprovalService>,
        session: Option<&'a SessionHandle>,
    ) -> EscalationApproval<'a> {
        EscalationApproval {
            service,
            session,
            call_id: "call-1",
            tool_name: "bash",
            signal: None,
        }
    }

    #[test]
    fn the_argument_pairing_matches_the_oracle() {
        assert_eq!(validate_escalation_args(None, None), Ok(()));
        assert_eq!(
            validate_escalation_args(Some("danger-full-access"), Some("why")),
            Ok(())
        );
        for (permissions, justification, message) in [
            (
                Some("danger-full-access"),
                None,
                "invalid escalation: sandbox_permissions requires a justification",
            ),
            (
                None,
                Some("why"),
                "invalid escalation: justification is only valid together with sandbox_permissions",
            ),
            (
                Some("danger-full-access"),
                Some("   "),
                "invalid justification: expected a non-empty sentence",
            ),
        ] {
            let error = validate_escalation_args(permissions, justification).expect_err("invalid");
            assert_eq!(error.code, SANDBOX_ESCALATION_INVALID_ARGUMENT);
            assert_eq!(error.message, message);
        }
    }

    #[test]
    fn the_markers_and_description_match_the_oracle() {
        assert_eq!(
            sandbox_denial_marker("read-only"),
            "[sandbox: file access denied under read-only mode]"
        );
        assert_eq!(
            escalation_hint_marker("command"),
            "[sandbox: escalation available — retry this exact command once with \
             sandbox_permissions (the narrowest wider mode that suffices) + justification; the \
             approval prompt asks the user]"
        );
        assert_eq!(
            sandbox_permissions_description("operation"),
            "The narrowest wider sandbox mode for a one-shot retry of the exact operation the \
             sandbox just denied; the retry asks the user for approval."
        );
        assert_eq!(
            ESCALATION_TARGETS,
            ["workspace-write", "danger-full-access"]
        );
        assert_eq!(
            wider_modes("read-only"),
            ["workspace-write", "danger-full-access"]
        );
        assert_eq!(wider_modes("danger-full-access"), [] as [&str; 0]);
    }

    #[tokio::test]
    async fn a_narrowing_or_identical_request_is_a_no_op() {
        let session = session();
        let (service, channel) = service(ApprovalOutcome::AllowedOnce);
        let unchanged = EscalationRequest {
            requested_mode: "danger-full-access",
            justification: "already there",
            effective_mode: PermissionMode::DangerFullAccess,
            subject: "command",
        };
        assert_eq!(
            approve_escalation(unchanged, approval(Some(&service), Some(&session)))
                .await
                .expect("no-op"),
            PermissionMode::DangerFullAccess
        );
        let weaker = EscalationRequest {
            requested_mode: "workspace-write",
            justification: "ask for less",
            effective_mode: PermissionMode::DangerFullAccess,
            subject: "command",
        };
        assert_eq!(
            approve_escalation(weaker, approval(Some(&service), Some(&session)))
                .await
                .expect("weaker"),
            PermissionMode::DangerFullAccess
        );
        assert_eq!(channel.calls.load(Ordering::SeqCst), 0);
        assert_eq!(events(&session).len(), 1);
    }

    #[tokio::test]
    async fn an_unreachable_target_is_a_coded_refusal() {
        let session = session();
        let (service, _) = service(ApprovalOutcome::AllowedOnce);
        // The closed target vocabulary never includes an unknown mode, but the
        // execution check refuses one instead of trusting the schema.
        let unknown = EscalationRequest {
            requested_mode: "off",
            justification: "not a sandbox target",
            effective_mode: PermissionMode::WorkspaceWrite,
            subject: "command",
        };
        let error = approve_escalation(unknown, approval(Some(&service), Some(&session)))
            .await
            .expect_err("unreachable");
        assert_eq!(error.code, SANDBOX_ESCALATION_INVALID_ARGUMENT);
        assert_eq!(
            error.message,
            "unsupported sandbox escalation from \"workspace-write\" to \"off\""
        );
    }

    #[tokio::test]
    async fn widening_without_a_service_or_session_fails_closed() {
        let session = session();
        let error = approve_escalation(widening(), approval(None, Some(&session)))
            .await
            .expect_err("no service");
        assert_eq!(error.code, SANDBOX_ESCALATION_UNAVAILABLE);
        assert_eq!(
            error.message,
            "sandbox escalation to \"danger-full-access\" requires approval, but no approval \
             service is composed"
        );
        let (service, _) = service(ApprovalOutcome::AllowedOnce);
        let error = approve_escalation(widening(), approval(Some(&service), None))
            .await
            .expect_err("no session");
        assert_eq!(error.code, SANDBOX_ESCALATION_UNAVAILABLE);
        assert_eq!(
            error.message,
            "sandbox escalation to \"danger-full-access\" requires approval, but the call has no \
             agent to route it through"
        );
    }

    #[tokio::test]
    async fn an_allowed_escalation_returns_the_target_and_audits_the_ask() {
        let session = session();
        let (service, channel) = service(ApprovalOutcome::AllowedOnce);
        let granted = approve_escalation(widening(), approval(Some(&service), Some(&session)))
            .await
            .expect("granted");
        assert_eq!(granted, PermissionMode::DangerFullAccess);
        assert_eq!(channel.calls.load(Ordering::SeqCst), 1);
        let recorded = events(&session);
        assert_eq!(recorded[1].0, "approval/asked");
        assert_eq!(recorded[1].1["toolName"], "bash");
        assert_eq!(recorded[1].1["callId"], "call-1");
        assert_eq!(
            recorded[1].1["reason"],
            "escalate sandbox to danger-full-access: need to write /etc"
        );
        assert!(recorded[1].1.get("displayReason").is_none());
        assert_eq!(
            recorded[2],
            (
                "approval/decided".to_owned(),
                json!({"id": recorded[1].1["id"], "outcome": "allowed-once"})
            )
        );
    }

    #[tokio::test]
    async fn the_display_copy_matches_the_oracle_locales() {
        let display = escalation_display_reason("danger-full-access", "need to write /etc");
        assert_eq!(
            display["en"],
            "Allow this operation with danger-full-access permissions: need to write /etc"
        );
        assert_eq!(
            display["zh"],
            "允许本次操作使用 danger-full-access 权限：need to write /etc"
        );
        assert_eq!(
            display["de"],
            "Diesen Vorgang mit danger-full-access-Berechtigungen zulassen: need to write /etc"
        );
    }

    #[tokio::test]
    async fn a_rejected_escalation_denies_with_the_oracle_text() {
        let session = session();
        let (service, _) = service(ApprovalOutcome::Rejected);
        let error = approve_escalation(widening(), approval(Some(&service), Some(&session)))
            .await
            .expect_err("rejected");
        assert_eq!(error.code, SANDBOX_ESCALATION_REJECTED);
        assert_eq!(
            error.message,
            "the user rejected escalating this command to \"danger-full-access\"; it stays \
             denied, so stop and explain instead of working around it"
        );
    }

    #[tokio::test]
    async fn an_unavailable_channel_denies_fail_closed() {
        let session = session();
        let service = ApprovalService::with_config(ApprovalConfig {
            policy: ApprovalPolicy::Ask,
        });
        let error = approve_escalation(widening(), approval(Some(&service), Some(&session)))
            .await
            .expect_err("unavailable");
        assert_eq!(error.code, SANDBOX_ESCALATION_UNAVAILABLE);
        assert_eq!(
            error.message,
            "sandbox escalation to \"danger-full-access\" requires approval, but no approval \
             channel is available"
        );
    }

    #[tokio::test]
    async fn a_cancelled_escalation_denies_with_the_oracle_text() {
        let session = session();
        let (service, _) = service(ApprovalOutcome::Cancelled);
        let error = approve_escalation(widening(), approval(Some(&service), Some(&session)))
            .await
            .expect_err("cancelled");
        assert_eq!(error.code, SANDBOX_ESCALATION_CANCELLED);
        assert_eq!(
            error.message,
            "approval for escalating to \"danger-full-access\" was cancelled"
        );
    }
}
